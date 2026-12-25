use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use serde_json::{json, Value};

const PIPE: &str = r"\\.\pipe\EasyTierService";
const SERVICE_NAME: &str = "EasyTierService";

static REQUEST_SEQ: AtomicU64 = AtomicU64::new(1);
static QUITTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn request_id() -> String {
    let n = REQUEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("native-{t}-{n}")
}

/// Identifies this app's user session to the service. UI and tray helper share
/// one id so quitting either role is not mistaken for "another GUI is active";
/// older clients on the same machine still use their own ids.
fn client_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let profile = std::env::var("USERPROFILE").unwrap_or_default();
        let user = std::env::var("USERNAME").unwrap_or_default();
        let machine = std::env::var("COMPUTERNAME").unwrap_or_default();
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in format!("{machine}|{user}|{profile}").bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("native-ui-{hash:016x}")
    })
}

#[derive(Clone, Debug, Default)]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub rpc_port: u16,
    pub observed: String,
    pub desired: String,
    pub last_error: Option<String>,
    pub pid: Option<u32>,
    pub config_toml: String,
    pub auto_start: bool,
    pub remote_manage: bool,
    pub whitelist: Vec<String>,
    pub console_log_level: Option<String>,
    pub config_server: Option<String>,
    pub machine_id: Option<String>,
}

impl Instance {
    pub fn running(&self) -> bool {
        self.observed == "running"
    }

    pub fn is_web_managed(&self) -> bool {
        self.config_server
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
    }

    pub fn status_label(&self) -> &'static str {
        match self.observed.as_str() {
            "running" => crate::i18n::t("在线", "Online"),
            "starting" => crate::i18n::t("启动中", "Starting"),
            "stopping" => crate::i18n::t("停止中", "Stopping"),
            "failed" => crate::i18n::t("启动失败", "Failed"),
            _ => crate::i18n::t("未运行", "Stopped"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Peer {
    pub hostname: String,
    pub ip: String,
    pub cidr: String,
    pub cost: String,
    pub latency: f64,
    pub loss: f64,
    pub rx: f64,
    pub tx: f64,
    pub tunnel: String,
    pub nat_type: String,
    pub id: String,
    pub version: String,
}

#[derive(Clone, Debug, Default)]
pub struct NodeInfo {
    pub ipv4: String,
    pub hostname: String,
    pub version: String,
    pub peer_id: String,
}

pub struct ServiceState {
    pub running: bool,
    pub error: Option<String>,
    pub instances: Vec<Instance>,
}

#[derive(Clone, Debug, Default)]
pub struct Route {
    pub ipv4: String,
    pub hostname: String,
    pub proxy_cidrs: Vec<String>,
    pub next_hop: String,
    pub hops: f64,
    pub latency: f64,
    pub version: String,
}

#[derive(Clone, Debug, Default)]
pub struct KernelProgress {
    pub task_id: String,
    pub status: String,
    pub phase: String,
    pub percent: f64,
    pub downloaded: u64,
    pub total: u64,
    pub message: String,
}

impl KernelProgress {
    pub fn terminal(&self) -> bool {
        matches!(self.status.as_str(), "completed" | "failed" | "cancelled")
    }

    pub fn phase_label(&self) -> &'static str {
        match self.phase.as_str() {
            "queued" => crate::i18n::t("排队中", "Queued"),
            "downloading" => crate::i18n::t("下载中", "Downloading"),
            "verifying" => crate::i18n::t("校验文件", "Verifying"),
            "extracting" => crate::i18n::t("解压", "Extracting"),
            "stopping" => crate::i18n::t("停止内核", "Stopping core"),
            "installing" => crate::i18n::t("安装", "Installing"),
            "completed" => crate::i18n::t("已完成", "Completed"),
            "failed" => crate::i18n::t("失败", "Failed"),
            "cancelled" => crate::i18n::t("已取消", "Cancelled"),
            _ => crate::i18n::t("准备中", "Preparing"),
        }
    }

    pub fn display_message(&self) -> String {
        if !crate::i18n::is_en() {
            return self.message.clone();
        }
        let msg = self.message.trim();
        if msg.contains("内核更新完成") {
            "EasyTier core updated".to_owned()
        } else if msg.contains("已取消") {
            "Core update cancelled".to_owned()
        } else if msg.contains("正在下载") {
            "Downloading EasyTier core…".to_owned()
        } else if msg.contains("正在解压") {
            "Extracting EasyTier core…".to_owned()
        } else if msg.contains("正在安装") || msg.contains("正在替换") {
            "Installing EasyTier core…".to_owned()
        } else {
            self.message.clone()
        }
    }
}

pub struct StatusUpdate {
    pub instance_id: String,
    pub node: Option<NodeInfo>,
    pub peers: Vec<Peer>,
    pub routes: Vec<Route>,
    pub error: Option<String>,
}

pub struct ActionResult {
    pub label: String,
    pub ok: bool,
    pub message: String,
}

pub enum Event {
    Service(ServiceState),
    Status(StatusUpdate),
    Logs { instance_id: String, lines: Vec<String> },
    Action(ActionResult),
    Kernel(KernelProgress),
    Proxies(Vec<crate::settings::LocalProxy>),
    Releases(Result<crate::settings::ReleaseInfo, String>),
    Autostart(crate::settings::Autostart),
}

pub enum Action {
    SetActive(String),
    Refresh,
    StartService,
    SetRunning {
        id: String,
        start: bool,
        payload: Option<Value>,
    },
    Restart {
        id: String,
        payload: Value,
    },
    Sync {
        payload: Value,
        label: String,
    },
    Create {
        payload: Value,
    },
    Remove {
        id: String,
    },
    KernelStart {
        proxy: String,
        target: Option<String>,
    },
    KernelCancel,
    DetectProxies,
    CheckReleases {
        proxy: String,
    },
    AutostartGet,
    AutostartSet {
        enabled: bool,
        minimized: bool,
    },
}

pub fn spawn(ctx: egui::Context) -> (Sender<Action>, Receiver<Event>) {
    let (action_tx, action_rx) = std::sync::mpsc::channel();
    let (event_tx, event_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || run(ctx, action_rx, event_tx));
    (action_tx, event_rx)
}

/// Ask the service to stop every instance and exit. The service refuses when
/// another GUI client is still connected, so shared networks keep running.
/// Waits at most `timeout`; the request is already on the pipe when we leave.
pub fn shutdown(timeout: Duration) -> Result<(), String> {
    QUITTING.store(true, Ordering::Relaxed);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = pipe_request("shutdown_service", &json!({})).and_then(|data| {
            if data.get("shutdown").and_then(Value::as_bool) == Some(false) {
                Err("另一个客户端仍在运行，后台服务保持运行".to_owned())
            } else {
                Ok(())
            }
        });
        let _ = tx.send(result);
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        // The service can exit before its reply reaches us; pipe_request has
        // already written the request, so treat the timeout as indeterminate.
        Err(_) => Ok(()),
    }
}

struct LoopState {
    active: Option<String>,
    instances: Vec<Instance>,
    cfg_cache: Option<(SystemTime, Vec<InstanceCfg>)>,
    node: Option<NodeInfo>,
    routes: Vec<Route>,
    kernel_task: Option<String>,
    kernel_misses: u32,
    last_service: Option<Instant>,
    last_heal: Option<Instant>,
    last_node: Option<Instant>,
    last_peers: Option<Instant>,
    last_routes: Option<Instant>,
    last_logs: Option<Instant>,
    last_kernel: Option<Instant>,
}

impl LoopState {
    fn new() -> Self {
        Self {
            active: None,
            instances: Vec::new(),
            cfg_cache: None,
            node: None,
            routes: Vec::new(),
            kernel_task: None,
            kernel_misses: 0,
            last_service: None,
            last_heal: None,
            last_node: None,
            last_peers: None,
            last_routes: None,
            last_logs: None,
            last_kernel: None,
        }
    }

    fn due(slot: &Option<Instant>, every: Duration) -> bool {
        slot.map(|t| t.elapsed() >= every).unwrap_or(true)
    }

    fn reset(&mut self) {
        self.last_service = None;
        self.last_node = None;
        self.last_peers = None;
        self.last_routes = None;
        self.last_logs = None;
        self.node = None;
        self.routes.clear();
    }

