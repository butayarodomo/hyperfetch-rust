//! Dialog **Add URL** dan **Settings** — port `src/Dialogs.cs`.
//!
//! Sumber kebenaran (baca saja):
//! - `AddDownloadDialog` (`src/Dialogs.cs:8-225`): url di-trim, hanya string kosong yang
//!   ditolak (`:194-195`); `fileName`/`referer` di-trim dan kosong berarti tidak dikirim
//!   (`:198-203`); koneksi `NumericUpDown` 1..=32 (`:109-117`); `StartImmediately = true`
//!   di ctor (`:28`) dan diubah tombol `Add` (false) / `Download` (true) (`:192-209`).
//! - `OptionsDialog` (`src/Dialogs.cs:227-379`): Save menulis `BaseDownloadDir`,
//!   `DefaultConnections`, `CapturedExtensions`, `ExcludedHosts`, dua flag popup
//!   (`:352-360`), speed 0..=1_000_000 (`:272-281`), tema `"Light"`/`"Dark"` (`:361`).
//!   Cancel hanya menutup dialog — config tidak berubah (`:347-351`).
//!
//! Aturan murni (tanpa `egui`) dipisah dari fungsi gambar supaya bisa diuji headless di
//! `tests_rust/suite.rs` mod `gui_dialogs`. Hanya `draw_add_url`/`draw_options` menyentuh
//! `egui::Ui`; keduanya tidak menggambar window sendiri (pemanggil yang membungkus
//! `egui::Window`), jadi test tidak butuh GPU.

use url::Url;

use crate::app::manager::CaptureRequest;
use crate::batch::{parse_ef2_entries, parse_txt_urls, MAX_BATCH_URLS};
use crate::format::{
    category_of, extract_file_name_from_uri, format_bytes, format_mbps_value, kbps_to_mbps,
    mbps_to_kbps, parse_speed_limit_mbps_to_kbps, MAX_SPEED_LIMIT_KBPS, MAX_SPEED_LIMIT_MBPS,
};
use crate::models::{post_action, AppConfig, DownloadItem, HostRule};
use crate::proxy::try_validate_proxy_url;
use crate::resolvers::ResolvedFile;

use super::{icons, theme, widgets};

/// Batas koneksi per unduhan (`NumericUpDown.Minimum/Maximum`, `Dialogs.cs:111-112`).
pub const MIN_CONNECTIONS: i32 = 1;
/// Batas atas koneksi (`Dialogs.cs:112`).
pub const MAX_CONNECTIONS: i32 = 32;

/// Jepit koneksi ke `1..=32` (paritas `NumericUpDown`).
pub fn clamp_connections(value: i32) -> i32 {
    value.clamp(MIN_CONNECTIONS, MAX_CONNECTIONS)
}

/// Jepit speed limiter ke `0..=MAX_SPEED_LIMIT_KBPS` KB/s.
pub fn clamp_speed_limit_kbps(value: i32) -> i32 {
    value.clamp(0, MAX_SPEED_LIMIT_KBPS)
}

/// Jepit speed limiter ke `0.0..=MAX_SPEED_LIMIT_MBPS` Mbps.
pub fn clamp_speed_limit_mbps(value: f64) -> f64 {
    if !value.is_finite() || value <= 0.0 {
        0.0
    } else {
        value.min(MAX_SPEED_LIMIT_MBPS)
    }
}

/// Isi form Add URL — field widget persis `AddDownloadDialog`.
#[derive(Debug, Clone, PartialEq)]
pub struct AddUrlForm {
    pub url: String,
    /// Folder tujuan (read-only di C#, `Dialogs.cs:69-72`); disimpan untuk ditampilkan.
    pub folder: String,
    /// Nama file; kosong = biarkan engine menebak dari URL (`Dialogs.cs:198-203`).
    pub name: String,
    /// Header `Referer` opsional.
    pub referer: String,
    /// Hash checksum opsional (`sha256:...` atau hex).
    pub expected_hash: String,
    /// Prioritas antrean (-10..=10, lebih tinggi diprioritaskan).
    pub priority: i32,
    /// Batas kecepatan per item dalam Mbps (`0` = ikuti limiter global/host).
    pub speed_limit_mbps: f64,
    pub connections: i32,
    pub start_immediately: bool,
}

impl Default for AddUrlForm {
    fn default() -> Self {
        let cfg = AppConfig::default();
        Self::from_config(&cfg)
    }
}

impl AddUrlForm {
    /// Form dengan folder + `DefaultConnections` dari config aktif
    /// (paritas `new AddDownloadDialog(_config.DefaultConnections, _config.BaseDownloadDir)`).
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            url: String::new(),
            folder: cfg.base_download_dir.clone(),
            name: String::new(),
            referer: String::new(),
            expected_hash: String::new(),
            priority: 0,
            speed_limit_mbps: 0.0,
            connections: clamp_connections(cfg.default_connections),
            // C# ctor: `StartImmediately = true` (`Dialogs.cs:28`).
            start_immediately: true,
        }
    }
}

/// Hasil sah dialog Add URL — yang diteruskan ke `EnqueueCapturedDownload`.
#[derive(Debug, Clone, PartialEq)]
pub struct AddUrlResult {
    pub url: String,
    pub file_name: Option<String>,
    pub referer: Option<String>,
    pub expected_hash: Option<String>,
    pub priority: i32,
    pub speed_limit_kbps: i32,
    pub connections: i32,
    pub start_immediately: bool,
}

/// Status tombol dialog (primary = Add/Download/Save, cancel = Cancel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DialogButtons {
    pub primary: bool,
    pub cancel: bool,
}

