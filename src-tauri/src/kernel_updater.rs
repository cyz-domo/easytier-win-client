use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};
use zip::ZipArchive;

static CANCEL_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn reset_cancel() {
    CANCEL_REQUESTED.store(false, Ordering::SeqCst);
}

pub fn cancel_update() {
    CANCEL_REQUESTED.store(true, Ordering::SeqCst);
}

pub fn is_cancelled() -> bool {
    CANCEL_REQUESTED.load(Ordering::SeqCst)
}

const OWNER: &str = "EasyTier";
const REPO: &str = "EasyTier";
pub const CURRENT_VERSION: &str = "2.6.4";

#[derive(Clone, Serialize, Deserialize)]
pub struct KernelUpdateInfo {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub asset_name: Option<String>,
    pub update_available: bool,
    pub available_versions: Option<Vec<String>>,
    pub error: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct KernelUpdateProgress {
    pub phase: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<u8>,
    pub current_file: Option<String>,
    pub message: String,
    pub error: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
}

pub fn emit_progress(
    app: &AppHandle,
    phase: &str,
    message: impl Into<String>,
    downloaded: u64,
    total: Option<u64>,
    file: Option<String>,
    error: Option<String>,
) {
    let percent = total
        .filter(|x| *x > 0)
        .map(|x| ((downloaded.saturating_mul(100) / x).min(100)) as u8);
    let _ = app.emit(
        "kernel-update-progress",
        KernelUpdateProgress {
            phase: phase.into(),
            downloaded_bytes: downloaded,
            total_bytes: total,
            percent,
            current_file: file,
            message: message.into(),
            error,
        },
    );
}

pub fn asset_for_target() -> Result<&'static str, String> {
    if cfg!(target_arch = "x86_64") {
        Ok("easytier-windows-x86_64")
    } else if cfg!(target_arch = "aarch64") {
        Ok("easytier-windows-arm64")
    } else {
        Err(format!("不支持的 Windows 架构：{}", std::env::consts::ARCH))
    }
}

fn release_version(tag: &str) -> String {
    tag.strip_prefix('v').unwrap_or(tag).to_string()
}

/// A local forward proxy (Clash/v2rayN/etc.) is expressed as `local:host:port`
/// so it stays distinguishable from a GitHub mirror prefix in the same string
/// IPC field. Mirrors prepend their URL; local proxies configure reqwest.
fn local_proxy_addr(proxy: &str) -> Option<String> {
    proxy
        .trim()
        .strip_prefix("local:")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn build_client(proxy: &str, timeout: Duration) -> Result<Client, String> {
    let mut builder = Client::builder().timeout(timeout);
    if let Some(addr) = local_proxy_addr(proxy) {
        let url = if addr.contains("://") {
            addr
        } else {
            format!("http://{addr}")
        };
        let parsed = reqwest::Url::parse(&url).map_err(|e| format!("本地代理地址无效：{e}"))?;
        let forward = reqwest::Proxy::all(parsed).map_err(|e| format!("本地代理地址无效：{e}"))?;
        builder = builder.proxy(forward);
    }
    builder.build().map_err(|e| e.to_string())
}

/// Download client uses connect + per-read timeouts instead of a short total
/// request timeout, so slow links won't abort mid-archive after 30 seconds.
fn build_download_client(proxy: &str) -> Result<Client, String> {
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60));
    if let Some(addr) = local_proxy_addr(proxy) {
        let url = if addr.contains("://") {
            addr
        } else {
            format!("http://{addr}")
        };
        let parsed = reqwest::Url::parse(&url).map_err(|e| format!("本地代理地址无效：{e}"))?;
        let forward = reqwest::Proxy::all(parsed).map_err(|e| format!("本地代理地址无效：{e}"))?;
        builder = builder.proxy(forward);
    }
    builder.build().map_err(|e| e.to_string())
}

pub fn build_download_url(proxy: &str, raw: &str) -> Result<String, String> {
    let proxy = proxy.trim().trim_end_matches('/');
    if proxy.is_empty() || proxy == "direct" || local_proxy_addr(proxy).is_some() {
        return Ok(raw.to_string());
    }
    let parsed = reqwest::Url::parse(proxy).map_err(|e| format!("代理地址无效：{e}"))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("代理地址必须使用 http 或 https".into());
    }
    Ok(format!("{proxy}/{raw}"))
}

fn fetch_release(client: &Client, proxy: &str) -> Result<Release, String> {
    let api = build_download_url(
        proxy,
        &format!("https://api.github.com/repos/{OWNER}/{REPO}/releases/latest"),
    )?;
    client
        .get(api)
        .header("User-Agent", "easytier-win-client")
        .send()
        .map_err(|e| format!("请求 GitHub Release 失败：{e}"))?
        .error_for_status()
        .map_err(|e| format!("GitHub Release 响应错误：{e}"))?
        .json()
        .map_err(|e| format!("解析 Release 信息失败：{e}"))
}

