//! Tipe data engine HyperFetch — port dari `src/Models.cs`.
//!
//! KONTRAK GLOBAL (mengikat semua task): nama kunci JSON **PascalCase** persis seperti
//! `JavaScriptSerializer` C#, supaya `downloads.json` / `config.json` / `*.hyperfetch.json`
//! tulisan C# bisa dibaca balik dan sebaliknya. Setiap field punya default (C# ctor / nilai
//! nol), dan field asing diabaikan saat deserialisasi (perilaku JavaScriptSerializer).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Status string yang dipakai bersama C# — bandingkan selalu dengan konstanta ini,
/// jangan literal, supaya salah ketik tidak lolos.
pub mod status {
    pub const QUEUED: &str = "Queued";
    pub const CONNECTING: &str = "Connecting";
    pub const DOWNLOADING: &str = "Downloading";
    pub const VERIFYING: &str = "Verifying";
    pub const PAUSED: &str = "Paused";
    pub const COMPLETED: &str = "Completed";
    pub const ERROR: &str = "Error";
    pub const WAITING: &str = "Waiting";
    pub const RECEIVING: &str = "Receiving";
}

/// Post-queue power action values.
pub mod post_action {
    pub const NONE: &str = "None";
    pub const LOCK: &str = "Lock";
    pub const SLEEP: &str = "Sleep";
    pub const SHUTDOWN: &str = "Shutdown";
}

/// Per-host override rule (wildcard `*.example.com` or exact host).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct HostRule {
    #[serde(rename = "HostPattern")]
    pub host_pattern: String,
    #[serde(rename = "MaxConnections")]
    pub max_connections: i32,
    #[serde(rename = "SpeedLimitKbps")]
    pub speed_limit_kbps: i32,
    #[serde(rename = "AuthHeader")]
    pub auth_header: Option<String>,
    #[serde(rename = "ProxyUrl")]
    pub proxy_url: Option<String>,
}

impl Default for HostRule {
    fn default() -> Self {
        Self {
            host_pattern: String::new(),
            max_connections: 0,
            speed_limit_kbps: 0,
            auth_header: None,
            proxy_url: None,
        }
    }
}

/// Potongan byte yang dikerjakan satu koneksi. Rentang `StartByte..=EndByte` inklusif;
/// `CurrentByte` = byte terakhir yang sudah diterima, jadi batas unduh berikutnya adalah
/// `CurrentByte + 1` dan segmen selesai ketika `CurrentByte > EndByte`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SegmentState {
    #[serde(rename = "Id", default)]
    pub id: i32,
    #[serde(rename = "StartByte", default)]
    pub start_byte: i64,
    #[serde(rename = "CurrentByte", default)]
    pub current_byte: i64,
    #[serde(rename = "EndByte", default)]
    pub end_byte: i64,
    #[serde(rename = "Status", default)]
    pub status: String,
    #[serde(rename = "SpeedBps", default)]
    pub speed_bps: f64,
}

impl Default for SegmentState {
    fn default() -> Self {
        Self {
            id: 0,
            start_byte: 0,
            current_byte: 0,
            end_byte: 0,
            status: status::WAITING.into(),
            speed_bps: 0.0,
        }
    }
}

impl SegmentState {
    pub fn new(id: i32, start: i64, end: i64) -> Self {
        Self {
            id,
            start_byte: start,
            current_byte: start,
            end_byte: end,
            status: status::WAITING.into(),
            speed_bps: 0.0,
        }
    }

    /// Batas eksklusif byte berikutnya yang harus diambil (CurrentByte..=EndByte).
    pub fn next_offset(&self) -> i64 {
        self.current_byte + 1
    }

    pub fn downloaded_bytes(&self) -> i64 {
        (self.current_byte - self.start_byte).max(0)
    }

    pub fn total_bytes(&self) -> i64 {
        if self.end_byte >= self.start_byte {
            self.end_byte - self.start_byte + 1
        } else {
            0
        }
    }

    pub fn remaining_bytes(&self) -> i64 {
        (self.end_byte - self.current_byte + 1).max(0)
    }

    pub fn is_complete(&self) -> bool {
        self.current_byte > self.end_byte
    }
}

