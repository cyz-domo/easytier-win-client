//! Encrypted multi-channel backup & restore (Local file, WebDAV, GitHub Gist).
//!
//! All network configs are sealed client-side with Argon2id + AES-256-GCM before
//! leaving the device, so remote storage providers only ever see ciphertext.
//! Stored channel credentials are protected at rest via Windows DPAPI.

use std::path::PathBuf;

use aes_gcm::{aead::Aead, Aes256Gcm, KeyInit, Nonce};
use argon2::Argon2;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde::{Deserialize, Serialize};

use crate::service;
use crate::settings;

const VAULT_SCHEMA: &str = "easytier-vault-v1";
const DEFAULT_GIST_FILENAME: &str = "easytier-backup.etvault";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Channel {
    Local,
    WebDav,
    Gist,
}

impl Channel {
    pub fn label(self) -> &'static str {
        match self {
            Channel::Local => "本地加密文件",
            Channel::WebDav => "WebDAV",
            Channel::Gist => "GitHub Gist",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupInstance {
    pub id: String,
    pub name: String,
    pub config_toml: String,
    pub rpc_port: u16,
    pub auto_start: bool,
    pub remote_manage: bool,
    pub whitelist: Vec<String>,
    pub console_log_level: Option<String>,
}

impl From<&service::Instance> for BackupInstance {
    fn from(inst: &service::Instance) -> Self {
        Self {
            id: inst.id.clone(),
            name: inst.name.clone(),
            config_toml: inst.config_toml.clone(),
            rpc_port: inst.rpc_port,
            auto_start: inst.auto_start,
            remote_manage: inst.remote_manage,
            whitelist: inst.whitelist.clone(),
            console_log_level: inst.console_log_level.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultPayload {
    pub exported_at: String,
    pub instances: Vec<BackupInstance>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultEnvelope {
    pub schema: String,
    pub kdf: String,
    pub salt: String,
    pub nonce: String,
    pub ciphertext: String,
    pub updated_at: String,
    pub instance_count: usize,
}

#[derive(Clone, Debug)]
pub struct BackupConfig {
    pub passphrase: String,
    pub local_enabled: bool,
    pub local_path: String,
    pub webdav_enabled: bool,
    pub webdav_url: String,
    pub webdav_user: String,
    pub webdav_pass: String,
    pub gist_enabled: bool,
    pub gist_token: String,
    pub gist_id: String,
    pub gist_filename: String,
    pub last_backup_at: String,
    pub last_backup_summary: String,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            passphrase: String::new(),
            local_enabled: true,
            local_path: default_local_backup_path().to_string_lossy().into_owned(),
            webdav_enabled: false,
            webdav_url: String::new(),
            webdav_user: String::new(),
            webdav_pass: String::new(),
            gist_enabled: false,
            gist_token: String::new(),
            gist_id: String::new(),
            gist_filename: DEFAULT_GIST_FILENAME.to_owned(),
            last_backup_at: String::new(),
            last_backup_summary: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct StoredBackupConfig {
    #[serde(default)]
    passphrase: String,
    #[serde(default = "default_true")]
    local_enabled: bool,
    #[serde(default)]
    local_path: String,
    #[serde(default)]
    webdav_enabled: bool,
    #[serde(default)]
    webdav_url: String,
    #[serde(default)]
    webdav_user: String,
    #[serde(default)]
    webdav_pass: String,
    #[serde(default)]
    gist_enabled: bool,
    #[serde(default)]
    gist_token: String,
    #[serde(default)]
    gist_id: String,
    #[serde(default)]
    gist_filename: String,
    #[serde(default)]
    last_backup_at: String,
    #[serde(default)]
    last_backup_summary: String,
}

fn default_true() -> bool {
    true
}

pub fn default_local_backup_path() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let docs = PathBuf::from(&profile).join("Documents");
        if docs.exists() {
            return docs.join("easytier-backup.etvault");
        }
    }
    config_dir().join("easytier-backup.etvault")
}

pub fn emergency_snapshot_path() -> PathBuf {
    config_dir().join("pre-restore-emergency.etvault")
}

fn config_dir() -> PathBuf {
    if let Ok(app) = std::env::var("APPDATA") {
        return PathBuf::from(app).join("EasyTierNative");
    }
    PathBuf::from(".")
}

fn config_path() -> PathBuf {
    config_dir().join("backup-config.json")
}

pub fn load_config() -> BackupConfig {
    let Ok(bytes) = std::fs::read(config_path()) else {
        return BackupConfig::default();
    };
    let Ok(stored) = serde_json::from_slice::<StoredBackupConfig>(&bytes) else {
        return BackupConfig::default();
    };
    let local_path = if stored.local_path.trim().is_empty() {
        default_local_backup_path().to_string_lossy().into_owned()
    } else {
        stored.local_path
    };
    let gist_filename = if stored.gist_filename.trim().is_empty() {
        DEFAULT_GIST_FILENAME.to_owned()
    } else {
        stored.gist_filename
    };
    BackupConfig {
        passphrase: unprotect_secret(&stored.passphrase),
        local_enabled: stored.local_enabled,
        local_path,
        webdav_enabled: stored.webdav_enabled,
        webdav_url: stored.webdav_url,
        webdav_user: stored.webdav_user,
        webdav_pass: unprotect_secret(&stored.webdav_pass),
        gist_enabled: stored.gist_enabled,
        gist_token: unprotect_secret(&stored.gist_token),
        gist_id: stored.gist_id,
        gist_filename,
        last_backup_at: stored.last_backup_at,
        last_backup_summary: stored.last_backup_summary,
    }
}

pub fn save_config(cfg: &BackupConfig) {
    let stored = StoredBackupConfig {
        passphrase: protect_secret(&cfg.passphrase),
        local_enabled: cfg.local_enabled,
        local_path: cfg.local_path.clone(),
        webdav_enabled: cfg.webdav_enabled,
        webdav_url: cfg.webdav_url.clone(),
        webdav_user: cfg.webdav_user.clone(),
        webdav_pass: protect_secret(&cfg.webdav_pass),
        gist_enabled: cfg.gist_enabled,
        gist_token: protect_secret(&cfg.gist_token),
        gist_id: cfg.gist_id.clone(),
        gist_filename: cfg.gist_filename.clone(),
        last_backup_at: cfg.last_backup_at.clone(),
        last_backup_summary: cfg.last_backup_summary.clone(),
    };
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&stored) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &bytes).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
            return;
        }
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::write(path, bytes);
    }
}

// ---------------------------------------------------------------------------
// Zero-Knowledge Vault Encryption (Argon2id + AES-256-GCM)
// ---------------------------------------------------------------------------

pub fn seal_vault(instances: &[BackupInstance], passphrase: &str) -> Result<String, String> {
    if passphrase.trim().len() < 4 {
        return Err("请先设置至少 4 位的主备份密码".to_owned());
    }
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let payload = VaultPayload {
        exported_at: now.clone(),
        instances: instances.to_vec(),
    };
    let plaintext = serde_json::to_vec(&payload)
        .map_err(|e| format!("序列化网络配置失败：{e}"))?;

    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    getrandom::getrandom(&mut salt).map_err(|e| format!("生成随机盐失败：{e}"))?;
    getrandom::getrandom(&mut nonce_bytes).map_err(|e| format!("生成随机 Nonce 失败：{e}"))?;

    let mut key = [0u8; 32];
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), &salt, &mut key)
        .map_err(|e| format!("密钥派生失败：{e}"))?;

    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|_| "初始化 AES-256-GCM 加密器失败".to_owned())?;
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_ref())
        .map_err(|_| "加密备份数据失败".to_owned())?;

    let envelope = VaultEnvelope {
        schema: VAULT_SCHEMA.to_owned(),
        kdf: "argon2id".to_owned(),
        salt: B64.encode(salt),
        nonce: B64.encode(nonce_bytes),
        ciphertext: B64.encode(ciphertext),
        updated_at: now,
        instance_count: instances.len(),
    };
    serde_json::to_string_pretty(&envelope).map_err(|e| format!("编码备份信封失败：{e}"))
}

