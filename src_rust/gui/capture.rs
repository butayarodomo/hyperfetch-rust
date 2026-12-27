//! `--capture-preview` (Tahap C): menghasilkan 8 berkas preview **tanpa jendela**.
//!
//! Sumber kebenaran = kode C# (baca saja) `src/Program.cs` `CaptureOffscreenPreviews`
//! (baris 122-227): 4 layar (mainform gelap, mainform terang, progress, completed),
//! masing-masing ditulis sebagai PNG lalu JPEG. Ukuran diambil dari `this.Size` form:
//! `MainForm.cs:121` (1180x700), `DownloadProgressForm.cs:87` (680x540),
//! `DownloadProgressForm.cs:534-535` (600x280).
//!
//! # Metode render
//!
//! C# memakai HWND off-screen + `PrintWindow`. Port ini **tidak** membuka jendela:
//! layar digambar oleh `egui::Context`, ditessellasi (`Context::tessellate`), lalu
//! dirasterisasi **di CPU** oleh [`rasterize`] (segitiga berwarna + atlas font,
//! interpolasi barycentric + UV bilinear). Tidak ada adapter GPU yang dibutuhkan dan
//! tidak ada crate baru selain fitur `jpeg` pada `image` yang sudah ada.
//!
//! Penyimpangan yang diketahui ada di laporan Task 10 (mis. teks memakai font bawaan
//! egui, bukan font sistem C#; bayangan/tab-completed disederhanakan).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::app::manager::DownloadManager;
use crate::gui::app::HyperFetchApp;
use crate::gui::{task_window, theme, viewmodel::UiState};
use crate::models::{status, AppConfig, DownloadItem, SegmentState};

use egui::epaint::Primitive;
use egui::{Color32, Context, FullOutput, ImageData, Mesh, RawInput, Rect, TextureId};

/// Delapan berkas yang ditulis, urut persis `CaptureOffscreenPreviews` (PNG lalu JPG per
/// layar).
pub const PREVIEW_FILES: [&str; 8] = [
    "mainform_preview.png",
    "mainform_preview.jpg",
    "mainform_light_preview.png",
    "mainform_light_preview.jpg",
    "progress_preview.png",
    "progress_preview.jpg",
    "completed_preview.png",
    "completed_preview.jpg",
];

/// Ukuran (lebar, tinggi) tiap layar, urut main / light / progress / completed.
pub const PREVIEW_SIZES: [(u32, u32); 4] = [(1180, 700), (1180, 700), (680, 540), (600, 280)];

/// Satu berkas dalam rencana capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviewEntry {
    /// Nama berkas persis di direktori keluaran.
    pub file: &'static str,
    pub width: u32,
    pub height: u32,
    /// `true` = JPEG, `false` = PNG (indeks ganjil = JPEG).
    pub jpeg: bool,
}

/// Ukuran layar untuk berkas ke-`index` (0..8). PNG di indeks `2k`, JPEG di `2k+1`
/// memakai ukuran yang sama (`PREVIEW_SIZES[k]`).
pub fn preview_size_for(index: usize) -> (u32, u32) {
    PREVIEW_SIZES[index / 2]
}

/// Rencana 8 berkas (nama + ukuran + format) yang dipakai [`capture_all`]. Murni.
pub fn preview_plan() -> Vec<PreviewEntry> {
    PREVIEW_FILES
        .iter()
        .enumerate()
        .map(|(i, file)| {
            let (width, height) = preview_size_for(i);
            PreviewEntry {
                file,
                width,
                height,
                jpeg: i % 2 == 1,
            }
        })
        .collect()
}

/// Segmen contoh (helper `sample_progress_item`).
fn segment(id: i32, start: i64, current: i64, end: i64, st: &str, speed: f64) -> SegmentState {
    SegmentState {
        id,
        start_byte: start,
        current_byte: current,
        end_byte: end,
        status: st.to_string(),
        speed_bps: speed,
    }
}