/// Satu item unduhan — bentuknya sama persis dengan `DownloadItem` C#.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct DownloadItem {
    #[serde(rename = "Id")]
    pub id: String,
    #[serde(rename = "Url")]
    pub url: String,
    #[serde(rename = "FileName")]
    pub file_name: String,
    #[serde(rename = "SavePath")]
    pub save_path: String,
    #[serde(rename = "Category")]
    pub category: String,
    #[serde(rename = "TotalBytes")]
    pub total_bytes: i64,
    #[serde(rename = "DownloadedBytes")]
    pub downloaded_bytes: i64,
    #[serde(rename = "SupportsRange")]
    pub supports_range: bool,
    #[serde(rename = "Status")]
    pub status: String,
    #[serde(rename = "ErrorMessage")]
    pub error_message: Option<String>,
    #[serde(rename = "SpeedBps")]
    pub speed_bps: f64,
    #[serde(rename = "MaxConnections")]
    pub max_connections: i32,
    #[serde(rename = "Headers")]
    pub headers: HashMap<String, String>,
    #[serde(rename = "AddedAt")]
    pub added_at: String,
    #[serde(rename = "CompletedAt")]
    pub completed_at: Option<String>,
    #[serde(rename = "ActiveSeconds")]
    pub active_seconds: f64,
    #[serde(rename = "Segments")]
    pub segments: Vec<SegmentState>,

    /// Digest untuk verifikasi saat transfer selesai ("sha256:ab12..."), dari header
    /// Digest/Content-MD5 server atau ditempel user. Kosong berarti "tidak diketahui".
    #[serde(rename = "ExpectedHash")]
    pub expected_hash: Option<String>,
    /// Siapa yang memberi `ExpectedHash`: "server" (header respons) atau "user"
    /// (ditempel, atau lewat local API). Dipakai hanya untuk menjelaskan mismatch.
    #[serde(rename = "ExpectedHashSource")]
    pub expected_hash_source: Option<String>,
    /// SHA-256 file selesai, selalu dihitung supaya unduhan bisa dicek ulang nanti
    /// tanpa mengunduh lagi.
    #[serde(rename = "Sha256")]
    pub sha256: Option<String>,
    /// Validator dari probe supaya resume bisa mengirim If-Range: server menjawab 200
    /// (file berubah) alih-alih byte range dari file yang salah.
    #[serde(rename = "ETag")]
    pub etag: Option<String>,
    #[serde(rename = "LastModified")]
    pub last_modified: Option<String>,
    /// Alasan engine membuang rencana parsial (file berubah di server, rencana tidak
    /// koheren). Disimpan setelah transfer agar jendela task bisa menjelaskan kenapa
    /// unduhan mulai lagi dari byte 0.
    #[serde(rename = "RestartReason")]
    pub restart_reason: Option<String>,
    /// Koneksi yang sedang dipakai engine; turun saat server menjawab 429/503 supaya
    /// host yang membatasi laju tidak dihantam jumlah koneksi penuh.
    #[serde(rename = "AdaptiveConnections")]
    pub adaptive_connections: i32,
    /// Lokasi geografis / datacenter PoP atau alamat server unduhan terdeteksi.
    #[serde(rename = "ServerLocation", default)]
    pub server_location: Option<String>,
    /// Alamat IP remote server koneksi unduhan aktual.
    #[serde(rename = "ServerIp", default)]
    pub server_ip: Option<String>,
    /// Latensi koneksi HTTP/TTFB ke server unduhan dalam milidetik.
    #[serde(rename = "LatencyMs", default)]
    pub latency_ms: Option<u32>,
    /// Priority item dalam antrean (lebih tinggi dijalankan lebih dulu).
    #[serde(rename = "Priority", default)]
    pub priority: i32,
    /// Batas kecepatan per item dalam KB/s (`0` = tanpa batas khusus item).
    #[serde(rename = "SpeedLimitKbps", default)]
    pub speed_limit_kbps: i32,
    /// URL halaman share asal (mis. Gofile) untuk auto-refresh saat resume.
    #[serde(rename = "SourceShareUrl", default)]
    pub source_share_url: Option<String>,
    /// Nama item di dalam share asal untuk mencocokkan file saat auto-refresh.
    #[serde(rename = "ShareItemName", default)]
    pub share_item_name: Option<String>,
    /// Tulis ke `<save_path>.hfpart` selama aktif dan promote atomik saat lulus verifikasi.
    #[serde(rename = "UseTempPartFile", default = "default_true")]
    pub use_temp_part_file: bool,
}

