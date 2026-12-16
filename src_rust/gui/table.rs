//! Tabel queue 8 kolom (egui) — port `MainForm.cs`: daftar kolom + lebar persis
//! (`378-385`), teks empty state (`377`), dan aturan isi sel (`992-1046`).
//!
//! Aturan murni (`cell_texts`, `row_at`) sengaja dipisah dari `draw_table` supaya bisa
//! dibuktikan headless di `tests_rust/suite.rs` mod `gui_table` tanpa GPU. Modul ini
//! memakai `format` + `models` + `viewmodel` + `theme`; hanya `draw_table` menyentuh `egui`.
//!
//! Sumber kebenaran = kode C# (`src/MainForm.cs`). Pemetaan warna baris memakai token
//! `theme::Palette` (`DarkTheme`) alih-alih warna ListView WinForms.

use egui::{vec2, Align2, Color32, FontId, Pos2, Rect, Stroke};

use crate::format::{format_bytes, format_eta, format_relative_added_time, format_speed};
use crate::models::{status, DownloadItem};

use super::{icons, theme, viewmodel, widgets};
use crate::gui::viewmodel::SortColumn;

/// Aksi menu konteks klik kanan pada baris tabel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TableContextAction {
    ResumeSelected,
    PauseSelected,
    RefreshUrl(String),
    Properties(String),
    CopySha256(String),
    OpenFile(String),
    OpenFolder(String),
    DeleteSelected,
}

fn sort_column_for_index(idx: usize) -> Option<SortColumn> {
    match idx {
        0 => Some(SortColumn::Name),
        1 => Some(SortColumn::Size),
        2 => Some(SortColumn::Status),
        3 => Some(SortColumn::Progress),
        4 => Some(SortColumn::Speed),
        5 => Some(SortColumn::TimeLeft),
        6 => Some(SortColumn::Parts),
        7 => Some(SortColumn::AddedAt),
        _ => None,
    }
}

/// Kolom tabel `(nama, lebar_px)` (`COLUMNS[3]` = Progress, `COLUMNS[6]` = Parts).
pub const COLUMNS: [(&str, f32); 8] = [
    ("Name", 262.0),
    ("Size", 112.0),
    ("Status", 102.0),
    ("Progress", 130.0),
    ("Speed", 84.0),
    ("Time Left", 104.0),
    ("Parts", 52.0),
    ("Date Added", 92.0),
];

/// Lebar track scrollbar vertikal yang disisakan dari lebar area tabel saat isi
/// melampaui tinggi tampak — paritas `CustomControls.cs:723` (`ClientSize.Width - 12`).
pub const SCROLLBAR_RESERVE: f32 = 12.0;

/// Tinggi baris header pil tabel (px).
pub const HEADER_HEIGHT: f32 = 34.0;

/// Tinggi satu baris data 2-baris + progress bar (px).
pub const ROW_HEIGHT: f32 = 44.0;

/// Indeks kolom Progress (`DarkTheme.ConfigureDarkListView(_lvDownloads, 3)`).
pub const PROGRESS_COLUMN_INDEX: usize = 3;

/// Teks empty state persis `MainForm.cs:377` (termasuk `\r\n` dan tanda kutip).
pub const EMPTY_STATE_TEXT: &str =
    "No downloads in this list.\r\nClick \"Add URL\" or capture a download link from your browser.";