fn trimmed_opt(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Validasi + normalisasi form Add URL.
///
/// `Err` hanya bila url kosong/whitespace — paritas `Dialogs.cs:194-195`; dialog C#
/// **tidak** memeriksa skema (`ftp://…` atau teks acak tetap lolos dialog, kegagalan
/// baru muncul saat engine mengambil URL). Pesan `Err` tidak ada di C# (dialog diam
/// saja); port memakai pesan pendek untuk ditampilkan di UI.
pub fn add_url_result(form: &AddUrlForm) -> Result<AddUrlResult, String> {
    let url = form.url.trim();
    if url.is_empty() {
        return Err("Enter a download URL".to_string());
    }
    Ok(AddUrlResult {
        url: url.to_string(),
        file_name: trimmed_opt(&form.name),
        referer: trimmed_opt(&form.referer),
        expected_hash: trimmed_opt(&form.expected_hash),
        priority: form.priority.clamp(-10, 10),
        speed_limit_kbps: mbps_to_kbps(clamp_speed_limit_mbps(form.speed_limit_mbps)),
        connections: clamp_connections(form.connections),
        start_immediately: form.start_immediately,
    })
}

/// Tombol `Add`/`Download` aktif hanya bila url berisi; `Cancel` selalu aktif.
pub fn add_url_buttons(form: &AddUrlForm) -> DialogButtons {
    DialogButtons {
        primary: !form.url.trim().is_empty(),
        cancel: true,
    }
}

/// Lima tab Settings v1.4.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    NetworkProxy,
    QueueSchedule,
    BrowserFilters,
    Automation,
}

/// Daftar tab Settings terurut untuk UI dan test.
pub const SETTINGS_TABS: [(SettingsTab, &str); 5] = [
    (SettingsTab::General, "General"),
    (SettingsTab::NetworkProxy, "Network & Proxy"),
    (SettingsTab::QueueSchedule, "Queue & Schedule"),
    (SettingsTab::BrowserFilters, "Browser & Filters"),
    (SettingsTab::Automation, "Automation"),
];

/// Isi form Settings v1.4.0 dengan 5 tab lengkap.
#[derive(Debug, Clone, PartialEq)]
pub struct OptionsForm {
    pub active_tab: SettingsTab,
    pub download_dir: String,
    pub connections: i32,
    pub speed_limit_mbps: f64,
    pub light_theme: bool,
    pub captured_types: String,
    pub excluded_sites: String,
    pub open_progress_on_capture: bool,
    pub show_completion_popup: bool,
    pub max_concurrent_downloads: i32,
    pub use_temp_part_file: bool,
    pub proxy_url: String,
    pub proxy_error: Option<String>,
    pub use_system_proxy: bool,
    pub host_rules_text: String,
    pub schedule_enabled: bool,
    pub schedule_start_hour: u8,
    pub schedule_end_hour: u8,
    pub schedule_speed_limit_mbps: f64,
    pub auto_resume_on_network_restore: bool,
    pub auto_extract_archives: bool,
    pub scan_with_defender: bool,
    pub post_queue_action: String,
    pub clipboard_monitor: bool,
    pub yt_dlp_fallback: bool,
    pub check_updates_on_startup: bool,
    pub ask_before_capture: bool,
}