impl Default for DownloadItem {
    fn default() -> Self {
        Self::new("")
    }
}

impl DownloadItem {
    /// Meniru konstruktor `DownloadItem()` C#.
    pub fn new(url: &str) -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            url: url.to_string(),
            file_name: String::new(),
            save_path: String::new(),
            category: String::new(),
            total_bytes: 0,
            downloaded_bytes: 0,
            supports_range: false,
            status: status::QUEUED.into(),
            error_message: None,
            speed_bps: 0.0,
            max_connections: AppConstants::DEFAULT_CONNECTIONS,
            headers: HashMap::new(),
            added_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            completed_at: None,
            active_seconds: 0.0,
            segments: Vec::new(),
            expected_hash: None,
            expected_hash_source: None,
            sha256: None,
            etag: None,
            last_modified: None,
            restart_reason: None,
            adaptive_connections: 0,
            server_location: None,
            server_ip: None,
            latency_ms: None,
            priority: 0,
            speed_limit_kbps: 0,
            source_share_url: None,
            share_item_name: None,
            use_temp_part_file: true,
        }
    }

    /// Cari header tanpa peduli besar-kecil huruf (C# memakai
    /// `Dictionary(StringComparer.OrdinalIgnoreCase)`).
    pub fn header(&self, name: &str) -> Option<&str> {
        let wanted = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == wanted)
            .map(|(_, v)| v.as_str())
    }

    pub fn set_header(&mut self, name: &str, value: &str) {
        // Buang dulu entri dengan nama sama tapi beda huruf, supaya tidak dobel.
        let wanted = name.to_ascii_lowercase();
        self.headers.retain(|k, _| k.to_ascii_lowercase() != wanted);
        self.headers.insert(name.to_string(), value.to_string());
    }

    pub fn progress_percent(&self) -> f64 {
        if self.total_bytes <= 0 {
            return if self.status == status::COMPLETED || self.status == status::VERIFYING {
                100.0
            } else {
                0.0
            };
        }
        let pct = self.downloaded_bytes as f64 * 100.0 / self.total_bytes as f64;
        pct.clamp(0.0, 100.0)
    }

    pub fn meta_file_path(&self) -> String {
        format!("{}.hyperfetch.json", self.save_path)
    }

    pub fn part_file_path(&self) -> String {
        format!("{}.hfpart", self.save_path)
    }

    pub fn working_file_path(&self) -> String {
        if self.use_temp_part_file && !self.save_path.is_empty() {
            self.part_file_path()
        } else {
            self.save_path.clone()
        }
    }
}

