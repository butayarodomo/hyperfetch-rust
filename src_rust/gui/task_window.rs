//! Jendela task per unduhan (progress & completed) — port `src/DownloadProgressForm.cs`.
//!
//! Sumber kebenaran = kode C# (`src/DownloadProgressForm.cs`). Aturan murni (judul, set
//! tombol, enable-flag, isi tabel segmen, teks ringkasan + statistik) sengaja dipisah dari
//! `draw_task_window` supaya bisa dibuktikan headless di `tests_rust/suite.rs` mod
//! `gui_window` tanpa GPU. Hanya `draw_task_window` (dan helper `draw_*`) menyentuh `egui`.
//!
//! Petunjuk baris C#:
//! - judul progress `:86`/`:573`, judul completed `:528`/`:673`;
//! - tombol mid-action progress `:230-276`, kartu completed `:408-455`;
//! - pause/resume enable + label `:779-784`, open-file enable `:786`;
//! - tabel segmen (kolom + isi baris) `:303-307` dan `:809-819`;
//! - ringkasan completed `UpdateCompletedStats:669-721`.
//!
//! View popup diambil dari `viewmodel::PopupState` (kontrak `tick_popup`/`open_action`),
//! jadi modul ini tidak menyimpan state sendiri.

use std::path::Path;

use crate::format::{
    format_bytes, format_eta, format_mbps_value, format_speed, kbps_to_mbps,
    parse_speed_limit_mbps_to_kbps,
};
use crate::models::{status, AppConfig, DownloadItem};
use crate::proxy::try_validate_proxy_url;

use super::viewmodel::{OpenKind, PopupState, UiState};
use super::{dialogs, icons, theme, widgets};

/// Tab aktif di dalam kartu jendela progress unduhan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskTab {
    #[default]
    Info,
    Settings,
}

/// Form Settings inline di dalam jendela progress unduhan.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskSettingsForm {
    pub speed_limit_mbps: String,
    pub connections: i32,
    pub max_concurrent_downloads: i32,
    pub proxy_url: String,
    pub open_progress_on_capture: bool,
    pub show_completion_popup: bool,
    pub ask_before_capture: bool,
    pub use_temp_part_file: bool,
    pub auto_resume_on_network_restore: bool,
    pub validation_error: Option<String>,
    pub dirty: bool,
}

impl TaskSettingsForm {
    pub fn from_state(cfg: &AppConfig, item: &DownloadItem) -> Self {
        let speed_limit_mbps = if cfg.speed_limit_kbps > 0 {
            format_mbps_value(kbps_to_mbps(cfg.speed_limit_kbps))
        } else {
            "0".to_string()
        };
        Self {
            speed_limit_mbps,
            connections: dialogs::clamp_connections(item.max_connections),
            max_concurrent_downloads: cfg.max_concurrent_downloads.clamp(1, 16),
            proxy_url: cfg.proxy_url.clone().unwrap_or_default(),
            open_progress_on_capture: cfg.show_progress_dialog_on_capture,
            show_completion_popup: cfg.show_completion_popup,
            ask_before_capture: cfg.ask_before_capture,
            use_temp_part_file: cfg.use_temp_part_file,
            auto_resume_on_network_restore: cfg.auto_resume_on_network_restore,
            validation_error: None,
            dirty: false,
        }
    }

    pub fn reset_from(&mut self, cfg: &AppConfig, item: &DownloadItem) {
        *self = Self::from_state(cfg, item);
    }

    /// Validasi input Speed Limiter (Mbps) dan Proxy URL.
    /// Mengembalikan `(speed_limit_kbps, normalized_proxy_url)`.
    pub fn validate(&self) -> Result<(i32, Option<String>), String> {
        let kbps = parse_speed_limit_mbps_to_kbps(&self.speed_limit_mbps)?;
        let proxy = try_validate_proxy_url(&self.proxy_url)?;
        Ok((kbps, proxy))
    }

    /// Terapkan draft ini ke salinan `AppConfig` dan kembalikan `(config, clamped_connections)`.
    pub fn apply_into_config(&self, cfg: &AppConfig) -> Result<(AppConfig, i32), String> {
        let (kbps, proxy) = self.validate()?;
        let mut out = cfg.clone();
        out.speed_limit_kbps = kbps;
        out.max_concurrent_downloads = self.max_concurrent_downloads.clamp(1, 16);
        out.proxy_url = proxy;
        out.show_progress_dialog_on_capture = self.open_progress_on_capture;
        out.show_completion_popup = self.show_completion_popup;
        out.ask_before_capture = self.ask_before_capture;
        out.use_temp_part_file = self.use_temp_part_file;
        out.auto_resume_on_network_restore = self.auto_resume_on_network_restore;
        Ok((out, dialogs::clamp_connections(self.connections)))
    }

    /// Salin draft (termasuk suntingan belum tersimpan) ke [`dialogs::OptionsForm`] saat
    /// pengguna menekan `More...`.
    pub fn copy_into_options_form(&self, opts: &mut dialogs::OptionsForm) {
        if let Ok(kbps) = parse_speed_limit_mbps_to_kbps(&self.speed_limit_mbps) {
            opts.speed_limit_mbps = dialogs::clamp_speed_limit_mbps(kbps_to_mbps(kbps));
        }
        opts.max_concurrent_downloads = self.max_concurrent_downloads.clamp(1, 16);
        opts.proxy_url = self.proxy_url.clone();
        opts.proxy_error = None;
        opts.open_progress_on_capture = self.open_progress_on_capture;
        opts.show_completion_popup = self.show_completion_popup;
        opts.ask_before_capture = self.ask_before_capture;
        opts.use_temp_part_file = self.use_temp_part_file;
        opts.auto_resume_on_network_restore = self.auto_resume_on_network_restore;
        opts.active_tab = dialogs::SettingsTab::NetworkProxy;
    }
}

