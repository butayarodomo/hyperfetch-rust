//! Payload zip: daftar isi (nama sumber build -> nama tujuan) + pengekstrak dengan
//! daftar berkas lindung. Port dari `src_installer/ExtensionInstallerProgram.cs:157-188`
//! (`--pack-payload`) dan `src_setup/SetupProgram.cs:56-110` (`ExtractEmbeddedPayload`).
//!
//! Berkas pengguna (`config.json`, `downloads.json`) **tidak pernah** ditimpa. Karena
//! payload tidak pernah memuatnya, aturan itu diwujudkan dua kali: (1) `pack_payload`
//! tidak menyertakannya, dan (2) `extract_payload` melewati entri apa pun yang nama
//! akhirnya ada di [`PROTECTED_FILES`] (case-insensitive) — sabuk dan bretel.
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write};
use std::path::Path;
use std::thread;
use std::time::Duration;

use zip::write::FileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Berkas root payload: `(nama sumber di direktori build, nama tujuan di payload)`.
/// Berkas yang tidak ada di direktori build **dilewati** diam-diam (paritas C#).
///
/// ANTI-REKURSI (fix-round D1): entri `HyperFetch_Extension_Installer.exe` **wajib** berasal dari
/// biner TANPA payload tertanam (`hf_extinstaller.exe`), **bukan** dari `setup.exe`. `setup.exe`
/// memuat payload ini lewat `build.rs`, jadi memaketkannya ulang = payload memuat dirinya sendiri
/// dan tiap rebuild membesarkan biner: terbukti 14.409.931 -> 28.890.411 byte (`payload.zip`) dan
/// 25.605.802 -> 40.085.162 byte (`setup.exe`) dalam satu putaran. Di C# ini tidak terjadi karena
/// `HyperFetch_Extension_Installer.exe` adalah biner terpisah (`src_installer/ExtensionInstallerProgram.cs`).
/// `hf_extinstaller` tidak pernah menyertakan `hf_payload.rs` (hanya `src_rust/bin/setup.rs`),
/// jadi biner ini tidak bisa memuat payload — lihat test
/// `tests_rust/setup.rs::payload_extension_installer_is_not_recursive`.
pub const PAYLOAD_ROOT_FILES: [(&str, &str); 4] = [
    ("hyperfetch.exe", "HyperFetch.exe"),
    ("hf_host.exe", "HyperFetchHost.exe"),
    ("hf_extinstaller.exe", "HyperFetch_Extension_Installer.exe"),
    ("Hyperfetch.ico", "Hyperfetch.ico"),
];

/// Berkas pengguna yang **tidak pernah** ditimpa saat ekstraksi (case-insensitive).
pub const PROTECTED_FILES: [&str; 2] = ["config.json", "downloads.json"];

/// Nama direktori induk untuk isi `extension/**` di dalam payload (paritas C#).
const EXT_DIR_NAME: &str = "extension";
/// Jumlah percobaan tulis (paritas semangat C# 9×200 ms; 3× dianggap cukup untuk port).
const WRITE_ATTEMPTS: usize = 3;
/// Jeda antar-percobaan tulis yang gagal.
const WRITE_RETRY_DELAY_MS: u64 = 200;

/// Bangun payload zip dari `build_dir` + `extension_dir` ke `out_zip`.
///
/// Urutan entri: berkas root [`PAYLOAD_ROOT_FILES`] yang ada (urut deklarasi), lalu
/// seluruh berkas di bawah `extension_dir` secara rekursif dengan nama `extension/<rel>`
/// (pemisah selalu `/`). Kembalikan daftar nama entri yang benar-benar ditulis.
pub fn pack_payload(
    build_dir: &Path,
    extension_dir: &Path,
    out_zip: &Path,
) -> io::Result<Vec<String>> {
    let file = File::create(out_zip)?;
    let mut writer = ZipWriter::new(file);
    let mut entries: Vec<String> = Vec::new();

    for (source, dest) in PAYLOAD_ROOT_FILES {
        let path = build_dir.join(source);
        if path.is_file() {
            add_file(&mut writer, &path, dest)?;
            entries.push(dest.to_string());
        }
    }

    if extension_dir.is_dir() {
        let mut rels: Vec<String> = Vec::new();
        collect_rel_files(extension_dir, "", &mut rels)?;
        for rel in rels {
            let name = format!("{EXT_DIR_NAME}/{rel}");
            add_file(&mut writer, &extension_dir.join(&rel), &name)?;
            entries.push(name);
        }
    }

    writer.finish()?;
    Ok(entries)
}

