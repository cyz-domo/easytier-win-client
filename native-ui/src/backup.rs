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
use sha2::{Digest, Sha256};

use crate::service;
use crate::settings;

const VAULT_SCHEMA: &str = "easytier-vault-v1";
const DEFAULT_GIST_FILENAME: &str = "easytier-backup.etvault";
const GIST_DESCRIPTION: &str = "EasyTier Encrypted Network Backup";
/// Default public GitHub OAuth App Client ID (Device Flow enabled, no secret needed).
const DEFAULT_GITHUB_CLIENT_ID: &str = "Ov23li3mnVV5rtltH3pM";
const BUILTIN_GITHUB_CLIENT_ID: Option<&str> = option_env!("EASYTIER_GITHUB_CLIENT_ID");

fn builtin_github_client_id() -> &'static str {
    BUILTIN_GITHUB_CLIENT_ID
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GITHUB_CLIENT_ID)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Channel {
    Local,
    WebDav,
    Gist,
}

impl Channel {
    pub fn label(self) -> &'static str {
        match self {
            Channel::Local => crate::i18n::t("本地加密文件", "Local File"),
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
    #[serde(default)]
    pub config_server: Option<String>,
}

impl From<&service::Instance> for BackupInstance {
    fn from(inst: &service::Instance) -> Self {
        Self {
            // Strip device-local instance_id and hostname so restoring onto
            // another PC never causes duplicate node IDs or hostname collisions.
            id: String::new(),
            name: inst.name.clone(),
            config_toml: if inst.is_web_managed() {
                String::new()
            } else {
                strip_device_identity(&inst.config_toml)
            },
            rpc_port: inst.rpc_port,
            auto_start: inst.auto_start,
            remote_manage: inst.remote_manage,
            whitelist: inst.whitelist.clone(),
            console_log_level: inst.console_log_level.clone(),
            config_server: inst.config_server.clone(),
        }
    }
}

/// Removes device-specific `instance_id` and `hostname` from a TOML config
/// before sealing into a portable backup.
pub fn strip_device_identity(toml_text: &str) -> String {
    if let Ok(mut doc) = toml_text.parse::<toml_edit::DocumentMut>() {
        doc.remove("instance_id");
        doc.remove("hostname");
        return doc.to_string();
    }
    toml_text
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("instance_id") && !trimmed.starts_with("hostname")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Extracts `hostname` from an existing local TOML config so a merge/update
/// restore keeps the local machine's hostname intact.
pub fn extract_hostname(toml_text: &str) -> Option<String> {
    let doc = toml_text.parse::<toml_edit::DocumentMut>().ok()?;
    let h = doc.get("hostname")?.as_str()?.trim();
    if h.is_empty() {
        None
    } else {
        Some(h.to_owned())
    }
}

/// Injects the target machine's `instance_id` (and optional preserved local
/// `hostname`) into a restored TOML config.
pub fn apply_local_identity(
    toml_text: &str,
    local_instance_id: &str,
    local_hostname: Option<&str>,
) -> String {
    if let Ok(mut doc) = toml_text.parse::<toml_edit::DocumentMut>() {
        doc.insert("instance_id", toml_edit::value(local_instance_id));
        if let Some(h) = local_hostname.filter(|s| !s.trim().is_empty()) {
            doc.insert("hostname", toml_edit::value(h));
        } else {
            doc.remove("hostname");
        }
        return doc.to_string();
    }
    let mut out = format!("instance_id = \"{local_instance_id}\"\n");
    if let Some(h) = local_hostname.filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("hostname = \"{h}\"\n"));
    }
    out.push_str(toml_text);
    out
}

/// Computes a stable content hash over the portable backup payload (ignoring
/// device-local IDs/hostnames) to deduplicate auto-backups and detect changes.
pub fn compute_content_hash(instances: &[BackupInstance]) -> String {
    let mut sorted = instances.to_vec();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let bytes = serde_json::to_vec(&sorted).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    hex
}

