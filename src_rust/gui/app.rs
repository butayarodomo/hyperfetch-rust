//! Root egui HyperFetch — layout dashboard, interaksi toolbar/rail/tabel, dialog, window
//! progress per item, polling tray, dan mode `--tray` (dashboard tersembunyi).
//!
//! Sumber kebenaran = kode C# (baca saja):
//! - layout: `src/MainForm.cs:204-427` (header 48, rail 224, toolbar 56, footer 36, tabel 8 kolom)
//! - tombol toolbar: `:291-309`; kategori rail: `:244-255`; footer: `:332-370`, `:1089-1099`
//! - menu tray: `:568-595` (lihat `gui::tray`); `--tray`: `Models.cs:98-131`
//!
//! **Kontrak uji:** semua aturan yang bisa dibuktikan tanpa GPU hidup sebagai state murni
//! ([`ShellState`], [`Layout`], daftar konstanta) dan diuji di `tests_rust/suite.rs` mod
//! `gui_app`. Fungsi yang menyentuh `egui` hanya wajib kompilasi; test **tidak** menjalankan
//! window/loop.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc as tokio_mpsc;

use crate::app::manager::{CaptureRequest, DownloadManager};
use crate::format::{
    format_bytes, format_speed, format_speed_button_label, format_speed_limit_short,
};
use crate::gui::tray::{set_tooltip, tooltip_text_detailed, TrayCommand};
use crate::gui::viewmodel::{self, parse_start_hidden, PopupState, RowEvent, UiState};
use crate::gui::{dialogs, icon, icons, table, task_window, theme, widgets};
use crate::models::{status, AppConfig, DownloadItem};

/// Ukuran window utama (px logis), paritas `MainForm` client area 1180x700.
pub const WINDOW_SIZE: (f32, f32) = (1180.0, 700.0);
/// Ukuran minimum window utama agar rail, toolbar (termasuk Chrome Extension), dan tabel 8 kolom tetap proporsional tanpa tumpang tindih.
pub const WINDOW_MIN_SIZE: (f32, f32) = (1120.0, 660.0);
/// Ukuran popup konfirmasi capture "New Download - Hyperfetch" (muat seluruh kartu + 3 tombol aksi).
pub const CAPTURE_POPUP_SIZE: [f32; 2] = [640.0, 424.0];
/// Ukuran awal popup progress per unduhan.
pub const PROGRESS_POPUP_SIZE: [f32; 2] = [680.0, 540.0];
/// Ukuran minimum popup progress per unduhan.
pub const PROGRESS_POPUP_MIN_SIZE: [f32; 2] = [600.0, 460.0];
/// Lebar popup completed per unduhan.
pub const COMPLETED_POPUP_WIDTH: f32 = 640.0;
/// Lebar modal in-app Add URL & Settings.
pub const ADD_URL_DIALOG_WIDTH: f32 = 540.0;
pub const SETTINGS_DIALOG_WIDTH: f32 = 620.0;

/// Tinggi dinamis popup progress agar error banner / hash / tombol Refresh tidak memotong Segment Map.
pub fn progress_popup_size(item: &DownloadItem) -> [f32; 2] {
    [
        PROGRESS_POPUP_SIZE[0],
        (PROGRESS_POPUP_SIZE[1] + task_window::progress_extra_height(item)).min(760.0),
    ]
}

/// Tinggi dinamis popup completed agar seluruh field (Expected, SHA-256 + Copy, peringatan file hilang, dan 4 tombol) tidak terpotong.
pub fn completed_popup_size(item: &DownloadItem) -> [f32; 2] {
    let mut h = 280.0f32;
    if item
        .expected_hash
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        h += 22.0;
    }
    if item
        .sha256
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        h += 26.0;
    }
    if !task_window::open_file_enabled(item) {
        h += 24.0;
    }
    [COMPLETED_POPUP_WIDTH, h]
}
/// Tinggi `topMenuBar` C# (`MainForm.cs:204-228`).
pub const HEADER_HEIGHT: f32 = 48.0;
/// Lebar rail kategori C# (`MainForm.cs:226`: `rail.Width = 224`).
pub const RAIL_WIDTH: f32 = 224.0;
/// Tinggi `actionToolbar` C# (`MainForm.cs:291`).
pub const TOOLBAR_HEIGHT: f32 = 56.0;
/// Tinggi footer status C# (`MainForm.cs:332`).
pub const FOOTER_HEIGHT: f32 = 36.0;

/// Jarak teks kanan footer dari tepi jendela. Tanpa ini teks laju mepet tepi (~x1172 dari 1180)
/// dan bisa terpotong saat nilainya lebih panjang (mis. `12.75 MB/s`).
pub const FOOTER_RIGHT_PAD: f32 = 12.0;

/// Kategori rail persis `_lstCategories.SetCategories` (`MainForm.cs:244-255`).
pub const CATEGORIES: [&str; 9] = [
    "All Downloads",
    "Programs",
    "Music",
    "Video",
    "Documents",
    "Compressed",
    "General",
    "Finished",
    "Unfinished",
];

/// Preset speed limiter; satu sumber dengan menu tray (`MainForm.cs:581`).
pub use crate::gui::tray::SPEED_PRESETS_KBPS;

/// Label tombol toolbar berurutan (paritas `MainForm.cs:291-309`).
pub const TOOLBAR_BUTTONS: [&str; 6] = [
    "Add URL",
    "Start Queue",
    "Stop Queue",
    "Stop All",
    "Open Folder",
    "Settings",
];

/// Label + id ikon internal tiap tombol toolbar. Ikon digambar sederhana (bintang/garis)
/// karena `IconFactory.cs` tidak diporting penuh; bentuk tidak diuji.
pub fn toolbar_buttons() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Add URL", "add"),
        ("Start Queue", "play"),
        ("Stop Queue", "stop"),
        ("Stop All", "stop"),
        ("Open Folder", "queues"),
        ("Settings", "settings"),
    ]
}

/// Panel dashboard dalam urutan dock C#: header (Top), rail (Left), lalu workspace
/// (Fill) yang berisi toolbar (Top) → tabel (Fill) → footer (Bottom).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Header,
    Rail,
    Toolbar,
    Table,
    Footer,
}

/// Urutan panel (dokumentasi + dipakai test). Nilainya **wajib** sama dengan urutan
/// penambahan kontrol C# (`this.Controls.Add(workspace)`, `rail`, `topMenuBar`).
pub const PANEL_ORDER: [Panel; 5] = [
    Panel::Header,
    Panel::Rail,
    Panel::Toolbar,
    Panel::Table,
    Panel::Footer,
];

/// Geometri layout yang bisa di-assert tanpa GPU.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub window: (f32, f32),
    pub header_height: f32,
    pub rail_width: f32,
    pub toolbar_height: f32,
    pub footer_height: f32,
    pub order: [Panel; 5],
}

impl Layout {
    /// Nilai persis dari `MainForm.cs` (tanpa rail 188: rail C# 224, `:226`).
    pub const fn csharp() -> Self {
        Self {
            window: WINDOW_SIZE,
            header_height: HEADER_HEIGHT,
            rail_width: RAIL_WIDTH,
            toolbar_height: TOOLBAR_HEIGHT,
            footer_height: FOOTER_HEIGHT,
            order: PANEL_ORDER,
        }
    }
}

/// Layout aktif.
pub const LAYOUT: Layout = Layout::csharp();

/// Efek samping yang perlu dijalankan di luar state murni (egui viewport / manager / limiter).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrayEffect {
    /// Tampilkan + fokus window dashboard (`RestoreFromTray`, C# `:611-619`).
    pub restore_window: bool,
    /// Kirim `pauseall` ke manager (`PauseAll`, `:578`).
    pub pause_all: bool,
    /// Terapkan batas kecepatan ke `GlobalSpeedLimiter` (`ApplySpeedLimit`, `:580-588`).
    pub set_speed_limit: Option<u32>,
    /// Pasang palet hasil toggle (`ApplyThemeMode`, `:590-593`).
    pub apply_theme: bool,
    /// Tutup aplikasi (`ExitApplication`, `:595`).
    pub exit: bool,
}

/// State UI murni yang dipakai baik oleh [`HyperFetchApp`] maupun test headless.
pub struct ShellState {
    pub ui: UiState,
    /// `"Dark"` / `"Light"` — paritas `DarkTheme.IsLightMode`.
    pub theme_mode: String,
    /// Batas kecepatan KB/s aktif (0 = tanpa batas).
    pub speed_limit_kbps: u32,
    /// Dialog Add URL sedang terbuka.
    pub add_url_dialog: bool,
    /// Dialog Settings sedang terbuka.
    pub options_dialog: bool,
    /// Dialog panduan instalasi Chrome Extension sedang terbuka.
    pub extension_dialog: bool,
    /// Dialog Speed Limiter Custom sedang terbuka.
    pub custom_speed_dialog: bool,
    /// `ExitApplication` diminta.
    pub exit_requested: bool,
}

impl ShellState {
    /// State awal. `hidden` = `--tray`/`--hidden`/... (`parse_start_hidden`): dashboard tidak
    /// terlihat, tetapi tray + loop tetap hidup.
    pub fn new(hidden: bool) -> Self {
        let mut ui = UiState::new();
        ui.set_dashboard_visible(!hidden);
        let theme_mode = if theme::is_light() { "Light" } else { "Dark" }.to_string();
        Self {
            ui,
            theme_mode,
            speed_limit_kbps: 0,
            add_url_dialog: false,
            options_dialog: false,
            extension_dialog: false,
            custom_speed_dialog: false,
            exit_requested: false,
        }
    }

    /// Terapkan [`TrayCommand`] ke state murni dan kembalikan efek yang perlu dieksekusi
    /// pemanggil. Ini pengganti closure egui supaya pemetaan bisa diuji tanpa GPU.
    pub fn handle(&mut self, command: TrayCommand) -> TrayEffect {
        let mut effect = TrayEffect::default();
        match command {
            TrayCommand::OpenDashboard => {
                self.ui.set_dashboard_visible(true);
                effect.restore_window = true;
            }
            TrayCommand::AddUrl => {
                // C#: `RestoreFromTray(); ShowAddUrlDialog();` (`:573-577`).
                self.ui.set_dashboard_visible(true);
                self.add_url_dialog = true;
                effect.restore_window = true;
            }
            TrayCommand::PauseAll => {
                effect.pause_all = true;
            }
            TrayCommand::SetSpeedLimit(cap) => {
                self.speed_limit_kbps = cap;
                effect.set_speed_limit = Some(cap);
            }
            TrayCommand::ToggleTheme => {
                self.theme_mode = if self.theme_mode.eq_ignore_ascii_case("Light") {
                    "Dark".to_string()
                } else {
                    "Light".to_string()
                };
                effect.apply_theme = true;
            }
            TrayCommand::Exit => {
                self.exit_requested = true;
                effect.exit = true;
            }
        }
        effect
    }

    /// Tangani permintaan close window dari OS (tombol X / Alt+F4): jika keluar eksplisit
    /// belum diminta (`!exit_requested`), sembunyikan dashboard ke tray (`true`); jika
    /// `Exit HyperFetch` sudah diminta, izinkan window menutup (`false`).
    pub fn handle_window_close_requested(&mut self) -> bool {
        if self.exit_requested {
            return false;
        }
        self.ui.dashboard_hidden();
        true
    }
}

/// Parse input custom speed limit (`KB/s` atau `MB/s`, menerima `.` atau `,` desimal)
/// ke bilangan bulat `KB/s` dijepit `0..=MAX_SPEED_LIMIT_KBPS`.
pub fn parse_custom_speed_kbps(raw: &str, use_mbps: bool) -> Result<u32, String> {
    let normalized = raw.trim().replace(',', ".");
    if normalized.is_empty() {
        return Err("Enter a speed limit (0 = Unlimited).".to_string());
    }
    let val: f64 = normalized
        .parse()
        .map_err(|_| "Invalid number — enter a value such as 512 or 2.5.".to_string())?;
    if !val.is_finite() || val < 0.0 {
        return Err("Speed limit cannot be negative.".to_string());
    }
    if val == 0.0 {
        return Ok(0);
    }
    let kbps = if use_mbps { val * 1024.0 } else { val };
    let rounded = kbps.round();
    if !rounded.is_finite() || rounded >= dialogs::MAX_SPEED_LIMIT_KBPS as f64 {
        return Ok(dialogs::MAX_SPEED_LIMIT_KBPS as u32);
    }
    Ok((rounded as u32).max(1))
}

/// State awal dari argumen command line — `--tray`/`--hidden`/... menyembunyikan dashboard
/// (`parse_start_hidden`, `Models.cs:98-131`).
pub fn initial_state(args: &[String]) -> ShellState {
    ShellState::new(parse_start_hidden(args))
}

/// Teks footer `≣ N   ↓ speed` — paritas `MainForm.cs:1089-1099`: laju hanya ditampilkan bila
/// ada unduhan berjalan, selain itu `"0.00 MB/s"`; `N` = jumlah seluruh item queue.
pub fn footer_label(total_items: usize, active: usize, total_speed_bps: f64) -> String {
    let speed = if active > 0 {
        format_speed(total_speed_bps)
    } else {
        "0.00 MB/s".to_string()
    };
    format!("≣ {total_items}   ↓ {speed}")
}

enum PopupCommand {
    TogglePauseResume(String),
    OpenAction(String, viewmodel::OpenKind),
    CloseTask(String),
    SetPartInfo(String, bool),
    ShowDetails(String),
    OpenRefreshUrl(String),
    ConfirmCapture {
        capture_id: u64,
        form: Box<dialogs::CaptureConfirmForm>,
        start_now: bool,
    },
    CancelCapture(u64),
}

struct CaptureModalEntry {
    id: u64,
    form: dialogs::CaptureConfirmForm,
}

#[derive(Clone, Copy)]
struct ViewportSettle {
    frames: u8,
    center_ok_streak: u8,
    last_target_size: [f32; 2],
    created_at: Instant,
}

#[derive(Default)]
struct PopupBridge {
    items: HashMap<String, DownloadItem>,
    popups: HashMap<String, PopupState>,
    captures: HashMap<u64, dialogs::CaptureConfirmForm>,
    viewport_settle: HashMap<egui::ViewportId, ViewportSettle>,
    commands: Vec<PopupCommand>,
}