/// Ekstrak `zip_bytes` ke `dest`; kembalikan jumlah **berkas** yang ditulis.
///
/// Aturan: berkas di [`PROTECTED_FILES`] dilewati (tidak pernah ditimpa), parent
/// direktori dibuat bila belum ada, dan entri yang memakai `..` ditolak dengan
/// [`io::ErrorKind::InvalidData`].
pub fn extract_payload(zip_bytes: &[u8], dest: &Path) -> io::Result<usize> {
    fs::create_dir_all(dest)?;
    let mut archive = ZipArchive::new(Cursor::new(zip_bytes))?;
    let mut count = 0usize;

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let raw = entry.name().to_string();

        // Tolak traversal / path absolut / prefix drive Windows / NUL byte.
        let unsafe_entry = raw.is_empty()
            || raw.contains('\0')
            || raw.starts_with('/')
            || raw.starts_with('\\')
            || raw
                .split(['/', '\\'])
                .any(|part| part == ".." || part.contains(':'));
        if unsafe_entry {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("entri zip tidak aman (traversal/absolut) dan ditolak: {raw}"),
            ));
        }

        let rel = raw.replace('\\', "/");

        if entry.is_dir() {
            fs::create_dir_all(dest.join(&rel))?;
            continue;
        }

        // Berkas lindung: bandingkan nama akhir (case-insensitive), tidak pernah ditimpa.
        let base = rel.rsplit('/').next().unwrap_or(rel.as_str());
        if PROTECTED_FILES.iter().any(|p| p.eq_ignore_ascii_case(base)) {
            continue;
        }

        let out_path = dest.join(&rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut buf = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut buf)?;
        write_with_retry(&out_path, &buf)?;
        count += 1;
    }

    Ok(count)
}

/// Daftar entri **berkas** di dalam payload (urut seperti tersimpan di arsip).
pub fn payload_entries(zip_bytes: &[u8]) -> io::Result<Vec<String>> {
    let mut archive = ZipArchive::new(Cursor::new(zip_bytes))?;
    let mut names = Vec::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        if !entry.is_dir() {
            names.push(entry.name().to_string());
        }
    }
    Ok(names)
}

/// Tulis satu berkas ke `out_zip` dengan kompresi deflate level 6 (setara
/// `CompressionLevel.Optimal` C#).
fn add_file<W: Write + io::Seek>(
    writer: &mut ZipWriter<W>,
    path: &Path,
    name: &str,
) -> io::Result<()> {
    let options = FileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(6));
    writer.start_file(name, options)?;
    let mut src = File::open(path)?;
    io::copy(&mut src, writer)?;
    Ok(())
}

/// Kumpulkan nama berkas relatif di bawah `dir` secara deterministik:
/// pada setiap direktori, berkas lebih dulu (diurutkan), lalu subdirektori (diurutkan),
/// masing-masing dengan prefix `prefix` dan pemisah `/`.
fn collect_rel_files(dir: &Path, prefix: &str, out: &mut Vec<String>) -> io::Result<()> {
    let mut files: Vec<String> = Vec::new();
    let mut dirs: Vec<String> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().replace('\\', "/");
        if entry.file_type()?.is_dir() {
            dirs.push(name);
        } else {
            files.push(name);
        }
    }
    files.sort();
    dirs.sort();

    for name in &files {
        out.push(format!("{prefix}{name}"));
    }
    for name in &dirs {
        let sub = format!("{prefix}{name}/");
        collect_rel_files(&dir.join(name), &sub, out)?;
    }
    Ok(())
}

/// Tulis `bytes` ke `path`, ulangi maksimum [`WRITE_ATTEMPTS`] kali dengan jeda
/// [`WRITE_RETRY_DELAY_MS`] ms; kembalikan error terakhir bila semuanya gagal.
fn write_with_retry(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut last_err: Option<io::Error> = None;
    for attempt in 0..WRITE_ATTEMPTS {
        match fs::write(path, bytes) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_err = Some(err);
                if attempt + 1 < WRITE_ATTEMPTS {
                    thread::sleep(Duration::from_millis(WRITE_RETRY_DELAY_MS));
                }
            }
        }
    }
    Err(last_err.expect("loop menulis minimal sekali"))
}