pub fn local_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Windows-PC".to_owned())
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
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub content_hash: String,
}

#[derive(Clone, Debug)]
pub struct RemoteMeta {
    pub channel: Channel,
    pub revision: u64,
    pub updated_at: String,
    pub device_name: String,
    pub instance_count: usize,
    pub content_hash: String,
}

#[derive(Clone, Debug)]
pub struct BackupConfig {
    pub passphrase: String,
    pub auto_backup: bool,
    pub local_enabled: bool,
    pub local_path: String,
    pub webdav_enabled: bool,
    pub webdav_url: String,
    pub webdav_user: String,
    pub webdav_pass: String,
    pub gist_enabled: bool,
    pub gist_token: String,
    pub gist_user: String,
    pub gist_client_id: String,
    pub gist_id: String,
    pub gist_filename: String,
    pub last_backup_at: String,
    pub last_backup_summary: String,
    pub last_synced_revision: u64,
    pub last_synced_hash: String,
    pub last_synced_device: String,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            passphrase: String::new(),
            auto_backup: false,
            local_enabled: true,
            local_path: default_local_backup_path().to_string_lossy().into_owned(),
            webdav_enabled: false,
            webdav_url: String::new(),
            webdav_user: String::new(),
            webdav_pass: String::new(),
            gist_enabled: false,
            gist_token: String::new(),
            gist_user: String::new(),
            gist_client_id: String::new(),
            gist_id: String::new(),
            gist_filename: DEFAULT_GIST_FILENAME.to_owned(),
            last_backup_at: String::new(),
            last_backup_summary: String::new(),
            last_synced_revision: 0,
            last_synced_hash: String::new(),
            last_synced_device: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct StoredBackupConfig {
    #[serde(default)]
    passphrase: String,
    #[serde(default)]
    auto_backup: bool,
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
    gist_user: String,
    #[serde(default)]
    gist_client_id: String,
    #[serde(default)]
    gist_id: String,
    #[serde(default)]
    gist_filename: String,
    #[serde(default)]
    last_backup_at: String,
    #[serde(default)]
    last_backup_summary: String,
    #[serde(default)]
    last_synced_revision: u64,
    #[serde(default)]
    last_synced_hash: String,
    #[serde(default)]
    last_synced_device: String,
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
        auto_backup: stored.auto_backup,
        local_enabled: stored.local_enabled,
        local_path,
        webdav_enabled: stored.webdav_enabled,
        webdav_url: stored.webdav_url,
        webdav_user: stored.webdav_user,
        webdav_pass: unprotect_secret(&stored.webdav_pass),
        gist_enabled: stored.gist_enabled,
        gist_token: unprotect_secret(&stored.gist_token),
        gist_user: stored.gist_user,
        gist_client_id: stored.gist_client_id,
        gist_id: stored.gist_id,
        gist_filename,
        last_backup_at: stored.last_backup_at,
        last_backup_summary: stored.last_backup_summary,
        last_synced_revision: stored.last_synced_revision,
        last_synced_hash: stored.last_synced_hash,
        last_synced_device: stored.last_synced_device,
    }
}