fn format_host_rules(rules: &[HostRule]) -> String {
    rules
        .iter()
        .map(|r| {
            format!(
                "{} | {} | {} | {} | {}",
                r.host_pattern,
                if r.max_connections > 0 {
                    r.max_connections.to_string()
                } else {
                    String::new()
                },
                if r.speed_limit_kbps > 0 {
                    format_mbps_value(kbps_to_mbps(r.speed_limit_kbps))
                } else {
                    String::new()
                },
                r.auth_header.as_deref().unwrap_or(""),
                r.proxy_url.as_deref().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_host_rules(raw: &str) -> Vec<HostRule> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('|').map(str::trim).collect();
        let pat = parts.first().copied().unwrap_or("");
        if pat.is_empty() {
            continue;
        }
        let max_conns = parts
            .get(1)
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|&v| v > 0)
            .map(clamp_connections)
            .unwrap_or(0);
        let speed = parts
            .get(2)
            .and_then(|s| parse_speed_limit_mbps_to_kbps(s).ok())
            .map(clamp_speed_limit_kbps)
            .unwrap_or(0);
        let auth = parts
            .get(3)
            .copied()
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let proxy = parts
            .get(4)
            .copied()
            .filter(|s| !s.is_empty())
            .and_then(|s| try_validate_proxy_url(s).ok().flatten());
        out.push(HostRule {
            host_pattern: pat.to_string(),
            max_connections: max_conns,
            speed_limit_kbps: speed,
            auth_header: auth,
            proxy_url: proxy,
        });
    }
    out
}

/// Baca config ke form Settings 5-tab.
pub fn options_from_config(cfg: &AppConfig) -> OptionsForm {
    OptionsForm {
        active_tab: SettingsTab::General,
        download_dir: cfg.base_download_dir.clone(),
        connections: clamp_connections(cfg.default_connections),
        speed_limit_mbps: clamp_speed_limit_mbps(kbps_to_mbps(cfg.speed_limit_kbps)),
        light_theme: theme::mode_is_light(&cfg.theme_mode),
        captured_types: cfg.captured_extensions.clone(),
        excluded_sites: cfg.excluded_hosts.clone().unwrap_or_default(),
        open_progress_on_capture: cfg.show_progress_dialog_on_capture,
        show_completion_popup: cfg.show_completion_popup,
        max_concurrent_downloads: cfg.max_concurrent_downloads.clamp(1, 16),
        use_temp_part_file: cfg.use_temp_part_file,
        proxy_url: cfg.proxy_url.clone().unwrap_or_default(),
        proxy_error: None,
        use_system_proxy: cfg.use_system_proxy,
        host_rules_text: format_host_rules(&cfg.host_rules),
        schedule_enabled: cfg.schedule_enabled,
        schedule_start_hour: cfg.schedule_start_hour.rem_euclid(24) as u8,
        schedule_end_hour: cfg.schedule_end_hour.rem_euclid(24) as u8,
        schedule_speed_limit_mbps: clamp_speed_limit_mbps(kbps_to_mbps(
            cfg.schedule_speed_limit_kbps,
        )),
        auto_resume_on_network_restore: cfg.auto_resume_on_network_restore,
        auto_extract_archives: cfg.auto_extract_archives,
        scan_with_defender: cfg.scan_with_defender,
        post_queue_action: if cfg.post_queue_action.trim().is_empty() {
            post_action::NONE.to_string()
        } else {
            cfg.post_queue_action.clone()
        },
        clipboard_monitor: cfg.clipboard_monitor,
        yt_dlp_fallback: cfg.yt_dlp_fallback,
        check_updates_on_startup: cfg.check_updates_on_startup,
        ask_before_capture: cfg.ask_before_capture,
    }
}

/// Tulis form ke salinan config (`btnSave`).
pub fn config_from_options(cfg: &AppConfig, form: &OptionsForm) -> AppConfig {
    let mut out = cfg.clone();
    out.base_download_dir = form.download_dir.trim().to_string();
    out.default_connections = clamp_connections(form.connections);
    out.speed_limit_kbps = mbps_to_kbps(clamp_speed_limit_mbps(form.speed_limit_mbps));
    out.captured_extensions = form.captured_types.trim().to_string();
    out.excluded_hosts = trimmed_opt(&form.excluded_sites);
    out.show_progress_dialog_on_capture = form.open_progress_on_capture;
    out.show_completion_popup = form.show_completion_popup;
    out.theme_mode = if form.light_theme { "Light" } else { "Dark" }.to_string();
    out.max_concurrent_downloads = form.max_concurrent_downloads.clamp(1, 16);
    out.use_temp_part_file = form.use_temp_part_file;
    out.proxy_url = try_validate_proxy_url(&form.proxy_url).ok().flatten();
    out.use_system_proxy = form.use_system_proxy;
    out.host_rules = parse_host_rules(&form.host_rules_text);
    out.schedule_enabled = form.schedule_enabled;
    out.schedule_start_hour = (form.schedule_start_hour % 24) as i32;
    out.schedule_end_hour = (form.schedule_end_hour % 24) as i32;
    out.schedule_speed_limit_kbps =
        mbps_to_kbps(clamp_speed_limit_mbps(form.schedule_speed_limit_mbps));
    out.auto_resume_on_network_restore = form.auto_resume_on_network_restore;
    out.auto_extract_archives = form.auto_extract_archives;
    out.scan_with_defender = form.scan_with_defender;
    out.post_queue_action = form.post_queue_action.clone();
    out.clipboard_monitor = form.clipboard_monitor;
    out.yt_dlp_fallback = form.yt_dlp_fallback;
    out.check_updates_on_startup = form.check_updates_on_startup;
    out.ask_before_capture = form.ask_before_capture;
    out
}

/// Tombol Settings (`Save`/`Cancel`) tidak punya syarat validasi — selalu aktif.
pub fn options_buttons() -> DialogButtons {
    DialogButtons {
        primary: true,
        cancel: true,
    }
}

/// Aksi dari dialog Add URL setelah satu frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddUrlAction {
    None,
    /// `start_now = false` untuk tombol `Add`, `true` untuk `Download`
    /// (`Dialogs.cs:192-209`).
    Submit { start_now: bool },
    Cancel,
}

/// Aksi dari dialog Settings setelah satu frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionsAction {
    None,
    Save,
    Cancel,
}

/// Tombol aksi bergaya `CreateRoundedActionButton` memakai token `widgets`.
fn action_button(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    icon_name: Option<&str>,
    label: &str,
    kind: widgets::ButtonKind,
    enabled: bool,
    min_width: f32,
) -> bool {
    widgets::action_pill_button(
        ui,
        p,
        icon_name,
        label,
        kind,
        enabled,
        egui::vec2(min_width, 34.0),
    )
    .clicked()
}

/// Isi form popup konfirmasi "New Download" ketika Chrome / native host menangkap URL.
#[derive(Debug, Clone)]
pub struct CaptureConfirmForm {
    pub request: CaptureRequest,
    pub url: String,
    pub folder: String,
    pub name: String,
    pub referer: String,
    pub expected_hash: String,
    pub connections: i32,
    pub auto_start_next_time: bool,
}

impl CaptureConfirmForm {
    /// Bangun form popup konfirmasi dari payload capture + config aktif.
    pub fn from_capture(req: CaptureRequest, cfg: &AppConfig) -> Self {
        let detected_name = req
            .file_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                Url::parse(req.url.trim())
                    .ok()
                    .map(|u| extract_file_name_from_uri(&u))
            })
            .unwrap_or_default();
        let expected_hash = req.hash.clone().unwrap_or_default();
        Self {
            url: req.url.clone(),
            folder: cfg.base_download_dir.clone(),
            name: detected_name,
            referer: req.referer.clone().unwrap_or_default(),
            expected_hash,
            connections: clamp_connections(cfg.default_connections),
            auto_start_next_time: false,
            request: req,
        }
    }

    /// Terapkan suntingan user ke salinan [`CaptureRequest`] tanpa menghilangkan cookie/header/hash asli.
    pub fn into_request(&self) -> CaptureRequest {
        let mut req = self.request.clone();
        req.url = self.url.trim().to_string();
        req.file_name = trimmed_opt(&self.name);
        req.referer = trimmed_opt(&self.referer);
        req.hash = trimmed_opt(&self.expected_hash);
        req
    }
}

