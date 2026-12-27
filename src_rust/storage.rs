//! `StorageManager` + `StartupRegistrar` — durable atomic persistence with `.bak` backups
//! and automatic `.bak`/`.tmp` recovery in `load_config()` and `load_downloads()`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use crate::models::{status, AppConfig, DownloadItem, HostRule};
use crate::proxy::try_validate_proxy_url;

/// Unique per-process counter for atomic `.tmp` files so concurrent writers never collide.
static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Retry attempts for `save_item_meta` (mirrors C# 3-attempt loop).
const META_ATTEMPTS: usize = 3;
/// Linear backoff step between attempts, ms (30, 60, 90).
const META_BACKOFF_BASE_MS: u64 = 30;

/// Read/write application state: `config.json`, `downloads.json`, and per-item resume meta.
#[derive(Clone, Debug)]
pub struct StorageManager {
    base: PathBuf,
}

impl Default for StorageManager {
    fn default() -> Self {
        Self::default_base()
    }
}

impl StorageManager {
    #[cfg(windows)]
    pub fn base_app_dir() -> PathBuf {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                return parent.to_path_buf();
            }
        }
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    }

    #[cfg(not(windows))]
    pub fn base_app_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("HYPERFETCH_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
        {
            let _ = std::fs::create_dir_all(&dir);
            return dir;
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                let has_state = parent.join("config.json").is_file()
                    || parent.join("downloads.json").is_file();
                if has_state && Self::dir_is_writable(parent) {
                    return parent.to_path_buf();
                }
            }
        }
        let xdg = dirs::config_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join(".config")))
            .map(|d| d.join("hyperfetch"))
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let _ = std::fs::create_dir_all(&xdg);
        xdg
    }

    #[cfg(not(windows))]
    fn dir_is_writable(dir: &Path) -> bool {
        let probe = dir.join(format!(".hf_write_probe_{}", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
        {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    }

    pub fn default_base() -> Self {
        Self {
            base: Self::base_app_dir(),
        }
    }

    pub fn with_base<P: AsRef<Path>>(dir: P) -> Self {
        Self {
            base: dir.as_ref().to_path_buf(),
        }
    }

    pub fn base_dir(&self) -> &Path {
        &self.base
    }

    pub fn config_path(&self) -> PathBuf {
        self.base.join("config.json")
    }

    pub fn downloads_path(&self) -> PathBuf {
        self.base.join("downloads.json")
    }

    /// Load `config.json` with automatic `.bak`/`.tmp` recovery and legacy proxy migration.
    ///
    /// Legacy fields (`ProxyForAllRequests`, `GofileToken`, `GofileWtSalt`) are stripped on save.
    /// If legacy `ProxyUrl` is non-empty:
    /// - Valid URLs are normalized (`host:port` -> `http://host:port`).
    /// - If legacy `ProxyForAllRequests` was explicitly `false`, the proxy is migrated into a
    ///   `*.gofile.io` host rule (unless one already specifies a proxy) and `ProxyUrl` is cleared
    ///   so non-Gofile downloads do not unexpectedly route through a Gofile-only proxy.
    /// - Otherwise, the normalized `ProxyUrl` stays as the global proxy.
    pub fn load_config(&self) -> AppConfig {
        let path = self.config_path();
        if let Some((raw_value, recovered)) =
            Self::load_json_with_recovery(&path, |v| v.is_object())
        {
            if let Ok(mut cfg) = serde_json::from_value::<AppConfig>(raw_value.clone()) {
                let migrated = migrate_legacy_config(&raw_value, &mut cfg);
                if recovered || migrated {
                    if let Ok(json) = serde_json::to_string(&cfg) {
                        let _ = Self::write_atomically_inner(&path, json.as_bytes(), !recovered);
                    }
                }
                return cfg;
            }
        }
        let def = AppConfig::default();
        self.save_config(&def);
        def
    }

    /// Save `config.json` atomically with `.bak` backup and `sync_all`.
    pub fn save_config(&self, config: &AppConfig) {
        if let Ok(json) = serde_json::to_string(config) {
            let _ = Self::write_atomically(&self.config_path(), json.as_bytes());
        }
    }

    /// Load `downloads.json` with automatic `.bak`/`.tmp` recovery and status normalization.
    pub fn load_downloads(&self) -> Vec<DownloadItem> {
        let path = self.downloads_path();
        let Some((raw_value, recovered)) = Self::load_json_with_recovery(&path, |v| v.is_array())
        else {
            return Vec::new();
        };
        let Ok(mut list) = serde_json::from_value::<Vec<DownloadItem>>(raw_value) else {
            return Vec::new();
        };
        for item in &mut list {
            if item.status == status::DOWNLOADING
                || item.status == status::CONNECTING
                || item.status == status::VERIFYING
            {
                item.status = status::PAUSED.to_string();
                item.speed_bps = 0.0;
                for seg in &mut item.segments {
                    if seg.status == status::RECEIVING || seg.status == status::CONNECTING {
                        seg.status = status::PAUSED.to_string();
                    }
                    seg.speed_bps = 0.0;
                }
            }
        }
        if recovered {
            if let Ok(json) = serde_json::to_string(&list) {
                let _ = Self::write_atomically_inner(&path, json.as_bytes(), false);
            }
        }
        list
    }

    /// Save `downloads.json` atomically with `.bak` backup and `sync_all`.
    pub fn save_downloads(&self, items: &[DownloadItem]) {
        let Ok(json) = serde_json::to_string(items) else {
            return;
        };
        let _ = Self::write_atomically(&self.downloads_path(), json.as_bytes());
    }

    /// Save per-item resume metadata `<save_path>.hyperfetch.json` atomically (3 retries).
    pub fn save_item_meta(&self, item: &DownloadItem) {
        if item.save_path.is_empty() {
            return;
        }
        let target = PathBuf::from(item.meta_file_path());
        for attempt in 0..META_ATTEMPTS {
            if Self::write_meta_once(item, &target).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(
                META_BACKOFF_BASE_MS * (attempt as u64 + 1),
            ));
        }
    }

    fn write_meta_once(item: &DownloadItem, target: &Path) -> std::io::Result<()> {
        let json = serde_json::to_string(item).map_err(std::io::Error::other)?;
        Self::write_atomically(target, json.as_bytes())
    }

    fn load_json_with_recovery<F>(target: &Path, validator: F) -> Option<(serde_json::Value, bool)>
    where
        F: Fn(&serde_json::Value) -> bool,
    {
        let mut candidates: Vec<(PathBuf, bool)> = Vec::new();
        candidates.push((target.to_path_buf(), false));
        candidates.push((PathBuf::from(format!("{}.bak", target.display())), true));
        candidates.push((PathBuf::from(format!("{}.tmp", target.display())), true));

        // Also inspect timestamped/sequenced `<target>.*.tmp` files newest first.
        if let (Some(parent), Some(fname)) = (target.parent(), target.file_name()) {
            let prefix = format!("{}.", fname.to_string_lossy());
            if let Ok(rd) = std::fs::read_dir(parent) {
                let mut extra: Vec<(SystemTime, PathBuf)> = rd
                    .filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        if name.starts_with(&prefix) && name.ends_with(".tmp") {
                            let mtime = e
                                .metadata()
                                .and_then(|m| m.modified())
                                .unwrap_or(SystemTime::UNIX_EPOCH);
                            Some((mtime, e.path()))
                        } else {
                            None
                        }
                    })
                    .collect();
                extra.sort_by(|a, b| b.0.cmp(&a.0));
                for (_, p) in extra {
                    candidates.push((p, true));
                }
            }
        }

        for (cand, is_recovery) in candidates {
            let Ok(text) = std::fs::read_to_string(&cand) else {
                continue;
            };
            let trimmed = text.trim_start_matches('\u{feff}');
            let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                continue;
            };
            if validator(&val) {
                return Some((val, is_recovery));
            }
        }
        None
    }

    fn write_atomically(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
        Self::write_atomically_inner(target, bytes, true)
    }

    /// Durable atomic replacement with `.bak` backup and `sync_all` (`File.Replace` + `fs.Flush(true)`).
    fn write_atomically_inner(
        target: &Path,
        bytes: &[u8],
        update_backup: bool,
    ) -> std::io::Result<()> {
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp = PathBuf::from(format!("{}.{pid}.{seq}.tmp", target.display()));
        let bak = PathBuf::from(format!("{}.bak", target.display()));

        let write_res = (|| -> std::io::Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(bytes)?;
            f.flush()?;
            f.sync_all()
        })();
        if let Err(e) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }

        #[cfg(windows)]
        {
            if update_backup && target.exists() {
                if replace_file_win32(target, &tmp, &bak).is_ok() {
                    return Ok(());
                }
            }
        }

        #[cfg(not(windows))]
        {
            if update_backup {
                if let Ok(meta) = std::fs::metadata(target) {
                    if meta.is_file() && meta.len() > 0 {
                        let bak_tmp = PathBuf::from(format!("{}.{pid}.{seq}.bak.tmp", target.display()));
                        let bak_res = (|| -> std::io::Result<()> {
                            let existing = std::fs::read(target)?;
                            let mut bf = std::fs::File::create(&bak_tmp)?;
                            bf.write_all(&existing)?;
                            bf.flush()?;
                            bf.sync_all()
                        })();
                        if bak_res.is_ok() {
                            if std::fs::rename(&bak_tmp, &bak).is_err() {
                                let _ = std::fs::remove_file(&bak_tmp);
                            }
                        } else {
                            let _ = std::fs::remove_file(&bak_tmp);
                        }
                    }
                }
            }
        }

        match std::fs::rename(&tmp, target) {
            Ok(()) => {
                #[cfg(not(windows))]
                {
                    if let Some(parent) = target.parent() {
                        if !parent.as_os_str().is_empty() {
                            if let Ok(dir_f) = std::fs::File::open(parent) {
                                let _ = dir_f.sync_all();
                            }
                        }
                    }
                }
                Ok(())
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    /// Remove item resume metadata along with any `.bak` / `.tmp` sidecars.
    pub fn delete_item_meta(&self, item: &DownloadItem) {
        if item.save_path.is_empty() {
            return;
        }
        let meta = item.meta_file_path();
        let _ = std::fs::remove_file(&meta);
        let _ = std::fs::remove_file(format!("{meta}.bak"));
        let _ = std::fs::remove_file(format!("{meta}.tmp"));
    }
}

#[cfg(windows)]
fn replace_file_win32(target: &Path, replacement: &Path, backup: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{ReplaceFileW, REPLACE_FILE_FLAGS};

    fn to_wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    let t = to_wide(target);
    let r = to_wide(replacement);
    let b = to_wide(backup);
    // REPLACEFILE_WRITE_THROUGH (0x1) | REPLACEFILE_IGNORE_MERGE_ERRORS (0x2)
    unsafe {
        ReplaceFileW(
            PCWSTR(t.as_ptr()),
            PCWSTR(r.as_ptr()),
            PCWSTR(b.as_ptr()),
            REPLACE_FILE_FLAGS(0x1 | 0x2),
            None,
            None,
        )
        .map_err(|e| std::io::Error::other(e.to_string()))
    }
}

/// Migrate legacy `config.json` entries (removed Gofile/ProxyScope fields & non-empty `ProxyUrl`).
/// Returns `true` when `config.json` should be re-saved in the new canonical schema.
fn migrate_legacy_config(raw: &serde_json::Value, cfg: &mut AppConfig) -> bool {
    let Some(obj) = raw.as_object() else {
        return false;
    };
    let has_legacy_keys = obj.contains_key("ProxyForAllRequests")
        || obj.contains_key("GofileToken")
        || obj.contains_key("GofileWtSalt");
    let legacy_proxy_for_all = obj
        .get("ProxyForAllRequests")
        .and_then(|v| v.as_bool());

    let mut changed = has_legacy_keys;

    if let Some(raw_proxy) = cfg
        .proxy_url
        .clone()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        match try_validate_proxy_url(&raw_proxy) {
            Ok(Some(normalized)) => {
                if legacy_proxy_for_all == Some(false) {
                    // Legacy Gofile-API-only proxy -> preserve it strictly for `*.gofile.io`.
                    let already_has_gofile = cfg.host_rules.iter().any(|r| {
                        let p = r.host_pattern.trim().to_ascii_lowercase();
                        (p == "gofile.io" || p == "*.gofile.io")
                            && r.proxy_url
                                .as_deref()
                                .is_some_and(|u| !u.trim().is_empty())
                    });
                    if !already_has_gofile {
                        cfg.host_rules.push(HostRule {
                            host_pattern: "*.gofile.io".to_string(),
                            max_connections: 0,
                            speed_limit_kbps: 0,
                            auth_header: None,
                            proxy_url: Some(normalized),
                        });
                    }
                    cfg.proxy_url = None;
                    changed = true;
                } else if cfg.proxy_url.as_deref() != Some(normalized.as_str()) {
                    cfg.proxy_url = Some(normalized);
                    changed = true;
                }
            }
            Ok(None) => {
                cfg.proxy_url = None;
                changed = true;
            }
            Err(_) => {
                // Keep invalid legacy value cleared so requests don't silently fail forever,
                // OR leave it to fail? Clearing invalid legacy ProxyUrl prevents broken startup.
                cfg.proxy_url = None;
                changed = true;
            }
        }
    } else if cfg.proxy_url.is_some() {
        cfg.proxy_url = None;
        changed = true;
    }

    changed
}