pub fn fetch_release_by_tag(client: &Client, proxy: &str, tag: &str) -> Result<Release, String> {
    let tag = tag.trim();
    let tag_with_v = if tag.starts_with('v') {
        tag.to_string()
    } else {
        format!("v{tag}")
    };
    let api = build_download_url(
        proxy,
        &format!("https://api.github.com/repos/{OWNER}/{REPO}/releases/tags/{tag_with_v}"),
    )?;
    let res = client
        .get(&api)
        .header("User-Agent", "easytier-win-client")
        .send()
        .map_err(|e| format!("请求指定版本 Release 失败：{e}"))?;
    if !res.status().is_success() && !tag.starts_with('v') {
        let api_raw = build_download_url(
            proxy,
            &format!("https://api.github.com/repos/{OWNER}/{REPO}/releases/tags/{tag}"),
        )?;
        return client
            .get(api_raw)
            .header("User-Agent", "easytier-win-client")
            .send()
            .map_err(|e| format!("请求指定版本 Release 失败：{e}"))?
            .error_for_status()
            .map_err(|e| format!("GitHub Release 响应错误：{e}"))?
            .json()
            .map_err(|e| format!("解析 Release 信息失败：{e}"));
    }
    res.error_for_status()
        .map_err(|e| format!("GitHub Release 响应错误：{e}"))?
        .json()
        .map_err(|e| format!("解析 Release 信息失败：{e}"))
}

pub fn list_available_versions(proxy: &str) -> Result<Vec<String>, String> {
    let client = build_client(proxy, Duration::from_secs(15))?;
    let api = build_download_url(
        proxy,
        &format!("https://api.github.com/repos/{OWNER}/{REPO}/releases?per_page=25"),
    )?;
    let releases: Vec<Release> = client
        .get(api)
        .header("User-Agent", "easytier-win-client")
        .send()
        .map_err(|e| format!("获取 Release 列表失败：{e}"))?
        .error_for_status()
        .map_err(|e| format!("GitHub Release 列表响应错误：{e}"))?
        .json()
        .map_err(|e| format!("解析 Release 列表失败：{e}"))?;

    let stem = asset_for_target()?;
    let mut versions = Vec::new();
    for r in releases {
        if r.draft {
            continue;
        }
        let ver = release_version(&r.tag_name);
        let expected = format!("{stem}-v{ver}.zip");
        if r.assets.iter().any(|x| x.name == expected) {
            versions.push(r.tag_name);
        }
    }
    Ok(versions)
}

#[derive(Clone, Serialize)]
pub struct LocalProxy {
    pub addr: String,
    pub label: String,
    pub source: String,
}

/// Ports where common Windows proxy clients expose an HTTP proxy.
const COMMON_PROXY_PORTS: &[(u16, &str)] = &[
    (7890, "Clash / Mihomo"),
    (7897, "Clash Verge"),
    (10808, "v2rayN（混合端口）"),
    (10809, "v2rayN（HTTP）"),
    (1087, "v2rayN"),
    (8080, "HTTP 代理"),
    (3128, "Squid"),
];

/// Process name fragments of common local proxy clients; their listening ports
/// are discovered dynamically so custom port settings keep working.
#[cfg(windows)]
const PROXY_PROCESS_HINTS: &[&str] = &[
    "v2rayn", "xray", "mihomo", "clash", "sing-box", "singbox", "nekoray", "nekobox",
    "hysteria",
];

/// CONNECT handshake only (no TLS, no payload); proxies answer with a status
/// line immediately, while SOCKS-only or API listeners do not.
const PROXY_PROBE_REQUEST: &[u8] =
    b"CONNECT api.github.com:443 HTTP/1.1\r\nHost: api.github.com:443\r\n\r\n";

/// Best-effort scan for a usable local HTTP proxy so kernel updates can go
/// through it instead of requiring TUN mode. The registry system proxy is
/// trusted as configured; ports owned by known proxy clients (whatever they
/// are configured to) and well-known default ports are verified with a CONNECT
/// handshake to the update host, so SOCKS-only or API listeners are skipped.
pub fn detect_local_proxies() -> Vec<LocalProxy> {
    let mut found: Vec<LocalProxy> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut rejected: std::collections::HashSet<String> = std::collections::HashSet::new();

    #[cfg(windows)]
    {
        if let Some(addr) = sysproxy::read_system_proxy() {
            if tcp_alive(&addr) && seen.insert(addr.clone()) {
                found.push(LocalProxy {
                    addr,
                    label: "系统代理".into(),
                    source: "system".into(),
                });
            }
        }

        for (port, name) in procscan::proxy_listening_ports() {
            let addr = format!("127.0.0.1:{port}");
            if seen.contains(&addr) || rejected.contains(&addr) {
                continue;
            }
            if !http_tunnel_ok(&addr) {
                rejected.insert(addr);
                continue;
            }
            seen.insert(addr.clone());
            found.push(LocalProxy {
                addr,
                label: format!("{name}（进程识别）"),
                source: "process".into(),
            });
        }
    }

    for (port, label) in COMMON_PROXY_PORTS {
        let addr = format!("127.0.0.1:{port}");
        if seen.contains(&addr) || rejected.contains(&addr) {
            continue;
        }
        if http_tunnel_ok(&addr) {
            seen.insert(addr.clone());
            found.push(LocalProxy {
                addr,
                label: (*label).into(),
                source: "port".into(),
            });
        }
    }
    found
}

