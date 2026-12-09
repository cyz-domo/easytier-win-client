//! In-app updater for the native UI executable.
//!
//! Releases in `cyz-domo/easytier-win-client` tagged `native-v*` carry the
//! single-file UI and a `latest-native.json` manifest with its SHA-256.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::settings;

const LATEST_MANIFEST_URL: &str =
    "https://github.com/cyz-domo/easytier-win-client/releases/latest/download/latest-native.json";

pub const ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x64"
};

#[derive(Clone, Debug)]
pub struct ServiceAsset {
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct Offer {
    pub version: String,
    /// Monotonically increasing CI build number (`github.run_number`).
    pub build: u64,
    pub tag: String,
    pub notes: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    /// Present only when the release ships a newer `easytier-service.exe` whose
    /// SHA-256 differs from the locally installed binary.
    pub service: Option<ServiceAsset>,
    /// Proxy that actually reached GitHub, reused for the download.
    pub proxy: String,
}

impl Offer {
    pub fn display_version(&self) -> String {
        if self.build > 0 && version_tuple(&self.version) == version_tuple(current_version()) {
            format!("v{} (build #{})", self.version, self.build)
        } else {
            format!("v{}", self.version)
        }
    }

    pub fn skip_key(&self) -> String {
        if self.build > 0 {
            format!("{}#{}", self.version, self.build)
        } else {
            self.version.clone()
        }
    }
}

#[derive(Clone, Debug)]
pub struct StagedUpdate {
    pub ui_exe: PathBuf,
    pub service_exe: Option<PathBuf>,
}

pub fn current_version() -> &'static str {
    crate::VERSION.trim_start_matches('v')
}

pub fn current_build() -> u64 {
    option_env!("EASYTIER_APP_BUILD")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

fn format_api_error(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(403, _) | ureq::Error::Status(429, _) => crate::i18n::t(
            "GitHub API 请求频率受限 (403)：当前出口 IP 已达限额，请稍后重试或切换代理节点",
            "GitHub API rate limit reached (403). Try again later or switch proxy node.",
        )
        .to_owned(),
        ureq::Error::Status(404, _) => crate::i18n::t(
            "尚未发布客户端更新版本",
            "No client updates published yet.",
        )
        .to_owned(),
        ureq::Error::Status(code, _) => {
            if crate::i18n::is_en() {
                format!("Update check failed (HTTP {code})")
            } else {
                format!("检查客户端更新失败（HTTP {code}）")
            }
        }
        ureq::Error::Transport(_) => crate::i18n::t(
            "无法连接 GitHub，请检查网络或上方代理设置",
            "Cannot reach GitHub. Check your network or proxy settings.",
        )
        .to_owned(),
    }
}

