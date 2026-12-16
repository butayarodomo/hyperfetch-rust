//! Widget dasar HyperFetch (egui) — port langsung `src/DarkTheme.cs` dan
//! `src/CustomControls.cs`.
//!
//! Sumber kebenaran warna/bentuk adalah kode C# (baca saja):
//! - varian tombol: `CreateRoundedActionButton` (`DarkTheme.cs:186-218`);
//! - pembesaran warna hover: `Brighten` (`DarkTheme.cs:170-176`);
//! - radius kotak teks 8: `CreateRoundedTextBox` (`DarkTheme.cs:312-321`);
//! - `MeterRule`: tinggi 14, radius `h * 0.5` (`CustomControls.cs:288-308`).
//!
//! Semua fungsi murni (tak menyentuh state global) kecuali warna hover Danger yang
//! bergantung mode tema (`theme::is_light`), sama seperti C# memakai `IsLightMode`.

use egui::{vec2, Align2, Color32, FontId, Pos2, Rect, Response, Sense, Stroke};

use crate::models::{status, DownloadItem};

use super::{icons, theme};

/// Varian tombol bulat; paritas `DarkTheme.CreateRoundedActionButton`
/// (`DarkTheme.cs:194-214`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    /// `bg == AccentPrimary || bg == AccentActive`.
    Primary,
    /// `bg == AccentDanger`.
    Danger,
    /// Varian lainnya (termasuk `BgHeader`/`BgElevated`).
    Ghost,
}

/// `Brighten(color, amount)` paritas `DarkTheme.cs:170-176`: tiap kanal
/// `c + (255 - c) * amount` lalu **dibulatkan** dan dijepit ke `0..=255`.
///
/// Catatan: kode C# memakai cast `(int)` yang **memotong** (truncate) ke bawah; port ini
/// membulatkan ke terdekat sesuai kontrak task (mis. `118.6 -> 119`, `30.6 -> 31`).
pub fn brighten(c: Color32, amount: f32) -> Color32 {
    fn channel(v: u8, amount: f32) -> u8 {
        let v = v as f32;
        (v + (255.0 - v) * amount).round().clamp(0.0, 255.0) as u8
    }
    Color32::from_rgb(
        channel(c.r(), amount),
        channel(c.g(), amount),
        channel(c.b(), amount),
    )
}

/// Varian tombol dari warna latar; paritas `CreateRoundedActionButton`
/// (`DarkTheme.cs:194-214`).
pub fn button_kind(bg: Color32, p: &theme::Palette) -> ButtonKind {
    if bg == p.accent_primary || bg == p.accent_active {
        ButtonKind::Primary
    } else if bg == p.accent_danger {
        ButtonKind::Danger
    } else {
        ButtonKind::Ghost
    }
}

/// Warna tombol (base, hover, foreground) per varian; paritas
/// `CreateRoundedActionButton` (`DarkTheme.cs:194-214`).
///
/// - `Primary`: base `accent_primary`, hover `accent_primary` dicerahkan 12%, fg `accent_ink`.
/// - `Danger`: base transparan, hover `(52,28,32)` gelap / `(250,232,232)` terang, fg `accent_danger`.
/// - `Ghost`: base `bg_header`, hover `hover_wash`, fg `text_primary`.
pub fn button_colors(kind: ButtonKind, p: &theme::Palette) -> (Color32, Color32, Color32) {
    match kind {
        ButtonKind::Primary => (
            p.accent_primary,
            brighten(p.accent_primary, 0.12),
            p.accent_ink,
        ),
        ButtonKind::Danger => {
            let hover = if theme::is_light() {
                Color32::from_rgb(250, 232, 232)
            } else {
                Color32::from_rgb(52, 28, 32)
            };
            (Color32::TRANSPARENT, hover, p.accent_danger)
        }
        ButtonKind::Ghost => (p.bg_header, p.hover_wash, p.text_primary),
    }
}

