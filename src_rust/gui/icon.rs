//! Ikon aplikasi & tray — rasterisasi deterministik di CPU, tanpa GPU dan tanpa crate grafis.
//!
//! Acuan bentuk & warna: `IconFactory.RenderMasterLogo256` (`src/IconFactory.cs:189-304`).
//! Urutan lukis C# dipertahankan: (1) disc luar bergradien linear cyan→ungu, (2) disc dalam
//! `cDeep` gelap, (3) cradle bergradien di lengkung bawah disc dalam, (4) panah unduh
//! bergradien vertikal putih→`#E8F0FF`. Latar kanvas transparan (`g.Clear(Color.Transparent)`),
//! jadi seluruh area di luar disc beralfa 0.
//!
//! Port ini **tidak** memakai GDI+, `tiny-skia`, atau `resvg`: setiap piksel keluar dari
//! supersampling 4x4 (16 sampel) dengan akumulasi *un-premultiplied* — alfa = fraksi sampel
//! yang tertutup, RGB = rata-rata sampel tertutup — sehingga tepi disc/ring/panah ter-blend.
//! Hasilnya deterministik: tidak ada state global, cache, waktu, atau seed acak.
//!
//! Perbedaan yang tersisa dari C# (dicatat di laporan fix round 4):
//! - Sudut panah poligon tajam; `CreateFilletedPolygon` (radius fillet 0.022-0.055 S) tidak ditiru.
//! - Downsampling: C# merender 256x256 lalu `StepDownsample` bikubik progresif; port ini
//!   merasterisasi langsung pada ukuran target dengan 16 sampel/piksel (bukan bikubik).
//! - Varian `activeAccent` (ungu `#845EFF`) tidak dipakai: API publik tidak punya parameter itu,
//!   jadi selalu ungu pasif `#A65CFC` seperti C# dengan `activeAccent == false`.

use std::io;
use std::path::Path;

/// Empat ukuran ikon extension/installer — paritas `IconFactory.EnsureExtensionIcons`
/// (`src/IconFactory.cs:870`), yang menulis `icon16.png`..`icon128.png`.
pub const ICON_SIZES: [u32; 4] = [16, 32, 48, 128];

/// Latar mode gelap `#13141A` (= 19,20,26) — acuan brief untuk area gelap di dalam disc.
/// Di C# area luar disc transparan, bukan warna ini; test membandingkannya dengan `ICON_INNER`.
pub const ICON_BACKGROUND: [u8; 3] = [19, 20, 26];

/// Warna tengah gradien disc `accent_primary` `#7C72F6` (= 124,114,246). C# tidak memakai
/// warna solid: nilai ini kira-kira titik `t ≈ 0.57` gradien `#44B4FF → #A65CFC`.
pub const ICON_ACCENT: [u8; 3] = [124, 114, 246];

/// Warna rujukan tanda panah versi Task 7 (`accent_ink` `#FAFBFF`). Panah sekarang bergradien
/// `#FFFFFF → #E8F0FF` seperti C#; konstanta tinggal acuan toleransi test.
pub const ICON_INK: [u8; 3] = [250, 251, 255];

/// Disc dalam: `cDeep` `Color.FromArgb(20, 23, 33)` (`IconFactory.cs:207`) = `#141721`.
pub const ICON_INNER: [u8; 3] = [20, 23, 33];

/// Gradien disc: `cCyan` `Color.FromArgb(68, 180, 255)` (`IconFactory.cs:208`) = `#44B4FF`.
pub const GRADIENT_CYAN: [u8; 3] = [68, 180, 255];

/// Gradien disc: `cPurple` `Color.FromArgb(166, 92, 252)` (`IconFactory.cs:209`) = `#A65CFC`.
pub const GRADIENT_PURPLE: [u8; 3] = [166, 92, 252];

/// Ujung atas gradien panah: `Color.FromArgb(255, 255, 255)` (`IconFactory.cs:288`).
pub const ARROW_TOP: [u8; 3] = [255, 255, 255];

/// Ujung bawah gradien panah: `Color.FromArgb(232, 240, 255)` (`IconFactory.cs:288`) = `#E8F0FF`.
pub const ARROW_BOTTOM: [u8; 3] = [232, 240, 255];