/// Isi 8 sel satu baris, aturan persis `MainForm.cs:1018-1041` (indeks 0..7).
pub fn cell_texts(item: &DownloadItem) -> [String; 8] {
    // `rem = Math.Max(0L, TotalBytes - DownloadedBytes)` (`MainForm.cs:1024`).
    let rem = (item.total_bytes - item.downloaded_bytes).max(0);

    // `sizeStr` (`MainForm.cs:1025-1029`): total diketahui -> "dl / total" (atau total bila
    // Completed); total tidak diketahui -> format_bytes(downloaded).
    let size = if item.total_bytes > 0 {
        if item.status == status::COMPLETED {
            format_bytes(item.total_bytes)
        } else {
            format!(
                "{} / {}",
                format_bytes(item.downloaded_bytes),
                format_bytes(item.total_bytes)
            )
        }
    } else {
        format_bytes(item.downloaded_bytes)
    };

    // `etaStr` (`MainForm.cs:1031`): kosong bila Completed atau speed <= 1.0, "Checking..." saat Verifying.
    let time_left = if item.status == status::COMPLETED {
        String::new()
    } else if item.status == status::VERIFYING {
        "Checking...".to_string()
    } else if item.speed_bps.is_finite() && item.speed_bps > 1.0 {
        format!("{} left", format_eta(rem, item.speed_bps))
    } else {
        String::new()
    };

    [
        item.file_name.clone(),
        size,
        item.status.clone(),
        format!("{:.1}%", item.progress_percent()),
        format_speed(item.speed_bps),
        time_left,
        format!("{}/{}", item.segments.len(), item.max_connections),
        format_relative_added_time(&item.added_at),
    ]
}

/// Baris (indeks ke snapshot `items`) pada posisi `y` relatif ke atas daftar.
///
/// `None` bila `y` berada di header (`y < HEADER_HEIGHT`) atau di luar `rows` baris.
/// `scroll` = offset isi yang tergulung ke atas (px). Murni `f32`, tanpa `egui`, supaya
/// bisa diuji headless.
pub fn row_at(y: f32, rows: usize, scroll: f32) -> Option<usize> {
    if y < HEADER_HEIGHT {
        return None;
    }
    let idx = ((y - HEADER_HEIGHT + scroll) / ROW_HEIGHT).floor();
    if idx < 0.0 {
        return None;
    }
    let idx = idx as usize;
    if idx >= rows {
        None
    } else {
        Some(idx)
    }
}

/// Indeks ITEM untuk posisi baris terlihat `row` — satu-satunya sumber pemetaan
/// baris-tabel → indeks `items`.
///
/// `state.visible_rows().get(row)` memberi indeks item (hasil filter kategori/search);
/// `None` bila baris di luar tabel terlihat ATAU `items` tidak punya indeks itu (state
/// basi: daftar item menyusut sebelum `state.refresh`). Dipakai baik untuk mengambil item
/// yang digambar maupun untuk mengirim baris ke `on_hover`/`on_click`, supaya penentuan
/// item dan indeks klik tidak bisa berbeda.
pub fn item_index_at_row(
    state: &viewmodel::UiState,
    items: &[DownloadItem],
    row: usize,
) -> Option<usize> {
    let idx = *state.visible_rows().get(row)?;
    items.get(idx)?;
    Some(idx)
}