/// Windows HKCU Run registry key used by `StartupRegistrar`.
#[cfg(windows)]
pub const RUN_REG_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
pub const RUN_VALUE_NAME: &str = "HyperFetch";

#[cfg(windows)]
pub struct StartupRegistrar;

#[cfg(windows)]
impl StartupRegistrar {
    pub fn repair_run_entry_for_tray(exe_path: &str, reg_key: &str, value_name: &str) -> bool {
        if exe_path.is_empty() {
            return false;
        }
        let reg_key = if reg_key.is_empty() { RUN_REG_KEY } else { reg_key };
        let value_name = if value_name.is_empty() { RUN_VALUE_NAME } else { value_name };

        let Ok(key) = Self::open_run_key(reg_key, true) else {
            return false;
        };
        let Ok(current) = key.get_value::<String, _>(value_name) else {
            return false;
        };
        let current_l = current.to_lowercase();
        if current_l.contains(&crate::models::StartupOptions::TRAY_SWITCH.to_lowercase()) {
            return false;
        }
        if !current_l.contains(&exe_path.to_lowercase()) {
            return false;
        }
        let command = crate::models::StartupOptions::build_run_command(exe_path);
        key.set_value(value_name, &command).is_ok()
    }

    pub fn has_run_entry(exe_path: &str, reg_key: &str, value_name: &str) -> bool {
        if exe_path.is_empty() {
            return false;
        }
        let reg_key = if reg_key.is_empty() { RUN_REG_KEY } else { reg_key };
        let value_name = if value_name.is_empty() { RUN_VALUE_NAME } else { value_name };

        let Ok(key) = Self::open_run_key(reg_key, false) else {
            return false;
        };
        match key.get_value::<String, _>(value_name) {
            Ok(current) => current.to_lowercase().contains(&exe_path.to_lowercase()),
            Err(_) => false,
        }
    }