/// Jepit rasio meter ke `0.0..=1.0`; `NaN` -> `0.0`.
pub fn clamp_ratio(r: f32) -> f32 {
    if r.is_nan() {
        0.0
    } else {
        r.clamp(0.0, 1.0)
    }
}

/// Batang meter (`CustomControls.cs:283-340`): tinggi `theme::METER_HEIGHT` (14),
/// radius `METER_HEIGHT * 0.5`, track `bg_elevated`, isi `accent_on_surface`.
pub fn meter_rule(ui: &mut egui::Ui, p: &theme::Palette, ratio: f32) {
    let r = clamp_ratio(ratio);
    let w = ui.available_width().max(1.0);
    let (rect, _resp) = ui.allocate_exact_size(
        egui::vec2(w, theme::METER_HEIGHT),
        Sense::hover(),
    );
    gradient_meter(
        ui.painter(),
        rect,
        r,
        p.accent_cyan,
        p.accent_purple,
        p.bg_elevated,
        Some(p.border_subtle),
    );
}

/// Titik status berwarna + label. Warna titik dari `theme::status_accent(status)`.
pub fn status_dot(ui: &mut egui::Ui, p: &theme::Palette, status: &str) {
    let color = theme::status_accent(status);
    let diameter = 8.0;
    ui.horizontal(|ui| {
        let (rect, _resp) = ui.allocate_exact_size(egui::vec2(diameter, diameter), Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), diameter * 0.5, color);
        ui.colored_label(p.text_secondary, status);
    });
}

/// Kartu bersudut: bingkai `fill` + garis `border_subtle`, radius `radius`, lalu
/// isi `add`. Paritas `RoundedCardPanel`.
pub fn card(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    radius: f32,
    fill: Color32,
    add: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, p.border_subtle))
        .corner_radius(radius)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width().max(0.0));
            add(ui);
        });
}

/// Kotak teks satu baris dengan hint. Paritas `CreateRoundedTextBox`
/// (`DarkTheme.cs:312-321`): radius `theme::RADIUS_TEXT_BOX` (8), latar `bg_canvas`,
/// teks `text_primary`.
pub fn text_field(ui: &mut egui::Ui, p: &theme::Palette, hint: &str, text: &mut String) {
    egui::Frame::new()
        .fill(p.bg_canvas)
        .stroke(egui::Stroke::new(1.0, p.border_subtle))
        .corner_radius(theme::RADIUS_TEXT_BOX)
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(text)
                    .hint_text(hint)
                    .frame(egui::Frame::NONE)
                    .text_color(p.text_primary)
                    .desired_width(f32::INFINITY),
            );
        });
}

/// Kotak teks satu baris berlebar eksplisit untuk tata letak horizontal bersama kontrol lain.
pub fn text_field_sized(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    hint: &str,
    text: &mut String,
    width: f32,
) {
    let inner_w = (width - 24.0).max(40.0);
    egui::Frame::new()
        .fill(p.bg_canvas)
        .stroke(egui::Stroke::new(1.0, p.border_subtle))
        .corner_radius(theme::RADIUS_TEXT_BOX)
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(text)
                    .hint_text(hint)
                    .frame(egui::Frame::NONE)
                    .text_color(p.text_primary)
                    .desired_width(inner_w),
            );
        });
}

/// Pil meteran progres dengan gradien horizontal (cyan -> purple saat aktif, atau
/// warna solid saat completed/paused).
pub fn gradient_meter(
    painter: &egui::Painter,
    rect: Rect,
    ratio: f32,
    left: Color32,
    right: Color32,
    track: Color32,
    border: Option<Color32>,
) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let radius = rect.height() * 0.5;
    painter.rect_filled(rect, radius, track);
    if let Some(stroke_col) = border {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, stroke_col),
            egui::StrokeKind::Inside,
        );
    }
    let ratio = clamp_ratio(ratio);
    if ratio > 0.001 {
        let min_fill = rect.height().min(rect.width());
        let fill_w = (rect.width() * ratio).max(min_fill).min(rect.width());
        let fill_rect = Rect::from_min_size(rect.min, vec2(fill_w, rect.height()));
        icons::paint_gradient_rounded_rect(painter, fill_rect, radius, left, right);
    }
}