/// Label tab header kartu jendela task (`"Info"` dan `"Settings"`).
pub const HEADER_TABS: &[&str] = &["Info", "Settings"];

/// Kembalikan label tab header kartu jendela task.
pub fn header_tabs() -> &'static [&'static str] {
    HEADER_TABS
}

/// Kolom tabel segmen `(nama, lebar_px)` persis `DownloadProgressForm.cs:303-307`.
pub const SEGMENT_COLUMNS: [(&str, f32); 5] = [
    ("#", 42.0),
    ("Status", 160.0),
    ("Downloaded", 136.0),
    ("Total", 136.0),
    ("Rate", 110.0),
];

/// Teks empty state tabel segmen (`_lvSegments.EmptyStateText`, `:302`).
pub const SEGMENTS_EMPTY_TEXT: &str = "Preparing connections...";

/// Judul jendela. Completed view → `"Download Completed - {file}"` (`:528`); selain itu
/// `"{:.1}% - {file}"` dari `progress_percent` (`:86`/`:573`).
pub fn window_title(popup: &PopupState, item: &DownloadItem) -> String {
    if popup.completed_view {
        format!("Download Completed - {}", item.file_name)
    } else if item.status == status::VERIFYING {
        format!("Verifying - {}", item.file_name)
    } else {
        format!("{:.1}% - {}", item.progress_percent(), item.file_name)
    }
}

/// Daftar label tombol sesuai view. Progress (`:230-276`):
/// `["Part Info","Open file","Open folder","Pause","Close"]` — label pause menjadi
/// `"Resume"` bila status bukan `Downloading`/`Connecting`/`Verifying` (`:781-784`). Completed
/// (`:408-455`): `["Open file","Open folder","Close","Details >>"]`.
///
/// Catatan kontrak: brief menulis tanda tangan `buttons(&PopupState)`, tetapi label
/// `Pause`/`Resume` bergantung status item, jadi `item` diikutkan — `PopupState` tidak
/// menyimpan status.
pub fn buttons(popup: &PopupState, item: &DownloadItem) -> Vec<&'static str> {
    if popup.completed_view {
        return vec!["Open file", "Open folder", "Close", "Details >>"];
    }
    let running = item.status == status::DOWNLOADING
        || item.status == status::CONNECTING
        || item.status == status::VERIFYING;
    vec![
        "Part Info",
        "Open file",
        "Open folder",
        if running { "Pause" } else { "Resume" },
        "Close",
    ]
}

/// Tombol pause/resume aktif selama status bukan `Completed` atau `Verifying` (`:779-780`).
pub fn pause_button_enabled(item: &DownloadItem) -> bool {
    item.status != status::COMPLETED && item.status != status::VERIFYING
}

/// Tombol `Open file` aktif hanya bila `Completed` DAN berkas ada di `save_path` (`:786`).
pub fn open_file_enabled(item: &DownloadItem) -> bool {
    item.status == status::COMPLETED
        && !item.save_path.is_empty()
        && Path::new(&item.save_path).exists()
}

/// Baris tabel segmen `[#, Status, Downloaded, Total, Rate]`, urutan mengikuti urutan
/// `item.segments` (`:809-819`). Label `Receiving` ditampilkan `Receiving Data`.
pub fn segment_rows(item: &DownloadItem) -> Vec<[String; 5]> {
    item.segments
        .iter()
        .map(|s| {
            let st = if s.status == status::RECEIVING {
                "Receiving Data".to_string()
            } else {
                s.status.clone()
            };
            [
                s.id.to_string(),
                st,
                format_bytes(s.downloaded_bytes()),
                format_bytes(s.total_bytes()),
                format_speed(s.speed_bps),
            ]
        })
        .collect()
}

/// Byte total untuk kartu completed: `TotalBytes` bila > 0, selain itu `DownloadedBytes`
/// (`:679`).
pub fn completed_total_bytes(item: &DownloadItem) -> i64 {
    if item.total_bytes > 0 {
        item.total_bytes
    } else {
        item.downloaded_bytes
    }
}

/// Judul kartu completed (`:674-675`): `Download complete (checksum verified)` bila ada
/// `ExpectedHash`, selain itu `Download complete`.
pub fn completed_title(item: &DownloadItem) -> &'static str {
    match &item.expected_hash {
        Some(h) if !h.is_empty() => "Download complete (checksum verified)",
        _ => "Download complete",
    }
}

/// Kategori kartu completed (`:676`). C# memakai `Category ?? "General"` (hanya `null`
/// diganti); `String` Rust tidak bisa membedakan `null` dari kosong, jadi kosong → `General`.
pub fn completed_category(item: &DownloadItem) -> String {
    if item.category.is_empty() {
        "General".to_string()
    } else {
        item.category.clone()
    }
}

/// Ukuran tampil kartu completed: `FormatBytes(completed_total_bytes)` (`:680`).
pub fn completed_size(item: &DownloadItem) -> String {
    format_bytes(completed_total_bytes(item))
}

/// Durasi transfer kartu completed (`:691-707`). Bila `active_seconds > 0.5`, memakai
/// `FormatEta((long)ActiveSeconds, 1)` — paritas C# (argumen speed `1` → `<= 1.0` → `"--"`).
/// Selain itu `CompletedAt` bila tidak kosong, kalau tidak `"Completed"`.
pub fn completed_duration_label(item: &DownloadItem) -> String {
    if item.active_seconds > 0.5 {
        return format_eta(item.active_seconds as i64, 1.0);
    }
    match &item.completed_at {
        Some(c) if !c.is_empty() => c.clone(),
        _ => "Completed".to_string(),
    }
}

