//! Token tema HyperFetch — port langsung `src/DarkTheme.cs`.
//!
//! Semua nilai warna di sini adalah **salin persis** dari kode C# (`DarkTheme.cs` baris 17-54),
//! bukan dari prosa spec §6 (prosa itu memuat palet lama amber/sage/brick yang tidak ada di
//! kode; aksen sebenarnya `#7C72F6` = 124,114,246).
//!
//! Mode (gelap/terang) disimpan di satu flag global `AtomicBool` karena C# juga memakai state
//! statis (`DarkTheme.IsLightMode`) dan suite dijalankan `--test-threads=1`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use egui::Color32;

/// Palet lengkap: 14 token mode-aware + 9 warna tetap.
///
/// Token mode-aware bernilai berbeda antara mode gelap dan terang; warna tetap tidak berubah.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    // ---- 14 token mode-aware (dark | light) ----
    /// `BgCanvas`: 19,20,26 | 234,234,237
    pub bg_canvas: Color32,
    /// `BgSurface`: 25,27,34 | 243,243,246
    pub bg_surface: Color32,
    /// `BgHeader`: 33,35,44 | 223,223,228
    pub bg_header: Color32,
    /// `BgElevated`: 38,41,52 | 216,217,223
    pub bg_elevated: Color32,
    /// `BgSelected`: 44,48,62 | 208,210,222
    pub bg_selected: Color32,
    /// `BgRowAlt`: 22,24,31 | 238,238,242
    pub bg_row_alt: Color32,
    /// `BorderSubtle`: 46,50,62 | 204,205,212
    pub border_subtle: Color32,
    /// `BorderStrong`: 68,74,92 | 176,178,188
    pub border_strong: Color32,
    /// `TextPrimary`: 238,240,246 | 28,30,36
    pub text_primary: Color32,
    /// `TextSecondary`: 176,182,196 | 78,82,94
    pub text_secondary: Color32,
    /// `TextMuted`: 118,124,140 | 120,125,138
    pub text_muted: Color32,
    /// `AccentOnSurface`: 136,152,252 | 94,78,214
    pub accent_on_surface: Color32,
    /// `AccentSoft`: 42,40,74 | 222,220,248
    pub accent_soft: Color32,
    /// `HoverWash`: 34,37,47 | 226,227,234
    pub hover_wash: Color32,

    // ---- 9 warna tetap (tidak bergantung mode) ----
    /// `AccentCyan` = #56A8F5
    pub accent_cyan: Color32,
    /// `AccentPurple` = #A367F7
    pub accent_purple: Color32,
    /// `AccentPrimary` = #7C72F6 (aksen utama)
    pub accent_primary: Color32,
    /// `AccentActive` = #609EF6
    pub accent_active: Color32,
    /// `AccentPaused` = #F59E0B (amber pause)
    pub accent_paused: Color32,
    /// `AccentWarn` = #F59E0B (sama dengan `accent_paused` di C#)
    pub accent_warn: Color32,
    /// `AccentDanger` = #EF5350
    pub accent_danger: Color32,
    /// `AccentSuccess` = #34C759
    pub accent_success: Color32,
    /// `AccentInk` = #FAFBFF (teks putih di atas ungu/cyan)
    pub accent_ink: Color32,
}

/// Alias pendek `const fn` supaya tabel palet di bawah bisa dibaca sebagai angka.
const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Palet mode gelap (`DarkTheme.IsLightMode == false`).
static DARK: Palette = Palette {
    bg_canvas: rgb(19, 20, 26),
    bg_surface: rgb(25, 27, 34),
    bg_header: rgb(33, 35, 44),
    bg_elevated: rgb(38, 41, 52),
    bg_selected: rgb(44, 48, 62),
    bg_row_alt: rgb(22, 24, 31),
    border_subtle: rgb(46, 50, 62),
    border_strong: rgb(68, 74, 92),
    text_primary: rgb(238, 240, 246),
    text_secondary: rgb(176, 182, 196),
    text_muted: rgb(118, 124, 140),
    accent_on_surface: rgb(136, 152, 252),
    accent_soft: rgb(42, 40, 74),
    hover_wash: rgb(34, 37, 47),

    accent_cyan: rgb(86, 168, 245),
    accent_purple: rgb(163, 103, 247),
    accent_primary: rgb(124, 114, 246),
    accent_active: rgb(96, 158, 246),
    accent_paused: rgb(245, 158, 11),
    accent_warn: rgb(245, 158, 11),
    accent_danger: rgb(239, 83, 80),
    accent_success: rgb(52, 199, 89),
    accent_ink: rgb(250, 251, 255),
};