    fn open_run_key(reg_key: &str, write: bool) -> std::io::Result<winreg::RegKey> {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
        use winreg::RegKey;
        let sam = if write { KEY_READ | KEY_WRITE } else { KEY_READ };
        RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(reg_key, sam)
    }
}

#[cfg(not(windows))]
pub struct StartupRegistrar;

#[cfg(not(windows))]
impl StartupRegistrar {
    pub fn repair_run_entry_for_tray(_exe_path: &str, _reg_key: &str, _value_name: &str) -> bool {
        false
    }

    pub fn has_run_entry(_exe_path: &str, _reg_key: &str, _value_name: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::StorageManager;
    use crate::models::{status, AppConfig, DownloadItem};
    use std::path::PathBuf;

    fn base(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hf_storage_unit_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn save_downloads_round_trips_creates_bak_and_replaces_existing_file() {
        let dir = base("save_downloads");
        let sm = StorageManager::with_base(&dir);
        let target = sm.downloads_path();
        let bak = PathBuf::from(format!("{}.bak", target.display()));

        let mut first = DownloadItem::new("https://example.com/a.bin");
        first.status = status::COMPLETED.into();
        sm.save_downloads(&[first.clone()]);
        assert!(!bak.exists(), "no backup needed on initial creation");

        let mut second = DownloadItem::new("https://example.com/b.bin");
        second.status = status::PAUSED.into();
        sm.save_downloads(&[second.clone()]);
        assert!(bak.exists(), "overwrite must preserve previous file as .bak");

        let bak_parsed: Vec<DownloadItem> =
            serde_json::from_str(&std::fs::read_to_string(&bak).unwrap()).unwrap();
        assert_eq!(bak_parsed[0].url, first.url);
        let parsed: Vec<DownloadItem> =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(parsed[0].url, second.url);
    }

    #[test]
    fn load_config_and_downloads_recover_from_bak_and_tmp() {
        let dir = base("recovery");
        let sm = StorageManager::with_base(&dir);

        let cfg_v1 = AppConfig {
            default_connections: 12,
            speed_limit_kbps: 1221,
            ..AppConfig::default()
        };
        sm.save_config(&cfg_v1);
        let cfg_v2 = AppConfig {
            default_connections: 6,
            speed_limit_kbps: 610,
            ..AppConfig::default()
        };
        sm.save_config(&cfg_v2);
        // Corrupt primary config.json -> must recover v1 from .bak
        std::fs::write(sm.config_path(), "{corrupt").unwrap();
        let recovered = sm.load_config();
        assert_eq!(recovered.default_connections, 12);
        assert_eq!(recovered.speed_limit_kbps, 1221);

        // Remove primary and .bak, leave .tmp -> must recover from .tmp
        let _ = std::fs::remove_file(sm.config_path());
        let _ = std::fs::remove_file(format!("{}.bak", sm.config_path().display()));
        let tmp_cfg = AppConfig {
            default_connections: 4,
            ..AppConfig::default()
        };
        std::fs::write(
            format!("{}.tmp", sm.config_path().display()),
            serde_json::to_string(&tmp_cfg).unwrap(),
        )
        .unwrap();
        assert_eq!(sm.load_config().default_connections, 4);

        // Corrupt downloads.json -> recover from .bak
        let mut d1 = DownloadItem::new("https://example.com/1.bin");
        d1.status = status::DOWNLOADING.into();
        sm.save_downloads(&[d1]);
        sm.save_downloads(&[]);
        std::fs::write(sm.downloads_path(), "[truncated").unwrap();
        let dl_rec = sm.load_downloads();
        assert_eq!(dl_rec.len(), 1);
        assert_eq!(dl_rec[0].status, status::PAUSED);
    }

    #[test]
    fn write_atomically_flushes_and_renames_over_target() {
        let dir = base("write_atomically");
        let target = dir.join("data.json");
        StorageManager::write_atomically(&target, b"{\"v\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"v\":1}");
        StorageManager::write_atomically(&target, b"{\"v\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"v\":2}");
        assert_eq!(
            std::fs::read_to_string(dir.join("data.json.bak")).unwrap(),
            "{\"v\":1}"
        );
        assert!(!dir.join("data.json.tmp").exists());
    }
}
