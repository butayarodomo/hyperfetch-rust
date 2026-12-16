//! Parser argumen baris perintah HyperFetch.
//!
//! Paritas sumber C#: `src/Program.cs` (`ForwardUrlToRunningInstance`, 61-100) dan
//! `src/Models.cs` (`StartupOptions.ShouldStartHidden`, 100-125).
//!
//! Aturan yang diuji di `tests_rust/suite.rs` mod `cli`:
//! - `/d <url>` dan `--url <url>` mengambil argumen berikutnya sebagai url;
//! - argumen telanjang berawalan `http://`/`https://` (tanpa beda huruf besar/kecil,
//!   paritas `OrdinalIgnoreCase`) menjadi url;
//! - `--tray`/`/tray`/`-tray`/`--hidden`/`--minimized`/`--silent`/`/minimized` -> `start_hidden`
//!   (perbandingan tanpa beda huruf besar/kecil setelah `trim`, paritas `ShouldStartHidden`);
//! - `--capture-preview <dir>` mengisi `capture_preview`;
//! - bila ada beberapa url, yang **pertama** menang (paritas C#: `ForwardUrlToRunningInstance`
//!   memakai `break` di `src/Program.cs:71/78`, dan jalur utama juga memakai url pertama);
//! - tanpa url, `url` bernilai `None`.

use std::path::PathBuf;

/// Switch yang membuat proses mulai tersembunyi (paritas `StartupOptions.HiddenSwitches`).
const HIDDEN_SWITCHES: &[&str] = &[
    "--tray", "/tray", "-tray", "--hidden", "--minimized", "--silent", "/minimized",
];

/// Argumen baris perintah yang sudah diurai.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CliArgs {
    /// Url target (yang pertama menang); `None` bila tidak ada.
    pub url: Option<String>,
    /// `true` bila salah satu switch tersembunyi muncul (di Tahap B cukup headless).
    pub start_hidden: bool,
    /// Direktori tujuan `--capture-preview` bila ada.
    pub capture_preview: Option<PathBuf>,
    /// `true` bila `--version` atau `-V` diminta.
    pub show_version: bool,
    /// `true` bila `--help`, `-h`, atau `/?` diminta.
    pub show_help: bool,
}

/// Urai `args` (**tanpa** nama exe). Lihat aturan di dokumentasi modul.
pub fn parse_args(args: &[String]) -> CliArgs {
    let mut out = CliArgs::default();
    let mut i = 0usize;
    while i < args.len() {
        let raw = args[i].as_str();

        if raw == "--capture-preview" {
            if i + 1 < args.len() {
                out.capture_preview = Some(PathBuf::from(&args[i + 1]));
                i += 2;
                continue;
            }
        } else if raw == "/d" || raw == "--url" {
            // Tanpa argumen berikutnya: tidak mengisi url (kontrak: `/d` sendirian -> None).
            // Paritas C# `break`: url pertama yang ditemukan dipakai, sisanya diabaikan.
            if i + 1 < args.len() {
                if out.url.is_none() {
                    out.url = Some(args[i + 1].clone());
                }
                i += 2;
                continue;
            }
        } else if raw == "--version" || raw == "-V" {
            out.show_version = true;
        } else if raw == "--help" || raw == "-h" || raw == "/?" {
            out.show_help = true;
        } else if starts_with_url_scheme(raw) {
            if out.url.is_none() {
                out.url = Some(raw.to_string());
            }
        } else {
            let trimmed = raw.trim();
            if !trimmed.is_empty()
                && HIDDEN_SWITCHES.iter().any(|sw| sw.eq_ignore_ascii_case(trimmed))
            {
                out.start_hidden = true;
            }
        }
        i += 1;
    }
    out
}

/// `true` bila `arg` berawalan `http://` atau `https://`, tanpa beda huruf besar/kecil.
/// Perbandingan lewat byte supaya tidak ada `panic` akibat slicing di tengah karakter UTF-8.
fn starts_with_url_scheme(arg: &str) -> bool {
    let bytes = arg.as_bytes();
    (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
        || (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
}