/// Lebar render tiap kolom untuk lebar area tabel `avail` (px) — port
/// `BufferedListView.RecalculateColumnWidths` (`src/CustomControls.cs:711-741`).
///
/// Kolom yang **mengisi** (stretch) adalah kolom 0 (`Name`): tabel queue memakai
/// `ProgressColumnIndex = 3 != -1`, sehingga C# menetapkan `stretchIdx = 0` dan
/// `minStretch = 130`. Sisa kolom memakai `BaseWidth` dari [`COLUMNS`] apa adanya.
/// Bila ruang sempit (`avail - reserve - fixedSum < minStretch` dan `totalAvail > 200`),
/// semua kolom kecuali `Name` diperkecil proporsional dengan batas bawah 42 px.
/// `has_scrollbar` menyisakan [`SCROLLBAR_RESERVE`] (bukan 4 px) persis C#.
///
/// Murni (tanpa `egui`) supaya bisa diuji headless; `draw_table` memakai ini untuk header
/// DAN baris, sehingga lebar kolom dan hit-test baris tidak bisa berbeda.
pub fn rendered_column_widths(avail: f32, has_scrollbar: bool) -> [f32; COLUMNS.len()] {
    let mut widths = [0.0f32; COLUMNS.len()];
    for (i, (_, base)) in COLUMNS.iter().enumerate() {
        widths[i] = *base;
    }
    // Paritas C#: `if (this.ClientSize.Width <= 40) return;` — lebar tidak masuk akal.
    if !avail.is_finite() || avail <= 40.0 {
        return widths;
    }

    const STRETCH_IDX: usize = 0;
    const MIN_STRETCH: f32 = 130.0;
    let fixed_sum: f32 = COLUMNS
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != STRETCH_IDX)
        .map(|(_, (_, base))| *base)
        .sum();
    let total_avail = avail - if has_scrollbar { SCROLLBAR_RESERVE } else { 4.0 };
    let stretch_avail = total_avail - fixed_sum;

    if stretch_avail >= MIN_STRETCH {
        widths[STRETCH_IDX] = stretch_avail;
    } else if total_avail > 200.0 && fixed_sum + MIN_STRETCH > total_avail {
        widths[STRETCH_IDX] = MIN_STRETCH;
        let scale = (total_avail - MIN_STRETCH) / fixed_sum.max(1.0);
        for (i, (_, base)) in COLUMNS.iter().enumerate() {
            if i != STRETCH_IDX {
                widths[i] = (base * scale).round().max(42.0);
            }
        }
    }
    widths
}

/// Render header + baris tabel queue ke `ui`.
///
/// Header setinggi `HEADER_HEIGHT` dengan latar `bg_header`; daftar baris (`HEADER_HEIGHT`
/// ke bawah) digambar di dalam `ScrollArea` vertikal, tiap baris setinggi `ROW_HEIGHT`.
/// Lebar kolom dihitung sekali lewat [`rendered_column_widths`] dari lebar area nyata
/// (`ui.available_width()`), sehingga kedelapan kolom selalu muat di dalam area tabel
/// (kolom `Name` yang mengisi) dan `Date Added` tidak terpotong — paritas C#.
/// Baris memakai `state.visible_rows()` (hasil filter kategori/search dari `viewmodel`),
/// seleksi `state.selected_row()` (indeks item), dan meneruskan hover/klik sebagai indeks
/// BARIS TERLIHAT ke `state.on_hover(row)` / `state.on_click(row, ..)` — kontrak yang sama
/// dengan `UiState`. Pemetaan baris → item lewat `item_index_at_row` di kedua tempat.
pub fn draw_table(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    state: &mut viewmodel::UiState,
    items: &[DownloadItem],
) -> Option<viewmodel::RowEvent> {
    draw_table_interactive(ui, p, state, items).0
}