/// Rata-rata kecepatan kartu completed (`:694-696`): `total / ActiveSeconds` bila
/// `active_seconds > 0.5`, selain itu `"-"`.
pub fn completed_speed_label(item: &DownloadItem) -> String {
    if item.active_seconds > 0.5 {
        format_speed(completed_total_bytes(item) as f64 / item.active_seconds)
    } else {
        "-".to_string()
    }
}

/// Lokasi server unduhan untuk jendela task (`item.server_location`, fallback `server_ip`
/// atau host dari `item.url`).
pub fn server_location_label(item: &DownloadItem) -> String {
    if let Some(loc) = item
        .server_location
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return loc.to_string();
    }
    if let Some(ip) = item
        .server_ip
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ip.to_string();
    }
    url::Url::parse(&item.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "-".to_string())
}

/// Teks latensi server unduhan (`"{ms} ms"` atau `"-"` bila belum diukur).
pub fn latency_label(item: &DownloadItem) -> String {
    match item.latency_ms {
        Some(ms) => format!("{ms} ms"),
        None => "-".to_string(),
    }
}

/// Aksi interaktif dari jendela task per frame untuk diproses host OS window/manager.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskWindowAction {
    None,
    TogglePauseResume,
    OpenFile,
    OpenFolder,
    Close,
    RefreshUrl,
    ApplySettings(Box<TaskSettingsForm>),
    ResetSettings,
    OpenMoreSettings(Box<TaskSettingsForm>),
}

/// Gambar jendela progress/completed untuk `item` ke `ui` (wrapper kompatibel tanpa return aksi).
pub fn draw_task_window(ui: &mut egui::Ui, state: &mut UiState, item: &DownloadItem) {
    let _ = draw_task_window_interactive(ui, state, item);
}

/// Gambar jendela progress/completed dengan tab `Info` dan `Settings`.
pub fn draw_task_window_with_settings(
    ui: &mut egui::Ui,
    state: &mut UiState,
    item: &DownloadItem,
    active_tab: &mut TaskTab,
    settings_form: &mut TaskSettingsForm,
) -> TaskWindowAction {
    state.tick_popup(item);

    let popup = state.popup_for(item).clone();
    let labels = buttons(&popup, item);

    if popup.completed_view {
        draw_completed_body(ui, state, item, &labels)
    } else {
        let base_h = if *active_tab == TaskTab::Settings {
            420.0
        } else if popup.part_info_expanded {
            460.0
        } else {
            296.0
        };
        let needed_h = base_h + if *active_tab == TaskTab::Info { progress_extra_height(item) } else { 0.0 };
        if ui.available_height() < needed_h {
            let mut action = TaskWindowAction::None;
            ui.scope(|ui| {
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                egui::ScrollArea::vertical()
                    .id_salt(("progress_outer_scroll", &item.id))
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        action = draw_progress_body(
                            ui,
                            state,
                            item,
                            &popup,
                            &labels,
                            true,
                            active_tab,
                            Some(settings_form),
                        );
                    });
            });
            action
        } else {
            draw_progress_body(
                ui,
                state,
                item,
                &popup,
                &labels,
                false,
                active_tab,
                Some(settings_form),
            )
        }
    }
}

/// Tambahan tinggi dinamis di luar kartu dasar jendela progress (hash, error/verifying, note).
pub fn progress_extra_height(item: &DownloadItem) -> f32 {
    let mut extra = 0.0f32;
    if item
        .expected_hash
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        extra += 24.0;
    }
    if item
        .sha256
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        extra += 24.0;
    }
    if item.status == status::PAUSED || item.status == status::ERROR {
        extra += 26.0;
    }
    if let Some(err) = item
        .error_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let lines = (err.chars().count() as f32 / 72.0).ceil().clamp(1.0, 5.0);
        extra += 26.0 + lines * 16.0;
    } else if item.status == status::VERIFYING {
        extra += 42.0;
    } else if item
        .restart_reason
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        extra += 24.0;
    }
    extra
}

/// Gambar jendela progress/completed dan kembalikan [`TaskWindowAction`]
/// agar host app bisa menjalankan Pause/Resume, buka file/folder, atau menutup viewport.
pub fn draw_task_window_interactive(
    ui: &mut egui::Ui,
    state: &mut UiState,
    item: &DownloadItem,
) -> TaskWindowAction {
    state.tick_popup(item);

    let popup = state.popup_for(item).clone();
    let labels = buttons(&popup, item);

    let mut tab = TaskTab::Info;
    if popup.completed_view {
        draw_completed_body(ui, state, item, &labels)
    } else {
        let base_h = if popup.part_info_expanded {
            460.0
        } else {
            296.0
        };
        let needed_h = base_h + progress_extra_height(item);
        if ui.available_height() < needed_h {
            let mut action = TaskWindowAction::None;
            ui.scope(|ui| {
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                egui::ScrollArea::vertical()
                    .id_salt(("progress_outer_scroll", &item.id))
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        action = draw_progress_body(ui, state, item, &popup, &labels, true, &mut tab, None);
                    });
            });
            action
        } else {
            draw_progress_body(ui, state, item, &popup, &labels, false, &mut tab, None)
        }
    }
}

fn latency_color(p: &theme::Palette, latency_ms: Option<u32>) -> egui::Color32 {
    match latency_ms {
        Some(ms) if ms <= 80 => p.accent_success,
        Some(ms) if ms <= 200 => p.accent_paused,
        Some(_) => p.accent_danger,
        None => p.text_muted,
    }
}

