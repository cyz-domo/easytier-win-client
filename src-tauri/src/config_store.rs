use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstanceConfig {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub config_toml: String,
    pub rpc_port: u16,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default)]
    pub desired_state: DesiredState,
    #[serde(default)]
    pub last_error: Option<String>,
    /// When true the core RPC portal listens on 0.0.0.0 so other nodes on
    /// the virtual network can manage this instance's config remotely.
    #[serde(default)]
    pub remote_manage_enabled: bool,
    /// CIDRs allowed to reach the RPC portal when remote management is on.
    /// Loopback is always appended by the launcher; user supplies virtual
    /// network segments only.
    #[serde(default)]
    pub rpc_whitelist_cidrs: Vec<String>,
    /// easytier-core `--console-log-level` value (off/error/warn/info/debug/
    /// trace). None keeps the kernel default; the level is a CLI arg only in
    /// easytier 2.6.4, so it must be passed when spawning the core process.
    #[serde(default)]
    pub console_log_level: Option<String>,
    /// Optional EasyTier web config server address (e.g.
    /// `udp://127.0.0.1:22020/admin` or username shorthand). When non-empty,
    /// the core is launched with `--config-server` and `--machine-id` instead
    /// of `--config-file`.
    #[serde(default)]
    pub config_server: Option<String>,
    /// Persistent `--machine-id` used when `config_server` is configured.
    /// Defaults to `id` when omitted or blank.
    #[serde(default)]
    pub machine_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DesiredState {
    #[default]
    Stopped,
    Running,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ServiceState {
    #[serde(default)]
    pub instances: Vec<InstanceConfig>,
}

pub fn data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("PROGRAMDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
            .join("EasyTier")
    }
    #[cfg(not(windows))]
    {
        std::env::temp_dir().join("easytier")
    }
}

pub fn load(path: &Path) -> Result<ServiceState, String> {
    if !path.exists() {
        return Ok(ServiceState::default());
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| format!("invalid configuration: {e}"))
}

pub fn save(path: &Path, value: &ServiceState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    let mut file = fs::File::create(&tmp).map_err(|e| e.to_string())?;
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    fs::rename(&tmp, path)
        .or_else(|_| {
            let _ = fs::remove_file(path);
            fs::rename(&tmp, path)
        })
        .map_err(|e| e.to_string())
}

pub fn state_path() -> PathBuf {
    data_dir().join("instances.json")
}