/// Root aplikasi: manager + state murni + receiver tray.
pub struct HyperFetchApp {
    manager: Arc<DownloadManager>,
    shell: ShellState,
    config: AppConfig,
    port: i32,
    tray_rx: Option<Receiver<TrayCommand>>,
    last_refresh: Instant,
    add_form: dialogs::AddUrlForm,
    options_form: dialogs::OptionsForm,
    /// Item yang window progress-nya dibuka (double-click baris / capture / menu).
    open_windows: HashSet<String>,
    /// Penerima request konfirmasi capture berkapasitas terbatas (anti queue-flood).
    capture_rx: tokio_mpsc::Receiver<CaptureRequest>,
    /// Penerima URL dari monitor clipboard opsional.
    clipboard_rx: Option<tokio_mpsc::Receiver<String>>,
    /// Penerima sinyal aksi post-queue (`Lock`/`Sleep`/`Shutdown`).
    post_queue_rx: tokio_mpsc::Receiver<String>,
    /// Penerima hasil resolusi share multi-file asinkron.
    resolve_rx: tokio_mpsc::Receiver<(crate::resolvers::ResolveResult, i32, bool, Option<PathBuf>)>,
    resolve_tx: tokio_mpsc::Sender<(crate::resolvers::ResolveResult, i32, bool, Option<PathBuf>)>,
    /// Dialog tambahan v1.4.0.
    batch_form: Option<dialogs::BatchUrlForm>,
    refresh_form: Option<dialogs::RefreshUrlForm>,
    properties_form: Option<dialogs::PropertiesForm>,
    delete_confirm: Option<dialogs::DeleteConfirmState>,
    multi_file_picker: Option<dialogs::MultiFilePickerForm>,
    multi_picker_start_now: bool,
    multi_picker_save_dir: Option<PathBuf>,
    countdown_dialog: Option<dialogs::CountdownDialogState>,
    pending_update: Arc<Mutex<Option<crate::updater::UpdateInfo>>>,
    update_check_status: Arc<Mutex<Option<String>>>,
    taskbar: crate::taskbar::TaskbarProgress,
    window_hwnd_raw: isize,
    /// ID item yang sudah pernah dilihat (mencegah popup terbuka ulang untuk antrean lama).
    known_ids: HashSet<String>,
    /// Status terakhir per item untuk mendeteksi transisi -> `Completed`.
    last_statuses: HashMap<String, String>,
    /// Daftar popup konfirmasi capture "New Download" yang menunggu pilihan user.
    pending_captures: Vec<CaptureModalEntry>,
    next_capture_id: u64,
    /// Jembatan sinkronisasi ke deferred native OS popup viewports.
    popup_bridge: Arc<Mutex<PopupBridge>>,
    /// ID popup yang baru dibuka saat dashboard tersembunyi -> bangunkan root frame agar child viewport muncul.
    popup_wake_pending: bool,
    /// Posisi awal jendela konfirmasi capture (diset sekali agar user tetap bebas menyeret).
    capture_positions: HashMap<u64, egui::Pos2>,
    /// Posisi awal jendela progress/selesai per `(vp_tag, item_id)` agar tidak memaksa balik tiap frame.
    task_positions: HashMap<(&'static str, String), egui::Pos2>,
    /// Pusat jendela sumber saat transisi Capture -> Download -> Task Progress.
    task_anchors: HashMap<String, egui::Pos2>,
    /// Generator ID `WM_CLASS`/`app_id` unik per dialog yang sedang terbuka (mencegah cascade LordOS).
    popup_app_id_seq: u64,
    popup_app_ids: HashMap<egui::ViewportId, String>,
    /// Tekstur emblem header logo resmi HyperFetch (konsisten dengan icon app & installer).
    header_emblem_tex: Option<egui::TextureHandle>,
    /// Ikon jendela popup anak agar seluruh jendela OS memakai logo HyperFetch identik.
    child_window_icon: Arc<egui::IconData>,
    /// Jumlah item terakhir (footer + tooltip).
    total_items: usize,
    /// Permintaan `RestoreFromTray` yang belum dieksekusi biner (viewport command harus
    /// dikirim dari `eframe::App`, bukan dari root).
    restore_pending: bool,
    /// Jumlah item berjalan terakhir.
    active_items: usize,
    /// Laju total terakhir (byte/detik).
    total_speed_bps: f64,
    /// Teks tooltip tray terakhir yang dikirim (hindari panggilan `NIM_MODIFY` berulang jika sama).
    last_tooltip: Option<String>,
    /// Input dialog Custom Speed Limit.
    custom_speed_input: String,
    /// `true` bila input Custom Speed Limit dalam satuan MB/s (`1 MB/s = 1024 KB/s`).
    custom_speed_mbps: bool,
    /// Pesan validasi pada dialog Custom Speed Limit.
    custom_speed_error: Option<String>,
    /// Umpan balik aksi dari dialog panduan Google Chrome Extension `(ok, pesan)`.
    extension_status: Option<(bool, String)>,
    /// Item contoh HANYA untuk jalur `--capture-preview` (lihat [`Self::with_capture_items`]).
    /// `None` pada jalur jendela nyata: `refresh` membaca daftar asli dari manager.
    capture_items: Option<Vec<DownloadItem>>,
    /// Baris terlihat yang harus terseleksi di jalur capture (`None` = tanpa seleksi).
    capture_selected: Option<usize>,
    /// Apakah cabang sub-kategori di bawah `All Downloads` diperluas di sidebar.
    rail_expanded: bool,
}

impl HyperFetchApp {
    /// Interval refresh tabel + tooltip tray (paritas timer UI C# 400 ms).
    pub const REFRESH_INTERVAL: Duration = Duration::from_millis(400);

    /// Bangun root. `hidden` dari [`initial_state`]/`--tray`; `tray_rx` = channel
    /// [`crate::gui::tray::start_tray`] (boleh `None` bila tray tidak tersedia).
    pub fn new(
        manager: Arc<DownloadManager>,
        config: AppConfig,
        hidden: bool,
        tray_rx: Option<Receiver<TrayCommand>>,
    ) -> Self {
        let mut shell = ShellState::new(hidden);
        shell.speed_limit_kbps = config.speed_limit_kbps.max(0) as u32;
        let port = config.server_port;
        let add_form = dialogs::AddUrlForm::from_config(&config);
        let options_form = dialogs::options_from_config(&config);
        let (cap_tx, capture_rx) = tokio_mpsc::channel(32);
        manager.set_capture_prompt_bounded(cap_tx, config.ask_before_capture);
        let (pq_tx, post_queue_rx) = tokio_mpsc::channel(8);
        manager.set_post_queue_notifier(pq_tx);
        let (resolve_tx, resolve_rx) = tokio_mpsc::channel(8);
        let initial_items = manager.items();
        let known_ids = initial_items.iter().map(|i| i.id.clone()).collect();
        let last_statuses = initial_items
            .iter()
            .map(|i| (i.id.clone(), i.status.clone()))
            .collect();
        let (icon_rgba, icon_w, icon_h) = icon::app_icon_rgba(64);
        let child_window_icon = Arc::new(egui::IconData {
            rgba: icon_rgba,
            width: icon_w,
            height: icon_h,
        });
        let custom_speed_input = if config.speed_limit_kbps > 0 {
            config.speed_limit_kbps.to_string()
        } else {
            String::new()
        };
        Self {
            manager,
            shell,
            config,
            port,
            tray_rx,
            last_refresh: Instant::now() - Self::REFRESH_INTERVAL,
            add_form,
            options_form,
            open_windows: HashSet::new(),
            capture_rx,
            clipboard_rx: None,
            post_queue_rx,
            resolve_rx,
            resolve_tx,
            batch_form: None,
            refresh_form: None,
            properties_form: None,
            delete_confirm: None,
            multi_file_picker: None,
            multi_picker_start_now: true,
            multi_picker_save_dir: None,
            countdown_dialog: None,
            pending_update: Arc::new(Mutex::new(None)),
            update_check_status: Arc::new(Mutex::new(None)),
            taskbar: crate::taskbar::TaskbarProgress::new(),
            window_hwnd_raw: 0,
            known_ids,
            last_statuses,
            pending_captures: Vec::new(),
            next_capture_id: 0,
            popup_bridge: Arc::new(Mutex::new(PopupBridge::default())),
            popup_wake_pending: false,
            capture_positions: HashMap::new(),
            task_positions: HashMap::new(),
            task_anchors: HashMap::new(),
            popup_app_id_seq: 0,
            popup_app_ids: HashMap::new(),
            header_emblem_tex: None,
            child_window_icon,
            total_items: 0,
            restore_pending: false,
            active_items: 0,
            total_speed_bps: 0.0,
            last_tooltip: None,
            custom_speed_input,
            custom_speed_mbps: false,
            custom_speed_error: None,
            extension_status: None,
            capture_items: None,
            capture_selected: None,
            rail_expanded: true,
        }
    }

    /// Bangun root untuk jalur `--capture-preview` dengan **data contoh**: `refresh` memakai
    /// `items` ini (bukan daftar manager) dan menyeleksi baris terlihat `selected_row` (bila
    /// ada), supaya bukti gate memperlihatkan tabel terisi, meter progres, kolom
    /// Speed/Time Left/Parts, dan minimal satu baris terpilih. Jalur jendela nyata tetap
    /// memakai [`HyperFetchApp::new`] (tanpa data contoh) dan tidak berubah.
    pub fn with_capture_items(mut self, items: Vec<DownloadItem>, selected_row: Option<usize>) -> Self {
        self.capture_items = Some(items);
        self.capture_selected = selected_row;
        self
    }

    /// Hubungkan penerima URL dari monitor clipboard opsional.
    pub fn set_clipboard_receiver(&mut self, rx: tokio_mpsc::Receiver<String>) {
        self.clipboard_rx = Some(rx);
    }

    /// Set handle OS jendela utama (untuk progress taskbar `ITaskbarList3`).
    pub fn set_window_hwnd_raw(&mut self, hwnd_raw: isize) {
        self.window_hwnd_raw = hwnd_raw;
    }

    /// Cek rilis terbaru GitHub secara asinkron (non-blocking).
    pub fn trigger_update_check(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let out_info = self.pending_update.clone();
        let out_status = self.update_check_status.clone();
        handle.spawn(async move {
            let client = crate::engine::http::build_client();
            match crate::updater::check_latest_release(
                &client,
                crate::updater::DEFAULT_GITHUB_RELEASES_API,
                crate::models::AppConstants::VERSION,
            )
            .await
            {
                Ok(Some(info)) => {
                    *out_status.lock().unwrap() =
                        Some(format!("Update available: v{}", info.latest_version));
                    *out_info.lock().unwrap() = Some(info);
                }
                Ok(None) => {
                    *out_status.lock().unwrap() = Some("Hyperfetch is up to date.".to_string());
                }
                Err(e) => {
                    *out_status.lock().unwrap() = Some(format!("Update check skipped: {e}"));
                }
            }
        });
    }

    /// State murni (dipakai test / biner untuk memeriksa `--tray`).
    pub fn shell(&self) -> &ShellState {
        &self.shell
    }

    /// `true` bila ikon system tray aktif dan siap menerima perintah restore/exit.
    pub fn has_tray(&self) -> bool {
        self.tray_rx.is_some()
    }

    /// Snapshot konfigurasi clipboard aktif `(enabled, captured_extensions)` tanpa lock.
    pub fn clipboard_settings(&self) -> (bool, &str) {
        (self.config.clipboard_monitor, &self.config.captured_extensions)
    }

    /// Terapkan event tray ke state murni lalu jalankan efek nyata (viewport command
    /// dikirim di `update`, manager/limiter langsung).
    pub fn handle_tray_event(&mut self, ev: TrayCommand) -> TrayEffect {
        let effect = self.shell.handle(ev);
        if effect.pause_all {
            self.manager.action("", "pauseall");
        }
        if let Some(cap) = effect.set_speed_limit {
            self.config.speed_limit_kbps = cap as i32;
            self.options_form.speed_limit_kbps = dialogs::clamp_speed_limit_kbps(cap as i32);
            self.manager.update_config(self.config.clone());
            self.persist_config();
        }
        if effect.apply_theme {
            theme::set_mode(&self.shell.theme_mode);
            self.config.theme_mode = self.shell.theme_mode.clone();
            self.options_form.light_theme = self.shell.theme_mode.eq_ignore_ascii_case("light");
            self.manager.update_config(self.config.clone());
            self.persist_config();
        }
        if effect.restore_window {
            self.restore_pending = true;
        }
        effect
    }

    fn persist_config(&self) {
        crate::storage::StorageManager::with_base(self.manager.base_dir())
            .save_config(&self.config);
    }

    /// Ambil (dan reset) permintaan tampilkan + fokus window dashboard. Dipakai biner lewat
    /// `eframe::App::update` untuk mengirim `ViewportCommand::Visible(true)` + `Focus`.
    pub fn take_restore_request(&mut self) -> bool {
        std::mem::take(&mut self.restore_pending)
    }

    /// Ambil semua perintah tray yang tertunda (non-blocking).
    fn drain_tray(&mut self) {
        while let Some(Ok(command)) = self.tray_rx.as_ref().map(Receiver::try_recv) {
            self.handle_tray_event(command);
        }
    }

    fn drain_captures(&mut self) {
        if self.capture_items.is_some() {
            return;
        }
        while let Ok(req) = self.capture_rx.try_recv() {
            self.next_capture_id = self.next_capture_id.wrapping_add(1);
            let form = dialogs::CaptureConfirmForm::from_capture(req, &self.config);
            self.pending_captures.push(CaptureModalEntry {
                id: self.next_capture_id,
                form,
            });
            self.popup_wake_pending = true;
        }
        if let Some(ref mut rx) = self.clipboard_rx {
            while let Ok(url) = rx.try_recv() {
                if !self.shell.add_url_dialog {
                    self.add_form = dialogs::AddUrlForm::from_config(&self.config);
                    self.add_form.url = url;
                    self.shell.add_url_dialog = true;
                    self.popup_wake_pending = true;
                }
            }
        }
        while let Ok(act) = self.post_queue_rx.try_recv() {
            self.countdown_dialog = Some(dialogs::CountdownDialogState {
                countdown: crate::postprocess::PostQueueCountdown::new(act, 30),
            });
            self.popup_wake_pending = true;
        }
        while let Ok((res, conns, start_now, save_dir)) = self.resolve_rx.try_recv() {
            if res.files.len() > 1 {
                self.multi_file_picker = Some(dialogs::MultiFilePickerForm::new(
                    &res.provider,
                    &res.title,
                    &res.source_url,
                    res.files,
                    conns,
                ));
                self.multi_picker_start_now = start_now;
                self.multi_picker_save_dir = save_dir;
                self.popup_wake_pending = true;
            } else if let Some(f) = res.files.into_iter().next() {
                let mut req = CaptureRequest {
                    url: f.direct_url,
                    file_name: Some(f.name),
                    hash: f.expected_hash,
                    headers: f.headers,
                    source_share_url: Some(res.source_url),
                    share_item_name: None,
                    ..Default::default()
                };
                req.share_item_name = req.file_name.clone();
                if let Ok(new_id) =
                    self.manager
                        .enqueue_configured(req, save_dir, Some(conns), start_now)
                {
                    self.known_ids.insert(new_id);
                }
            }
        }
    }