/// Item contoh jendela progress — angka persis `Program.cs:156-174` (3 segmen `Receiving`
/// + 1 `Completed`).
pub fn sample_progress_item() -> DownloadItem {
    let mut item =
        DownloadItem::new("https://releases.ubuntu.com/24.04/ubuntu-24.04.2-desktop-amd64.iso");
    item.id = "capture-progress-sample".to_string();
    item.file_name = "ubuntu-24.04.2-desktop-amd64.iso".to_string();
    item.total_bytes = 5_905_580_032;
    item.downloaded_bytes = 3_897_682_820;
    item.supports_range = true;
    item.status = status::DOWNLOADING.to_string();
    item.speed_bps = 48_234_496.0;
    item.category = "Programs".to_string();
    item.max_connections = 8;
    item.added_at = "2026-11-13 09:00:00".to_string();
    item.server_ip = Some("185.125.190.40".to_string());
    item.server_location =
        Some("London, United Kingdom · releases.ubuntu.com (185.125.190.40)".to_string());
    item.latency_ms = Some(38);
    item.segments = vec![
        segment(1, 0, 620_000_000, 738_197_503, status::RECEIVING, 6_291_456.0),
        segment(
            2,
            738_197_504,
            1_350_000_000,
            1_476_395_007,
            status::RECEIVING,
            6_081_740.0,
        ),
        segment(
            3,
            1_476_395_008,
            2_214_592_511,
            2_214_592_511,
            status::COMPLETED,
            0.0,
        ),
        segment(
            4,
            2_214_592_512,
            2_810_000_000,
            2_952_790_015,
            status::RECEIVING,
            5_976_883.0,
        ),
    ];
    item
}

/// Item contoh jendela completed — angka persis `Program.cs:195-205` (`TotalBytes ==
/// DownloadedBytes`, `ActiveSeconds = 12.8`).
pub fn sample_completed_item() -> DownloadItem {
    let mut item = DownloadItem::new(
        "https://update.code.visualstudio.com/1.96.2/win32-x64-user/stable",
    );
    item.id = "capture-completed-sample".to_string();
    item.file_name = "VSCodeUserSetup-x64-1.96.2.exe".to_string();
    item.total_bytes = 104_523_912;
    item.downloaded_bytes = 104_523_912;
    item.status = status::COMPLETED.to_string();
    item.active_seconds = 12.8;
    item.category = "Programs".to_string();
    item.save_path = dirs::home_dir()
        .unwrap_or_default()
        .join("Downloads")
        .join("HyperFetch")
        .join("Programs")
        .join("VSCodeUserSetup-x64-1.96.2.exe")
        .to_string_lossy()
        .to_string();
    item.completed_at = Some("2026-11-13 09:05:12".to_string());
    item.server_ip = Some("13.107.246.40".to_string());
    item.server_location =
        Some("Singapore · update.code.visualstudio.com (13.107.246.40)".to_string());
    item.latency_ms = Some(24);
    item
}