/// Aksi dari popup konfirmasi capture "New Download".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureConfirmAction {
    None,
    DownloadNow,
    AddToQueue,
    Cancel,
}

/// Gambar popup konfirmasi capture ("New Download").
pub fn draw_capture_confirm(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    form: &mut CaptureConfirmForm,
) -> CaptureConfirmAction {
    let mut action = CaptureConfirmAction::None;
    let display_name = if form.name.trim().is_empty() {
        "download.bin"
    } else {
        form.name.trim()
    };
    let cat = category_of(display_name);
    let (cat_icon, cat_tint) = icons::category_icon_and_tint(cat, p);
    let size_label = if form.request.file_size > 0 {
        format_bytes(form.request.file_size)
    } else {
        "Unknown size".to_string()
    };

    widgets::card(ui, p, theme::RADIUS_COMPLETED_CARD, p.bg_surface, |ui| {
        // Header kartu: ikon kategori + judul + badge ukuran & kategori.
        ui.horizontal(|ui| {
            let (irec, _) =
                ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
            icons::draw_icon(ui.painter(), irec, cat_icon, cat_tint);
            ui.label(
                egui::RichText::new("Download File Info")
                    .size(13.5)
                    .color(p.text_primary)
                    .strong(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                widgets::badge_pill(ui, &size_label, p.accent_cyan, p.bg_header, p.border_subtle);
                widgets::badge_pill(ui, cat, p.accent_on_surface, p.accent_soft, p.border_subtle);
            });
        });

        ui.add_space(6.0);
        ui.label(egui::RichText::new("URL").size(11.5).color(p.text_muted));
        widgets::text_field(ui, p, "https://example.com/file.zip", &mut form.url);

        ui.add_space(6.0);
        ui.label(egui::RichText::new("File name").size(11.5).color(p.text_muted));
        widgets::text_field(ui, p, "file.zip", &mut form.name);

        ui.add_space(6.0);
        ui.columns(2, |cols| {
            cols[0].label(
                egui::RichText::new("Save to folder")
                    .size(11.5)
                    .color(p.text_muted),
            );
            widgets::text_field(&mut cols[0], p, "Download folder", &mut form.folder);

            cols[1].label(
                egui::RichText::new("Referer (optional)")
                    .size(11.5)
                    .color(p.text_muted),
            );
            widgets::text_field(&mut cols[1], p, "https://...", &mut form.referer);
        });

        ui.add_space(6.0);
        ui.label(
            egui::RichText::new("Expected Hash (optional, e.g. sha256:...)")
                .size(11.5)
                .color(p.text_muted),
        );
        widgets::text_field(ui, p, "sha256:...", &mut form.expected_hash);

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("Connections:")
                    .size(11.5)
                    .color(p.text_secondary),
            );
            ui.add(
                egui::DragValue::new(&mut form.connections)
                    .range(MIN_CONNECTIONS..=MAX_CONNECTIONS),
            );
            ui.add_space(12.0);
            ui.checkbox(
                &mut form.auto_start_next_time,
                "Auto-start browser downloads next time",
            );
        });
    });

    ui.add_space(10.0);
    let can_submit = !form.url.trim().is_empty();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if action_button(
            ui,
            p,
            Some("arrow_down"),
            "Download",
            widgets::ButtonKind::Primary,
            can_submit,
            142.0,
        ) {
            action = CaptureConfirmAction::DownloadNow;
        }
        if action_button(
            ui,
            p,
            Some("list"),
            "Add to Queue",
            widgets::ButtonKind::Ghost,
            can_submit,
            122.0,
        ) {
            action = CaptureConfirmAction::AddToQueue;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if action_button(ui, p, None, "Cancel", widgets::ButtonKind::Ghost, true, 96.0) {
                action = CaptureConfirmAction::Cancel;
            }
        });
    });

    action
}

/// Gambar isi dialog Add URL (tanpa window). Pemanggil membungkusnya dengan
/// `egui::Window` lalu menangani [`AddUrlAction`].
pub fn draw_add_url(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    form: &mut AddUrlForm,
) -> AddUrlAction {
    let mut action = AddUrlAction::None;
    widgets::card(ui, p, theme::RADIUS_COMPLETED_CARD, p.bg_surface, |ui| {
        ui.label(egui::RichText::new("Download URL").size(11.5).color(p.text_secondary));
        widgets::text_field(ui, p, "https://example.com/file.zip", &mut form.url);

        ui.add_space(6.0);
        ui.label(egui::RichText::new("Destination folder").size(11.5).color(p.text_secondary));
        widgets::text_field(ui, p, "Download folder", &mut form.folder);

        ui.add_space(6.0);
        ui.label(egui::RichText::new("File name (optional)").size(11.5).color(p.text_secondary));
        widgets::text_field(ui, p, "auto-detected from URL", &mut form.name);

        ui.add_space(6.0);
        ui.label(egui::RichText::new("Referer (optional)").size(11.5).color(p.text_secondary));
        widgets::text_field(ui, p, "https://example.com/page", &mut form.referer);

        ui.add_space(6.0);
        ui.label(
            egui::RichText::new("Expected Hash (optional, e.g. sha256:...)")
                .size(11.5)
                .color(p.text_secondary),
        );
        widgets::text_field(ui, p, "sha256:...", &mut form.expected_hash);

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Connections").size(11.5).color(p.text_secondary));
            ui.add(
                egui::DragValue::new(&mut form.connections)
                    .range(MIN_CONNECTIONS..=MAX_CONNECTIONS),
            );
            ui.add_space(8.0);
            ui.label(egui::RichText::new("Priority").size(11.5).color(p.text_secondary));
            ui.add(egui::DragValue::new(&mut form.priority).range(-10..=10));
            ui.add_space(8.0);
            ui.label(egui::RichText::new("Max Mbps").size(11.5).color(p.text_secondary));
            ui.add(
                egui::DragValue::new(&mut form.speed_limit_mbps)
                    .range(0.0..=MAX_SPEED_LIMIT_MBPS)
                    .speed(0.5)
                    .suffix(" Mbps"),
            );
        });
        ui.add_space(4.0);
        ui.checkbox(&mut form.start_immediately, "Start immediately");

        ui.add_space(10.0);
        let buttons = add_url_buttons(form);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if action_button(
                ui,
                p,
                Some("arrow_down"),
                "Download",
                widgets::ButtonKind::Primary,
                buttons.primary,
                148.0,
            ) {
                action = AddUrlAction::Submit { start_now: true };
            }
            if action_button(
                ui,
                p,
                Some("list"),
                "Add",
                widgets::ButtonKind::Ghost,
                buttons.primary,
                104.0,
            ) {
                action = AddUrlAction::Submit { start_now: false };
            }
            if action_button(
                ui,
                p,
                None,
                "Cancel",
                widgets::ButtonKind::Ghost,
                buttons.cancel,
                96.0,
            ) {
                action = AddUrlAction::Cancel;
            }
        });
    });
    action
}