pub fn open_vault(vault_json: &str, passphrase: &str) -> Result<VaultPayload, String> {
    if passphrase.trim().is_empty() {
        return Err("请输入主备份密码后再恢复".to_owned());
    }
    let envelope: VaultEnvelope = serde_json::from_str(vault_json)
        .map_err(|e| format!("备份文件格式无效：{e}"))?;
    if envelope.schema != VAULT_SCHEMA {
        return Err(format!("不支持的备份版本：{}", envelope.schema));
    }
    let salt = B64
        .decode(envelope.salt.trim())
        .map_err(|_| "备份文件 salt 字段损坏".to_owned())?;
    let nonce_bytes = B64
        .decode(envelope.nonce.trim())
        .map_err(|_| "备份文件 nonce 字段损坏".to_owned())?;
    if nonce_bytes.len() != 12 {
        return Err("备份文件 nonce 长度无效".to_owned());
    }
    let ciphertext = B64
        .decode(envelope.ciphertext.trim())
        .map_err(|_| "备份文件密文损坏".to_owned())?;

    let mut key = [0u8; 32];
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), &salt, &mut key)
        .map_err(|e| format!("密钥派生失败：{e}"))?;

    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|_| "初始化 AES-256-GCM 解密器失败".to_owned())?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce_bytes), ciphertext.as_ref())
        .map_err(|_| "解密失败：主备份密码错误或备份内容已被篡改".to_owned())?;

    serde_json::from_slice::<VaultPayload>(&plaintext)
        .map_err(|e| format!("解析备份内容失败：{e}"))
}

