//! Validasi struktur Portable Executable — port dari
//! `FileIntegrity.ValidateCompletedBinary` (`src/Models.cs:27-92`).
//!
//! Tujuannya menangkap berkas `.exe` yang header PE-nya mengklaim lebih banyak data
//! daripada yang benar-benar ada di dalam berkas (installer terpotong / rekonstruksi
//! buruk). Berkas yang **bukan** portable executable diterima apa adanya, dan **setiap**
//! kesalahan baca dianggap lolos: pemeriksaan tidak pernah boleh menggagalkan unduhan.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Ekstensi yang diperiksa, case-insensitive persis himpunan C#
/// (`PortableExecutableExtensions`).
fn is_portable_executable_ext(path: &Path) -> bool {
    let effective = match path.extension() {
        Some(ext) if ext.to_string_lossy().eq_ignore_ascii_case("hfpart") => {
            Path::new(path.file_stem().unwrap_or_default())
        }
        _ => path,
    };
    match effective.extension() {
        Some(ext) => {
            let ext = ext.to_string_lossy().to_ascii_lowercase();
            matches!(ext.as_str(), "exe" | "dll" | "sys" | "ocx" | "cpl" | "scr" | "efi")
        }
        None => false,
    }
}

/// `Ok(())` kecuali berkas terbukti rusak: header PE terurai tetapi section/payload
/// yang dideklarasikannya melewati akhir berkas. `Err` diisi pesan yang sama persis
/// dengan C#.
pub fn validate_completed_binary(path: &Path) -> Result<(), String> {
    validate_completed_binary_as(path, path)
}

/// Validasi isi PE di `data_path` memakai ekstensi logis dari `logical_path`.
pub fn validate_completed_binary_as(data_path: &Path, logical_path: &Path) -> Result<(), String> {
    if !is_portable_executable_ext(logical_path) {
        return Ok(());
    }

    // File::open di Windows memakai FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
    // (share penuh), jadi berkas yang masih ditulis pun tetap bisa dibaca — paritas
    // `FileShare.ReadWrite` di C#.
    let mut file = match File::open(data_path) {
        Ok(f) => f,
        Err(_) => return Ok(()),
    };

    let length = match file.metadata() {
        Ok(m) => m.len(),
        Err(_) => return Ok(()),
    };
    if length < 0x40 {
        return Ok(());
    }

    let mut head = [0u8; 0x40];
    if file.read_exact(&mut head).is_err() {
        return Ok(());
    }
    if head[0] != b'M' || head[1] != b'Z' {
        return Ok(()); // bukan PE: biarkan apa adanya
    }

    let pe_offset = i32::from_le_bytes([head[0x3C], head[0x3D], head[0x3E], head[0x3F]]) as i64;
    if pe_offset <= 0 || pe_offset > length as i64 - 24 {
        return Ok(()); // tidak bisa diurai: terima
    }

    if file.seek(SeekFrom::Start(pe_offset as u64)).is_err() {
        return Ok(());
    }
    let mut header = [0u8; 24];
    if file.read_exact(&mut header).is_err() {
        return Ok(());
    }
    if !(header[0] == b'P' && header[1] == b'E' && header[2] == 0 && header[3] == 0) {
        return Ok(());
    }

    let section_count = i16::from_le_bytes([header[6], header[7]]) as i64;
    let optional_header_size = i16::from_le_bytes([header[20], header[21]]) as i64;
    if section_count <= 0 || section_count > 96 {
        return Ok(());
    }

    let section_table_offset = pe_offset + 24 + optional_header_size;
    let mut declared_end = section_table_offset;

    let mut section = [0u8; 40];
    for i in 0..section_count {
        let offset = section_table_offset + i * 40;
        if file.seek(SeekFrom::Start(offset as u64)).is_err()
            || file.read_exact(&mut section).is_err()
        {
            return Err(
                "Portable executable is truncated: its section table is cut off.".to_string(),
            );
        }

        let raw_size = u32::from_le_bytes([section[16], section[17], section[18], section[19]]) as i64;
        let raw_pointer =
            u32::from_le_bytes([section[20], section[21], section[22], section[23]]) as i64;
        let end = raw_pointer + raw_size;
        if raw_size > 0 && end > declared_end {
            declared_end = end;
        }
    }

    if declared_end > length as i64 {
        return Err(format!(
            "Portable executable is truncated: headers describe {0} bytes but the file holds {1} bytes. Press Resume to fetch the rest, or download the file again.",
            declared_end, length
        ));
    }

    Ok(())
}