pub fn check(proxy: &str) -> Result<Option<Offer>, String> {
    let proxy = resolve_proxy(proxy);
    let agent = settings::build_agent(&proxy)?;
    let manifest_url = settings::build_url(&proxy, LATEST_MANIFEST_URL);
    let manifest_body = agent
        .get(&manifest_url)
        .set("User-Agent", "easytier-native-client")
        .call()
        .map_err(format_api_error)?
        .into_string()
        .map_err(|_| {
            crate::i18n::t("读取更新清单失败", "Failed to read update manifest").to_owned()
        })?;
    let manifest: Value = serde_json::from_str(&manifest_body).map_err(|_| {
        crate::i18n::t("解析更新清单失败", "Failed to parse update manifest").to_owned()
    })?;
    let tag = text(&manifest, "tag");
    let manifest_version = text(&manifest, "version");
    let build = manifest.get("build").and_then(Value::as_u64).unwrap_or(0);
    let version = if !manifest_version.is_empty() {
        manifest_version
    } else {
        tag.trim_start_matches("native-v").to_owned()
    };
    if version.is_empty() || !should_update(&version, build, current_version(), current_build()) {
        return Ok(None);
    }

    let asset = manifest
        .get("assets")
        .and_then(|assets| assets.get(ARCH))
        .ok_or_else(|| format!("更新清单缺少 {ARCH} 安装包"))?;
    let url = text(asset, "url");
    if url.is_empty() {
        return Err("更新清单缺少下载地址".to_owned());
    }
    let sha256 = text(asset, "sha256").to_lowercase();
    if sha256.len() != 64 || !sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("更新清单缺少有效的 SHA-256 校验值".to_owned());
    }

    // Only include the service binary when the release provides `service_assets`
    // AND the local `easytier-service.exe` exists with a different SHA-256.
    let service = manifest
        .get("service_assets")
        .and_then(|assets| assets.get(ARCH))
        .and_then(|sa| {
            let s_url = text(sa, "url");
            let s_sha = text(sa, "sha256").to_lowercase();
            let s_size = sa.get("size").and_then(Value::as_u64).unwrap_or(0);
            if s_url.is_empty()
                || s_sha.len() != 64
                || !s_sha.chars().all(|c| c.is_ascii_hexdigit())
            {
                return None;
            }
            let local_svc = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("easytier-service.exe")));
            if let Some(local_path) = local_svc {
                if local_path.exists() {
                    if let Ok(local_sha) = sha256_file(&local_path) {
                        if local_sha == s_sha {
                            return None;
                        }
                    }
                    return Some(ServiceAsset {
                        url: s_url,
                        sha256: s_sha,
                        size: s_size,
                    });
                }
            }
            None
        });

    // For same-version higher-build rebuilds, skip if both local UI and service
    // binaries already match the remote SHA-256 digests.
    if version_tuple(&version) == version_tuple(current_version()) && service.is_none() {
        if let Ok(cur_exe) = std::env::current_exe() {
            if let Ok(local_ui_sha) = sha256_file(&cur_exe) {
                if local_ui_sha == sha256 {
                    return Ok(None);
                }
            }
        }
    }

    Ok(Some(Offer {
        version,
        build,
        tag: if tag.is_empty() {
            format!("native-v{}", current_version())
        } else {
            tag
        },
        notes: text(&manifest, "notes"),
        url,
        sha256,
        size: asset.get("size").and_then(Value::as_u64).unwrap_or(0),
        service,
        proxy,
    }))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Direct GitHub is unreachable on most mainland networks, so a direct check
/// first looks for a local proxy instead of failing silently.
pub fn resolve_proxy(proxy: &str) -> String {
    let proxy = proxy.trim();
    if !proxy.is_empty() && proxy != "direct" {
        return proxy.to_owned();
    }
    match settings::detect_local_proxies().first() {
        Some(found) => format!("local:{}", found.addr),
        None => "direct".to_owned(),
    }
}