// ---------------------------------------------------------------------------
// Multi-channel Backup & Restore Operations
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct BackupOutcome {
    pub succeeded: Vec<String>,
    pub failed: Vec<(String, String)>,
    pub new_gist_id: Option<String>,
    pub timestamp: String,
    pub instance_count: usize,
}

pub fn backup_all(
    cfg: &BackupConfig,
    instances: &[BackupInstance],
    proxy: &str,
) -> Result<BackupOutcome, String> {
    if instances.is_empty() {
        return Err("当前没有可备份的网络实例".to_owned());
    }
    if !cfg.local_enabled && !cfg.webdav_enabled && !cfg.gist_enabled {
        return Err("请至少启用一个备份渠道".to_owned());
    }
    let vault_json = seal_vault(instances, &cfg.passphrase)?;

    let mut succeeded = Vec::new();
    let mut failed = Vec::new();
    let mut new_gist_id = None;

    if cfg.local_enabled {
        match write_local_file(&cfg.local_path, &vault_json) {
            Ok(()) => succeeded.push(Channel::Local.label().to_owned()),
            Err(e) => failed.push((Channel::Local.label().to_owned(), e)),
        }
    }

    if cfg.webdav_enabled {
        match upload_webdav(cfg, &vault_json, proxy) {
            Ok(()) => succeeded.push(Channel::WebDav.label().to_owned()),
            Err(e) => failed.push((Channel::WebDav.label().to_owned(), e)),
        }
    }

    if cfg.gist_enabled {
        match upload_gist(cfg, &vault_json, proxy) {
            Ok(id) => {
                if !id.is_empty() && id != cfg.gist_id.trim() {
                    new_gist_id = Some(id);
                }
                succeeded.push(Channel::Gist.label().to_owned());
            }
            Err(e) => failed.push((Channel::Gist.label().to_owned(), e)),
        }
    }

    let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    Ok(BackupOutcome {
        succeeded,
        failed,
        new_gist_id,
        timestamp,
        instance_count: instances.len(),
    })
}

pub fn restore_from(
    channel: Channel,
    cfg: &BackupConfig,
    proxy: &str,
) -> Result<VaultPayload, String> {
    let raw = match channel {
        Channel::Local => read_local_file(&cfg.local_path)?,
        Channel::WebDav => download_webdav(cfg, proxy)?,
        Channel::Gist => download_gist(cfg, proxy)?,
    };
    open_vault(&raw, &cfg.passphrase)
}