fn header_tab_pill(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    icon_name: &str,
    label: &str,
    active: bool,
) -> bool {
    let (bg, fg, border) = if active {
        (p.bg_surface, p.text_primary, p.border_subtle)
    } else {
        (egui::Color32::TRANSPARENT, p.text_muted, egui::Color32::TRANSPARENT)
    };
    let resp = egui::Frame::new()
        .fill(bg)
        .stroke(egui::Stroke::new(1.0, border))
        .corner_radius(theme::RADIUS_TAB_HEADER)
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (icon_rect, _) =
                    ui.allocate_exact_size(egui::vec2(13.0, 13.0), egui::Sense::hover());
                icons::draw_icon(ui.painter(), icon_rect, icon_name, fg);
                let mut rt = egui::RichText::new(label).size(11.5).color(fg);
                if active {
                    rt = rt.strong();
                }
                ui.label(rt);
            });
        })
        .response;
    resp.interact(egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Panel progress: tab `Info` / `Settings`, kartu info
/// 2-kolom rata, pil meter gradien, bar tombol pil aksi, peta segmen & tabel segmen zebra.
#[allow(clippy::too_many_arguments)]
fn draw_progress_body(
    ui: &mut egui::Ui,
    state: &mut UiState,
    item: &DownloadItem,
    popup: &PopupState,
    labels: &[&'static str],
    in_outer_scroll: bool,
    active_tab: &mut TaskTab,
    mut settings_form: Option<&mut TaskSettingsForm>,
) -> TaskWindowAction {
    let p = theme::palette();
    let pct = item.progress_percent().clamp(0.0, 100.0);
    let time_secs = ui.input(|i| i.time);
    let verifying = item.status == status::VERIFYING;
    let active_parts = item
        .segments
        .iter()
        .filter(|s| s.status == status::RECEIVING || s.status == status::CONNECTING)
        .count();
    let total_parts = item.segments.len().max(item.max_connections.max(1) as usize);
    let mut refresh_requested = false;
    let mut settings_action = TaskWindowAction::None;

    // 1. Kartu Info / Settings utama.
    egui::Frame::new()
        .fill(p.bg_surface)
        .stroke(egui::Stroke::new(1.0, p.border_subtle))
        .corner_radius(theme::RADIUS_COMPLETED_CARD)
        .inner_margin(egui::Margin::same(0))
        .show(ui, |ui| {
            // Strip tab atas.
            egui::Frame::new()
                .fill(p.bg_header)
                .corner_radius(egui::CornerRadius {
                    nw: theme::RADIUS_COMPLETED_CARD as u8,
                    ne: theme::RADIUS_COMPLETED_CARD as u8,
                    sw: 0,
                    se: 0,
                })
                .inner_margin(egui::Margin::symmetric(12, 7))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if header_tab_pill(ui, p, "info", "Info", *active_tab == TaskTab::Info) {
                            *active_tab = TaskTab::Info;
                        }
                        if settings_form.is_some() {
                            ui.add_space(4.0);
                            if header_tab_pill(
                                ui,
                                p,
                                "settings",
                                "Settings",
                                *active_tab == TaskTab::Settings,
                            ) {
                                *active_tab = TaskTab::Settings;
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let pct_col = if item.status == status::ERROR {
                                p.accent_danger
                            } else if verifying {
                                p.accent_purple
                            } else if item.status == status::PAUSED {
                                p.accent_paused
                            } else if item.status == status::COMPLETED {
                                p.accent_success
                            } else {
                                p.accent_cyan
                            };
                            ui.label(
                                egui::RichText::new(format!("{:.1}%", pct))
                                    .size(14.5)
                                    .monospace()
                                    .color(pct_col)
                                    .strong(),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new(format!("{active_parts}/{total_parts} parts"))
                                    .size(11.5)
                                    .monospace()
                                    .color(p.text_muted),
                            );
                        });
                    });
                });

            if *active_tab == TaskTab::Settings {
                if let Some(form) = settings_form.as_deref_mut() {
                    settings_action = draw_settings_tab_content(ui, p, form);
                }
            } else {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let key_w = 72.0;
                    let meta_row = |ui: &mut egui::Ui,
                                    label: &str,
                                    add_val: &mut dyn FnMut(&mut egui::Ui)| {
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(key_w, 18.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.set_min_width(key_w);
                                    ui.label(
                                        egui::RichText::new(label)
                                            .size(11.5)
                                            .color(p.text_muted),
                                    );
                                },
                            );
                            add_val(ui);
                        });
                    };

                    // Name
                    meta_row(ui, "Name:", &mut |ui| {
                        let (cat_icon, cat_tint) =
                            icons::category_icon_and_tint(&item.category, p);
                        let (irec, _) = ui.allocate_exact_size(
                            egui::vec2(14.0, 14.0),
                            egui::Sense::hover(),
                        );
                        icons::draw_icon(ui.painter(), irec, cat_icon, cat_tint);
                        let name_resp = ui.add(
                            egui::Label::new(
                                egui::RichText::new(&item.file_name)
                                    .size(12.5)
                                    .color(p.text_primary)
                                    .strong(),
                            )
                            .truncate(),
                        );
                        name_resp.on_hover_text(&item.file_name);
                    });

                    // URL
                    meta_row(ui, "URL:", &mut |ui| {
                        let url_resp = ui.add(
                            egui::Label::new(
                                egui::RichText::new(&item.url)
                                    .size(11.0)
                                    .color(p.text_muted),
                            )
                            .truncate(),
                        );
                        url_resp.on_hover_text(&item.url);
                    });

                    // Status + Resume support
                    meta_row(ui, "Status:", &mut |ui| {
                        if verifying {
                            widgets::status_dot(
                                ui,
                                p,
                                &format!(
                                    "Verifying file integrity{}",
                                    widgets::verifying_dots(time_secs)
                                ),
                            );
                        } else {
                            widgets::status_dot(ui, p, &item.status);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (r_txt, r_fg, r_bg) = if item.supports_range {
                                (
                                    "Resume: Yes",
                                    p.accent_success,
                                    egui::Color32::from_rgba_unmultiplied(52, 199, 89, 24),
                                )
                            } else {
                                (
                                    "Resume: No",
                                    p.accent_warn,
                                    egui::Color32::from_rgba_unmultiplied(245, 158, 11, 24),
                                )
                            };
                            widgets::badge_pill(ui, r_txt, r_fg, r_bg, p.border_subtle);
                        });
                    });

                    // Server Location + Latency
                    meta_row(ui, "Server:", &mut |ui| {
                        let (grect, _) = ui.allocate_exact_size(
                            egui::vec2(12.0, 12.0),
                            egui::Sense::hover(),
                        );
                        icons::draw_icon(ui.painter(), grect, "globe", p.accent_cyan);
                        let loc = server_location_label(item);
                        let lat_col = latency_color(p, item.latency_ms);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            widgets::badge_pill(
                                ui,
                                &format!("Latency: {}", latency_label(item)),
                                lat_col,
                                p.bg_header,
                                p.border_subtle,
                            );
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&loc)
                                                .size(11.5)
                                                .color(p.accent_cyan),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&loc);
                                },
                            );
                        });
                    });

                    // Transfer + Speed/ETA rows (paritas DownloadProgressForm.cs 6 baris rata)
                    let rem = (item.total_bytes - item.downloaded_bytes).max(0);
                    let eta = if item.status == status::COMPLETED {
                        "0 sec".to_string()
                    } else {
                        format!("{} left", format_eta(rem, item.speed_bps))
                    };
                    let total_str = if item.total_bytes > 0 {
                        format_bytes(item.total_bytes)
                    } else {
                        "Unknown".to_string()
                    };
                    meta_row(ui, "Transfer:", &mut |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} / {}",
                                format_bytes(item.downloaded_bytes),
                                total_str
                            ))
                            .size(12.0)
                            .color(p.text_primary),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!("Size: {total_str}"))
                                    .size(11.5)
                                    .color(p.text_secondary),
                            );
                        });
                    });
                    meta_row(ui, "Speed:", &mut |ui| {
                        if verifying {
                            ui.label(
                                egui::RichText::new("Checking integrity...")
                                    .size(12.0)
                                    .color(p.accent_purple)
                                    .strong(),
                            );
                        } else {
                            ui.label(
                                egui::RichText::new(format_speed(item.speed_bps))
                                    .size(12.0)
                                    .color(p.accent_cyan)
                                    .strong(),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    egui::RichText::new(format!("ETA: {eta}"))
                                        .size(11.5)
                                        .color(p.text_secondary),
                                );
                            });
                        }
                    });

                    if let Some(exp) = item
                        .expected_hash
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        meta_row(ui, "Expected:", &mut |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(exp)
                                        .size(11.0)
                                        .monospace()
                                        .color(p.text_secondary),
                                )
                                .truncate(),
                            )
                            .on_hover_text(exp);
                        });
                    }
                    if let Some(sha) = item
                        .sha256
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        meta_row(ui, "SHA-256:", &mut |ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Copy").clicked() {
                                    ui.ctx().copy_text(sha.to_string());
                                }
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(sha)
                                                    .size(11.0)
                                                    .monospace()
                                                    .color(p.text_secondary),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(sha);
                                    },
                                );
                            });
                        });
                    }

                    if item.status == status::PAUSED || item.status == status::ERROR {
                        meta_row(ui, "Address:", &mut |ui| {
                            if ui.small_button("Refresh Download Address...").clicked() {
                                refresh_requested = true;
                            }
                        });
                    }

                    if let Some(err) = item
                        .error_message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        ui.add_space(6.0);
                        let err_bg = if theme::is_light() {
                            egui::Color32::from_rgb(252, 236, 236)
                        } else {
                            egui::Color32::from_rgb(48, 26, 30)
                        };
                        egui::Frame::new()
                            .fill(err_bg)
                            .stroke(egui::Stroke::new(1.0, p.accent_danger))
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(err)
                                        .size(11.5)
                                        .color(p.accent_danger),
                                );
                            });
                    } else if verifying {
                        ui.add_space(6.0);
                        let msg = if item
                            .expected_hash
                            .as_deref()
                            .is_some_and(|h| !h.trim().is_empty())
                        {
                            "Download reached 100%. Flushing to disk and verifying checksum..."
                        } else {
                            "Download reached 100%. Flushing to disk and verifying file integrity (SHA-256)..."
                        };
                        egui::Frame::new()
                            .fill(p.accent_soft)
                            .stroke(egui::Stroke::new(1.0, p.accent_purple))
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(msg)
                                        .size(11.5)
                                        .color(p.accent_on_surface),
                                );
                            });
                    } else if let Some(reason) = item
                        .restart_reason
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(format!("Note: {reason}"))
                                .size(11.5)
                                .color(p.accent_warn),
                        );
                    }
                });
            }
        });

    if *active_tab == TaskTab::Settings {
        return settings_action;
    }

    // 2. Bilah progress pill penuh di luar kartu (paritas DownloadProgressForm.cs:316-326).
    ui.add_space(8.0);
    if verifying {
        widgets::verifying_meter_rule(ui, p, time_secs);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
    } else {
        widgets::meter_rule(ui, p, (pct / 100.0) as f32);
    }

    ui.add_space(8.0);
    let mut action = draw_action_buttons(ui, state, item, Some(popup), labels);
    if refresh_requested && action == TaskWindowAction::None {
        action = TaskWindowAction::RefreshUrl;
    }

    if popup.part_info_expanded {
        ui.add_space(8.0);
        draw_segment_table(ui, item, in_outer_scroll);
    }

    action
}

