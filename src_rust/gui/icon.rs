//! Ikon aplikasi & tray — rasterisasi deterministik di CPU (Option 4: Hex Core).
//!
//! Desain & warna mengikuti `DarkTheme` (`theme.rs`) dan `IconFactory.RenderMasterLogo256`:
//! 1. Lencana heksagon bersudut membulat (`60*i - 90` deg) dengan isi gradien 135°
//!    `BgSurface` (`#191B22`) -> deep canvas (`#0F1016`) dan border gradien
//!    `AccentCyan` (`#56A8F5`) -> `AccentPurple` (`#A367F7`).
//! 2. Cincin heksagon dalam tipis `rgba(136, 152, 252, 55)`.
//! 3. Monogram "H" bergaya (dua pilar vertikal membulat + palang tengah V-bridge) dengan
//!    gradien vertikal `AccentInk` (`#FAFBFF`) -> `AccentOnSurface` (`#8898FC`).
//! 4. Berlian pulse kecil di bawah simpul V-bridge bergradien `AccentCyan` (`#56A8F5`) ->
//!    `AccentPrimary` (`#7C72F6`) (atau `AccentPurple` `#A367F7` saat `active_accent`).
//!
//! Setiap piksel keluar dari supersampling 4x4 (16 sampel) dengan akumulasi
//! *un-premultiplied* dan latar luar transparan (`alpha == 0`). Deterministik penuh.

use std::io;
use std::path::Path;

/// Empat ukuran ikon extension/installer (`icon16.png`..`icon128.png`).
pub const ICON_SIZES: [u32; 4] = [16, 32, 48, 128];

/// Latar mode gelap `#13141A` (= 19,20,26).
pub const ICON_BACKGROUND: [u8; 3] = [19, 20, 26];

/// Warna aksen utama `accent_primary` `#7C72F6` (= 124,114,246).
pub const ICON_ACCENT: [u8; 3] = [124, 114, 246];

/// Warna teks terang `accent_ink` `#FAFBFF` (= 250,251,255).
pub const ICON_INK: [u8; 3] = [250, 251, 255];

/// Gradien dasar isian heksagon: `BgSurface` `#191B22` (= 25,27,34).
pub const ICON_FILL_TOP: [u8; 3] = [25, 27, 34];

/// Gradien akhir isian heksagon: deep canvas `#0F1016` (= 15,16,22).
pub const ICON_INNER: [u8; 3] = [15, 16, 22];

/// Gradien aksen awal: `AccentCyan` `#56A8F5` (= 86,168,245).
pub const GRADIENT_CYAN: [u8; 3] = [86, 168, 245];

/// Gradien aksen akhir: `AccentPurple` `#A367F7` (= 163,103,247).
pub const GRADIENT_PURPLE: [u8; 3] = [163, 103, 247];

/// Gradien bawah monogram H: `AccentOnSurface` `#8898FC` (= 136,152,252).
pub const INK_BOTTOM: [u8; 3] = [136, 152, 252];

/// Cincin heksagon dalam tipis: `rgba(136, 152, 252, 55)`.
const INNER_RING_RGB: [u8; 3] = [136, 152, 252];
const INNER_RING_ALPHA: f32 = 55.0 / 255.0;

/// Sub-sampel per sumbu; 4x4 = 16 sampel per piksel (anti-aliasing tanpa GPU).
const SUPERSAMPLE: u32 = 4;

/// Interpolasi linear per kanal; `t` dijepit ke `[0, 1]`.
fn lerp(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let mix = |i: usize| {
        let v = a[i] as f32 + (b[i] as f32 - a[i] as f32) * t;
        v.round().clamp(0.0, 255.0) as u8
    };
    [mix(0), mix(1), mix(2)]
}

fn blend_over(dst: [u8; 3], src: [u8; 3], alpha: f32) -> [u8; 3] {
    let a = alpha.clamp(0.0, 1.0);
    let mix = |i: usize| {
        let v = dst[i] as f32 * (1.0 - a) + src[i] as f32 * a;
        v.round().clamp(0.0, 255.0) as u8
    };
    [mix(0), mix(1), mix(2)]
}