pub fn save_config(cfg: &BackupConfig) {
    let stored = StoredBackupConfig {
        passphrase: protect_secret(&cfg.passphrase),
        auto_backup: cfg.auto_backup,
        local_enabled: cfg.local_enabled,
        local_path: cfg.local_path.clone(),
        webdav_enabled: cfg.webdav_enabled,
        webdav_url: cfg.webdav_url.clone(),
        webdav_user: cfg.webdav_user.clone(),
        webdav_pass: protect_secret(&cfg.webdav_pass),
        gist_enabled: cfg.gist_enabled,
        gist_token: protect_secret(&cfg.gist_token),
        gist_user: cfg.gist_user.clone(),
        gist_client_id: cfg.gist_client_id.clone(),
        gist_id: cfg.gist_id.clone(),
        gist_filename: cfg.gist_filename.clone(),
        last_backup_at: cfg.last_backup_at.clone(),
        last_backup_summary: cfg.last_backup_summary.clone(),
        last_synced_revision: cfg.last_synced_revision,
        last_synced_hash: cfg.last_synced_hash.clone(),
        last_synced_device: cfg.last_synced_device.clone(),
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

pub fn seal_vault(
    instances: &[BackupInstance],
    passphrase: &str,
    revision: u64,
) -> Result<(String, String), String> {
    if passphrase.trim().len() < 4 {
        return Err("请先设置至少 4 位的主备份密码".to_owned());
    }
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let content_hash = compute_content_hash(instances);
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
        revision,
        device_name: local_device_name(),
        content_hash: content_hash.clone(),
    };
    let json = serde_json::to_string_pretty(&envelope)
        .map_err(|e| format!("编码备份信封失败：{e}"))?;
    Ok((json, content_hash))
}

pub fn peek_envelope(vault_json: &str) -> Option<VaultEnvelope> {
    let env: VaultEnvelope = serde_json::from_str(vault_json).ok()?;
    if env.schema == VAULT_SCHEMA {
        Some(env)
    } else {
        None
    }
}

pub fn open_vault(vault_json: &str, passphrase: &str) -> Result<(VaultPayload, VaultEnvelope), String> {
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

    let payload = serde_json::from_slice::<VaultPayload>(&plaintext)
        .map_err(|e| format!("解析备份内容失败：{e}"))?;
    Ok((payload, envelope))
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
    pub revision: u64,
    pub content_hash: String,
    pub device_name: String,
}

#[derive(Clone, Debug)]
pub enum BackupRunResult {
    Done(BackupOutcome),
    Conflict(RemoteMeta),
    SkippedUnchanged,
}

fn probe_channel_meta(channel: Channel, cfg: &BackupConfig, proxy: &str) -> Option<RemoteMeta> {
    let raw = match channel {
        Channel::Local => read_local_file(&cfg.local_path).ok()?,
        Channel::WebDav => download_webdav(cfg, proxy).ok()?,
        Channel::Gist => download_gist(cfg, proxy).ok()?,
    };
    let env = peek_envelope(&raw)?;
    Some(RemoteMeta {
        channel,
        revision: env.revision,
        updated_at: env.updated_at,
        device_name: env.device_name,
        instance_count: env.instance_count,
        content_hash: env.content_hash,
    })
}

pub fn backup_all(
    cfg: &BackupConfig,
    instances: &[BackupInstance],
    proxy: &str,
    force: bool,
    auto_triggered: bool,
) -> Result<BackupRunResult, String> {
    if instances.is_empty() {
        return Err("当前没有可备份的网络实例".to_owned());
    }
    if !cfg.local_enabled && !cfg.webdav_enabled && !cfg.gist_enabled {
        return Err("请至少启用一个备份渠道".to_owned());
    }

    let current_hash = compute_content_hash(instances);
    if auto_triggered && !cfg.last_synced_hash.is_empty() && cfg.last_synced_hash == current_hash {
        return Ok(BackupRunResult::SkippedUnchanged);
    }

    // Optimistic concurrency check against remote channels (Gist / WebDAV):
    // if a remote copy has a higher revision (and different content hash),
    // pause and surface a conflict instead of silently overwriting another PC's edits.
    let mut max_remote_rev = cfg.last_synced_revision;
    if !force {
        for (enabled, ch) in [
            (cfg.gist_enabled, Channel::Gist),
            (cfg.webdav_enabled, Channel::WebDav),
        ] {
            if !enabled {
                continue;
            }
            if let Some(meta) = probe_channel_meta(ch, cfg, proxy) {
                if meta.revision > max_remote_rev {
                    max_remote_rev = meta.revision;
                }
                if meta.revision > cfg.last_synced_revision
                    && meta.content_hash != current_hash
                {
                    return Ok(BackupRunResult::Conflict(meta));
                }
            }
        }
    } else {
        for (enabled, ch) in [
            (cfg.gist_enabled, Channel::Gist),
            (cfg.webdav_enabled, Channel::WebDav),
        ] {
            if enabled {
                if let Some(meta) = probe_channel_meta(ch, cfg, proxy) {
                    max_remote_rev = max_remote_rev.max(meta.revision);
                }
            }
        }
    }

    let next_rev = max_remote_rev.saturating_add(1).max(1);
    let (vault_json, content_hash) = seal_vault(instances, &cfg.passphrase, next_rev)?;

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
    Ok(BackupRunResult::Done(BackupOutcome {
        succeeded,
        failed,
        new_gist_id,
        timestamp,
        instance_count: instances.len(),
        revision: next_rev,
        content_hash,
        device_name: local_device_name(),
    }))
}

pub fn restore_from(
    channel: Channel,
    cfg: &BackupConfig,
    proxy: &str,
) -> Result<(VaultPayload, VaultEnvelope), String> {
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

fn normalize_webdav_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("WebDAV 地址不能为空".to_owned());
    }
    if trimmed.ends_with('/') {
        return Ok(format!("{trimmed}{DEFAULT_GIST_FILENAME}"));
    }
    // If the last path segment has no extension (e.g. .../dav/easytier-backup),
    // treat it as a folder path and append the default vault filename.
    if let Some(after_scheme) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        if let Some(slash) = after_scheme.find('/') {
            let path = &after_scheme[slash..];
            let last_seg = path.rsplit('/').next().unwrap_or("");
            if !last_seg.is_empty() && !last_seg.contains('.') {
                return Ok(format!("{trimmed}/{DEFAULT_GIST_FILENAME}"));
            }
        }
    }
    Ok(trimmed.to_owned())
}