/// Palet mode terang (`DarkTheme.IsLightMode == true`).
static LIGHT: Palette = Palette {
    bg_canvas: rgb(234, 234, 237),
    bg_surface: rgb(243, 243, 246),
    bg_header: rgb(223, 223, 228),
    bg_elevated: rgb(216, 217, 223),
    bg_selected: rgb(208, 210, 222),
    bg_row_alt: rgb(238, 238, 242),
    border_subtle: rgb(204, 205, 212),
    border_strong: rgb(176, 178, 188),
    text_primary: rgb(28, 30, 36),
    text_secondary: rgb(78, 82, 94),
    text_muted: rgb(120, 125, 138),
    accent_on_surface: rgb(94, 78, 214),
    accent_soft: rgb(222, 220, 248),
    hover_wash: rgb(226, 227, 234),

    // Warna tetap sama dengan mode gelap.
    accent_cyan: rgb(86, 168, 245),
    accent_purple: rgb(163, 103, 247),
    accent_primary: rgb(124, 114, 246),
    accent_active: rgb(96, 158, 246),
    accent_paused: rgb(245, 158, 11),
    accent_warn: rgb(245, 158, 11),
    accent_danger: rgb(239, 83, 80),
    accent_success: rgb(52, 199, 89),
    accent_ink: rgb(250, 251, 255),
};

/// Mode terang aktif? (paritas `DarkTheme.IsLightMode`)
static IS_LIGHT: AtomicBool = AtomicBool::new(false);

/// Radius kotak teks (`CreateRoundedTextBox`, `DarkTheme.cs:320`).
pub const RADIUS_TEXT_BOX: f32 = 8.0;
/// Radius kartu rail (`MainForm.cs:239`).
pub const RADIUS_RAIL_CARD: f32 = 12.0;
/// Radius search pill (`MainForm.cs:162`).
pub const RADIUS_SEARCH_PILL: f32 = 17.0;
/// Radius kartu view completed (`DownloadProgressForm.cs:338`).
pub const RADIUS_COMPLETED_CARD: f32 = 12.0;
/// Radius kartu segmen (`DownloadProgressForm.cs:287`).
pub const RADIUS_SEGMENTS_CARD: f32 = 10.0;
/// Radius header tab (`DownloadProgressForm.cs:120`).
pub const RADIUS_TAB_HEADER: f32 = 8.0;
/// Tinggi `MeterRule` (`CustomControls.cs:288`).
pub const METER_HEIGHT: f32 = 14.0;

/// Palet sesuai mode yang aktif.
pub fn palette() -> &'static Palette {
    if is_light() {
        &LIGHT
    } else {
        &DARK
    }
}

/// `true` bila string mode berarti tema terang (`Light`/`White`, tanpa beda huruf).
/// Paritas `DarkTheme.SetTheme` (`DarkTheme.cs:111-116`).
pub fn mode_is_light(mode: &str) -> bool {
    mode.eq_ignore_ascii_case("Light") || mode.eq_ignore_ascii_case("White")
}

/// Set mode tema. `Light`/`White` (tanpa beda huruf besar/kecil) → terang, selain itu gelap.
/// Paritas `DarkTheme.SetTheme` (`DarkTheme.cs:111-116`).
pub fn set_mode(mode: &str) {
    IS_LIGHT.store(mode_is_light(mode), Ordering::SeqCst);
}

/// Mode terang aktif?
pub fn is_light() -> bool {
    IS_LIGHT.load(Ordering::SeqCst)
}

/// Warna aksen untuk teks status. Prefix match (tanpa beda huruf besar/kecil, setelah trim).
/// Paritas `DarkTheme.GetStatusAccentColor` (`DarkTheme.cs:118-128`).
pub fn status_accent(status: &str) -> Color32 {
    let lower = status.trim().to_ascii_lowercase();
    let p = palette();
    if lower.starts_with("completed") || lower.starts_with("finished") {
        return p.accent_success;
    }
    if lower.starts_with("downloading") || lower.starts_with("connecting") {
        return p.accent_on_surface;
    }
    if lower.starts_with("verifying") {
        return p.accent_purple;
    }
    if lower.starts_with("paused") {
        return p.accent_paused;
    }
    if lower.starts_with("error") {
        return p.accent_danger;
    }
    p.text_primary
}