/// Render header + baris tabel queue beserta sorting kolom, multi-select, dan menu konteks klik kanan.
pub fn draw_table_interactive(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    state: &mut viewmodel::UiState,
    items: &[DownloadItem],
) -> (Option<viewmodel::RowEvent>, Option<TableContextAction>) {
    const PAD: f32 = 6.0;
    let header_font = FontId::proportional(11.5);
    let cell_font = FontId::proportional(11.5);
    let name_font = FontId::proportional(12.5);
    let sub_font = FontId::proportional(10.5);

    let rows = state.visible_rows().to_vec();

    let view_height = (ui.available_height() - HEADER_HEIGHT).max(0.0);
    let has_scrollbar = rows.len() as f32 * ROW_HEIGHT > view_height;
    let widths = rendered_column_widths(ui.available_width(), has_scrollbar);
    let total_width: f32 = widths.iter().sum();

    // ---- Header Pil (interaktif untuk Select-All + Sort) ----
    let (header_rect, header_resp) =
        ui.allocate_exact_size(vec2(total_width, HEADER_HEIGHT), egui::Sense::click());
    let header_pill = header_rect.shrink2(vec2(0.0, 2.0));
    ui.painter().rect_filled(header_pill, 8.0, p.bg_header);
    ui.painter().rect_stroke(
        header_pill,
        8.0,
        Stroke::new(1.0, p.border_subtle),
        egui::StrokeKind::Inside,
    );

    let all_visible_selected = !rows.is_empty()
        && rows
            .iter()
            .filter_map(|&idx| items.get(idx))
            .all(|it| state.is_selected(&it.id));

    let header_click_pos = if header_resp.clicked() {
        header_resp.interact_pointer_pos()
    } else {
        None
    };

    let mut x = header_rect.min.x;
    for (i, (name, _)) in COLUMNS.iter().enumerate() {
        let cell_rect =
            Rect::from_min_size(Pos2::new(x, header_pill.min.y), vec2(widths[i], header_pill.height()));
        let cb_rect =
            Rect::from_center_size(Pos2::new(x + 15.0, header_pill.center().y), vec2(12.0, 12.0));

        if let Some(pos) = header_click_pos {
            if cell_rect.contains(pos) {
                if i == 0 && pos.x <= x + 26.0 {
                    if all_visible_selected {
                        state.clear_selection();
                    } else {
                        state.select_all_visible();
                    }
                } else if let Some(col) = sort_column_for_index(i) {
                    state.toggle_sort(col);
                }
            }
        }

        let text_x = if i == 0 {
            if all_visible_selected {
                ui.painter().rect_filled(cb_rect, 3.0, p.accent_primary);
                icons::draw_icon(ui.painter(), cb_rect.shrink(2.0), "check", Color32::WHITE);
            } else {
                ui.painter().rect_stroke(
                    cb_rect,
                    3.0,
                    Stroke::new(1.0, p.border_strong),
                    egui::StrokeKind::Inside,
                );
            }
            x + 30.0
        } else {
            ui.painter().line_segment(
                [
                    Pos2::new(x, header_pill.center().y - 7.0),
                    Pos2::new(x, header_pill.center().y + 7.0),
                ],
                Stroke::new(1.0, p.border_subtle),
            );
            x + PAD
        };

        let is_sorted = sort_column_for_index(i) == state.sort_column && state.sort_column.is_some();
        let clipped = ui.painter().with_clip_rect(cell_rect);
        let header_col = if is_sorted { p.accent_cyan } else { p.text_secondary };
        let header_galley =
            clipped.layout_no_wrap((*name).to_string(), header_font.clone(), header_col);
        let header_w = header_galley.size().x;
        clipped.galley(
            Pos2::new(text_x, header_pill.center().y - header_galley.size().y * 0.5),
            header_galley,
            header_col,
        );
        if widths[i] >= 74.0 {
            let icon_x = x + widths[i] - 11.0;
            if text_x + header_w + 6.0 <= icon_x - 5.0 && icon_x + 5.0 < x + widths[i] {
                if is_sorted {
                    let sym = if state.sort_ascending { "▲" } else { "▼" };
                    clipped.text(
                        Pos2::new(icon_x, header_pill.center().y),
                        Align2::CENTER_CENTER,
                        sym,
                        FontId::proportional(9.5),
                        p.accent_cyan,
                    );
                } else {
                    let chev =
                        Rect::from_center_size(Pos2::new(icon_x, header_pill.center().y), vec2(9.0, 9.0));
                    icons::draw_icon(&clipped, chev, "sort_chevrons", p.text_muted);
                }
            }
        }
        x += widths[i];
    }

    let rows = state.visible_rows().to_vec();
    if rows.is_empty() {
        let (rect, _) = ui.allocate_exact_size(
            vec2(total_width, ui.available_height().max(ROW_HEIGHT)),
            egui::Sense::hover(),
        );
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            EMPTY_STATE_TEXT,
            FontId::proportional(13.0),
            p.text_muted,
        );
        return (None, None);
    }

    let now_ms = (ui.input(|i| i.time) * 1000.0) as u64;
    let time_secs = ui.input(|i| i.time);
    let (ctrl_held, shift_held) = ui.input(|i| (i.modifiers.ctrl || i.modifiers.command, i.modifiers.shift));
    let mut any_verifying = false;
    let mut event: Option<viewmodel::RowEvent> = None;
    let mut ctx_action: Option<TableContextAction> = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, ROW_HEIGHT, rows.len(), |ui, range| {
            for row in range {
                let Some(idx) = item_index_at_row(state, items, row) else {
                    continue;
                };
                let item = &items[idx];

                let (rect, resp) = ui.allocate_exact_size(vec2(total_width, ROW_HEIGHT), egui::Sense::click());
                let selected = state.is_selected(&item.id) || state.selected_row() == Some(idx);
                let pill_rect = rect.shrink2(vec2(0.0, 2.0));

                let fill = if selected {
                    p.bg_selected
                } else if resp.hovered() {
                    if state.on_hover(row) {
                        ui.ctx().request_repaint();
                    }
                    p.hover_wash
                } else if row % 2 == 1 {
                    p.bg_row_alt
                } else {
                    p.bg_surface
                };

                ui.painter().rect_filled(pill_rect, 8.0, fill);
                let border = if selected {
                    Some(p.border_strong)
                } else if resp.hovered() {
                    Some(p.border_subtle)
                } else {
                    None
                };
                if let Some(stroke_col) = border {
                    ui.painter().rect_stroke(
                        pill_rect,
                        8.0,
                        Stroke::new(1.0, stroke_col),
                        egui::StrokeKind::Inside,
                    );
                }

                if resp.clicked() {
                    let clicked_checkbox = resp
                        .interact_pointer_pos()
                        .is_some_and(|pos| pos.x <= rect.min.x + 26.0);
                    if clicked_checkbox {
                        state.toggle_row_checkbox(row);
                        event = Some(viewmodel::RowEvent::Selected);
                    } else {
                        event = Some(state.on_click_with_modifiers(
                            row,
                            ctrl_held,
                            shift_held,
                            now_ms,
                            500,
                        ));
                    }
                }
                if resp.secondary_clicked() && !state.is_selected(&item.id) {
                    let _ = state.on_click(row, now_ms, 500);
                }

                let item_id = item.id.clone();
                let item_status = item.status.clone();
                let item_sha = item.sha256.clone().unwrap_or_default();
                let item_path = item.save_path.clone();
                let can_refresh = item_status == status::PAUSED || item_status == status::ERROR;
                resp.context_menu(|ui| {
                    if ui.button("Resume").clicked() {
                        ctx_action = Some(TableContextAction::ResumeSelected);
                        ui.close();
                    }
                    if ui.button("Pause").clicked() {
                        ctx_action = Some(TableContextAction::PauseSelected);
                        ui.close();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(can_refresh, egui::Button::new("Refresh Download Address"))
                        .clicked()
                    {
                        ctx_action = Some(TableContextAction::RefreshUrl(item_id.clone()));
                        ui.close();
                    }
                    if ui.button("Properties").clicked() {
                        ctx_action = Some(TableContextAction::Properties(item_id.clone()));
                        ui.close();
                    }
                    if !item_sha.is_empty() && ui.button("Copy SHA-256").clicked() {
                        ctx_action = Some(TableContextAction::CopySha256(item_sha.clone()));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Open File").clicked() {
                        ctx_action = Some(TableContextAction::OpenFile(item_path.clone()));
                        ui.close();
                    }
                    if ui.button("Open Folder").clicked() {
                        ctx_action = Some(TableContextAction::OpenFolder(item_path.clone()));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Remove / Delete").clicked() {
                        ctx_action = Some(TableContextAction::DeleteSelected);
                        ui.close();
                    }
                });

                let cells = cell_texts(item);
                let mut cx = rect.min.x;
                for (i, (_, _)) in COLUMNS.iter().enumerate() {
                    let cell_rect = Rect::from_min_size(Pos2::new(cx, pill_rect.min.y), vec2(widths[i], pill_rect.height()));
                    let painter = ui.painter().with_clip_rect(cell_rect);

                    match i {
                        0 => {
                            // Checkbox pilihan baris.
                            let cb = Rect::from_center_size(Pos2::new(cx + 15.0, pill_rect.center().y), vec2(13.0, 13.0));
                            if selected {
                                painter.rect_filled(cb, 3.5, p.accent_primary);
                                icons::draw_icon(&painter, cb.shrink(2.0), "check", Color32::WHITE);
                            } else {
                                painter.rect_filled(cb, 3.5, p.bg_canvas);
                                painter.rect_stroke(
                                    cb,
                                    3.5,
                                    Stroke::new(1.0, p.border_strong),
                                    egui::StrokeKind::Inside,
                                );
                            }

                            // Ikon kategori item di lencana kecil membulat.
                            let (icon_name, tint) = icons::category_icon_and_tint(&item.category, p);
                            let badge = Rect::from_center_size(Pos2::new(cx + 37.0, pill_rect.center().y), vec2(22.0, 22.0));
                            painter.rect_filled(badge, 6.0, p.bg_elevated);
                            icons::draw_icon(&painter, badge.shrink(3.5), icon_name, tint);

                            // Teks 2 baris: nama file + subjudul kategori ringkas.
                            let tx = cx + 54.0;
                            let name_max_w = (widths[i] - 54.0 - PAD).max(16.0);
                            paint_cell_text_fit(
                                &painter,
                                Pos2::new(tx, pill_rect.center().y - 7.0),
                                name_max_w,
                                &cells[0],
                                name_font.clone().size,
                                p.text_primary,
                                false,
                            );
                            paint_cell_text_fit(
                                &painter,
                                Pos2::new(tx, pill_rect.center().y + 8.0),
                                name_max_w,
                                icons::file_category_label(&item.category),
                                sub_font.clone().size,
                                p.text_muted,
                                false,
                            );
                        }
                        2 => {
                            // Kolom Status + titik warna status.
                            let dot_col = theme::status_accent(&item.status);
                            painter.circle_filled(Pos2::new(cx + 11.0, pill_rect.center().y), 3.5, dot_col);
                            let label_col = if item.status == status::DOWNLOADING
                                || item.status == status::CONNECTING
                                || item.status == status::VERIFYING
                                || item.status == status::COMPLETED
                                || item.status == status::PAUSED
                                || item.status == status::ERROR
                            {
                                p.text_primary
                            } else {
                                p.text_secondary
                            };
                            let status_text = if item.status == status::VERIFYING {
                                any_verifying = true;
                                format!("Verifying{}", widgets::verifying_dots(time_secs))
                            } else {
                                cells[2].clone()
                            };
                            paint_cell_text_fit(
                                &painter,
                                Pos2::new(cx + 20.0, pill_rect.center().y),
                                (widths[i] - 20.0 - PAD).max(12.0),
                                &status_text,
                                cell_font.clone().size,
                                label_col,
                                true,
                            );
                        }
                        3 => {
                            // Kolom Progress: teks % di atas pil bar gradien cyan -> purple.
                            let tx = cx + PAD;
                            paint_cell_text_fit(
                                &painter,
                                Pos2::new(tx, pill_rect.center().y - 6.5),
                                (widths[i] - PAD * 2.0).max(12.0),
                                &cells[3],
                                11.0,
                                p.text_primary,
                                true,
                            );

                            let bar_w = (widths[i] - PAD * 2.0 - 4.0).max(18.0);
                            let bar_rect = Rect::from_min_size(
                                Pos2::new(tx, pill_rect.center().y + 3.5),
                                vec2(bar_w, 6.0),
                            );
                            if item.status == status::VERIFYING {
                                any_verifying = true;
                                widgets::verifying_meter(&painter, bar_rect, p, time_secs, None);
                            } else {
                                let (left_c, right_c) = if item.status == status::COMPLETED {
                                    (p.accent_success, p.accent_success)
                                } else if item.status == status::PAUSED {
                                    (p.accent_paused, p.accent_paused)
                                } else if item.status == status::ERROR {
                                    (p.accent_danger, p.accent_danger)
                                } else {
                                    (p.accent_cyan, p.accent_purple)
                                };
                                let ratio = (item.progress_percent() as f32) / 100.0;
                                widgets::gradient_meter(
                                    &painter,
                                    bar_rect,
                                    ratio,
                                    left_c,
                                    right_c,
                                    p.bg_elevated,
                                    None,
                                );
                            }
                        }
                        4 => {
                            let speed_col = if item.speed_bps.is_finite() && item.speed_bps > 0.0 {
                                p.accent_cyan
                            } else {
                                p.text_muted
                            };
                            paint_cell_text_fit(
                                &painter,
                                Pos2::new(cx + PAD, pill_rect.center().y),
                                (widths[i] - PAD * 2.0).max(12.0),
                                &cells[4],
                                cell_font.clone().size,
                                speed_col,
                                true,
                            );
                        }
                        5 => {
                            let col = if item.status == status::VERIFYING {
                                p.accent_purple
                            } else {
                                p.text_secondary
                            };
                            paint_cell_text_fit(
                                &painter,
                                Pos2::new(cx + PAD, pill_rect.center().y),
                                (widths[i] - PAD * 2.0).max(12.0),
                                &cells[5],
                                cell_font.clone().size,
                                col,
                                true,
                            );
                        }
                        7 => {
                            paint_cell_text_fit(
                                &painter,
                                Pos2::new(cx + PAD, pill_rect.center().y),
                                (widths[i] - PAD * 2.0).max(12.0),
                                &cells[7],
                                cell_font.clone().size,
                                p.text_muted,
                                true,
                            );
                        }
                        _ => {
                            paint_cell_text_fit(
                                &painter,
                                Pos2::new(cx + PAD, pill_rect.center().y),
                                (widths[i] - PAD * 2.0).max(12.0),
                                &cells[i],
                                cell_font.clone().size,
                                p.text_secondary,
                                true,
                            );
                        }
                    }

                    cx += widths[i];
                }
            }
        });

    if any_verifying {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
    }

    (event, ctx_action)
}