    /// Refresh snapshot queue + hitungan footer + tooltip tray (timer 400 ms).
    fn refresh(&mut self) {
        self.drain_captures();

        // Jalur capture memakai data contoh; jalur jendela nyata membaca manager (tak berubah).
        let items = match &self.capture_items {
            Some(sample) => sample.clone(),
            None => self.manager.items(),
        };
        self.shell.ui.refresh(&items);

        if self.capture_items.is_none() {
            for it in &items {
                let is_new = self.known_ids.insert(it.id.clone());
                let prev = self.last_statuses.insert(it.id.clone(), it.status.clone());
                let now_active = matches!(
                    it.status.as_str(),
                    status::QUEUED | status::CONNECTING | status::DOWNLOADING | status::VERIFYING
                );
                if is_new && now_active && self.config.show_progress_dialog_on_capture {
                    self.shell.ui.popup_for(it);
                    if self.open_windows.insert(it.id.clone()) {
                        self.popup_wake_pending = true;
                    }
                }
                if it.status == status::COMPLETED && prev.as_deref() != Some(status::COMPLETED) {
                    let already_open = self.open_windows.contains(&it.id);
                    if already_open || self.config.show_completion_popup {
                        self.shell.ui.popup_for(it);
                        self.open_windows.insert(it.id.clone());
                        self.popup_wake_pending = true;
                    }
                }
            }
            self.open_windows
                .retain(|id| items.iter().any(|it| &it.id == id));
            self.shell.ui.prune_missing_ids();
            let valid: HashSet<&str> = items.iter().map(|it| it.id.as_str()).collect();
            self.known_ids.retain(|id| valid.contains(id.as_str()));
            self.last_statuses
                .retain(|id, _| valid.contains(id.as_str()));
        }

        if let Some(row) = self.capture_selected {
            self.shell.ui.select(row);
        }
        self.total_items = items.len();
        self.active_items = items.iter().filter(|it| is_running(it)).count();
        self.total_speed_bps = items
            .iter()
            .filter(|it| is_running(it))
            .map(|it| {
                if it.speed_bps.is_finite() && it.speed_bps > 0.0 {
                    it.speed_bps
                } else {
                    0.0
                }
            })
            .sum();

        let (tb_state, tb_done, tb_total) = crate::taskbar::aggregate_taskbar_progress(&items);
        self.taskbar
            .update_raw_hwnd(self.window_hwnd_raw, tb_state, tb_done, tb_total);

        let tip = tooltip_text_detailed(
            "Hyperfetch",
            self.active_items,
            self.total_speed_bps,
            self.port,
        );
        if self.last_tooltip.as_deref() != Some(tip.as_str()) {
            let _ = set_tooltip(&tip);
            self.last_tooltip = Some(tip);
        }
        self.last_refresh = Instant::now();
    }

    /// Sembunyikan dashboard ke system tray (paritas `MainForm.OnFormClosing` C#).
    /// Mengembalikan `true` bila close harus dibatalkan + window disembunyikan.
    pub fn hide_to_tray(&mut self) -> bool {
        self.shell.handle_window_close_requested()
    }

    /// Pompa logika latar belakang (`eframe::App::logic`): tray event, timer refresh
    /// queue/tooltip, tema, dan permintaan keluar. Tetap dipanggil saat `--tray` / tersembunyi.
    pub fn tick_background(&mut self, ctx: &egui::Context) -> bool {
        self.frame_prelude(ctx)
    }

    /// Ada popup capture atau task window yang sedang aktif ditampilkan?
    pub fn has_active_popups(&self) -> bool {
        !self.pending_captures.is_empty() || !self.open_windows.is_empty()
    }

    /// Ambil permintaan bangunkan root UI satu kali untuk menampilkan child viewport baru saat di tray.
    pub fn take_popup_wake(&mut self) -> bool {
        std::mem::take(&mut self.popup_wake_pending)
    }

    /// Gambar UI dashboard ke `&mut Ui` root (dipanggil oleh `eframe::App::ui` ketika terlihat).
    pub fn draw_visible(&mut self, ui: &mut egui::Ui) {
        let p = *theme::palette();
        self.draw_body(ui, &p);
    }

    /// Render popup standalone ("New Download" / Progress / Completed) sementara root tersembunyi di tray.
    pub fn draw_popups_only(&mut self, ui: &mut egui::Ui) {
        if self.capture_items.is_some() {
            return;
        }
        let ctx = ui.ctx().clone();
        theme::apply_egui_visuals(&ctx);
        self.process_popup_commands();
        self.draw_task_windows(ui);
    }

    fn ensure_header_emblem(&mut self, ctx: &egui::Context) {
        if self.header_emblem_tex.is_none() {
            let (rgba, w, h) = icon::app_icon_rgba(64);
            let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            self.header_emblem_tex = Some(ctx.load_texture(
                "hyperfetch_header_emblem",
                image,
                egui::TextureOptions::LINEAR,
            ));
        }
    }

    /// Item terpilih (indeks item) — dipakai toolbar/menu.
    fn selected_item(&self) -> Option<&DownloadItem> {
        self.shell
            .ui
            .selected_row()
            .and_then(|idx| self.shell.ui.items.get(idx))
    }

    fn selected_id(&self) -> Option<String> {
        self.selected_item().map(|item| item.id.clone())
    }

    /// Frame egui lewat `Context` — dipakai jalur capture/headless. **Jangan** dipanggil dari
    /// `eframe::App::ui`: eframe 0.37 sudah memberi `&mut Ui` dari dalam `root_ui`, sehingga
    /// memanggil `root_ui` lagi akan panic (`Context::root_ui was called while the root Ui was
    /// already borrowed`) — itu crash nyata yang ditemukan saat menjalankan aplikasi terpasang.
    pub fn update(&mut self, ctx: &egui::Context) {
        if !self.frame_prelude(ctx) {
            return;
        }
        let p = *theme::palette();
        ctx.root_ui(|ui| self.draw_body(ui, &p));
    }

    /// Frame egui dari `&mut Ui` yang SUDAH berada di dalam root UI (eframe). Isi gambarnya sama
    /// dengan [`Self::update`]; hanya sumber `Ui`-nya berbeda.
    pub fn draw_in(&mut self, ui: &mut egui::Ui) {
        let close = {
            let ctx = ui.ctx().clone();
            !self.frame_prelude(&ctx)
        };
        if close {
            return;
        }
        let p = *theme::palette();
        self.draw_body(ui, &p);
    }

    /// Bagian per-frame yang hanya butuh `Context`: tema, tray, refresh, permintaan repaint.
    /// `false` = frame ini minta aplikasi ditutup (sudah mengirim `ViewportCommand::Close`).
    fn frame_prelude(&mut self, ctx: &egui::Context) -> bool {
        // Widget bawaan egui (menu, selectable_label, teks) mengikuti palet HyperFetch.
        theme::apply_egui_visuals(ctx);
        self.drain_tray();
        self.drain_captures();
        if self.shell.exit_requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return false;
        }
        if self.last_refresh.elapsed() >= Self::REFRESH_INTERVAL {
            self.refresh();
        }
        // Tetap repaint walau window tersembunyi: tray + timer harus hidup (`--tray`).
        ctx.request_repaint_after(Duration::from_millis(200));
        true
    }

