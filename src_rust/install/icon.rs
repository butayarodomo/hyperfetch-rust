//! Penulis ikon installer (Tahap D) — port dari `src/IconFactory.cs`.
//!
//! Acuan C# (baca-saja):
//! - `GetOrBuildMultiSizeIcoBytes` (`:781-847`): header `0,1,count` + 8 entri 16 byte,
//!   offset awal `6 + 16*count`, frame `< 256` = DIB mentah, frame `256` = PNG.
//! - `EncodeBmpDibFrame` (`:718-779`): `BITMAPINFOHEADER` 40 byte (`biHeight = h*2`),
//!   baris BGRA bottom-up, lalu AND mask 1-bit bottom-up (bit diset bila `alpha < 16`).
//! - `EnsureExtensionIcons` (`:867-879`): `icon16.png`..`icon128.png` lewat `RenderLogoBitmap`.
//! - `WriteMultiSizeIco` (`:881-898`): menulis `icoPath` **dan** saudaranya
//!   `HyperFetch_ab_v2.ico` (`ShortcutIconFileName`) dengan byte sama; kegagalan menulis
//!   berkas saudara diabaikan (`catch { }`), sama seperti C#.
//!
//! Semua gambar berasal dari `crate::gui::icon` (logomark deterministik Tahap C); modul ini
//! tidak pernah menyentuh folder `extension/` di repo — pemanggil yang menentukan direktori.

use std::fs;
use std::io;
use std::path::Path;

use crate::gui::icon::{app_icon_rgba, save_png};
use image::ImageEncoder;

/// Ukuran frame ICO persis — `IconFactory.cs:788`.
pub const ICO_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

/// Ukuran ikon extension persis — `IconFactory.cs:870`.
pub const EXTENSION_ICON_SIZES: [u32; 4] = [16, 32, 48, 128];

/// Nama berkas ikon saudara — `IconFactory.ShortcutIconFileName` (`IconFactory.cs:15`).
pub const ICO_SIBLING_NAME: &str = "HyperFetch_ab_v2.ico";

/// Latar yang ditulis C# ke disk `Color.FromArgb(19, 20, 26)` (`IconFactory.cs:791`) = `#13141A`.
pub const ICO_BACKGROUND: [u8; 3] = [19, 20, 26];

/// Aksen yang ditulis C# ke disk `Color.FromArgb(124, 114, 246)` (`IconFactory.cs:792`) = `#7C72F6`.
pub const ICO_ACCENT: [u8; 3] = [124, 114, 246];

/// Ambang alfa AND mask `alpha < 16` → bit diset (`IconFactory.cs:764`).
pub const AND_MASK_ALPHA_THRESHOLD: u8 = 16;

/// Bangun payload satu frame DIB (BMP mentah) — paritas `EncodeBmpDibFrame` (`:718-779`).
///
/// Layout: `BITMAPINFOHEADER` 40 byte (`biHeight = 2 * h`, XOR + AND), baris BGRA
/// **bottom-up** (XOR), lalu AND mask 1-bit bottom-up (bit diset bila `alpha < 16`).
fn dib_frame(size: u32) -> Vec<u8> {
    let (rgba, w, h) = app_icon_rgba(size);
    debug_assert_eq!(w, h, "ikon harus persegi");
    let (w, h) = (w as usize, h as usize);

    let and_stride = ((w + 31) / 32) * 4;
    let xor_size = w * h * 4;
    let and_size = and_stride * h;

    let mut out = Vec::with_capacity(40 + xor_size + and_size);
    // BITMAPINFOHEADER — urutan & lebar field persis C#.
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&((h * 2) as i32).to_le_bytes()); // biHeight = h*2 (XOR + AND)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    out.extend_from_slice(&((xor_size + and_size) as u32).to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // XOR bitmap: baris bottom-up, tiap piksel BGRA (C# menyalin blok BGRA mentah).
    for y in (0..h).rev() {
        for x in 0..w {
            let i = (y * w + x) * 4;
            out.push(rgba[i + 2]); // B
            out.push(rgba[i + 1]); // G
            out.push(rgba[i]); // R
            out.push(rgba[i + 3]); // A
        }
    }

    // AND mask 1-bit bottom-up: bit diset bila piksel (nyaris) transparan.
    let mut row = vec![0u8; and_stride];
    for y in (0..h).rev() {
        row.iter_mut().for_each(|b| *b = 0);
        for x in 0..w {
            if rgba[(y * w + x) * 4 + 3] < AND_MASK_ALPHA_THRESHOLD {
                row[x >> 3] |= 0x80 >> (x & 7);
            }
        }
        out.extend_from_slice(&row);
    }

    out
}