    fn active_instance(&self) -> Option<&Instance> {
        let id = self.active.as_deref()?;
        self.instances.iter().find(|i| i.id == id)
    }
}

fn run(ctx: egui::Context, action_rx: Receiver<Action>, event_tx: Sender<Event>) {
    let mut st = LoopState::new();
    loop {
        let mut wake = false;
        loop {
            match action_rx.try_recv() {
                Ok(action) => {
                    if !apply_action(&mut st, action, &event_tx, &ctx) {
                        return;
                    }
                    wake = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }

        {
            if LoopState::due(&st.last_service, Duration::from_millis(1000)) {
                st.last_service = Some(Instant::now());
                poll_service(&event_tx, &mut st);
                wake = true;
            }
            if st.kernel_task.is_some()
                && LoopState::due(&st.last_kernel, Duration::from_millis(1000))
            {
                st.last_kernel = Some(Instant::now());
                poll_kernel(&event_tx, &mut st);
                wake = true;
            }
            if let Some(inst) = st.active_instance().cloned() {
                if inst.running() {
                    let portal = format!("127.0.0.1:{}", inst.rpc_port);
                    let need_node = LoopState::due(&st.last_node, Duration::from_secs(6));
                    let need_routes = LoopState::due(&st.last_routes, Duration::from_secs(6));
                    let need_peers = LoopState::due(&st.last_peers, Duration::from_secs(2));
                    if need_node || need_routes || need_peers {
                        let now = Instant::now();
                        if need_node {
                            st.last_node = Some(now);
                        }
                        if need_routes {
                            st.last_routes = Some(now);
                        }
                        if need_peers {
                            st.last_peers = Some(now);
                        }
                        let mut peer_snapshot: Option<(Vec<Peer>, Option<String>)> = None;
                        let mut node_updated = false;
                        let mut routes_updated = false;
                        std::thread::scope(|s| {
                            let node_task = need_node.then(|| {
                                let p = portal.as_str();
                                s.spawn(move || cli_json(p, "node"))
                            });
                            let route_task = need_routes.then(|| {
                                let p = portal.as_str();
                                s.spawn(move || cli_json(p, "route"))
                            });
                            let peer_task = need_peers.then(|| {
                                let p = portal.as_str();
                                s.spawn(move || cli_json(p, "peer"))
                            });

                            if let Some(task) = peer_task {
                                let res = match task.join() {
                                    Ok(r) => r,
                                    Err(_) => Err("成员查询线程异常".to_owned()),
                                };
                                let (peers, error) = match res {
                                    Ok(v) => (parse_peers(&v), None),
                                    Err(e) if inst.is_web_managed() => (
                                        Vec::new(),
                                        Some(format!(
                                            "已连接 Web 配置服务端，等待控制台下发或启动网络（{e}）"
                                        )),
                                    ),
                                    Err(e) => (Vec::new(), Some(e)),
                                };
                                peer_snapshot = Some((peers.clone(), error.clone()));
                                let _ = event_tx.send(Event::Status(StatusUpdate {
                                    instance_id: inst.id.clone(),
                                    node: st.node.clone(),
                                    peers,
                                    routes: st.routes.clone(),
                                    error,
                                }));
                                ctx.request_repaint();
                            }

                            if let Some(task) = node_task {
                                if let Ok(Ok(node)) = task.join() {
                                    st.node = parse_node(&node);
                                    node_updated = true;
                                }
                            }
                            if let Some(task) = route_task {
                                if let Ok(Ok(routes)) = task.join() {
                                    st.routes = parse_routes(&routes);
                                    routes_updated = true;
                                }
                            }
                        });
                        if (node_updated || routes_updated) && peer_snapshot.is_some() {
                            if let Some((peers, error)) = peer_snapshot {
                                let _ = event_tx.send(Event::Status(StatusUpdate {
                                    instance_id: inst.id.clone(),
                                    node: st.node.clone(),
                                    peers,
                                    routes: st.routes.clone(),
                                    error,
                                }));
                                wake = true;
                            }
                        }
                    }
                    if LoopState::due(&st.last_logs, Duration::from_secs(3)) {
                        st.last_logs = Some(Instant::now());
                        if let Ok(data) =
                            pipe_request("get_network_logs", &json!({ "instance_id": inst.id }))
                        {
                            let text = data.get("text").and_then(Value::as_str).unwrap_or("");
                            // The service tags stderr lines with "[stderr] "; the
                            // UI parses the core's own timestamp/level format.
                            let lines: Vec<String> = text
                                .lines()
                                .map(|l| {
                                    // Strip before trimming: a blank stderr line
                                    // arrives as "[stderr] " and trim_end would
                                    // leave a literal "[stderr]" text line.
                                    l.strip_prefix("[stderr] ").unwrap_or(l).trim_end().to_owned()
                                })
                                .filter(|l| !l.is_empty())
                                .collect();
                            let tail = if lines.len() > 400 {
                                lines[lines.len() - 400..].to_vec()
                            } else {
                                lines
                            };
                            let _ = event_tx.send(Event::Logs {
                                instance_id: inst.id.clone(),
                                lines: tail,
                            });
                            wake = true;
                        }
                    }
                }
            }
        }

        if wake {
            ctx.request_repaint();
        }
        match action_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(action) => {
                if !apply_action(&mut st, action, &event_tx, &ctx) {
                    return;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn apply_action(
    st: &mut LoopState,
    action: Action,
    event_tx: &Sender<Event>,
    ctx: &egui::Context,
) -> bool {
    match action {
        Action::SetActive(id) => {
            if st.active.as_deref() != Some(id.as_str()) {
                st.active = Some(id);
                st.reset();
            }
        }
        Action::Refresh => st.reset(),
        Action::StartService => {
            let result = match ensure_service(true) {
                Ok(message) => {
                    st.last_heal = None;
                    st.last_service = None;
                    st.reset();
                    ActionResult {
                        label: "后台服务".to_owned(),
                        ok: true,
                        message,
                    }
                }
                Err(message) => ActionResult {
                    label: "后台服务".to_owned(),
                    ok: false,
                    message,
                },
            };
            let _ = event_tx.send(Event::Action(result));
        }
        Action::SetRunning { id, start, payload } => {
            handle_set_running(event_tx, st, &id, start, payload)
        }
        Action::Restart { id, payload } => {
            let mut result = ActionResult {
                label: "重启网络".to_owned(),
                ok: false,
                message: String::new(),
            };
            let outcome = pipe_request("sync_instance", &payload).and_then(|_| {
                pipe_request("stop_instance", &json!({ "instance_id": &id })).and_then(|_| {
                    pipe_request("start_instance", &json!({ "instance_id": &id }))
                })
            });
            match outcome {
                Ok(_) => {
                    st.last_service = None;
                    st.last_peers = None;
                    st.last_node = None;
                    st.last_routes = None;
                    st.routes.clear();
                    result.ok = true;
                    result.message = "网络已重启".to_owned();
                }
                Err(e) => result.message = e,
            }
            let _ = event_tx.send(Event::Action(result));
        }
        Action::Sync { payload, label } => {
            let result = match pipe_request("sync_instance", &payload) {
                Ok(_) => {
                    st.last_service = None;
                    ActionResult {
                        label,
                        ok: true,
                        message: "配置已保存".to_owned(),
                    }
                }
                Err(e) => ActionResult {
                    label,
                    ok: false,
                    message: e,
                },
            };
            let _ = event_tx.send(Event::Action(result));
        }
        Action::Create { payload } => {
            let id = payload
                .get("instance_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let result = match pipe_request("sync_instance", &payload) {
                Ok(_) => {
                    st.last_service = None;
                    if !id.is_empty() {
                        st.active = Some(id);
                        st.reset();
                    }
                    ActionResult {
                        label: "新建网络".to_owned(),
                        ok: true,
                        message: "已创建并写入后台服务".to_owned(),
                    }
                }
                Err(e) => ActionResult {
                    label: "新建网络".to_owned(),
                    ok: false,
                    message: e,
                },
            };
            let _ = event_tx.send(Event::Action(result));
        }
        Action::Remove { id } => {
            // The service refuses to delete a running instance, so stop first
            // and ignore "not running" errors.
            let _ = pipe_request("stop_instance", &json!({ "instance_id": id }));
            let result = match pipe_request("remove_instance", &json!({ "instance_id": id })) {
                Ok(_) => {
                    st.last_service = None;
                    if st.active.as_deref() == Some(id.as_str()) {
                        st.active = None;
                    }
                    ActionResult {
                        label: "删除网络".to_owned(),
                        ok: true,
                        message: "实例已删除".to_owned(),
                    }
                }
                Err(e) => ActionResult {
                    label: "删除网络".to_owned(),
                    ok: false,
                    message: e,
                },
            };
            let _ = event_tx.send(Event::Action(result));
        }
        Action::KernelStart { proxy, target } => {
            let payload = json!({
                "proxy": proxy,
                "target_version": target,
            });
            match pipe_request("update_kernel", &payload) {
                Ok(data) => {
                    let progress = parse_kernel(&data);
                    if progress.task_id.is_empty() {
                        // Polling with an empty id would burn through the
                        // miss counter, so fail the update up front instead.
                        let _ = event_tx.send(Event::Action(ActionResult {
                            label: "内核更新".to_owned(),
                            ok: false,
                            message: "后台服务未返回更新任务 ID".to_owned(),
                        }));
                    } else {
                        st.kernel_task = Some(progress.task_id.clone());
                        st.kernel_misses = 0;
                        st.last_kernel = None;
                        let _ = event_tx.send(Event::Kernel(progress));
                    }
                }
                Err(e) => {
                    let _ = event_tx.send(Event::Action(ActionResult {
                        label: "内核更新".to_owned(),
                        ok: false,
                        message: e,
                    }));
                }
            }
        }
        Action::KernelCancel => {
            let result = match pipe_request("cancel_kernel_update", &json!({})) {
                Ok(_) => {
                    st.kernel_task = None;
                    let _ = event_tx.send(Event::Kernel(KernelProgress {
                        status: "cancelled".to_owned(),
                        phase: "cancelled".to_owned(),
                        message: "已取消更新".to_owned(),
                        ..Default::default()
                    }));
                    ActionResult {
                        label: "取消更新".to_owned(),
                        ok: true,
                        message: "已请求取消".to_owned(),
                    }
                }
                Err(e) => ActionResult {
                    label: "取消更新".to_owned(),
                    ok: false,
                    message: e,
                },
            };
            let _ = event_tx.send(Event::Action(result));
        }
        Action::DetectProxies => {
            let tx = event_tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let proxies = crate::settings::detect_local_proxies();
                let _ = tx.send(Event::Proxies(proxies));
                ctx.request_repaint();
            });
        }
        Action::CheckReleases { proxy } => {
            let tx = event_tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let result = crate::settings::check_releases(&proxy);
                let _ = tx.send(Event::Releases(result));
                ctx.request_repaint();
            });
        }
        Action::AutostartGet => {
            let _ = event_tx.send(Event::Autostart(crate::settings::read_autostart()));
        }
        Action::AutostartSet { enabled, minimized } => {
            let result = match crate::settings::write_autostart(enabled, minimized) {
                Ok(_) => {
                    let _ = event_tx.send(Event::Autostart(crate::settings::read_autostart()));
                    ActionResult {
                        label: "开机自启".to_owned(),
                        ok: true,
                        message: if enabled {
                            "已注册开机自启动".to_owned()
                        } else {
                            "已取消开机自启动".to_owned()
                        },
                    }
                }
                Err(e) => ActionResult {
                    label: "开机自启".to_owned(),
                    ok: false,
                    message: e,
                },
            };
            let _ = event_tx.send(Event::Action(result));
        }
    }
    true
}

fn poll_kernel(event_tx: &Sender<Event>, st: &mut LoopState) {
    let Some(task_id) = st.kernel_task.clone() else {
        return;
    };
    match pipe_request("get_task_status", &json!({ "task_id": task_id })) {
        Ok(data) => {
            st.kernel_misses = 0;
            let progress = parse_kernel(&data);
            if progress.terminal() {
                st.kernel_task = None;
            }
            let _ = event_tx.send(Event::Kernel(progress));
        }
        Err(e) => {
            if e.contains("task not found") || e.contains("不存在") {
                st.kernel_task = None;
                let _ = event_tx.send(Event::Kernel(KernelProgress {
                    task_id,
                    status: "failed".to_owned(),
                    phase: "failed".to_owned(),
                    message: "更新任务已失效（后台服务可能重启过）".to_owned(),
                    ..Default::default()
                }));
                return;
            }
            st.kernel_misses = st.kernel_misses.saturating_add(1);
            if st.kernel_misses >= 10 {
                st.kernel_task = None;
                let _ = event_tx.send(Event::Kernel(KernelProgress {
                    task_id,
                    status: "failed".to_owned(),
                    phase: "failed".to_owned(),
                    message: format!("无法查询更新进度：{e}"),
                    ..Default::default()
                }));
            }
        }
    }
}

fn parse_kernel(value: &Value) -> KernelProgress {
    let progress = value.get("progress");
    let nested_text = |key: &str| -> String {
        progress
            .and_then(|p| p.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let percent = {
        let top = field_number(value, "percent");
        if top > 0.0 {
            top
        } else {
            progress
                .and_then(|p| p.get("percent"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        }
    };
    let phase = {
        let phase = text_field(value, "phase");
        if phase.is_empty() {
            nested_text("phase")
        } else {
            phase
        }
    };
    let mut status = text_field(value, "status");
    if status.is_empty() {
        status = phase.clone();
    }
    let mut message = text_field(value, "message");
    if message.is_empty() {
        message = nested_text("message");
    }
    KernelProgress {
        task_id: {
            let top = text_field(value, "task_id");
            if top.is_empty() {
                nested_text("task_id")
            } else {
                top
            }
        },
        status,
        phase,
        percent,
        downloaded: value
            .get("downloaded_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total: value
            .get("total_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        message,
    }
}

fn handle_set_running(
    event_tx: &Sender<Event>,
    st: &mut LoopState,
    id: &str,
    start: bool,
    payload: Option<Value>,
) {
    let label = if start { "启动网络" } else { "停止网络" };
    if let Some(payload) = payload {
        if let Err(e) = pipe_request("sync_instance", &payload) {
            let _ = event_tx.send(Event::Action(ActionResult {
                label: label.to_owned(),
                ok: false,
                message: e,
            }));
            return;
        }
    }
    let command = if start { "start_instance" } else { "stop_instance" };
    match pipe_request(command, &json!({ "instance_id": id })) {
        Ok(_) => {
            st.last_service = None;
            st.last_peers = None;
            st.last_node = None;
            st.last_routes = None;
            st.routes.clear();
            let _ = event_tx.send(Event::Action(ActionResult {
                label: label.to_owned(),
                ok: true,
                message: if start {
                    "网络已启动".to_owned()
                } else {
                    "网络已停止".to_owned()
                },
            }));
        }
        Err(e) => {
            let _ = event_tx.send(Event::Action(ActionResult {
                label: label.to_owned(),
                ok: false,
                message: e,
            }));
        }
    }
}

fn poll_service(event_tx: &Sender<Event>, st: &mut LoopState) {
    let mut status = pipe_request("service_status", &json!({}));
    if status.is_err() && !QUITTING.load(Ordering::Relaxed) {
        // The service may have been shut down by another GUI (the older
        // client asks for shutdown when it quits). Bring it back, rate-limited
        // so a genuinely broken install does not spawn sc.exe every second.
        let due = st
            .last_heal
            .map(|t| t.elapsed() >= Duration::from_secs(15))
            .unwrap_or(true);
        if due {
            st.last_heal = Some(Instant::now());
            if scm_state() == ScmState::Stopped && start_service_direct().is_ok() {
                status = pipe_request("service_status", &json!({}));
                if status.is_ok() {
                    let _ = event_tx.send(Event::Action(ActionResult {
                        label: "后台服务".to_owned(),
                        ok: true,
                        message: "后台服务已自动恢复".to_owned(),
                    }));
                }
            }
        }
    }
    if let Err(e) = status {
        let _ = event_tx.send(Event::Service(ServiceState {
            running: false,
            error: Some(e),
            instances: Vec::new(),
        }));
        return;
    }
    match fetch_instances() {
        Ok(mut instances) => {
            merge_configs(&mut instances, &mut st.cfg_cache);
            if st.active.is_none() {
                st.active = instances.first().map(|i| i.id.clone());
            }
            if let Some(active) = st.active.clone() {
                if !instances.iter().any(|i| i.id == active) {
                    st.active = instances.first().map(|i| i.id.clone());
                }
            }
            st.instances = instances.clone();
            let _ = event_tx.send(Event::Service(ServiceState {
                running: true,
                error: None,
                instances,
            }));
        }
        Err(e) => {
            let _ = event_tx.send(Event::Service(ServiceState {
                running: false,
                error: Some(e),
                instances: Vec::new(),
            }));
        }
    }
}

fn hidden_command(program: &str, args: &[&str]) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScmState {
    Running,
    Stopped,
    Missing,
    Unknown,
}

fn scm_state() -> ScmState {
    let Ok(out) = hidden_command("sc.exe", &["query", SERVICE_NAME]).output() else {
        return ScmState::Unknown;
    };
    if !out.status.success() {
        return ScmState::Missing;
    }
    let text = String::from_utf8_lossy(&out.stdout).to_ascii_uppercase();
    if text.contains("RUNNING") {
        ScmState::Running
    } else if text.contains("STOPPED") {
        ScmState::Stopped
    } else {
        ScmState::Unknown
    }
}

fn wait_service_running(timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        if scm_state() == ScmState::Running {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("后台服务未能启动，请检查 Windows 服务 EasyTierService".to_owned());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn start_service_direct() -> Result<(), String> {
    let out = hidden_command("sc.exe", &["start", SERVICE_NAME])
        .output()
        .map_err(|e| format!("无法调用 sc.exe：{e}"))?;
    if !out.status.success() {
        return Err(format!(
            "启动后台服务失败（sc 退出码 {}）",
            out.status.code().unwrap_or(-1)
        ));
    }
    wait_service_running(Duration::from_secs(5))
}

fn start_service_elevated() -> Result<(), String> {
    let script = "Start-Process powershell.exe -Verb RunAs -Wait -WindowStyle Hidden \
                  -ArgumentList '-NoProfile','-NonInteractive','-Command',\
                  'Start-Service -Name EasyTierService'";
    let status = hidden_command(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", script],
    )
    .status()
    .map_err(|e| format!("无法调用 PowerShell：{e}"))?;
    if !status.success() {
        return Err("管理员授权被取消或服务启动失败".to_owned());
    }
    wait_service_running(Duration::from_secs(8))
}

fn ensure_service(allow_elevation: bool) -> Result<String, String> {
    match scm_state() {
        ScmState::Running => return Ok("后台服务已在运行".to_owned()),
        ScmState::Missing => {
            return Err("后台服务未安装，请重新安装 EasyTier 或手动注册 EasyTierService".to_owned())
        }
        _ => {}
    }
    let mut error = match start_service_direct() {
        Ok(()) => return Ok("后台服务已启动".to_owned()),
        Err(e) => e,
    };
    if allow_elevation {
        match start_service_elevated() {
            Ok(()) => return Ok("后台服务已启动".to_owned()),
            Err(e) => error = format!("{error}；{e}"),
        }
    }
    Err(error)
}

pub(crate) fn pipe_request(command: &str, payload: &Value) -> Result<Value, String> {
    let mut last = String::new();
    for attempt in 0..3 {
        match pipe_request_once(command, payload) {
            Ok(value) => return Ok(value),
            Err((true, message)) => {
                last = message;
                if attempt < 2 {
                    std::thread::sleep(Duration::from_millis(120));
                }
            }
            Err((false, message)) => return Err(message),
        }
    }
    Err(last)
}

fn pipe_request_once(command: &str, payload: &Value) -> Result<Value, (bool, String)> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(PIPE)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                (true, "后台服务未运行：找不到服务管道（服务已停止或未安装）".to_owned())
            } else {
                (true, format!("后台服务不可用：{e}"))
            }
        })?;
    let mut writer = file
        .try_clone()
        .map_err(|e| (false, format!("连接服务失败：{e}")))?;
    let request = json!({
        "protocol_version": 1,
        "request_id": request_id(),
        "command": command,
        "payload": payload,
        "client_id": client_id(),
    });
    let mut line = serde_json::to_vec(&request)
        .map_err(|e| (false, format!("请求序列化失败：{e}")))?;
    line.push(b'\n');
    writer
        .write_all(&line)
        .and_then(|_| writer.flush())
        .map_err(|e| (false, format!("发送请求失败：{e}")))?;
    let mut reader = BufReader::new(file);
    let mut response = String::new();
    reader
        .read_line(&mut response)
        .map_err(|e| (false, format!("读取服务响应失败：{e}")))?;
    if response.trim().is_empty() {
        return Err((false, "服务未返回响应".to_owned()));
    }
    let value: Value =
        serde_json::from_str(&response).map_err(|e| (false, format!("响应解析失败：{e}")))?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let error = &value["error"];
        let message = error["message"]
            .as_str()
            .or_else(|| error.as_str())
            .or_else(|| error["code"].as_str())
            .unwrap_or("服务请求失败")
            .to_owned();
        return Err((false, message));
    }
    Ok(value.get("data").cloned().unwrap_or(Value::Null))
}

fn text_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

pub(crate) fn fetch_instances() -> Result<Vec<Instance>, String> {
    let data = pipe_request("list_instances", &json!({}))?;
    let list = data.as_array().cloned().unwrap_or_default();
    Ok(list
        .iter()
        .map(|v| Instance {
            id: text_field(v, "id"),
            name: text_field(v, "name"),
            rpc_port: v.get("rpc_port").and_then(Value::as_u64).unwrap_or(0) as u16,
            observed: text_field(v, "observed_state"),
            desired: text_field(v, "desired_state"),
            last_error: v
                .get("last_error")
                .and_then(Value::as_str)
                .map(str::to_owned),
            pid: v.get("pid").and_then(Value::as_u64).map(|p| p as u32),
            console_log_level: v
                .get("console_log_level")
                .and_then(Value::as_str)
                .map(str::to_owned),
            config_server: v
                .get("config_server")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            machine_id: v
                .get("machine_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            ..Default::default()
        })
        .collect())
}

#[derive(Clone, Default)]
struct InstanceCfg {
    id: String,
    config_toml: String,
    auto_start: bool,
    remote_manage: bool,
    whitelist: Vec<String>,
    config_server: Option<String>,
    machine_id: Option<String>,
}

fn config_store_path() -> PathBuf {
    std::env::var_os("PROGRAMDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("EasyTier")
        .join("instances.json")
}

fn load_config_file() -> Vec<InstanceCfg> {
    let Ok(bytes) = std::fs::read(config_store_path()) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    value
        .get("instances")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|v| InstanceCfg {
                    id: text_field(v, "id"),
                    config_toml: text_field(v, "config_toml"),
                    auto_start: v.get("auto_start").and_then(Value::as_bool).unwrap_or(false),
                    remote_manage: v
                        .get("remote_manage_enabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    whitelist: v
                        .get("rpc_whitelist_cidrs")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                    config_server: v
                        .get("config_server")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    machine_id: v
                        .get("machine_id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn merge_configs(instances: &mut [Instance], cache: &mut Option<(SystemTime, Vec<InstanceCfg>)>) {
    let stamp = std::fs::metadata(config_store_path())
        .and_then(|m| m.modified())
        .ok();
    let stale = cache
        .as_ref()
        .map(|(cached, _)| stamp != Some(*cached))
        .unwrap_or(true);
    if stale {
        match stamp {
            Some(s) => *cache = Some((s, load_config_file())),
            None => *cache = None,
        }
    }
    let Some((_, cfgs)) = cache.as_ref() else {
        return;
    };
    for instance in instances.iter_mut() {
        if let Some(cfg) = cfgs.iter().find(|c| c.id == instance.id) {
            instance.config_toml = cfg.config_toml.clone();
            instance.auto_start = cfg.auto_start;
            instance.remote_manage = cfg.remote_manage;
            instance.whitelist = cfg.whitelist.clone();
            // Only fall back to instances.json for web-managed fields when
            // running against an older service that omits them from snapshot.
            if instance.config_server.is_none() && cfg.config_toml.is_empty() {
                instance.config_server = cfg.config_server.clone();
                if instance.machine_id.is_none() {
                    instance.machine_id = cfg.machine_id.clone();
                }
            }
        }
    }
}

fn cli_json(portal: &str, sub: &str) -> Result<Value, String> {
    let data = pipe_request(
        "run_cli",
        &json!({ "args": ["-p", portal, "-o", "json", sub] }),
    )?;
    let text = data
        .as_str()
        .ok_or_else(|| "内核未返回数据".to_owned())?;
    let trimmed = text.trim();
    match serde_json::from_str::<Value>(trimmed) {
        Ok(value) => Ok(value),
        Err(e) => {
            let start = trimmed
                .find(['[', '{'])
                .ok_or_else(|| format!("内核数据解析失败：{e}"))?;
            serde_json::from_str::<Value>(&trimmed[start..])
                .map_err(|e| format!("内核数据解析失败：{e}"))
        }
    }
}

fn value_list(value: &Value, key: &str) -> Vec<Value> {
    if let Some(list) = value.as_array() {
        return list.clone();
    }
    value
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn field_number(value: &Value, key: &str) -> f64 {
    match value.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => parse_number(s),
        _ => 0.0,
    }
}

fn parse_number(text: &str) -> f64 {
    let cleaned: String = text
        .chars()
        .skip_while(|c| !c.is_ascii_digit() && *c != '-' && *c != '.')
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    cleaned.parse().unwrap_or(0.0)
}

pub fn parse_bytes(text: &str) -> f64 {
    let lower = text.trim().to_lowercase();
    let mut number = String::new();
    let mut unit = String::new();
    for ch in lower.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            if unit.is_empty() {
                number.push(ch);
            }
        } else if !ch.is_whitespace() {
            unit.push(ch);
        }
    }
    let value: f64 = number.parse().unwrap_or(0.0);
    let mult = match unit.as_str() {
        "kb" | "kib" => 1024.0,
        "mb" | "mib" => 1024.0 * 1024.0,
        "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "tb" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    value * mult
}

fn parse_peers(value: &Value) -> Vec<Peer> {
    value_list(value, "peers")
        .iter()
        .map(|p| Peer {
            hostname: text_field(p, "hostname"),
            ip: text_field(p, "ipv4"),
            cidr: text_field(p, "cidr"),
            cost: match p.get("cost") {
                Some(Value::String(s)) => s.to_lowercase(),
                Some(Value::Number(n)) => n.to_string(),
                _ => String::new(),
            },
            latency: field_number(p, "lat_ms"),
            loss: field_number(p, "loss_rate"),
            rx: match p.get("rx_bytes") {
                Some(Value::String(s)) => parse_bytes(s),
                Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
                _ => 0.0,
            },
            tx: match p.get("tx_bytes") {
                Some(Value::String(s)) => parse_bytes(s),
                Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
                _ => 0.0,
            },
            tunnel: text_field(p, "tunnel_proto"),
            nat_type: text_field(p, "nat_type"),
            id: text_field(p, "id"),
            version: text_field(p, "version"),
        })
        .collect()
}

fn parse_routes(value: &Value) -> Vec<Route> {
    value_list(value, "routes")
        .iter()
        .map(|r| {
            let next_host = text_field(r, "next_hop_hostname");
            let next_ip = text_field(r, "next_hop_ipv4");
            Route {
                ipv4: text_field(r, "ipv4"),
                hostname: text_field(r, "hostname"),
                // Cores around 2.6.x print proxy_cidrs as one comma-separated
                // string; newer ones as a JSON array. Accept both.
                proxy_cidrs: match r.get("proxy_cidrs") {
                    Some(Value::String(s)) => s
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect(),
                    Some(Value::Array(a)) => a
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                    _ => Vec::new(),
                },
                next_hop: if next_host.is_empty() { next_ip } else { next_host },
                hops: field_number(r, "path_len"),
                latency: field_number(r, "path_latency"),
                version: text_field(r, "version"),
            }
        })
        .collect()
}

fn parse_node(value: &Value) -> Option<NodeInfo> {
    let ipv4 = value
        .get("ipv4_addr")
        .or_else(|| value.get("ipv4"))
        .and_then(Value::as_str)?
        .to_owned();
    Some(NodeInfo {
        ipv4,
        hostname: text_field(value, "hostname"),
        version: text_field(value, "version"),
        peer_id: match value.get("peer_id") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        },
    })
}

pub fn format_bytes(bytes: f64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes.max(0.0);
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{:.0} B", value)
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
}

pub fn format_speed(mb_per_s: f32) -> String {
    if mb_per_s >= 1.0 {
        format!("{mb_per_s:.1} MB/s")
    } else if mb_per_s * 1024.0 >= 10.0 {
        format!("{:.0} KB/s", mb_per_s * 1024.0)
    } else {
        format!("{:.1} KB/s", mb_per_s * 1024.0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemotePortForward {
    pub proto: String,
    pub bind_ip: String,
    pub bind_port: u16,
    pub dst_ip: String,
    pub dst_port: u16,
    pub comment: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteSaveMode {
    NoChange,
    HotPatch,
    FullReload,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteConfigEdit {
    pub instance_id: String,
    pub port: u16,
    /// True when the remote instance's config is writable (`RunNetworkInstance` allowed).
    pub can_overwrite: bool,
    /// Read-only display of remote network name (never editable via RPC).
    pub network_name: String,

    // --- Hot-patchable fields (ConfigRpc::PatchConfig, zero downtime, all nodes) ---
    pub hostname: String,
    pub ipv4_addr: String,
    pub ipv4_len: u8,
    pub ipv6_addr: String,
    pub peer_urls: Vec<String>,
    pub mapped_listeners: Vec<String>,
    pub proxy_cidrs: Vec<String>,
    pub routes: Vec<String>,
    pub exit_nodes: Vec<String>,
    pub port_forwards: Vec<RemotePortForward>,
    pub tcp_whitelist: Vec<String>,
    pub udp_whitelist: Vec<String>,
    pub disable_relay_data: bool,
    pub ipv6_public_addr_provider: bool,
    pub ipv6_public_addr_auto: bool,
    pub ipv6_public_addr_prefix: String,

    // --- Full-reload fields (WebClientService::RunNetworkInstance, writable nodes only) ---
    pub dhcp: bool,
    pub listener_urls: Vec<String>,
    pub dev_name: String,
    pub mtu: u32,
    pub latency_first: bool,
    pub enable_exit_node: bool,
    pub no_tun: bool,
    pub use_smoltcp: bool,
    pub disable_ipv6: bool,
    pub enable_kcp_proxy: bool,
    pub disable_kcp_input: bool,
    pub enable_quic_proxy: bool,
    pub disable_quic_input: bool,
    pub disable_p2p: bool,
    pub p2p_only: bool,
    pub lazy_p2p: bool,
    pub need_p2p: bool,
    pub bind_device: bool,
    pub relay_all_peer_rpc: bool,
    pub multi_thread: bool,
    pub enable_relay_network_whitelist: bool,
    pub relay_network_whitelist: Vec<String>,
    pub proxy_forward_by_system: bool,
    pub disable_encryption: bool,
    pub encryption_algorithm: String,
    pub data_compress_algo: i32,
    pub disable_udp_hole_punching: bool,
    pub disable_tcp_hole_punching: bool,
    pub disable_sym_hole_punching: bool,
    pub disable_upnp: bool,
    pub enable_magic_dns: bool,
    pub enable_private_mode: bool,
    pub enable_udp_broadcast_relay: bool,
    pub instance_recv_bps_limit: u64,
    pub enable_socks5: bool,
    pub socks5_port: u16,
    pub enable_vpn_portal: bool,
    pub vpn_portal_listen_port: u16,
    pub vpn_portal_client_network_addr: String,
    pub vpn_portal_client_network_len: u8,
}

impl RemoteConfigEdit {
    pub fn has_full_only_changes(&self, orig: &Self) -> bool {
        self.dhcp != orig.dhcp
            || clean_vec(&self.listener_urls) != clean_vec(&orig.listener_urls)
            || self.dev_name.trim() != orig.dev_name.trim()
            || self.mtu != orig.mtu
            || self.latency_first != orig.latency_first
            || self.enable_exit_node != orig.enable_exit_node
            || self.no_tun != orig.no_tun
            || self.use_smoltcp != orig.use_smoltcp
            || self.disable_ipv6 != orig.disable_ipv6
            || self.enable_kcp_proxy != orig.enable_kcp_proxy
            || self.disable_kcp_input != orig.disable_kcp_input
            || self.enable_quic_proxy != orig.enable_quic_proxy
            || self.disable_quic_input != orig.disable_quic_input
            || self.disable_p2p != orig.disable_p2p
            || self.p2p_only != orig.p2p_only
            || self.lazy_p2p != orig.lazy_p2p
            || self.need_p2p != orig.need_p2p
            || self.bind_device != orig.bind_device
            || self.relay_all_peer_rpc != orig.relay_all_peer_rpc
            || self.multi_thread != orig.multi_thread
            || self.enable_relay_network_whitelist != orig.enable_relay_network_whitelist
            || clean_vec(&self.relay_network_whitelist) != clean_vec(&orig.relay_network_whitelist)
            || self.proxy_forward_by_system != orig.proxy_forward_by_system
            || self.disable_encryption != orig.disable_encryption
            || self.encryption_algorithm.trim() != orig.encryption_algorithm.trim()
            || self.data_compress_algo != orig.data_compress_algo
            || self.disable_udp_hole_punching != orig.disable_udp_hole_punching
            || self.disable_tcp_hole_punching != orig.disable_tcp_hole_punching
            || self.disable_sym_hole_punching != orig.disable_sym_hole_punching
            || self.disable_upnp != orig.disable_upnp
            || self.enable_magic_dns != orig.enable_magic_dns
            || self.enable_private_mode != orig.enable_private_mode
            || self.enable_udp_broadcast_relay != orig.enable_udp_broadcast_relay
            || self.instance_recv_bps_limit != orig.instance_recv_bps_limit
            || self.enable_socks5 != orig.enable_socks5
            || self.socks5_port != orig.socks5_port
            || self.enable_vpn_portal != orig.enable_vpn_portal
            || self.vpn_portal_listen_port != orig.vpn_portal_listen_port
            || self.vpn_portal_client_network_addr.trim()
                != orig.vpn_portal_client_network_addr.trim()
            || self.vpn_portal_client_network_len != orig.vpn_portal_client_network_len
    }

    pub fn has_hot_changes(&self, orig: &Self) -> bool {
        self.hostname != orig.hostname
            || self.ipv4_addr.trim() != orig.ipv4_addr.trim()
            || self.ipv4_len != orig.ipv4_len
            || self.ipv6_addr.trim() != orig.ipv6_addr.trim()
            || clean_vec(&self.peer_urls) != clean_vec(&orig.peer_urls)
            || clean_vec(&self.mapped_listeners) != clean_vec(&orig.mapped_listeners)
            || clean_vec(&self.proxy_cidrs) != clean_vec(&orig.proxy_cidrs)
            || clean_vec(&self.routes) != clean_vec(&orig.routes)
            || clean_vec(&self.exit_nodes) != clean_vec(&orig.exit_nodes)
            || self.port_forwards != orig.port_forwards
            || clean_vec(&self.tcp_whitelist) != clean_vec(&orig.tcp_whitelist)
            || clean_vec(&self.udp_whitelist) != clean_vec(&orig.udp_whitelist)
            || self.disable_relay_data != orig.disable_relay_data
            || self.ipv6_public_addr_provider != orig.ipv6_public_addr_provider
            || self.ipv6_public_addr_auto != orig.ipv6_public_addr_auto
            || self.ipv6_public_addr_prefix.trim() != orig.ipv6_public_addr_prefix.trim()
    }

    pub fn is_dirty(&self, orig: &Self) -> bool {
        self.has_hot_changes(orig) || self.has_full_only_changes(orig)
    }
}

fn clean_vec(xs: &[String]) -> Vec<String> {
    xs.iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn remote_config_load(
    host: &str,
    ports: &[u16],
    scan_default_range: bool,
) -> Result<RemoteConfigEdit, String> {
    let disc = pipe_request(
        "remote_config_auto_discover",
        &json!({
            "host": host,
            "preferred_ports": ports,
            "virtual_ip": host,
            "scan_default_range": scan_default_range,
        }),
    )?;
    let instance_id = text_field(&disc, "instance_id");
    let disc_host = text_field(&disc, "hostname");
    let port = disc
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .or_else(|| ports.first().copied())
        .unwrap_or(15888);
    if instance_id.is_empty() {
        return Err("未返回远端实例 ID".to_owned());
    }

    let raw = pipe_request(
        "remote_config_load",
        &json!({ "host": host, "port": port, "instance_id": instance_id }),
    )?;
    let cfg = raw.get("config").unwrap_or(&raw);
    let can_overwrite = raw.get("can_overwrite").and_then(Value::as_bool).unwrap_or(false);
    let to_str_list_from = |obj: &Value, key: &str| -> Vec<String> {
        obj.get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let bool_field = |key: &str| -> bool {
        cfg.get(key).and_then(Value::as_bool).unwrap_or(false)
    };
    let i32_field = |key: &str, default: i32| -> i32 {
        cfg.get(key)
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok())
            .unwrap_or(default)
    };
    let u16_field = |key: &str, default: u16| -> u16 {
        cfg.get(key)
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or(default)
    };

    let ipv4_raw = text_field(cfg, "virtual_ipv4");
    let net_len_field = cfg
        .get("network_length")
        .and_then(Value::as_u64)
        .and_then(|n| u8::try_from(n).ok())
        .filter(|&n| (1..=32).contains(&n));
    let (ipv4_addr, ipv4_len) = match ipv4_raw.split_once('/') {
        Some((a, l)) => (
            a.trim().to_owned(),
            l.trim().parse::<u8>().unwrap_or(net_len_field.unwrap_or(24)),
        ),
        None => (ipv4_raw.trim().to_owned(), net_len_field.unwrap_or(24)),
    };
    let hostname = {
        let h = text_field(cfg, "hostname");
        if h.is_empty() { disc_host } else { h }
    };
    let port_forwards = cfg
        .get("port_forwards")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| RemotePortForward {
                    proto: {
                        let p = text_field(item, "proto");
                        if p.is_empty() { "tcp".to_owned() } else { p.to_ascii_lowercase() }
                    },
                    bind_ip: text_field(item, "bind_ip"),
                    bind_port: item
                        .get("bind_port")
                        .and_then(Value::as_u64)
                        .and_then(|n| u16::try_from(n).ok())
                        .unwrap_or(0),
                    dst_ip: text_field(item, "dst_ip"),
                    dst_port: item
                        .get("dst_port")
                        .and_then(Value::as_u64)
                        .and_then(|n| u16::try_from(n).ok())
                        .unwrap_or(0),
                    comment: text_field(item, "comment"),
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(RemoteConfigEdit {
        instance_id,
        port,
        can_overwrite,
        network_name: text_field(cfg, "network_name"),

        hostname,
        ipv4_addr,
        ipv4_len,
        ipv6_addr: String::new(),
        peer_urls: to_str_list_from(cfg, "peer_urls"),
        mapped_listeners: to_str_list_from(cfg, "mapped_listeners"),
        proxy_cidrs: to_str_list_from(cfg, "proxy_cidrs"),
        routes: to_str_list_from(cfg, "routes"),
        exit_nodes: to_str_list_from(cfg, "exit_nodes"),
        port_forwards,
        tcp_whitelist: to_str_list_from(&raw, "tcp_whitelist"),
        udp_whitelist: to_str_list_from(&raw, "udp_whitelist"),
        disable_relay_data: bool_field("disable_relay_data"),
        ipv6_public_addr_provider: bool_field("ipv6_public_addr_provider"),
        ipv6_public_addr_auto: bool_field("ipv6_public_addr_auto"),
        ipv6_public_addr_prefix: text_field(cfg, "ipv6_public_addr_prefix"),

        dhcp: bool_field("dhcp"),
        listener_urls: to_str_list_from(cfg, "listener_urls"),
        dev_name: text_field(cfg, "dev_name"),
        mtu: cfg
            .get("mtu")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        latency_first: bool_field("latency_first"),
        enable_exit_node: bool_field("enable_exit_node"),
        no_tun: bool_field("no_tun"),
        use_smoltcp: bool_field("use_smoltcp"),
        disable_ipv6: bool_field("disable_ipv6"),
        enable_kcp_proxy: bool_field("enable_kcp_proxy"),
        disable_kcp_input: bool_field("disable_kcp_input"),
        enable_quic_proxy: bool_field("enable_quic_proxy"),
        disable_quic_input: bool_field("disable_quic_input"),
        disable_p2p: bool_field("disable_p2p"),
        p2p_only: bool_field("p2p_only"),
        lazy_p2p: bool_field("lazy_p2p"),
        need_p2p: bool_field("need_p2p"),
        bind_device: bool_field("bind_device"),
        relay_all_peer_rpc: bool_field("relay_all_peer_rpc"),
        multi_thread: bool_field("multi_thread"),
        enable_relay_network_whitelist: bool_field("enable_relay_network_whitelist"),
        relay_network_whitelist: to_str_list_from(cfg, "relay_network_whitelist"),
        proxy_forward_by_system: bool_field("proxy_forward_by_system"),
        disable_encryption: bool_field("disable_encryption"),
        encryption_algorithm: text_field(cfg, "encryption_algorithm"),
        data_compress_algo: i32_field("data_compress_algo", 1),
        disable_udp_hole_punching: bool_field("disable_udp_hole_punching"),
        disable_tcp_hole_punching: bool_field("disable_tcp_hole_punching"),
        disable_sym_hole_punching: bool_field("disable_sym_hole_punching"),
        disable_upnp: bool_field("disable_upnp"),
        enable_magic_dns: bool_field("enable_magic_dns"),
        enable_private_mode: bool_field("enable_private_mode"),
        enable_udp_broadcast_relay: bool_field("enable_udp_broadcast_relay"),
        instance_recv_bps_limit: cfg
            .get("instance_recv_bps_limit")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        enable_socks5: bool_field("enable_socks5"),
        socks5_port: u16_field("socks5_port", 1080),
        enable_vpn_portal: bool_field("enable_vpn_portal"),
        vpn_portal_listen_port: u16_field("vpn_portal_listen_port", 22022),
        vpn_portal_client_network_addr: text_field(cfg, "vpn_portal_client_network_addr"),
        vpn_portal_client_network_len: cfg
            .get("vpn_portal_client_network_len")
            .and_then(Value::as_u64)
            .and_then(|n| u8::try_from(n).ok())
            .filter(|&n| (1..=32).contains(&n))
            .unwrap_or(24),
    })
}

fn port_forwards_to_json(pfs: &[RemotePortForward]) -> Result<Vec<Value>, String> {
    let mut out = Vec::with_capacity(pfs.len());
    for (idx, pf) in pfs.iter().enumerate() {
        let bind_ip = pf.bind_ip.trim();
        let dst_ip = pf.dst_ip.trim();
        if bind_ip.is_empty() || dst_ip.is_empty() {
            return Err(format!("第 {} 条端口转发规则的监听 IP 或目标 IP 不能为空", idx + 1));
        }
        if pf.bind_port == 0 || pf.dst_port == 0 {
            return Err(format!("第 {} 条端口转发规则的端口必须大于 0", idx + 1));
        }
        let mut entry = json!({
            "proto": if pf.proto.trim().is_empty() { "tcp" } else { pf.proto.trim() },
            "bind_ip": bind_ip,
            "bind_port": pf.bind_port,
            "dst_ip": dst_ip,
            "dst_port": pf.dst_port,
        });
        if !pf.comment.trim().is_empty() {
            entry["comment"] = Value::String(pf.comment.trim().to_owned());
        }
        out.push(entry);
    }
    Ok(out)
}

pub fn remote_config_patch(
    host: &str,
    orig: &RemoteConfigEdit,
    edited: &RemoteConfigEdit,
    persist_to_disk: bool,
) -> Result<RemoteSaveMode, String> {
    if !edited.is_dirty(orig) {
        return Ok(RemoteSaveMode::NoChange);
    }

    let pf_json = port_forwards_to_json(&edited.port_forwards)?;
    let must_reload = edited.has_full_only_changes(orig);
    let use_full_reload = must_reload || (persist_to_disk && orig.can_overwrite);

    if use_full_reload {
        if !orig.can_overwrite {
            return Err("远端实例为只读配置，不支持修改需要重建实例的高级参数（仅支持热更新项）".to_owned());
        }
        let mut updates = serde_json::Map::new();
        let mut set = |k: &str, v: Value| {
            updates.insert(k.to_owned(), v);
        };
        set("hostname", Value::String(edited.hostname.clone()));
        set("dhcp", Value::Bool(edited.dhcp));
        set("virtual_ipv4", Value::String(edited.ipv4_addr.trim().to_owned()));
        set("network_length", json!(i32::from(edited.ipv4_len)));
        set("peer_urls", json!(clean_vec(&edited.peer_urls)));
        set("listener_urls", json!(clean_vec(&edited.listener_urls)));
        set("proxy_cidrs", json!(clean_vec(&edited.proxy_cidrs)));
        let routes = clean_vec(&edited.routes);
        set("enable_manual_routes", Value::Bool(!routes.is_empty()));
        set("routes", json!(routes));
        set("exit_nodes", json!(clean_vec(&edited.exit_nodes)));
        set("mapped_listeners", json!(clean_vec(&edited.mapped_listeners)));
        set("port_forwards", Value::Array(pf_json));
        set("enable_vpn_portal", Value::Bool(edited.enable_vpn_portal));
        set("vpn_portal_listen_port", json!(i32::from(edited.vpn_portal_listen_port)));
        set(
            "vpn_portal_client_network_addr",
            Value::String(edited.vpn_portal_client_network_addr.trim().to_owned()),
        );
        set(
            "vpn_portal_client_network_len",
            json!(i32::from(edited.vpn_portal_client_network_len)),
        );
        set("enable_socks5", Value::Bool(edited.enable_socks5));
        set("socks5_port", json!(i32::from(edited.socks5_port)));
        set("mtu", json!(i32::try_from(edited.mtu).unwrap_or(0)));
        set("dev_name", Value::String(edited.dev_name.trim().to_owned()));
        set("latency_first", Value::Bool(edited.latency_first));
        set("use_smoltcp", Value::Bool(edited.use_smoltcp));
        set("disable_ipv6", Value::Bool(edited.disable_ipv6));
        set("enable_kcp_proxy", Value::Bool(edited.enable_kcp_proxy));
        set("disable_kcp_input", Value::Bool(edited.disable_kcp_input));
        set("enable_quic_proxy", Value::Bool(edited.enable_quic_proxy));
        set("disable_quic_input", Value::Bool(edited.disable_quic_input));
        set("disable_p2p", Value::Bool(edited.disable_p2p));
        set("p2p_only", Value::Bool(edited.p2p_only));
        set("lazy_p2p", Value::Bool(edited.lazy_p2p));
        set("need_p2p", Value::Bool(edited.need_p2p));
        set("bind_device", Value::Bool(edited.bind_device));
        set("no_tun", Value::Bool(edited.no_tun));
        set("enable_exit_node", Value::Bool(edited.enable_exit_node));
        set("relay_all_peer_rpc", Value::Bool(edited.relay_all_peer_rpc));
        set("multi_thread", Value::Bool(edited.multi_thread));
        set(
            "enable_relay_network_whitelist",
            Value::Bool(edited.enable_relay_network_whitelist),
        );
        set(
            "relay_network_whitelist",
            json!(clean_vec(&edited.relay_network_whitelist)),
        );
        set("proxy_forward_by_system", Value::Bool(edited.proxy_forward_by_system));
        set("disable_encryption", Value::Bool(edited.disable_encryption));
        set(
            "encryption_algorithm",
            Value::String(edited.encryption_algorithm.trim().to_owned()),
        );
        set("data_compress_algo", json!(edited.data_compress_algo));
        set("disable_udp_hole_punching", Value::Bool(edited.disable_udp_hole_punching));
        set("disable_tcp_hole_punching", Value::Bool(edited.disable_tcp_hole_punching));
        set("disable_sym_hole_punching", Value::Bool(edited.disable_sym_hole_punching));
        set("disable_upnp", Value::Bool(edited.disable_upnp));
        set("enable_magic_dns", Value::Bool(edited.enable_magic_dns));
        set("enable_private_mode", Value::Bool(edited.enable_private_mode));
        set(
            "enable_udp_broadcast_relay",
            Value::Bool(edited.enable_udp_broadcast_relay),
        );
        set("disable_relay_data", Value::Bool(edited.disable_relay_data));
        set("instance_recv_bps_limit", json!(edited.instance_recv_bps_limit));
        set("ipv6_public_addr_provider", Value::Bool(edited.ipv6_public_addr_provider));
        set("ipv6_public_addr_auto", Value::Bool(edited.ipv6_public_addr_auto));
        set(
            "ipv6_public_addr_prefix",
            Value::String(edited.ipv6_public_addr_prefix.trim().to_owned()),
        );
        pipe_request(
            "remote_config_update",
            &json!({
                "host": host,
                "port": edited.port,
                "instance_id": edited.instance_id,
                "updates": Value::Object(updates),
            }),
        )?;

        // If patch-only fields (ipv6 / tcp_whitelist / udp_whitelist) also changed,
        // retry applying them via PatchConfig after the reloaded instance comes back.
        let mut extra = serde_json::Map::new();
        if edited.ipv6_addr.trim() != orig.ipv6_addr.trim() && !edited.ipv6_addr.trim().is_empty() {
            extra.insert("ipv6".to_owned(), Value::String(edited.ipv6_addr.trim().to_owned()));
        }
        if clean_vec(&edited.tcp_whitelist) != clean_vec(&orig.tcp_whitelist) {
            extra.insert("tcp_whitelist".to_owned(), json!(clean_vec(&edited.tcp_whitelist)));
        }
        if clean_vec(&edited.udp_whitelist) != clean_vec(&orig.udp_whitelist) {
            extra.insert("udp_whitelist".to_owned(), json!(clean_vec(&edited.udp_whitelist)));
        }
        if !extra.is_empty() {
            let patch_host = if !edited.dhcp
                && !edited.ipv4_addr.trim().is_empty()
                && edited.ipv4_addr.trim() != orig.ipv4_addr.trim()
            {
                edited.ipv4_addr.trim()
            } else {
                host
            };
            let payload = json!({
                "host": patch_host,
                "port": edited.port,
                "instance_id": edited.instance_id,
                "patch": Value::Object(extra),
            });
            let mut last_err = None;
            for _ in 0..5 {
                std::thread::sleep(std::time::Duration::from_millis(400));
                match pipe_request("remote_config_patch", &payload) {
                    Ok(_) => {
                        last_err = None;
                        break;
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            if let Some(err) = last_err {
                return Err(format!(
                    "主配置已重载生效，但补写 IPv6/端口白名单失败：{err}"
                ));
            }
        }
        return Ok(RemoteSaveMode::FullReload);
    }

    // Hot-patch path (zero downtime, works on all remote instances)
    let mut patch = serde_json::Map::new();
    if edited.hostname != orig.hostname {
        patch.insert("hostname".to_owned(), Value::String(edited.hostname.clone()));
    }
    if edited.ipv4_addr.trim() != orig.ipv4_addr.trim() || edited.ipv4_len != orig.ipv4_len {
        let ip = edited.ipv4_addr.trim();
        if !ip.is_empty() {
            patch.insert("ipv4".to_owned(), Value::String(format!("{ip}/{}", edited.ipv4_len)));
        }
    }
    if edited.ipv6_addr.trim() != orig.ipv6_addr.trim() && !edited.ipv6_addr.trim().is_empty() {
        patch.insert("ipv6".to_owned(), Value::String(edited.ipv6_addr.trim().to_owned()));
    }

    let orig_peers = clean_vec(&orig.peer_urls);
    let new_peers = clean_vec(&edited.peer_urls);
    if new_peers != orig_peers {
        let removed: Vec<String> = orig_peers
            .iter()
            .filter(|x| !new_peers.contains(x))
            .cloned()
            .collect();
        let added: Vec<String> = new_peers
            .iter()
            .filter(|x| !orig_peers.contains(x))
            .cloned()
            .collect();
        if !removed.is_empty() {
            patch.insert("connectors_remove".to_owned(), json!(removed));
        }
        if !added.is_empty() {
            patch.insert("connectors_add".to_owned(), json!(added));
        }
    }

    let orig_proxies = clean_vec(&orig.proxy_cidrs);
    let new_proxies = clean_vec(&edited.proxy_cidrs);
    if new_proxies != orig_proxies {
        let removed: Vec<String> = orig_proxies
            .iter()
            .filter(|x| !new_proxies.contains(x))
            .cloned()
            .collect();
        let added: Vec<String> = new_proxies
            .iter()
            .filter(|x| !orig_proxies.contains(x))
            .cloned()
            .collect();
        if !removed.is_empty() {
            patch.insert("proxy_networks_remove".to_owned(), json!(removed));
        }
        if !added.is_empty() {
            patch.insert("proxy_networks_add".to_owned(), json!(added));
        }
    }

    let orig_routes = clean_vec(&orig.routes);
    let new_routes = clean_vec(&edited.routes);
    if new_routes != orig_routes {
        patch.insert("routes".to_owned(), json!(new_routes));
    }

    let orig_exits = clean_vec(&orig.exit_nodes);
    let new_exits = clean_vec(&edited.exit_nodes);
    if new_exits != orig_exits {
        patch.insert("exit_nodes".to_owned(), json!(new_exits));
    }

    let orig_mapped = clean_vec(&orig.mapped_listeners);
    let new_mapped = clean_vec(&edited.mapped_listeners);
    if new_mapped != orig_mapped {
        patch.insert("mapped_listeners".to_owned(), json!(new_mapped));
    }

    if edited.port_forwards != orig.port_forwards {
        patch.insert("port_forwards".to_owned(), Value::Array(pf_json));
    }

    let orig_tcp_wl = clean_vec(&orig.tcp_whitelist);
    let new_tcp_wl = clean_vec(&edited.tcp_whitelist);
    if new_tcp_wl != orig_tcp_wl {
        patch.insert("tcp_whitelist".to_owned(), json!(new_tcp_wl));
    }

    let orig_udp_wl = clean_vec(&orig.udp_whitelist);
    let new_udp_wl = clean_vec(&edited.udp_whitelist);
    if new_udp_wl != orig_udp_wl {
        patch.insert("udp_whitelist".to_owned(), json!(new_udp_wl));
    }

    if edited.disable_relay_data != orig.disable_relay_data {
        patch.insert("disable_relay_data".to_owned(), Value::Bool(edited.disable_relay_data));
    }
    if edited.ipv6_public_addr_provider != orig.ipv6_public_addr_provider {
        patch.insert(
            "ipv6_public_addr_provider".to_owned(),
            Value::Bool(edited.ipv6_public_addr_provider),
        );
    }
    if edited.ipv6_public_addr_auto != orig.ipv6_public_addr_auto {
        patch.insert(
            "ipv6_public_addr_auto".to_owned(),
            Value::Bool(edited.ipv6_public_addr_auto),
        );
    }
    if edited.ipv6_public_addr_prefix.trim() != orig.ipv6_public_addr_prefix.trim() {
        patch.insert(
            "ipv6_public_addr_prefix".to_owned(),
            Value::String(edited.ipv6_public_addr_prefix.trim().to_owned()),
        );
    }

    if patch.is_empty() {
        return Ok(RemoteSaveMode::NoChange);
    }
    pipe_request(
        "remote_config_patch",
        &json!({
            "host": host,
            "port": edited.port,
            "instance_id": edited.instance_id,
            "patch": Value::Object(patch),
        }),
    )?;
    Ok(RemoteSaveMode::HotPatch)
}
