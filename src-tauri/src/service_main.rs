#![cfg_attr(not(windows), allow(dead_code))]
mod config_store;
mod ipc;
mod kernel_updater;
#[cfg(feature = "remote-rpc")]
mod remote_rpc;
mod portal_args;
mod runtime_manager;

#[cfg(windows)]
mod windows_service {
    use super::*;
    use ::windows_service::{
        define_windows_service,
        service::{
            ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
            ServiceType,
        },
        service_control_handler::{self, ServiceControlHandlerResult},
        service_dispatcher,
    };
    use std::{
        collections::HashMap,
        fs::{self, OpenOptions},
        io::Write,
        path::PathBuf,
        sync::{Arc, Mutex},
    };

    const TASK_RETENTION_MS: u128 = 10 * 60 * 1000;
    const SERVICE_LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;
    const SERVICE_LOG_BACKUPS: u32 = 4;
    type ServiceLogger = Arc<Mutex<RotatingLog>>;

    #[cfg(feature = "remote-rpc")]
    fn rpc_runtime() -> Result<&'static tokio::runtime::Runtime, String> {
        static RT: std::sync::OnceLock<Result<tokio::runtime::Runtime, String>> =
            std::sync::OnceLock::new();
        let res = RT.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|e| format!("init async runtime failed: {e}"))
        });
        match res {
            Ok(rt) => Ok(rt),
            Err(e) => Err(e.clone()),
        }
    }

    struct RotatingLog {
        path: PathBuf,
        max_bytes: u64,
        backups: u32,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct SYSTEMTIME {
        wYear: u16,
        wMonth: u16,
        wDayOfWeek: u16,
        wDay: u16,
        wHour: u16,
        wMinute: u16,
        wSecond: u16,
        wMilliseconds: u16,
    }
    #[cfg(windows)]
    extern "system" {
        fn GetLocalTime(lpSystemTime: *mut SYSTEMTIME);
    }

    fn local_timestamp() -> String {
        #[cfg(windows)]
        unsafe {
            let mut st = std::mem::zeroed();
            GetLocalTime(&mut st);
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
                st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
            )
        }
        #[cfg(not(windows))]
        {
            task_timestamp().to_string()
        }
    }

    impl RotatingLog {
        fn new() -> Self {
            let dir = std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(PathBuf::from))
                .unwrap_or_else(config_store::data_dir)
                .join("logs");
            Self {
                path: dir.join("service.log"),
                max_bytes: SERVICE_LOG_MAX_BYTES,
                backups: SERVICE_LOG_BACKUPS,
            }
        }

        fn write(&mut self, level: &str, message: &str) {
            let line = format!(
                "{} [{}] {}\r\n",
                local_timestamp(),
                level,
                message.replace(['\r', '\n'], " ")
            );
            let Some(parent) = self.path.parent() else { return };
            if fs::create_dir_all(parent).is_err() { return; }
            let current_len = fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
            if current_len.saturating_add(line.len() as u64) > self.max_bytes {
                for index in (1..=self.backups).rev() {
                    let from = parent.join(format!("service.log.{index}"));
                    let to = parent.join(format!("service.log.{}", index + 1));
                    if index == self.backups { let _ = fs::remove_file(&from); }
                    else { let _ = fs::rename(&from, &to); }
                }
                let _ = fs::rename(&self.path, parent.join("service.log.1"));
            }
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&self.path) {
                let _ = file.write_all(line.as_bytes());
                let _ = file.flush();
            }
        }
    }

    fn service_log(logger: &ServiceLogger, level: &str, message: impl AsRef<str>) {
        if let Ok(mut log) = logger.lock() { log.write(level, message.as_ref()); }
    }

    #[derive(Clone)]
    struct TaskState {
        phase: String,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        percent: Option<u8>,
        message: String,
        result: Option<serde_json::Value>,
        error: Option<String>,
        updated_at: u128,
    }
    type Tasks = Arc<Mutex<HashMap<String, TaskState>>>;

    /// Terminal (completed/failed) tasks are kept only so the frontend can
    /// fetch their final status; prune them once they age out.

    fn task_timestamp() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    }

    fn prune_finished_tasks(tasks: &Tasks) {
        let now = task_timestamp();
        tasks
            .lock()
            .unwrap()
            .retain(|_, t| {
                !matches!(t.phase.as_str(), "completed" | "failed")
                    || now.saturating_sub(t.updated_at) < TASK_RETENTION_MS
            });
    }

    define_windows_service!(ffi_service_main, service_main);

    pub fn run() -> Result<(), String> {
        service_dispatcher::start("EasyTierService", ffi_service_main).map_err(|e| e.to_string())
    }
    fn service_main(args: Vec<std::ffi::OsString>) {
        let logger = Arc::new(Mutex::new(RotatingLog::new()));
        service_log(&logger, "INFO", "EasyTierService starting");
        let stopped = Arc::new(Mutex::new(false));
        let stop_flag = stopped.clone();
        let status_handle =
            match service_control_handler::register("EasyTierService", move |event| match event {
                ServiceControl::Stop | ServiceControl::Shutdown => {
                    *stop_flag.lock().unwrap() = true;
                    ServiceControlHandlerResult::NoError
                }
                _ => ServiceControlHandlerResult::NotImplemented,
            }) {
                Ok(handle) => handle,
                Err(error) => {
                    service_log(&logger, "ERROR", format!("service control handler registration failed: {error}"));
                    return;
                }
            };
        let result = run_service(args, stopped, &status_handle, logger.clone());
        if let Err(error) = result {
            service_log(&logger, "ERROR", &error);
            let _ = status_handle.set_service_status(ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: ServiceState::Stopped,
                controls_accepted: ServiceControlAccept::empty(),
                exit_code: ServiceExitCode::Win32(1),
                checkpoint: 0,
                wait_hint: std::time::Duration::default(),
                process_id: None,
            });
        }
    }

    fn write_startup_error(error: &str) {
        let _ = std::fs::create_dir_all(config_store::data_dir());
        let _ = std::fs::write(
            config_store::data_dir().join("service-startup.log"),
            format!("{error}\n"),
        );
    }

    fn run_service(
        args: Vec<std::ffi::OsString>,
        stopped: Arc<Mutex<bool>>,
        status_handle: &::windows_service::service_control_handler::ServiceStatusHandle,
        logger: ServiceLogger,
    ) -> Result<(), String> {
        service_log(&logger, "INFO", "service control handler registered");
        let stopped_for_ipc = stopped.clone();
        let interactive_sid = args
            .iter()
            .filter_map(|arg| arg.to_str())
            .find_map(|arg| arg.strip_prefix("--interactive-user-sid="))
            .filter(|sid| !sid.trim().is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|exe| exe.parent().map(|dir| dir.join("interactive-user.sid")))
                    .and_then(|path| std::fs::read_to_string(path).ok())
                    .map(|sid| sid.trim().to_string())
                    .filter(|sid| !sid.is_empty())
            })
            .or_else(|| {
                std::fs::read_to_string(config_store::data_dir().join("interactive-user.sid"))
                    .ok()
                    .map(|sid| sid.trim().to_string())
                    .filter(|sid| !sid.is_empty())
            })
            .unwrap_or_else(|| {
                service_log(&logger, "WARN", "missing trusted interactive user SID; fallback to Administrators group (S-1-5-32-544)");
                "S-1-5-32-544".to_string()
            });
        status_handle
            .set_service_status(ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: ServiceState::Running,
                controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
                exit_code: ServiceExitCode::Win32(0),
                checkpoint: 0,
                wait_hint: std::time::Duration::default(),
                process_id: None,
            })
            .map_err(|e| e.to_string())?;
        let state_path = config_store::state_path();
        let state = Arc::new(Mutex::new(config_store::load(&state_path)?));
        let runtime = Arc::new(Mutex::new(runtime_manager::RuntimeManager::new(
            service_core_path(),
        )));
        {
            let configs = state.lock().unwrap().instances.clone();
            let mut manager = runtime.lock().unwrap();
            // A crashed service leaves its core children alive (orphaned but
            // still holding the ports). A healthy orphan (RPC portal already
            // answering) is adopted as-is: killing and restarting it would
            // drop every peer connection and reset traffic for a network that
            // is running perfectly well. Unhealthy or non-running instances
            // get a clean restart — an orphan also proves the network was
            // running, so it is restored even without auto_start; a clean
            // boot only starts auto_start instances.
            use config_store::DesiredState;
            let orphans = find_orphan_cores(&configs);
            let running_ids: Vec<&str> = configs
                .iter()
                .filter(|c| c.desired_state == DesiredState::Running)
                .map(|c| c.id.as_str())
                .collect();
            for (id, pid) in &orphans {
                if !running_ids.contains(&id.as_str()) {
                    // Desired stopped (e.g. the service died between the
                    // user's stop request and the kill): take it down.
                    runtime_manager::terminate_pid(*pid);
                    continue;
                }
                if let Some(config) = configs.iter().find(|c| &c.id == id) {
                    if manager.portal_ready(config) {
                        manager.adopt(config, *pid);
                    }
                }
            }
            for config in configs
                .iter()
                .filter(|c| c.auto_start || c.desired_state == DesiredState::Running)
            {
                if manager.adopted.contains_key(&config.id) {
                    continue;
                }
                // Kill any leftover unhealthy orphan first: it holds the
                // instance's ports and would make a clean restart impossible.
                // An orphan also proves the network was running, so restore
                // it even without auto_start; a clean boot starts both
                // auto_start instances and instances previously left running.
                let orphan = orphans.iter().find(|(id, _)| id == &config.id);
                if let Some((_, pid)) = orphan {
                    runtime_manager::terminate_pid(*pid);
                }
                if config.auto_start || orphan.is_some() || config.desired_state == DesiredState::Running {
                    if let Err(error) = manager.start(config) {
                        state
                            .lock()
                            .unwrap()
                            .instances
                            .iter_mut()
                            .find(|c| c.id == config.id)
                            .map(|c| c.last_error = Some(error));
                    } else {
                        state
                            .lock()
                            .unwrap()
                            .instances
                            .iter_mut()
                            .find(|c| c.id == config.id)
                            .map(|c| c.desired_state = DesiredState::Running);
                    }
                }
            }
            let _ = config_store::save(&state_path, &state.lock().unwrap());
        }
        let tasks: Tasks = Arc::new(Mutex::new(HashMap::new()));
        let update_lock: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        // Watchdog: while the service runs, bring back any network whose core
        // died (crash, OOM kill) instead of just reporting it as stopped.
        {
            let state3 = state.clone();
            let runtime3 = runtime.clone();
            let lock3 = update_lock.clone();
            let stopped3 = stopped_for_ipc.clone();
            let logger3 = logger.clone();
            let tasks3 = tasks.clone();
            std::thread::spawn(move || {
                watchdog(state3, runtime3, lock3, stopped3, logger3, tasks3)
            });
        }
        let state2 = state.clone();
        let runtime2 = runtime.clone();
        let tasks2 = tasks.clone();
        let lock2 = update_lock.clone();
        let stopped2 = stopped_for_ipc.clone();
        let logger2 = logger.clone();
        std::thread::spawn(move || {
            let _ = ipc::serve(
                move |request| {
                    handle(
                        request,
                        &state2,
                        &runtime2,
                        &state_path,
                        &tasks2,
                        &lock2,
                        &stopped2,
                        &logger2,
                    )
                },
                &interactive_sid,
            );
        });
        while !*stopped.lock().unwrap() {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        runtime.lock().unwrap().stop_all();
        service_log(&logger, "INFO", "EasyTierService stopped");
        let _ = status_handle
            .set_service_status(ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: ServiceState::Stopped,
                controls_accepted: ServiceControlAccept::empty(),
                exit_code: ServiceExitCode::Win32(0),
                checkpoint: 0,
                wait_hint: std::time::Duration::default(),
                process_id: None,
            });
        std::process::exit(0);
    }

    fn service_core_path() -> std::path::PathBuf {
        // Mirror the GUI's runtime_dir candidates: the service CWD is
        // System32, so relative lookups must be anchored at the exe dir.
        let mut candidates: Vec<std::path::PathBuf> = Vec::new();
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|p| p.to_path_buf()));
        if let Some(dir) = &exe_dir {
            candidates.push(dir.join("core"));
            candidates.push(dir.join("../core"));
            candidates.push(dir.join("../../../core"));
            candidates.push(dir.join("resources/core"));
            candidates.push(dir.join("../resources/core"));
            candidates.push(dir.join("resources"));
            candidates.push(dir.join("../resources"));
        }
        for c in &candidates {
            let core = c.join("easytier-core.exe");
            if core.exists() {
                return core;
            }
        }
        if let Some(dir) = exe_dir {
            dir.join("core").join("easytier-core.exe")
        } else {
            std::path::PathBuf::from("core/easytier-core.exe")
        }
    }

    /// Find orphaned easytier-core.exe processes still running for any managed
    /// instance — either local staged config (`easytier-{id}.toml`) or
    /// config-server mode (`--machine-id <mid>`). Returns (instance id, pid)
    /// pairs. Orphans prove the network was running when the service died.
    fn find_orphan_cores(configs: &[config_store::InstanceConfig]) -> Vec<(String, u32)> {
        if configs.is_empty() {
            return Vec::new();
        }
        const SCRIPT: &str = "Get-CimInstance Win32_Process -Filter \"Name='easytier-core.exe'\" | \
             ForEach-Object { \"$($_.ProcessId) $($_.CommandLine)\" }";
        let mut command = std::process::Command::new("powershell.exe");
        command
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
        let output = command
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        let mut found: Vec<(String, u32)> = Vec::new();
        for line in output.lines() {
            let trimmed = line.trim();
            let Some((pid_str, cmdline)) = trimmed.split_once(char::is_whitespace) else {
                continue;
            };
            let Ok(pid) = pid_str.parse::<u32>() else {
                continue;
            };
            let cmdline = cmdline.trim();
            for cfg in configs {
                if !runtime_manager::is_valid_instance_id(&cfg.id)
                    || found.iter().any(|f| f.0 == cfg.id)
                {
                    continue;
                }
                let matched = if runtime_manager::effective_config_server(cfg).is_some() {
                    let mid = runtime_manager::effective_machine_id(cfg);
                    runtime_manager::is_valid_machine_id(mid) && cmdline_has_machine_id(cmdline, mid)
                } else {
                    cmdline.contains(&format!("easytier-{}.toml", cfg.id))
                };
                if matched {
                    found.push((cfg.id.clone(), pid));
                    break;
                }
            }
        }
        found
    }

    fn cmdline_has_machine_id(cmdline: &str, mid: &str) -> bool {
        let mut iter = cmdline.split_whitespace();
        while let Some(tok) = iter.next() {
            let clean = tok.trim_matches('"');
            if clean == "--machine-id" {
                if let Some(val) = iter.next() {
                    if val.trim_matches('"') == mid {
                        return true;
                    }
                }
            } else if let Some(val) = clean.strip_prefix("--machine-id=") {
                if val.trim_matches('"') == mid {
                    return true;
                }
            }
        }
        false
    }

    const WATCHDOG_TICK: std::time::Duration = std::time::Duration::from_secs(10);
    const UPDATE_STALL_TIMEOUT_MS: u128 = 180_000;

    /// A blocked update worker can leave its task at a non-terminal phase and
    /// keep update_lock forever, which also disables the watchdog. Fail the
    /// task and release the lock once it makes no progress for a long while.
    fn enforce_update_stall(
        tasks: &Tasks,
        update_lock: &Arc<Mutex<Option<String>>>,
        logger: &ServiceLogger,
    ) {
        let now = task_timestamp();
        let mut stalled: Option<(String, String)> = None;
        {
            let mut guard = tasks.lock().unwrap();
            for (id, task) in guard.iter_mut() {
                if matches!(task.phase.as_str(), "completed" | "failed" | "cancelled") {
                    continue;
                }
                if now.saturating_sub(task.updated_at) < UPDATE_STALL_TIMEOUT_MS {
                    continue;
                }
                stalled = Some((id.clone(), format!("{}: {}", task.phase, task.message)));
                task.phase = "failed".into();
                task.message = "内核更新超时，任务已终止".into();
                task.error = Some("update stalled".into());
                task.updated_at = now;
            }
        }
        if let Some((stalled_id, detail)) = stalled {
            let mut lock = update_lock.lock().unwrap();
            if lock.as_deref() == Some(stalled_id.as_str()) {
                *lock = None;
            }
            service_log(
                logger,
                "ERROR",
                format!("kernel update stalled ({detail}); marked failed and released lock"),
            );
        }
    }
    const RESTART_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
    const RESTART_MAX_MISSES: u32 = 8;
    const RESTART_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(600);

    /// Recover networks whose core process disappeared while
    /// `desired_state` stayed Running. Attempts are throttled and a run of
    /// consecutive failures enters a cooldown so a crashing core cannot turn
    /// into an unbounded restart loop.
    static SYNC_BASELINES: std::sync::LazyLock<Mutex<HashMap<String, String>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

    fn clear_sync_baseline(id: &str) {
        if let Ok(mut map) = SYNC_BASELINES.lock() {
            map.remove(id);
        }
    }

    /// Pull the running core's canonical TOML via local loopback RPC and, if it
    /// diverged from the baseline captured when the instance started (meaning
    /// an external peer modified it via remote RPC), persist it back into
    /// `instances.json` so restarts and the local UI stay in sync.
    #[cfg(feature = "remote-rpc")]
    fn sync_running_config_if_changed(
        state: &Arc<Mutex<config_store::ServiceState>>,
        cfg: &config_store::InstanceConfig,
        logger: &ServiceLogger,
    ) {
        if !cfg.remote_manage_enabled
            || runtime_manager::effective_config_server(cfg).is_some()
            || cfg.rpc_port == 0
        {
            return;
        }
        let Ok(rt) = rpc_runtime() else {
            return;
        };
        let Ok(live_toml) = rt.block_on(remote_rpc::fetch_local_running_toml(cfg.rpc_port)) else {
            return;
        };

        let changed = {
            let mut baselines = SYNC_BASELINES.lock().unwrap();
            match baselines.get(&cfg.id) {
                None => {
                    baselines.insert(cfg.id.clone(), live_toml.clone());
                    false
                }
                Some(prev) if prev == &live_toml => false,
                Some(_) => {
                    baselines.insert(cfg.id.clone(), live_toml.clone());
                    true
                }
            }
        };

        if changed {
            let mut s = state.lock().unwrap();
            if let Some(inst) = s.instances.iter_mut().find(|x| x.id == cfg.id) {
                if inst.config_toml != live_toml {
                    inst.config_toml = live_toml;
                    let state_path = config_store::data_dir().join("instances.json");
                    let _ = config_store::save(&state_path, &s);
                    service_log(
                        logger,
                        "INFO",
                        format!("synced remote-patched config back to instances.json for {}", cfg.id),
                    );
                }
            }
        }
    }

    #[cfg(not(feature = "remote-rpc"))]
    fn sync_running_config_if_changed(
        _state: &Arc<Mutex<config_store::ServiceState>>,
        _cfg: &config_store::InstanceConfig,
        _logger: &ServiceLogger,
    ) {
    }

    fn watchdog(
        state: Arc<Mutex<config_store::ServiceState>>,
        runtime: Arc<Mutex<runtime_manager::RuntimeManager>>,
        update_lock: Arc<Mutex<Option<String>>>,
        stopped: Arc<Mutex<bool>>,
        logger: ServiceLogger,
        tasks: Tasks,
    ) {
        use config_store::DesiredState;
        #[derive(Default)]
        struct Track {
            last_attempt: Option<std::time::Instant>,
            misses: u32,
            cooldown_until: Option<std::time::Instant>,
        }
        let mut track: HashMap<String, Track> = HashMap::new();
        while !*stopped.lock().unwrap() {
            std::thread::sleep(WATCHDOG_TICK);
            if *stopped.lock().unwrap() {
                continue;
            }
            let update_busy = update_lock.lock().unwrap().is_some();
            if update_busy {
                enforce_update_stall(&tasks, &update_lock, &logger);
                continue;
            }
            let desired: Vec<config_store::InstanceConfig> = {
                let s = state.lock().unwrap();
                s.instances
                    .iter()
                    .filter(|c| c.desired_state == DesiredState::Running)
                    .cloned()
                    .collect()
            };
            for cfg in desired {
                if runtime.lock().unwrap().instance_running(&cfg.id) {
                    track.remove(&cfg.id);
                    sync_running_config_if_changed(&state, &cfg, &logger);
                    continue;
                }
                let now = std::time::Instant::now();
                let t = track.entry(cfg.id.clone()).or_default();
                if let Some(until) = t.cooldown_until {
                    if now < until {
                        continue;
                    }
                    t.cooldown_until = None;
                    t.misses = 0;
                }
                if t.last_attempt.map_or(false, |at| now.duration_since(at) < RESTART_MIN_INTERVAL) {
                    continue;
                }
                // Re-check desired_state and start while holding the state
                // lock (same lock order as IPC dispatch: state → runtime).
                // Otherwise a manual stop landing between this pass's snapshot
                // and the restart would be undone: the user's stop sets
                // desired_state=Stopped before killing the core, so holding
                // the lock across check+start makes the pair atomic.
                //
                // Clean up orphans BEFORE acquiring the state lock:
                // find_orphan_cores spawns PowerShell (3-10 s) and must never
                // hold the lock, otherwise every IPC dispatch blocks waiting
                // for it and the service appears dead to the GUI.
                if let Some((_, pid)) = find_orphan_cores(std::slice::from_ref(&cfg))
                    .into_iter()
                    .next()
                {
                    runtime_manager::terminate_pid(pid);
                }
                let s = state.lock().unwrap();
                if !s
                    .instances
                    .iter()
                    .any(|c| c.id == cfg.id && c.desired_state == DesiredState::Running)
                {
                    track.remove(&cfg.id);
                    continue;
                }
                let mut r = runtime.lock().unwrap();
                if let Some(conflict) = runtime_manager::check_dev_name_conflict(&mut r, &s.instances, &cfg) {
                    let message = format!("watchdog recovery blocked for {}: {conflict}", cfg.id);
                    r.errors.insert(cfg.id.clone(), conflict);
                    service_log(&logger, "ERROR", message);
                } else if let Err(e) = r.start(&cfg) {
                    let message = format!("watchdog recovery failed for {}: {e}", cfg.id);
                    r.errors.insert(cfg.id.clone(), format!("自动恢复失败: {e}"));
                    service_log(&logger, "ERROR", message);
                } else {
                    service_log(&logger, "WARN", format!("watchdog recovered instance {}", cfg.id));
                }
                t.last_attempt = Some(now);
                t.misses += 1;
                if t.misses >= RESTART_MAX_MISSES {
                    r.errors.insert(
                        cfg.id.clone(),
                        format!("自动恢复连续 {} 次未成功，暂停 10 分钟后重试", t.misses),
                    );
                    t.cooldown_until = Some(now + RESTART_COOLDOWN);
                }
            }
        }
    }

    const CLIENT_TTL: std::time::Duration = std::time::Duration::from_secs(30);
    const CLIENT_ACTIVE: std::time::Duration = std::time::Duration::from_secs(12);
    static CLIENT_HEARTBEATS: std::sync::OnceLock<
        Mutex<HashMap<String, std::time::Instant>>,
    > = std::sync::OnceLock::new();

    fn note_client(client_id: &str) {
        if client_id.is_empty() {
            return;
        }
        let map = CLIENT_HEARTBEATS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut map = map.lock().unwrap();
        let now = std::time::Instant::now();
        map.retain(|_, seen| now.duration_since(*seen) <= CLIENT_TTL);
        map.insert(client_id.to_owned(), now);
    }

    /// True when some GUI other than the requester has talked to us recently.
    /// Used so one client's quit does not tear down the service under another.
    fn other_client_active(requester: &str) -> bool {
        let Some(map) = CLIENT_HEARTBEATS.get() else {
            return false;
        };
        let map = map.lock().unwrap();
        let now = std::time::Instant::now();
        map.iter()
            .any(|(id, seen)| id != requester && now.duration_since(*seen) <= CLIENT_ACTIVE)
    }

    fn handle(
        req: ipc::Request,
        state: &Arc<Mutex<config_store::ServiceState>>,
        runtime: &Arc<Mutex<runtime_manager::RuntimeManager>>,
        path: &std::path::Path,
        tasks: &Tasks,
        update_lock: &Arc<Mutex<Option<String>>>,
        stopped_opt: &Arc<Mutex<bool>>,
        logger: &ServiceLogger,
    ) -> ipc::Response {
        if req.protocol_version != ipc::PROTOCOL_VERSION {
            return ipc::error(&req, "invalid_request", "unsupported protocol version");
        }
        note_client(&req.client_id);
        let ipc_start = std::time::Instant::now();
        let result = dispatch(&req, state, runtime, tasks, update_lock, stopped_opt, logger);
        let elapsed = ipc_start.elapsed();
        if elapsed > std::time::Duration::from_millis(200) {
            service_log(
                logger,
                "WARN",
                format!(
                    "IPC {} held the state lock for {} ms",
                    req.command,
                    elapsed.as_millis()
                ),
            );
        }
        let response = match result {
            Ok(v) => ipc::response(&req, v),
            Err((c, m)) => ipc::error(&req, c, m),
        };
        if (response.ok || req.command == "start_instance")
            && matches!(
                req.command.as_str(),
                "sync_instance"
                    | "remove_instance"
                    | "start_instance"
                    | "stop_instance"
                    | "stop_all_instances"
                    | "shutdown_service"
                    | "set_auto_start"
            )
        {
            let _ = config_store::save(path, &state.lock().unwrap());
        }
        if let Some(error) = &response.error {
            service_log(logger, "ERROR", format!("IPC {} failed: {}", req.command, error.message));
        }
        response
    }

    fn dispatch(
        req: &ipc::Request,
        state: &Arc<Mutex<config_store::ServiceState>>,
        runtime: &Arc<Mutex<runtime_manager::RuntimeManager>>,
        tasks: &Tasks,
        update_lock: &Arc<Mutex<Option<String>>>,
        stopped_opt: &Arc<Mutex<bool>>,
        logger: &ServiceLogger,
    ) -> Result<serde_json::Value, (&'static str, String)> {
        use config_store::DesiredState;
        service_log(logger, "INFO", format!("IPC request: {}", req.command));
        if update_lock.lock().unwrap().is_some()
            && matches!(
                req.command.as_str(),
                "sync_instance"
                    | "remove_instance"
                    | "start_instance"
                    | "stop_instance"
                    | "set_auto_start"
            )
        {
            return Err(("busy", "kernel update is running".into()));
        }
        match req.command.as_str() {
            "service_status" => {
                Ok(serde_json::json!({"running": true, "protocol_version": ipc::PROTOCOL_VERSION}))
            }
            "list_instances" => {
                let s = state.lock().unwrap();
                let mut r = runtime.lock().unwrap();
                Ok(serde_json::to_value(
                    s.instances
                        .iter()
                        .map(|x| r.snapshot(x))
                        .collect::<Vec<_>>(),
                )
                .unwrap())
            }
            "get_network_logs" => {
                let id = req
                    .payload
                    .get("instance_id")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing instance_id".into()))?;
                {
                    let s = state.lock().unwrap();
                    if !s.instances.iter().any(|c| c.id == id) {
                        return Err(("instance_not_found", "instance not found".into()));
                    }
                }
                Ok(serde_json::json!({"instance_id": id, "text": runtime.lock().unwrap().logs_tail(id)}))
            }
            "clear_network_logs" => {
                let id = req
                    .payload
                    .get("instance_id")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing instance_id".into()))?;
                {
                    let s = state.lock().unwrap();
                    if !s.instances.iter().any(|c| c.id == id) {
                        return Err(("instance_not_found", "instance not found".into()));
                    }
                }
                runtime.lock().unwrap().clear_logs(id);
                Ok(serde_json::json!({"instance_id": id, "cleared": true}))
            }
            "sync_instance" => {
                let mut payload = req.payload.clone();
                if let Some(object) = payload.as_object_mut() {
                    if let Some(instance_id) = object.remove("instance_id") {
                        if let Some(existing) = object.get("id") {
                            if existing != &instance_id {
                                return Err((
                                    "invalid_request",
                                    "id and instance_id do not match".into(),
                                ));
                            }
                        } else {
                            object.insert("id".into(), instance_id);
                        }
                    }
                }
                let mut c: config_store::InstanceConfig = serde_json::from_value(payload)
                    .map_err(|e| ("invalid_request", e.to_string()))?;
                if !runtime_manager::is_valid_instance_id(&c.id) {
                    return Err(("invalid_request", "invalid instance id".into()));
                }
                c.config_server = c
                    .config_server
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                c.machine_id = c
                    .machine_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if let Some(server) = c.config_server.as_deref() {
                    if !runtime_manager::is_valid_config_server(server) {
                        return Err(("invalid_request", "invalid config_server".into()));
                    }
                    let mid = runtime_manager::effective_machine_id(&c);
                    if !runtime_manager::is_valid_machine_id(mid) {
                        return Err(("invalid_request", "invalid machine_id".into()));
                    }
                } else if let Some(mid) = c.machine_id.as_deref() {
                    if !runtime_manager::is_valid_machine_id(mid) {
                        return Err(("invalid_request", "invalid machine_id".into()));
                    }
                }
                let mut s = state.lock().unwrap();
                if c.config_server.is_some() {
                    let mid = runtime_manager::effective_machine_id(&c);
                    let dup = s.instances.iter().any(|x| {
                        x.id != c.id
                            && runtime_manager::effective_config_server(x).is_some()
                            && runtime_manager::effective_machine_id(x) == mid
                    });
                    if dup {
                        return Err((
                            "invalid_request",
                            "duplicate machine_id across web-managed instances".into(),
                        ));
                    }
                }
                if let Some(old) = s.instances.iter_mut().find(|x| x.id == c.id) {
                    // Wipe cached web-pushed configs when switching servers or
                    // leaving web-managed mode so stale TOMLs from the old
                    // server are not loaded on the next start.
                    if old.config_server != c.config_server {
                        runtime_manager::remove_web_cache_dir(&c.id);
                    }
                    *old = c.clone();
                } else {
                    s.instances.push(c.clone());
                }
                clear_sync_baseline(&c.id);
                Ok(serde_json::to_value(c).unwrap())
            }
            "remove_instance" => {
                let id = req
                    .payload
                    .get("instance_id")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing instance_id".into()))?;
                let mut s = state.lock().unwrap();
                if let Some(pos) = s.instances.iter().position(|x| x.id == id) {
                    if runtime.lock().unwrap().instance_running(id) {
                        return Err(("busy", "instance is running".into()));
                    }
                    s.instances.remove(pos);
                    clear_sync_baseline(id);
                    // Drop the retained log/error buffers (up to MAX_LOG_BYTES
                    // each) and any cached web-server configs so deleted
                    // instances leave no residual state.
                    let mut r = runtime.lock().unwrap();
                    r.logs.remove(id);
                    r.errors.remove(id);
                    runtime_manager::remove_web_cache_dir(id);
                    Ok(serde_json::json!({"removed": true}))
                } else {
                    Err(("instance_not_found", "instance not found".into()))
                }
            }
            "start_instance" | "stop_instance" => {
                let id = req
                    .payload
                    .get("instance_id")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing instance_id".into()))?;
                if req.command == "stop_instance" {
                    // Before stopping a remotely managed instance, capture any
                    // recent remote RPC config edits into `instances.json` so
                    // restarting the network never loses them.
                    let cfg_opt = {
                        let s = state.lock().unwrap();
                        s.instances.iter().find(|x| x.id == id).cloned()
                    };
                    if let Some(cfg_snap) = cfg_opt {
                        if runtime.lock().unwrap().instance_running(&cfg_snap.id) {
                            sync_running_config_if_changed(state, &cfg_snap, logger);
                        }
                    }
                    clear_sync_baseline(id);
                } else {
                    clear_sync_baseline(id);
                }
                let mut s = state.lock().unwrap();
                if req.command == "start_instance" {
                    let target = s
                        .instances
                        .iter()
                        .find(|x| x.id == id)
                        .cloned()
                        .ok_or(("instance_not_found", "instance not found".into()))?;
                    let conflict = {
                        let mut r = runtime.lock().unwrap();
                        runtime_manager::check_dev_name_conflict(&mut r, &s.instances, &target)
                    };
                    if let Some(conflict) = conflict {
                        if let Some(c) = s.instances.iter_mut().find(|x| x.id == id) {
                            c.desired_state = DesiredState::Stopped;
                            c.last_error = Some(conflict.clone());
                        }
                        runtime.lock().unwrap().errors.insert(id.to_owned(), conflict.clone());
                        service_log(logger, "ERROR", format!("instance {id} blocked before start: {conflict}"));
                        return Err(("start_failed", conflict));
                    }
                }
                let c = s
                    .instances
                    .iter_mut()
                    .find(|x| x.id == id)
                    .ok_or(("instance_not_found", "instance not found".into()))?;
                if req.command == "start_instance" {
                    c.desired_state = DesiredState::Running;
                    c.last_error = None;
                    service_log(logger, "INFO", format!("starting instance {}", c.id));
                    if let Err(e) = runtime.lock().unwrap().start(c) {
                        c.desired_state = DesiredState::Stopped;
                        c.last_error = Some(e.clone());
                        return Err(("start_failed", e));
                    }
                    // Brief readiness probe: detect immediate startup crashes
                    // (e.g. listener port 11010 already in use) and surface the
                    // root cause directly to the UI instead of silently showing
                    // "Stopped".
                    for _ in 0..4 {
                        {
                            let mut r = runtime.lock().unwrap();
                            if !r.instance_running(&c.id) {
                                drop(r);
                                std::thread::sleep(std::time::Duration::from_millis(80));
                                let mut r = runtime.lock().unwrap();
                                let tail = r.logs_tail(&c.id);
                                let reason = runtime_manager::extract_core_failure_reason(&tail, None);
                                r.errors.insert(c.id.clone(), reason.clone());
                                c.desired_state = DesiredState::Stopped;
                                c.last_error = Some(reason.clone());
                                service_log(
                                    logger,
                                    "ERROR",
                                    format!("instance {} exited during startup: {reason}", c.id),
                                );
                                return Err(("start_failed", reason));
                            }
                            if r.portal_ready(c) {
                                break;
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                } else {
                    c.desired_state = DesiredState::Stopped;
                    c.last_error = None;
                    service_log(logger, "INFO", format!("stopping instance {}", c.id));
                    runtime
                        .lock()
                        .unwrap()
                        .stop(c)
                        .map_err(|e| ("operation_timeout", e))?;
                }
                Ok(serde_json::to_value(runtime.lock().unwrap().snapshot(c)).unwrap())
            }
            "stop_all_instances" => {
                let mut s = state.lock().unwrap();
                for c in s.instances.iter_mut() {
                    if c.desired_state == DesiredState::Running
                        || runtime.lock().unwrap().instance_running(&c.id)
                    {
                        c.desired_state = DesiredState::Stopped;
                        let _ = runtime.lock().unwrap().stop(c);
                    }
                }
                Ok(serde_json::json!({"stopped": true}))
            }
            // GUI quit asks the resident service to shut itself down so the
            // whole stack goes away with the client. The GUI auto-starts the
            // service again on next launch.
            "shutdown_service" => {
                if other_client_active(&req.client_id) {
                    service_log(
                        logger,
                        "INFO",
                        "shutdown_service ignored: another GUI client is active",
                    );
                    return Ok(serde_json::json!({
                        "shutdown": false,
                        "reason": "another client is active",
                    }));
                }
                let mut s = state.lock().unwrap();
                for c in s.instances.iter_mut() {
                    if c.desired_state == DesiredState::Running
                        || runtime.lock().unwrap().instance_running(&c.id)
                    {
                        c.desired_state = DesiredState::Stopped;
                        let _ = runtime.lock().unwrap().stop(c);
                    }
                }
                *stopped_opt.lock().unwrap() = true;
                service_log(logger, "INFO", "service shutdown requested");
                Ok(serde_json::json!({"shutdown": true}))
            }
            "set_auto_start" => {
                let id = req
                    .payload
                    .get("instance_id")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing instance_id".into()))?;
                let enabled = req
                    .payload
                    .get("auto_start")
                    .and_then(|v| v.as_bool())
                    .ok_or(("invalid_request", "missing auto_start".into()))?;
                let mut s = state.lock().unwrap();
                let c = s
                    .instances
                    .iter_mut()
                    .find(|x| x.id == id)
                    .ok_or(("instance_not_found", "instance not found".into()))?;
                c.auto_start = enabled;
                Ok(serde_json::json!({"auto_start": enabled}))
            }
            "run_cli" => {
                let args: Vec<String> = serde_json::from_value(
                    req.payload
                        .get("args")
                        .cloned()
                        .ok_or(("invalid_request", "missing args".into()))?,
                )
                .map_err(|e| ("invalid_request", e.to_string()))?;
                if args.len() > 16 || args.iter().any(|arg| arg.len() > 256 || arg.contains('\0')) {
                    return Err(("invalid_request", "invalid CLI arguments".into()));
                }
                let cli = service_core_path()
                    .parent()
                    .map(|dir| dir.join("easytier-cli.exe"))
                    .ok_or(("core_not_found", "CLI path unavailable".into()))?;
                let mut command = std::process::Command::new(cli);
                command
                    .args(args)
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped());
                #[cfg(windows)]
                std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
                let mut child = command
                    .spawn()
                    .map_err(|e| ("core_not_found", e.to_string()))?;
                // Drain stdout/stderr concurrently so output >4KB cannot fill
                // the pipe buffer and deadlock wait_timeout.
                let stdout_handle = child.stdout.take().map(|mut pipe| {
                    std::thread::spawn(move || {
                        let mut buf = Vec::new();
                        let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
                        buf
                    })
                });
                let stderr_handle = child.stderr.take().map(|mut pipe| {
                    std::thread::spawn(move || {
                        let mut buf = Vec::new();
                        let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
                        buf
                    })
                });
                match wait_timeout::ChildExt::wait_timeout(
                    &mut child,
                    std::time::Duration::from_secs(5),
                )
                .map_err(|e| ("operation_timeout", e.to_string()))?
                {
                    Some(status) => {
                        let stdout = stdout_handle
                            .and_then(|h| h.join().ok())
                            .unwrap_or_default();
                        let stderr = stderr_handle
                            .and_then(|h| h.join().ok())
                            .unwrap_or_default();
                        if status.success() {
                            String::from_utf8(stdout)
                                .map(serde_json::Value::String)
                                .map_err(|e| ("invalid_response", e.to_string()))
                        } else {
                            Err((
                                "operation_failed",
                                String::from_utf8_lossy(&stderr).to_string(),
                            ))
                        }
                    }
                    None => {
                        let _ = child.kill();
                        let _ = child.wait();
                        Err(("operation_timeout", "CLI 查询超时".into()))
                    }
                }
            }
            #[cfg(feature = "remote-rpc")]
            "remote_config_discover" => {
                let host = req
                    .payload
                    .get("host")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing host".into()))?
                    .to_owned();
                let port = req
                    .payload
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .and_then(|p| u16::try_from(p).ok())
                    .ok_or(("invalid_request", "invalid port".into()))?;
                let virtual_ip = req
                    .payload
                    .get("virtual_ip")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&host)
                    .to_owned();
                let rt = rpc_runtime().map_err(|e| ("operation_failed", e))?;
                let info = rt
                    .block_on(remote_rpc::discover_remote_instance(&host, port, &virtual_ip))
                    .map_err(|e| ("operation_failed", e))?;
                serde_json::to_value(info).map_err(|e| ("invalid_response", e.to_string()))
            }
            #[cfg(feature = "remote-rpc")]
            "remote_config_auto_discover" => {
                let host = req
                    .payload
                    .get("host")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing host".into()))?
                    .to_owned();
                let preferred_ports: Vec<u16> = req
                    .payload
                    .get("preferred_ports")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_u64().and_then(|p| u16::try_from(p).ok()))
                            .collect()
                    })
                    .unwrap_or_default();
                let virtual_ip = req
                    .payload
                    .get("virtual_ip")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&host)
                    .to_owned();
                let scan_default_range = req
                    .payload
                    .get("scan_default_range")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let rt = rpc_runtime().map_err(|e| ("operation_failed", e))?;
                let info = rt
                    .block_on(remote_rpc::auto_discover_remote_instance(
                        &host,
                        &preferred_ports,
                        &virtual_ip,
                        scan_default_range,
                    ))
                    .map_err(|e| ("operation_failed", e))?;
                serde_json::to_value(info).map_err(|e| ("invalid_response", e.to_string()))
            }
            #[cfg(feature = "remote-rpc")]
            "remote_config_load" => {
                let host = req
                    .payload
                    .get("host")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing host".into()))?
                    .to_owned();
                let port = req
                    .payload
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .and_then(|p| u16::try_from(p).ok())
                    .ok_or(("invalid_request", "invalid port".into()))?;
                let instance_id = req
                    .payload
                    .get("instance_id")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing instance_id".into()))?
                    .to_owned();
                let rt = rpc_runtime().map_err(|e| ("operation_failed", e))?;
                rt.block_on(remote_rpc::load_remote_config(&host, port, &instance_id))
                    .map_err(|e| ("operation_failed", e))
            }
            #[cfg(feature = "remote-rpc")]
            "remote_config_patch" => {
                let host = req
                    .payload
                    .get("host")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing host".into()))?
                    .to_owned();
                let port = req
                    .payload
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .and_then(|p| u16::try_from(p).ok())
                    .ok_or(("invalid_request", "invalid port".into()))?;
                let instance_id = req
                    .payload
                    .get("instance_id")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing instance_id".into()))?
                    .to_owned();
                let patch = req
                    .payload
                    .get("patch")
                    .cloned()
                    .ok_or(("invalid_request", "missing patch".into()))?;
                let rt = rpc_runtime().map_err(|e| ("operation_failed", e))?;
                rt.block_on(remote_rpc::patch_remote_config(
                    &host,
                    port,
                    &instance_id,
                    patch,
                ))
                .map_err(|e| ("operation_failed", e))
            }
            #[cfg(feature = "remote-rpc")]
            "remote_config_update" => {
                let host = req
                    .payload
                    .get("host")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing host".into()))?
                    .to_owned();
                let port = req
                    .payload
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .and_then(|p| u16::try_from(p).ok())
                    .ok_or(("invalid_request", "invalid port".into()))?;
                let instance_id = req
                    .payload
                    .get("instance_id")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing instance_id".into()))?
                    .to_owned();
                let updates = req
                    .payload
                    .get("updates")
                    .cloned()
                    .ok_or(("invalid_request", "missing updates".into()))?;
                let rt = rpc_runtime().map_err(|e| ("operation_failed", e))?;
                rt.block_on(remote_rpc::update_remote_config(
                    &host,
                    port,
                    &instance_id,
                    updates,
                ))
                .map_err(|e| ("operation_failed", e))
            }
            "get_task_status" => {
                let id = req
                    .payload
                    .get("task_id")
                    .and_then(|v| v.as_str())
                    .ok_or(("invalid_request", "missing task_id".into()))?;
                let task = tasks
                    .lock()
                    .unwrap()
                    .get(id)
                    .cloned()
                    .ok_or(("invalid_request", "task not found".into()))?;
                let progress_obj = serde_json::json!({
                    "phase": task.phase,
                    "downloaded_bytes": task.downloaded_bytes,
                    "total_bytes": task.total_bytes,
                    "percent": task.percent,
                    "message": task.message,
                });
                Ok(serde_json::json!({
                    "task_id": id,
                    "status": task.phase,
                    "phase": task.phase,
                    "downloaded_bytes": task.downloaded_bytes,
                    "total_bytes": task.total_bytes,
                    "percent": task.percent,
                    "message": task.message,
                    "result": task.result,
                    "error": task.error,
                    "progress": progress_obj,
                }))
            }
            "update_kernel" => {
                let proxy = req
                    .payload
                    .get("proxy")
                    .and_then(|v| v.as_str())
                    .unwrap_or("direct")
                    .to_string();
                let target_version = req
                    .payload
                    .get("target_version")
                    .or_else(|| req.payload.get("targetVersion"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let mut busy = update_lock.lock().unwrap();
                if busy.is_some() {
                    return Err(("busy", "kernel update already running".into()));
                }
                let task_id = format!("kernel-{}", task_timestamp());
                *busy = Some(task_id.clone());
                drop(busy);
                prune_finished_tasks(&tasks);
                tasks.lock().unwrap().insert(
                    task_id.clone(),
                    TaskState {
                        phase: "queued".into(),
                        downloaded_bytes: 0,
                        total_bytes: None,
                        percent: Some(0),
                        message: "内核更新已排队".into(),
                        result: None,
                        error: None,
                        updated_at: task_timestamp(),
                    },
                );
                let tasks2 = tasks.clone();
                let state2 = state.clone();
                let runtime2 = runtime.clone();
                let lock2 = update_lock.clone();
                let id2 = task_id.clone();
                let logger2 = ServiceLogger::clone(logger);
                let id3 = task_id.clone();
                let tasks3 = tasks.clone();
                let lock3b = update_lock.clone();
                let logger3 = ServiceLogger::clone(logger);
                std::thread::spawn(move || {
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        run_kernel_update(
                            id2, proxy, target_version, state2, runtime2, tasks2, lock2, &logger2,
                        )
                    }));
                    if outcome.is_err() {
                        set_task(
                            &tasks3,
                            &id3,
                            "failed",
                            "内核更新线程异常退出",
                            0,
                            None,
                            Some("update worker panicked".into()),
                            None,
                        );
                        let mut lock = lock3b.lock().unwrap();
                        if lock.as_deref() == Some(id3.as_str()) {
                            *lock = None;
                        }
                        service_log(&logger3, "ERROR", "kernel update worker panicked");
                    }
                });
                Ok(serde_json::json!({
                    "task_id": task_id,
                    "status": "queued",
                    "progress": {
                        "phase": "queued",
                        "downloaded_bytes": 0,
                        "total_bytes": null,
                        "percent": 0,
                        "message": "内核更新已排队"
                    }
                }))
            }
            "cancel_kernel_update" => {
                kernel_updater::cancel_update();
                let now = task_timestamp();
                for task in tasks.lock().unwrap().values_mut() {
                    if !matches!(task.phase.as_str(), "completed" | "failed" | "cancelled") {
                        task.phase = "cancelled".into();
                        task.message = "用户取消了内核更新".into();
                        task.error = None;
                        task.updated_at = now;
                    }
                }
                service_log(logger, "INFO", "kernel update cancelled by user");
                Ok(serde_json::json!({"cancelled": true}))
            }
            _ => Err(("invalid_request", "unknown command".into())),
        }
    }

    fn set_task(
        tasks: &Tasks,
        id: &str,
        phase: &str,
        message: impl Into<String>,
        downloaded: u64,
        total: Option<u64>,
        error: Option<String>,
        result: Option<serde_json::Value>,
    ) {
        if let Some(task) = tasks.lock().unwrap().get_mut(id) {
            task.phase = phase.into();
            task.message = message.into();
            task.downloaded_bytes = downloaded;
            task.total_bytes = total;
            task.percent = total
                .filter(|v| *v > 0)
                .map(|v| ((downloaded.saturating_mul(100) / v).min(100)) as u8);
            task.error = error;
            task.result = result;
            task.updated_at = task_timestamp();
        }
    }

    fn run_kernel_update(
        task_id: String,
        proxy: String,
        target_version: Option<String>,
        state: Arc<Mutex<config_store::ServiceState>>,
        runtime: Arc<Mutex<runtime_manager::RuntimeManager>>,
        tasks: Tasks,
        update_lock: Arc<Mutex<Option<String>>>,
        logger: &ServiceLogger,
    ) {
        let release_lock = || {
            let mut lock = update_lock.lock().unwrap();
            if lock.as_deref() == Some(task_id.as_str()) {
                *lock = None;
            }
        };
        let finish = |phase: &str,
                      message: String,
                      error: Option<String>,
                      result: Option<serde_json::Value>| {
            let level = if matches!(phase, "failed" | "cancelled") { "ERROR" } else { "INFO" };
            service_log(logger, level, format!("kernel update finished: {phase} - {message}"));
            set_task(&tasks, &task_id, phase, message, 0, None, error, result);
            release_lock();
        };
        let set_phase = |phase: &str, message: &str| {
            set_task(&tasks, &task_id, phase, message, 0, None, None, None);
            service_log(logger, "INFO", format!("kernel update: {phase} - {message}"));
        };
        let core = service_core_path();
        let runtime_dir = match core.parent() {
            Some(path) => path.to_path_buf(),
            None => {
                finish(
                    "failed",
                    "无法确定 core 目录".into(),
                    Some("invalid core path".into()),
                    None,
                );
                return;
            }
        };
        let staged = match kernel_updater::download_and_stage_with_progress(
            &proxy,
            target_version.as_deref(),
            &runtime_dir,
            |phase, message, downloaded, total, file, error| {
                set_task(
                    &tasks, &task_id, phase, message, downloaded, total, error, None,
                );
                if let Some(name) = file {
                    if let Some(task) = tasks.lock().unwrap().get_mut(&task_id) {
                        task.message = format!("{}: {}", task.message, name);
                    }
                }
            },
        ) {
            Ok(path) => path,
            Err(error) => {
                let is_cancel = kernel_updater::is_cancelled() || error.contains("取消");
                finish(
                    if is_cancel { "cancelled" } else { "failed" },
                    if is_cancel { "内核更新已取消".into() } else { "内核下载或校验失败".into() },
                    if is_cancel { None } else { Some(error) },
                    None,
                );
                return;
            }
        };
        if kernel_updater::is_cancelled() {
            let _ = std::fs::remove_dir_all(staged.parent().unwrap_or(&staged));
            finish("cancelled", "内核更新已取消".into(), None, None);
            return;
        }
        let configs = state.lock().unwrap().instances.clone();
        let running: Vec<_> = configs
            .iter()
            .filter(|c| runtime.lock().unwrap().instance_running(&c.id))
            .cloned()
            .collect();
        set_phase(
            "stopping",
            &format!("正在停止运行中的网络（{} 个实例）", running.len()),
        );
        for config in &running {
            if let Err(error) = runtime.lock().unwrap().stop(config) {
                let _ = std::fs::remove_dir_all(staged.parent().unwrap_or(&staged));
                finish("failed", "停止网络失败".into(), Some(error), None);
                return;
            }
        }
        set_phase("installing", "正在替换 EasyTier 内核");
        if let Err(error) = kernel_updater::install(&runtime_dir, &staged) {
            for config in &running {
                let _ = runtime.lock().unwrap().start(config);
            }
            finish("failed", "内核替换失败".into(), Some(error), None);
            return;
        }
        set_phase(
            "restarting",
            &format!("正在恢复原有网络（{} 个实例）", running.len()),
        );
        let mut failures = Vec::new();
        for config in &running {
            if let Err(error) = runtime.lock().unwrap().start(config) {
                service_log(
                    logger,
                    "ERROR",
                    format!("kernel update restart {} failed: {error}", config.id),
                );
                failures.push(format!("{}: {}", config.id, error));
            } else {
                let mut ready = false;
                for _ in 0..8 {
                    if runtime_manager::portal_ready_port(config.rpc_port) {
                        ready = true;
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
                if !ready {
                    service_log(
                        logger,
                        "WARN",
                        format!("kernel update restart {}: portal not ready yet", config.id),
                    );
                }
            }
        }
        let result =
            serde_json::json!({"restarted": running.len() - failures.len(), "failed": failures});
        if !failures.is_empty() {
            finish(
                "completed",
                "内核更新完成，但部分网络恢复失败".into(),
                Some("部分实例重启失败".into()),
                Some(result),
            );
        } else {
            set_task(
                &tasks,
                &task_id,
                "completed",
                "EasyTier 内核更新完成",
                1,
                Some(1),
                None,
                Some(result),
            );
            release_lock();
        }
    }
}

#[cfg(windows)]
fn main() {
    if let Err(e) = windows_service::run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
#[cfg(not(windows))]
fn main() {
    eprintln!("easytier-service is only supported on Windows");
}