fn http_tunnel_ok(addr: &str) -> bool {
    use std::io::{Read, Write};
    use std::net::{TcpStream, ToSocketAddrs};
    let Ok(mut targets) = addr.to_socket_addrs() else {
        return false;
    };
    let Some(target) = targets.next() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&target, Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    if stream.write_all(PROXY_PROBE_REQUEST).is_err() {
        return false;
    }
    let mut buf = [0u8; 12];
    let mut len = 0;
    while len < buf.len() {
        match stream.read(&mut buf[len..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => len += n,
        }
    }
    let line = String::from_utf8_lossy(&buf[..len]);
    line.starts_with("HTTP/") && line.contains(" 200")
}

fn tcp_alive(addr: &str) -> bool {
    use std::net::{TcpStream, ToSocketAddrs};
    let Ok(mut targets) = addr.to_socket_addrs() else {
        return false;
    };
    let Some(target) = targets.next() else {
        return false;
    };
    TcpStream::connect_timeout(&target, Duration::from_millis(300)).is_ok()
}

/// Maps listening TCP ports to the owning process so proxy clients are found
/// regardless of which port they were configured to use.
#[cfg(windows)]
mod procscan {
    use std::collections::{HashMap, HashSet};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    const AF_INET: u32 = 2;

    fn process_names() -> HashMap<u32, String> {
        let mut map = HashMap::new();
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return map;
        }
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while ok {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_lowercase();
            map.insert(entry.th32ProcessID, name);
            ok = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        let _ = unsafe { CloseHandle(snapshot) };
        map
    }

    fn listening_ports() -> Vec<(u16, u32)> {
        // 122 = ERROR_INSUFFICIENT_BUFFER: the table grew between the sizing
        // call and the read, so retry once with the new size.
        for _ in 0..2 {
            let mut size: u32 = 0;
            unsafe {
                GetExtendedTcpTable(
                    std::ptr::null_mut(),
                    &mut size,
                    0,
                    AF_INET,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                );
            }
            if size == 0 {
                return Vec::new();
            }
            let mut buf = vec![0u8; size as usize];
            let status = unsafe {
                GetExtendedTcpTable(
                    buf.as_mut_ptr().cast(),
                    &mut size,
                    0,
                    AF_INET,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            if status == 122 {
                continue;
            }
            if status != 0 {
                return Vec::new();
            }
            let row_size = std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
            let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                let offset = 4 + i * row_size;
                if offset + row_size > buf.len() {
                    break;
                }
                let row = unsafe {
                    std::ptr::read_unaligned(
                        buf.as_ptr().add(offset).cast::<MIB_TCPROW_OWNER_PID>(),
                    )
                };
                let port = u16::from_be(row.dwLocalPort as u16);
                if port != 0 {
                    out.push((port, row.dwOwningPid));
                }
            }
            return out;
        }
        Vec::new()
    }

    pub fn proxy_listening_ports() -> Vec<(u16, String)> {
        let names = process_names();
        let mut seen = HashSet::new();
        let mut out: Vec<(u16, String)> = Vec::new();
        for (port, pid) in listening_ports() {
            let Some(name) = names.get(&pid) else {
                continue;
            };
            if name.ends_with("service.exe") {
                continue;
            }
            let is_proxy = super::PROXY_PROCESS_HINTS.iter().any(|hint| name.contains(hint));
            if is_proxy && seen.insert(port) {
                out.push((port, proxy_label(name)));
            }
        }
        out.sort_by_key(|(port, _)| *port);
        out
    }

    fn proxy_label(exe: &str) -> String {
        if exe.contains("xray") || exe.contains("v2ray") {
            "v2rayN / Xray".into()
        } else if exe.contains("mihomo") || exe.contains("clash") {
            "Clash / Mihomo".into()
        } else if exe.contains("sing-box") || exe.contains("singbox") {
            "sing-box".into()
        } else if exe.contains("nekoray") || exe.contains("nekobox") {
            "NekoRay".into()
        } else if exe.contains("hysteria") {
            "Hysteria".into()
        } else {
            exe.trim_end_matches(".exe").to_string()
        }
    }
}

#[cfg(windows)]
mod sysproxy {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    };

    struct KeyGuard(HKEY);

    impl Drop for KeyGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe { RegCloseKey(self.0) };
            }
        }
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn read_system_proxy() -> Option<String> {
        let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
        let mut hkey: HKEY = 0;
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) }
            != ERROR_SUCCESS
        {
            return None;
        }
        let _guard = KeyGuard(hkey);

        if query_dword(hkey, "ProxyEnable").unwrap_or(0) == 0 {
            return None;
        }
        parse_proxy_server(&query_string(hkey, "ProxyServer")?)
    }

    fn query_dword(hkey: HKEY, name: &str) -> Option<u32> {
        let name = wide(name);
        let mut value: u32 = 0;
        let mut kind: u32 = 0;
        let mut len: u32 = std::mem::size_of::<u32>() as u32;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                &mut value as *mut u32 as *mut u8,
                &mut len,
            )
        };
        (rc == ERROR_SUCCESS && kind == REG_DWORD).then_some(value)
    }

    fn query_string(hkey: HKEY, name: &str) -> Option<String> {
        let name = wide(name);
        let mut kind: u32 = 0;
        let mut len: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                std::ptr::null_mut(),
                &mut len,
            )
        };
        if rc != ERROR_SUCCESS || len == 0 {
            return None;
        }
        let mut buf: Vec<u16> = vec![0; (len as usize / 2) + 1];
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                buf.as_mut_ptr() as *mut u8,
                &mut len,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let raw = String::from_utf16_lossy(&buf[..end]);
        let raw = raw.trim();
        (!raw.is_empty()).then(|| raw.to_string())
    }

    /// ProxyServer is either `host:port` or `http=h:p;https=h:p;socks=h:p`.
    fn parse_proxy_server(raw: &str) -> Option<String> {
        for part in raw.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (scheme, value) = match part.split_once('=') {
                Some((scheme, value)) => (scheme.trim().to_ascii_lowercase(), value.trim()),
                None => ("http".to_string(), part),
            };
            if !matches!(scheme.as_str(), "http" | "https") || value.is_empty() {
                continue;
            }
            let addr = value
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .trim_end_matches('/');
            if !addr.is_empty() {
                return Some(addr.to_string());
            }
        }
        None
    }
}

