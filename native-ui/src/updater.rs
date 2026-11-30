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

const REPO: &str = "cyz-domo/easytier-win-client";
const RELEASES_URL: &str =
    "https://api.github.com/repos/cyz-domo/easytier-win-client/releases?per_page=50";
const MANIFEST_NAME: &str = "latest-native.json";

pub const ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x64"
};

#[derive(Clone, Debug)]
pub struct Offer {
    pub version: String,
    pub tag: String,
    pub notes: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    /// Proxy that actually reached GitHub, reused for the download.
    pub proxy: String,
}

pub fn current_version() -> &'static str {
    crate::VERSION.trim_start_matches('v')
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
    let releases_url = settings::build_url(&proxy, RELEASES_URL);
    let body = agent
        .get(&releases_url)
        .set("User-Agent", "easytier-native-client")
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(format_api_error)?
        .into_string()
        .map_err(|_| {
            crate::i18n::t("读取版本列表失败", "Failed to read release list").to_owned()
        })?;
    let releases: Vec<Value> =
        serde_json::from_str(&body).map_err(|e| format!("解析版本列表失败：{e}"))?;
    let Some(release) = releases.iter().find(|r| {
        r.get("draft").and_then(Value::as_bool) != Some(true)
            && r.get("tag_name")
                .and_then(Value::as_str)
                .map(|t| t.starts_with("native-v"))
                .unwrap_or(false)
    }) else {
        return Ok(None);
    };
    let tag = text(release, "tag_name");
    let version = tag.trim_start_matches("native-v").to_owned();
    if !is_newer(&version, current_version()) {
        return Ok(None);
    }

    let manifest_url = release
        .get("assets")
        .and_then(Value::as_array)
        .and_then(|assets| assets.iter().find(|a| text(a, "name") == MANIFEST_NAME))
        .map(|a| text(a, "browser_download_url"))
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| {
            format!("https://github.com/{REPO}/releases/download/{tag}/{MANIFEST_NAME}")
        });
    let manifest_body = agent
        .get(&settings::build_url(&proxy, &manifest_url))
        .set("User-Agent", "easytier-native-client")
        .call()
        .map_err(|e| format!("读取更新清单失败：{e}"))?
        .into_string()
        .map_err(|e| format!("读取更新清单失败：{e}"))?;
    let manifest: Value =
        serde_json::from_str(&manifest_body).map_err(|e| format!("解析更新清单失败：{e}"))?;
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
    let manifest_version = text(&manifest, "version");
    Ok(Some(Offer {
        version: if manifest_version.is_empty() {
            version
        } else {
            manifest_version
        },
        tag,
        notes: text(&manifest, "notes"),
        url,
        sha256,
        size: asset.get("size").and_then(Value::as_u64).unwrap_or(0),
        proxy,
    }))
}

/// Direct GitHub is unreachable on most mainland networks, so a direct check
/// first looks for a local proxy instead of failing silently.
fn resolve_proxy(proxy: &str) -> String {
    let proxy = proxy.trim();
    if !proxy.is_empty() && proxy != "direct" {
        return proxy.to_owned();
    }
    match settings::detect_local_proxies().first() {
        Some(found) => format!("local:{}", found.addr),
        None => "direct".to_owned(),
    }
}

pub fn download(
    offer: &Offer,
    mut progress: impl FnMut(u64, u64),
) -> Result<PathBuf, String> {
    let dir = updates_dir()?;
    let final_path = dir.join(format!("easytier-native-ui-{}-{}.exe", ARCH, offer.version));
    let part_path = dir.join(format!("easytier-native-ui-{}-{}.part", ARCH, offer.version));
    let agent = settings::build_download_agent(&offer.proxy)?;
    let resp = agent
        .get(&settings::build_url(&offer.proxy, &offer.url))
        .set("User-Agent", "easytier-native-client")
        .call()
        .map_err(|e| format!("下载更新失败：{e}"))?;
    let total = offer.size;
    let mut reader = resp.into_reader();
    let mut file =
        std::fs::File::create(&part_path).map_err(|e| format!("写入更新文件失败：{e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("下载更新失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n])
            .map_err(|e| format!("写入更新文件失败：{e}"))?;
        done += n as u64;
        progress(done, total.max(done));
    }
    file.flush().map_err(|e| format!("写入更新文件失败：{e}"))?;
    drop(file);
    if offer.sha256.len() != 64 || !offer.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        let _ = std::fs::remove_file(&part_path);
        return Err("更新包缺少有效的 SHA-256 校验值".to_owned());
    }
    let digest = format!("{:x}", hasher.finalize());
    if digest != offer.sha256 {
        let _ = std::fs::remove_file(&part_path);
        return Err("更新包校验失败（SHA-256 不匹配），请重试".to_owned());
    }
    let _ = std::fs::remove_file(&final_path);
    std::fs::rename(&part_path, &final_path).map_err(|e| format!("保存更新文件失败：{e}"))?;
    Ok(final_path)
}

pub fn updates_dir() -> Result<PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .ok_or_else(|| "无法定位 LOCALAPPDATA".to_owned())?;
    let dir = base.join("EasyTierNative").join("updates");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建更新目录失败：{e}"))?;
    Ok(dir)
}

/// Starts the downloaded exe elevated; it swaps the running program in place.
#[cfg(windows)]
pub fn apply(new_exe: &Path) -> Result<(), String> {
    let target = std::env::current_exe().map_err(|e| format!("获取当前程序路径失败：{e}"))?;
    let args = format!("--apply-update \"{}\"", target.display());
    let code = shell_execute_runas(new_exe, &args)?;
    if code <= 32 {
        return Err("已取消管理员授权，更新未执行".to_owned());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn apply(_new_exe: &Path) -> Result<(), String> {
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
/// old UI and tray helper to quit, then swaps the binary once the image lock
/// is released and relaunches it at normal integrity.
pub fn run_apply(target: &Path) -> i32 {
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
                log("replaced".to_owned());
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
    // explorer runs at medium integrity, so the relaunched UI is not elevated.
    let _ = std::process::Command::new("explorer.exe")
        .arg(target)
        .spawn();
    log("relaunched".to_owned());
    0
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
}