/// Sub-sampel per sumbu; 4x4 = 16 sampel per piksel (anti-aliasing tanpa GPU).
const SUPERSAMPLE: u32 = 4;

/// Padding luar sebagai fraksi sisi: C# `pad = 10f` pada kanvas 256 (`IconFactory.cs:201`).
const PAD: f32 = 10.0 / 256.0;

/// Lebar ring sebagai fraksi sisi: C# `ringWidth = 24f` pada kanvas 256 (`:220`).
const RING_WIDTH: f32 = 24.0 / 256.0;

// Geometri panah (fraksi sisi) — `IconFactory.cs:263-269`.
const SHAFT_HALF: f32 = 0.082;
const WING_HALF: f32 = 0.245;
const TOP_Y: f32 = 0.205;
const ARMPIT_Y: f32 = 0.435;
const WING_TOP_Y: f32 = 0.415;
const TIP_Y: f32 = 0.665;

/// Interpolasi linear per kanal; `t` dijepit ke `[0, 1]` sehingga `t == 0` dan `t == 1`
/// menghasilkan warna titik akhir **persis**.
fn lerp(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let mix = |i: usize| {
        let v = a[i] as f32 + (b[i] as f32 - a[i] as f32) * t;
        v.round().clamp(0.0, 255.0) as u8
    };
    [mix(0), mix(1), mix(2)]
}

/// Poligon panah unduh (`arrowPts`, `IconFactory.cs:271-280`) dalam koordinat piksel.
///
/// Sudut membulat C# (`CreateFilletedPolygon`) tidak ditiru; poligon tajam dipakai supaya
/// rasterisasinya sederhana dan bisa dibuktikan tanpa ketergantungan crate gambar.
fn arrow_polygon(side: f32) -> [(f32, f32); 7] {
    let cx = side * 0.5;
    [
        (cx - side * SHAFT_HALF, side * TOP_Y),
        (cx + side * SHAFT_HALF, side * TOP_Y),
        (cx + side * SHAFT_HALF, side * ARMPIT_Y),
        (cx + side * WING_HALF, side * WING_TOP_Y),
        (cx, side * TIP_Y),
        (cx - side * WING_HALF, side * WING_TOP_Y),
        (cx - side * SHAFT_HALF, side * ARMPIT_Y),
    ]
}

/// Uji titik-dalam-poligon (even-odd ray casting). Deterministik, tanpa alokasi.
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

/// Lengkung cradle bawah (`IconFactory.cs:236-262`): busur `16°`..`164°` pada tepi bawah disc
/// dalam, ditutup kurva Bezier kubik dengan kendali `(cx ∓ 0.35r, cy + 0.14r)`. Daerah isian
/// adalah bulan-sabit di bawah kurva: titik harus di dalam disc dalam, `x` di antara kedua
/// ujung busur, dan `y` di bawah kurva (sumbu `y` GDI+ menghadap ke bawah).
struct Cradle {
    cx: f32,
    cy: f32,
    r: f32,
    x0: f32,
    x1: f32,
    /// Titik kurva terurut naik pada `x` (kurva monoton karena `x(t)` monoton).
    curve: Vec<(f32, f32)>,
}

impl Cradle {
    fn new(side: f32) -> Self {
        let center = side * 0.5;
        let r = side * 0.5 - side * PAD - side * RING_WIDTH;
        let rad_l = 164.0f32.to_radians();
        let rad_r = 16.0f32.to_radians();
        let p0 = (center + rad_l.cos() * r, center + rad_l.sin() * r);
        let p3 = (center + rad_r.cos() * r, center + rad_r.sin() * r);
        let c1 = (center - r * 0.35, center + r * 0.14);
        let c2 = (center + r * 0.35, center + r * 0.14);
        const STEPS: u32 = 64;
        let curve: Vec<(f32, f32)> = (0..=STEPS)
            .map(|i| {
                let t = i as f32 / STEPS as f32;
                let mt = 1.0 - t;
                let (b0, b1, b2, b3) =
                    (mt * mt * mt, 3.0 * mt * mt * t, 3.0 * mt * t * t, t * t * t);
                (
                    b0 * p0.0 + b1 * c1.0 + b2 * c2.0 + b3 * p3.0,
                    b0 * p0.1 + b1 * c1.1 + b2 * c2.1 + b3 * p3.1,
                )
            })
            .collect();
        let (x0, x1) = (curve[0].0, curve[curve.len() - 1].0);
        Self { cx: center, cy: center, r, x0, x1, curve }
    }