/// Signed distance untuk heksagon berujung runcing di atas/bawah (`60*i - 90` deg)
/// dengan jari-jari luar `circumradius` dan radius sudut `corner_r`.
fn sd_rounded_hex(px: f32, py: f32, cx: f32, cy: f32, circumradius: f32, corner_r: f32) -> f32 {
    // Rotasi 90° (tukar x & y) mengubah heksagon flat-top menjadi pointy-top.
    let mut x = (py - cy).abs();
    let mut y = (px - cx).abs();
    const KX: f32 = -0.8660254;
    const KY: f32 = 0.5;
    const KZ: f32 = 0.57735027;

    let dot = KX * x + KY * y;
    if dot < 0.0 {
        x -= 2.0 * dot * KX;
        y -= 2.0 * dot * KY;
    }

    let r_apothem = circumradius * 0.8660254 - corner_r * KZ;
    let clamped_x = x.clamp(-KZ * r_apothem, KZ * r_apothem);
    let dx = x - clamped_x;
    let dy = y - r_apothem;
    let dist = (dx * dx + dy * dy).sqrt();
    let sd = if dy < 0.0 { -dist } else { dist };
    sd - corner_r
}

/// Signed distance untuk persegi panjang bersudut membulat.
fn sd_rounded_rect(px: f32, py: f32, x0: f32, y0: f32, w: f32, h: f32, r: f32) -> f32 {
    let hx = w * 0.5;
    let hy = h * 0.5;
    let dx = (px - (x0 + hx)).abs() - (hx - r);
    let dy = (py - (y0 + hy)).abs() - (hy - r);
    let ox = dx.max(0.0);
    let oy = dy.max(0.0);
    (ox * ox + oy * oy).sqrt() + dx.min(0.0).max(dy.min(0.0)) - r
}