pub fn detect_current_version(core_path: Option<&Path>) -> String {
    if let Some(p) = core_path {
        if p.exists() {
            let mut cmd = std::process::Command::new(p);
            cmd.arg("--version")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000);
            }
            if let Ok(output) = cmd.output() {
                if let Ok(out_str) = String::from_utf8(output.stdout) {
                    for token in out_str.split_whitespace() {
                        let clean = token.trim().trim_start_matches('v');
                        if clean.chars().any(|c| c.is_ascii_digit()) && clean.contains('.') {
                            return clean.to_string();
                        }
                    }
                }
            }
        }
    }
    CURRENT_VERSION.to_string()
}

pub fn check(proxy: &str, core_path: Option<&Path>) -> Result<KernelUpdateInfo, String> {
    let client = build_client(proxy, Duration::from_secs(15))?;
    let release = fetch_release(&client, proxy)?;
    if release.draft || release.prerelease {
        return Err("GitHub 最新版本不是正式 Release".into());
    }
    let latest = release_version(&release.tag_name);
    let stem = asset_for_target()?;
    let expected = format!("{stem}-v{latest}.zip");
    let asset = release
        .assets
        .iter()
        .find(|x| x.name == expected)
        .ok_or_else(|| format!("Release 中没有当前架构资产：{expected}"))?;
    let current_ver = detect_current_version(core_path);
    let has_update = is_newer_version(&latest, &current_ver);
    let available_versions = list_available_versions(proxy).ok();
    Ok(KernelUpdateInfo {
        current_version: current_ver,
        latest_version: Some(latest),
        asset_name: Some(asset.name.clone()),
        update_available: has_update,
        available_versions,
        error: None,
    })
}

fn parse_version_tuple(v: &str) -> Option<(u32, u32, u32)> {
    let clean = v.trim().trim_start_matches('v');
    let base = clean.split('-').next().unwrap_or(clean);
    let mut parts = base.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    Some((major, minor, patch))
}

fn is_newer_version(latest: &str, current: &str) -> bool {
    match (parse_version_tuple(latest), parse_version_tuple(current)) {
        (Some(l), Some(c)) => l > c,
        _ => {
            let l_base = latest.trim().trim_start_matches('v').split('-').next().unwrap_or("");
            let c_base = current.trim().trim_start_matches('v').split('-').next().unwrap_or("");
            !l_base.is_empty() && l_base != c_base
        }
    }
}