pub fn write_local_file(path_str: &str, content: &str) -> Result<(), String> {
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return Err("本地备份路径不能为空".to_owned());
    }
    let path = PathBuf::from(trimmed);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建备份目录失败：{e}"))?;
        }
    }
    let tmp = path.with_extension("etvault.tmp");
    if std::fs::write(&tmp, content.as_bytes()).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(&path, content.as_bytes()).map_err(|e| format!("写入本地备份文件失败：{e}"))
}

fn read_local_file(path_str: &str) -> Result<String, String> {
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return Err("本地备份路径不能为空".to_owned());
    }
    std::fs::read_to_string(trimmed).map_err(|e| format!("读取本地备份文件失败：{e}"))
}

fn webdav_auth_header(user: &str, pass: &str) -> Option<String> {
    if user.trim().is_empty() && pass.is_empty() {
        return None;
    }
    Some(format!("Basic {}", B64.encode(format!("{}:{pass}", user.trim()))))
}

fn upload_webdav(cfg: &BackupConfig, content: &str, proxy: &str) -> Result<(), String> {
    let url = cfg.webdav_url.trim();
    if url.is_empty() {
        return Err("WebDAV 文件 URL 不能为空".to_owned());
    }
    let agent = settings::build_agent(proxy)?;
    let mut req = agent
        .put(url)
        .set("Content-Type", "application/json; charset=utf-8")
        .set("User-Agent", "easytier-native-client");
    if let Some(auth) = webdav_auth_header(&cfg.webdav_user, &cfg.webdav_pass) {
        req = req.set("Authorization", &auth);
    }
    req.send_string(content)
        .map_err(|e| format!("WebDAV 上传失败：{e}"))?;
    Ok(())
}

fn download_webdav(cfg: &BackupConfig, proxy: &str) -> Result<String, String> {
    let url = cfg.webdav_url.trim();
    if url.is_empty() {
        return Err("WebDAV 文件 URL 不能为空".to_owned());
    }
    let agent = settings::build_agent(proxy)?;
    let mut req = agent.get(url).set("User-Agent", "easytier-native-client");
    if let Some(auth) = webdav_auth_header(&cfg.webdav_user, &cfg.webdav_pass) {
        req = req.set("Authorization", &auth);
    }
    req.call()
        .map_err(|e| format!("WebDAV 下载失败：{e}"))?
        .into_string()
        .map_err(|e| format!("读取 WebDAV 响应失败：{e}"))
}

fn upload_gist(cfg: &BackupConfig, content: &str, proxy: &str) -> Result<String, String> {
    let token = cfg.gist_token.trim();
    if token.is_empty() {
        return Err("GitHub Token 不能为空（需具备 gist 权限）".to_owned());
    }
    let filename = if cfg.gist_filename.trim().is_empty() {
        DEFAULT_GIST_FILENAME
    } else {
        cfg.gist_filename.trim()
    };
    let agent = settings::build_agent(proxy)?;
    let gist_id = cfg.gist_id.trim();

    let mut files = serde_json::Map::new();
    files.insert(
        filename.to_owned(),
        serde_json::json!({ "content": content }),
    );
    let body = serde_json::json!({
        "description": "EasyTier Encrypted Network Backup",
        "public": false,
        "files": files,
    });

    let resp = if gist_id.is_empty() {
        agent
            .post("https://api.github.com/gists")
            .set("Authorization", &format!("Bearer {token}"))
            .set("Accept", "application/vnd.github+json")
            .set("User-Agent", "easytier-native-client")
            .send_json(body)
            .map_err(|e| format!("创建 GitHub Gist 失败：{e}"))?
    } else {
        agent
            .patch(&format!("https://api.github.com/gists/{gist_id}"))
            .set("Authorization", &format!("Bearer {token}"))
            .set("Accept", "application/vnd.github+json")
            .set("User-Agent", "easytier-native-client")
            .send_json(body)
            .map_err(|e| format!("更新 GitHub Gist 失败：{e}"))?
    };

    let text = resp
        .into_string()
        .map_err(|e| format!("读取 Gist 响应失败：{e}"))?;
    let val: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("解析 Gist 响应失败：{e}"))?;
    Ok(val
        .get("id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(gist_id)
        .to_owned())
}