/// Isi tab Settings inline di dalam jendela progress unduhan.
fn draw_settings_tab_content(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    form: &mut TaskSettingsForm,
) -> TaskWindowAction {
    let mut action = TaskWindowAction::None;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;

            // Speed Limiter (Mbps)
            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(140.0, 22.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(
                            egui::RichText::new("Speed limit (Mbps)")
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                    },
                );
                let prev = form.speed_limit_mbps.clone();
                widgets::text_field_sized(ui, p, "0 = Unlimited (e.g. 10 or 2.5)", &mut form.speed_limit_mbps, 160.0);
                if form.speed_limit_mbps != prev {
                    form.dirty = true;
                    form.validation_error = None;
                }
                ui.label(
                    egui::RichText::new("0 = Unlimited")
                        .size(11.0)
                        .color(p.text_muted),
                );
            });

            // Connections + Max concurrent
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(140.0, 22.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(
                            egui::RichText::new("Connections")
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                    },
                );
                if ui
                    .add(
                        egui::DragValue::new(&mut form.connections)
                            .range(dialogs::MIN_CONNECTIONS..=dialogs::MAX_CONNECTIONS),
                    )
                    .changed()
                {
                    form.dirty = true;
                }
                ui.add_space(20.0);
                ui.label(
                    egui::RichText::new("Max concurrent")
                        .size(12.0)
                        .color(p.text_secondary),
                );
                if ui
                    .add(egui::DragValue::new(&mut form.max_concurrent_downloads).range(1..=16))
                    .changed()
                {
                    form.dirty = true;
                }
            });

            // Simplified Proxy URL
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(140.0, 22.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(
                            egui::RichText::new("Proxy URL")
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                    },
                );
                let prev = form.proxy_url.clone();
                let w = ui.available_width().max(180.0);
                widgets::text_field_sized(
                    ui,
                    p,
                    "Optional: http://host:port or socks5://host:port",
                    &mut form.proxy_url,
                    w,
                );
                if form.proxy_url != prev {
                    form.dirty = true;
                    form.validation_error = None;
                }
            });

            // Options checkboxes
            ui.separator();
            ui.columns(2, |cols| {
                if cols[0]
                    .checkbox(
                        &mut form.open_progress_on_capture,
                        "Open progress window on start",
                    )
                    .changed()
                {
                    form.dirty = true;
                }
                if cols[0]
                    .checkbox(
                        &mut form.show_completion_popup,
                        "Show completion popup",
                    )
                    .changed()
                {
                    form.dirty = true;
                }
                if cols[0]
                    .checkbox(
                        &mut form.ask_before_capture,
                        "Confirm browser captures",
                    )
                    .changed()
                {
                    form.dirty = true;
                }
                if cols[1]
                    .checkbox(&mut form.use_temp_part_file, "Use .hfpart temp file")
                    .changed()
                {
                    form.dirty = true;
                }
                if cols[1]
                    .checkbox(
                        &mut form.auto_resume_on_network_restore,
                        "Auto-resume on reconnect",
                    )
                    .changed()
                {
                    form.dirty = true;
                }
            });

            if let Some(err) = &form.validation_error {
                ui.label(
                    egui::RichText::new(err)
                        .size(11.0)
                        .color(p.accent_danger),
                );
            }

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if widgets::action_pill_button(
                    ui,
                    p,
                    Some("settings"),
                    "More...",
                    widgets::ButtonKind::Ghost,
                    true,
                    egui::vec2(92.0, 32.0),
                )
                .clicked()
                {
                    action = TaskWindowAction::OpenMoreSettings(Box::new(form.clone()));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if widgets::action_pill_button(
                        ui,
                        p,
                        Some("check"),
                        "Apply",
                        widgets::ButtonKind::Primary,
                        true,
                        egui::vec2(90.0, 32.0),
                    )
                    .clicked()
                    {
                        match form.validate() {
                            Ok(_) => {
                                form.validation_error = None;
                                action = TaskWindowAction::ApplySettings(Box::new(form.clone()));
                            }
                            Err(err) => {
                                form.validation_error = Some(err);
                            }
                        }
                    }
                    if widgets::action_pill_button(
                        ui,
                        p,
                        None,
                        "Reset",
                        widgets::ButtonKind::Ghost,
                        true,
                        egui::vec2(82.0, 32.0),
                    )
                    .clicked()
                    {
                        action = TaskWindowAction::ResetSettings;
                    }
                });
            });
        });
    action
}