fn truncate_to_width(
    painter: &egui::Painter,
    text: &str,
    font: &FontId,
    color: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    let full = painter.layout_no_wrap(text.to_string(), font.clone(), color);
    if full.size().x <= max_w || text.is_empty() {
        return full;
    }
    let indices: Vec<usize> = text.char_indices().map(|(idx, _)| idx).collect();
    let mut lo = 0usize;
    let mut hi = indices.len();
    let mut best = painter.layout_no_wrap("…".to_string(), font.clone(), color);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let end = if mid == indices.len() {
            text.len()
        } else {
            indices[mid]
        };
        let candidate = format!("{}…", &text[..end]);
        let g = painter.layout_no_wrap(candidate, font.clone(), color);
        if g.size().x <= max_w {
            best = g;
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    best
}

fn paint_cell_text_fit(
    painter: &egui::Painter,
    left_center: Pos2,
    max_w: f32,
    text: &str,
    base_size: f32,
    color: Color32,
    allow_shrink: bool,
) {
    if text.is_empty() || max_w <= 2.0 {
        return;
    }
    let base_font = FontId::proportional(base_size);
    let galley = painter.layout_no_wrap(text.to_string(), base_font.clone(), color);
    let final_galley = if galley.size().x <= max_w {
        galley
    } else if allow_shrink {
        let scaled = (base_size * (max_w / galley.size().x.max(1.0))).clamp(9.5, base_size);
        let small_font = FontId::proportional(scaled);
        let sg = painter.layout_no_wrap(text.to_string(), small_font.clone(), color);
        if sg.size().x <= max_w {
            sg
        } else {
            truncate_to_width(painter, text, &small_font, color, max_w)
        }
    } else {
        truncate_to_width(painter, text, &base_font, color, max_w)
    };
    let pos = Pos2::new(left_center.x, left_center.y - final_galley.size().y * 0.5);
    painter.galley(pos, final_galley, color);
}
