//! Ikon vektor + gradient pill raster-friendly lewat [`egui::Painter`].
//!
//! Semua primitif disusun dari garis, lingkaran, poligon, dan `egui::Mesh` berwarna vertex
//! agar identik baik saat dirender GPU (`wgpu`) maupun rasterizer CPU (`gui::capture`).

use std::f32::consts::{FRAC_PI_2, PI};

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
/// berperifer halus dan feathering anti-alias 1 piksel fisik (setara `epaint` tessellator).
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
    let y0 = rect.min.y;
    let x1 = rect.max.x;
    let y1 = rect.max.y;
    let ppp = painter.ctx().pixels_per_point().max(1.0);
    let half_aa = (0.5 / ppp).min(w * 0.25).min(h * 0.25);

    let mut points: Vec<(Pos2, egui::Vec2)> = Vec::new();
    let push_pt = |pts: &mut Vec<(Pos2, egui::Vec2)>, pos: Pos2, n: egui::Vec2| {
        if let Some((last, _)) = pts.last() {
            if (*last - pos).length_sq() < 1e-4 {
                return;
            }
        }
        pts.push((pos, n));
    };

    if r > 0.25 {
        let steps = ((r * 1.5).ceil() as usize).clamp(10, 24);
        let corners = [
            (Pos2::new(x1 - r, y0 + r), -FRAC_PI_2, 0.0),
            (Pos2::new(x1 - r, y1 - r), 0.0, FRAC_PI_2),
            (Pos2::new(x0 + r, y1 - r), FRAC_PI_2, PI),
            (Pos2::new(x0 + r, y0 + r), PI, 3.0 * FRAC_PI_2),
        ];
        for (center, a0, a1) in corners {
            for i in 0..=steps {
                let a = a0 + (a1 - a0) * (i as f32 / steps as f32);
                let (sin, cos) = a.sin_cos();
                let n = vec2(cos, sin);
                let pos = center + n * r;
                push_pt(&mut points, pos, n);
            }
        }
        if points.len() > 2 {
            let first = points[0].0;
            let last = points[points.len() - 1].0;
            if (last - first).length_sq() < 1e-4 {
                points.pop();
            }
        }
    } else {
        points.push((Pos2::new(x0, y0), vec2(-1.0, -1.0)));
        points.push((Pos2::new(x1, y0), vec2(1.0, -1.0)));
        points.push((Pos2::new(x1, y1), vec2(1.0, 1.0)));
        points.push((Pos2::new(x0, y1), vec2(-1.0, 1.0)));
    }

    let n = points.len();
    if n < 3 {
        return;
    }

    let mut mesh = Mesh::default();
    mesh.vertices.reserve(1 + n * 2);
    mesh.indices.reserve(n * 9);

    mesh.vertices.push(Vertex {
        pos: rect.center(),
        uv: WHITE_UV,
        color: lerp_color(left, right, 0.5),
    });

    for &(pos, normal) in &points {
        let pos_inner = pos - normal * half_aa;
        let pos_outer = pos + normal * half_aa;
        let t = ((pos_inner.x - x0) / w).clamp(0.0, 1.0);
        let col = lerp_color(left, right, t);
        mesh.vertices.push(Vertex {
            pos: pos_inner,
            uv: WHITE_UV,
            color: col,
        });
        mesh.vertices.push(Vertex {
            pos: pos_outer,
            uv: WHITE_UV,
            color: Color32::TRANSPARENT,
        });
    }

    for k in 0..n {
        let next = (k + 1) % n;
        let i0 = 1 + (k * 2) as u32;
        let o0 = i0 + 1;
        let i1 = 1 + (next * 2) as u32;
        let o1 = i1 + 1;
        // Segitiga isi bagian dalam (fan dari pusat).
        mesh.indices.extend_from_slice(&[0, i0, i1]);
        // Pita feathering anti-alias luar (1 piksel fisik).
        mesh.indices.extend_from_slice(&[i0, o0, o1, i0, o1, i1]);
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

#[inline]
fn stroke_rounded_cap(painter: &Painter, p: Pos2, sw: f32, color: Color32) {
    painter.circle_filled(p, sw * 0.5, color);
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
            // Dua cincin rantai kapsul miring -45° dengan ujung membulat + penghubung tengah.
            let diag = std::f32::consts::FRAC_1_SQRT_2;
            let u = vec2(diag, -diag); // sumbu kanan-atas
            let v = vec2(diag, diag);  // tegak lurus kanan-bawah
            let link_r = s * 0.125;
            let arm = s * 0.12;
            let center = rect.center();

            // Cincin kanan-atas
            let tr_arc_c = center + u * (s * 0.17);
            let mut tr_pts = Vec::with_capacity(14);
            tr_pts.push(tr_arc_c - u * arm + v * link_r);
            for i in 0..=8 {
                let ang = PI * 0.25 - (i as f32 / 8.0) * PI;
                let dir = vec2(ang.cos(), ang.sin());
                tr_pts.push(tr_arc_c + dir * link_r);
            }
            tr_pts.push(tr_arc_c - u * arm - v * link_r);
            let tr_start = *tr_pts.first().unwrap();
            let tr_end = *tr_pts.last().unwrap();
            painter.add(PathShape::line(tr_pts, stroke));
            stroke_rounded_cap(painter, tr_start, sw, color);
            stroke_rounded_cap(painter, tr_end, sw, color);

            // Cincin kiri-bawah
            let bl_arc_c = center - u * (s * 0.17);
            let mut bl_pts = Vec::with_capacity(14);
            bl_pts.push(bl_arc_c + u * arm - v * link_r);
            for i in 0..=8 {
                let ang = PI * 1.25 - (i as f32 / 8.0) * PI;
                let dir = vec2(ang.cos(), ang.sin());
                bl_pts.push(bl_arc_c + dir * link_r);
            }
            bl_pts.push(bl_arc_c + u * arm + v * link_r);
            let bl_start = *bl_pts.first().unwrap();
            let bl_end = *bl_pts.last().unwrap();
            painter.add(PathShape::line(bl_pts, stroke));
            stroke_rounded_cap(painter, bl_start, sw, color);
            stroke_rounded_cap(painter, bl_end, sw, color);

            // Batang penghubung diagonal tengah.
            let b0 = center - u * (s * 0.10);
            let b1 = center + u * (s * 0.10);
            painter.line_segment([b0, b1], stroke);
            stroke_rounded_cap(painter, b0, sw, color);
            stroke_rounded_cap(painter, b1, sw, color);
        }
        "cloud_down" => {
            // Garis awan halus multi-busur + panah unduh dengan cap membulat.
            let csw = (s * 0.105).clamp(1.35, 2.0);
            let cstroke = Stroke::new(csw, color);
            let mut cloud = Vec::with_capacity(28);
            // Lobe kiri
            for i in 0..=8 {
                let a = 0.40 * PI + (0.88 * PI) * (i as f32 / 8.0);
                cloud.push(pt(0.30 + 0.14 * a.cos(), 0.54 + 0.14 * a.sin()));
            }
            // Kubah atas
            for i in 0..=10 {
                let a = 1.04 * PI + (0.88 * PI) * (i as f32 / 10.0);
                cloud.push(pt(0.49 + 0.18 * a.cos(), 0.39 + 0.18 * a.sin()));
            }
            // Lobe kanan
            for i in 0..=8 {
                let a = -0.42 * PI + (1.02 * PI) * (i as f32 / 8.0);
                cloud.push(pt(0.71 + 0.14 * a.cos(), 0.54 + 0.14 * a.sin()));
            }
            let c_start = *cloud.first().unwrap();
            let c_end = *cloud.last().unwrap();
            painter.add(PathShape::line(cloud, cstroke));
            stroke_rounded_cap(painter, c_start, csw, color);
            stroke_rounded_cap(painter, c_end, csw, color);

            let shaft_top = pt(0.50, 0.44);
            let apex = pt(0.50, 0.81);
            let tip_l = pt(0.36, 0.66);
            let tip_r = pt(0.64, 0.66);
            painter.line_segment([shaft_top, apex], cstroke);
            painter.add(PathShape::line(vec![tip_l, apex, tip_r], cstroke));
            stroke_rounded_cap(painter, shaft_top, csw, color);
            stroke_rounded_cap(painter, apex, csw, color);
            stroke_rounded_cap(painter, tip_l, csw, color);
            stroke_rounded_cap(painter, tip_r, csw, color);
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
        "trash" | "delete" | "Remove" => {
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
