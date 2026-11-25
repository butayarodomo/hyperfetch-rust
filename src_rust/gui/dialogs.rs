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
use crate::format::{category_of, extract_file_name_from_uri, format_bytes};
use crate::models::AppConfig;

use super::{icons, theme, widgets};

/// Batas koneksi per unduhan (`NumericUpDown.Minimum/Maximum`, `Dialogs.cs:111-112`).
pub const MIN_CONNECTIONS: i32 = 1;
/// Batas atas koneksi (`Dialogs.cs:112`).
pub const MAX_CONNECTIONS: i32 = 32;
/// Batas atas speed limiter KB/s (`Dialogs.cs:275`).
pub const MAX_SPEED_LIMIT_KBPS: i32 = 1_000_000;

/// Jepit koneksi ke `1..=32` (paritas `NumericUpDown`).
pub fn clamp_connections(value: i32) -> i32 {
    value.clamp(MIN_CONNECTIONS, MAX_CONNECTIONS)
}

/// Jepit speed limiter ke `0..=1_000_000` KB/s (paritas `NumericUpDown`).
pub fn clamp_speed_limit_kbps(value: i32) -> i32 {
    value.clamp(0, MAX_SPEED_LIMIT_KBPS)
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

/// Isi form Settings — field widget persis `OptionsDialog`.
#[derive(Debug, Clone, PartialEq)]
pub struct OptionsForm {
    pub download_dir: String,
    pub connections: i32,
    pub speed_limit_kbps: i32,
    pub light_theme: bool,
    pub captured_types: String,
    pub excluded_sites: String,
    pub open_progress_on_capture: bool,
    pub show_completion_popup: bool,
}

/// Baca config ke form (`OptionsDialog` ctor, `Dialogs.cs:254-341`): nilai numerik
/// di-clamp, `ExcludedHosts ?? ""`, tema dari `ThemeMode` (`Light`/`White` = terang).
pub fn options_from_config(cfg: &AppConfig) -> OptionsForm {
    OptionsForm {
        download_dir: cfg.base_download_dir.clone(),
        connections: clamp_connections(cfg.default_connections),
        speed_limit_kbps: clamp_speed_limit_kbps(cfg.speed_limit_kbps),
        light_theme: theme::mode_is_light(&cfg.theme_mode),
        captured_types: cfg.captured_extensions.clone(),
        excluded_sites: cfg.excluded_hosts.clone().unwrap_or_default(),
        open_progress_on_capture: cfg.show_progress_dialog_on_capture,
        show_completion_popup: cfg.show_completion_popup,
    }
}

/// Tulis form ke salinan config (`btnSave`, `Dialogs.cs:352-364`). Field yang tidak
/// punya widget (`ServerPort`, `AutoStartDownload`) dipertahankan; config masukan tidak
/// termutasi.
///
/// Keputusan: `ExcludedHosts` yang kosong setelah trim disimpan `None` (null), bukan
/// `""`. C# menulis `""`, tetapi di `AppConfig.IsExcludedHost` keduanya sama-sama berarti
/// "tanpa pengecualian tambahan", dan `None` membuat round-trip config -> form -> config
/// tetap identik (field `null` bertahan sebagai `null`).
pub fn config_from_options(cfg: &AppConfig, form: &OptionsForm) -> AppConfig {
    let mut out = cfg.clone();
    out.base_download_dir = form.download_dir.trim().to_string();
    out.default_connections = clamp_connections(form.connections);
    out.speed_limit_kbps = clamp_speed_limit_kbps(form.speed_limit_kbps);
    out.captured_extensions = form.captured_types.trim().to_string();
    out.excluded_hosts = trimmed_opt(&form.excluded_sites);
    out.show_progress_dialog_on_capture = form.open_progress_on_capture;
    out.show_completion_popup = form.show_completion_popup;
    out.theme_mode = if form.light_theme { "Light" } else { "Dark" }.to_string();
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

/// Isi form popup konfirmasi "New Download" ABDM ketika Chrome / native host menangkap URL.
#[derive(Debug, Clone)]
pub struct CaptureConfirmForm {
    pub request: CaptureRequest,
    pub url: String,
    pub folder: String,
    pub name: String,
    pub referer: String,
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
        Self {
            url: req.url.clone(),
            folder: cfg.base_download_dir.clone(),
            name: detected_name,
            referer: req.referer.clone().unwrap_or_default(),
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

/// Gambar popup konfirmasi capture gaya AB Download Manager ("New Download").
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

        ui.add_space(8.0);
        ui.horizontal(|ui| {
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

    ui.add_space(8.0);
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
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Connections").size(11.5).color(p.text_secondary));
            ui.add(
                egui::DragValue::new(&mut form.connections)
                    .range(MIN_CONNECTIONS..=MAX_CONNECTIONS),
            );
            ui.add_space(10.0);
            ui.checkbox(&mut form.start_immediately, "Start immediately");
        });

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

/// Gambar isi dialog Settings (tanpa window). Pemanggil membungkusnya dengan
/// `egui::Window` lalu menangani [`OptionsAction`].
pub fn draw_options(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    form: &mut OptionsForm,
) -> OptionsAction {
    let mut action = OptionsAction::None;
    widgets::card(ui, p, theme::RADIUS_COMPLETED_CARD, p.bg_surface, |ui| {
        ui.label(egui::RichText::new("Download folder").color(p.text_secondary));
        widgets::text_field(ui, p, "Download folder", &mut form.download_dir);

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Connections").color(p.text_secondary));
            ui.add(
                egui::DragValue::new(&mut form.connections)
                    .range(MIN_CONNECTIONS..=MAX_CONNECTIONS),
            );
            ui.add_space(12.0);
            ui.label(egui::RichText::new("Speed limiter (KB/s, 0 = unlimited)").color(p.text_muted));
            ui.add(
                egui::DragValue::new(&mut form.speed_limit_kbps)
                    .range(0..=MAX_SPEED_LIMIT_KBPS)
                    .speed(256.0),
            );
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Appearance").color(p.text_secondary));
            ui.radio_value(&mut form.light_theme, false, "Dark theme");
            ui.radio_value(&mut form.light_theme, true, "Light theme");
        });

        ui.add_space(6.0);
        ui.label(egui::RichText::new("Captured types").color(p.text_secondary));
        widgets::text_field(ui, p, "ZIP EXE PDF", &mut form.captured_types);

        ui.add_space(6.0);
        ui.label(egui::RichText::new("Excluded sites").color(p.text_secondary));
        widgets::text_field(ui, p, "example.com *.example.org", &mut form.excluded_sites);

        ui.add_space(6.0);
        ui.checkbox(
            &mut form.open_progress_on_capture,
            "Open download progress window when capture starts",
        );
        ui.checkbox(
            &mut form.show_completion_popup,
            "Show completed download popup when finished",
        );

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
                action = OptionsAction::Save;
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
        });
    });
    action
}