//! Penulis ikon installer (Tahap D) — menghasilkan `Hyperfetch.ico` multi-size dan
//! ikon PNG ekstensi `icon16.png`..`icon128.png` dari logomark Option 4 (Hex Core) `gui::icon`.

use std::fs;
use std::io;
use std::path::Path;

use crate::gui::icon::{app_icon_rgba, save_png};
use image::ImageEncoder;

/// Ukuran frame ICO persis (16..256 px).
pub const ICO_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

/// Ukuran ikon extension persis (`icon16`..`icon128`).
pub const EXTENSION_ICON_SIZES: [u32; 4] = [16, 32, 48, 128];

/// Ukuran ikon Freedesktop hicolor Linux (`16`..`512` px).
pub const LINUX_ICON_SIZES: [u32; 7] = [16, 32, 48, 64, 128, 256, 512];

/// Nama berkas ikon standar aplikasi dan shortcut.
pub const ICO_FILE_NAME: &str = "Hyperfetch.ico";

/// Latar gelap UI `#13141A` (= 19,20,26).
pub const ICO_BACKGROUND: [u8; 3] = [19, 20, 26];

/// Aksen utama `#7C72F6` (= 124,114,246).
pub const ICO_ACCENT: [u8; 3] = [124, 114, 246];

/// Ambang alfa AND mask `alpha < 16` -> bit diset.
pub const AND_MASK_ALPHA_THRESHOLD: u8 = 16;

/// Bangun payload satu frame DIB (BMP mentah): `BITMAPINFOHEADER` 40 byte (`biHeight = 2 * h`),
/// baris BGRA bottom-up (XOR), lalu AND mask 1-bit bottom-up.
fn dib_frame(size: u32) -> Vec<u8> {
    let (rgba, w, h) = app_icon_rgba(size);
    debug_assert_eq!(w, h, "ikon harus persegi");
    let (w, h) = (w as usize, h as usize);

    let and_stride = ((w + 31) / 32) * 4;
    let xor_size = w * h * 4;
    let and_size = and_stride * h;

    let mut out = Vec::with_capacity(40 + xor_size + and_size);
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

    for y in (0..h).rev() {
        for x in 0..w {
            let i = (y * w + x) * 4;
            out.push(rgba[i + 2]); // B
            out.push(rgba[i + 1]); // G
            out.push(rgba[i]); // R
            out.push(rgba[i + 3]); // A
        }
    }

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

/// Payload satu frame PNG (untuk ukuran `>= 256`).
fn png_frame(size: u32) -> io::Result<Vec<u8>> {
    let (rgba, w, h) = app_icon_rgba(size);
    let mut buf: Vec<u8> = Vec::new();
    image::codecs::png::PngEncoder::new(&mut buf)
        .write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
        .map_err(|e| io::Error::other(format!("PNG frame {size}px gagal: {e}")))?;
    Ok(buf)
}

/// Byte lengkap ICO 8 frame (`0,1,8`, 8 direntri 16 byte, lalu payload berurutan).
pub fn multi_size_ico_bytes() -> io::Result<Vec<u8>> {
    let count = ICO_SIZES.len();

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
        out.push(dim);
        out.push(dim);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(frames[i].len() as u32).to_le_bytes());
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += frames[i].len();
    }
    for f in &frames {
        out.extend_from_slice(f);
    }
    Ok(out)
}

/// Tulis ICO multi-frame ke `path`.
pub fn write_multi_size_ico(path: &Path) -> io::Result<()> {
    let bytes = multi_size_ico_bytes()?;
    fs::write(path, &bytes)
}

/// Tulis `icon16.png`..`icon128.png` ke `dir`.
pub fn write_extension_icons(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    for &sz in EXTENSION_ICON_SIZES.iter() {
        save_png(&dir.join(format!("icon{sz}.png")), sz)?;
    }
    Ok(())
}

/// Tulis set ikon PNG Freedesktop hicolor (`<hicolor_root>/<sz>x<sz>/apps/hyperfetch.png`).
pub fn write_linux_hicolor_icons(hicolor_root: &Path) -> io::Result<Vec<std::path::PathBuf>> {
    let mut written = Vec::with_capacity(LINUX_ICON_SIZES.len());
    for &sz in LINUX_ICON_SIZES.iter() {
        let dir = hicolor_root.join(format!("{sz}x{sz}")).join("apps");
        fs::create_dir_all(&dir)?;
        let out = dir.join("hyperfetch.png");
        save_png(&out, sz)?;
        written.push(out);
    }
    Ok(written)
}
