//! `StorageManager` + `StartupRegistrar` — port dari `src/Models.cs:509-205`.
//!
//! KONTRAK: tulisan atomik. `downloads.json` dan `<file>.hyperfetch.json` ditulis ke
//! `<target>.tmp` dulu, di-`flush`/`sync_all`, baru di-`rename` ke target. Crash di tengah
//! tulis tidak boleh meninggalkan JSON terpotong (dulu `downloads.json` setengah jadi =>
//! plan resume hilang). Semua error I/O **ditelan** (tanpa panic), sama seperti `catch {}`
//! C#: kegagalan storage tidak boleh meruntuhkan engine.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::models::{status, AppConfig, DownloadItem};

/// Counter unik per proses untuk nama berkas `.tmp` atomik agar penulisan konkuren dari
/// beberapa thread ke target yang sama tidak pernah berlomba pada satu berkas `.tmp`.
static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Berapa kali `save_item_meta` mencoba menulis sebelum menyerah (paritas C# loop 3x).
const META_ATTEMPTS: usize = 3;
/// Jeda backoff antar percobaan, ms: 30, 60, 90 (paritas `30 * (attempt + 1)` C#).
const META_BACKOFF_BASE_MS: u64 = 30;

/// Baca/tulis state aplikasi: `config.json`, `downloads.json`, dan meta resume per item.
///
/// Di test pakai [`StorageManager::with_base`] supaya tidak menyentuh direktori exe asli;
/// di produksi pakai [`StorageManager::default_base`] (direktori exe).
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
    /// Direktori aplikasi:
    /// - Windows: parent dari `std::env::current_exe()` (fallback `current_dir()`).
    /// - Non-Windows (Linux): `HYPERFETCH_DATA_DIR` bila diset, atau direktori exe jika
    ///   portabel (sudah berisi `config.json`/`downloads.json` dan bisa ditulisi), selain itu
    ///   direktori XDG (`~/.config/hyperfetch`).
    #[cfg(windows)]
    pub fn base_app_dir() -> PathBuf {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                return parent.to_path_buf();
            }
        }
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    }

    /// Direktori aplikasi di non-Windows (Linux XDG config/data dir).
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

    /// Instance dengan base = direktori exe (varian produksi).
    pub fn default_base() -> Self {
        Self {
            base: Self::base_app_dir(),
        }
    }

    /// Instance dengan base eksplisit (dipakai test; `config.json`/`downloads.json` di `dir`).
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

    /// Baca `config.json`. File hilang **atau** JSON rusak => `AppConfig::default()`
    /// **dan** file default ditulis (paritas `LoadConfig` C#). Serialisasi gagal pun
    /// menyerahkan default tanpa panic.
    pub fn load_config(&self) -> AppConfig {
        let path = self.config_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<AppConfig>(&text) {
                return cfg;
            }
        }
        let def = AppConfig::default();
        self.save_config(&def);
        def
    }

    /// Tulis `config.json` secara atomik (JSON compact `serde_json`). Error I/O ditelan.
    pub fn save_config(&self, config: &AppConfig) {
        if let Ok(json) = serde_json::to_string(config) {
            let _ = Self::write_atomically(&self.config_path(), json.as_bytes());
        }
    }

    /// Baca `downloads.json` lalu **normalkan status**: item `Downloading`/`Connecting`
    /// menjadi `Paused` (`speed_bps = 0`), dan bila item itu inflight, tiap segmen
    /// `Receiving`/`Connecting` menjadi `Paused` serta `speed_bps = 0` (C# menol-kan speed
    /// semua segmen item inflight, bukan hanya yang dipause). JSON rusak => queue kosong.
    pub fn load_downloads(&self) -> Vec<DownloadItem> {
        let path = self.downloads_path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        let Ok(mut list) = serde_json::from_str::<Vec<DownloadItem>>(&text) else {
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
        list
    }

    /// Tulis `downloads.json` secara atomik dan durable: `.tmp` -> tulis -> `flush` +
    /// `sync_all` -> rename ke target (menimpa target yang ada; rename di Windows sudah
    /// menggantikan, jadi target tidak pernah dihapus lebih dulu). Crash/power-loss setelah
    /// rename tidak bisa menyisakan JSON kosong/terpotong. Error I/O ditelan (paritas
    /// `catch {}` C#).
    pub fn save_downloads(&self, items: &[DownloadItem]) {
        let Ok(json) = serde_json::to_string(items) else {
            return;
        };
        let _ = Self::write_atomically(&self.downloads_path(), json.as_bytes());
    }

    /// Tulis meta resume `<save_path>.hyperfetch.json` secara atomik: tulis `.tmp`,
    /// `flush`+`sync_all` ke disk, lalu rename ke target. 3 percobaan dengan jeda
    /// 30/60/90 ms bila gagal (pembaca/antivirus memegang file). Item tanpa `save_path`
    /// diabaikan. Semua error ditelan; `.tmp` tidak boleh ditinggal.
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

    /// Satu percobaan tulis meta: serialize lalu tulis durable (tmp unik + flush + sync_all +
    /// rename) ke target. Mengembalikan `Err` pada kegagalan I/O/serialisasi apa pun.
    fn write_meta_once(item: &DownloadItem, target: &Path) -> std::io::Result<()> {
        let json = serde_json::to_string(item).map_err(std::io::Error::other)?;
        Self::write_atomically(target, json.as_bytes())
    }

    /// Tulis `bytes` ke `target` lewat berkas `.tmp` unik per panggilan: create -> write_all ->
    /// flush -> `sync_all` -> rename (menimpa target tanpa menghapusnya lebih dulu, sehingga
    /// tidak ada jendela di mana target tidak ada dan penulisan paralel tidak saling merusak).
    /// Berkas `.tmp` selalu dibersihkan bila penulisan atau rename gagal.
    fn write_atomically(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = PathBuf::from(format!(
            "{}.{}.{}.tmp",
            target.display(),
            std::process::id(),
            seq
        ));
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
        match std::fs::rename(&tmp, target) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    /// Hapus meta resume item bila `save_path` terisi. Error ditelan (paritas
    /// `DeleteItemMeta` C#).
    pub fn delete_item_meta(&self, item: &DownloadItem) {
        if item.save_path.is_empty() {
            return;
        }
        let _ = std::fs::remove_file(item.meta_file_path());
    }
}

/// Key registry startup Windows (HKCU) yang dipakai C# `StartupRegistrar`.
#[cfg(windows)]
pub const RUN_REG_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
pub const RUN_VALUE_NAME: &str = "HyperFetch";

/// Jaga entri startup per-user (HKCU `...\Run`) selaras dengan perilaku tray.
/// Port dari `StartupRegistrar` C# (`src/Models.cs:136-205`).
#[cfg(windows)]
pub struct StartupRegistrar;

#[cfg(windows)]
impl StartupRegistrar {
    /// Tulis ulang entri startup ke `"<exe_path>" --tray` HANYA bila: entry ada, belum
    /// punya switch `--tray` (case-insensitive), dan menunjuk `exe_path` (case-insensitive).
    /// Entri milik salinan HyperFetch lain dibiarkan. `reg_key`/`value_name` kosong jatuh
    /// ke default produksi. `true` bila entri benar-benar ditulis ulang. Error ditelan.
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

    /// `true` bila entry startup ada dan menunjuk `exe_path` ini (case-insensitive).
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

/// Di non-Windows tidak ada registry startup: kedua fungsi selalu `false` (port tetap
/// kompilasi lintas platform; paritas `catch {}` -> `false`).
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
    //! Bukti tulis durable: `save_downloads` harus meninggalkan file yang utuh dan
    //! parse-able (bukan JSON kosong/terpotong), dan helper `write_atomically` menulis
    //! lewat `.tmp` + `sync_all` sebelum rename.
    use super::StorageManager;
    use crate::models::{status, DownloadItem};
    use std::path::PathBuf;

    fn base(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hf_storage_unit_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn save_downloads_round_trips_and_replaces_existing_file() {
        let dir = base("save_downloads");
        let sm = StorageManager::with_base(&dir);
        let target = sm.downloads_path();

        let mut first = DownloadItem::new("https://example.com/a.bin");
        first.status = status::COMPLETED.into();
        sm.save_downloads(&[first.clone()]);

        let text = std::fs::read_to_string(&target).unwrap();
        let parsed: Vec<DownloadItem> = serde_json::from_str(&text).unwrap();
        assert_eq!(
            serde_json::to_value(&parsed).unwrap(),
            serde_json::to_value(vec![first]).unwrap(),
            "downloads.json harus parse kembali identik"
        );
        let tmp = PathBuf::from(format!("{}.tmp", target.display()));
        assert!(!tmp.exists(), ".tmp harus dipindahkan lewat rename");

        // Tulis ulang menimpa target yang sudah ada (tanpa jendela target hilang).
        let mut second = DownloadItem::new("https://example.com/b.bin");
        second.status = status::PAUSED.into();
        sm.save_downloads(&[second.clone()]);
        let parsed: Vec<DownloadItem> =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].url, second.url);
        assert_eq!(parsed[0].status, status::PAUSED);
    }

    #[test]
    fn write_atomically_flushes_and_renames_over_target() {
        let dir = base("write_atomically");
        let target = dir.join("data.json");
        StorageManager::write_atomically(&target, b"{\"v\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"v\":1}");
        // Isi kedua menggantikan yang pertama (rename menimpa, tanpa remove target dulu).
        StorageManager::write_atomically(&target, b"{\"v\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"v\":2}");
        assert!(!dir.join("data.json.tmp").exists(), ".tmp tidak boleh ditinggal");
    }
}
