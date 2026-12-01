//! Ikon vektor + gradient pill raster-friendly lewat [`egui::Painter`].
//!
//! Semua primitif disusun dari garis, lingkaran, poligon, dan `egui::Mesh` berwarna vertex
//! agar identik baik saat dirender GPU (`wgpu`) maupun rasterizer CPU (`gui::capture`).

use std::f32::consts::FRAC_PI_2;

use egui::epaint::{Color32, Mesh, PathShape, Pos2, Rect, Stroke, Vertex, WHITE_UV};
use egui::{vec2, Painter};

use super::theme::{self, Palette};

/// Interpolasi linear dua warna sRGB solid (`a = 255`).
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { ((x as f32) + (y as f32 - x as f32) * t).round() as u8 };
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Menggambar persegi-panjang membulat dengan gradien horizontal lewat satu `egui::Mesh`
/// (menggunakan kapsul sudut penuh ketika `radius >= rect.height() * 0.5`).
pub fn paint_gradient_rounded_rect(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    left: Color32,
    right: Color32,
) {
    let w = rect.width();
    let h = rect.height();
    if w <= 0.5 || h <= 0.5 {
        return;
    }

    let r = radius.max(0.0).min(w * 0.5).min(h * 0.5);
    let x0 = rect.min.x;
    let x1 = rect.max.x;
    let cy = rect.center().y;
    let straight_half_h = (h * 0.5 - r).max(0.0);

    let mut xs = Vec::with_capacity(20);
    if r > 0.25 {
        const CAP_STEPS: usize = 6;
        for i in 0..=CAP_STEPS {
            let a = (i as f32 / CAP_STEPS as f32) * FRAC_PI_2;
            xs.push((x0 + r - r * a.cos()).clamp(x0, x1));
        }
        for i in 0..=CAP_STEPS {
            let a = (i as f32 / CAP_STEPS as f32) * FRAC_PI_2;
            xs.push((x1 - r + r * a.sin()).clamp(x0, x1));
        }
    } else {
        xs.push(x0);
        xs.push(x1);
    }

    xs.sort_by(|a, b| a.total_cmp(b));
    xs.dedup_by(|a, b| (*a - *b).abs() < 0.05);
    if xs.len() < 2 {
        return;
    }

    let mut mesh = Mesh::default();
    for &x in &xs {
        let dx_left = (x0 + r - x).max(0.0);
        let dx_right = (x - (x1 - r)).max(0.0);
        let dx = dx_left.max(dx_right);
        let corner_h = if r > 0.0 {
            (r * r - dx * dx).max(0.0).sqrt()
        } else {
            0.0
        };
        let half_h = straight_half_h + corner_h;
        let t = ((x - x0) / w).clamp(0.0, 1.0);
        let col = lerp_color(left, right, t);

        mesh.vertices.push(Vertex {
            pos: Pos2::new(x, cy - half_h),
            uv: WHITE_UV,
            color: col,
        });
        mesh.vertices.push(Vertex {
            pos: Pos2::new(x, cy + half_h),
            uv: WHITE_UV,
            color: col,
        });
    }

    for i in 0..(xs.len() - 1) {
        let base = (i * 2) as u32;
        mesh.indices.extend_from_slice(&[
            base,
            base + 1,
            base + 3,
            base,
            base + 3,
            base + 2,
        ]);
    }

    painter.add(egui::Shape::mesh(mesh));
}

/// Pemetaan kategori item -> `(ikon_vektor, warna_aksen_halus)` persis `DarkTheme.GetCategoryAccentColor`.
pub fn category_icon_and_tint(category: &str, p: &Palette) -> (&'static str, Color32) {
    match category {
        "All Downloads" => ("globe", p.accent_cyan),
        "Programs" => ("programs", Color32::from_rgb(104, 168, 255)),
        "Music" => ("music", Color32::from_rgb(242, 139, 107)),
        "Video" => ("video", Color32::from_rgb(228, 107, 242)),
        "Documents" => ("documents", Color32::from_rgb(92, 214, 184)),
        "Compressed" => ("compressed", Color32::from_rgb(245, 183, 79)),
        "General" => ("general", Color32::from_rgb(141, 162, 200)),
        "Finished" => ("finished", p.accent_success),
        "Unfinished" => ("unfinished", p.accent_warn),
        _ => ("general", Color32::from_rgb(141, 162, 200)),
    }
}