/// Gambar isi dialog Settings 5-tab (tanpa window). Pemanggil membungkusnya dengan
/// `egui::Window` lalu menangani [`OptionsAction`].
pub fn draw_options(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    form: &mut OptionsForm,
) -> OptionsAction {
    let mut action = OptionsAction::None;
    widgets::card(ui, p, theme::RADIUS_COMPLETED_CARD, p.bg_surface, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (tab, label) in SETTINGS_TABS {
                let selected = form.active_tab == tab;
                if ui.selectable_label(selected, label).clicked() {
                    form.active_tab = tab;
                }
            }
        });
        ui.separator();
        ui.add_space(4.0);

        match form.active_tab {
            SettingsTab::General => {
                ui.label(egui::RichText::new("Download folder").color(p.text_secondary));
                widgets::text_field(ui, p, "Download folder", &mut form.download_dir);

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Appearance").color(p.text_secondary));
                    ui.radio_value(&mut form.light_theme, false, "Dark theme");
                    ui.radio_value(&mut form.light_theme, true, "Light theme");
                });

                ui.add_space(6.0);
                ui.checkbox(
                    &mut form.use_temp_part_file,
                    "Write active transfers to .hfpart temporary file and promote atomically",
                );
                ui.checkbox(
                    &mut form.open_progress_on_capture,
                    "Open download progress window when capture starts",
                );
                ui.checkbox(
                    &mut form.show_completion_popup,
                    "Show completed download popup when finished",
                );
                ui.checkbox(
                    &mut form.check_updates_on_startup,
                    "Check for new GitHub releases on startup",
                );
                ui.checkbox(
                    &mut form.ask_before_capture,
                    "Confirm before starting browser download captures",
                );
            }
            SettingsTab::NetworkProxy => {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Default Connections").color(p.text_secondary));
                    ui.add(
                        egui::DragValue::new(&mut form.connections)
                            .range(MIN_CONNECTIONS..=MAX_CONNECTIONS),
                    );
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Global speed limit (Mbps, 0 = unlimited)")
                            .color(p.text_secondary),
                    );
                    ui.add(
                        egui::DragValue::new(&mut form.speed_limit_mbps)
                            .range(0.0..=MAX_SPEED_LIMIT_MBPS)
                            .speed(0.5)
                            .suffix(" Mbps"),
                    );
                });

                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new("Proxy URL (http://, https://, socks5://user:pass@host:port)")
                        .color(p.text_secondary),
                );
                let prev_proxy = form.proxy_url.clone();
                widgets::text_field(ui, p, "socks5://127.0.0.1:1080", &mut form.proxy_url);
                if form.proxy_url != prev_proxy {
                    form.proxy_error = None;
                }
                if let Some(err) = &form.proxy_error {
                    ui.label(egui::RichText::new(err).size(11.0).color(p.accent_danger));
                }
                ui.checkbox(
                    &mut form.use_system_proxy,
                    "Use OS system proxy environment when custom proxy is empty",
                );

                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(
                        "Per-host rules (pattern | max_conns | mbps | Auth | ProxyURL, 1 per line)",
                    )
                    .size(11.0)
                    .color(p.text_secondary),
                );
                ui.add(
                    egui::TextEdit::multiline(&mut form.host_rules_text)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .hint_text("*.example.com | 4 | 10 | Bearer xxx |"),
                );
            }
            SettingsTab::QueueSchedule => {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Max concurrent downloads").color(p.text_secondary));
                    ui.add(egui::DragValue::new(&mut form.max_concurrent_downloads).range(1..=16));
                });
                ui.checkbox(
                    &mut form.auto_resume_on_network_restore,
                    "Auto-resume failed items when OS network connectivity is restored",
                );

                ui.add_space(6.0);
                ui.checkbox(&mut form.schedule_enabled, "Enable scheduled download window");
                ui.horizontal(|ui| {
                    let mut start_i = form.schedule_start_hour as i32;
                    let mut end_i = form.schedule_end_hour as i32;
                    ui.label(egui::RichText::new("Start hour (0-23)").color(p.text_secondary));
                    if ui.add(egui::DragValue::new(&mut start_i).range(0..=23)).changed() {
                        form.schedule_start_hour = start_i as u8;
                    }
                    ui.label(egui::RichText::new("End hour (0-23)").color(p.text_secondary));
                    if ui.add(egui::DragValue::new(&mut end_i).range(0..=23)).changed() {
                        form.schedule_end_hour = end_i as u8;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Scheduled speed limit (Mbps)")
                            .color(p.text_secondary),
                    );
                    ui.add(
                        egui::DragValue::new(&mut form.schedule_speed_limit_mbps)
                            .range(0.0..=MAX_SPEED_LIMIT_MBPS)
                            .speed(0.5)
                            .suffix(" Mbps"),
                    );
                });
            }
            SettingsTab::BrowserFilters => {
                ui.label(egui::RichText::new("Captured file types").color(p.text_secondary));
                widgets::text_field(ui, p, "ZIP EXE PDF", &mut form.captured_types);

                ui.add_space(6.0);
                ui.label(egui::RichText::new("Excluded sites").color(p.text_secondary));
                widgets::text_field(ui, p, "example.com *.example.org", &mut form.excluded_sites);

                ui.add_space(6.0);
                ui.checkbox(
                    &mut form.clipboard_monitor,
                    "Monitor clipboard for direct download URLs",
                );
                ui.checkbox(
                    &mut form.yt_dlp_fallback,
                    "Enable yt-dlp fallback for supported video sites",
                );
            }
            SettingsTab::Automation => {
                ui.checkbox(
                    &mut form.auto_extract_archives,
                    "Auto-extract completed archives (.zip / .7z / .rar)",
                );
                ui.checkbox(
                    &mut form.scan_with_defender,
                    "Scan completed files with Windows Defender (MpCmdRun.exe)",
                );

                ui.add_space(6.0);
                ui.label(egui::RichText::new("Post-queue completion action").color(p.text_secondary));
                ui.horizontal(|ui| {
                    for opt in [
                        post_action::NONE,
                        post_action::LOCK,
                        post_action::SLEEP,
                        post_action::SHUTDOWN,
                    ] {
                        if ui
                            .radio(form.post_queue_action.eq_ignore_ascii_case(opt), opt)
                            .clicked()
                        {
                            form.post_queue_action = opt.to_string();
                        }
                    }
                });
            }
        }

        ui.add_space(10.0);
        let buttons = options_buttons();
        ui.horizontal(|ui| {
            if action_button(
                ui,
                p,
                Some("check"),
                "Save",
                widgets::ButtonKind::Primary,
                buttons.primary,
                112.0,
            ) {
                match try_validate_proxy_url(&form.proxy_url) {
                    Ok(normalized) => {
                        form.proxy_url = normalized.unwrap_or_default();
                        form.proxy_error = None;
                        action = OptionsAction::Save;
                    }
                    Err(err) => {
                        form.proxy_error = Some(err);
                        form.active_tab = SettingsTab::NetworkProxy;
                    }
                }
            }
            if action_button(
                ui,
                p,
                None,
                "Cancel",
                widgets::ButtonKind::Ghost,
                buttons.cancel,
                110.0,
            ) {
                action = OptionsAction::Cancel;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!("Hyperfetch v{}", env!("CARGO_PKG_VERSION")))
                        .size(11.0)
                        .monospace()
                        .color(p.text_muted),
                );
            });
        });
    });
    action
}