fn download_gist(cfg: &BackupConfig, proxy: &str) -> Result<String, String> {
    let gist_id = cfg.gist_id.trim();
    if gist_id.is_empty() {
        return Err("请填写要恢复的 GitHub Gist ID".to_owned());
    }
    let token = cfg.gist_token.trim();
    let agent = settings::build_agent(proxy)?;
    let mut req = agent
        .get(&format!("https://api.github.com/gists/{gist_id}"))
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", "easytier-native-client");
    if !token.is_empty() {
        req = req.set("Authorization", &format!("Bearer {token}"));
    }
    let text = req
        .call()
        .map_err(|e| format!("获取 GitHub Gist 失败：{e}"))?
        .into_string()
        .map_err(|e| format!("读取 Gist 响应失败：{e}"))?;
    let val: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("解析 Gist 响应失败：{e}"))?;
    let files = val
        .get("files")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "Gist 中未找到任何文件".to_owned())?;

    let preferred = if cfg.gist_filename.trim().is_empty() {
        DEFAULT_GIST_FILENAME
    } else {
        cfg.gist_filename.trim()
    };
    let entry = files
        .get(preferred)
        .or_else(|| files.iter().find(|(k, _)| k.ends_with(".etvault")).map(|(_, v)| v))
        .or_else(|| files.values().next())
        .ok_or_else(|| "Gist 中未找到备份文件".to_owned())?;

    if let Some(content) = entry.get("content").and_then(serde_json::Value::as_str) {
        if entry.get("truncated").and_then(serde_json::Value::as_bool) != Some(true) {
            return Ok(content.to_owned());
        }
    }
    if let Some(raw_url) = entry.get("raw_url").and_then(serde_json::Value::as_str) {
        let mut r = agent.get(raw_url).set("User-Agent", "easytier-native-client");
        if !token.is_empty() {
            r = r.set("Authorization", &format!("Bearer {token}"));
        }
        return r
            .call()
            .map_err(|e| format!("下载 Gist 原始内容失败：{e}"))?
            .into_string()
            .map_err(|e| format!("读取 Gist 原始内容失败：{e}"));
    }
    Err("Gist 文件内容为空".to_owned())
}

// ---------------------------------------------------------------------------
// At-rest credential protection via Windows DPAPI
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn protect_secret(plain: &str) -> String {
    use std::ffi::c_void;

    if plain.is_empty() {
        return String::new();
    }

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            data_in: *const DataBlob,
            desc: *const u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
    }

    let mut input = plain.as_bytes().to_vec();
    let in_blob = DataBlob {
        cb_data: input.len() as u32,
        pb_data: input.as_mut_ptr(),
    };
    let mut out_blob = DataBlob {
        cb_data: 0,
        pb_data: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            0x01, // CRYPTPROTECT_UI_FORBIDDEN
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pb_data.is_null() {
        return plain.to_owned();
    }
    let encoded = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
        let s = format!("dpapi:{}", B64.encode(slice));
        LocalFree(out_blob.pb_data as *mut c_void);
        s
    };
    encoded
}

#[cfg(windows)]
fn unprotect_secret(stored: &str) -> String {
    use std::ffi::c_void;

    let Some(b64) = stored.strip_prefix("dpapi:") else {
        return stored.to_owned();
    };
    let Ok(mut raw) = B64.decode(b64.trim()) else {
        return String::new();
    };

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptUnprotectData(
            data_in: *const DataBlob,
            desc: *mut *mut u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
    }

    let in_blob = DataBlob {
        cb_data: raw.len() as u32,
        pb_data: raw.as_mut_ptr(),
    };
    let mut out_blob = DataBlob {
        cb_data: 0,
        pb_data: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            0x01, // CRYPTPROTECT_UI_FORBIDDEN
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pb_data.is_null() {
        return String::new();
    }
    let plain = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
        let s = String::from_utf8_lossy(slice).into_owned();
        LocalFree(out_blob.pb_data as *mut c_void);
        s
    };
    plain
}

#[cfg(not(windows))]
fn protect_secret(plain: &str) -> String {
    plain.to_owned()
}

#[cfg(not(windows))]
fn unprotect_secret(stored: &str) -> String {
    stored.to_owned()
}