fn ensure_webdav_dirs(agent: &ureq::Agent, file_url: &str, auth: Option<&str>) {
    let Some((scheme, rest)) = file_url.split_once("://") else {
        return;
    };
    let Some((host, path)) = rest.split_once('/') else {
        return;
    };
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() <= 1 {
        return;
    }
    // Walk parent directories (excluding the final filename) and issue MKCOL.
    // Skip the bare "/dav" root segment common to Jianguoyun / Nextcloud.
    let mut cur = format!("{scheme}://{host}");
    for (idx, seg) in segs[..segs.len() - 1].iter().enumerate() {
        cur.push('/');
        cur.push_str(seg);
        if idx == 0 && seg.eq_ignore_ascii_case("dav") {
            continue;
        }
        let mut req = agent
            .request("MKCOL", &format!("{cur}/"))
            .set("User-Agent", "easytier-native-client");
        if let Some(a) = auth {
            req = req.set("Authorization", a);
        }
        let _ = req.call();
    }
}

fn format_webdav_err(action: &str, url: &str, err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(401, _) => {
            format!("WebDAV {action}失败 (401)：用户名或应用密码错误")
        }
        ureq::Error::Status(403, _) => {
            format!("WebDAV {action}拒绝访问 (403)：请确认应用密码权限，且勿在 /dav/ 根目录直传文件（当前目标：{url}）")
        }
        ureq::Error::Status(404, _) => {
            format!("WebDAV {action}失败 (404)：远程文件或目录不存在（{url}）")
        }
        other => format!("WebDAV {action}失败：{other}"),
    }
}

fn upload_webdav(cfg: &BackupConfig, content: &str, proxy: &str) -> Result<(), String> {
    let url = normalize_webdav_url(&cfg.webdav_url)?;
    let agent = settings::build_agent(proxy)?;
    let auth = webdav_auth_header(&cfg.webdav_user, &cfg.webdav_pass);
    ensure_webdav_dirs(&agent, &url, auth.as_deref());
    let mut req = agent
        .put(&url)
        .set("Content-Type", "application/json; charset=utf-8")
        .set("User-Agent", "easytier-native-client");
    if let Some(a) = auth.as_deref() {
        req = req.set("Authorization", a);
    }
    req.send_string(content)
        .map_err(|e| format_webdav_err("上传", &url, e))?;
    Ok(())
}