/// Form dialog Refresh Download Address untuk item Paused/Error.
#[derive(Debug, Clone)]
pub struct RefreshUrlForm {
    pub item_id: String,
    pub file_name: String,
    pub downloaded_bytes: i64,
    pub new_url: String,
    pub new_referer: String,
    pub new_cookies: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshUrlAction {
    None,
    ApplyAndResume,
    Cancel,
}

pub fn draw_refresh_url(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    form: &mut RefreshUrlForm,
) -> RefreshUrlAction {
    let mut action = RefreshUrlAction::None;
    widgets::card(ui, p, theme::RADIUS_COMPLETED_CARD, p.bg_surface, |ui| {
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!(
                    "Refresh Address: {} ({} downloaded preserved)",
                    form.file_name,
                    format_bytes(form.downloaded_bytes)
                ))
                .size(12.5)
                .strong()
                .color(p.text_primary),
            )
            .wrap(),
        );
        ui.add_space(6.0);
        ui.label(egui::RichText::new("New Direct URL").size(11.5).color(p.text_secondary));
        widgets::text_field(ui, p, "https://...", &mut form.new_url);
        ui.add_space(4.0);
        ui.label(egui::RichText::new("New Referer (optional)").size(11.5).color(p.text_secondary));
        widgets::text_field(ui, p, "https://...", &mut form.new_referer);
        ui.add_space(4.0);
        ui.label(egui::RichText::new("New Cookies (optional)").size(11.5).color(p.text_secondary));
        widgets::text_field(ui, p, "key=value; ...", &mut form.new_cookies);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let valid = !form.new_url.trim().is_empty();
            if action_button(
                ui,
                p,
                Some("play"),
                "Update & Resume",
                widgets::ButtonKind::Primary,
                valid,
                136.0,
            ) {
                action = RefreshUrlAction::ApplyAndResume;
            }
            if action_button(ui, p, None, "Cancel", widgets::ButtonKind::Ghost, true, 92.0) {
                action = RefreshUrlAction::Cancel;
            }
        });
    });
    action
}

/// Form dialog Batch URL Add + pola rentang & impor .txt/.ef2.
#[derive(Debug, Clone)]
pub struct BatchUrlForm {
    pub raw_input: String,
    pub referer: String,
    pub connections: i32,
    pub start_immediately: bool,
    pub folder: String,
}