fn validate_archive(path: &Path, target: &Path) -> Result<(), String> {
    let file = fs::File::open(path).map_err(|e| format!("打开下载包失败：{e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("读取 ZIP 失败：{e}"))?;
    fs::create_dir_all(target).map_err(|e| e.to_string())?;
    let mut has_core = false;
    let mut has_cli = false;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().replace('\\', "/");
        let clean = name.trim_start_matches('/');
        if clean.contains("..") {
            return Err("ZIP 包含非法路径".into());
        }
        let base = Path::new(clean)
            .file_name()
            .and_then(|x| x.to_str())
            .unwrap_or(clean);
        if base == "easytier-core.exe" {
            has_core = true;
        }
        if base == "easytier-cli.exe" {
            has_cli = true;
        }
        let out = target.join(base);
        if entry.is_dir() {
            continue;
        }
        let mut output = fs::File::create(&out).map_err(|e| format!("写入 {base} 失败：{e}"))?;
        std::io::copy(&mut entry, &mut output).map_err(|e| e.to_string())?;
    }
    if !has_core || !has_cli {
        return Err("ZIP 包缺少 easytier-core.exe 或 easytier-cli.exe".into());
    }
    Ok(())
}

pub fn download_and_stage(
    app: &AppHandle,
    proxy: &str,
    target_version: Option<&str>,
    runtime_dir: &Path,
) -> Result<PathBuf, String> {
    download_and_stage_with_progress(
        proxy,
        target_version,
        runtime_dir,
        |phase, message, downloaded, total, file, error| {
            emit_progress(app, phase, message, downloaded, total, file, error);
        },
    )
}

pub fn download_and_stage_with_progress<F>(
    proxy: &str,
    target_version: Option<&str>,
    runtime_dir: &Path,
    mut progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(&str, String, u64, Option<u64>, Option<String>, Option<String>),
{
    reset_cancel();
    let client = build_client(proxy, Duration::from_secs(30))?;
    progress(
        "checking",
        "正在获取内核版本信息".into(),
        0,
        None,
        None,
        None,
    );
    if is_cancelled() {
        return Err("用户取消了内核更新".into());
    }
    let release = match target_version.filter(|s| !s.trim().is_empty()) {
        Some(tag) => fetch_release_by_tag(&client, proxy, tag)?,
        None => fetch_release(&client, proxy)?,
    };
    if release.draft {
        return Err("选定版本处于 Draft 草稿状态，无法下载".into());
    }
    if is_cancelled() {
        return Err("用户取消了内核更新".into());
    }
    let version = release_version(&release.tag_name);
    let stem = asset_for_target()?;
    let expected = format!("{stem}-v{version}.zip");
    let asset = release
        .assets
        .iter()
        .find(|x| x.name == expected)
        .ok_or_else(|| format!("Release 中没有当前架构资产：{expected}"))?;

    let parent = runtime_dir.parent().ok_or("无法确定 core 父目录")?;
    let temp = parent.join(format!(".easytier-update-{version}"));
    let staged = temp.join("core");
    let zip_path = temp.join(&asset.name);

    // 1. Check if we already have a fully extracted and verified core in cache!
    if staged.join("easytier-core.exe").exists() && staged.join("easytier-cli.exe").exists() {
        progress(
            "extracting",
            format!("发现已缓存的 v{version} 内核，直接复用…"),
            1,
            Some(1),
            Some(asset.name.clone()),
            None,
        );
        return Ok(staged);
    }

    // 2. Check if the downloaded zip archive exists and is valid
    if zip_path.exists() {
        progress(
            "extracting",
            format!("发现已下载的 v{version} 压缩包，正在校验解压…"),
            0,
            None,
            Some(asset.name.clone()),
            None,
        );
        if validate_archive(&zip_path, &staged).is_ok() {
            progress(
                "extracting",
                format!("v{version} 安装包校验完成，解压就绪"),
                1,
                Some(1),
                Some(asset.name.clone()),
                None,
            );
            return Ok(staged);
        }
        // Remove corrupt cached zip before re-downloading
        let _ = fs::remove_file(&zip_path);
        let _ = fs::remove_dir_all(&staged);
    }

    // 3. Not cached or invalid: download from GitHub / proxy with Range resume & retry
    fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
    let part_path = temp.join(format!("{}.part", asset.name));
    let dl_client = build_download_client(proxy)?;
    let url = build_download_url(proxy, &asset.browser_download_url)?;
    const MAX_ATTEMPTS: usize = 4;
    let mut final_downloaded = 0u64;
    let mut final_total: Option<u64> = None;

    for attempt in 1..=MAX_ATTEMPTS {
        if is_cancelled() {
            let _ = fs::remove_dir_all(&temp);
            return Err("用户取消了内核下载".into());
        }
        let mut resume_from = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
        let mut req = dl_client
            .get(&url)
            .header("User-Agent", "easytier-win-client");
        if resume_from > 0 {
            req = req.header("Range", format!("bytes={resume_from}-"));
        }

        let resp_res = req.send();
        let mut response = match resp_res {
            Ok(r) => r,
            Err(e) => {
                if attempt < MAX_ATTEMPTS {
                    progress(
                        "downloading",
                        format!("下载连接失败，正在重试 ({attempt}/{})…", MAX_ATTEMPTS - 1),
                        resume_from,
                        final_total,
                        Some(asset.name.clone()),
                        None,
                    );
                    std::thread::sleep(Duration::from_millis(1500));
                    continue;
                }
                return Err(format!("下载内核失败：{e}"));
            }
        };

        // 416 Range Not Satisfiable -> stale/oversized .part file; reset and retry
        if response.status().as_u16() == 416 {
            let _ = fs::remove_file(&part_path);
            if attempt < MAX_ATTEMPTS {
                continue;
            }
            return Err("下载范围无效（HTTP 416），请重试".into());
        }

        let response = match response.error_for_status() {
            Ok(r) => r,
            Err(e) => {
                if attempt < MAX_ATTEMPTS {
                    progress(
                        "downloading",
                        format!("服务器响应异常，正在重试 ({attempt}/{})…", MAX_ATTEMPTS - 1),
                        resume_from,
                        final_total,
                        Some(asset.name.clone()),
                        None,
                    );
                    std::thread::sleep(Duration::from_millis(1500));
                    continue;
                }
                return Err(format!("下载内核失败：{e}"));
            }
        };

        let is_partial = response.status().as_u16() == 206;
        let total = if is_partial {
            response
                .content_length()
                .map(|rem| resume_from.saturating_add(rem))
                .or(final_total)
        } else {
            resume_from = 0;
            response.content_length()
        };
        final_total = total;

        let mut output = if is_partial && resume_from > 0 {
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&part_path)
                .map_err(|e| e.to_string())?
        } else {
            fs::File::create(&part_path).map_err(|e| e.to_string())?
        };

        let mut response = response;
        let mut buf = [0u8; 64 * 1024];
        let mut downloaded = resume_from;
        let mut read_err: Option<String> = None;

        loop {
            if is_cancelled() {
                drop(output);
                let _ = fs::remove_dir_all(&temp);
                return Err("用户取消了内核下载".into());
            }
            match response.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    output.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                    downloaded += n as u64;
                    progress(
                        "downloading",
                        format!("已下载 {downloaded} 字节"),
                        downloaded,
                        total,
                        Some(asset.name.clone()),
                        None,
                    );
                }
                Err(e) => {
                    read_err = Some(e.to_string());
                    break;
                }
            }
        }
        let _ = output.flush();
        drop(output);

        if is_cancelled() {
            let _ = fs::remove_dir_all(&temp);
            return Err("用户取消了内核下载".into());
        }

        let incomplete = match total {
            Some(exp) if exp > 0 => downloaded < exp,
            _ => downloaded == 0,
        };

        if read_err.is_none() && !incomplete {
            final_downloaded = downloaded;
            break;
        }

        if attempt < MAX_ATTEMPTS {
            progress(
                "downloading",
                format!(
                    "下载未完成，正在断点续传重试 ({attempt}/{})…",
                    MAX_ATTEMPTS - 1
                ),
                downloaded,
                total,
                Some(asset.name.clone()),
                None,
            );
            std::thread::sleep(Duration::from_millis(1500));
            continue;
        }

        if let Some(err) = read_err {
            return Err(format!(
                "内核下载中断（已保留断点进度，再次点击可续传）：{err}"
            ));
        }
        if let Some(exp) = total {
            return Err(format!(
                "内核下载未完整（已下载 {downloaded} / {exp} 字节），请检查网络或代理后重试（支持断点续传）"
            ));
        }
        return Err("内核下载未完整，请检查网络或代理后重试".into());
    }

    let _ = fs::remove_file(&zip_path);
    fs::rename(&part_path, &zip_path).map_err(|e| format!("保存下载包失败：{e}"))?;

    progress(
        "extracting",
        "正在校验并解压内核".into(),
        final_downloaded,
        final_total,
        None,
        None,
    );
    if let Err(e) = validate_archive(&zip_path, &staged) {
        let _ = fs::remove_file(&zip_path);
        let _ = fs::remove_dir_all(&staged);
        return Err(format!("内核包校验/解压失败（已清理损坏缓存，请重试）：{e}"));
    }
    Ok(staged)
}

