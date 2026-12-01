use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

const OWNER: &str = "EasyTier";
const REPO: &str = "EasyTier";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "EasyTierNative";
const PROBE_REQUEST: &[u8] =
    b"CONNECT api.github.com:443 HTTP/1.1\r\nHost: api.github.com:443\r\n\r\n";

#[derive(Clone, Debug, Default)]
pub struct ReleaseInfo {
    pub latest: Option<String>,
    pub versions: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct LocalProxy {
    pub addr: String,
    pub label: String,
}

impl LocalProxy {
    pub fn display_label(&self) -> &str {
        if !crate::i18n::is_en() {
            return &self.label;
        }
        match self.label.as_str() {
            "系统代理" => "System Proxy",
            "v2rayN 混合端口" => "v2rayN Mixed",
            "HTTP 代理" => "HTTP Proxy",
            other => other,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Autostart {
    pub enabled: bool,
    pub path: String,
    pub minimized: bool,
}

const COMMON_PROXY_PORTS: &[(u16, &str)] = &[
    (7890, "Clash / Mihomo"),
    (7897, "Clash Verge"),
    (10808, "v2rayN 混合端口"),
    (10809, "v2rayN HTTP"),
    (1087, "v2rayN"),
    (3128, "Squid"),
    (8080, "HTTP 代理"),
];

pub fn check_releases(proxy: &str) -> Result<ReleaseInfo, String> {
    let raw = format!("https://api.github.com/repos/{OWNER}/{REPO}/releases?per_page=25");
    let url = build_url(proxy, &raw);
    let agent = build_agent(proxy)?;
    let body = agent
        .get(&url)
        .set("User-Agent", "easytier-native-client")
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("请求 GitHub Release 失败：{e}"))?
        .into_string()
        .map_err(|e| format!("读取 Release 响应失败：{e}"))?;
    let releases: Vec<serde_json::Value> =
        serde_json::from_str(&body).map_err(|e| format!("解析 Release 列表失败：{e}"))?;
    let stem = "easytier-windows-x86_64";
    let mut info = ReleaseInfo::default();
    for release in &releases {
        if release.get("draft").and_then(serde_json::Value::as_bool) == Some(true) {
            continue;
        }
        let Some(tag) = release.get("tag_name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let ver = tag.trim_start_matches('v');
        let expected = format!("{stem}-v{ver}.zip");
        let has_asset = release
            .get("assets")
            .and_then(serde_json::Value::as_array)
            .map(|assets| {
                assets.iter().any(|a| {
                    a.get("name").and_then(serde_json::Value::as_str) == Some(expected.as_str())
                })
            })
            .unwrap_or(false);
        if !has_asset {
            continue;
        }
        let prerelease =
            release.get("prerelease").and_then(serde_json::Value::as_bool) == Some(true);
        if info.latest.is_none() && !prerelease {
            info.latest = Some(tag.to_owned());
        }
        info.versions.push(tag.to_owned());
    }
    Ok(info)
}

pub(crate) fn build_url(proxy: &str, raw: &str) -> String {
    let proxy = proxy.trim().trim_end_matches('/');
    if proxy.is_empty() || proxy == "direct" || proxy.starts_with("local:") {
        raw.to_owned()
    } else {
        format!("{proxy}/{raw}")
    }
}

fn agent_builder(proxy: &str) -> Result<ureq::AgentBuilder, String> {
    let mut builder = ureq::AgentBuilder::new();
    if let Some(addr) = proxy.trim().strip_prefix("local:") {
        let addr = addr.trim();
        if !addr.is_empty() {
            let proxy = ureq::Proxy::new(addr).map_err(|e| format!("本地代理地址无效：{e}"))?;
            builder = builder.proxy(proxy);
        }
    }
    Ok(builder)
}

pub(crate) fn build_agent(proxy: &str) -> Result<ureq::Agent, String> {
    Ok(agent_builder(proxy)?.timeout(Duration::from_secs(20)).build())
}

/// Bulk downloads need a per-read timeout: a whole-request timeout kills slow
/// but healthy transfers of multi-megabyte installers.
pub(crate) fn build_download_agent(proxy: &str) -> Result<ureq::Agent, String> {
    Ok(agent_builder(proxy)?
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .build())
}

pub fn detect_local_proxies() -> Vec<LocalProxy> {
    let mut found: Vec<LocalProxy> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Some(addr) = system_proxy() {
        if probe(&addr) && seen.insert(addr.clone()) {
            found.push(LocalProxy {
                addr,
                label: "系统代理".to_owned(),
            });
        }
    }
    for (port, label) in COMMON_PROXY_PORTS {
        let addr = format!("127.0.0.1:{port}");
        if seen.contains(&addr) {
            continue;
        }
        if probe(&addr) {
            seen.insert(addr.clone());
            found.push(LocalProxy {
                addr,
                label: (*label).to_owned(),
            });
        }
    }
    found
}

fn hidden_reg(args: &[&str]) -> Command {
    let mut cmd = Command::new("reg");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn system_proxy_enabled() -> bool {
    let Ok(out) = hidden_reg(&[
        "query",
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        "/v",
        "ProxyEnable",
    ])
    .output() else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("ProxyEnable") else {
            continue;
        };
        let Some(idx) = rest.find("REG_DWORD") else {
            continue;
        };
        let raw = rest[idx + "REG_DWORD".len()..].trim();
        let val = raw
            .strip_prefix("0x")
            .or_else(|| raw.strip_prefix("0X"))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .or_else(|| raw.parse::<u32>().ok())
            .unwrap_or(0);
        return val != 0;
    }
    false
}

fn system_proxy() -> Option<String> {
    if !system_proxy_enabled() {
        return None;
    }
    let out = hidden_reg(&[
        "query",
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        "/v",
        "ProxyServer",
    ])
    .output()
    .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("ProxyServer") else {
            continue;
        };
        let Some(idx) = rest.find("REG_SZ") else {
            continue;
        };
        let value = rest[idx + "REG_SZ".len()..].trim();
        let candidate = value
            .split(';')
            .find_map(|part| part.trim().strip_prefix("http="))
            .or_else(|| value.split(';').next())
            .map(str::trim)
            .unwrap_or("");
        let candidate = candidate.trim_start_matches("http://").to_owned();
        if !candidate.is_empty() {
            return Some(candidate);
        }
    }
    None
}

fn probe(addr: &str) -> bool {
    let Ok(mut targets) = addr.to_socket_addrs() else {
        return false;
    };
    let Some(target) = targets.next() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&target, Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_read_timeout(Some(Duration::from_millis(600)));
    if stream.write_all(PROBE_REQUEST).is_err() {
        return false;
    }
    // A plain HTTP server answers CONNECT with 4xx; only a proxy tunnel
    // replies 200, so the status line must contain it.
    let mut buf = [0u8; 24];
    match stream.read(&mut buf) {
        Ok(n) if n >= 13 => {
            buf[..n].starts_with(b"HTTP/1.") && buf[..n].windows(4).any(|w| w == b" 200")
        }
        _ => false,
    }
}

pub fn read_autostart() -> Autostart {
    let mut state = Autostart::default();
    let Ok(out) = hidden_reg(&["query", RUN_KEY, "/v", VALUE_NAME]).output() else {
        return state;
    };
    if !out.status.success() {
        return state;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix(VALUE_NAME) else {
            continue;
        };
        let Some(idx) = rest.find("REG_SZ") else {
            continue;
        };
        let value = rest[idx + "REG_SZ".len()..].trim();
        state.enabled = true;
        let lower = value.to_lowercase();
        state.minimized = lower.contains("--minimized")
            || (lower.contains("--tray") && !lower.contains("--show"));
        state.path = if let Some(rest) = value.strip_prefix('"') {
            rest.split('"').next().unwrap_or("").to_owned()
        } else {
            value.split_whitespace().next().unwrap_or("").to_owned()
        };
        break;
    }
    state
}

fn ui_settings_path() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("EasyTierNative")
        .join("settings.json")
}

fn load_ui_settings() -> serde_json::Value {
    std::fs::read(ui_settings_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}))
}