/// Uji titik-dalam-poligon (even-odd ray casting).
fn point_in_polygon(px: f32, py: f32, poly: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Jarak terdekat titik ke tepi poligon; negatif di dalam, positif di luar.
fn sd_polygon(px: f32, py: f32, poly: &[(f32, f32)]) -> f32 {
    let n = poly.len();
    let mut min_d2 = f32::MAX;
    for i in 0..n {
        let (ax, ay) = poly[i];
        let (bx, by) = poly[(i + 1) % n];
        let ex = bx - ax;
        let ey = by - ay;
        let wx = px - ax;
        let wy = py - ay;
        let len2 = ex * ex + ey * ey;
        let t = if len2 > 1e-6 {
            ((wx * ex + wy * ey) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let dx = wx - ex * t;
        let dy = wy - ey * t;
        let d2 = dx * dx + dy * dy;
        if d2 < min_d2 {
            min_d2 = d2;
        }
    }
    let d = min_d2.sqrt();
    if point_in_polygon(px, py, poly) { -d } else { d }
}

/// Warna satu titik sampel untuk logo Option 4 (Hex Core), atau `None` jika transparan.
fn sample_color(px: f32, py: f32, side: f32, active_accent: bool) -> Option<[u8; 3]> {
    let s = side / 256.0;
    let cx = 128.0 * s;
    let cy = 128.0 * s;

    let outer_sd = sd_rounded_hex(px, py, cx, cy, 114.0 * s, 11.0 * s);
    let border_half = (4.25 * s).max(0.45);
    if outer_sd > border_half {
        return None;
    }

    // Gradien diagonal 135° dari (14,14) -> (242,242) (dinormalisasi terhadap skala s).
    let g_start = 14.0 * s;
    let g_span = 228.0 * s;
    let t_diag = ((px - g_start) + (py - g_start)) / (2.0 * g_span);

    if outer_sd >= -border_half {
        return Some(lerp(GRADIENT_CYAN, GRADIENT_PURPLE, t_diag));
    }

    // Pulse diamond di bawah simpul V-bridge.
    let diamond = [
        (128.0 * s, 161.0 * s),
        (141.0 * s, 176.0 * s),
        (128.0 * s, 191.0 * s),
        (115.0 * s, 176.0 * s),
    ];
    if sd_polygon(px, py, &diamond) <= 1.2 * s {
        let pulse_t = ((px - 115.0 * s) + (py - 161.0 * s)) / ((26.0 + 30.0) * s);
        let pulse_end = if active_accent {
            GRADIENT_PURPLE
        } else {
            ICON_ACCENT
        };
        return Some(lerp(GRADIENT_CYAN, pulse_end, pulse_t));
    }

    // Monogram "H" (dua pilar membulat + palang tengah V-bridge).
    let in_left = sd_rounded_rect(px, py, 76.0 * s, 64.0 * s, 26.0 * s, 126.0 * s, 10.0 * s) <= 0.0;
    let in_right = sd_rounded_rect(px, py, 154.0 * s, 64.0 * s, 26.0 * s, 126.0 * s, 10.0 * s) <= 0.0;
    let v_bridge = [
        (94.0 * s, 102.0 * s),
        (128.0 * s, 126.0 * s),
        (162.0 * s, 102.0 * s),
        (162.0 * s, 126.0 * s),
        (128.0 * s, 150.0 * s),
        (94.0 * s, 126.0 * s),
    ];
    let in_bridge = sd_polygon(px, py, &v_bridge) <= 1.2 * s;
    if in_left || in_right || in_bridge {
        let t_ink = (py - 62.0 * s) / (130.0 * s);
        return Some(lerp(ICON_INK, INK_BOTTOM, t_ink));
    }

    // Isian gelap dasar + cincin heksagon dalam tipis.
    let mut fill = lerp(ICON_FILL_TOP, ICON_INNER, t_diag);
    let inner_sd = sd_rounded_hex(px, py, cx, cy, 98.0 * s, 9.0 * s);
    let inner_half = (1.1 * s).max(0.35);
    if inner_sd.abs() <= inner_half {
        fill = blend_over(fill, INNER_RING_RGB, INNER_RING_ALPHA);
    }
    Some(fill)
}

/// Render ikon RGBA8 berukuran `size x size`; area di luar heksagon beralfa 0 dan RGB 0.
fn render(size: u32, active_accent: bool) -> Vec<u8> {
    let side = size as f32;
    let step = 1.0 / SUPERSAMPLE as f32;
    let samples = SUPERSAMPLE * SUPERSAMPLE;
    let mut out = vec![0u8; (size as usize) * (size as usize) * 4];

    for y in 0..size {
        for x in 0..size {
            let mut acc = [0u32; 3];
            let mut covered = 0u32;
            for sy in 0..SUPERSAMPLE {
                let py = y as f32 + (sy as f32 + 0.5) * step;
                for sx in 0..SUPERSAMPLE {
                    let px = x as f32 + (sx as f32 + 0.5) * step;
                    if let Some(c) = sample_color(px, py, side, active_accent) {
                        acc[0] += c[0] as u32;
                        acc[1] += c[1] as u32;
                        acc[2] += c[2] as u32;
                        covered += 1;
                    }
                }
            }
            if covered == 0 {
                continue;
            }
            let offset = ((y * size + x) * 4) as usize;
            for k in 0..3 {
                out[offset + k] = ((acc[k] + covered / 2) / covered) as u8;
            }
            out[offset + 3] = ((covered * 255 + samples / 2) / samples) as u8;
        }
    }
    out
}

/// Ikon aplikasi sebagai RGBA8: `(buffer, lebar, tinggi)` dengan
/// `buffer.len() == size * size * 4`.
pub fn app_icon_rgba(size: u32) -> (Vec<u8>, u32, u32) {
    app_icon_rgba_with_accent(size, false)
}

/// Varian ikon dengan opsi aksen aktif (ungu lebih terang pada pulse diamond).
pub fn app_icon_rgba_with_accent(size: u32, active_accent: bool) -> (Vec<u8>, u32, u32) {
    if size == 0 {
        return (Vec::new(), 0, 0);
    }
    (render(size, active_accent), size, size)
}

/// Tulis ikon `size` ke `path` sebagai PNG 8-bit RGBA.
pub fn save_png(path: &Path, size: u32) -> io::Result<()> {
    let (rgba, width, height) = app_icon_rgba(size);
    image::save_buffer_with_format(
        path,
        &rgba,
        width,
        height,
        image::ExtendedColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|e| io::Error::other(format!("gagal menulis PNG {}: {e}", path.display())))
}