/// Panel completed (`600x280`): kartu ringkasan rapi 2-kolom + pil tombol.
fn draw_completed_body(
    ui: &mut egui::Ui,
    state: &mut UiState,
    item: &DownloadItem,
    labels: &[&'static str],
) -> TaskWindowAction {
    let p = theme::palette();

    widgets::card(
        ui,
        p,
        theme::RADIUS_COMPLETED_CARD,
        p.bg_surface,
        |ui| {
            // Header row: check badge + Completed title + Category badge
            ui.horizontal(|ui| {
                let (crect, _) =
                    ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                icons::draw_icon(ui.painter(), crect, "finished", p.accent_success);
                ui.label(
                    egui::RichText::new(completed_title(item))
                        .size(13.5)
                        .color(p.accent_success)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cat = completed_category(item);
                    let (_, cat_col) = icons::category_icon_and_tint(&cat, p);
                    widgets::badge_pill(ui, &cat, cat_col, p.bg_elevated, cat_col);
                });
            });

            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&item.file_name)
                        .size(14.0)
                        .color(p.text_primary)
                        .strong(),
                )
                .truncate(),
            );
            ui.add_space(6.0);

            // Inset card 2-pasangan metrik + baris penuh Server & Saved to (paritas DownloadProgressForm.cs).
            egui::Frame::new()
                .fill(p.bg_canvas)
                .stroke(egui::Stroke::new(1.0, p.border_subtle))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    let path = if item.save_path.is_empty() {
                        "-"
                    } else {
                        item.save_path.as_str()
                    };
                    let loc = server_location_label(item);
                    let kv_row = |ui: &mut egui::Ui,
                                  key_w: f32,
                                  k: &str,
                                  v: &str,
                                  vc: egui::Color32,
                                  bold: bool| {
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(key_w, 16.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.set_min_width(key_w);
                                    ui.label(egui::RichText::new(k).size(11.0).color(p.text_muted));
                                },
                            );
                            let mut rich = egui::RichText::new(v).size(11.0).color(vc);
                            if bold {
                                rich = rich.strong();
                            }
                            ui.add(egui::Label::new(rich).truncate()).on_hover_text(v);
                        });
                    };
                    ui.columns(2, |cols| {
                        cols[0].spacing_mut().item_spacing.y = 3.0;
                        cols[1].spacing_mut().item_spacing.y = 3.0;
                        kv_row(&mut cols[0], 78.0, "File size", &completed_size(item), p.text_primary, true);
                        kv_row(&mut cols[0], 78.0, "Avg speed", &completed_speed_label(item), p.accent_cyan, true);

                        kv_row(&mut cols[1], 88.0, "Transfer time", &completed_duration_label(item), p.text_primary, false);
                        kv_row(&mut cols[1], 88.0, "Latency", &latency_label(item), latency_color(p, item.latency_ms), true);
                    });
                    kv_row(ui, 78.0, "Server", &loc, p.text_secondary, false);
                    kv_row(ui, 78.0, "Saved to", path, p.text_secondary, false);
                    if let Some(exp) = item
                        .expected_hash
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        kv_row(ui, 78.0, "Expected", exp, p.text_muted, false);
                    }
                    if let Some(sha) = item
                        .sha256
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(78.0, 16.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.set_min_width(78.0);
                                    ui.label(
                                        egui::RichText::new("SHA-256")
                                            .size(11.0)
                                            .color(p.text_muted),
                                    );
                                },
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Copy").clicked() {
                                    ui.ctx().copy_text(sha.to_string());
                                }
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(sha)
                                                    .size(10.5)
                                                    .monospace()
                                                    .color(p.text_secondary),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(sha);
                                    },
                                );
                            });
                        });
                    }
                });

            if !open_file_enabled(item) {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let (irect, _) =
                        ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                    icons::draw_icon(ui.painter(), irect, "info", p.accent_warn);
                    ui.label(
                        egui::RichText::new("File not found at destination folder.")
                            .size(11.0)
                            .color(p.accent_warn),
                    );
                });
            }
        },
    );

    ui.add_space(8.0);
    draw_action_buttons(ui, state, item, None, labels)
}