    /// `y` kurva pada `x` — interpolasi linear di antara titik sampel.
    fn curve_y(&self, x: f32) -> f32 {
        let n = self.curve.len();
        if x <= self.curve[0].0 {
            return self.curve[0].1;
        }
        if x >= self.curve[n - 1].0 {
            return self.curve[n - 1].1;
        }
        let (mut lo, mut hi) = (0usize, n - 1);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if self.curve[mid].0 <= x {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let (xa, ya) = self.curve[lo];
        let (xb, yb) = self.curve[hi];
        if xb <= xa {
            return ya;
        }
        ya + (yb - ya) * (x - xa) / (xb - xa)
    }

    fn contains(&self, px: f32, py: f32) -> bool {
        if px < self.x0 || px > self.x1 {
            return false;
        }
        let dx = px - self.cx;
        let dy = py - self.cy;
        if dx * dx + dy * dy > self.r * self.r {
            return false;
        }
        py >= self.curve_y(px)
    }
}

/// Warna satu titik sampel, atau `None` bila titik itu di luar disc (= transparan).
///
/// Urutan prioritas mengikuti urutan lukis C#: panah > cradle > disc dalam > disc bergradien.
fn sample_color(
    px: f32,
    py: f32,
    side: f32,
    arrow: &[(f32, f32); 7],
    cradle: &Cradle,
) -> Option<[u8; 3]> {
    let center = side * 0.5;
    let dx = px - center;
    let dy = py - center;
    let dist2 = dx * dx + dy * dy;
    let outer_radius = side * 0.5 - side * PAD;
    if dist2 > outer_radius * outer_radius {
        return None;
    }

    if point_in_polygon(px, py, arrow) {
        let t = (py - side * TOP_Y) / (side * (TIP_Y - TOP_Y));
        return Some(lerp(ARROW_TOP, ARROW_BOTTOM, t));
    }

    let inner_radius = outer_radius - side * RING_WIDTH;
    if dist2 <= inner_radius * inner_radius {
        if cradle.contains(px, py) {
            // Gradien cradle: `(innerCircle.Left, Top) -> (Right, Bottom)`, warna sama.
            let inner_left = center - inner_radius;
            let t = ((px - inner_left) + (py - inner_left)) / (4.0 * inner_radius);
            return Some(lerp(GRADIENT_CYAN, GRADIENT_PURPLE, t));
        }
        return Some(ICON_INNER);
    }

    // Gradien disc: `(pad,pad) -> (pad+side, pad+side)`, yaitu diagonal 45°.
    let pad = side * PAD;
    let t = ((px - pad) + (py - pad)) / (2.0 * (side - 2.0 * pad));
    Some(lerp(GRADIENT_CYAN, GRADIENT_PURPLE, t))
}

/// Render ikon RGBA8 berukuran `size x size`; area di luar disc beralfa 0 dan RGB 0.
fn render(size: u32) -> Vec<u8> {
    let side = size as f32;
    let arrow = arrow_polygon(side);
    let cradle = Cradle::new(side);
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
                    if let Some(c) = sample_color(px, py, side, &arrow, &cradle) {
                        acc[0] += c[0] as u32;
                        acc[1] += c[1] as u32;
                        acc[2] += c[2] as u32;
                        covered += 1;
                    }
                }
            }
            if covered == 0 {
                continue; // di luar disc: tetap (0,0,0,0)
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
///
/// Murni dan deterministik: dua pemanggilan dengan `size` sama menghasilkan byte identik.
/// Piksel di luar disc beralfa 0 (latar transparan seperti C#). `size == 0` mengembalikan
/// buffer kosong berdimensi `0 x 0`.
pub fn app_icon_rgba(size: u32) -> (Vec<u8>, u32, u32) {
    if size == 0 {
        return (Vec::new(), 0, 0);
    }
    (render(size), size, size)
}

/// Tulis ikon `size` ke `path` sebagai PNG 8-bit RGBA.
///
/// Pemanggil menentukan direktori tujuan (installer Tahap D yang menulis ke folder extension);
/// fungsi ini tidak pernah menyentuh folder `extension/` di repo.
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