/// Radius tombol aksi: `min(18, height / 2)`. Paritas `DarkTheme.cs:192`.
pub fn radius_action_button(height: f32) -> f32 {
    (height / 2.0).min(18.0)
}

/// Setel `egui::Visuals` dari palet aktif supaya widget bawaan egui (tombol menu,
/// `selectable_label`, kotak teks, jendela) memakai warna HyperFetch, bukan default egui.
///
/// Penting di mode terang: default egui memakai visual gelap sehingga teks yang tidak
/// diberi warna eksplisit (mis. daftar kategori rail) jadi terang-di-atas-terang dan
/// nyaris tak terbaca — C# selalu menggambar labelnya sendiri dengan token palet.
pub fn apply_egui_visuals(ctx: &egui::Context) {
    let light = is_light();
    let p = palette();
    let mut v = if light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    v.dark_mode = !light;
    v.override_text_color = Some(p.text_primary);
    v.panel_fill = p.bg_canvas;
    v.window_fill = p.bg_surface;
    v.window_stroke = egui::Stroke::new(1.0, p.border_subtle);
    v.extreme_bg_color = p.bg_canvas;
    v.faint_bg_color = p.bg_row_alt;
    v.selection = egui::style::Selection {
        bg_fill: p.bg_selected,
        stroke: egui::Stroke::new(1.0, p.accent_on_surface),
    };

    let stroke = |c: egui::Color32| egui::Stroke::new(1.0, c);
    v.widgets.noninteractive.fg_stroke = stroke(p.text_primary);
    v.widgets.noninteractive.bg_fill = p.bg_canvas;
    v.widgets.noninteractive.bg_stroke = stroke(p.border_subtle);

    v.widgets.inactive.weak_bg_fill = p.bg_elevated;
    v.widgets.inactive.bg_fill = p.bg_elevated;
    v.widgets.inactive.bg_stroke = stroke(p.border_subtle);
    v.widgets.inactive.fg_stroke = stroke(p.text_primary);

    v.widgets.hovered.weak_bg_fill = p.hover_wash;
    v.widgets.hovered.bg_fill = p.hover_wash;
    v.widgets.hovered.bg_stroke = stroke(p.border_strong);
    v.widgets.hovered.fg_stroke = stroke(p.text_primary);

    v.widgets.active.weak_bg_fill = p.bg_selected;
    v.widgets.active.bg_fill = p.bg_selected;
    v.widgets.active.bg_stroke = stroke(p.border_strong);
    v.widgets.active.fg_stroke = stroke(p.text_primary);

    v.widgets.open = v.widgets.active;

    ctx.set_theme(if light {
        egui::ThemePreference::Light
    } else {
        egui::ThemePreference::Dark
    });
    ctx.set_visuals_of(egui::Theme::Light, v.clone());
    ctx.set_visuals_of(egui::Theme::Dark, v);
}

const FALLBACK_FONT_NAME: &str = "hyperfetch_system_fallback";
static CACHED_FALLBACK_FONT: OnceLock<Option<Arc<Vec<u8>>>> = OnceLock::new();

fn load_system_fallback_font_bytes() -> Option<&'static Arc<Vec<u8>>> {
    CACHED_FALLBACK_FONT
        .get_or_init(|| {
            #[cfg(windows)]
            let candidates: &[&str] = &[
                r"C:\Windows\Fonts\msyh.ttc",
                r"C:\Windows\Fonts\segoeui.ttf",
            ];
            #[cfg(not(windows))]
            let candidates: &[&str] = &[
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            ];
            for path in candidates {
                if let Ok(bytes) = std::fs::read(path) {
                    if !bytes.is_empty() {
                        return Some(Arc::new(bytes));
                    }
                }
            }
            None
        })
        .as_ref()
}

/// Pasang font fallback sistem (CJK / Unicode) ke belakang keluarga Proportional & Monospace
/// tanpa mengubah metrik font Latin bawaan egui. Aman dipanggil berulang (sekali per Context).
pub fn install_fallback_fonts(ctx: &egui::Context) {
    let key = egui::Id::unique("hyperfetch_fallback_fonts_installed");
    let already = ctx.data_mut(|d| d.get_temp::<bool>(key).unwrap_or(false));
    if already {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(key, true));

    let Some(bytes) = load_system_fallback_font_bytes() else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        FALLBACK_FONT_NAME.to_string(),
        Arc::new(egui::FontData::from_owned(bytes.as_ref().clone())),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push(FALLBACK_FONT_NAME.to_string());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .push(FALLBACK_FONT_NAME.to_string());
    ctx.set_fonts(fonts);
}