/// Payload satu frame PNG (untuk ukuran `>= 256`) — paritas `bmp.Save(pms, Png)` (`:799-805`).
///
/// Memakai encoder `image` yang sama dengan `gui::icon::save_png`, lewat `Write` in-memory
/// supaya tidak menyentuh disk.
fn png_frame(size: u32) -> io::Result<Vec<u8>> {
    let (rgba, w, h) = app_icon_rgba(size);
    let mut buf: Vec<u8> = Vec::new();
    image::codecs::png::PngEncoder::new(&mut buf)
        .write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
        .map_err(|e| io::Error::other(format!("PNG frame {size}px gagal: {e}")))?;
    Ok(buf)
}

/// Byte lengkap ICO 8 frame — paritas `GetOrBuildMultiSizeIcoBytes` (`:781-847`).
///
/// Header `0,1,count`; tiap direntri 16 byte (`w`, `h` (`256 -> 0`), `0`, `0`, planes `1`,
/// bpp `32`, `size`, `offset`; offset awal `6 + 16*count`); payload berurutan.
pub fn multi_size_ico_bytes() -> io::Result<Vec<u8>> {
    let count = ICO_SIZES.len();

    // Bangun payload tiap frame lebih dulu karena ukurannya dipakai di direntri.
    let mut frames: Vec<Vec<u8>> = Vec::with_capacity(count);
    for &sz in ICO_SIZES.iter() {
        if sz >= 256 {
            frames.push(png_frame(sz)?);
        } else {
            frames.push(dib_frame(sz));
        }
    }

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (icon)
    out.extend_from_slice(&(count as u16).to_le_bytes()); // jumlah frame

    let mut offset = 6 + 16 * count;
    for (i, &sz) in ICO_SIZES.iter().enumerate() {
        let dim: u8 = if sz >= 256 { 0 } else { sz as u8 };
        out.push(dim); // lebar
        out.push(dim); // tinggi
        out.push(0); // jumlah warna (0 = >= 256 warna)
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(frames[i].len() as u32).to_le_bytes());
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += frames[i].len();
    }
    for f in &frames {
        out.extend_from_slice(f);
    }
    Ok(out)
}

/// `true` bila kedua path menunjuk berkas yang sama (dibandingkan nama berkasnya,
/// case-insensitive seperti `Path.GetFullPath(... OrdinalIgnoreCase)` C#).
fn same_file(a: &Path, b: &Path) -> bool {
    match (a.file_name(), b.file_name()) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

/// Tulis ICO multi-frame ke `path` **dan** ke berkas saudara `HyperFetch_ab_v2.ico` di
/// direktori yang sama (byte sama) — paritas `WriteMultiSizeIco` (`:881-898`).
///
/// Bila `path` sendiri sudah bernama `HyperFetch_ab_v2.ico` (atau tidak punya direktori),
/// berkas kedua dilewati. Kegagalan menulis berkas saudara diabaikan (`catch { }` C#).
pub fn write_multi_size_ico(path: &Path) -> io::Result<()> {
    let bytes = multi_size_ico_bytes()?;
    fs::write(path, &bytes)?;

    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            let sibling = dir.join(ICO_SIBLING_NAME);
            if !same_file(path, &sibling) {
                let _ = fs::write(&sibling, &bytes);
            }
        }
    }
    Ok(())
}

/// Tulis `icon16.png`..`icon128.png` ke `dir` — paritas `EnsureExtensionIcons` (`:867-879`).
pub fn write_extension_icons(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    for &sz in EXTENSION_ICON_SIZES.iter() {
        save_png(&dir.join(format!("icon{sz}.png")), sz)?;
    }
    Ok(())
}