/// Item contoh DASHBOARD (jalur capture SAJA) — 3 baris deterministik supaya bukti gate
/// memperlihatkan tabel terisi: meter progres, kolom Speed/Time Left/Parts, dan satu baris
/// terpilih. **Penyimpangan sadar** dari `Program.cs`: C# memakai `new MainForm(null)`
/// (daftar kosong), sehingga pratinjau C# tidak pernah memperlihatkan tabel terisi; capture
/// Rust sengaja memakai data contoh untuk membuktikan komponen tabel benar-benar ter-render.
/// Hanya dipakai [`render_dashboard`] lewat [`HyperFetchApp::with_capture_items`]; jalur
/// jendela nyata tetap membaca daftar asli dari manager (tidak berubah).
pub fn sample_dashboard_items() -> Vec<DownloadItem> {
    const MB: i64 = 1024 * 1024;
    const GB: i64 = 1024 * MB;

    // 1) Berjalan: 420 MB / 1 GB, 4.5 MB/s, 4 dari 8 segmen, kategori `Programs`.
    let mut running = DownloadItem::new("https://example.com/sample-linux-distro.iso");
    running.id = "capture-dashboard-running".to_string();
    running.file_name = "sample-linux-distro-2026.iso".to_string();
    running.save_path = "C:/Downloads/HyperFetch/Programs/sample-linux-distro-2026.iso".to_string();
    running.category = "Programs".to_string();
    running.status = status::DOWNLOADING.to_string();
    running.total_bytes = GB;
    running.downloaded_bytes = 420 * MB;
    running.supports_range = true;
    running.speed_bps = 4.5 * MB as f64;
    running.max_connections = 8;
    running.added_at = "2026-11-13 08:55:00".to_string();
    running.segments = (1..=4)
        .map(|id| {
            let start = (id as i64 - 1) * 256 * MB;
            let current = start + 105 * MB;
            let end = id as i64 * 256 * MB - 1;
            segment(
                id,
                start,
                current,
                end,
                status::RECEIVING,
                4.5 * MB as f64 / 4.0,
            )
        })
        .collect();

    // 2) Selesai: total = terunduh = 13.463.552 byte, kategori `Compressed`.
    let mut completed = DownloadItem::new("https://example.com/sample-archive.zip");
    completed.id = "capture-dashboard-completed".to_string();
    completed.file_name = "sample-archive.zip".to_string();
    completed.save_path = "C:/Downloads/HyperFetch/Compressed/sample-archive.zip".to_string();
    completed.category = "Compressed".to_string();
    completed.status = status::COMPLETED.to_string();
    completed.total_bytes = 13_463_552;
    completed.downloaded_bytes = 13_463_552;
    completed.speed_bps = 0.0;
    completed.added_at = "2026-11-13 08:40:00".to_string();
    completed.completed_at = Some("2026-11-13 08:41:10".to_string());
    completed.active_seconds = 9.5;

    // 3) Jeda: total tidak diketahui (0), terunduh 1.234.567 byte, kategori `Music`.
    let mut paused = DownloadItem::new("https://example.com/sample-track.mp3");
    paused.id = "capture-dashboard-paused".to_string();
    paused.file_name = "sample-track.mp3".to_string();
    paused.save_path = "C:/Downloads/HyperFetch/Music/sample-track.mp3".to_string();
    paused.category = "Music".to_string();
    paused.status = status::PAUSED.to_string();
    paused.total_bytes = 0;
    paused.downloaded_bytes = 1_234_567;
    paused.speed_bps = 0.0;
    paused.added_at = "2026-11-13 09:05:00".to_string();

    vec![running, completed, paused]
}

/// Render 8 berkas preview ke `out_dir` memakai `ctx`. Mengembalikan path tiap berkas
/// yang ditulis (urut [`PREVIEW_FILES`]). `Err` bila direktori/berkas tidak bisa ditulis
/// atau rasterisasi gagal.
pub fn capture_all(out_dir: &Path, ctx: &Context) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(out_dir)
        .map_err(|e| format!("gagal membuat direktori {}: {e}", out_dir.display()))?;
    ctx.set_pixels_per_point(1.0);

    let mut written: Vec<PathBuf> = Vec::with_capacity(PREVIEW_FILES.len());
    // Simpan tekstur (atlas font) SELAMA semua layar dirender: egui hanya mengirim
    // `TexturesDelta` tambahan (glyph baru) setiap frame setelah frame pertama, jadi
    // render kedua dan seterusnya akan kehilangan glyph lama kalau store dibangun ulang.
    let mut textures: TextureStore = TextureStore::new();
    for (screen, &(w, h)) in PREVIEW_SIZES.iter().enumerate() {
        // PNG dan JPEG satu layar memakai piksel yang sama (C# menyimpan ulang PNG
        // sebagai JPEG), jadi rasterisasi sekali saja.
        let rgba = match screen {
            0 => render_dashboard(ctx, w, h, false, 0, &mut textures)?,
            1 => render_dashboard(ctx, w, h, true, 2048, &mut textures)?,
            2 => render_progress(ctx, w, h, &mut textures)?,
            _ => render_completed(ctx, w, h, &mut textures)?,
        };
        let png_path = out_dir.join(PREVIEW_FILES[screen * 2]);
        save_png(&rgba, w, h, &png_path)?;
        written.push(png_path);

        let jpg_path = out_dir.join(PREVIEW_FILES[screen * 2 + 1]);
        save_jpeg(&rgba, w, h, &jpg_path)?;
        written.push(jpg_path);
    }
    theme::set_mode("Dark");
    Ok(written)
}