    /// Satu-satunya tempat yang menggambar isi dashboard (dipakai `update` dan `draw_in`).
    fn draw_body(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        self.ensure_header_emblem(ui.ctx());
        if self.capture_items.is_none() {
            self.process_popup_commands();
            self.handle_shortcuts_and_drops(ui.ctx());
        }
        self.draw_header(ui, p);
        self.draw_rail(ui, p);
        self.draw_toolbar(ui, p);
        self.draw_footer(ui, p);
        self.draw_table(ui, p);
        if self.has_in_app_modal() {
            let screen = ui.ctx().content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, egui::Color32::from_black_alpha(135));
        }
        self.draw_dialogs(ui, p);
        if self.capture_items.is_none() {
            self.draw_task_windows(ui);
        }
    }

    fn handle_shortcuts_and_drops(&mut self, ctx: &egui::Context) {
        let (ctrl_a, del_key, dropped_files) = ctx.input(|i| {
            (
                (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(egui::Key::A),
                i.key_pressed(egui::Key::Delete),
                i.raw.dropped_files.clone(),
            )
        });
        if !ctx.egui_wants_keyboard_input() {
            if ctrl_a {
                self.shell.ui.select_all_visible();
            }
            if del_key {
                self.open_delete_dialog_for_selection();
            }
        }
        if !dropped_files.is_empty() {
            let mut batch = dialogs::BatchUrlForm::from_config(&self.config);
            let mut loaded_any = false;
            for f in dropped_files {
                if batch.load_file_contents(f.path()).is_ok() {
                    loaded_any = true;
                }
            }
            if loaded_any {
                self.batch_form = Some(batch);
            }
        }
    }

    fn open_delete_dialog_for_selection(&mut self) {
        let mut ids: Vec<String> = self.shell.ui.selected_ids.iter().cloned().collect();
        if ids.is_empty() {
            if let Some(id) = self.selected_id() {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return;
        }
        let summary_name = if ids.len() == 1 {
            self.shell
                .ui
                .items
                .iter()
                .find(|it| it.id == ids[0])
                .map(|it| it.file_name.clone())
                .unwrap_or_else(|| ids[0].clone())
        } else {
            format!("{} items", ids.len())
        };
        self.delete_confirm = Some(dialogs::DeleteConfirmState {
            item_ids: ids,
            summary_name,
            delete_files: false,
        });
    }

    fn draw_header(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        // Bilah atas bersih: brand badge di kiri + utilitas kanan (Search pill, Speed, Theme).
        // `ui.add_space(10.0)` di kiri mempertahankan piksel (5,5) sebagai `bg_canvas` polos.
        egui::Panel::top("hyperfetch_header")
            .exact_size(HEADER_HEIGHT)
            .resizable(false)
            .frame(egui::Frame::new().fill(p.bg_canvas))
            .show(ui, |ui| {
                let bar_rect = ui.max_rect();
                ui.horizontal_centered(|ui| {
                    ui.add_space(10.0);
                    draw_header_brand(ui, p, self.header_emblem_tex.as_ref());

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(12.0);
                        widgets::search_pill(
                            ui,
                            p,
                            "Search in the List",
                            &mut self.shell.ui.query,
                            244.0,
                        );
                        let query = self.shell.ui.query.clone();
                        self.shell.ui.set_query(&query);

                        ui.add_space(8.0);
                        let is_light = theme::is_light();
                        let theme_label = if is_light { "White" } else { "Dark" };
                        let theme_icon = if is_light { "sun" } else { "moon" };
                        let theme_icon_col = if is_light {
                            p.accent_warn
                        } else {
                            p.accent_cyan
                        };
                        if header_pill_button_tinted(
                            ui,
                            p,
                            theme_icon,
                            theme_icon_col,
                            theme_label,
                            28.0,
                        )
                        .clicked()
                        {
                            self.handle_tray_event(TrayCommand::ToggleTheme);
                            self.config.theme_mode = self.shell.theme_mode.clone();
                            self.options_form.light_theme =
                                self.config.theme_mode.eq_ignore_ascii_case("Light");
                            self.persist_config();
                        }

                        ui.add_space(6.0);
                        let speed_label =
                            format_speed_button_label(self.shell.speed_limit_kbps as i32);
                        let speed_resp = header_speed_pill_button(
                            ui,
                            p,
                            &speed_label,
                            self.shell.speed_limit_kbps > 0,
                        );
                        egui::Popup::menu(&speed_resp)
                            .gap(4.0)
                            .show(|ui| {
                                for cap in SPEED_PRESETS_KBPS {
                                    let label = if cap == 0 {
                                        "Unlimited".to_string()
                                    } else {
                                        format_speed_limit_short(cap as i32)
                                    };
                                    if ui
                                        .selectable_label(
                                            self.shell.speed_limit_kbps == cap,
                                            label,
                                        )
                                        .clicked()
                                    {
                                        self.handle_tray_event(
                                            TrayCommand::SetSpeedLimit(cap),
                                        );
                                        self.persist_config();
                                        ui.close();
                                    }
                                }
                                ui.separator();
                                let is_custom = self.shell.speed_limit_kbps > 0
                                    && !SPEED_PRESETS_KBPS
                                        .contains(&self.shell.speed_limit_kbps);
                                let custom_label = if is_custom {
                                    format!(
                                        "Custom ({})...",
                                        format_speed_limit_short(
                                            self.shell.speed_limit_kbps as i32
                                        )
                                    )
                                } else {
                                    "Custom...".to_string()
                                };
                                if ui.selectable_label(is_custom, custom_label).clicked() {
                                    if self.shell.speed_limit_kbps >= 1024
                                        && self.shell.speed_limit_kbps.is_multiple_of(1024)
                                    {
                                        self.custom_speed_mbps = true;
                                        self.custom_speed_input =
                                            (self.shell.speed_limit_kbps / 1024)
                                                .to_string();
                                    } else {
                                        self.custom_speed_mbps = false;
                                        self.custom_speed_input = if self
                                            .shell
                                            .speed_limit_kbps
                                            == 0
                                        {
                                            String::new()
                                        } else {
                                            self.shell.speed_limit_kbps.to_string()
                                        };
                                    }
                                    self.custom_speed_error = None;
                                    self.shell.custom_speed_dialog = true;
                                    ui.close();
                                }
                            });
                    });
                });
                ui.painter().hline(
                    bar_rect.min.x..=bar_rect.max.x,
                    bar_rect.max.y - 0.5,
                    egui::Stroke::new(1.0, p.border_subtle),
                );
            });
    }

    fn start_queue_or_resume(&mut self) {
        self.manager.resume_queue();
        let ids: Vec<String> = self.shell.ui.selected_ids.iter().cloned().collect();
        if ids.is_empty() {
            if let Some(id) = self.selected_id() {
                self.manager.action(&id, "resume");
            } else {
                self.manager.action("", "startall");
            }
        } else {
            for id in ids {
                self.manager.action(&id, "resume");
            }
        }
    }

    fn pause_selected(&mut self) {
        let ids: Vec<String> = self.shell.ui.selected_ids.iter().cloned().collect();
        if ids.is_empty() {
            if let Some(id) = self.selected_id() {
                self.manager.action(&id, "pause");
            }
        } else {
            for id in ids {
                self.manager.action(&id, "pause");
            }
        }
    }

    fn draw_rail(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        egui::Panel::left("hyperfetch_rail")
            .exact_size(RAIL_WIDTH)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(p.bg_canvas)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ui, |ui| {
                widgets::card(ui, p, theme::RADIUS_RAIL_CARD, p.bg_surface, |ui| {
                    ui.set_min_height((ui.available_height()).max(0.0));
                    let counts = |cat: &str| category_count(&self.shell.ui.items, cat);
                    let mut next_category: Option<&str> = None;

                    ui.label(
                        egui::RichText::new("CATEGORIES")
                            .size(10.0)
                            .color(p.text_muted),
                    );
                    ui.add_space(4.0);

                    let all_selected = self.shell.ui.category == "All Downloads";
                    let chevron = if self.rail_expanded {
                        "chevron_down"
                    } else {
                        "chevron_right"
                    };
                    let (row_clicked, chev_clicked) = draw_rail_row(
                        ui,
                        p,
                        "All Downloads",
                        counts("All Downloads"),
                        all_selected,
                        false,
                        Some(chevron),
                    );
                    if chev_clicked {
                        self.rail_expanded = !self.rail_expanded;
                    } else if row_clicked {
                        next_category = Some("All Downloads");
                    }

                    if self.rail_expanded {
                        for cat in [
                            "Programs",
                            "Music",
                            "Video",
                            "Documents",
                            "Compressed",
                            "General",
                        ] {
                            let selected = self.shell.ui.category == cat;
                            let (clicked, _) =
                                draw_rail_row(ui, p, cat, counts(cat), selected, true, None);
                            if clicked {
                                next_category = Some(cat);
                            }
                        }
                    }

                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("STATUS")
                            .size(10.0)
                            .color(p.text_muted),
                    );
                    ui.add_space(4.0);

                    for cat in ["Unfinished", "Finished"] {
                        let selected = self.shell.ui.category == cat;
                        let (clicked, _) =
                            draw_rail_row(ui, p, cat, counts(cat), selected, false, None);
                        if clicked {
                            next_category = Some(cat);
                        }
                    }

                    if let Some(cat) = next_category {
                        self.shell.ui.set_category(cat);
                    }

                    // Anchor footer Bridge + Version ke bagian bawah kartu sidebar (paritas railFooter DockStyle.Bottom C#).
                    let footer_h = 46.0;
                    let spare = (ui.available_height() - footer_h).max(8.0);
                    ui.add_space(spare);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.horizontal(|ui| {
                            let (dot_r, _) = ui.allocate_exact_size(
                                egui::vec2(8.0, 14.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().circle_filled(
                                dot_r.center(),
                                3.5,
                                p.accent_success,
                            );
                            ui.label(
                                egui::RichText::new(format!(
                                    "Bridge 127.0.0.1:{}",
                                    self.config.server_port
                                ))
                                .size(11.0)
                                .monospace()
                                .color(p.text_muted),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.add_space(16.0);
                            ui.label(
                                egui::RichText::new(format!(
                                    "Version v{}",
                                    env!("CARGO_PKG_VERSION")
                                ))
                                .size(10.5)
                                .monospace()
                                .color(p.text_muted),
                            );
                        });
                    });
                });
            });
    }

    fn draw_toolbar(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        egui::Panel::top("hyperfetch_toolbar")
            .exact_size(TOOLBAR_HEIGHT)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(p.bg_canvas)
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    if widgets::add_url_pill_button(ui, p, "Add URL").clicked() {
                        self.toolbar_action("Add URL");
                    }
                    widgets::toolbar_divider(ui, p);

                    let has_sel = self.selected_id().is_some();
                    if widgets::icon_toolbar_button(
                        ui,
                        p,
                        "Start Queue",
                        "play",
                        Some(p.accent_success),
                        true,
                    )
                    .clicked()
                    {
                        self.toolbar_action("Start Queue");
                    }
                    if widgets::icon_toolbar_button(
                        ui,
                        p,
                        "Stop Queue",
                        "pause",
                        Some(p.accent_paused),
                        has_sel,
                    )
                    .clicked()
                    {
                        self.toolbar_action("Stop Queue");
                    }
                    if widgets::icon_toolbar_button(
                        ui,
                        p,
                        "Stop All",
                        "stop",
                        Some(p.accent_danger),
                        true,
                    )
                    .clicked()
                    {
                        self.toolbar_action("Stop All");
                    }
                    if widgets::icon_toolbar_button(
                        ui,
                        p,
                        "Remove",
                        "trash",
                        Some(p.accent_danger),
                        has_sel,
                    )
                    .clicked()
                    {
                        self.toolbar_action("Remove");
                    }

                    widgets::toolbar_divider(ui, p);

                    if widgets::icon_toolbar_button(
                        ui,
                        p,
                        "Open Folder",
                        "folder",
                        Some(p.accent_cyan),
                        has_sel,
                    )
                    .clicked()
                    {
                        self.toolbar_action("Open Folder");
                    }
                    if widgets::icon_toolbar_button(ui, p, "Batch", "list", Some(p.accent_purple), true)
                        .clicked()
                    {
                        self.batch_form = Some(dialogs::BatchUrlForm::from_config(&self.config));
                    }
                    if widgets::icon_toolbar_button(ui, p, "Settings", "settings", None, true)
                        .clicked()
                    {
                        self.toolbar_action("Settings");
                    }

                    let update_info = self.pending_update.lock().unwrap().clone();
                    if let Some(info) = update_info {
                        if widgets::icon_toolbar_button(
                            ui,
                            p,
                            &format!("v{}", info.latest_version),
                            "info",
                            Some(p.accent_success),
                            true,
                        )
                        .on_hover_text(format!("Click to open release: {}", info.release_url))
                        .clicked()
                        {
                            crate::app::manager::open_external_url(&info.release_url);
                        }
                    }

                    let avail_right = ui.available_width();
                    let ext_label = if avail_right >= 165.0 {
                        "Chrome Extension"
                    } else if avail_right >= 115.0 {
                        "Extension"
                    } else {
                        "Ext"
                    };
                    if avail_right >= 72.0 {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let resp = header_pill_button_tinted(
                                ui,
                                p,
                                "chrome",
                                p.accent_cyan,
                                ext_label,
                                32.0,
                            );
                            if ext_label != "Chrome Extension" {
                                resp.clone().on_hover_text("Chrome Extension");
                            }
                            if resp.clicked() {
                                self.extension_status = None;
                                self.shell.extension_dialog = true;
                            }
                        });
                    }
                });
            });
    }

    fn toolbar_action(&mut self, label: &str) {
        match label {
            "Add URL" => {
                self.add_form = dialogs::AddUrlForm::from_config(&self.config);
                self.shell.add_url_dialog = true;
            }
            "Start Queue" => self.start_queue_or_resume(),
            "Stop Queue" => self.pause_selected(),
            "Stop All" => {
                self.manager.pause_queue();
            }
            "Remove" => self.open_delete_dialog_for_selection(),
            "Open Folder" => {
                if let Some(id) = self.selected_id() {
                    self.manager.action(&id, "openfolder");
                }
            }
            "Settings" => {
                self.options_form = dialogs::options_from_config(&self.config);
                self.shell.options_dialog = true;
            }
            _ => {}
        }
    }

    fn draw_footer(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        egui::Panel::bottom("hyperfetch_footer")
            .exact_size(FOOTER_HEIGHT)
            .resizable(false)
            .frame(egui::Frame::new().fill(p.bg_canvas))
            .show(ui, |ui| {
                let bar_rect = ui.max_rect();
                ui.painter().hline(
                    bar_rect.min.x..=bar_rect.max.x,
                    bar_rect.min.y + 0.5,
                    egui::Stroke::new(1.0, p.border_subtle),
                );
                let active_item = self
                    .selected_item()
                    .or_else(|| self.shell.ui.items.first())
                    .cloned();
                ui.horizontal_centered(|ui| {
                    ui.add_space(12.0);
                    let (seg_rect, _) =
                        ui.allocate_exact_size(egui::vec2(180.0, 12.0), egui::Sense::hover());
                    widgets::segment_strip_animated(
                        ui.painter(),
                        seg_rect,
                        p,
                        active_item.as_ref(),
                        ui.input(|i| i.time),
                    );
                    if active_item
                        .as_ref()
                        .is_some_and(|it| it.status == status::VERIFYING)
                    {
                        ui.ctx().request_repaint_after(Duration::from_millis(40));
                    }
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Jarak dari tepi kanan jendela (dipertahankan agar laju tidak mepet tepi).
                        ui.add_space(FOOTER_RIGHT_PAD);
                        let color = if self.active_items > 0 {
                            p.accent_on_surface
                        } else {
                            p.text_secondary
                        };
                        ui.label(
                            egui::RichText::new(footer_label(
                                self.total_items,
                                self.active_items,
                                self.total_speed_bps,
                            ))
                            .size(11.5)
                            .monospace()
                            .color(color),
                        );
                        ui.add_space(8.0);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            if let Some(item) = active_item.as_ref() {
                                let caption = format!(
                                    "{} · {:.1}% ({} / {})",
                                    item.file_name,
                                    item.progress_percent(),
                                    format_bytes(item.downloaded_bytes),
                                    format_bytes(item.total_bytes),
                                );
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(caption)
                                            .size(11.5)
                                            .color(p.text_secondary),
                                    )
                                    .truncate(),
                                );
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(
                                            "Select a download to inspect its live segment map.",
                                        )
                                        .size(11.5)
                                        .color(p.text_muted),
                                    )
                                    .truncate(),
                                );
                            }
                        });
                    });
                });
            });
    }

    fn draw_table(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.bg_canvas)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ui, |ui| {
                let items = self.shell.ui.items.clone();
                let (event, ctx_action) =
                    table::draw_table_interactive(ui, p, &mut self.shell.ui, &items);
                if event == Some(RowEvent::Activated) {
                    if let Some(idx) = self.shell.ui.selected_row() {
                        if let Some(item) = self.shell.ui.items.get(idx).cloned() {
                            self.shell.ui.popup_for(&item).visible = true;
                            self.open_windows.insert(item.id);
                            self.popup_wake_pending = true;
                        }
                    }
                }
                if let Some(act) = ctx_action {
                    match act {
                        table::TableContextAction::ResumeSelected => self.start_queue_or_resume(),
                        table::TableContextAction::PauseSelected => self.pause_selected(),
                        table::TableContextAction::RefreshUrl(id) => {
                            self.open_refresh_dialog(&id);
                        }
                        table::TableContextAction::Properties(id) => {
                            if let Some(it) = self.shell.ui.items.iter().find(|it| it.id == id) {
                                self.properties_form = Some(dialogs::PropertiesForm::from_item(it));
                            }
                        }
                        table::TableContextAction::CopySha256(sha) => {
                            ui.ctx().copy_text(sha);
                        }
                        table::TableContextAction::OpenFile(path)
                        | table::TableContextAction::OpenFolder(path) => {
                            if !path.is_empty() {
                                crate::app::manager::open_in_file_manager(std::path::Path::new(
                                    &path,
                                ));
                            }
                        }
                        table::TableContextAction::DeleteSelected => {
                            self.open_delete_dialog_for_selection();
                        }
                    }
                }
            });
    }

    fn open_refresh_dialog(&mut self, id: &str) {
        if let Some(it) = self.shell.ui.items.iter().find(|it| it.id == id) {
            self.refresh_form = Some(dialogs::RefreshUrlForm {
                item_id: it.id.clone(),
                file_name: it.file_name.clone(),
                downloaded_bytes: it.downloaded_bytes,
                new_url: it.url.clone(),
                new_referer: it
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("referer"))
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default(),
                new_cookies: it
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default(),
            });
        }
    }

    fn has_in_app_modal(&self) -> bool {
        self.shell.add_url_dialog
            || self.shell.options_dialog
            || self.shell.custom_speed_dialog
            || self.shell.extension_dialog
            || self.batch_form.is_some()
            || self.refresh_form.is_some()
            || self.properties_form.is_some()
            || self.delete_confirm.is_some()
            || self.multi_file_picker.is_some()
            || self.countdown_dialog.is_some()
    }

    fn draw_dialogs(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        if self.shell.add_url_dialog {
            let mut open = true;
            let mut action = dialogs::AddUrlAction::None;
            centered_modal_window("Add URL Download", ADD_URL_DIALOG_WIDTH)
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    action = dialogs::draw_add_url(ui, p, &mut self.add_form);
                });
            if action != dialogs::AddUrlAction::None {
                if let dialogs::AddUrlAction::Submit { start_now } = action {
                    if let Ok(result) = dialogs::add_url_result(&self.add_form) {
                        let folder = self.add_form.folder.trim();
                        let save_dir =
                            if !folder.is_empty() && folder != self.config.base_download_dir.trim()
                            {
                                Some(PathBuf::from(folder))
                            } else {
                                None
                            };
                        let req = CaptureRequest {
                            url: result.url,
                            file_name: result.file_name,
                            referer: result.referer,
                            hash: result.expected_hash,
                            priority: result.priority,
                            speed_limit_kbps: result.speed_limit_kbps,
                            ..Default::default()
                        };
                        let reg = crate::resolvers::ResolverRegistry::default_registry();
                        if reg.can_resolve(&req.url)
                            && tokio::runtime::Handle::try_current().is_ok()
                        {
                            let url = req.url.clone();
                            let fallback_req = req;
                            let fallback_mgr = self.manager.clone();
                            let fallback_prio = result.priority;
                            let fallback_limit = result.speed_limit_kbps;
                            let tx = self.resolve_tx.clone();
                            let cfg = self.config.clone();
                            let app_dir = self.manager.base_dir().to_path_buf();
                            let conns = result.connections;
                            let handle = tokio::runtime::Handle::current();
                            handle.spawn(async move {
                                let (client, _proxy_bridge) =
                                    crate::engine::http::build_client_with_proxy(
                                        cfg.proxy_url.as_deref(),
                                        cfg.use_system_proxy,
                                    )
                                    .await
                                    .unwrap_or_else(|_| (crate::engine::http::build_client(), None));
                                let mut rctx = crate::resolvers::ResolveContext::new(client, app_dir);
                                rctx.gofile_token = cfg.gofile_token.clone();
                                if let Some(salt) = cfg.gofile_wt_salt.as_deref() {
                                    rctx.gofile_wt_salt = salt.to_string();
                                }
                                match reg.resolve(&url, &rctx).await {
                                    Ok(res) if !res.files.is_empty() => {
                                        let _ = tx.send((res, conns, start_now, save_dir)).await;
                                    }
                                    _ => {
                                        let _ = fallback_mgr.enqueue_with_options(
                                            fallback_req,
                                            save_dir,
                                            Some(conns),
                                            fallback_prio,
                                            fallback_limit,
                                            start_now,
                                        );
                                    }
                                }
                            });
                        } else if let Ok(new_id) = self.manager.enqueue_with_options(
                            req,
                            save_dir,
                            Some(result.connections),
                            result.priority,
                            result.speed_limit_kbps,
                            start_now,
                        ) {
                            self.known_ids.insert(new_id.clone());
                            if start_now && self.config.show_progress_dialog_on_capture {
                                if let Some(rect) = ui.ctx().input(|i| i.viewport().outer_rect) {
                                    self.task_anchors.insert(new_id.clone(), rect.center());
                                }
                                self.open_windows.insert(new_id);
                                self.popup_wake_pending = true;
                            }
                        }
                    }
                    self.refresh();
                }
                self.shell.add_url_dialog = false;
            } else if !open {
                self.shell.add_url_dialog = false;
            }
        }

        if self.shell.options_dialog {
            let mut open = true;
            let mut action = dialogs::OptionsAction::None;
            centered_modal_window("Settings", SETTINGS_DIALOG_WIDTH)
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    action = dialogs::draw_options(ui, p, &mut self.options_form);
                });
            match action {
                dialogs::OptionsAction::Save => {
                    let cfg = dialogs::config_from_options(&self.config, &self.options_form);
                    self.config = cfg.clone();
                    self.manager.update_config(cfg);
                    self.shell.speed_limit_kbps = self.config.speed_limit_kbps.max(0) as u32;
                    self.persist_config();
                    theme::set_mode(&self.config.theme_mode);
                    self.shell.theme_mode = self.config.theme_mode.clone();
                    self.shell.options_dialog = false;
                }
                dialogs::OptionsAction::Cancel => self.shell.options_dialog = false,
                dialogs::OptionsAction::None => {
                    if !open {
                        self.shell.options_dialog = false;
                    }
                }
            }
        }

        if let Some(mut form) = self.batch_form.take() {
            let mut open = true;
            let mut action = dialogs::BatchUrlAction::None;
            centered_modal_window("Batch Add URLs", 580.0)
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    action = dialogs::draw_batch_url(ui, p, &mut form);
                });
            match action {
                dialogs::BatchUrlAction::Submit => {
                    let urls = crate::batch::parse_txt_urls(
                        &form.raw_input,
                        crate::batch::MAX_BATCH_URLS,
                    );
                    let reqs: Vec<CaptureRequest> = urls
                        .into_iter()
                        .map(|u| CaptureRequest {
                            url: u,
                            referer: if form.referer.trim().is_empty() {
                                None
                            } else {
                                Some(form.referer.trim().to_string())
                            },
                            ..Default::default()
                        })
                        .collect();
                    let folder = form.folder.trim();
                    let save_dir =
                        if !folder.is_empty() && folder != self.config.base_download_dir.trim() {
                            Some(PathBuf::from(folder))
                        } else {
                            None
                        };
                    let (ids, _) = self.manager.enqueue_batch(
                        reqs,
                        save_dir,
                        Some(dialogs::clamp_connections(form.connections)),
                        form.start_immediately,
                    );
                    for id in ids {
                        self.known_ids.insert(id);
                    }
                    self.refresh();
                }
                dialogs::BatchUrlAction::Cancel => {}
                dialogs::BatchUrlAction::None if open => {
                    self.batch_form = Some(form);
                }
                _ => {}
            }
        }

        if let Some(mut form) = self.refresh_form.take() {
            let mut open = true;
            let mut action = dialogs::RefreshUrlAction::None;
            centered_modal_window("Refresh Download Address", 540.0)
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    action = dialogs::draw_refresh_url(ui, p, &mut form);
                });
            match action {
                dialogs::RefreshUrlAction::ApplyAndResume => {
                    let ref_opt = if form.new_referer.trim().is_empty() {
                        None
                    } else {
                        Some(form.new_referer.trim())
                    };
                    let ck_opt = if form.new_cookies.trim().is_empty() {
                        None
                    } else {
                        Some(form.new_cookies.trim())
                    };
                    let _ = self.manager.refresh_item_url(
                        &form.item_id,
                        &form.new_url,
                        ref_opt,
                        ck_opt,
                        true,
                    );
                    self.refresh();
                }
                dialogs::RefreshUrlAction::Cancel => {}
                dialogs::RefreshUrlAction::None if open => {
                    self.refresh_form = Some(form);
                }
                _ => {}
            }
        }

        if let Some(mut form) = self.properties_form.take() {
            let mut open = true;
            let mut action = dialogs::PropertiesAction::None;
            centered_modal_window("Download Properties", 560.0)
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    action = dialogs::draw_properties(ui, p, &mut form);
                });
            match action {
                dialogs::PropertiesAction::Save => {
                    let _ = self.manager.set_item_priority(&form.item_id, form.priority);
                    let _ = self
                        .manager
                        .set_item_speed_limit(&form.item_id, form.speed_limit_kbps);
                    let h = if form.expected_hash.trim().is_empty() {
                        None
                    } else {
                        Some(form.expected_hash.trim())
                    };
                    let _ = self.manager.set_item_expected_hash(&form.item_id, h);
                    self.refresh();
                }
                dialogs::PropertiesAction::Close => {}
                dialogs::PropertiesAction::None if open => {
                    self.properties_form = Some(form);
                }
                _ => {}
            }
        }

        if let Some(mut st) = self.delete_confirm.take() {
            let mut open = true;
            let mut choice = dialogs::DeleteChoice::None;
            centered_modal_window("Confirm Remove", 460.0)
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    choice = dialogs::draw_delete_confirm(ui, p, &mut st);
                });
            match choice {
                dialogs::DeleteChoice::ListOnly => {
                    self.manager.delete_items(&st.item_ids, false);
                    self.shell.ui.clear_selection();
                    self.refresh();
                }
                dialogs::DeleteChoice::ListAndFiles => {
                    self.manager.delete_items(&st.item_ids, true);
                    self.shell.ui.clear_selection();
                    self.refresh();
                }
                dialogs::DeleteChoice::Cancel => {}
                dialogs::DeleteChoice::None if open => {
                    self.delete_confirm = Some(st);
                }
                _ => {}
            }
        }

        if let Some(mut form) = self.multi_file_picker.take() {
            let mut open = true;
            let mut action = dialogs::MultiFilePickerAction::None;
            centered_modal_window("Select Files to Download", 560.0)
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    action = dialogs::draw_multi_file_picker(ui, p, &mut form);
                });
            match action {
                dialogs::MultiFilePickerAction::DownloadSelected => {
                    let reqs: Vec<CaptureRequest> = form
                        .files
                        .into_iter()
                        .filter_map(|(f, sel)| {
                            if !sel {
                                return None;
                            }
                            Some(CaptureRequest {
                                url: f.direct_url,
                                share_item_name: Some(f.name.clone()),
                                file_name: Some(f.name),
                                hash: f.expected_hash,
                                headers: f.headers,
                                source_share_url: Some(form.source_url.clone()),
                                ..Default::default()
                            })
                        })
                        .collect();
                    let (ids, _) = self.manager.enqueue_batch(
                        reqs,
                        self.multi_picker_save_dir.clone(),
                        Some(dialogs::clamp_connections(form.connections)),
                        self.multi_picker_start_now,
                    );
                    for id in ids {
                        self.known_ids.insert(id);
                    }
                    self.refresh();
                }
                dialogs::MultiFilePickerAction::Cancel => {}
                dialogs::MultiFilePickerAction::None if open => {
                    self.multi_file_picker = Some(form);
                }
                _ => {}
            }
        }

        if let Some(mut cd) = self.countdown_dialog.take() {
            let mut open = true;
            let mut action = dialogs::CountdownAction::None;
            if cd.countdown.is_ready() {
                cd.countdown.executed = true;
                let _ = crate::postprocess::execute_power_action(&cd.countdown.action);
            } else {
                centered_modal_window("Post-Download Action", 460.0)
                    .open(&mut open)
                    .show(ui.ctx(), |ui| {
                        action = dialogs::draw_post_queue_countdown(ui, p, &mut cd);
                    });
                match action {
                    dialogs::CountdownAction::ExecuteNow => {
                        let _ = crate::postprocess::execute_power_action(&cd.countdown.action);
                    }
                    dialogs::CountdownAction::Cancel => {}
                    dialogs::CountdownAction::None if open && !cd.countdown.cancelled => {
                        self.countdown_dialog = Some(cd);
                    }
                    _ => {}
                }
            }
        }

        if self.shell.custom_speed_dialog {
            let mut open = true;
            let mut submit = false;
            let mut set_unlimited = false;
            let mut close = false;
            centered_modal_window("Custom Speed Limit", 440.0)
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    ui.label(
                        egui::RichText::new("Set global bandwidth cap across all active downloads.")
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.selectable_value(&mut self.custom_speed_mbps, true, "MB/s");
                            ui.selectable_value(&mut self.custom_speed_mbps, false, "KB/s");
                            ui.add_space(6.0);
                            let field_w = ui.available_width().max(120.0);
                            widgets::text_field_sized(
                                ui,
                                p,
                                "0 = Unlimited (e.g. 1500 or 2.5)",
                                &mut self.custom_speed_input,
                                field_w,
                            );
                        });
                        if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            submit = true;
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("1 MB/s = 1024 KB/s · Max 1,000,000 KB/s")
                            .size(10.5)
                            .color(p.text_muted),
                    );
                    if let Some(err) = &self.custom_speed_error {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(err).size(11.5).color(p.accent_danger));
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Apply").clicked() {
                            submit = true;
                        }
                        if ui.button("Unlimited").clicked() {
                            set_unlimited = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });

            if set_unlimited {
                self.handle_tray_event(TrayCommand::SetSpeedLimit(0));
                self.persist_config();
                self.custom_speed_error = None;
                self.shell.custom_speed_dialog = false;
            } else if submit {
                match parse_custom_speed_kbps(&self.custom_speed_input, self.custom_speed_mbps) {
                    Ok(kbps) => {
                        self.handle_tray_event(TrayCommand::SetSpeedLimit(kbps));
                        self.persist_config();
                        self.custom_speed_error = None;
                        self.shell.custom_speed_dialog = false;
                    }
                    Err(err) => {
                        self.custom_speed_error = Some(err);
                    }
                }
            } else if close || !open {
                self.custom_speed_error = None;
                self.shell.custom_speed_dialog = false;
            }
        }

        if self.shell.extension_dialog {
            let mut open = true;
            let mut close = false;
            let (base_dir, ext_dir, has_manifest) = resolve_extension_dirs();
            centered_modal_window("Install Google Chrome Extension", 560.0)
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    widgets::card(ui, p, 8.0, p.bg_canvas, |ui| {
                        ui.label(
                            egui::RichText::new("Extension Folder (Unpacked)")
                                .size(11.5)
                                .strong()
                                .color(p.text_primary),
                        );
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(ext_dir.display().to_string())
                                    .size(11.0)
                                    .monospace()
                                    .color(if has_manifest {
                                        p.accent_success
                                    } else {
                                        p.accent_danger
                                    }),
                            )
                            .wrap(),
                        );
                        ui.add_space(2.0);
                        let status_hint = if has_manifest {
                            format!(
                                "Ready (manifest.json found · Extension ID: {})",
                                crate::extension::FIXED_EXTENSION_ID
                            )
                        } else if cfg!(windows) {
                            "manifest.json not found in this folder — run HyperFetch_Setup.exe to extract extension files."
                                .to_string()
                        } else {
                            "manifest.json not found — reinstall the hyperfetch .deb package or check /usr/share/hyperfetch/extension."
                                .to_string()
                        };
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(status_hint)
                                    .size(10.5)
                                    .color(p.text_muted),
                            )
                            .wrap(),
                        );
                    });

                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new("Steps to install in Google Chrome / Edge / Brave:")
                            .size(12.0)
                            .strong()
                            .color(p.text_primary),
                    );
                    ui.add_space(4.0);
                    for step in [
                        "1. Open chrome://extensions in Google Chrome (or click Copy URL below).",
                        "2. Enable 'Developer mode' toggle at the top-right corner.",
                        "3. Click 'Load unpacked' at the top-left corner.",
                        if cfg!(windows) {
                            "4. Select the unpacked extension\\ folder shown above."
                        } else {
                            "4. Select the unpacked extension/ folder shown above."
                        },
                        "5. Native Messaging connects automatically once registered.",
                    ] {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(step)
                                    .size(11.5)
                                    .color(p.text_secondary),
                            )
                            .wrap(),
                        );
                    }

                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Copy chrome://extensions").clicked() {
                            ui.ctx().copy_text("chrome://extensions".to_string());
                            self.extension_status = Some((
                                true,
                                "Copied chrome://extensions — paste into Chrome address bar."
                                    .to_string(),
                            ));
                        }
                        let open_ext_label = if cfg!(windows) {
                            "Open extension\\ Folder"
                        } else {
                            "Open extension/ Folder"
                        };
                        if ui.button(open_ext_label).clicked() {
                            let target = if ext_dir.is_dir() { &ext_dir } else { &base_dir };
                            crate::app::manager::open_in_file_manager(target);
                        }
                        if ui.button("Copy Folder Path").clicked() {
                            ui.ctx().copy_text(ext_dir.display().to_string());
                            self.extension_status =
                                Some((true, "Copied extension folder path.".to_string()));
                        }
                        if ui.button("Register Browser Host").clicked() {
                            match crate::extension::install_and_register_all(
                                &base_dir,
                                crate::extension::RegistryRoot::Production,
                            ) {
                                Ok(_) => {
                                    self.extension_status = Some((
                                        true,
                                        if cfg!(windows) {
                                            format!(
                                                "Registered HKCU native messaging host for {}",
                                                base_dir.display()
                                            )
                                        } else {
                                            "Registered browser native messaging host manifests in ~/.config".to_string()
                                        },
                                    ));
                                }
                                Err(err) => {
                                    self.extension_status = Some((
                                        false,
                                        format!("Registration failed: {err}"),
                                    ));
                                }
                            }
                        }
                    });

                    if let Some((ok, msg)) = &self.extension_status {
                        ui.add_space(8.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(msg).size(11.0).color(if *ok {
                                    p.accent_success
                                } else {
                                    p.accent_danger
                                }),
                            )
                            .wrap(),
                        );
                    }

                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    });
                });

            if close || !open {
                self.shell.extension_dialog = false;
            }
        }
    }

    fn process_popup_commands(&mut self) {
        let cmds = {
            let mut guard = self.popup_bridge.lock().unwrap();
            std::mem::take(&mut guard.commands)
        };
        if cmds.is_empty() {
            return;
        }
        let mut need_refresh = false;
        for cmd in cmds {
            match cmd {
                PopupCommand::TogglePauseResume(id) => {
                    let running = self
                        .shell
                        .ui
                        .items
                        .iter()
                        .find(|it| it.id == id)
                        .is_some_and(is_running);
                    if running {
                        self.manager.action(&id, "pause");
                    } else {
                        self.manager.action(&id, "resume");
                    }
                    need_refresh = true;
                }
                PopupCommand::OpenAction(id, kind) => {
                    let act = match kind {
                        viewmodel::OpenKind::File => "open",
                        viewmodel::OpenKind::Folder => "openfolder",
                    };
                    self.manager.action(&id, act);
                    let close_done = self
                        .shell
                        .ui
                        .popup_get(&id)
                        .is_some_and(|p| p.completed_view && p.close_after_open);
                    if close_done {
                        if let Some(p) = self.shell.ui.popup_get_mut(&id) {
                            p.visible = false;
                        }
                        self.open_windows.remove(&id);
                    }
                }
                PopupCommand::CloseTask(id) => {
                    if let Some(p) = self.shell.ui.popup_get_mut(&id) {
                        p.visible = false;
                    }
                    self.open_windows.remove(&id);
                }
                PopupCommand::SetPartInfo(id, expanded) => {
                    if let Some(p) = self.shell.ui.popup_get_mut(&id) {
                        p.part_info_expanded = expanded;
                    }
                }
                PopupCommand::ShowDetails(id) => {
                    if let Some(p) = self.shell.ui.popup_get_mut(&id) {
                        p.manual_details = true;
                        p.completed_view = false;
                    }
                    self.popup_wake_pending = true;
                }
                PopupCommand::OpenRefreshUrl(id) => {
                    self.open_refresh_dialog(&id);
                    self.restore_pending = true;
                }
                PopupCommand::ConfirmCapture {
                    capture_id,
                    form,
                    start_now,
                } => {
                    self.pending_captures.retain(|c| c.id != capture_id);
                    self.capture_positions.remove(&capture_id);
                    if form.auto_start_next_time {
                        self.config.ask_before_capture = false;
                        self.options_form.ask_before_capture = false;
                        self.manager.set_ask_before_capture(false);
                        self.persist_config();
                    }
                    let req = form.into_request();
                    let folder = form.folder.trim();
                    let save_dir =
                        if !folder.is_empty() && folder != self.config.base_download_dir.trim() {
                            Some(PathBuf::from(folder))
                        } else {
                            None
                        };
                    let conns = dialogs::clamp_connections(form.connections);
                    if let Ok(new_id) =
                        self.manager
                            .enqueue_configured(req, save_dir, Some(conns), start_now)
                    {
                        self.known_ids.insert(new_id.clone());
                        if start_now && self.config.show_progress_dialog_on_capture {
                            self.open_windows.insert(new_id);
                            self.popup_wake_pending = true;
                        }
                    }
                    need_refresh = true;
                }
                PopupCommand::CancelCapture(capture_id) => {
                    self.pending_captures.retain(|c| c.id != capture_id);
                    self.capture_positions.remove(&capture_id);
                }
            }
        }
        if need_refresh {
            self.refresh();
        }
    }

    fn sync_popup_bridge(&mut self, active_ids: &[String]) {
        let mut guard = self.popup_bridge.lock().unwrap();
        guard.items.clear();
        guard.popups.clear();
        for id in active_ids {
            if let Some(item) = self.shell.ui.items.iter().find(|it| &it.id == id).cloned() {
                self.shell.ui.tick_popup(&item);
                let popup = self.shell.ui.popup_for(&item).clone();
                guard.items.insert(id.clone(), item);
                guard.popups.insert(id.clone(), popup);
            }
        }
        let mut valid_vp_ids: HashSet<egui::ViewportId> = HashSet::new();
        for entry in &self.pending_captures {
            valid_vp_ids.insert(egui::ViewportId::from_hash_of((
                "hyperfetch_capture_popup",
                entry.id,
            )));
            guard
                .captures
                .entry(entry.id)
                .or_insert_with(|| entry.form.clone());
        }
        for (id, popup) in &guard.popups {
            let tag = if popup.completed_view {
                "hyperfetch_task_done"
            } else {
                "hyperfetch_task_prog"
            };
            valid_vp_ids.insert(egui::ViewportId::from_hash_of((tag, id.as_str())));
        }
        let valid_caps: HashSet<u64> = self.pending_captures.iter().map(|c| c.id).collect();
        guard.captures.retain(|id, _| valid_caps.contains(id));
        guard
            .viewport_settle
            .retain(|vp_id, _| valid_vp_ids.contains(vp_id));
    }

    fn popup_app_id(&mut self, vp_id: egui::ViewportId, kind: &str) -> String {
        self.popup_app_ids
            .entry(vp_id)
            .or_insert_with(|| {
                self.popup_app_id_seq = self.popup_app_id_seq.wrapping_add(1);
                format!("org.hyperfetch.dialog.{kind}.{}", self.popup_app_id_seq)
            })
            .clone()
    }

    fn draw_task_windows(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ids: Vec<String> = self
            .open_windows
            .iter()
            .filter(|id| {
                self.shell.ui.items.iter().any(|item| &item.id == *id)
                    && self
                        .shell
                        .ui
                        .popup_get(id)
                        .map(|p| p.visible)
                        .unwrap_or(true)
            })
            .cloned()
            .collect();
        self.sync_popup_bridge(&ids);
        {
            let mut valid_vp_ids: HashSet<egui::ViewportId> = HashSet::new();
            for entry in &self.pending_captures {
                valid_vp_ids.insert(egui::ViewportId::from_hash_of((
                    "hyperfetch_capture_popup",
                    entry.id,
                )));
            }
            for id in &ids {
                let completed = self
                    .shell
                    .ui
                    .popup_get(id)
                    .is_some_and(|p| p.completed_view);
                let tag = if completed {
                    "hyperfetch_task_done"
                } else {
                    "hyperfetch_task_prog"
                };
                valid_vp_ids.insert(egui::ViewportId::from_hash_of((tag, id.as_str())));
            }
            self.popup_app_ids.retain(|id, _| valid_vp_ids.contains(id));
        }
        self.capture_positions
            .retain(|cid, _| self.pending_captures.iter().any(|c| c.id == *cid));
        self.task_positions
            .retain(|(_, id), _| self.open_windows.contains(id));
        self.task_anchors
            .retain(|id, _| self.open_windows.contains(id));

        // 1. Popup konfirmasi capture "New Download" (native OS window standalone).
        for cap_id in self.pending_captures.iter().map(|c| c.id).collect::<Vec<_>>() {
            let cap_size = CAPTURE_POPUP_SIZE;
            let initial_pos = *self.capture_positions.entry(cap_id).or_insert_with(|| {
                let work = monitor_work_area_points(&ctx, self.shell.ui.dashboard_visible(), None);
                centered_popup_position(work, cap_size, None)
            });
            let vp_id = egui::ViewportId::from_hash_of(("hyperfetch_capture_popup", cap_id));
            let app_id = self.popup_app_id(vp_id, "capture");
            let builder = egui::ViewportBuilder::default()
                .with_title("New Download - Hyperfetch")
                .with_app_id(app_id)
                .with_window_type(egui::X11WindowType::Dialog)
                .with_inner_size(cap_size)
                .with_min_inner_size(cap_size)
                .with_max_inner_size(cap_size)
                .with_resizable(false)
                .with_position(initial_pos)
                .with_icon(self.child_window_icon.clone());
            let bridge = self.popup_bridge.clone();
            ctx.show_viewport_deferred(vp_id, builder, move |ui, _class| {
                let ctx = ui.ctx().clone();
                enforce_child_viewport_size_and_center(&ctx, &bridge, vp_id, cap_size, false);
                theme::apply_egui_visuals(&ctx);
                let p = *theme::palette();
                if ctx.input(|i| i.viewport().close_requested()) {
                    let mut guard = bridge.lock().unwrap();
                    guard.commands.push(PopupCommand::CancelCapture(cap_id));
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                    return;
                }
                let Some(mut form) = bridge.lock().unwrap().captures.get(&cap_id).cloned() else {
                    return;
                };
                let mut action = dialogs::CaptureConfirmAction::None;
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(p.bg_canvas)
                            .inner_margin(egui::Margin::same(14)),
                    )
                    .show(ui, |ui| {
                        action = dialogs::draw_capture_confirm(ui, &p, &mut form);
                    });
                let mut guard = bridge.lock().unwrap();
                guard.captures.insert(cap_id, form.clone());
                match action {
                    dialogs::CaptureConfirmAction::DownloadNow => {
                        guard.commands.push(PopupCommand::ConfirmCapture {
                            capture_id: cap_id,
                            form: Box::new(form),
                            start_now: true,
                        });
                        ctx.request_repaint_of(egui::ViewportId::ROOT);
                    }
                    dialogs::CaptureConfirmAction::AddToQueue => {
                        guard.commands.push(PopupCommand::ConfirmCapture {
                            capture_id: cap_id,
                            form: Box::new(form),
                            start_now: false,
                        });
                        ctx.request_repaint_of(egui::ViewportId::ROOT);
                    }
                    dialogs::CaptureConfirmAction::Cancel => {
                        guard.commands.push(PopupCommand::CancelCapture(cap_id));
                        ctx.request_repaint_of(egui::ViewportId::ROOT);
                    }
                    dialogs::CaptureConfirmAction::None => {}
                }
            });
        }

        // 2. Jendela Progress / Completed per tugas (native OS window standalone).
        for id in ids {
            let Some(item) = self.shell.ui.items.iter().find(|it| it.id == id).cloned() else {
                self.open_windows.remove(&id);
                continue;
            };
            let popup_snap = self.shell.ui.popup_for(&item).clone();
            if !popup_snap.visible {
                self.open_windows.remove(&id);
                continue;
            }
            let title = task_window::window_title(&popup_snap, &item);
            let (vp_tag, size, min_size, max_size, resizable) = if popup_snap.completed_view {
                let done_sz = completed_popup_size(&item);
                ("hyperfetch_task_done", done_sz, done_sz, Some(done_sz), false)
            } else {
                (
                    "hyperfetch_task_prog",
                    progress_popup_size(&item),
                    PROGRESS_POPUP_MIN_SIZE,
                    None,
                    true,
                )
            };
            self.task_positions
                .retain(|(tag, k), _| k != &id || *tag == vp_tag);
            let initial_pos = *self
                .task_positions
                .entry((vp_tag, id.clone()))
                .or_insert_with(|| {
                    let work = monitor_work_area_points(&ctx, self.shell.ui.dashboard_visible(), None);
                    centered_popup_position(work, size, None)
                });
            let vp_id = egui::ViewportId::from_hash_of((vp_tag, id.as_str()));
            let app_id = self.popup_app_id(
                vp_id,
                if popup_snap.completed_view {
                    "done"
                } else {
                    "prog"
                },
            );
            let mut builder = egui::ViewportBuilder::default()
                .with_title(title)
                .with_app_id(app_id)
                .with_window_type(egui::X11WindowType::Dialog)
                .with_inner_size(size)
                .with_min_inner_size(min_size)
                .with_resizable(resizable)
                .with_position(initial_pos)
                .with_icon(self.child_window_icon.clone());
            if let Some(max_sz) = max_size {
                builder = builder.with_max_inner_size(max_sz);
            }
            let bridge = self.popup_bridge.clone();
            let item_id = id.clone();
            ctx.show_viewport_deferred(vp_id, builder, move |ui, _class| {
                let ctx = ui.ctx().clone();
                enforce_child_viewport_size_and_center(&ctx, &bridge, vp_id, size, resizable);
                theme::apply_egui_visuals(&ctx);
                let p = *theme::palette();
                if ctx.input(|i| i.viewport().close_requested()) {
                    let mut guard = bridge.lock().unwrap();
                    guard.commands.push(PopupCommand::CloseTask(item_id.clone()));
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                    return;
                }
                let (item_opt, popup_opt) = {
                    let guard = bridge.lock().unwrap();
                    (
                        guard.items.get(&item_id).cloned(),
                        guard.popups.get(&item_id).cloned(),
                    )
                };
                let Some(item) = item_opt else {
                    return;
                };
                let popup_before =
                    popup_opt.unwrap_or_else(|| PopupState::new(&item_id));
                let mut local_state = UiState::new();
                local_state.insert_popup(popup_before.clone());

                let mut action = task_window::TaskWindowAction::None;
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(p.bg_canvas)
                            .inner_margin(egui::Margin::same(14)),
                    )
                    .show(ui, |ui| {
                        action = task_window::draw_task_window_interactive(
                            ui,
                            &mut local_state,
                            &item,
                        );
                    });

                let popup_after = local_state
                    .popup_get(&item_id)
                    .cloned()
                    .unwrap_or_else(|| popup_before.clone());
                let mut wake_root = false;
                let mut guard = bridge.lock().unwrap();
                if popup_after.part_info_expanded != popup_before.part_info_expanded {
                    guard.commands.push(PopupCommand::SetPartInfo(
                        item_id.clone(),
                        popup_after.part_info_expanded,
                    ));
                    wake_root = true;
                }
                if popup_after.manual_details && !popup_before.manual_details {
                    guard.commands.push(PopupCommand::ShowDetails(item_id.clone()));
                    wake_root = true;
                }
                match action {
                    task_window::TaskWindowAction::TogglePauseResume => {
                        guard
                            .commands
                            .push(PopupCommand::TogglePauseResume(item_id.clone()));
                        wake_root = true;
                    }
                    task_window::TaskWindowAction::OpenFile => {
                        guard.commands.push(PopupCommand::OpenAction(
                            item_id.clone(),
                            viewmodel::OpenKind::File,
                        ));
                        wake_root = true;
                    }
                    task_window::TaskWindowAction::OpenFolder => {
                        guard.commands.push(PopupCommand::OpenAction(
                            item_id.clone(),
                            viewmodel::OpenKind::Folder,
                        ));
                        wake_root = true;
                    }
                    task_window::TaskWindowAction::Close => {
                        guard
                            .commands
                            .push(PopupCommand::CloseTask(item_id.clone()));
                        wake_root = true;
                    }
                    task_window::TaskWindowAction::RefreshUrl => {
                        guard
                            .commands
                            .push(PopupCommand::OpenRefreshUrl(item_id.clone()));
                        wake_root = true;
                    }
                    task_window::TaskWindowAction::None => {}
                }
                if wake_root {
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
                if item.status == status::DOWNLOADING
                    || item.status == status::CONNECTING
                    || item.status == status::VERIFYING
                {
                    ctx.request_repaint_after(Duration::from_millis(250));
                }
            });
        }
    }
}