impl BatchUrlForm {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            raw_input: String::new(),
            referer: String::new(),
            connections: clamp_connections(cfg.default_connections),
            start_immediately: true,
            folder: cfg.base_download_dir.clone(),
        }
    }

    pub fn load_file_contents(&mut self, path: &std::path::Path) -> Result<usize, String> {
        let content = std::fs::read_to_string(path).map_err(|e| format!("Failed to read file: {e}"))?;
        let is_ef2 = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ef2"));
        let urls = if is_ef2 {
            parse_ef2_entries(&content, MAX_BATCH_URLS)
                .into_iter()
                .map(|e| e.url)
                .collect::<Vec<_>>()
        } else {
            parse_txt_urls(&content, MAX_BATCH_URLS)
        };
        let count = urls.len();
        if !urls.is_empty() {
            if !self.raw_input.is_empty() && !self.raw_input.ends_with('\n') {
                self.raw_input.push('\n');
            }
            self.raw_input.push_str(&urls.join("\n"));
        }
        Ok(count)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchUrlAction {
    None,
    Submit,
    Cancel,
}

pub fn draw_batch_url(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    form: &mut BatchUrlForm,
) -> BatchUrlAction {
    let mut action = BatchUrlAction::None;
    let preview = parse_txt_urls(&form.raw_input, MAX_BATCH_URLS);
    widgets::card(ui, p, theme::RADIUS_COMPLETED_CARD, p.bg_surface, |ui| {
        ui.add(
            egui::Label::new(
                egui::RichText::new("Paste URLs (1 per line) or patterns like https://example.com/part-[01-10].zip")
                    .size(11.5)
                    .color(p.text_secondary),
            )
            .wrap(),
        );
        ui.add(
            egui::TextEdit::multiline(&mut form.raw_input)
                .desired_rows(6)
                .desired_width(f32::INFINITY),
        );
        ui.label(
            egui::RichText::new(format!("Expanded preview: {} URL(s) (capped at 500)", preview.len()))
                .size(11.0)
                .color(p.accent_cyan),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Connections").size(11.5).color(p.text_secondary));
            ui.add(
                egui::DragValue::new(&mut form.connections)
                    .range(MIN_CONNECTIONS..=MAX_CONNECTIONS),
            );
            ui.add_space(10.0);
            ui.checkbox(&mut form.start_immediately, "Start queue items");
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if action_button(
                ui,
                p,
                Some("arrow_down"),
                "Queue All",
                widgets::ButtonKind::Primary,
                !preview.is_empty(),
                120.0,
            ) {
                action = BatchUrlAction::Submit;
            }
            if action_button(ui, p, None, "Cancel", widgets::ButtonKind::Ghost, true, 92.0) {
                action = BatchUrlAction::Cancel;
            }
        });
    });
    action
}

/// Dialog Properties per item (edit expected hash, priority, speed cap, lihat SHA-256).
#[derive(Debug, Clone)]
pub struct PropertiesForm {
    pub item_id: String,
    pub file_name: String,
    pub url: String,
    pub save_path: String,
    pub expected_hash: String,
    pub sha256_hash: String,
    pub priority: i32,
    pub speed_limit_mbps: f64,
}

impl PropertiesForm {
    pub fn from_item(it: &DownloadItem) -> Self {
        Self {
            item_id: it.id.clone(),
            file_name: it.file_name.clone(),
            url: it.url.clone(),
            save_path: it.save_path.clone(),
            expected_hash: it.expected_hash.clone().unwrap_or_default(),
            sha256_hash: it.sha256.clone().unwrap_or_default(),
            priority: it.priority,
            speed_limit_mbps: clamp_speed_limit_mbps(kbps_to_mbps(it.speed_limit_kbps)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertiesAction {
    None,
    Save,
    Close,
}

pub fn draw_properties(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    form: &mut PropertiesForm,
) -> PropertiesAction {
    let mut action = PropertiesAction::None;
    widgets::card(ui, p, theme::RADIUS_COMPLETED_CARD, p.bg_surface, |ui| {
        ui.add(
            egui::Label::new(
                egui::RichText::new(&form.file_name)
                    .size(13.5)
                    .strong()
                    .color(p.text_primary),
            )
            .truncate(),
        )
        .on_hover_text(&form.file_name);
        ui.add(
            egui::Label::new(egui::RichText::new(&form.url).size(10.5).color(p.text_muted))
                .truncate(),
        )
        .on_hover_text(&form.url);
        ui.add(
            egui::Label::new(
                egui::RichText::new(&form.save_path)
                    .size(10.5)
                    .color(p.text_secondary),
            )
            .truncate(),
        )
        .on_hover_text(&form.save_path);
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Expected Hash").size(11.5).color(p.text_secondary));
        widgets::text_field(ui, p, "sha256:...", &mut form.expected_hash);
        if !form.sha256_hash.is_empty() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(form.sha256_hash.clone());
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("Actual SHA-256: {}", form.sha256_hash))
                                    .size(11.0)
                                    .monospace()
                                    .color(p.text_secondary),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&form.sha256_hash);
                    });
                });
            });
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Priority").size(11.5).color(p.text_secondary));
            ui.add(egui::DragValue::new(&mut form.priority).range(-10..=10));
            ui.add_space(10.0);
            ui.label(egui::RichText::new("Max Mbps").size(11.5).color(p.text_secondary));
            ui.add(
                egui::DragValue::new(&mut form.speed_limit_mbps)
                    .range(0.0..=MAX_SPEED_LIMIT_MBPS)
                    .speed(0.5)
                    .suffix(" Mbps"),
            );
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if action_button(ui, p, Some("check"), "Save", widgets::ButtonKind::Primary, true, 100.0) {
                action = PropertiesAction::Save;
            }
            if action_button(ui, p, None, "Close", widgets::ButtonKind::Ghost, true, 92.0) {
                action = PropertiesAction::Close;
            }
        });
    });
    action
}