/// Render UI arbitrer offscreen ke berkas PNG (dipakai verifikasi visual dialog & popup).
pub fn render_ui_to_png(
    ctx: &Context,
    w: u32,
    h: u32,
    out_path: &Path,
    draw: impl FnMut(&mut egui::Ui),
) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("gagal membuat direktori {}: {e}", parent.display()))?;
    }
    ctx.set_pixels_per_point(1.0);
    theme::install_fallback_fonts(ctx);
    theme::apply_egui_visuals(ctx);
    let mut textures = TextureStore::new();
    let input = raw_input(w, h);
    let output = ctx.run_ui(input, draw);
    let rgba = rasterize(ctx, output, w, h, &mut textures)?;
    save_png(&rgba, w, h, out_path)
}

/// Render beberapa pass `Context::run_pass` penuh (mis. `HyperFetchApp::update` dengan modal
/// `egui::Window` terpusat) ke berkas PNG sambil mempertahankan atlas tekstur antar-frame.
pub fn render_pass_to_png(
    ctx: &Context,
    w: u32,
    h: u32,
    passes: usize,
    out_path: &Path,
    mut draw: impl FnMut(&Context),
) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("gagal membuat direktori {}: {e}", parent.display()))?;
    }
    ctx.set_pixels_per_point(1.0);
    theme::install_fallback_fonts(ctx);
    theme::apply_egui_visuals(ctx);
    let mut textures = TextureStore::new();
    let total_passes = passes.max(1);
    let mut last_rgba = Vec::new();
    for _ in 0..total_passes {
        let output = ctx.run_pass(raw_input(w, h), &mut draw);
        last_rgba = rasterize(ctx, output, w, h, &mut textures)?;
    }
    save_png(&last_rgba, w, h, out_path)
}

/// Direktori kosong (tanpa `downloads.json`) supaya queue dashboard kosong — paritas
/// `new MainForm(null)` di `Program.cs:125`.
fn empty_queue_dir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!(
        "hyperfetch_capture_preview_empty_queue_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).map_err(|e| format!("gagal membuat {}: {e}", dir.display()))?;
    Ok(dir)
}

fn raw_input(w: u32, h: u32) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(w as f32, h as f32),
        )),
        ..Default::default()
    }
}

/// Dashboard 1180x700: header/rail/toolbar/tabel/footer. `light` memilih palet;
/// `speed_limit_kbps` disuntikkan ke label batas kecepatan header (paritas
/// `ApplySpeedLimit(2048)` sebelum capture terang). Daftar tabel memakai
/// [`sample_dashboard_items`] (data contoh deterministik, 3 baris, baris 0 terpilih) —
/// penyimpangan sadar dari `new MainForm(null)` supaya bukti gate memperlihatkan tabel
/// ter-render; jalur jendela nyata tidak menyentuh ini.
fn render_dashboard(
    ctx: &Context,
    w: u32,
    h: u32,
    light: bool,
    speed_limit_kbps: u32,
    textures: &mut TextureStore,
) -> Result<Vec<u8>, String> {
    theme::set_mode(if light { "Light" } else { "Dark" });
    // Setel visual egui SEBELUM pass dimulai: perubahan style yang dilakukan di dalam
    // pass baru berlaku pada pass berikutnya (paritas begin_pass egui).
    theme::apply_egui_visuals(ctx);
    let cfg = AppConfig {
        speed_limit_kbps: speed_limit_kbps as i32,
        ..AppConfig::default()
    };

    let base = empty_queue_dir()?;
    let manager = Arc::new(DownloadManager::new(cfg.clone(), base));
    let mut app = HyperFetchApp::new(manager, cfg, false, None)
        .with_capture_items(sample_dashboard_items(), Some(0));

    let input = raw_input(w, h);
    // `run_pass` (bukan `run_ui`): root `Ui` tidak dipinjam selama closure, sehinggga
    // `HyperFetchApp::update` yang memakai `Context::root_ui` tidak panic.
    let output = ctx.run_pass(input, |ctx| app.update(ctx));
    rasterize(ctx, output, w, h, textures)
}