/// Konfigurasi aplikasi — nama field/kunci sama dengan `AppConfig` C#.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    #[serde(rename = "DefaultConnections")]
    pub default_connections: i32,
    #[serde(rename = "ServerPort")]
    pub server_port: i32,
    #[serde(rename = "BaseDownloadDir")]
    pub base_download_dir: String,
    #[serde(rename = "AutoStartDownload")]
    pub auto_start_download: bool,
    #[serde(rename = "ShowProgressDialogOnCapture")]
    pub show_progress_dialog_on_capture: bool,
    #[serde(rename = "ShowCompletionPopup")]
    pub show_completion_popup: bool,
    #[serde(rename = "CapturedExtensions")]
    pub captured_extensions: String,
    /// `null` di C# berarti "tanpa pengecualian tambahan" — dibedakan dari string kosong.
    #[serde(rename = "ExcludedHosts")]
    pub excluded_hosts: Option<String>,
    #[serde(rename = "SpeedLimitKbps")]
    pub speed_limit_kbps: i32,
    #[serde(rename = "ThemeMode")]
    pub theme_mode: String,
    #[serde(rename = "AskBeforeCapture", default = "default_true")]
    pub ask_before_capture: bool,
    #[serde(rename = "MaxConcurrentDownloads", default = "default_max_concurrent")]
    pub max_concurrent_downloads: i32,
    #[serde(rename = "UseTempPartFile", default = "default_true")]
    pub use_temp_part_file: bool,
    #[serde(rename = "ProxyUrl", default)]
    pub proxy_url: Option<String>,
    #[serde(rename = "ProxyForAllRequests", default)]
    pub proxy_for_all_requests: bool,
    #[serde(rename = "UseSystemProxy", default)]
    pub use_system_proxy: bool,
    #[serde(rename = "GofileToken", default)]
    pub gofile_token: Option<String>,
    #[serde(rename = "GofileWtSalt", default)]
    pub gofile_wt_salt: Option<String>,
    #[serde(rename = "HostRules", default)]
    pub host_rules: Vec<HostRule>,
    #[serde(rename = "ScheduleEnabled", default)]
    pub schedule_enabled: bool,
    #[serde(rename = "ScheduleStartHour", default = "default_schedule_start")]
    pub schedule_start_hour: i32,
    #[serde(rename = "ScheduleEndHour", default = "default_schedule_end")]
    pub schedule_end_hour: i32,
    #[serde(rename = "ScheduleSpeedLimitKbps", default)]
    pub schedule_speed_limit_kbps: i32,
    #[serde(rename = "AutoResumeOnNetworkRestore", default = "default_true")]
    pub auto_resume_on_network_restore: bool,
    #[serde(rename = "AutoExtractArchives", default)]
    pub auto_extract_archives: bool,
    #[serde(rename = "ScanWithDefender", default)]
    pub scan_with_defender: bool,
    #[serde(rename = "PostQueueAction", default = "default_post_action")]
    pub post_queue_action: String,
    #[serde(rename = "ClipboardMonitor", default)]
    pub clipboard_monitor: bool,
    #[serde(rename = "YtDlpFallback", default)]
    pub yt_dlp_fallback: bool,
    #[serde(rename = "BridgeAuthToken", default)]
    pub bridge_auth_token: String,
    #[serde(rename = "CheckUpdatesOnStartup", default = "default_true")]
    pub check_updates_on_startup: bool,
}

fn default_true() -> bool {
    true
}

fn default_max_concurrent() -> i32 {
    3
}

fn default_schedule_start() -> i32 {
    23
}

fn default_schedule_end() -> i32 {
    6
}

fn default_post_action() -> String {
    post_action::NONE.to_string()
}

/// Nilai default C# (`AppConfig()`), dipakai juga sebagai nilai field yang hilang
/// saat membaca `config.json` parsial.
pub const DEFAULT_CAPTURED_EXTENSIONS: &str = "3GP 7Z AAC ACE AIF APK ARJ ASF AVI BIN BZ2 DMG DOC DOCX EXE GZ GZIP IMG ISO LZH M4A M4V MKV MOV MP3 MP4 MPA MPE MPEG MPG MSI MSU OGG OGV PDF PLJ PPS PPT PPTX QT R0* R1* RA RAR RM RMVB SEA SIT SITX TAR TIF TIFF WAV WMA WMV Z ZIP ZST";
pub const DEFAULT_EXCLUDED_HOSTS: &str =
    "web.telegram.org webk.telegram.org webz.telegram.org web.whatsapp.com";

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            default_connections: AppConstants::DEFAULT_CONNECTIONS,
            server_port: AppConstants::DEFAULT_PORT,
            base_download_dir: default_download_dir(),
            auto_start_download: true,
            show_progress_dialog_on_capture: true,
            show_completion_popup: true,
            captured_extensions: DEFAULT_CAPTURED_EXTENSIONS.to_string(),
            excluded_hosts: Some(DEFAULT_EXCLUDED_HOSTS.to_string()),
            speed_limit_kbps: 0,
            theme_mode: "Dark".to_string(),
            ask_before_capture: true,
            max_concurrent_downloads: 3,
            use_temp_part_file: true,
            proxy_url: None,
            proxy_for_all_requests: false,
            use_system_proxy: false,
            gofile_token: None,
            gofile_wt_salt: None,
            host_rules: Vec::new(),
            schedule_enabled: false,
            schedule_start_hour: 23,
            schedule_end_hour: 6,
            schedule_speed_limit_kbps: 0,
            auto_resume_on_network_restore: true,
            auto_extract_archives: false,
            scan_with_defender: false,
            post_queue_action: post_action::NONE.to_string(),
            clipboard_monitor: false,
            yt_dlp_fallback: false,
            bridge_auth_token: String::new(),
            check_updates_on_startup: true,
        }
    }
}