/// Titik animasi `"."`, `".."`, `"..."` saat fase verifikasi berjalan.
pub fn verifying_dots(time_secs: f64) -> &'static str {
    match ((time_secs.max(0.0) * 2.5) as usize) % 3 {
        0 => ".",
        1 => "..",
        _ => "...",
    }
}

/// Bilah meteran 100% beranimasi kilau (shimmer) untuk tahap verifikasi/hashing.
pub fn verifying_meter(
    painter: &egui::Painter,
    rect: Rect,
    p: &theme::Palette,
    time_secs: f64,
    border: Option<Color32>,
) {
    gradient_meter(
        painter,
        rect,
        1.0,
        p.accent_cyan,
        p.accent_purple,
        p.bg_elevated,
        border,
    );
    if rect.width() <= 4.0 || rect.height() <= 2.0 {
        return;
    }
    let radius = rect.height() * 0.5;
    let phase = (time_secs.max(0.0) * 0.85).fract() as f32;
    let band_w = (rect.width() * 0.28).max(18.0);
    let band_x = rect.min.x - band_w + phase * (rect.width() + band_w);
    let band_rect = Rect::from_min_size(Pos2::new(band_x, rect.min.y), vec2(band_w, rect.height()));
    let inner_w = band_w * 0.45;
    let inner_rect = Rect::from_min_size(
        Pos2::new(band_x + (band_w - inner_w) * 0.5, rect.min.y),
        vec2(inner_w, rect.height()),
    );
    let clipped = painter.with_clip_rect(rect);
    clipped.rect_filled(band_rect, radius, Color32::from_rgba_unmultiplied(255, 255, 255, 55));
    clipped.rect_filled(inner_rect, radius, Color32::from_rgba_unmultiplied(255, 255, 255, 100));
}

/// Versi penuh `meter_rule` dengan animasi shimmer untuk status `Verifying`.
pub fn verifying_meter_rule(ui: &mut egui::Ui, p: &theme::Palette, time_secs: f64) {
    let w = ui.available_width().max(1.0);
    let (rect, _resp) = ui.allocate_exact_size(
        egui::vec2(w, theme::METER_HEIGHT),
        Sense::hover(),
    );
    verifying_meter(ui.painter(), rect, p, time_secs, Some(p.border_subtle));
}

/// Pil pencarian header (`Search in the List` + ikon kaca pembesar di kiri).
pub fn search_pill(ui: &mut egui::Ui, p: &theme::Palette, hint: &str, text: &mut String, width: f32) {
    ui.allocate_ui_with_layout(
        vec2(width, 28.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_size(vec2(width, 28.0));
            ui.set_max_size(vec2(width, 28.0));
            let rect = ui.max_rect();
            let painter = ui.painter();
            painter.rect_filled(rect, 14.0, p.bg_surface);
            painter.rect_stroke(
                rect,
                14.0,
                Stroke::new(1.0, p.border_subtle),
                egui::StrokeKind::Inside,
            );

            let icon_rect =
                Rect::from_center_size(Pos2::new(rect.min.x + 15.0, rect.center().y), vec2(13.0, 13.0));
            icons::draw_icon(painter, icon_rect, "search", p.text_muted);

            ui.add_space(30.0);
            let edit_w = (width - 40.0).max(40.0);
            ui.add_sized(
                vec2(edit_w, 28.0),
                egui::TextEdit::singleline(text)
                    .hint_text(egui::RichText::new(hint).size(11.5).color(p.text_muted))
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO)
                    .align(egui::Align2::LEFT_CENTER)
                    .font(FontId::proportional(11.5))
                    .text_color(p.text_primary)
                    .desired_width(edit_w),
            );
        },
    );
}