fn download_one(
    agent: &ureq::Agent,
    proxy: &str,
    url: &str,
    expected_sha: &str,
    expected_size: u64,
    final_path: &Path,
    part_path: &Path,
    base_done: u64,
    grand_total: u64,
    progress: &mut impl FnMut(u64, u64),
) -> Result<u64, String> {
    if expected_sha.len() != 64 || !expected_sha.chars().all(|c| c.is_ascii_hexdigit()) {
        let _ = std::fs::remove_file(part_path);
        return Err("更新包缺少有效的 SHA-256 校验值".to_owned());
    }

    let req_url = settings::build_url(proxy, url);
    const MAX_ATTEMPTS: usize = 4;
    let mut done: u64 = 0;

    for attempt in 1..=MAX_ATTEMPTS {
        let mut resume_from = std::fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
        if expected_size > 0 && resume_from > expected_size {
            let _ = std::fs::remove_file(part_path);
            resume_from = 0;
        }
        // Already downloaded full size in previous run? Verify hash before re-downloading.
        if expected_size > 0 && resume_from == expected_size {
            if let Ok(digest) = sha256_file(part_path) {
                if digest == expected_sha {
                    done = resume_from;
                    let cur = base_done + done;
                    progress(cur, grand_total.max(cur));
                    break;
                }
            }
            let _ = std::fs::remove_file(part_path);
            resume_from = 0;
        }

        let mut req = agent.get(&req_url).set("User-Agent", "easytier-native-client");
        if resume_from > 0 {
            req = req.set("Range", &format!("bytes={resume_from}-"));
        }

        let resp = match req.call() {
            Ok(r) => r,
            Err(ureq::Error::Status(416, _)) => {
                let _ = std::fs::remove_file(part_path);
                if attempt < MAX_ATTEMPTS {
                    continue;
                }
                return Err("下载更新失败：断点范围无效（HTTP 416），请重试".to_owned());
            }
            Err(e) => {
                if attempt < MAX_ATTEMPTS {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    continue;
                }
                return Err(format!("下载更新失败：{e}"));
            }
        };

        let is_partial = resp.status() == 206;
        let header_len = resp
            .header("Content-Length")
            .and_then(|s| s.trim().parse::<u64>().ok());
        let file_expected_total = if expected_size > 0 {
            Some(expected_size)
        } else if is_partial {
            header_len.map(|rem| resume_from.saturating_add(rem))
        } else {
            header_len
        };

        let mut file = if is_partial && resume_from > 0 {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(part_path)
                .map_err(|e| format!("写入更新文件失败：{e}"))?
        } else {
            resume_from = 0;
            std::fs::File::create(part_path).map_err(|e| format!("写入更新文件失败：{e}"))?
        };

        let mut reader = resp.into_reader();
        let mut buf = vec![0u8; 64 * 1024];
        done = resume_from;
        let mut read_err: Option<String> = None;

        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    file.write_all(&buf[..n])
                        .map_err(|e| format!("写入更新文件失败：{e}"))?;
                    done += n as u64;
                    let cur = base_done + done;
                    progress(cur, grand_total.max(cur));
                }
                Err(e) => {
                    read_err = Some(e.to_string());
                    break;
                }
            }
        }
        let _ = file.flush();
        drop(file);

        let incomplete = match file_expected_total {
            Some(exp) if exp > 0 => done < exp,
            _ => done == 0,
        };

        if read_err.is_none() && !incomplete {
            break;
        }
        if attempt < MAX_ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            continue;
        }
        if let Some(err) = read_err {
            return Err(format!("下载更新中断（已保留断点，重试可续传）：{err}"));
        }
        if let Some(exp) = file_expected_total {
            return Err(format!(
                "更新包未完整下载（已下载 {done} / {exp} 字节），请检查网络或代理后重试"
            ));
        }
        return Err("更新包未完整下载，请重试".to_owned());
    }

    let digest = sha256_file(part_path).map_err(|e| format!("校验更新文件失败：{e}"))?;
    if digest != expected_sha {
        let _ = std::fs::remove_file(part_path);
        return Err("更新包校验失败（SHA-256 不匹配），请重试".to_owned());
    }
    let _ = std::fs::remove_file(final_path);
    std::fs::rename(part_path, final_path).map_err(|e| format!("保存更新文件失败：{e}"))?;
    Ok(done)
}

pub fn download(
    offer: &Offer,
    mut progress: impl FnMut(u64, u64),
) -> Result<StagedUpdate, String> {
    let dir = updates_dir()?;
    let ui_final = dir.join(format!("easytier-native-ui-{}-{}.exe", ARCH, offer.version));
    let ui_part = dir.join(format!("easytier-native-ui-{}-{}.part", ARCH, offer.version));
    let agent = settings::build_download_agent(&offer.proxy)?;
    let grand_total = offer.size + offer.service.as_ref().map(|s| s.size).unwrap_or(0);
    let ui_done = download_one(
        &agent,
        &offer.proxy,
        &offer.url,
        &offer.sha256,
        offer.size,
        &ui_final,
        &ui_part,
        0,
        grand_total,
        &mut progress,
    )?;

    let service_exe = if let Some(svc) = &offer.service {
        let svc_final = dir.join(format!("easytier-service-{}-{}.exe", ARCH, offer.version));
        let svc_part = dir.join(format!("easytier-service-{}-{}.part", ARCH, offer.version));
        download_one(
            &agent,
            &offer.proxy,
            &svc.url,
            &svc.sha256,
            svc.size,
            &svc_final,
            &svc_part,
            ui_done,
            grand_total,
            &mut progress,
        )?;
        Some(svc_final)
    } else {
        None
    };

    Ok(StagedUpdate {
        ui_exe: ui_final,
        service_exe,
    })
}