#[derive(Clone, Copy)]
struct ActionBtnMode {
    part_expanded: bool,
    is_completed: bool,
}

/// Baris tombol aksi pil dengan ikon vektor; aksi buka diteruskan ke `UiState::open_action`.
fn render_action_button(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    state: &mut UiState,
    item: &DownloadItem,
    label: &str,
    mode: ActionBtnMode,
    out: &mut TaskWindowAction,
) {
    match label {
        "Part Info" => {
            let icon = if mode.part_expanded {
                "chevron_up"
            } else {
                "chevron_down"
            };
            if widgets::action_pill_button(
                ui,
                p,
                Some(icon),
                label,
                widgets::ButtonKind::Ghost,
                true,
                egui::vec2(96.0, 32.0),
            )
            .clicked()
            {
                let st = state.popup_for(item);
                st.part_info_expanded = !st.part_info_expanded;
            }
        }
        "Open file" => {
            let enabled = open_file_enabled(item);
            let kind = if mode.is_completed {
                widgets::ButtonKind::Primary
            } else {
                widgets::ButtonKind::Ghost
            };
            if widgets::action_pill_button(
                ui,
                p,
                Some("general"),
                label,
                kind,
                enabled,
                egui::vec2(96.0, 32.0),
            )
            .clicked()
            {
                let _ = state.open_action(&item.id, OpenKind::File);
                *out = TaskWindowAction::OpenFile;
            }
        }
        "Open folder" => {
            if widgets::action_pill_button(
                ui,
                p,
                Some("folder"),
                label,
                widgets::ButtonKind::Ghost,
                true,
                egui::vec2(106.0, 32.0),
            )
            .clicked()
            {
                let _ = state.open_action(&item.id, OpenKind::Folder);
                *out = TaskWindowAction::OpenFolder;
            }
        }
        "Pause" | "Resume" => {
            let enabled = pause_button_enabled(item);
            let (icon, kind) = if label == "Resume" {
                ("play", widgets::ButtonKind::Primary)
            } else {
                ("pause", widgets::ButtonKind::Ghost)
            };
            if widgets::action_pill_button(
                ui,
                p,
                Some(icon),
                label,
                kind,
                enabled,
                egui::vec2(94.0, 32.0),
            )
            .clicked()
            {
                *out = TaskWindowAction::TogglePauseResume;
            }
        }
        "Details >>" => {
            if widgets::action_pill_button(
                ui,
                p,
                Some("info"),
                label,
                widgets::ButtonKind::Ghost,
                true,
                egui::vec2(96.0, 32.0),
            )
            .clicked()
            {
                let popup = state.popup_for(item);
                popup.manual_details = true;
                popup.completed_view = false;
            }
        }
        "Close" => {
            if widgets::action_pill_button(
                ui,
                p,
                None,
                label,
                widgets::ButtonKind::Ghost,
                true,
                egui::vec2(78.0, 32.0),
            )
            .clicked()
            {
                state.popup_for(item).visible = false;
                *out = TaskWindowAction::Close;
            }
        }
        _ => {
            let _ = widgets::action_pill_button(
                ui,
                p,
                None,
                label,
                widgets::ButtonKind::Ghost,
                true,
                egui::vec2(82.0, 32.0),
            )
            .clicked();
        }
    }
}