/// Jendela progress standalone (paritas `DownloadProgressForm` mode progress).
fn render_progress(ctx: &Context, w: u32, h: u32, textures: &mut TextureStore) -> Result<Vec<u8>, String> {
    theme::set_mode("Dark");
    theme::apply_egui_visuals(ctx);
    let item = sample_progress_item();
    let mut state = UiState::new();
    state.refresh(std::slice::from_ref(&item));
    state.popup_for(&item);
    let mut active_tab = task_window::TaskTab::Info;
    let mut settings_form =
        task_window::TaskSettingsForm::from_state(&AppConfig::default(), &item);

    let input = raw_input(w, h);
    let output = ctx.run_ui(input, |ui| {
        let p = *theme::palette();
        ui.painter().rect_filled(ui.max_rect(), 0.0, p.bg_canvas);
        let inner = ui.max_rect().shrink(14.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            let _ = task_window::draw_task_window_with_settings(
                ui,
                &mut state,
                &item,
                &mut active_tab,
                &mut settings_form,
            );
        });
    });
    rasterize(ctx, output, w, h, textures)
}

/// Jendela completed standalone (paritas `DownloadProgressForm` mode completed).
fn render_completed(ctx: &Context, w: u32, h: u32, textures: &mut TextureStore) -> Result<Vec<u8>, String> {
    theme::set_mode("Dark");
    theme::apply_egui_visuals(ctx);
    let item = sample_completed_item();
    let mut state = UiState::new();
    state.refresh(std::slice::from_ref(&item));
    // `draw_task_window` memanggil `tick_popup` → status Completed → completed view.

    let input = raw_input(w, h);
    let output = ctx.run_ui(input, |ui| {
        let p = *theme::palette();
        ui.painter().rect_filled(ui.max_rect(), 0.0, p.bg_canvas);
        let inner = ui.max_rect().shrink(14.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            task_window::draw_task_window(ui, &mut state, &item);
        });
    });
    rasterize(ctx, output, w, h, textures)
}

// ---------------------------------------------------------------------------
// Rasterizer perangkat lunak
// ---------------------------------------------------------------------------

/// Peta tekstur aktif (atlas font) yang bertahan antar layar.
type TextureStore = HashMap<TextureId, Texture>;

/// Tekstur RGBA8 premultiplied (byte persis seperti disimpan `Color32`).
struct Texture {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
}

fn color32_bytes(pixels: &[Color32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() * 4);
    for c in pixels {
        out.push(c.r());
        out.push(c.g());
        out.push(c.b());
        out.push(c.a());
    }
    out
}

/// Sampel bilinear, clamp-to-edge, atas tekstur premultiplied.
fn sample_texture(tex: &Texture, u: f32, v: f32) -> [f32; 4] {
    if tex.w == 0 || tex.h == 0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let x = u * tex.w as f32 - 0.5;
    let y = v * tex.h as f32 - 0.5;
    let x0 = x.floor();
    let y0 = y.floor();
    let fx = x - x0;
    let fy = y - y0;
    let get = |xi: i32, yi: i32| -> [f32; 4] {
        let cx = xi.clamp(0, tex.w as i32 - 1) as usize;
        let cy = yi.clamp(0, tex.h as i32 - 1) as usize;
        let o = (cy * tex.w + cx) * 4;
        [
            tex.rgba[o] as f32,
            tex.rgba[o + 1] as f32,
            tex.rgba[o + 2] as f32,
            tex.rgba[o + 3] as f32,
        ]
    };
    let (x0, y0) = (x0 as i32, y0 as i32);
    let c00 = get(x0, y0);
    let c10 = get(x0 + 1, y0);
    let c01 = get(x0, y0 + 1);
    let c11 = get(x0 + 1, y0 + 1);
    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let top = c00[c] + (c10[c] - c00[c]) * fx;
        let bot = c01[c] + (c11[c] - c01[c]) * fx;
        out[c] = top + (bot - top) * fy;
    }
    out
}