/// Tombol utama `Add URL` berbentuk pil: ikon tautan di kiri, label teks, dan badge
/// gradien cyan -> purple dengan ikon cloud-download putih di sisi kanan.
pub fn add_url_pill_button(ui: &mut egui::Ui, p: &theme::Palette, label: &str) -> Response {
    let desired = vec2(128.0, 38.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let hovered = resp.hovered();
    let painter = ui.painter();

    let bg = if hovered {
        brighten(p.bg_elevated, 0.14)
    } else {
        p.bg_elevated
    };
    let border = if hovered { p.accent_primary } else { p.border_strong };
    let r = desired.y * 0.5;
    painter.rect_filled(rect, r, bg);
    painter.rect_stroke(rect, r, Stroke::new(1.0, border), egui::StrokeKind::Inside);

    // Ikon link di kiri.
    let link_rect = Rect::from_center_size(Pos2::new(rect.min.x + 18.0, rect.center().y), vec2(15.0, 15.0));
    icons::draw_icon(painter, link_rect, "link", p.accent_cyan);

    // Label teks "Add URL".
    let label_pos = Pos2::new(rect.min.x + 31.0, rect.center().y);
    painter.text(
        label_pos,
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.5),
        p.text_primary,
    );

    // Badge gradien cyan -> purple berbentuk lingkaran presisi (30x30) dengan ikon awan unduh.
    let badge_size = (rect.height() - 8.0).max(20.0);
    let badge_rect = Rect::from_center_size(
        Pos2::new(rect.max.x - 4.0 - badge_size * 0.5, rect.center().y),
        vec2(badge_size, badge_size),
    );
    let left_col = if hovered { brighten(p.accent_cyan, 0.10) } else { p.accent_cyan };
    let right_col = if hovered { brighten(p.accent_purple, 0.10) } else { p.accent_purple };
    icons::paint_gradient_rounded_rect(painter, badge_rect, badge_size * 0.5, left_col, right_col);

    let cloud_rect = Rect::from_center_size(badge_rect.center(), vec2(17.0, 17.0));
    icons::draw_icon(painter, cloud_rect, "cloud_down", Color32::WHITE);

    resp
}

/// Tombol toolbar kompak (ikon di atas label teks kecil, tanpa kotak solid saat diam).
pub fn icon_toolbar_button(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    label: &str,
    icon_name: &str,
    accent: Option<Color32>,
    enabled: bool,
) -> Response {
    let label_font = FontId::proportional(10.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), label_font.clone(), Color32::WHITE);
    let w = (galley.size().x + 20.0).max(62.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 42.0), sense);
    let hovered = enabled && resp.hovered();
    let painter = ui.painter();

    if hovered {
        painter.rect_filled(rect, 8.0, p.hover_wash);
        painter.rect_stroke(
            rect,
            8.0,
            Stroke::new(1.0, p.border_subtle),
            egui::StrokeKind::Inside,
        );
    }

    let icon_col = if !enabled {
        p.text_muted
    } else if hovered {
        accent.unwrap_or(p.text_primary)
    } else {
        accent.unwrap_or(p.text_secondary)
    };
    let text_col = if !enabled {
        p.text_muted
    } else if hovered {
        p.text_primary
    } else {
        p.text_secondary
    };

    let icon_rect = Rect::from_center_size(Pos2::new(rect.center().x, rect.min.y + 14.0), vec2(15.0, 15.0));
    icons::draw_icon(painter, icon_rect, icon_name, icon_col);

    painter.text(
        Pos2::new(rect.center().x, rect.max.y - 10.0),
        Align2::CENTER_CENTER,
        label,
        label_font,
        text_col,
    );

    resp
}

