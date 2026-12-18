use crate::config_store::{DesiredState, InstanceConfig};
use serde::Serialize;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
};

pub const MAX_LOG_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound for the log text handed to one IPC response. Must stay well
/// under ipc::MAX_MESSAGE (1 MB): JSON escaping roughly doubles `\n`/`\r`
/// bytes, so 512 KB of raw text serializes to ~1 MB and would trip the
/// write_response size check, silently closing the connection.
pub const LOG_TAIL_MAX_BYTES: usize = 384 * 1024;

/// Bounded readiness probe for an EasyTier RPC portal on localhost.
pub fn portal_ready_port(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(300)).is_ok()
}

#[derive(Debug, Default)]
pub struct LogBuffer {
    text: String,
}

impl LogBuffer {
    pub fn append(&mut self, bytes: &[u8]) {
        self.text.push_str(&String::from_utf8_lossy(bytes));
        if self.text.len() > MAX_LOG_BYTES {
            let mut start = self.text.len() - MAX_LOG_BYTES;
            while start < self.text.len() && !self.text.is_char_boundary(start) {
                start += 1;
            }
            self.text.drain(..start);
        }
    }
    pub fn text(&self) -> String {
        self.text.clone()
    }
    /// Last at most `max_bytes` of the buffer, starting on a line boundary.
    /// Returns (text, truncated) — truncated means older lines were dropped.
    pub fn tail(&self, max_bytes: usize) -> (String, bool) {
        if self.text.len() <= max_bytes {
            return (self.text.clone(), false);
        }
        let mut start = self.text.len() - max_bytes;
        while start < self.text.len() && !self.text.is_char_boundary(start) {
            start += 1;
        }
        // Drop the partial first line so the panel never renders half a log line.
        let cut = match self.text[start..].find('\n') {
            Some(offset) => start + offset + 1,
            None => start,
        };
        (self.text[cut..].to_string(), true)
    }
    pub fn clear(&mut self) {
        self.text.clear();
    }
}

pub type SharedLog = Arc<Mutex<LogBuffer>>;

/// True when the process with this pid still exists and has not exited.
/// Used for adopted cores the service did not spawn itself (it cannot hold
/// a Child handle for those, so liveness is polled by pid).
#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle == 0 {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}
#[cfg(not(windows))]
pub fn process_alive(_pid: u32) -> bool {
    false
}

/// Terminate a process by pid (used for adopted orphan cores).
#[cfg(windows)]
pub fn terminate_pid(pid: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        PROCESS_TERMINATE,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if handle == 0 {
            return;
        }
        TerminateProcess(handle, 1);
        // Bounded wait so a stuck process cannot block the caller forever.
        if WaitForSingleObject(handle, 3000) != WAIT_OBJECT_0 {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        CloseHandle(handle);
    }
}
#[cfg(not(windows))]
pub fn terminate_pid(_pid: u32) {}

pub fn spawn_log_reader<R: Read + Send + 'static>(reader: R, log: SharedLog, stderr: bool) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if stderr {
                        let mut prefixed = b"[stderr] ".to_vec();
                        prefixed.extend_from_slice(&line);
                        log.lock().unwrap().append(&prefixed);
                    } else {
                        log.lock().unwrap().append(&line);
                    }
                }
                Err(_) => break,
            }
        }
    });
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ObservedState {
    Stopped,
    Starting,
    Running,
    Stopping,
    Failed,
}
#[derive(Clone, Debug, Serialize)]
pub struct InstanceSnapshot {
    pub id: String,
    pub name: String,
    pub rpc_port: u16,
    pub desired_state: DesiredState,
    pub observed_state: ObservedState,
    pub pid: Option<u32>,
    pub last_error: Option<String>,
    pub console_log_level: Option<String>,
    pub config_server: Option<String>,
    pub machine_id: Option<String>,
}