/// Konfirmasi hapus satu atau banyak item (daftar saja vs termasuk file & .hfpart di disk).
#[derive(Debug, Clone)]
pub struct DeleteConfirmState {
    pub item_ids: Vec<String>,
    pub summary_name: String,
    pub delete_files: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteChoice {
    None,
    ListOnly,
    ListAndFiles,
    Cancel,
}

pub fn draw_delete_confirm(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    state: &mut DeleteConfirmState,
) -> DeleteChoice {
    let mut choice = DeleteChoice::None;
    widgets::card(ui, p, theme::RADIUS_COMPLETED_CARD, p.bg_surface, |ui| {
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!(
                    "Remove {} selected item(s)? ({})",
                    state.item_ids.len(),
                    state.summary_name
                ))
                .size(13.0)
                .strong()
                .color(p.text_primary),
            )
            .wrap(),
        )
        .on_hover_text(&state.summary_name);
        ui.add_space(6.0);
        ui.checkbox(
            &mut state.delete_files,
            "Also delete downloaded files & .hfpart from disk",
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if action_button(
                ui,
                p,
                Some("delete"),
                if state.delete_files {
                    "Delete Files & Item"
                } else {
                    "Remove from List"
                },
                widgets::ButtonKind::Danger,
                !state.item_ids.is_empty(),
                156.0,
            ) {
                choice = if state.delete_files {
                    DeleteChoice::ListAndFiles
                } else {
                    DeleteChoice::ListOnly
                };
            }
            if action_button(ui, p, None, "Cancel", widgets::ButtonKind::Ghost, true, 92.0) {
                choice = DeleteChoice::Cancel;
            }
        });
    });
    choice
}

/// Dialog pemilih multi-file ketika folder/album (mis. Gofile, Pixeldrain album, GitHub) memiliki >1 file.
#[derive(Debug, Clone)]
pub struct MultiFilePickerForm {
    pub provider: String,
    pub title: String,
    pub source_url: String,
    pub files: Vec<(ResolvedFile, bool)>,
    pub connections: i32,
}

impl MultiFilePickerForm {
    pub fn new(provider: &str, title: &str, source_url: &str, files: Vec<ResolvedFile>, connections: i32) -> Self {
        Self {
            provider: provider.to_string(),
            title: title.to_string(),
            source_url: source_url.to_string(),
            files: files.into_iter().map(|f| (f, true)).collect(),
            connections,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultiFilePickerAction {
    None,
    DownloadSelected,
    Cancel,
}

pub fn draw_multi_file_picker(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    form: &mut MultiFilePickerForm,
) -> MultiFilePickerAction {
    let mut action = MultiFilePickerAction::None;
    widgets::card(ui, p, theme::RADIUS_COMPLETED_CARD, p.bg_surface, |ui| {
        let header_title = format!("{} — {} ({} files)", form.provider, form.title, form.files.len());
        ui.add(
            egui::Label::new(
                egui::RichText::new(&header_title)
                    .size(13.0)
                    .strong()
                    .color(p.text_primary),
            )
            .truncate(),
        )
        .on_hover_text(&header_title);
        ui.horizontal(|ui| {
            if ui.small_button("Select All").clicked() {
                for (_, sel) in &mut form.files {
                    *sel = true;
                }
            }
            if ui.small_button("Select None").clicked() {
                for (_, sel) in &mut form.files {
                    *sel = false;
                }
            }
        });
        egui::ScrollArea::both()
            .max_height(220.0)
            .show(ui, |ui| {
                for (f, sel) in &mut form.files {
                    let size_lbl = if f.size > 0 {
                        format_bytes(f.size)
                    } else {
                        "Unknown".to_string()
                    };
                    ui.checkbox(sel, format!("{} ({})", f.display_name(), size_lbl));
                }
            });
        ui.add_space(6.0);
        let any_sel = form.files.iter().any(|(_, s)| *s);
        ui.horizontal(|ui| {
            if action_button(
                ui,
                p,
                Some("arrow_down"),
                "Queue Selected",
                widgets::ButtonKind::Primary,
                any_sel,
                140.0,
            ) {
                action = MultiFilePickerAction::DownloadSelected;
            }
            if action_button(ui, p, None, "Cancel", widgets::ButtonKind::Ghost, true, 92.0) {
                action = MultiFilePickerAction::Cancel;
            }
        });
    });
    action
}

/// Dialog countdown untuk aksi setelah semua antrean selesai (Lock / Sleep / Shutdown).
#[derive(Debug, Clone)]
pub struct CountdownDialogState {
    pub countdown: crate::postprocess::PostQueueCountdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountdownAction {
    None,
    ExecuteNow,
    Cancel,
}

pub fn draw_post_queue_countdown(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    state: &mut CountdownDialogState,
) -> CountdownAction {
    let mut action = CountdownAction::None;
    let rem = state.countdown.remaining_secs();
    widgets::card(ui, p, theme::RADIUS_COMPLETED_CARD, p.bg_surface, |ui| {
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!(
                    "All downloads complete. System will '{}' in {} seconds...",
                    state.countdown.action, rem
                ))
                .size(13.5)
                .strong()
                .color(p.accent_warn),
            )
            .wrap(),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if action_button(
                ui,
                p,
                None,
                "Cancel Action",
                widgets::ButtonKind::Primary,
                true,
                130.0,
            ) {
                state.countdown.cancel();
                action = CountdownAction::Cancel;
            }
            if action_button(
                ui,
                p,
                None,
                "Run Now",
                widgets::ButtonKind::Danger,
                true,
                100.0,
            ) {
                action = CountdownAction::ExecuteNow;
            }
        });
    });
    action
}