/// Pemisah vertikal tipis antar kelompok aksi toolbar.
pub fn toolbar_divider(ui: &mut egui::Ui, p: &theme::Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(9.0, 26.0), Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [Pos2::new(x, rect.min.y + 2.0), Pos2::new(x, rect.max.y - 2.0)],
        Stroke::new(1.0, p.border_subtle),
    );
}

/// Bilah peta segmen byte langsung di footer (`SegmentVisualizerPanel`).
pub fn segment_strip(painter: &egui::Painter, rect: Rect, p: &theme::Palette, item: Option<&DownloadItem>) {
    segment_strip_animated(painter, rect, p, item, 0.0);
}

/// Bilah peta segmen byte dengan dukungan animasi shimmer saat `Verifying`.
pub fn segment_strip_animated(
    painter: &egui::Painter,
    rect: Rect,
    p: &theme::Palette,
    item: Option<&DownloadItem>,
    time_secs: f64,
) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let radius = (rect.height() * 0.5).min(6.0);
    painter.rect_filled(rect, radius, p.bg_elevated);

    if let Some(item) = item {
        let inner = rect.shrink(1.0);
        if inner.width() > 2.0 && inner.height() > 2.0 {
            if item.status == status::VERIFYING {
                verifying_meter(painter, inner, p, time_secs, None);
                let parts = item.segments.len().max(item.max_connections.max(1) as usize);
                for i in 1..parts {
                    let x = inner.min.x + inner.width() * (i as f32 / parts as f32);
                    painter.line_segment(
                        [Pos2::new(x, inner.min.y + 1.0), Pos2::new(x, inner.max.y - 1.0)],
                        Stroke::new(1.0, p.bg_canvas),
                    );
                }
            } else if item.status == status::COMPLETED {
                icons::paint_gradient_rounded_rect(
                    painter,
                    inner,
                    inner.height() * 0.5,
                    p.accent_success,
                    p.accent_success,
                );
                // Tetap tampilkan sekat antar segmen agar partisi terlihat.
                let parts = item.segments.len().max(item.max_connections.max(1) as usize);
                for i in 1..parts {
                    let x = inner.min.x + inner.width() * (i as f32 / parts as f32);
                    painter.line_segment(
                        [Pos2::new(x, inner.min.y + 1.0), Pos2::new(x, inner.max.y - 1.0)],
                        Stroke::new(1.0, p.bg_canvas),
                    );
                }
            } else {
                let total = item.total_bytes.max(0);
                if item.segments.is_empty() || total <= 0 {
                    if item.progress_percent() > 0.0 {
                        let ratio = (item.progress_percent() as f32 / 100.0).clamp(0.0, 1.0);
                        gradient_meter(
                            painter,
                            inner,
                            ratio,
                            p.accent_cyan,
                            p.accent_purple,
                            p.bg_elevated,
                            None,
                        );
                    }
                } else {
                    let running =
                        item.status == status::DOWNLOADING || item.status == status::CONNECTING;
                    let total_f = total as f32;
                    let clipped = painter.with_clip_rect(inner);
                    let inner_r = (inner.height() * 0.5).min(5.0).round() as u8;
                    for (idx, seg) in item.segments.iter().enumerate() {
                        let seg_len = seg.total_bytes().max(1) as f32;
                        let x0 = (inner.min.x
                            + (seg.start_byte.max(0) as f32 / total_f) * inner.width())
                        .clamp(inner.min.x, inner.max.x);
                        let x1 = (inner.min.x
                            + ((seg.end_byte + 1).min(total) as f32 / total_f) * inner.width())
                        .clamp(x0, inner.max.x);
                        let sw = (x1 - x0).max(0.0);
                        let seg_done =
                            seg.is_complete() || seg.status.eq_ignore_ascii_case(status::COMPLETED);
                        let done_ratio = if seg_done {
                            1.0
                        } else {
                            (seg.downloaded_bytes() as f32 / seg_len).clamp(0.0, 1.0)
                        };

                        if sw > 0.0 && done_ratio > 0.0 {
                            let fw = (sw * done_ratio).max(2.0).min(sw);
                            let fx1 = (x0 + fw).min(inner.max.x);
                            let fill = Rect::from_min_max(
                                Pos2::new(x0, inner.min.y),
                                Pos2::new(fx1, inner.max.y),
                            );
                            let col = if seg_done || !running {
                                p.accent_success
                            } else {
                                p.accent_cyan
                            };
                            let left_r = if x0 <= inner.min.x + 1.0 { inner_r } else { 2 };
                            let right_r = if fx1 >= inner.max.x - 1.0 { inner_r } else { 2 };
                            let cr = egui::CornerRadius {
                                nw: left_r,
                                sw: left_r,
                                ne: right_r,
                                se: right_r,
                            };
                            clipped.rect_filled(fill, cr, col);

                            // Ujung aktif sedang menerima byte -> tip lime/amber.
                            if running && !seg_done && fw > 5.0 {
                                let tip = Rect::from_min_max(
                                    Pos2::new((fx1 - 4.0).max(x0), inner.min.y),
                                    Pos2::new(fx1, inner.max.y),
                                );
                                clipped.rect_filled(tip, 1.5, p.accent_paused);
                            }
                        }

                        if idx > 0 && x0 > inner.min.x + 1.0 && x0 < inner.max.x - 1.0 {
                            clipped.line_segment(
                                [
                                    Pos2::new(x0, inner.min.y + 1.0),
                                    Pos2::new(x0, inner.max.y - 1.0),
                                ],
                                Stroke::new(1.0, p.bg_canvas),
                            );
                        }
                    }
                }
            }
        }
    }

    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, p.border_subtle),
        egui::StrokeKind::Inside,
    );
}