fn centered_modal_window(title: &str, width: f32) -> egui::Window<'_> {
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .fade_in(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .default_width(width)
        .min_width(width)
        .max_width(width)
}

/// Hitung padding dekorasi jendela OS (border + title bar) dalam point logis.
pub fn viewport_chrome_pad(
    outer_rect: Option<egui::Rect>,
    inner_rect: Option<egui::Rect>,
) -> [f32; 2] {
    match (outer_rect, inner_rect) {
        (Some(outer), Some(inner))
            if outer.width() >= inner.width() && outer.height() >= inner.height() =>
        {
            [
                (outer.width() - inner.width()).clamp(0.0, 64.0),
                (outer.height() - inner.height()).clamp(0.0, 96.0),
            ]
        }
        _ => {
            if cfg!(target_os = "linux") {
                [0.0, 0.0]
            } else {
                [POPUP_CHROME_PAD_W, POPUP_CHROME_PAD_H]
            }
        }
    }
}

/// Pastikan child OS viewport (New Download / Progress / Completed) memakai ukuran `target_size`
/// dan terpusat di tengah area kerja monitor setelah WM/XWayland selesai memetakan dekorasi.
fn enforce_child_viewport_size_and_center(
    ctx: &egui::Context,
    bridge: &Arc<Mutex<PopupBridge>>,
    vp_id: egui::ViewportId,
    target_size: [f32; 2],
    resizable: bool,
) {
    let pointer_down = ctx.input(|i| i.pointer.any_down());
    let mut guard = bridge.lock().unwrap();
    let entry = guard
        .viewport_settle
        .entry(vp_id)
        .or_insert(ViewportSettle {
            frames: 0,
            center_ok_streak: 0,
            last_target_size: target_size,
            created_at: Instant::now(),
        });
    if (entry.last_target_size[0] - target_size[0]).abs() > 1.0
        || (entry.last_target_size[1] - target_size[1]).abs() > 1.0
    {
        entry.frames = 0;
        entry.center_ok_streak = 0;
        entry.last_target_size = target_size;
        entry.created_at = Instant::now();
    }
    if pointer_down {
        entry.center_ok_streak = 3;
        entry.frames = entry.frames.max(36);
        return;
    }

    let inner_rect = ctx.input(|i| i.viewport().inner_rect);
    let outer_rect = ctx.input(|i| i.viewport().outer_rect);
    let size_ok = inner_rect.is_some_and(|r| {
        (r.width() - target_size[0]).abs() <= 2.0 && (r.height() - target_size[1]).abs() <= 2.0
    });
    let need_resize = !size_ok && (!resizable || entry.frames < 8);
    let elapsed = entry.created_at.elapsed();
    let within_settle_window =
        entry.frames < 36 || elapsed < Duration::from_millis(600);
    let need_center =
        (size_ok || entry.frames >= 2) && entry.center_ok_streak < 3 && within_settle_window;
    let can_confirm_streak =
        elapsed >= Duration::from_millis(180) && entry.frames >= 5;
    entry.frames = entry.frames.saturating_add(1);
    drop(guard);

    if need_resize {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
            target_size[0],
            target_size[1],
        )));
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    if need_center {
        let chrome_pad = viewport_chrome_pad(outer_rect, inner_rect);
        let work = monitor_work_area_points(ctx, true, None);
        let target = centered_popup_position_with_chrome(work, target_size, chrome_pad, None);
        let close_enough = outer_rect
            .is_some_and(|r| (r.min.x - target.x).abs() <= 2.0 && (r.min.y - target.y).abs() <= 2.0);
        if close_enough {
            if can_confirm_streak {
                let mut guard = bridge.lock().unwrap();
                if let Some(st) = guard.viewport_settle.get_mut(&vp_id) {
                    st.center_ok_streak = st.center_ok_streak.saturating_add(1);
                }
            }
            if within_settle_window {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        } else {
            let mut guard = bridge.lock().unwrap();
            if let Some(st) = guard.viewport_settle.get_mut(&vp_id) {
                st.center_ok_streak = 0;
            }
            drop(guard);
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(target));
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }
}