fn download_webdav(cfg: &BackupConfig, proxy: &str) -> Result<String, String> {
    let url = normalize_webdav_url(&cfg.webdav_url)?;
    let agent = settings::build_agent(proxy)?;
    let mut req = agent.get(&url).set("User-Agent", "easytier-native-client");
    if let Some(auth) = webdav_auth_header(&cfg.webdav_user, &cfg.webdav_pass) {
        req = req.set("Authorization", &auth);
    }
    req.call()
        .map_err(|e| format_webdav_err("下载", &url, e))?
        .into_string()
        .map_err(|e| format!("读取 WebDAV 响应失败：{e}"))
}

// ---------------------------------------------------------------------------
// GitHub OAuth Device Flow + Automatic Gist Discovery
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct DeviceCodeInfo {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval_secs: u64,
    pub expires_in_secs: u64,
}

pub fn effective_github_client_id(cfg: &BackupConfig) -> String {
    let custom = cfg.gist_client_id.trim();
    if !custom.is_empty() {
        return custom.to_owned();
    }
    builtin_github_client_id().to_owned()
}

pub fn start_github_device_flow(client_id: &str, proxy: &str) -> Result<DeviceCodeInfo, String> {
    let cid = client_id.trim();
    if cid.is_empty() {
        return Err("请先填写 GitHub OAuth App Client ID（在 GitHub Developer Settings 创建并勾选 Enable Device Flow）".to_owned());
    }
    let agent = settings::build_agent(proxy)?;
    let resp = agent
        .post("https://github.com/login/device/code")
        .set("Accept", "application/json")
        .set("User-Agent", "easytier-native-client")
        .send_form(&[("client_id", cid), ("scope", "gist")])
        .map_err(|e| format!("请求 GitHub 设备码失败：{e}"))?;
    let text = resp
        .into_string()
        .map_err(|e| format!("读取设备码响应失败：{e}"))?;
    let val: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("解析设备码响应失败：{e}"))?;
    if let Some(err) = val.get("error_description").and_then(serde_json::Value::as_str) {
        return Err(format!("GitHub 拒绝设备码请求：{err}"));
    }
    let device_code = val
        .get("device_code")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "设备码响应缺少 device_code".to_owned())?
        .to_owned();
    let user_code = val
        .get("user_code")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "设备码响应缺少 user_code".to_owned())?
        .to_owned();
    let verification_uri = val
        .get("verification_uri")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("https://github.com/login/device")
        .to_owned();
    let interval_secs = val
        .get("interval")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(5)
        .max(5);
    let expires_in_secs = val
        .get("expires_in")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(900);
    Ok(DeviceCodeInfo {
        device_code,
        user_code,
        verification_uri,
        interval_secs,
        expires_in_secs,
    })
}

pub fn poll_github_device_token(
    client_id: &str,
    info: &DeviceCodeInfo,
    proxy: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(String, String), String> {
    let agent = settings::build_agent(proxy)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(info.expires_in_secs);
    let mut interval = info.interval_secs;

    while std::time::Instant::now() < deadline {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("已取消 GitHub 设备码授权".to_owned());
        }
        std::thread::sleep(std::time::Duration::from_secs(interval));
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("已取消 GitHub 设备码授权".to_owned());
        }

        let resp = match agent
            .post("https://github.com/login/oauth/access_token")
            .set("Accept", "application/json")
            .set("User-Agent", "easytier-native-client")
            .send_form(&[
                ("client_id", client_id.trim()),
                ("device_code", info.device_code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ]) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let Ok(text) = resp.into_string() else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if let Some(token) = val.get("access_token").and_then(serde_json::Value::as_str) {
            let user = fetch_github_user(&agent, token).unwrap_or_default();
            return Ok((token.to_owned(), user));
        }
        match val.get("error").and_then(serde_json::Value::as_str) {
            Some("authorization_pending") => continue,
            Some("slow_down") => {
                interval += 5;
                continue;
            }
            Some("expired_token") => return Err("设备码已过期，请重新获取".to_owned()),
            Some("access_denied") => return Err("你取消了 GitHub 授权".to_owned()),
            Some(other) => {
                let desc = val
                    .get("error_description")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(other);
                return Err(format!("GitHub 授权失败：{desc}"));
            }
            None => continue,
        }
    }
    Err("等待 GitHub 授权超时，请重试".to_owned())
}