pub struct RuntimeManager {
    pub children: HashMap<String, Child>,
    /// Adopted orphan cores (service restart takeover): instances whose core
    /// process was spawned by a previous service generation and is still
    /// healthy. Tracked by pid only — no Child handle is available.
    pub adopted: HashMap<String, u32>,
    pub errors: HashMap<String, String>,
    pub logs: HashMap<String, SharedLog>,
    pub core_path: std::path::PathBuf,
}
pub type SharedRuntime = Arc<Mutex<RuntimeManager>>;

/// Validate a user-supplied console log level and turn it into the core CLI
/// args. easytier 2.6.4 only accepts the level via `--console-log-level`
/// (there is no TOML key), and rejects unknown values, so filter here.
pub fn console_log_level_args(level: Option<&str>) -> Vec<String> {
    const VALID: [&str; 6] = ["off", "error", "warn", "info", "debug", "trace"];
    match level.map(str::trim).filter(|l| !l.is_empty()) {
        Some(l) if VALID.contains(&l.to_lowercase().as_str()) => {
            vec!["--console-log-level".to_string(), l.to_lowercase()]
        }
        _ => Vec::new(),
    }
}

pub fn is_valid_instance_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn is_valid_machine_id(id: &str) -> bool {
    is_valid_instance_id(id)
}

pub fn is_valid_config_server(url: &str) -> bool {
    let trimmed = url.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 256
        && !trimmed.starts_with('-')
        && trimmed.bytes().all(|b| {
            b.is_ascii_graphic()
                && !matches!(
                    b,
                    b'"' | b'\'' | b'`' | b'$' | b';' | b'|' | b'&' | b'<' | b'>' | b'\\'
                )
        })
}

pub fn effective_config_server(cfg: &InstanceConfig) -> Option<&str> {
    cfg.config_server
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn effective_machine_id(cfg: &InstanceConfig) -> &str {
    cfg.machine_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&cfg.id)
}

fn staged_config_path(id: &str) -> Result<std::path::PathBuf, String> {
    if !is_valid_instance_id(id) {
        return Err("invalid_instance_id".into());
    }
    Ok(std::env::temp_dir().join(format!("easytier-{id}.toml")))
}

/// Persistent per-instance cache directory passed via `--config-dir` when
/// running in `--config-server` mode so EasyTier caches server-pushed configs
/// locally and can still bring up the network if the config server is offline
/// on restart.
pub fn web_cache_dir(id: &str) -> Result<std::path::PathBuf, String> {
    if !is_valid_instance_id(id) {
        return Err("invalid_instance_id".into());
    }
    Ok(crate::config_store::data_dir().join("web-cache").join(id))
}

pub fn remove_web_cache_dir(id: &str) {
    if let Ok(dir) = web_cache_dir(id) {
        let _ = fs::remove_dir_all(dir);
    }
}

pub const START_MARKER: &str = "--- [easytier-service] starting instance ---\n";