/// Perkiraan tambahan lebar/tinggi frame dekorasi OS Windows (border + title bar) dalam point logis.
const POPUP_CHROME_PAD_W: f32 = 16.0;
const POPUP_CHROME_PAD_H: f32 = 38.0;
const POPUP_WORK_MARGIN: f32 = 8.0;

/// Hitung posisi pojok kiri-atas jendela (`ViewportBuilder::with_position`) dengan padding dekorasi
/// eksplisit `chrome_pad` agar jendela berpusat pada `anchor_center` (atau tengah `work_area`).
pub fn centered_popup_position_with_chrome(
    work_area: egui::Rect,
    inner_size: [f32; 2],
    chrome_pad: [f32; 2],
    anchor_center: Option<egui::Pos2>,
) -> egui::Pos2 {
    let outer_w = (inner_size[0] + chrome_pad[0]).max(1.0);
    let outer_h = (inner_size[1] + chrome_pad[1]).max(1.0);
    let target_center = anchor_center.unwrap_or_else(|| work_area.center());
    let raw_x = target_center.x - outer_w * 0.5;
    let raw_y = target_center.y - outer_h * 0.5;
    let min_x = work_area.min.x + POPUP_WORK_MARGIN;
    let min_y = work_area.min.y + POPUP_WORK_MARGIN;
    let max_x = (work_area.max.x - outer_w - POPUP_WORK_MARGIN).max(min_x);
    let max_y = (work_area.max.y - outer_h - POPUP_WORK_MARGIN).max(min_y);
    egui::pos2(raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
}

/// Hitung posisi pojok kiri-atas jendela (`ViewportBuilder::with_position`) dalam koordinat point
/// logis agar jendela berpusat pada `anchor_center` (atau tengah `work_area` bila `None`),
/// dan tetap berada di dalam area kerja monitor agar tidak terpotong tepi layar/taskbar.
pub fn centered_popup_position(
    work_area: egui::Rect,
    inner_size: [f32; 2],
    anchor_center: Option<egui::Pos2>,
) -> egui::Pos2 {
    centered_popup_position_with_chrome(
        work_area,
        inner_size,
        [POPUP_CHROME_PAD_W, POPUP_CHROME_PAD_H],
        anchor_center,
    )
}

/// Urai properti X11 `_NET_WORKAREA` (`[x, y, width, height, ...]`) ke tuple `(x, y, w, h)` dalam piksel.
pub fn parse_x11_work_area(cardinals: &[u32]) -> Option<(f32, f32, f32, f32)> {
    if cardinals.len() < 4 {
        return None;
    }
    let w = cardinals[2];
    let h = cardinals[3];
    if w == 0 || h == 0 {
        return None;
    }
    Some((cardinals[0] as f32, cardinals[1] as f32, w as f32, h as f32))
}

#[cfg(target_os = "linux")]
type WorkAreaCache = Mutex<Option<(Instant, (f32, f32, f32, f32))>>;

#[cfg(target_os = "linux")]
fn linux_x11_work_area_px() -> Option<(f32, f32, f32, f32)> {
    static CACHE: std::sync::OnceLock<WorkAreaCache> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((at, rect)) = *guard {
            if at.elapsed() < Duration::from_secs(2) {
                return Some(rect);
            }
        }
    }

    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let screen = conn.setup().roots.get(screen_num)?;
    let fallback = (
        0.0,
        0.0,
        screen.width_in_pixels as f32,
        screen.height_in_pixels as f32,
    );
    let rect = (|| -> Option<(f32, f32, f32, f32)> {
        let atom = conn
            .intern_atom(true, b"_NET_WORKAREA")
            .ok()?
            .reply()
            .ok()?
            .atom;
        if atom == x11rb::NONE {
            return None;
        }
        let prop = conn
            .get_property(false, screen.root, atom, AtomEnum::CARDINAL, 0, 16)
            .ok()?
            .reply()
            .ok()?;
        let vals: Vec<u32> = prop.value32()?.collect();
        parse_x11_work_area(&vals)
    })()
    .unwrap_or(fallback);

    if rect.2 > 0.0 && rect.3 > 0.0 {
        if let Ok(mut guard) = cache.lock() {
            *guard = Some((Instant::now(), rect));
        }
        Some(rect)
    } else {
        None
    }
}