fn fetch_github_user(agent: &ureq::Agent, token: &str) -> Result<String, String> {
    let text = agent
        .get("https://api.github.com/user")
        .set("Authorization", &format!("Bearer {token}"))
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", "easytier-native-client")
        .call()
        .map_err(|e| format!("{e}"))?
        .into_string()
        .map_err(|e| format!("{e}"))?;
    let val: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{e}"))?;
    Ok(val
        .get("login")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned())
}

fn find_backup_gist(
    agent: &ureq::Agent,
    token: &str,
    preferred_filename: &str,
) -> Result<Option<String>, String> {
    if token.is_empty() {
        return Ok(None);
    }
    let text = agent
        .get("https://api.github.com/gists?per_page=100")
        .set("Authorization", &format!("Bearer {token}"))
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", "easytier-native-client")
        .call()
        .map_err(|e| format!("查询 GitHub Gist 列表失败：{e}"))?
        .into_string()
        .map_err(|e| format!("读取 Gist 列表失败：{e}"))?;
    let list: Vec<serde_json::Value> = serde_json::from_str(&text)
        .map_err(|e| format!("解析 Gist 列表失败：{e}"))?;
    for item in &list {
        let Some(id) = item.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let desc = item
            .get("description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let has_file = item
            .get("files")
            .and_then(serde_json::Value::as_object)
            .map(|files| {
                files.contains_key(preferred_filename)
                    || files.keys().any(|k| k.ends_with(".etvault"))
            })
            .unwrap_or(false);
        if has_file || desc == GIST_DESCRIPTION {
            return Ok(Some(id.to_owned()));
        }
    }
    Ok(None)
}

fn upload_gist(cfg: &BackupConfig, content: &str, proxy: &str) -> Result<String, String> {
    let token = cfg.gist_token.trim();
    if token.is_empty() {
        return Err("请先通过设备码登录 GitHub（或在高级设置中填写 Token）".to_owned());
    }
    let filename = if cfg.gist_filename.trim().is_empty() {
        DEFAULT_GIST_FILENAME
    } else {
        cfg.gist_filename.trim()
    };
    let agent = settings::build_agent(proxy)?;
    let mut gist_id = cfg.gist_id.trim().to_owned();
    if gist_id.is_empty() {
        if let Ok(Some(found)) = find_backup_gist(&agent, token, filename) {
            gist_id = found;
        }
    }

    let mut files = serde_json::Map::new();
    files.insert(
        filename.to_owned(),
        serde_json::json!({ "content": content }),
    );
    let body = serde_json::json!({
        "description": GIST_DESCRIPTION,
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
        .unwrap_or(&gist_id)
        .to_owned())
}

fn download_gist(cfg: &BackupConfig, proxy: &str) -> Result<String, String> {
    let token = cfg.gist_token.trim();
    let preferred = if cfg.gist_filename.trim().is_empty() {
        DEFAULT_GIST_FILENAME
    } else {
        cfg.gist_filename.trim()
    };
    let agent = settings::build_agent(proxy)?;
    let mut gist_id = cfg.gist_id.trim().to_owned();
    if gist_id.is_empty() {
        if token.is_empty() {
            return Err("请先通过设备码登录 GitHub（或填写 Gist ID）".to_owned());
        }
        gist_id = find_backup_gist(&agent, token, preferred)?
            .ok_or_else(|| "未在你的 GitHub 账号下找到 EasyTier 备份 Gist".to_owned())?;
    }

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