fn cleanup_old_backups(parent: &Path, keep_count: usize) {
    if let Ok(entries) = fs::read_dir(parent) {
        let mut backups: Vec<PathBuf> = Vec::new();
        for entry in entries.flatten() {
            if let Ok(file_type) = entry.file_type() {
                if file_type.is_dir() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with("core-backup-") {
                        backups.push(entry.path());
                    }
                }
            }
        }
        backups.sort();
        if backups.len() > keep_count {
            let to_remove = backups.len() - keep_count;
            for b in backups.iter().take(to_remove) {
                let _ = fs::remove_dir_all(b);
            }
        }
    }
}

pub fn install(runtime_dir: &Path, staged: &Path) -> Result<PathBuf, String> {
    let parent = runtime_dir.parent().ok_or("无法确定 core 父目录")?;
    let backup = parent.join(format!("core-backup-{}", chrono_like_timestamp()));

    // Create backup of current runtime_dir
    if runtime_dir.exists() {
        let _ = fs::create_dir_all(&backup);
        if let Ok(entries) = fs::read_dir(runtime_dir) {
            for entry in entries.flatten() {
                let _ = fs::copy(entry.path(), backup.join(entry.file_name()));
            }
        }
    }

    // Copy new staged files into runtime_dir (preserving staged cache for future instant switching!)
    if !runtime_dir.exists() {
        fs::create_dir_all(runtime_dir).map_err(|e| format!("创建 core 目录失败: {e}"))?;
    }
    let entries: Vec<_> = fs::read_dir(staged)
        .map_err(|e| format!("读取 staged 目录失败: {e}"))?
        .flatten()
        .collect();

    let mut released_locks = false;
    for entry in entries {
        let file_name = entry.file_name();
        let src = entry.path();
        let dest = runtime_dir.join(&file_name);

        // Driver files such as WinDivert64.sys are usually byte-identical across
        // releases, and a loaded driver keeps its .sys mapped. Leaving an
        // identical file untouched side-steps that lock entirely.
        if files_identical(&src, &dest) {
            continue;
        }

        let mut copied = fs::copy(&src, &dest).is_ok();
        for _ in 0..5 {
            if copied {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
            copied = fs::copy(&src, &dest).is_ok();
        }
        if !copied && !released_locks {
            // Managed cores were already stopped by the caller, so anything
            // still holding the file is an orphan core or the WinDivert kernel
            // driver. Release both and wait for the driver to unload.
            release_runtime_locks();
            released_locks = true;
            copied = copy_until_released(&src, &dest, Duration::from_secs(5));
        }
        if !copied {
            // Last resort, mirroring the installer: move the locked file aside
            // so the new one can land; the stale .old is pruned afterwards.
            let aside = runtime_dir.join(format!(
                "{}.old.{}",
                file_name.to_string_lossy(),
                chrono_like_timestamp()
            ));
            if fs::rename(&dest, &aside).is_ok() && fs::copy(&src, &dest).is_ok() {
                copied = true;
            }
        }
        if !copied {
            restore_backup(runtime_dir, &backup);
            return Err(format!("覆盖核心文件 {:?} 失败：旧进程可能仍在占用该文件", file_name));
        }
    }

    prune_stale_old_files(runtime_dir);

    // Automatically prune old backup folders (keep only 1 latest)
    cleanup_old_backups(parent, 1);

    Ok(backup)
}

fn files_identical(a: &Path, b: &Path) -> bool {
    let (Ok(meta_a), Ok(meta_b)) = (fs::metadata(a), fs::metadata(b)) else {
        return false;
    };
    if meta_a.len() != meta_b.len() {
        return false;
    }
    let (Ok(file_a), Ok(file_b)) = (fs::File::open(a), fs::File::open(b)) else {
        return false;
    };
    let mut reader_a = std::io::BufReader::new(file_a);
    let mut reader_b = std::io::BufReader::new(file_b);
    let mut buf_a = [0u8; 64 * 1024];
    let mut buf_b = [0u8; 64 * 1024];
    loop {
        let read_a = match reader_a.read(&mut buf_a) {
            Ok(n) => n,
            Err(_) => return false,
        };
        let read_b = match reader_b.read(&mut buf_b) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if read_a != read_b || buf_a[..read_a] != buf_b[..read_b] {
            return false;
        }
        if read_a == 0 {
            return true;
        }
    }
}

fn copy_until_released(src: &Path, dest: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if fs::copy(src, dest).is_ok() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn restore_backup(runtime_dir: &Path, backup: &Path) {
    if let Ok(entries) = fs::read_dir(backup) {
        for entry in entries.flatten() {
            let _ = fs::copy(entry.path(), runtime_dir.join(entry.file_name()));
        }
    }
}

fn prune_stale_old_files(runtime_dir: &Path) {
    if let Ok(entries) = fs::read_dir(runtime_dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().contains(".old.") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Remove orphaned EasyTier Wintun PnP adapters left behind when an
/// `easytier-core.exe` process is forcefully terminated. Only removes
/// `SWD\Wintun\*` devices matching `target_dev_names` (or `et_*` / `easytier`
/// when `None`), so third-party Wintun adapters like WireGuard are untouched.
#[cfg(windows)]
pub fn cleanup_stale_wintun_adapters(target_dev_names: Option<&[String]>) {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let Ok(output) = Command::new("pnputil.exe")
        .args(["/enum-devices", "/class", "Net"])
        .creation_flags(0x08000000)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return;
    };

    let text = String::from_utf8_lossy(&output.stdout);
    let normalized = text.replace("\r\n", "\n");
    let targets: Vec<String> = target_dev_names
        .unwrap_or(&[])
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let mut removed = false;
    for block in normalized.split("\n\n") {
        let mut instance_id: Option<String> = None;
        let mut matched_desc = false;

        for line in block.lines() {
            let lower = line.to_ascii_lowercase();
            if instance_id.is_none() {
                if let Some(pos) = lower.find("swd\\wintun\\") {
                    let id = line[pos..].trim().to_owned();
                    if !id.is_empty() {
                        instance_id = Some(id);
                    }
                    continue;
                }
            }
            if let Some((_, val)) = line.split_once(':').or_else(|| line.split_once('：')) {
                let desc = val.trim().to_ascii_lowercase();
                if desc.is_empty() {
                    continue;
                }
                if target_dev_names.is_some() {
                    if targets
                        .iter()
                        .any(|t| desc == *t || desc == format!("{t} tunnel"))
                    {
                        matched_desc = true;
                    }
                } else if desc.starts_with("et_") || desc.contains("easytier") {
                    matched_desc = true;
                }
            }
        }

        if matched_desc {
            if let Some(id) = instance_id {
                let _ = Command::new("pnputil.exe")
                    .args(["/remove-device", &id])
                    .creation_flags(0x08000000)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                removed = true;
            }
        }
    }

    if removed {
        std::thread::sleep(Duration::from_millis(300));
    }
}

#[cfg(not(windows))]
pub fn cleanup_stale_wintun_adapters(_target_dev_names: Option<&[String]>) {}

/// Stop lingering cores and the WinDivert kernel driver so its mapped .sys can
/// be replaced without a reboot. Mirrors the installer's pre-install sweep.
#[cfg(windows)]
fn release_runtime_locks() {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    for image in ["easytier-core.exe", "easytier-cli.exe"] {
        let _ = Command::new("taskkill")
            .args(["/F", "/IM", image])
            .creation_flags(0x08000000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    std::thread::sleep(Duration::from_millis(300));

    cleanup_stale_wintun_adapters(None);

    for name in ["WinDivert", "WinDivert14", "WinDivert22"] {
        let _ = Command::new("sc.exe")
            .args(["stop", name])
            .creation_flags(0x08000000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    for name in ["WinDivert", "WinDivert14", "WinDivert22"] {
        let _ = Command::new("sc.exe")
            .args(["delete", name])
            .creation_flags(0x08000000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    std::thread::sleep(Duration::from_millis(500));
}

#[cfg(not(windows))]
fn release_runtime_locks() {}

fn chrono_like_timestamp() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|x| x.as_secs())
        .unwrap_or(0)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn asset_url_joins_proxy() {
        assert_eq!(
            build_download_url("https://ghfast.top/", "https://github.com/a.zip").unwrap(),
            "https://ghfast.top/https://github.com/a.zip"
        );
    }
    #[test]
    fn direct_url_is_unchanged() {
        assert_eq!(
            build_download_url("direct", "https://github.com/a.zip").unwrap(),
            "https://github.com/a.zip"
        );
    }
    #[test]
    fn local_proxy_keeps_url_direct() {
        assert_eq!(
            build_download_url("local:127.0.0.1:7890", "https://github.com/a.zip").unwrap(),
            "https://github.com/a.zip"
        );
        assert_eq!(
            local_proxy_addr(" local: 127.0.0.1:7890 ").as_deref(),
            Some("127.0.0.1:7890")
        );
        assert!(local_proxy_addr("https://ghfast.top").is_none());
    }
    #[test]
    fn version_strips_v() {
        assert_eq!(release_version("v2.6.4"), "2.6.4");
    }
    #[test]
    fn version_comparison_handles_git_commit_hash() {
        assert!(!is_newer_version("2.6.4", "2.6.4-8428a89d"));
        assert!(!is_newer_version("v2.6.4", "2.6.4-8428a89d"));
        assert!(!is_newer_version("2.6.4", "2.6.4"));
        assert!(is_newer_version("2.6.5", "2.6.4-8428a89d"));
        assert!(is_newer_version("2.7.0", "2.6.4-8428a89d"));
        assert!(!is_newer_version("2.6.3", "2.6.4-8428a89d"));
    }
}