/// Rasterisasi output frame ke RGBA8 straight (un-premultiplied) berukuran `w x h`.
fn rasterize(
    ctx: &Context,
    output: FullOutput,
    w: u32,
    h: u32,
    textures: &mut TextureStore,
) -> Result<Vec<u8>, String> {
    let FullOutput {
        shapes,
        mut textures_delta,
        pixels_per_point,
        ..
    } = output;
    let ppp = if pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };

    for (id, deltas) in &textures_delta.set {
        for delta in deltas {
            let ImageData::Color(image) = &delta.image;
            let src = color32_bytes(&image.pixels);
            match delta.pos {
                None => {
                    textures.insert(
                        *id,
                        Texture {
                            w: image.size[0],
                            h: image.size[1],
                            rgba: src,
                        },
                    );
                }
                Some([px, py]) => {
                    if let Some(tex) = textures.get_mut(id) {
                        for row in 0..image.size[1] {
                            let dy = py + row;
                            if dy >= tex.h {
                                break;
                            }
                            for col in 0..image.size[0] {
                                let dx = px + col;
                                if dx >= tex.w {
                                    break;
                                }
                                let s = (row * image.size[0] + col) * 4;
                                let d = (dy * tex.w + dx) * 4;
                                tex.rgba[d..d + 4].copy_from_slice(&src[s..s + 4]);
                            }
                        }
                    }
                }
            }
        }
    }
    for id in &textures_delta.free {
        textures.remove(id);
    }
    textures_delta.clear();

    let fw = w as usize;
    let fh = h as usize;
    let mut fb = vec![0u8; fw * fh * 4]; // premultiplied, dibersihkan transparan
    let primitives = ctx.tessellate(shapes, ppp);
    for prim in primitives {
        if let Primitive::Mesh(mesh) = prim.primitive {
            let tex = textures.get(&mesh.texture_id);
            draw_mesh(&mut fb, fw, fh, &mesh, tex, prim.clip_rect, ppp);
        }
    }

    // Un-premultiply -> RGBA8 straight.
    let mut out = vec![0u8; fw * fh * 4];
    for (i, px) in fb.as_chunks::<4>().0.iter().enumerate() {
        let a = px[3];
        let o = i * 4;
        if a == 0 {
            continue;
        } else if a == 255 {
            out[o..o + 4].copy_from_slice(px);
        } else {
            for c in 0..3 {
                out[o + c] = ((px[c] as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8;
            }
            out[o + 3] = a;
        }
    }
    Ok(out)
}

#[inline]
fn edge(ax: f32, ay: f32, bx: f32, by: f32, px: f32, py: f32) -> f32 {
    (bx - ax) * (py - ay) - (by - ay) * (px - ax)
}

#[allow(clippy::too_many_arguments)]
fn draw_mesh(
    fb: &mut [u8],
    fw: usize,
    fh: usize,
    mesh: &Mesh,
    tex: Option<&Texture>,
    clip: Rect,
    ppp: f32,
) {
    let clip_x0 = (clip.min.x * ppp).floor().max(0.0) as i64;
    let clip_y0 = (clip.min.y * ppp).floor().max(0.0) as i64;
    let clip_x1 = (clip.max.x * ppp).ceil().min(fw as f32) as i64;
    let clip_y1 = (clip.max.y * ppp).ceil().min(fh as f32) as i64;
    if clip_x1 <= clip_x0 || clip_y1 <= clip_y0 {
        return;
    }

    for tri in mesh.indices.as_chunks::<3>().0 {
        let v0 = &mesh.vertices[tri[0] as usize];
        let v1 = &mesh.vertices[tri[1] as usize];
        let v2 = &mesh.vertices[tri[2] as usize];

        let ax = v0.pos.x * ppp;
        let ay = v0.pos.y * ppp;
        let bx = v1.pos.x * ppp;
        let by = v1.pos.y * ppp;
        let cx = v2.pos.x * ppp;
        let cy = v2.pos.y * ppp;

        let area = edge(ax, ay, bx, by, cx, cy);
        if area.abs() < 1e-9 {
            continue;
        }
        let inv = 1.0 / area;

        let minx = ax.min(bx).min(cx).floor().max(clip_x0 as f32) as i64;
        let maxx = ax.max(bx).max(cx).ceil().min(clip_x1 as f32) as i64;
        let miny = ay.min(by).min(cy).floor().max(clip_y0 as f32) as i64;
        let maxy = ay.max(by).max(cy).ceil().min(clip_y1 as f32) as i64;

        let c0 = v0.color;
        let c1 = v1.color;
        let c2 = v2.color;

        for y in miny..maxy {
            let py = y as f32 + 0.5;
            for x in minx..maxx {
                let px = x as f32 + 0.5;
                let wa = edge(bx, by, cx, cy, px, py) * inv;
                let wb = edge(cx, cy, ax, ay, px, py) * inv;
                let wc = edge(ax, ay, bx, by, px, py) * inv;
                if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                    continue;
                }

                let u = wa * v0.uv.x + wb * v1.uv.x + wc * v2.uv.x;
                let vv = wa * v0.uv.y + wb * v1.uv.y + wc * v2.uv.y;
                let ts = match tex {
                    Some(t) => sample_texture(t, u, vv),
                    None => [255.0, 255.0, 255.0, 255.0],
                };

                let cr = wa * c0.r() as f32 + wb * c1.r() as f32 + wc * c2.r() as f32;
                let cg = wa * c0.g() as f32 + wb * c1.g() as f32 + wc * c2.g() as f32;
                let cb = wa * c0.b() as f32 + wb * c1.b() as f32 + wc * c2.b() as f32;
                let ca = wa * c0.a() as f32 + wb * c1.a() as f32 + wc * c2.a() as f32;

                // egui: frag = warna vertex * tekstur (keduanya premultiplied).
                let fr = cr * ts[0] / 255.0;
                let fg = cg * ts[1] / 255.0;
                let fbl = cb * ts[2] / 255.0;
                let fa = ca * ts[3] / 255.0;

                // Composite premultiplied: dst = src + dst * (1 - src.a).
                let ia = 1.0 - fa / 255.0;
                let o = (y as usize * fw + x as usize) * 4;
                fb[o] = (fr + fb[o] as f32 * ia).round().clamp(0.0, 255.0) as u8;
                fb[o + 1] = (fg + fb[o + 1] as f32 * ia).round().clamp(0.0, 255.0) as u8;
                fb[o + 2] = (fbl + fb[o + 2] as f32 * ia).round().clamp(0.0, 255.0) as u8;
                fb[o + 3] = (fa + fb[o + 3] as f32 * ia).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Berkas keluaran + pembacaan ulang (dipakai test bukti)
// ---------------------------------------------------------------------------

fn save_png(rgba: &[u8], w: u32, h: u32, path: &Path) -> Result<(), String> {
    image::save_buffer(path, rgba, w, h, image::ExtendedColorType::Rgba8)
        .map_err(|e| format!("gagal menulis PNG {}: {e}", path.display()))
}

fn save_jpeg(rgba: &[u8], w: u32, h: u32, path: &Path) -> Result<(), String> {
    let rgb: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let img = image::RgbImage::from_raw(w, h, rgb)
        .ok_or_else(|| format!("buffer RGB tidak sesuai {}x{}", w, h))?;
    img.save(path)
        .map_err(|e| format!("gagal menulis JPEG {}: {e}", path.display()))
}

/// Dimensi berkas gambar, dibaca ulang lewat crate `image`.
pub fn read_image_size(path: &Path) -> Result<(u32, u32), String> {
    image::image_dimensions(path)
        .map_err(|e| format!("gagal membaca dimensi {}: {e}", path.display()))
}

/// Piksel RGBA (straight) pada `(x, y)`, dibaca ulang lewat crate `image`.
pub fn read_pixel(path: &Path, x: u32, y: u32) -> Result<[u8; 4], String> {
    let img = image::open(path)
        .map_err(|e| format!("gagal membuka {}: {e}", path.display()))?
        .to_rgba8();
    if x >= img.width() || y >= img.height() {
        return Err(format!(
            "({x},{y}) di luar {}x{} dari {}",
            img.width(),
            img.height(),
            path.display()
        ));
    }
    Ok(img.get_pixel(x, y).0)
}

/// Jumlah window top-level **terlihat** milik `pid` (bukti `--capture-preview` tidak
/// membuka jendela). Di non-Windows selalu 0.
#[cfg(windows)]
pub fn visible_window_count_for_pid(pid: u32) -> usize {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, TRUE};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
    };

    struct Ctx {
        pid: u32,
        count: usize,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        let mut wpid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut wpid));
            if wpid == ctx.pid && IsWindowVisible(hwnd).as_bool() {
                ctx.count += 1;
            }
        }
        TRUE
    }

    let mut ctx = Ctx { pid, count: 0 };
    unsafe {
        let _ = EnumWindows(Some(callback), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.count
}

/// Non-Windows: tidak ada window yang bisa dienumerasi.
#[cfg(not(windows))]
pub fn visible_window_count_for_pid(_pid: u32) -> usize {
    0
}