pub fn updates_dir() -> Result<PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .ok_or_else(|| "无法定位 LOCALAPPDATA".to_owned())?;
    let dir = base.join("EasyTierNative").join("updates");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建更新目录失败：{e}"))?;
    Ok(dir)
}

/// Starts the downloaded exe elevated; it swaps the running program (and
/// optionally `easytier-service.exe`) in place.
#[cfg(windows)]
pub fn apply(staged: &StagedUpdate) -> Result<(), String> {
    let target = std::env::current_exe().map_err(|e| format!("获取当前程序路径失败：{e}"))?;
    let args = match &staged.service_exe {
        Some(svc) => format!(
            "--apply-update \"{}\" --apply-service \"{}\"",
            target.display(),
            svc.display()
        ),
        None => format!("--apply-update \"{}\"", target.display()),
    };
    let code = shell_execute_runas(&staged.ui_exe, &args)?;
    if code <= 32 {
        return Err("已取消管理员授权，更新未执行".to_owned());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn apply(_staged: &StagedUpdate) -> Result<(), String> {
    Err("当前平台不支持自动更新".to_owned())
}

#[cfg(windows)]
fn shell_execute_runas(exe: &Path, args: &str) -> Result<isize, String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> isize;
    }

    let wide = |s: &std::ffi::OsStr| -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    };
    let operation: Vec<u16> = "runas".encode_utf16().chain(std::iter::once(0)).collect();
    let file = wide(exe.as_os_str());
    let parameters = wide(std::ffi::OsStr::new(args));
    let code = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            file.as_ptr(),
            parameters.as_ptr(),
            std::ptr::null(),
            1,
        )
    };
    Ok(code)
}