fn effective_pixels_per_point(ctx: &egui::Context) -> f32 {
    let zoom = ctx.zoom_factor().max(0.1);
    if let Some(native) = ctx.input(|i| i.viewport().native_pixels_per_point) {
        if native > 0.1 {
            return native * zoom;
        }
    }
    #[cfg(windows)]
    if let Some(sys_scale) = win32_system_scale_factor() {
        return sys_scale * zoom;
    }
    ctx.pixels_per_point().max(1.0)
}

#[cfg(windows)]
fn win32_system_scale_factor() -> Option<f32> {
    use windows::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, LOGPIXELSX};
    unsafe {
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let dpi = GetDeviceCaps(Some(hdc), LOGPIXELSX);
        let _ = ReleaseDC(None, hdc);
        if dpi > 0 {
            Some((dpi as f32 / 96.0).max(0.5))
        } else {
            None
        }
    }
}

/// Ambil persegi area kerja monitor aktif dalam koordinat point logis egui (bebas dari taskbar,
/// dan tetap akurat meskipun jendela utama tersembunyi di system tray `--tray`).
pub fn monitor_work_area_points(
    ctx: &egui::Context,
    root_visible: bool,
    anchor_pt: Option<egui::Pos2>,
) -> egui::Rect {
    let ppp = effective_pixels_per_point(ctx);
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
            MONITOR_DEFAULTTOPRIMARY,
        };

        let target_pt = anchor_pt.or_else(|| {
            if root_visible {
                ctx.input(|i| i.viewport().outer_rect).map(|r| r.center())
            } else {
                None
            }
        });
        let hmon = unsafe {
            if let Some(pt) = target_pt {
                MonitorFromPoint(
                    POINT {
                        x: (pt.x * ppp).round() as i32,
                        y: (pt.y * ppp).round() as i32,
                    },
                    MONITOR_DEFAULTTONEAREST,
                )
            } else {
                MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
            }
        };
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() } {
            let w = mi.rcWork;
            if w.right > w.left && w.bottom > w.top {
                return egui::Rect::from_min_max(
                    egui::pos2(w.left as f32 / ppp, w.top as f32 / ppp),
                    egui::pos2(w.right as f32 / ppp, w.bottom as f32 / ppp),
                );
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some((wx, wy, ww, wh)) = linux_x11_work_area_px() {
            let x11_rect = egui::Rect::from_min_size(
                egui::pos2(wx / ppp, wy / ppp),
                egui::vec2(ww / ppp, wh / ppp),
            );
            if let Some(mon_sz) = ctx.input(|i| i.viewport().monitor_size) {
                if mon_sz.x > 0.0 && mon_sz.y > 0.0 && x11_rect.width() > mon_sz.x + 32.0 {
                    let top_inset = x11_rect.min.y.clamp(0.0, 64.0);
                    return egui::Rect::from_min_size(
                        egui::pos2(0.0, top_inset),
                        egui::vec2(mon_sz.x, (mon_sz.y - top_inset).max(100.0)),
                    );
                }
            }
            return x11_rect;
        }
    }
    let _ = (root_visible, anchor_pt, ppp);
    if let Some(sz) = ctx.input(|i| i.viewport().monitor_size) {
        if sz.x > 0.0 && sz.y > 0.0 {
            return egui::Rect::from_min_size(egui::Pos2::ZERO, sz);
        }
    }
    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0))
}

/// Status yang dihitung "berjalan" — sama dengan `activeCount` C# (`MainForm.cs:1087`),
/// termasuk fase `Verifying` agar tray/footer tidak tampak berhenti di 100%.
fn is_running(item: &DownloadItem) -> bool {
    item.status == status::DOWNLOADING
        || item.status == status::CONNECTING
        || item.status == status::VERIFYING
}

/// Hitung jumlah item per kategori/status untuk badge angka di sidebar.
fn category_count(items: &[DownloadItem], category: &str) -> usize {
    match category {
        "All Downloads" => items.len(),
        "Finished" => items
            .iter()
            .filter(|it| it.status == status::COMPLETED)
            .count(),
        "Unfinished" => items
            .iter()
            .filter(|it| it.status != status::COMPLETED)
            .count(),
        _ => items
            .iter()
            .filter(|it| it.category.eq_ignore_ascii_case(category))
            .count(),
    }
}

/// Pil utilitas berlebar proporsional di kanan header/toolbar (Theme & Chrome Extension).
fn header_pill_button_tinted(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    icon_name: &str,
    icon_color: egui::Color32,
    label: &str,
    height: f32,
) -> egui::Response {
    let font_id = egui::FontId::proportional(11.5);
    let temp_galley = ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), font_id, p.text_primary));
    let pad_l = 12.0;
    let icon_sz = 13.0;
    let gap = 6.0;
    let pad_r = 12.0;
    let w = (pad_l + icon_sz + gap + temp_galley.size().x + pad_r).ceil();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, height), egui::Sense::click());
    let hovered = resp.hovered();
    let painter = ui.painter();
    let radius = height * 0.5;

    painter.rect_filled(
        rect,
        radius,
        if hovered { p.hover_wash } else { p.bg_surface },
    );
    painter.rect_stroke(
        rect,
        radius,
        egui::Stroke::new(1.0, if hovered { p.border_strong } else { p.border_subtle }),
        egui::StrokeKind::Inside,
    );

    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.min.x + pad_l + icon_sz * 0.5, rect.center().y),
        egui::vec2(icon_sz, icon_sz),
    );
    icons::draw_icon(painter, icon_rect, icon_name, icon_color);
    let text_pos = egui::pos2(
        rect.min.x + pad_l + icon_sz + gap,
        rect.center().y - temp_galley.size().y * 0.5,
    );
    let text_col = if hovered {
        p.text_primary
    } else {
        p.text_secondary
    };
    painter.galley(text_pos, temp_galley, text_col);
    resp
}

/// Pil dropdown Speed Limit di kanan bilah header (tinggi 28px seragam dengan Search & Theme).
fn header_speed_pill_button(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    label: &str,
    active_limit: bool,
) -> egui::Response {
    let font_id = egui::FontId::proportional(11.5);
    let temp_color = if active_limit {
        p.text_primary
    } else {
        p.text_secondary
    };
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), font_id, temp_color));
    let w = (11.0 + 13.0 + 6.0 + galley.size().x + 6.0 + 9.0 + 11.0).ceil();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 28.0), egui::Sense::click());
    let hovered = resp.hovered();
    let painter = ui.painter();

    painter.rect_filled(
        rect,
        14.0,
        if hovered { p.hover_wash } else { p.bg_surface },
    );
    painter.rect_stroke(
        rect,
        14.0,
        egui::Stroke::new(
            1.0,
            if hovered {
                p.border_strong
            } else if active_limit {
                p.accent_primary
            } else {
                p.border_subtle
            },
        ),
        egui::StrokeKind::Inside,
    );

    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.min.x + 11.0 + 6.5, rect.center().y),
        egui::vec2(13.0, 13.0),
    );
    icons::draw_icon(
        painter,
        icon_rect,
        "speed",
        if hovered || active_limit {
            p.accent_on_surface
        } else {
            p.accent_cyan
        },
    );

    let text_pos = egui::pos2(
        rect.min.x + 11.0 + 13.0 + 6.0,
        rect.center().y - galley.size().y * 0.5,
    );
    let final_color = if hovered || active_limit {
        p.text_primary
    } else {
        p.text_secondary
    };
    painter.galley(text_pos, galley, final_color);

    let chev_rect = egui::Rect::from_center_size(
        egui::pos2(rect.max.x - 11.0 - 4.5, rect.center().y + 0.5),
        egui::vec2(9.0, 9.0),
    );
    icons::draw_icon(
        painter,
        chev_rect,
        "chevron_down",
        if hovered { p.text_primary } else { p.text_muted },
    );
    resp
}