pub fn read_theme_mode() -> Option<String> {
    load_ui_settings()
        .get("theme")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

pub fn write_theme_mode(mode: &str) {
    write_setting("theme", serde_json::Value::String(mode.to_owned()));
}

/// Visible member-table columns, stored as stable keys (see `PeerCol::key`).
pub fn read_peer_cols() -> Option<Vec<String>> {
    Some(
        load_ui_settings()
            .get("peer_cols")?
            .as_array()?
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect(),
    )
}

pub fn write_peer_cols(keys: &[String]) {
    write_setting(
        "peer_cols",
        serde_json::Value::Array(
            keys.iter()
                .map(|k| serde_json::Value::String(k.clone()))
                .collect(),
        ),
    );
}

/// Network the tray helper should act on when no UI is open.
pub fn read_active_id() -> Option<String> {
    load_ui_settings()
        .get("active_id")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

pub fn write_active_id(id: &str) {
    write_setting("active_id", serde_json::Value::String(id.to_owned()));
}

/// Version the user chose to skip; auto checks stay quiet for it while a
/// manual check still reports it.
pub fn read_skip_version() -> Option<String> {
    load_ui_settings()
        .get("skip_version")
        .and_then(serde_json::Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

pub fn write_skip_version(version: &str) {
    write_setting("skip_version", serde_json::Value::String(version.to_owned()));
}

pub fn read_language() -> String {
    load_ui_settings()
        .get("language")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("zh")
        .to_owned()
}

pub fn write_language(lang: &str) {
    write_setting("language", serde_json::Value::String(lang.to_owned()));
}

/// Per-instance traffic baseline so the session totals and recent 60s speed
/// curve survive a UI restart or instance switch. `last_rx`/`last_tx` are the
/// peer counter sums at save time; the next start adds the gap since then.
#[derive(Clone, Default)]
pub struct TrafficSnapshot {
    pub rx: f64,
    pub tx: f64,
    pub last_rx: f64,
    pub last_tx: f64,
    pub history: Vec<(f32, f32)>,
}

fn traffic_path() -> PathBuf {
    ui_settings_path().with_file_name("traffic.json")
}

pub fn read_traffic() -> std::collections::HashMap<String, TrafficSnapshot> {
    let mut map = std::collections::HashMap::new();
    let Ok(bytes) = std::fs::read(traffic_path()) else {
        return map;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return map;
    };
    let Some(entries) = value.as_object() else {
        return map;
    };
    for (id, item) in entries {
        let num = |key: &str| item.get(key).and_then(serde_json::Value::as_f64).unwrap_or(0.0);
        let history: Vec<(f32, f32)> = item
            .get("history")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|pair| {
                        let p = pair.as_array()?;
                        let rx = p.first()?.as_f64()? as f32;
                        let tx = p.get(1)?.as_f64()? as f32;
                        if rx.is_finite() && tx.is_finite() {
                            Some((rx.max(0.0), tx.max(0.0)))
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        map.insert(
            id.clone(),
            TrafficSnapshot {
                rx: num("rx"),
                tx: num("tx"),
                last_rx: num("last_rx"),
                last_tx: num("last_tx"),
                history,
            },
        );
    }
    map
}

pub fn write_traffic(map: &std::collections::HashMap<String, TrafficSnapshot>) {
    let mut entries = serde_json::Map::new();
    for (id, snap) in map {
        let hist: Vec<serde_json::Value> = snap
            .history
            .iter()
            .rev()
            .take(30)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|(rx, tx)| serde_json::json!([rx, tx]))
            .collect();
        entries.insert(
            id.clone(),
            serde_json::json!({
                "rx": snap.rx,
                "tx": snap.tx,
                "last_rx": snap.last_rx,
                "last_tx": snap.last_tx,
                "history": hist,
            }),
        );
    }
    let path = traffic_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&serde_json::Value::Object(entries)) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &bytes).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
            return;
        }
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::write(path, bytes);
    }
}

fn write_setting(key: &str, value: serde_json::Value) {
    let mut settings = load_ui_settings();
    if let Some(obj) = settings.as_object_mut() {
        obj.insert(key.to_owned(), value);
    }
    let path = ui_settings_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&settings) {
        // The tray helper writes the same file from another process; a plain
        // truncate could leave a half-written file that resets every setting,
        // so publish atomically via a sibling temp file.
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &bytes).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
            return;
        }
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::write(path, bytes);
    }
}

pub fn write_autostart(enabled: bool, minimized: bool) -> Result<(), String> {
    if enabled {
        let exe = std::env::current_exe().map_err(|e| format!("获取程序路径失败：{e}"))?;
        let value = if minimized {
            format!("\"{}\" --tray", exe.display())
        } else {
            format!("\"{}\" --tray --show", exe.display())
        };
        let out = hidden_reg(&[
            "add", RUN_KEY, "/v", VALUE_NAME, "/t", "REG_SZ", "/d", value.as_str(), "/f",
        ])
        .output()
        .map_err(|e| format!("写入自启动失败：{e}"))?;
        if !out.status.success() {
            return Err(format!(
                "写入自启动失败：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    } else {
        let _ = hidden_reg(&["delete", RUN_KEY, "/v", VALUE_NAME, "/f"]).output();
    }
    Ok(())
}