/// Label kategori ringkas untuk subjudul 2-baris kolom `Name`.
pub fn file_category_label(category: &str) -> &str {
    match category {
        "Programs" => "Apps",
        "Documents" => "Document",
        "General" => "Other",
        other => other,
    }
}

/// Gambar ikon vektor bersih tepat di dalam `rect` (koordinat dinormalkan `[0..1]`).
pub fn draw_icon(painter: &Painter, rect: Rect, name: &str, color: Color32) {
    let s = rect.width().min(rect.height());
    if s <= 2.0 {
        return;
    }
    let ox = rect.center().x - s * 0.5;
    let oy = rect.center().y - s * 0.5;
    let pt = |nx: f32, ny: f32| Pos2::new(ox + nx * s, oy + ny * s);
    let sw = (s * 0.105).clamp(1.25, 2.2);
    let stroke = Stroke::new(sw, color);
    let thin = Stroke::new((sw * 0.85).max(1.1), color);

    match name {
        "link" => {
            // Dua cincin tautan miring diagonal.
            painter.line_segment([pt(0.22, 0.58), pt(0.46, 0.34)], stroke);
            painter.line_segment([pt(0.54, 0.66), pt(0.78, 0.42)], stroke);
            painter.line_segment([pt(0.36, 0.64), pt(0.64, 0.36)], stroke);
            painter.circle_stroke(pt(0.32, 0.68), s * 0.14, stroke);
            painter.circle_stroke(pt(0.68, 0.32), s * 0.14, stroke);
        }
        "cloud_down" => {
            // Garis awan terbuka + panah unduh di tengah (jelas di atas badge gradien).
            let arc = vec![
                pt(0.32, 0.64),
                pt(0.18, 0.64),
                pt(0.16, 0.48),
                pt(0.28, 0.36),
                pt(0.42, 0.24),
                pt(0.62, 0.24),
                pt(0.74, 0.38),
                pt(0.84, 0.48),
                pt(0.82, 0.64),
                pt(0.68, 0.64),
            ];
            painter.add(PathShape::line(arc, stroke));
            painter.line_segment([pt(0.50, 0.44), pt(0.50, 0.80)], stroke);
            painter.line_segment([pt(0.34, 0.66), pt(0.50, 0.82)], stroke);
            painter.line_segment([pt(0.66, 0.66), pt(0.50, 0.82)], stroke);
        }
        "play" | "Start Queue" => {
            let tri = vec![pt(0.28, 0.20), pt(0.80, 0.50), pt(0.28, 0.80)];
            painter.add(PathShape::convex_polygon(tri, color, Stroke::NONE));
        }
        "pause" | "Stop Queue" => {
            let bw = (s * 0.18).max(2.2);
            let bh = s * 0.58;
            let y0 = rect.center().y - bh * 0.5;
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(ox + s * 0.24, y0), vec2(bw, bh)),
                1.5,
                color,
            );
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(ox + s * 0.58, y0), vec2(bw, bh)),
                1.5,
                color,
            );
        }
        "stop" | "Stop All" => {
            let box_r = Rect::from_min_max(pt(0.23, 0.23), pt(0.77, 0.77));
            painter.rect_filled(box_r, s * 0.10, color);
        }
        "trash" | "Remove" => {
            painter.line_segment([pt(0.18, 0.28), pt(0.82, 0.28)], stroke);
            painter.line_segment([pt(0.38, 0.18), pt(0.62, 0.18)], stroke);
            painter.rect_stroke(
                Rect::from_min_max(pt(0.26, 0.30), pt(0.74, 0.84)),
                s * 0.08,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([pt(0.42, 0.44), pt(0.42, 0.72)], thin);
            painter.line_segment([pt(0.58, 0.44), pt(0.58, 0.72)], thin);
        }
        "folder" | "Open Folder" => {
            let tab = vec![
                pt(0.14, 0.30),
                pt(0.14, 0.22),
                pt(0.42, 0.22),
                pt(0.50, 0.32),
                pt(0.86, 0.32),
                pt(0.86, 0.78),
                pt(0.14, 0.78),
            ];
            painter.add(PathShape::closed_line(tab, stroke));
            painter.line_segment([pt(0.16, 0.44), pt(0.84, 0.44)], thin);
        }
        "settings" | "Settings" => {
            let c = rect.center();
            painter.circle_stroke(c, s * 0.22, stroke);
            painter.circle_filled(c, s * 0.08, color);
            for i in 0..8 {
                let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (sin, cos) = ang.sin_cos();
                let p1 = c + vec2(cos * s * 0.26, sin * s * 0.26);
                let p2 = c + vec2(cos * s * 0.38, sin * s * 0.38);
                painter.line_segment([p1, p2], stroke);
            }
        }
        "search" => {
            painter.circle_stroke(pt(0.43, 0.43), s * 0.25, stroke);
            painter.line_segment([pt(0.62, 0.62), pt(0.84, 0.84)], stroke);
        }
        "moon" => {
            let c = pt(0.50, 0.50);
            painter.circle_stroke(c, s * 0.28, stroke);
            painter.line_segment([pt(0.56, 0.24), pt(0.46, 0.50)], thin);
            painter.line_segment([pt(0.46, 0.50), pt(0.62, 0.74)], thin);
        }
        "sun" => {
            let c = rect.center();
            painter.circle_stroke(c, s * 0.18, stroke);
            for i in 0..8 {
                let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (sin, cos) = ang.sin_cos();
                painter.line_segment(
                    [c + vec2(cos * s * 0.26, sin * s * 0.26), c + vec2(cos * s * 0.38, sin * s * 0.38)],
                    thin,
                );
            }
        }
        "speed" => {
            painter.circle_stroke(pt(0.50, 0.56), s * 0.30, stroke);
            painter.line_segment([pt(0.50, 0.56), pt(0.68, 0.38)], stroke);
            painter.circle_filled(pt(0.50, 0.56), s * 0.06, color);
        }
        "chevron_down" => {
            painter.line_segment([pt(0.24, 0.38), pt(0.50, 0.64)], stroke);
            painter.line_segment([pt(0.50, 0.64), pt(0.76, 0.38)], stroke);
        }
        "chevron_up" => {
            painter.line_segment([pt(0.24, 0.62), pt(0.50, 0.36)], stroke);
            painter.line_segment([pt(0.50, 0.36), pt(0.76, 0.62)], stroke);
        }
        "chevron_right" => {
            painter.line_segment([pt(0.38, 0.24), pt(0.64, 0.50)], stroke);
            painter.line_segment([pt(0.64, 0.50), pt(0.38, 0.76)], stroke);
        }
        "sort_chevrons" => {
            painter.line_segment([pt(0.32, 0.40), pt(0.50, 0.24)], thin);
            painter.line_segment([pt(0.50, 0.24), pt(0.68, 0.40)], thin);
            painter.line_segment([pt(0.32, 0.60), pt(0.50, 0.76)], thin);
            painter.line_segment([pt(0.50, 0.76), pt(0.68, 0.60)], thin);
        }
        "check" => {
            painter.line_segment([pt(0.22, 0.54), pt(0.42, 0.74)], stroke);
            painter.line_segment([pt(0.42, 0.74), pt(0.80, 0.30)], stroke);
        }
        "globe" | "all" => {
            let c = rect.center();
            painter.circle_stroke(c, s * 0.33, stroke);
            painter.line_segment([pt(0.18, 0.50), pt(0.82, 0.50)], thin);
            painter.line_segment([pt(0.50, 0.17), pt(0.50, 0.83)], thin);
        }
        "programs" => {
            let r = s * 0.24;
            for (nx, ny) in [(0.20, 0.20), (0.56, 0.20), (0.20, 0.56), (0.56, 0.56)] {
                painter.rect_stroke(
                    Rect::from_min_size(pt(nx, ny), vec2(r, r)),
                    s * 0.05,
                    thin,
                    egui::StrokeKind::Inside,
                );
            }
        }
        "music" => {
            painter.circle_filled(pt(0.32, 0.72), s * 0.10, color);
            painter.circle_filled(pt(0.68, 0.66), s * 0.10, color);
            painter.line_segment([pt(0.40, 0.72), pt(0.40, 0.26)], stroke);
            painter.line_segment([pt(0.76, 0.66), pt(0.76, 0.20)], stroke);
            painter.line_segment([pt(0.40, 0.26), pt(0.76, 0.20)], stroke);
        }
        "video" => {
            painter.rect_stroke(
                Rect::from_min_max(pt(0.16, 0.24), pt(0.84, 0.76)),
                s * 0.10,
                stroke,
                egui::StrokeKind::Inside,
            );
            let tri = vec![pt(0.42, 0.36), pt(0.66, 0.50), pt(0.42, 0.64)];
            painter.add(PathShape::convex_polygon(tri, color, Stroke::NONE));
        }
        "documents" | "general" => {
            painter.rect_stroke(
                Rect::from_min_max(pt(0.24, 0.16), pt(0.76, 0.84)),
                s * 0.08,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([pt(0.36, 0.38), pt(0.64, 0.38)], thin);
            painter.line_segment([pt(0.36, 0.54), pt(0.64, 0.54)], thin);
            painter.line_segment([pt(0.36, 0.68), pt(0.54, 0.68)], thin);
        }
        "compressed" => {
            painter.rect_stroke(
                Rect::from_min_max(pt(0.20, 0.22), pt(0.80, 0.78)),
                s * 0.10,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([pt(0.20, 0.42), pt(0.80, 0.42)], thin);
            painter.line_segment([pt(0.50, 0.22), pt(0.50, 0.78)], thin);
        }
        "finished" => {
            painter.circle_stroke(rect.center(), s * 0.33, stroke);
            painter.line_segment([pt(0.34, 0.52), pt(0.46, 0.65)], stroke);
            painter.line_segment([pt(0.46, 0.65), pt(0.68, 0.38)], stroke);
        }
        "unfinished" | "arrow_down" => {
            painter.line_segment([pt(0.50, 0.20), pt(0.50, 0.72)], stroke);
            painter.line_segment([pt(0.30, 0.52), pt(0.50, 0.74)], stroke);
            painter.line_segment([pt(0.70, 0.52), pt(0.50, 0.74)], stroke);
            if name == "unfinished" {
                painter.line_segment([pt(0.22, 0.82), pt(0.78, 0.82)], stroke);
            }
        }
        "list" => {
            for ny in [0.30, 0.50, 0.70] {
                painter.circle_filled(pt(0.22, ny), s * 0.06, color);
                painter.line_segment([pt(0.36, ny), pt(0.80, ny)], thin);
            }
        }
        "info" => {
            painter.circle_stroke(rect.center(), s * 0.34, stroke);
            painter.circle_filled(pt(0.50, 0.33), s * 0.055, color);
            painter.line_segment([pt(0.50, 0.46), pt(0.50, 0.72)], stroke);
        }
        "chrome" | "extension" => {
            let c = rect.center();
            let r_out = s * 0.36;
            let r_in = s * 0.14;
            let t_len = (r_out * r_out - r_in * r_in).sqrt();
            painter.circle_stroke(c, r_out, stroke);
            painter.circle_stroke(c, r_in, stroke);
            for deg in [-90.0f32, 30.0, 150.0] {
                let rad = deg.to_radians();
                let (sin, cos) = rad.sin_cos();
                let start = c + vec2(cos * r_in, sin * r_in);
                let end = start + vec2(-sin * t_len, cos * t_len);
                painter.line_segment([start, end], thin);
            }
        }
        _ => {
            painter.circle_filled(rect.center(), s * 0.24, color);
        }
    }
}

/// Pastikan referensi warna dari `theme` terpakai bersih di luar signature `Palette`.
#[allow(dead_code)]
fn _default_accent() -> Color32 {
    theme::palette().accent_primary
}