/// Brand emblem logo resmi Hyperfetch di kiri header (identik dengan ikon tray/window/installer,
/// sambil tetap menjaga piksel `(5, 5)` sebagai `bg_canvas` polos).
fn draw_header_brand(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    emblem_tex: Option<&egui::TextureHandle>,
) {
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        if let Some(tex) = emblem_tex {
            ui.image((tex.id(), egui::vec2(24.0, 24.0)));
        } else {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::hover());
            icons::draw_icon(ui.painter(), rect.shrink(2.0), "arrow_down", p.accent_cyan);
        }
        ui.label(
            egui::RichText::new("Hyperfetch")
                .size(14.0)
                .color(p.text_primary)
                .strong(),
        );
    });
}

/// Temukan direktori aplikasi & folder `extension\` unpacked untuk panduan Chrome Extension.
fn resolve_extension_dirs() -> (std::path::PathBuf, std::path::PathBuf, bool) {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let mut candidates = Vec::new();
    if let Some(ref d) = exe_dir {
        candidates.push(d.clone());
    }
    let app_dir = crate::storage::StorageManager::base_app_dir();
    if !candidates.contains(&app_dir) {
        candidates.push(app_dir.clone());
    }
    if cfg!(windows) {
        if let Some(la) = std::env::var_os("LOCALAPPDATA") {
            let std_dir = std::path::PathBuf::from(la).join("HyperFetch");
            if !candidates.contains(&std_dir) {
                candidates.push(std_dir);
            }
        }
    } else {
        for sys in [
            "/usr/share/hyperfetch",
            "/usr/local/share/hyperfetch",
        ] {
            let sys_dir = std::path::PathBuf::from(sys);
            if !candidates.contains(&sys_dir) {
                candidates.push(sys_dir);
            }
        }
    }

    for dir in &candidates {
        let ext = dir.join("extension");
        if ext.join("manifest.json").is_file() {
            return (dir.clone(), ext, true);
        }
    }

    let fallback = exe_dir.unwrap_or(app_dir);
    let ext = fallback.join("extension");
    (fallback, ext, false)
}

/// Satu baris kategori/status di sidebar kiri (pil terpilih + bar aksen kiri 3px +
/// chevron opsional + ikon vektor + label + hitungan kanan).
/// Mengembalikan `(row_clicked, chevron_clicked)`.
fn draw_rail_row(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    category: &str,
    count: usize,
    selected: bool,
    indented: bool,
    chevron_icon: Option<&str>,
) -> (bool, bool) {
    let w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 26.0), egui::Sense::click());
    let hovered = resp.hovered();
    let painter = ui.painter();

    if selected {
        painter.rect_filled(rect, 7.0, p.bg_selected);
        let accent = egui::Rect::from_min_size(
            egui::pos2(rect.min.x + 2.0, rect.min.y + 5.0),
            egui::vec2(3.0, rect.height() - 10.0),
        );
        painter.rect_filled(accent, 1.5, p.accent_primary);
    } else if hovered {
        painter.rect_filled(rect, 7.0, p.hover_wash);
    }

    let chev_hit_max_x = rect.min.x + 22.0;

    if let Some(chev) = chevron_icon {
        let chev_rect = egui::Rect::from_center_size(
            egui::pos2(rect.min.x + 12.0, rect.center().y),
            egui::vec2(10.0, 10.0),
        );
        icons::draw_icon(painter, chev_rect, chev, p.text_muted);
    }

    let (icon_name, tint) = icons::category_icon_and_tint(category, p);
    let icon_x = if chevron_icon.is_some() {
        rect.min.x + 27.0
    } else if indented {
        rect.min.x + 31.0
    } else {
        rect.min.x + 17.0
    };
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(icon_x, rect.center().y),
        egui::vec2(14.0, 14.0),
    );
    icons::draw_icon(painter, icon_rect, icon_name, tint);

    painter.text(
        egui::pos2(icon_x + 13.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        category,
        egui::FontId::proportional(12.0),
        if selected || hovered || !indented {
            p.text_primary
        } else {
            p.text_secondary
        },
    );

    painter.text(
        egui::pos2(rect.max.x - 10.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        count.to_string(),
        egui::FontId::proportional(11.0),
        if selected {
            p.accent_on_surface
        } else {
            p.text_muted
        },
    );

    if resp.clicked() {
        let chev_clicked = chevron_icon.is_some()
            && resp
                .interact_pointer_pos()
                .is_some_and(|pos| pos.x <= chev_hit_max_x);
        (!chev_clicked, chev_clicked)
    } else {
        (false, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolvers::ResolvedFile;

    fn make_test_app(tag: &str) -> (HyperFetchApp, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "hyperfetch_app_modal_test_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = AppConfig {
            base_download_dir: dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir.clone()));
        (HyperFetchApp::new(mgr, cfg, false, None), dir)
    }

    fn run_dialogs_bounds(
        ctx: &egui::Context,
        app: &mut HyperFetchApp,
        w: f32,
        h: f32,
    ) -> (egui::Rect, egui::Rect) {
        theme::apply_egui_visuals(ctx);
        let p = *theme::palette();
        let mut bounds = egui::Rect::NOTHING;
        let mut content_max = egui::Rect::NOTHING;
        for _ in 0..3 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w, h),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                app.draw_dialogs(ui, &p);
            });
            bounds = ctx.memory(|m| {
                m.areas()
                    .visible_layer_ids()
                    .into_iter()
                    .filter(|l| l.order == egui::Order::Middle)
                    .filter_map(|l| m.area_rect(l.id))
                    .next()
                    .unwrap_or(egui::Rect::NOTHING)
            });
            content_max = out
                .shapes
                .iter()
                .map(|s| s.shape.visual_bounding_rect())
                .fold(egui::Rect::NOTHING, |acc, r| acc.union(r));
            out.textures_delta.clear();
        }
        (bounds, content_max)
    }

    fn reset_modals(app: &mut HyperFetchApp) {
        app.shell.add_url_dialog = false;
        app.shell.options_dialog = false;
        app.shell.custom_speed_dialog = false;
        app.shell.extension_dialog = false;
        app.batch_form = None;
        app.refresh_form = None;
        app.properties_form = None;
        app.delete_confirm = None;
        app.multi_file_picker = None;
        app.countdown_dialog = None;
    }

    #[test]
    fn in_app_modals_stay_centered_on_window_and_resize() {
        let (mut app, dir) = make_test_app("modals_centered");
        let sha = "a".repeat(64);
        type ModalOpenFn = Box<dyn Fn(&mut HyperFetchApp)>;
        let cases: Vec<(&str, ModalOpenFn)> = vec![
            (
                "Add URL Download",
                Box::new(|a| a.shell.add_url_dialog = true),
            ),
            ("Settings", Box::new(|a| a.shell.options_dialog = true)),
            (
                "Batch Add URLs",
                Box::new(|a| {
                    a.batch_form = Some(dialogs::BatchUrlForm::from_config(&a.config));
                }),
            ),
            (
                "Refresh Download Address",
                Box::new(|a| {
                    a.refresh_form = Some(dialogs::RefreshUrlForm {
                        item_id: "id1".into(),
                        file_name: "VeryLongFileName_ForTestingRefreshDialog.zip".into(),
                        downloaded_bytes: 1024 * 1024,
                        new_url: "https://example.com/file.zip".into(),
                        new_referer: String::new(),
                        new_cookies: String::new(),
                    });
                }),
            ),
            (
                "Download Properties",
                Box::new({
                    let sha = sha.clone();
                    move |a| {
                        a.properties_form = Some(dialogs::PropertiesForm {
                            item_id: "id1".into(),
                            file_name: "VeryLongArchiveName_v2.0_Final.tar.gz".into(),
                            url: "https://example.com/very/long/path/archive.tar.gz".into(),
                            save_path: "/home/hermes/Downloads/HyperFetch/Compressed/archive.tar.gz"
                                .into(),
                            expected_hash: format!("sha256:{sha}"),
                            sha256_hash: sha.clone(),
                            priority: 5,
                            speed_limit_kbps: 2048,
                        });
                    }
                }),
            ),
            (
                "Confirm Remove",
                Box::new(|a| {
                    a.delete_confirm = Some(dialogs::DeleteConfirmState {
                        item_ids: vec!["id1".into()],
                        summary_name: "VeryLongFileName_Selected_For_Removal.iso".into(),
                        delete_files: false,
                    });
                }),
            ),
            (
                "Select Files to Download",
                Box::new(|a| {
                    a.multi_file_picker = Some(dialogs::MultiFilePickerForm::new(
                        "Gofile",
                        "Folder Title",
                        "https://gofile.io/d/abc",
                        vec![
                            ResolvedFile {
                                name: "part1.zip".into(),
                                relative_path: String::new(),
                                size: 1024,
                                direct_url: "https://cdn.example/part1.zip".into(),
                                expected_hash: None,
                                headers: Vec::new(),
                            },
                            ResolvedFile {
                                name: "part2.zip".into(),
                                relative_path: String::new(),
                                size: 2048,
                                direct_url: "https://cdn.example/part2.zip".into(),
                                expected_hash: None,
                                headers: Vec::new(),
                            },
                        ],
                        8,
                    ));
                }),
            ),
            (
                "Post-Download Action",
                Box::new(|a| {
                    a.countdown_dialog = Some(dialogs::CountdownDialogState {
                        countdown: crate::postprocess::PostQueueCountdown::new(
                            "Sleep",
                            30,
                        ),
                    });
                }),
            ),
            (
                "Custom Speed Limit",
                Box::new(|a| {
                    a.shell.custom_speed_dialog = true;
                    a.custom_speed_input = "2048".into();
                }),
            ),
            (
                "Install Google Chrome Extension",
                Box::new(|a| a.shell.extension_dialog = true),
            ),
        ];

        for (name, open_fn) in &cases {
            let ctx = egui::Context::default();
            reset_modals(&mut app);
            open_fn(&mut app);

            let (rect1, _shapes1) = run_dialogs_bounds(&ctx, &mut app, 1180.0, 700.0);
            assert!(
                rect1.is_positive(),
                "{name}: modal rect harus valid di 1180x700"
            );
            assert!(
                (rect1.center().x - 590.0).abs() <= 2.0
                    && (rect1.center().y - 350.0).abs() <= 2.0,
                "{name}: modal harus di tengah 1180x700, dapat center {:?}",
                rect1.center()
            );
            assert!(
                rect1.min.x >= 0.0 && rect1.max.x <= 1180.0 && rect1.min.y >= 0.0 && rect1.max.y <= 700.0,
                "{name}: modal tidak boleh keluar layar 1180x700: {rect1:?}"
            );

            // Resize main window ke 1600x900 -> modal tetap otomatis di tengah layar baru.
            let (rect2, _) = run_dialogs_bounds(&ctx, &mut app, 1600.0, 900.0);
            assert!(
                (rect2.center().x - 800.0).abs() <= 2.0
                    && (rect2.center().y - 450.0).abs() <= 2.0,
                "{name}: modal harus ikut ke tengah 1600x900 setelah resize, dapat center {:?}",
                rect2.center()
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dashboard_footer_keeps_speed_label_visible_with_long_filename() {
        let (mut app, dir) = make_test_app("footer_long");
        let mut item = DownloadItem::new("https://example.com/long.zip");
        item.id = "long-1".into();
        item.file_name = format!("{}.zip", "VeryLongFileNameSegment_".repeat(7));
        item.status = status::DOWNLOADING.into();
        item.total_bytes = 2_000_000_000;
        item.downloaded_bytes = 500_000_000;
        item.speed_bps = 12.75 * 1024.0 * 1024.0;
        app = app.with_capture_items(vec![item], Some(0));

        let ctx = egui::Context::default();
        theme::apply_egui_visuals(&ctx);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(WINDOW_SIZE.0, WINDOW_SIZE.1),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_pass(raw, |ctx| app.update(ctx));
        let footer_top = WINDOW_SIZE.1 - FOOTER_HEIGHT;
        let footer_right_max = WINDOW_SIZE.0 - FOOTER_RIGHT_PAD;

        let mut has_right_speed_shape = false;
        for clipped in &out.shapes {
            let r = clipped.shape.visual_bounding_rect();
            if r.min.y >= footer_top && r.max.y <= WINDOW_SIZE.1 && r.width() > 2.0 && r.height() > 2.0
            {
                if r.min.x >= 1020.0 && r.max.x <= footer_right_max + 0.5 {
                    has_right_speed_shape = true;
                }
                assert!(
                    r.max.x <= WINDOW_SIZE.0 + 0.5,
                    "shape footer melewati tepi kanan window: {r:?}"
                );
            }
        }
        out.textures_delta.clear();
        assert!(
            has_right_speed_shape,
            "footer_label kanan tidak boleh tergeser keluar layar oleh nama file panjang"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_and_delete_modals_render_version_and_trash_icon() {
        let (mut app, dir) = make_test_app("modals_raster");
        app = app.with_capture_items(crate::gui::capture::sample_dashboard_items(), Some(0));
        theme::set_mode("Dark");

        let out_root = std::env::var_os("HYPERFETCH_MODAL_CAPTURE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.join("modal_pngs"));

        // 1) Settings modal showing `Hyperfetch v1.4.1` footer + 5 tabs
        let settings_png = out_root.join("hyperfetch_v141_settings_modal.png");
        app.shell.options_dialog = true;
        let ctx_settings = egui::Context::default();
        crate::gui::capture::render_pass_to_png(
            &ctx_settings,
            WINDOW_SIZE.0 as u32,
            WINDOW_SIZE.1 as u32,
            3,
            &settings_png,
            |ctx| app.update(ctx),
        )
        .expect("render settings modal PNG");
        assert!(settings_png.is_file());
        let (sw, sh) = crate::gui::capture::read_image_size(&settings_png).unwrap();
        assert_eq!((sw, sh), (WINDOW_SIZE.0 as u32, WINDOW_SIZE.1 as u32));

        // 2) Confirm Remove modal showing fixed trash-can icon on `Remove from List` button
        app.shell.options_dialog = false;
        app.header_emblem_tex = None;
        app.delete_confirm = Some(dialogs::DeleteConfirmState {
            item_ids: vec!["capture-dashboard-running".into()],
            summary_name: "sample-linux-distro-2026.iso".into(),
            delete_files: false,
        });
        let delete_png = out_root.join("hyperfetch_v141_delete_confirm_modal.png");
        let ctx_delete = egui::Context::default();
        crate::gui::capture::render_pass_to_png(
            &ctx_delete,
            WINDOW_SIZE.0 as u32,
            WINDOW_SIZE.1 as u32,
            3,
            &delete_png,
            |ctx| app.update(ctx),
        )
        .expect("render delete confirm modal PNG");
        assert!(delete_png.is_file());
        let (dw, dh) = crate::gui::capture::read_image_size(&delete_png).unwrap();
        assert_eq!((dw, dh), (WINDOW_SIZE.0 as u32, WINDOW_SIZE.1 as u32));

        let _ = std::fs::remove_dir_all(&dir);
    }
}