/// Tombol aksi berbentuk pil dengan ikon vektor opsional di kiri.
pub fn action_pill_button(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    icon_name: Option<&str>,
    label: &str,
    kind: ButtonKind,
    enabled: bool,
    min_size: egui::Vec2,
) -> Response {
    let font = FontId::proportional(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE);
    let icon_gap = if icon_name.is_some() { 18.0 } else { 0.0 };
    let width = (galley.size().x + icon_gap + 24.0).max(min_size.x);
    let height = min_size.y.max(30.0);
    let (rect, resp) = ui.allocate_exact_size(
        vec2(width, height),
        if enabled { Sense::click() } else { Sense::hover() },
    );

    let (base, hover, fg) = button_colors(kind, p);
    let bg = if !enabled {
        p.bg_elevated
    } else if resp.hovered() {
        hover
    } else {
        base
    };
    let fg_col = if !enabled { p.text_muted } else { fg };
    let radius = theme::radius_action_button(height);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, bg);
    let border = match (enabled, kind, resp.hovered()) {
        (false, _, _) => Some(p.border_subtle),
        (true, ButtonKind::Primary, _) => None,
        (true, ButtonKind::Danger, _) => Some(p.accent_danger),
        (true, ButtonKind::Ghost, true) => Some(p.border_strong),
        (true, ButtonKind::Ghost, false) => Some(p.border_subtle),
    };
    if let Some(stroke_col) = border {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, stroke_col),
            egui::StrokeKind::Inside,
        );
    }

    let content_w = galley.size().x + icon_gap;
    let start_x = rect.center().x - content_w * 0.5;
    if let Some(icon) = icon_name {
        let icon_rect = Rect::from_center_size(
            Pos2::new(start_x + 6.5, rect.center().y),
            vec2(13.0, 13.0),
        );
        icons::draw_icon(painter, icon_rect, icon, fg_col);
    }
    painter.text(
        Pos2::new(start_x + icon_gap, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg_col,
    );
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Pil lencana kecil (kategori, status resume, latency).
pub fn badge_pill(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32, border: Color32) {
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(11.0).color(fg).strong());
        });
}