/// Runs inside the freshly downloaded exe (`--apply-update <target>`): asks the
/// old UI and tray helper to quit, swaps the UI binary (and optionally
/// `easytier-service.exe` if `--apply-service` was passed), then relaunches the
/// UI at normal integrity.
pub fn run_apply(target: &Path, staged_service: Option<&Path>) -> i32 {
    let Ok(new_exe) = std::env::current_exe() else {
        return 2;
    };
    let log_path = updates_dir().ok().map(|d| d.join("apply.log"));
    let log = |line: String| {
        if let Some(path) = &log_path {
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(file, "{line}");
            }
        }
    };
    log(format!(
        "apply start: {} -> {}",
        new_exe.display(),
        target.display()
    ));
    #[cfg(windows)]
    {
        crate::gate::signal_quit();
        crate::gate::signal_tray_exit();
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        match try_replace(target, &new_exe) {
            Ok(()) => {
                log("replaced ui".to_owned());
                break;
            }
            Err(e) => {
                if Instant::now() >= deadline {
                    let message = format!("更新未能完成，原程序保持可用：{e}");
                    log(message.clone());
                    #[cfg(windows)]
                    message_box(&message);
                    return 3;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }

    #[cfg(windows)]
    if let Some(new_svc) = staged_service {
        if let Some(dir) = target.parent() {
            let target_svc = dir.join("easytier-service.exe");
            if target_svc.exists() && new_svc.exists() {
                log(format!("updating service: {}", target_svc.display()));
                apply_service_binary(&target_svc, new_svc, &log);
                let _ = std::fs::remove_file(new_svc);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = staged_service;

    // explorer runs at medium integrity, so the relaunched UI is not elevated.
    let _ = std::process::Command::new("explorer.exe")
        .arg(target)
        .spawn();
    log("relaunched".to_owned());
    0
}

#[cfg(windows)]
fn apply_service_binary(target_svc: &Path, new_svc: &Path, log: &impl Fn(String)) {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let _ = Command::new("sc.exe")
        .args(["stop", "EasyTierService"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let stop_deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < stop_deadline {
        if let Ok(out) = Command::new("sc.exe")
            .args(["query", "EasyTierService"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout).to_ascii_uppercase();
            if text.contains("STOPPED") {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let replace_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match try_replace(target_svc, new_svc) {
            Ok(()) => {
                log("replaced service".to_owned());
                break;
            }
            Err(e) => {
                if Instant::now() >= replace_deadline {
                    log(format!("replace service failed: {e}"));
                    break;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }

    let _ = Command::new("sc.exe")
        .args(["start", "EasyTierService"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    log("restarted service".to_owned());
}

#[cfg(windows)]
fn message_box(text: &str) {
    use std::ffi::c_void;

    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut c_void,
            text: *const u16,
            caption: *const u16,
            flags: u32,
        ) -> i32;
    }

    let body: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let caption: Vec<u16> = "EasyTier 更新".encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(std::ptr::null_mut(), body.as_ptr(), caption.as_ptr(), 0x10);
    }
}

fn try_replace(target: &Path, new_exe: &Path) -> std::io::Result<()> {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "easytier-native-ui.exe".to_owned());
    let backup = target.with_file_name(format!("{name}.bak"));
    let _ = std::fs::remove_file(&backup);
    std::fs::rename(target, &backup)?;
    match std::fs::copy(new_exe, target) {
        Ok(_) => {
            // The backup is only needed until the copy lands; a failed delete
            // just leaves an inert extra file next to the program.
            let _ = std::fs::remove_file(&backup);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::rename(&backup, target);
            Err(e)
        }
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn is_newer(candidate: &str, current: &str) -> bool {
    version_tuple(candidate) > version_tuple(current)
}

/// Industry-standard monotonic update gate:
/// 1. Higher semantic version always updates.
/// 2. Same semantic version updates only when the remote CI build number is
///    strictly greater than the local binary's embedded build number.
/// Never downgrades and never loops on hash mismatches.
fn should_update(remote_ver: &str, remote_build: u64, local_ver: &str, local_build: u64) -> bool {
    let r = version_tuple(remote_ver);
    let l = version_tuple(local_ver);
    if r > l {
        return true;
    }
    if r == l && remote_build > 0 && remote_build > local_build {
        return true;
    }
    false
}

fn version_tuple(version: &str) -> [u64; 3] {
    let mut out = [0u64; 3];
    let version = version.trim().trim_start_matches('v');
    for (i, part) in version.split('.').take(3).enumerate() {
        let digits: String = part
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        out[i] = digits.parse().unwrap_or(0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.3.0", "0.2.9"));
        assert!(!is_newer("0.3.0", "0.3.0"));
        assert!(!is_newer("0.2.9", "0.3.0"));
        assert!(is_newer("v0.4", "0.3.9"));
    }

    #[test]
    fn monotonic_build_gate_handles_same_version_rebuilds() {
        assert!(should_update("0.5.8", 10, "0.5.7", 99));
        assert!(should_update("0.5.7", 43, "0.5.7", 42));
        assert!(should_update("0.5.7", 43, "0.5.7", 0));
        assert!(!should_update("0.5.7", 42, "0.5.7", 42));
        assert!(!should_update("0.5.7", 41, "0.5.7", 42));
        assert!(!should_update("0.5.7", 0, "0.5.7", 0));
        assert!(!should_update("0.5.6", 999, "0.5.7", 1));
    }
}