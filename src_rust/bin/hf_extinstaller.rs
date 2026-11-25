//! Biner kecil `hf_extinstaller` (fix-round D1) — paritas `HyperFetch_Extension_Installer.exe`
//! C# (`src_installer/ExtensionInstallerProgram.cs`): biner **terpisah** dengan CLI yang sama
//! (`--pack-payload`, `--gen-icon`, `--silent`, `--uninstall`, `--capture-preview`) tetapi
//! **TANPA payload installer tertanam**.
//!
//! Kenapa biner ini ada: daftar entri payload (`install::payload::PAYLOAD_ROOT_FILES`) memetakan
//! sumber `hf_extinstaller.exe` -> tujuan `HyperFetch_Extension_Installer.exe`. Dulu sumbernya
//! `setup.exe`, yang MEMUAT payload — jadi payload memuat dirinya sendiri dan setiap rebuild
//! membesarkan binernya. Biner ini tidak pernah menyertakan `hf_payload.rs`
//! (`src_rust/bin/setup.rs` yang melakukannya), sehingga `build.rs` tidak bisa menanam payload
//! ke sini walau keduanya memakai `run_cli` yang sama.
//!
//! CLI-nya `hyperfetch::install::setup::run_cli(&args, None)`: jalur `--silent` (install penuh)
//! sengaja gagal dengan pesan jelas "payload belum tertanam di biner ini" + exit 2 (bukan
//! panic) — di C# pun instalasi penuh adalah tugas `SetupProgram`, bukan installer extension.
//!
//! Exit code: 0 sukses, 2 kegagalan I/O fatal, 3 kegagalan `--capture-preview`.
use std::io::Write;

use hyperfetch::install::setup;

fn main() {
    // Paritas `Main(string[] args)` C#: argumen TANPA nama exe. Sengaja `None`: biner ini tidak
    // membawa payload installer (anti-rekursi).
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = setup::run_cli(&args, None);
    let _ = std::io::stdout().flush();
    if code != 0 {
        std::process::exit(code);
    }
}
