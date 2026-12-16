//! Build script — menulis kodegen payload installer (`EMBEDDED_PAYLOAD`) untuk biner `setup`.
//!
//! **Batas biner (anti-rekursi, fix-round D1):** yang di-`include!` hasil kodegen ini HANYA
//! `src_rust/bin/setup.rs`. Library (`src_rust/install/setup.rs`) SENGAJA tidak meng-`include!`-nya
//! karena library ditautkan ke SEMUA biner paket — termasuk `hf_extinstaller`, biner tanpa payload
//! yang justru dipaketkan KE DALAM `payload.zip`. Kalau payload ditanam di library, `hf_extinstaller`
//! ikut membawa payload, dan karena daftar entri payload memetakannya ke
//! `HyperFetch_Extension_Installer.exe`, payload akan memuat dirinya sendiri (terbukti tumbuh
//! 14.409.931 -> 28.890.411 byte dalam satu rebuild). Karena `hf_extinstaller` tidak pernah
//! meng-`include!` berkas ini, build script tidak punya cara menanam payload ke biner itu.
//!
//! Alasan build script, bukan `option_env!` + `include_bytes!` langsung: `env!(..)` di dalam
//! cabang `match option_env!(..)` tetap diekspansi saat kompilasi, jadi build tanpa env akan
//! GAGAL kompilasi (diverifikasi: `error: environment variable HF_PATH not defined at compile
//! time`). Satu-satunya cara membuat `include_bytes!` bersyarat adalah kodegen seperti ini.
//!
//! Sumber payload, berurutan:
//! 1. env `HYPERFETCH_PAYLOAD` (path berkas zip hasil `setup --pack-payload`), atau
//! 2. `payload.zip` di root paket.
//!
//! Bila keduanya tidak ada, `EMBEDDED_PAYLOAD = None` dan jalur install keluar 2 dengan pesan
//! jelas (bukan panic).

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// Berkas script resource Windows (grup ikon `IDI_ICON1`, lihat `hyperfetch.rc`).
const RC_SCRIPT: &str = "hyperfetch.rc";
/// Berkas ikon di root paket. Sumbernya `setup --gen-icon` (logomark deterministik
/// `gui::icon`); berkas ini di-commit supaya build menghasilkan exe ber-ikon tanpa langkah
/// manual, tetapi build TIDAK gagal bila ia hilang (cukup `cargo:warning=` + tanpa ikon).
const ICON_FILE: &str = "Hyperfetch.ico";

/// Tanamkan ikon PE ke biner Windows (target `*-windows-gnu`) lewat `windres` MinGW.
///
/// **Tidak memakai crate** (`embed-resource`/`winresource`/`winres`): lingkungan ini punya
/// MinGW non-standar — binutils hanya bernama **tanpa** prefix (`windres`, bukan
/// `x86_64-w64-mingw32-windres`), jadi pencarian nama tool oleh crate berisiko gagal. Jalur
/// manual ini deterministik: `windres` diambil dari env `RC` bila diset, kalau tidak dari
/// `PATH` (sudah tersedia di lingkungan build ini). `winres` juga MSVC-only.
///
/// Selalu sukses-tanpa-ikon bila tool/berkas tidak ada: cukup `cargo:warning=` lalu lanjut.
/// Pemanggil tidak pernah panic dan build tidak pernah gagal karena ikon.
fn embed_windows_icon() {
    // Hanya target Windows GNU (MinGW); MSVC tidak ada di mesin ini.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu")
    {
        return;
    }

    println!("cargo:rerun-if-changed={RC_SCRIPT}");
    println!("cargo:rerun-if-changed=hyperfetch.manifest");

    let manifest =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR harus diset"));
    let rc_script = manifest.join(RC_SCRIPT);
    let icon = manifest.join(ICON_FILE);
    println!("cargo:rerun-if-changed={}", icon.display());

    if !rc_script.is_file() {
        println!("cargo:warning={RC_SCRIPT} tidak ada; biner Windows dibangun TANPA ikon.");
        return;
    }
    if !icon.is_file() {
        println!(
            "cargo:warning={ICON_FILE} tidak ada di root paket; biner Windows dibangun TANPA \
             ikon (jalankan `setup --gen-icon` lalu salin {ICON_FILE} ke root untuk menanamkan \
             ikon)."
        );
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR harus diset cargo"));
    let obj = out_dir.join("hyperfetch_icon.o");

    // `RC` env bila diset; kalau tidak, nama tanpa prefix `windres` yang ada di PATH.
    let windres = env::var_os("RC")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| OsString::from("windres"));

    let compiled = Command::new(&windres)
        .arg("-I")
        .arg(&manifest)
        .arg("-i")
        .arg(&rc_script)
        .arg("-o")
        .arg(&obj)
        .output();

    match compiled {
        Ok(out) if out.status.success() => {
            // Tautkan objek resource ke biner paket ini (`hyperfetch.exe` + `setup.exe`).
            println!("cargo:rustc-link-arg-bins={}", obj.display());
        }
        Ok(out) => println!(
            "cargo:warning=windres gagal ({}) ; biner Windows dibangun TANPA ikon. stderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ),
        Err(err) => println!(
            "cargo:warning=windres tidak bisa dijalankan ({err}); biner Windows dibangun TANPA \
             ikon. Set env RC ke path `windres` MinGW."
        ),
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=HYPERFETCH_PAYLOAD");
    // Diemit tanpa syarat: saat berkasnya belum ada Cargo menganggapnya selalu berubah,
    // sehingga build berikutnya setelah `--pack-payload` otomatis menanamkannya.
    println!("cargo:rerun-if-changed=payload.zip");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR harus diset cargo"));
    let generated = out_dir.join("hf_payload.rs");

    let from_env = env::var_os("HYPERFETCH_PAYLOAD")
        .map(PathBuf::from)
        .filter(|path| path.is_file());
    let from_root = || {
        let candidate = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
            .join("payload.zip");
        candidate.is_file().then_some(candidate)
    };

    let code = match from_env.or_else(from_root) {
        Some(source) => {
            let staged = out_dir.join("hf_payload.zip");
            fs::copy(&source, &staged).expect("gagal menyalin payload ke OUT_DIR");
            println!("cargo:rerun-if-changed={}", source.display());
            String::from(
                "/// Payload installer yang tertanam saat build (lihat `build.rs`).\n\
                 pub const EMBEDDED_PAYLOAD: Option<&'static [u8]> =\n\
                 \x20   Some(include_bytes!(\"hf_payload.zip\"));\n",
            )
        }
        None => String::from(
            "/// Payload installer TIDAK tertanam: jalur install akan keluar 2 dengan pesan jelas.\n\
             pub const EMBEDDED_PAYLOAD: Option<&'static [u8]> = None;\n",
        ),
    };

    fs::write(&generated, code).expect("gagal menulis hf_payload.rs");

    // Bagian ikon PE (Task 6): dijalankan untuk semua build (build script berjalan per target);
    // guard target ada di dalam fungsi.
    embed_windows_icon();
}