fn draw_action_buttons(
    ui: &mut egui::Ui,
    state: &mut UiState,
    item: &DownloadItem,
    popup: Option<&PopupState>,
    labels: &[&'static str],
) -> TaskWindowAction {
    let p = theme::palette();
    let mut out = TaskWindowAction::None;
    let is_completed = popup.is_none();
    let part_expanded = popup.map(|s| s.part_info_expanded).unwrap_or(false);
    let mode = ActionBtnMode {
        part_expanded,
        is_completed,
    };

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if is_completed {
            // Completed view: Open file | Open folder | Close di kiri, Details >> di ujung kanan.
            let left_labels: Vec<&&str> = labels.iter().filter(|l| **l != "Details >>").collect();
            let right_labels: Vec<&&str> = labels.iter().filter(|l| **l == "Details >>").collect();
            for label in left_labels {
                render_action_button(ui, p, state, item, label, mode, &mut out);
            }
            if !right_labels.is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for label in right_labels.into_iter().rev() {
                        render_action_button(ui, p, state, item, label, mode, &mut out);
                    }
                });
            }
        } else {
            // Progress view: Part Info di kiri; Open file | Open folder | Pause | Close rata kanan.
            let left_labels: Vec<&&str> = labels.iter().filter(|l| **l == "Part Info").collect();
            let right_labels: Vec<&&str> = labels.iter().filter(|l| **l != "Part Info").collect();
            for label in left_labels {
                render_action_button(ui, p, state, item, label, mode, &mut out);
            }
            if !right_labels.is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for label in right_labels.into_iter().rev() {
                        render_action_button(ui, p, state, item, label, mode, &mut out);
                    }
                });
            }
        }
    });

    out
}

/// Peta segmen live + tabel segmen zebra: header `SEGMENT_COLUMNS` + baris
/// `segment_rows(item)`; bila tanpa segmen tampilkan `SEGMENTS_EMPTY_TEXT`.
fn draw_segment_table(ui: &mut egui::Ui, item: &DownloadItem, in_outer_scroll: bool) {
    let p = theme::palette();

    widgets::card(ui, p, theme::RADIUS_SEGMENTS_CARD, p.bg_surface, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Segment Map")
                    .size(11.5)
                    .color(p.text_secondary)
                    .strong(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (dot_col, txt) in [
                    (p.accent_success, "Done"),
                    (p.accent_cyan, "Receiving"),
                    (p.accent_paused, "Active Tip"),
                ] {
                    ui.label(egui::RichText::new(txt).size(10.5).color(p.text_muted));
                    let (drect, _) =
                        ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                    ui.painter().circle_filled(drect.center(), 3.5, dot_col);
                }
            });
        });

        ui.add_space(4.0);
        let (strip_rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 12.0),
            egui::Sense::hover(),
        );
        widgets::segment_strip_animated(ui.painter(), strip_rect, p, Some(item), ui.input(|i| i.time));
        ui.add_space(8.0);

        let inner_w = (ui.available_width() - 28.0).max(320.0);
        let base_total: f32 = SEGMENT_COLUMNS.iter().map(|c| c.1).sum();
        let col_widths: [f32; 5] = SEGMENT_COLUMNS.map(|(_, w)| (w / base_total) * inner_w);

        // Header kolom dalam frame `bg_header` penuh selebar kartu.
        egui::Frame::new()
            .fill(p.bg_header)
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(6, 5))
            .show(ui, |ui| {
                ui.set_min_width(inner_w);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for ((name, _), w) in SEGMENT_COLUMNS.iter().zip(col_widths.iter()) {
                        ui.allocate_ui_with_layout(
                            egui::vec2(*w, 16.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_width(*w);
                                ui.label(
                                    egui::RichText::new(*name)
                                        .size(11.5)
                                        .color(p.text_secondary)
                                        .strong(),
                                );
                            },
                        );
                    }
                });
            });

        let rows = segment_rows(item);
        if rows.is_empty() {
            ui.add_space(10.0);
            ui.centered_and_justified(|ui| {
                ui.label(egui::RichText::new(SEGMENTS_EMPTY_TEXT).color(p.text_muted));
            });
            return;
        }

        let scroll_h = if in_outer_scroll {
            (rows.len() as f32 * 26.0 + 8.0).clamp(96.0, 180.0)
        } else {
            (ui.available_height() - 14.0).max(52.0)
        };
        ui.scope(|ui| {
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            egui::ScrollArea::vertical()
                .id_salt(("segment_rows", &item.id))
                .max_height(scroll_h)
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (ridx, row) in rows.iter().enumerate() {
                        let row_bg = if ridx % 2 == 1 {
                            p.bg_row_alt
                        } else {
                            egui::Color32::TRANSPARENT
                        };
                        egui::Frame::new()
                            .fill(row_bg)
                            .inner_margin(egui::Margin::symmetric(6, 4))
                            .show(ui, |ui| {
                                ui.set_min_width(inner_w);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    for (i, w) in col_widths.iter().enumerate() {
                                        let color = if i == 1 {
                                            theme::status_accent(&row[i])
                                        } else if i == 4 && row[i] != "-" && row[i] != "0 B/s" {
                                            p.accent_cyan
                                        } else {
                                            p.text_primary
                                        };
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(*w, 17.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(*w);
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(row[i].clone())
                                                            .size(11.5)
                                                            .color(color),
                                                    )
                                                    .truncate(),
                                                );
                                            },
                                        );
                                    }
                                });
                            });
                    }
                });
        });
    });
}