/// Extract a concise, user-facing failure reason from the current launch's
/// log tail when `easytier-core.exe` exits unexpectedly.
pub fn extract_core_failure_reason(log_text: &str, exit_code: Option<i32>) -> String {
    let section = log_text
        .rsplit_once(START_MARKER)
        .map(|(_, tail)| tail)
        .unwrap_or(log_text);
    let cleaned_lines: Vec<String> = section
        .lines()
        .map(|l| l.strip_prefix("[stderr] ").unwrap_or(l).trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    let joined = cleaned_lines.join("\n");

    // 1. Listener port already in use (e.g. two instances binding 11010/11011).
    if joined.contains("failed to listen on")
        || joined.contains("os error 10048")
        || joined.contains("Only one usage of each socket address")
        || joined.contains("通常每个套接字地址")
    {
        if let Some(addr) = cleaned_lines.iter().find_map(|line| {
            let (_, rest) = line.split_once("failed to listen on ")?;
            let token = rest.split_whitespace().next()?.trim_matches(['"', '\'', ',', ')']);
            (!token.is_empty()).then(|| token.to_owned())
        }) {
            return format!("监听端口被占用（{addr}），请修改监听端口或设为 0");
        }
        return "监听端口被占用，请修改监听端口或设为 0".to_owned();
    }

    // 2. Wintun virtual adapter creation failure.
    let lower = joined.to_ascii_lowercase();
    if joined.contains("Failed to create adapter")
        || (lower.contains("wintun") && (lower.contains("error") || lower.contains("fail") || lower.contains("denied")))
    {
        return "虚拟网卡创建失败（Wintun），请检查虚拟网卡名称（dev_name）是否与其他网络冲突，或重试".to_owned();
    }

    // 3. TOML / CLI config parse error.
    if let Some(line) = cleaned_lines.iter().find(|l| {
        l.contains("TOML parse error")
            || l.contains("failed to parse config")
            || l.contains("invalid config")
    }) {
        let short: String = line.chars().take(120).collect();
        return format!("配置解析失败：{short}");
    }

    // 4. Generic last ERROR / Caused by line from core stderr/stdout.
    //    If the matched line is a summary header ending with ':' (such as
    //    "some instances stopped with errors:" or "Caused by:"), pull in the
    //    following detail lines so the root cause is not truncated away.
    if let Some((idx, line)) = cleaned_lines.iter().enumerate().rev().find(|(_, l)| {
        l.contains("ERROR ") || l.contains("error=") || l.contains("Caused by:") || l.starts_with("Error:")
    }) {
        let detail = line
            .split_once("error=")
            .map(|(_, r)| r.trim())
            .or_else(|| line.split_once("ERROR ").map(|(_, r)| r.trim()))
            .unwrap_or(line.as_str())
            .trim();
        let combined = if detail.is_empty() || detail.ends_with(':') {
            let tail: Vec<&str> = cleaned_lines
                .iter()
                .skip(idx + 1)
                .take(3)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            if tail.is_empty() {
                detail.to_owned()
            } else if detail.eq_ignore_ascii_case("Caused by:") {
                tail.join(" ")
            } else {
                format!("{detail} {}", tail.join(" "))
            }
        } else {
            detail.to_owned()
        };
        let short: String = combined.chars().take(140).collect();
        return format!("内核启动失败：{short}");
    }

    match exit_code {
        Some(code) => format!("内核进程异常退出（退出码 {code}）"),
        None => "内核进程异常退出，请查看日志".to_owned(),
    }
}

impl RuntimeManager {
    pub fn new(core_path: impl Into<std::path::PathBuf>) -> Self {
        Self {
            children: HashMap::new(),
            adopted: HashMap::new(),
            errors: HashMap::new(),
            logs: HashMap::new(),
            core_path: core_path.into(),
        }
    }
    pub fn adopt(&mut self, cfg: &InstanceConfig, pid: u32) {
        self.adopted.insert(cfg.id.clone(), pid);
        self.errors.remove(&cfg.id);
    }
    /// True when the instance currently has a live core process, whether we
    /// spawned it (children) or adopted it (pid-tracked orphans). Exited
    /// children and dead adopted pids are reaped here so callers (snapshot,
    /// watchdog) never mistake a dead core for a running one.
    pub fn instance_running(&mut self, id: &str) -> bool {
        if let Some(child) = self.children.get_mut(id) {
            match child.try_wait() {
                Ok(None) => return true,
                Ok(Some(status)) => {
                    self.children.remove(id);
                    if !self.errors.contains_key(id) {
                        let tail = self.logs_tail(id);
                        let reason = extract_core_failure_reason(&tail, status.code());
                        self.errors.insert(id.to_owned(), reason);
                    }
                }
                Err(_) => {
                    self.children.remove(id);
                }
            }
        }
        match self.adopted.get(id).copied() {
            Some(pid) if process_alive(pid) => true,
            Some(_) => {
                self.adopted.remove(id);
                false
            }
            None => false,
        }
    }
    pub fn snapshot(&mut self, cfg: &InstanceConfig) -> InstanceSnapshot {
        let running = self.instance_running(&cfg.id);
        let error = self
            .errors
            .get(&cfg.id)
            .cloned()
            .or_else(|| cfg.last_error.clone());
        InstanceSnapshot {
            id: cfg.id.clone(),
            name: cfg.name.clone(),
            rpc_port: cfg.rpc_port,
            desired_state: cfg.desired_state,
            observed_state: if running {
                ObservedState::Running
            } else if error.is_some() {
                ObservedState::Failed
            } else {
                ObservedState::Stopped
            },
            pid: self
                .children
                .get(&cfg.id)
                .map(Child::id)
                .or_else(|| self.adopted.get(&cfg.id).copied()),
            last_error: error,
            console_log_level: cfg.console_log_level.clone(),
            config_server: effective_config_server(cfg).map(str::to_owned),
            machine_id: cfg
                .machine_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        }
    }
    pub fn logs(&self, id: &str) -> String {
        self.logs
            .get(id)
            .map(|log| log.lock().unwrap().text())
            .unwrap_or_default()
    }
    /// IPC-safe view of an instance's logs: the recent tail plus a truncation
    /// marker, always small enough for one MAX_MESSAGE-sized response.
    pub fn logs_tail(&self, id: &str) -> String {
        let (text, truncated) = self
            .logs
            .get(id)
            .map(|log| log.lock().unwrap().tail(LOG_TAIL_MAX_BYTES))
            .unwrap_or_default();
        if truncated {
            format!("[更早日志已截断，仅显示最近部分]\n{text}")
        } else {
            text
        }
    }
    pub fn clear_logs(&self, id: &str) {
        if let Some(log) = self.logs.get(id) {
            log.lock().unwrap().clear();
        }
    }
    pub fn start(&mut self, cfg: &InstanceConfig) -> Result<InstanceSnapshot, String> {
        if self.instance_running(&cfg.id) {
            return Ok(self.snapshot(cfg));
        }
        if !self.core_path.exists() {
            return Err("core_not_found".into());
        }
        let mut command = Command::new(&self.core_path);
        if let Some(server) = effective_config_server(cfg) {
            if !is_valid_config_server(server) {
                return Err("invalid_config_server".into());
            }
            let mid = effective_machine_id(cfg);
            if !is_valid_machine_id(mid) {
                return Err("invalid_machine_id".into());
            }
            let cache_dir = web_cache_dir(&cfg.id)?;
            fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
            command
                .arg("--config-server")
                .arg(server)
                .arg("--machine-id")
                .arg(mid)
                .arg("--config-dir")
                .arg(cache_dir);
        } else {
            let path = staged_config_path(&cfg.id)?;
            fs::write(&path, &cfg.config_toml).map_err(|e| e.to_string())?;
            command.arg("--config-file").arg(path);
        }
        command
            .args(crate::portal_args::build_rpc_portal_args(
                cfg.remote_manage_enabled,
                cfg.rpc_port,
                &cfg.rpc_whitelist_cidrs,
            ))
            .args(console_log_level_args(cfg.console_log_level.as_deref()))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        let log = self
            .logs
            .entry(cfg.id.clone())
            .or_insert_with(|| Arc::new(Mutex::new(LogBuffer::default())))
            .clone();
        log.lock().unwrap().append(START_MARKER.as_bytes());
        if let Some(stdout) = child.stdout.take() {
            spawn_log_reader(stdout, log.clone(), false);
        }
        if let Some(stderr) = child.stderr.take() {
            spawn_log_reader(stderr, log, true);
        }
        self.errors.remove(&cfg.id);
        self.children.insert(cfg.id.clone(), child);
        // No readiness wait here: holding the runtime lock for seconds while
        // probing blocked every other IPC request (logs, snapshots, other
        // instances). Callers probe with portal_ready() on their own schedule.
        Ok(self.snapshot(cfg))
    }

    /// Bounded readiness probe for an instance's RPC portal. A plain
    /// `TcpStream::connect` can block for tens of seconds when the listener
    /// is half-dead, and callers hold the runtime lock while probing.
    pub fn portal_ready(&self, cfg: &InstanceConfig) -> bool {
        portal_ready_port(cfg.rpc_port)
    }
    pub fn stop(&mut self, cfg: &InstanceConfig) -> Result<InstanceSnapshot, String> {
        if let Some(mut child) = self.children.remove(&cfg.id) {
            child.kill().map_err(|e| e.to_string())?;
            // Bounded: callers hold the service state lock across stop(), and an
            // unbounded wait on a core stuck in teardown serializes every other
            // IPC request until the GUI times out.
            let _ = wait_timeout::ChildExt::wait_timeout(
                &mut child,
                std::time::Duration::from_secs(3),
            );
        }
        if let Some(pid) = self.adopted.remove(&cfg.id) {
            terminate_pid(pid);
        }
        // Clean up any orphaned Wintun PnP adapter left behind by a forceful
        // termination so restarting with the same dev_name does not fail with
        // "Failed to create adapter". For web-managed instances the adapter
        // names are controlled by the config server, so skip local guessing.
        if effective_config_server(cfg).is_none() {
            let dev_name = extract_dev_name(cfg);
            crate::kernel_updater::cleanup_stale_wintun_adapters(Some(&[dev_name]));
        }
        // The staged config is rewritten on every start; dropping it here
        // keeps the temp dir from accumulating one file per stopped instance.
        if let Ok(path) = staged_config_path(&cfg.id) {
            let _ = fs::remove_file(path);
        }
        self.errors.remove(&cfg.id);
        Ok(self.snapshot(cfg))
    }
    pub fn stop_all(&mut self) {
        let ids: Vec<_> = self.children.keys().cloned().collect();
        for id in ids {
            if let Some(mut child) = self.children.remove(&id) {
                let _ = child.kill();
                let _ = wait_timeout::ChildExt::wait_timeout(
                    &mut child,
                    std::time::Duration::from_secs(3),
                );
            }
            if let Ok(path) = staged_config_path(&id) {
                let _ = fs::remove_file(path);
            }
        }
        for pid in self.adopted.values().copied().collect::<Vec<_>>() {
            terminate_pid(pid);
        }
        self.adopted.clear();
    }
}

/// Returns a user-facing error message if another currently running instance
/// already uses the same local TUN `dev_name`.
pub fn check_dev_name_conflict(
    runtime: &mut RuntimeManager,
    instances: &[InstanceConfig],
    target: &InstanceConfig,
) -> Option<String> {
    if effective_config_server(target).is_some() {
        return None;
    }
    let target_dev = extract_dev_name(target);
    for other in instances {
        if other.id == target.id || effective_config_server(other).is_some() {
            continue;
        }
        if runtime.instance_running(&other.id) && extract_dev_name(other) == target_dev {
            let other_name = other.name.trim();
            let label = if other_name.is_empty() {
                other.id.as_str()
            } else {
                other_name
            };
            return Some(format!(
                "虚拟网卡名称「{target_dev}」已被正在运行的「{label}」占用，请修改本网络的虚拟网卡名称（dev_name）"
            ));
        }
    }
    None
}

fn extract_dev_name(cfg: &InstanceConfig) -> String {
    for line in cfg.config_toml.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("dev_name") {
            let rest = rest.trim_start();
            if let Some(val) = rest.strip_prefix('=') {
                let name = val.trim().trim_matches('"').trim_matches('\'').trim();
                if !name.is_empty() {
                    return name.to_owned();
                }
            }
        }
    }
    let safe: String = cfg
        .id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect();
    if safe.is_empty() {
        "et_default".to_owned()
    } else {
        format!("et_{safe}")
    }
}