/// `Path.Combine(UserProfile, "Downloads", "HyperFetch")` C#.
fn default_download_dir() -> String {
    let base = dirs::home_dir().unwrap_or_default();
    base.join("Downloads")
        .join("HyperFetch")
        .to_string_lossy()
        .to_string()
}

impl AppConfig {
    /// Port dari `AppConfig.IsExcludedHost`. URL yang tidak bisa di-parse tidak pernah
    /// dikecualikan (C# menelan exception dan mengembalikan false).
    pub fn is_excluded_host(url: &str, custom_excluded: Option<&str>) -> bool {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return false;
        }

        let parsed = match url::Url::parse(trimmed) {
            Ok(u) => u,
            Err(_) => return false,
        };
        let host = parsed.host_str().unwrap_or("").to_lowercase();
        let path = parsed.path().to_lowercase();

        // Telegram Web memakai stream MTProto WebWorker/ServiceWorker di sisi klien dan
        // menjawab 302/SPA HTML kalau diminta lewat HTTP biasa.
        if host == "web.telegram.org"
            || host == "webk.telegram.org"
            || host == "webz.telegram.org"
            || host.ends_with(".web.telegram.org")
            || (host.ends_with(".telegram.org")
                && (path.starts_with("/k/d/")
                    || path.starts_with("/k/stream/")
                    || path.starts_with("/a/stream/")))
        {
            return true;
        }

        // Endpoint blob media terdekripsi WhatsApp Web.
        if host == "web.whatsapp.com" || host.ends_with(".web.whatsapp.com") {
            return true;
        }

        if let Some(custom) = custom_excluded {
            let custom = custom.trim();
            if !custom.is_empty() {
                for part in custom.split([' ', ',', ';', '\r', '\n', '\t']) {
                    let clean = part.trim().to_lowercase();
                    if clean.is_empty() {
                        continue;
                    }
                    if let Some(root) = clean.strip_prefix("*.") {
                        if !root.is_empty() && (host == root || host.ends_with(&format!(".{root}"))) {
                            return true;
                        }
                    } else if host == clean || host.ends_with(&format!(".{clean}")) {
                        return true;
                    }
                }
            }
        }

        false
    }
}

/// Konstanta aplikasi — nilai identik `AppConstants` C#.
pub struct AppConstants;

impl AppConstants {
    pub const APP_NAME: &'static str = "HyperFetch";
    pub const VERSION: &'static str = "1.4.0";
    pub const DEFAULT_PORT: i32 = 10014;
    pub const DEFAULT_CONNECTIONS: i32 = 8;
    pub const SPEED_PRESETS_KBPS: [i32; 6] = [0, 512, 1024, 2048, 5120, 10240];
    pub const QUEUE_CATEGORIES: [&'static str; 9] = [
        "All Downloads",
        "Unfinished",
        "Finished",
        "Compressed",
        "Programs",
        "Video",
        "Music",
        "Documents",
        "General",
    ];
}

/// Port dari `StartupOptions` C# — switch yang dipahami saat proses start.
pub struct StartupOptions;

impl StartupOptions {
    pub const TRAY_SWITCH: &'static str = "--tray";

    /// Identik `StartupOptions.HiddenSwitches` C# (perbandingan ordinal, abaikan huruf besar-kecil).
    pub const HIDDEN_SWITCHES: [&'static str; 7] = [
        "--tray",
        "/tray",
        "-tray",
        "--hidden",
        "--minimized",
        "--silent",
        "/minimized",
    ];

    /// True kalau proses diluncurkan entri startup Windows — dashboard harus tetap di
    /// notification area, tidak muncul.
    pub fn should_start_hidden(args: &[String]) -> bool {
        for arg in args {
            let trimmed = arg.trim();
            if trimmed.is_empty() {
                continue;
            }
            if Self::HIDDEN_SWITCHES
                .iter()
                .any(|sw| trimmed.eq_ignore_ascii_case(sw))
            {
                return true;
            }
        }
        false
    }

    pub fn build_run_command(exe_path: &str) -> String {
        format!("\"{}\" {}", exe_path, Self::TRAY_SWITCH)
    }
}

