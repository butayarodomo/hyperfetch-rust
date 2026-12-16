//! Orkestrasi installer/uninstaller biner `setup` (Tahap D, Task 5).
//!
//! Port `src_setup/SetupProgram.cs` (`InstallerEngine.RunInstall` `:173-240`,
//! `RunUninstall` `:242-307`, `SetupProgram.Main` `:563-637`) dan
//! `src_installer/ExtensionInstallerProgram.cs` (`--pack-payload` `:157-188`,
//! `--gen-icon` `:189-194`).
//!
//! GUI installer C# (`SetupForm`, `InstallerForm`) **tidak diport**: tidak ada `Application.Run`
//! di sini, jadi biner tanpa argumen hanya mencetak bantuan ringkas lalu keluar 0. Alasan: GUI
//! memblokir CI dan tidak bisa diuji otomatis; semua opsi checkbox GUI-nya punya padanan jalur
//! `--silent` (Desktop+Start Menu+browser aktif, autostart mati — paritas
//! `RunInstall(dir, true, true, true, false, null)` `SetupProgram.cs:582-586`).
//!
//! Penyimpangan yang disengaja dari C# (dicatat di laporan Task 5):
//! - exit code bermakna: 0 sukses, 2 kegagalan I/O fatal (C# tidak pernah non-zero), 3 untuk
//!   `--capture-preview` yang gagal rasterisasi;
//! - `--uninstall` mempertahankan `config.json`/`downloads.json` (ruling plan Tahap D), C#
//!   menghapus seluruh direktori;
//! - dua env test-only: `HYPERFETCH_REGISTRY_ROOT` (root registry test) dan
//!   `HYPERFETCH_SHORTCUT_ROOT` (root shortcut test) — tanpa env itu jalur produksi dipakai.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::extension::{install_and_register_all, RegistryRoot};
use crate::install::icon::{
    write_extension_icons, write_linux_hicolor_icons, write_multi_size_ico, ICO_FILE_NAME,
};
use crate::install::payload::{extract_payload, pack_payload, PROTECTED_FILES};
use crate::install::registry::{
    configure_autostart, read_install_location, register_uninstaller, should_keep_autostart,
    unregister,
};
use crate::install::shortcut::{
    create_shortcut, desktop_lnk, notify_shell_icon_refresh, start_menu_dir, APP_DESC,
    UNINSTALL_DESC,
};
use crate::VERSION;

// CATATAN ANTI-REKURSI (fix-round D1): payload yang dihasilkan `build.rs`
// (`EMBEDDED_PAYLOAD`) SENGAJA **tidak** di-`include!` di sini. Library ini ikut ditautkan ke
// SEMUA biner paket, jadi menanam payload di sini berarti menaruhnya juga di `hf_extinstaller` —
// biner yang justru harus kecil dan dipaketkan KE DALAM payload (kalau tidak: rekursi).
// Yang meng-`include!` hanya `src_rust/bin/setup.rs`; [`run_cli`] menerima payload sebagai
// parameter supaya biner tanpa payload tetap bisa berbagi CLI yang sama.

/// Nama exe utama di direktori instalasi (manifest native host menunjuk nama ini).
pub const MAIN_EXE: &str = "HyperFetch.exe";
/// Nama exe native host di direktori instalasi.
pub const HOST_EXE: &str = "HyperFetchHost.exe";
/// Nama exe installer extension (biner `setup` yang dipaketkan).
pub const EXT_INSTALLER_EXE: &str = "HyperFetch_Extension_Installer.exe";
/// Nama exe uninstaller (salinan biner `setup`).
pub const UNINSTALLER_EXE: &str = "Uninstall_HyperFetch.exe";
/// Nama ICO utama.
pub const ICO_NAME: &str = ICO_FILE_NAME;
/// Nama zip paket extension (paritas `ZipFile.CreateFromDirectory(extDir, zipPath)`).
pub const EXT_ZIP_NAME: &str = "HyperFetchExt.zip";
/// Nama direktori extension di direktori instalasi.
pub const EXT_DIR: &str = "extension";

/// Env test-only: subkey `Software\HyperFetchTest\<sub>` untuk semua key registry.
pub const ENV_REGISTRY_ROOT: &str = "HYPERFETCH_REGISTRY_ROOT";
/// Env test-only: root shortcut (Desktop/Start Menu test) pengganti folder pengguna asli.
pub const ENV_SHORTCUT_ROOT: &str = "HYPERFETCH_SHORTCUT_ROOT";

/// Keluar 0 = sukses; 2 = kegagalan I/O fatal (mis. payload belum tertanam).
pub const EXIT_FATAL: i32 = 2;
/// `--capture-preview` gagal rasterisasi/tulis berkas.
pub const EXIT_CAPTURE_FAILED: i32 = 3;

/// Panduan singkat (dicetak tanpa argumen; keluar 0).
pub const HELP: &str = "\
Hyperfetch setup (Rust) — installer/uninstaller + utilitas payload & ikon.

Pemakaian:
  setup --silent [--dir=<path>] [--autostart]
                                     Pasang senyap (Desktop+Start Menu+browser;
                                     --autostart menulis entri Run = exe + --tray)
  setup /S [--dir=<path>] [--autostart]
                                     Alias dari --silent
  setup --uninstall [--silent] [--dir=<path>]
                                     Copot pemasangan (config.json/downloads.json dipertahankan)
  setup --pack-payload <zip>         Paketkan payload installer dari direktori exe ini
  setup --gen-icon                   Tulis Hyperfetch.ico + ikon extension
  setup --gen-linux-icons <dir>      Tulis set ikon PNG hicolor (16..512px) ke <dir>
  setup --capture-preview <berkas.jpeg>
                                     Render 1 berkas JPEG pratinjau (keluar 3 bila gagal)
  setup --version                    Cetak versi Hyperfetch lalu keluar 0

Exit code: 0 sukses, 2 kegagalan I/O fatal, 3 kegagalan --capture-preview.
Tanpa argumen: bantuan ini, lalu keluar 0.
";

/// Perintah hasil penguraian argumen.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Tanpa argumen / argumen tak dikenal: cetak [`HELP`], keluar 0.
    Help,
    /// `--version` / `-V`: cetak versi paket lalu keluar 0.
    Version,
    /// `--silent` / `/S` (+ `--dir=<path>`, `--autostart`); paritas `SetupProgram.cs:577-596`.
    SilentInstall {
        /// Direktori instalasi tujuan.
        dir: PathBuf,
        /// `true` bila `--autostart` diberikan: tulis entri `Run\HyperFetch` = `"<exe>" --tray`.
        /// `false` (default) = jangan tulis, tetapi entri lama yang menunjuk exe ini dipertahankan
        /// (paritas checkbox "Start with Windows" yang default mati di jalur senyap C#).
        autostart: bool,
    },
    /// `--uninstall` (+ `--silent` opsional, case-insensitive); paritas `:563-576`.
    Uninstall {
        /// Hint direktori (`--dir=<path>`); `None` → registry/exe dir.
        dir: Option<PathBuf>,
        /// `true` bila `--silent` ada (C# hanya memakai ini untuk menekan MessageBox).
        silent: bool,
    },
    /// `--pack-payload <zip>`; paritas `ExtensionInstallerProgram.cs:157-188`.
    PackPayload {
        /// Berkas zip keluaran.
        out_zip: PathBuf,
    },
    /// `--gen-icon`; paritas `:189-194`.
    GenIcon,
    /// `--gen-linux-icons <dir>`: tulis set ikon PNG hicolor untuk paket Linux `.deb`.
    GenLinuxIcons {
        /// Direktori root tema hicolor keluaran.
        out_dir: PathBuf,
    },
    /// `--capture-preview <berkas.jpeg>`; paritas `SetupProgram.cs:606-632`.
    CapturePreview {
        /// Berkas JPEG keluaran.
        file: PathBuf,
    },
}

/// Urai argumen (tanpa nama exe) menjadi [`Command`].
///
/// Perbandingan `--silent`/`/S`/`--uninstall` dan prefix `--dir=` bersifat case-insensitive
/// (paritas `OrdinalIgnoreCase` `SetupProgram.cs:565,578`); `--pack-payload`/`--gen-icon`/
/// `--capture-preview` persis seperti C# (`==` case-sensitive).
pub fn parse_command(args: &[String]) -> Command {
    let Some(first) = args.first() else {
        return Command::Help;
    };
    match first.as_str() {
        "--version" | "-V" => Command::Version,
        "--help" | "-h" | "/?" => Command::Help,
        "--uninstall" => Command::Uninstall {
            dir: dir_arg(args),
            silent: has_silent(args),
        },
        "--pack-payload" => match args.get(1) {
            Some(zip) => Command::PackPayload {
                out_zip: PathBuf::from(zip),
            },
            None => Command::Help,
        },
        "--gen-icon" => Command::GenIcon,
        "--gen-linux-icons" => match args.get(1) {
            Some(dir) => Command::GenLinuxIcons {
                out_dir: PathBuf::from(dir),
            },
            None => Command::Help,
        },
        "--capture-preview" => match args.get(1) {
            Some(file) => Command::CapturePreview {
                file: PathBuf::from(file),
            },
            None => Command::Help,
        },
        lower if lower.eq_ignore_ascii_case("--silent") || lower.eq_ignore_ascii_case("/s") => {
            Command::SilentInstall {
                dir: dir_arg(args).unwrap_or_else(default_install_dir),
                autostart: has_autostart(args),
            }
        }
        // Bentuk lain hanya dikenali sebagai install senyap bila `--dir=` DAN `--silent`/`/S`
        // keduanya ada (mis. `setup --dir=X --silent`); selain itu → bantuan.
        _ => match (dir_arg(args), has_silent(args)) {
            (Some(dir), true) => Command::SilentInstall {
                dir,
                autostart: has_autostart(args),
            },
            _ => Command::Help,
        },
    }
}

/// `true` bila ada argumen `--autostart` (case-insensitive). Ajakan opsional: tanpa ini
/// autostart tidak ditulis, tetapi entri lama milik pengguna tetap dipertahankan saat upgrade.
fn has_autostart(args: &[String]) -> bool {
    args.iter().any(|a| a.eq_ignore_ascii_case("--autostart"))
}

/// `true` bila ada argumen `--silent` atau `/S` (case-insensitive).
fn has_silent(args: &[String]) -> bool {
    args.iter()
        .any(|a| a.eq_ignore_ascii_case("--silent") || a.eq_ignore_ascii_case("/s"))
}

/// Nilai `--dir=<path>` (argumen pertama yang cocok, case-insensitive, tanda kutip dibuang).
fn dir_arg(args: &[String]) -> Option<PathBuf> {
    args.iter().find_map(|arg| {
        let (prefix, value) = arg.split_at_checked(6)?;
        if !prefix.eq_ignore_ascii_case("--dir=") {
            return None;
        }
        let trimmed = value.trim().trim_matches('"').trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    })
}

/// Direktori instalasi default — paritas `InstallerEngine.DefaultInstallDir`
/// (`SetupProgram.cs:21-30`) = `%LOCALAPPDATA%\Programs\HyperFetch` (Windows) atau
/// `~/.local/share/hyperfetch` (non-Windows).
pub fn default_install_dir() -> PathBuf {
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(dirs::data_local_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("Programs").join("HyperFetch")
    }
    #[cfg(not(windows))]
    {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("hyperfetch")
    }
}

/// Root registry yang dipakai: `RegistryRoot::Test(<sub>)` bila `HYPERFETCH_REGISTRY_ROOT`
/// diisi (test), selain itu [`RegistryRoot::Production`].
pub fn registry_root() -> RegistryRoot {
    match std::env::var(ENV_REGISTRY_ROOT) {
        Ok(sub) if !sub.trim().is_empty() => RegistryRoot::Test(sub),
        _ => RegistryRoot::Production,
    }
}

/// Root shortcut test (`HYPERFETCH_SHORTCUT_ROOT`) bila diisi.
fn shortcut_root() -> Option<PathBuf> {
    std::env::var_os(ENV_SHORTCUT_ROOT)
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

/// Path `.lnk` Desktop: di dalam root test bila env diisi, selain itu Desktop pengguna.
pub fn desktop_shortcut_path() -> PathBuf {
    match shortcut_root() {
        Some(root) => root.join("Desktop").join("Hyperfetch.lnk"),
        None => desktop_lnk(),
    }
}

/// Direktori shortcut Start Menu (berisi `Hyperfetch.lnk` + `Uninstall Hyperfetch.lnk`).
pub fn start_menu_root() -> PathBuf {
    match shortcut_root() {
        Some(root) => root.join("Start Menu").join("Hyperfetch"),
        None => start_menu_dir(),
    }
}

/// Opsi install — paritas checkbox GUI C# (`SetupProgram.cs:430-434`); nilai di sini sesuai
/// jalur `--silent` (`RunInstall(dir, true, true, true, false, null)`).
#[derive(Clone, Copy, Debug)]
pub struct InstallOptions {
    /// Buat `.lnk` Desktop.
    pub desktop_shortcut: bool,
    /// Buat `.lnk` Start Menu (+ uninstaller).
    pub start_menu_shortcut: bool,
    /// Daftarkan native messaging host + tulis `HyperFetchHost.json`/`HyperFetchExt.zip`.
    pub register_browser: bool,
    /// Daftarkan autostart Windows (kalau `false`, entri lama tetap dipertahankan).
    pub autostart: bool,
}

impl InstallOptions {
    /// Nilai jalur `--silent` C#.
    pub fn silent() -> Self {
        Self {
            desktop_shortcut: true,
            start_menu_shortcut: true,
            register_browser: true,
            autostart: false,
        }
    }
}

/// Direktori biner `setup` yang sedang berjalan — sumber entri `--pack-payload` dan
/// `--gen-icon` (paritas `AppDomain.CurrentDomain.BaseDirectory` C#).
pub fn exe_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe gagal: {e}"))?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("direktori exe tidak bisa ditentukan: {}", exe.display()))
}

/// `--pack-payload <zip>`: paketkan dari direktori exe (paritas
/// `ExtensionInstallerProgram.cs:156-186`, termasuk `File.Delete` zip lama).
pub fn run_pack_payload(out_zip: &Path) -> Result<Vec<String>, String> {
    let base = exe_dir()?;
    if out_zip.exists() {
        fs::remove_file(out_zip).map_err(|e| format!("gagal menghapus {}: {e}", out_zip.display()))?;
    }
    pack_payload(&base, &base.join(EXT_DIR), out_zip)
        .map_err(|e| format!("pack payload gagal: {e}"))
}

/// `--gen-icon`: tulis `Hyperfetch.ico` + `extension/icons/icon*.png`
/// di direktori exe.
pub fn run_gen_icon() -> Result<Vec<PathBuf>, String> {
    let base = exe_dir()?;
    let ico = base.join(ICO_NAME);
    write_multi_size_ico(&ico).map_err(|e| format!("tulis {} gagal: {e}", ico.display()))?;
    let icons = base.join(EXT_DIR).join("icons");
    write_extension_icons(&icons).map_err(|e| format!("tulis ikon {} gagal: {e}", icons.display()))?;

    let mut written = vec![ico];
    for size in crate::install::icon::EXTENSION_ICON_SIZES {
        written.push(icons.join(format!("icon{size}.png")));
    }
    Ok(written)
}

/// `--capture-preview <berkas.jpeg>`: render pratinjau offscreen (`gui::capture`) lalu salin
/// **satu** berkas JPEG ke path yang diminta.
///
/// Penyimpangan disengaja: C# menangkap `SetupForm` (jendela setup) lewat `PrintWindow` lalu
/// menyimpannya sebagai JPEG; port ini tidak punya GUI setup, jadi yang dirender adalah
/// pratinjau dashboard (`mainform_preview.jpg`) dari deliverable Tahap C. `Err` berarti
/// rasterisasi gagal (mis. adapter wgpu tidak tersedia) → pemanggil keluar 3.
pub fn run_capture_preview(file: &Path) -> Result<PathBuf, String> {
    let tmp = std::env::temp_dir().join(format!("hyperfetch_setup_preview_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);

    let ctx = egui::Context::default();
    crate::gui::capture::capture_all(&tmp, &ctx)?;

    let source = tmp.join(crate::gui::capture::PREVIEW_FILES[1]);
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("gagal membuat {}: {e}", parent.display()))?;
        }
    }
    let result = fs::copy(&source, file)
        .map(|_| file.to_path_buf())
        .map_err(|e| format!("salin {} -> {} gagal: {e}", source.display(), file.display()));
    let _ = fs::remove_dir_all(&tmp);
    result
}

/// Jalankan CLI biner pemanggil: urai `args` (tanpa nama exe), jalankan perintah, kembalikan
/// exit code (0 sukses, [`EXIT_FATAL`] fatal, [`EXIT_CAPTURE_FAILED`] capture gagal).
///
/// Dipakai bersama oleh biner `setup` dan `hf_extinstaller` supaya permukaan CLI keduanya
/// identik, tetapi hanya `setup` yang membawa payload tertanam. `payload` = payload installer
/// milik biner pemanggil, atau `None` untuk biner tanpa payload (`hf_extinstaller`): jalur
/// `--silent` di sana gagal dengan pesan jelas + [`EXIT_FATAL`], bukan panic.
pub fn run_cli(args: &[String], payload: Option<&[u8]>) -> i32 {
    match parse_command(args) {
        Command::Help => {
            print!("{HELP}");
            0
        }
        Command::Version => {
            println!("hyperfetch-setup {VERSION}");
            0
        }
        Command::SilentInstall { dir, autostart } => {
            let mut options = InstallOptions::silent();
            options.autostart = autostart;
            report(run_install(&dir, &options, registry_root(), payload), "install")
        }
        Command::Uninstall { dir, silent } => {
            if !silent {
                println!(
                    "setup --uninstall tanpa --silent: dialog konfirmasi GUI C# tidak diport, \
                     melanjutkan tanpa konfirmasi."
                );
            }
            report(run_uninstall(dir.as_deref(), registry_root()), "uninstall")
        }
        Command::PackPayload { out_zip } => match run_pack_payload(&out_zip) {
            Ok(entries) => {
                println!("Payload {} entri -> {}", entries.len(), out_zip.display());
                for entry in entries {
                    println!("  {entry}");
                }
                0
            }
            Err(err) => fail("--pack-payload", &err),
        },
        Command::GenIcon => match run_gen_icon() {
            Ok(files) => {
                println!("Ikon ditulis ({} berkas):", files.len());
                for file in files {
                    println!("  {}", file.display());
                }
                0
            }
            Err(err) => fail("--gen-icon", &err),
        },
        Command::GenLinuxIcons { out_dir } => match write_linux_hicolor_icons(&out_dir) {
            Ok(files) => {
                println!("Ikon Linux hicolor ditulis ({} berkas):", files.len());
                for file in files {
                    println!("  {}", file.display());
                }
                0
            }
            Err(err) => fail("--gen-linux-icons", &err.to_string()),
        },
        Command::CapturePreview { file } => match run_capture_preview(&file) {
            Ok(path) => {
                println!("Pratinjau ditulis ke {}", path.display());
                0
            }
            Err(err) => {
                eprintln!("HyperFetch setup: --capture-preview gagal - {err}");
                EXIT_CAPTURE_FAILED
            }
        },
    }
}

/// Cetak baris log jalur install/uninstall, atau pesan fatal + exit code.
fn report(result: Result<Vec<String>, String>, what: &str) -> i32 {
    match result {
        Ok(log) => {
            for line in log {
                println!("{line}");
            }
            0
        }
        Err(err) => fail(what, &err),
    }
}

/// Pesan kegagalan fatal ke stderr + exit code [`EXIT_FATAL`].
fn fail(what: &str, err: &str) -> i32 {
    eprintln!("HyperFetch setup: {what} gagal - {err}");
    EXIT_FATAL
}

/// Jalur install — paritas `InstallerEngine.RunInstall` (`SetupProgram.cs:173-240`).
///
/// Urutan: hentikan proses di `install_dir` → ekstrak payload → tulis 2 ICO → salin self ke
/// `Uninstall_HyperFetch.exe` → shortcut Desktop + Start Menu → autorun dengan preservasi →
/// native host + `HyperFetchExt.zip` → key uninstall → `SHChangeNotify`.
/// Kembalikan baris log (paritas `Action<string> log` C#; `--silent` C# memakai `null`).
/// `payload` = payload installer yang tertanam di biner pemanggil (`EMBEDDED_PAYLOAD` yang
/// di-`include!` `src_rust/bin/setup.rs`), atau `None` untuk biner tanpa payload
/// (`hf_extinstaller`).
pub fn run_install(
    install_dir: &Path,
    options: &InstallOptions,
    root: RegistryRoot,
    payload: Option<&[u8]>,
) -> Result<Vec<String>, String> {
    let mut log = Vec::new();

    let killed = stop_processes_in_dir(install_dir);
    if !killed.is_empty() {
        log.push(format!("Stopped {} process(es) in {}", killed.len(), install_dir.display()));
    }

    let payload = payload.ok_or_else(|| {
        "payload belum tertanam di biner ini: bangun payload lebih dulu (lihat langkah build \
         dua tahap di laporan Task 5 / docs/BUILD-RUST.md) lalu bangun ulang biner `setup`"
            .to_string()
    })?;
    let extracted = extract_payload(payload, install_dir)
        .map_err(|e| format!("ekstraksi payload ke {} gagal: {e}", install_dir.display()))?;
    log.push(format!("Extracted {extracted} files to {}", install_dir.display()));

    let main_exe = install_dir.join(MAIN_EXE);
    let legacy_ab_ico = install_dir.join("HyperFetch_ab_v2.ico");
    if legacy_ab_ico.is_file() {
        let _ = fs::remove_file(&legacy_ab_ico);
    }
    let icon_path = install_dir.join(ICO_NAME);
    let _ = write_multi_size_ico(&icon_path);

    let uninstaller = install_dir.join(UNINSTALLER_EXE);
    copy_self_to(&uninstaller)?;

    if options.desktop_shortcut {
        let lnk = desktop_shortcut_path();
        if let Some(desk_dir) = lnk.parent() {
            let legacy_lnk = desk_dir.join("HyperFetch.lnk");
            if legacy_lnk.is_file() {
                let _ = fs::remove_file(&legacy_lnk);
            }
        }
        create_shortcut(&lnk, &main_exe, install_dir, Some(&icon_path), APP_DESC)
            .map_err(|e| format!("shortcut Desktop {} gagal: {e}", lnk.display()))?;
        log.push(format!("Created Desktop shortcut: {}", lnk.display()));
    }

    if options.start_menu_shortcut {
        let menu = start_menu_root();
        let legacy_sm_lnk = menu.join("HyperFetch.lnk");
        if legacy_sm_lnk.is_file() {
            let _ = fs::remove_file(&legacy_sm_lnk);
        }
        let legacy_un_lnk = menu.join("Uninstall HyperFetch.lnk");
        if legacy_un_lnk.is_file() {
            let _ = fs::remove_file(&legacy_un_lnk);
        }
        let sm_lnk = menu.join("Hyperfetch.lnk");
        create_shortcut(&sm_lnk, &main_exe, install_dir, Some(&icon_path), APP_DESC)
            .map_err(|e| format!("shortcut Start Menu {} gagal: {e}", sm_lnk.display()))?;
        if uninstaller.is_file() {
            let un_lnk = menu.join("Uninstall Hyperfetch.lnk");
            create_shortcut(&un_lnk, &uninstaller, install_dir, Some(&icon_path), UNINSTALL_DESC)
                .map_err(|e| format!("shortcut uninstaller {} gagal: {e}", un_lnk.display()))?;
        }
        log.push(format!("Created Start Menu shortcuts in {}", menu.display()));
    }

    // Upgrade tidak boleh menjatuhkan entri autorun pengguna (paritas `SetupProgram.cs:224-229`).
    let keep = !options.autostart && should_keep_autostart(&main_exe, root.clone());
    configure_autostart(&main_exe, options.autostart || keep, root.clone())
        .map_err(|e| format!("tulis autorun gagal: {e}"))?;
    if options.autostart || keep {
        log.push("Windows startup entry = \"<dir>\\HyperFetch.exe\" --tray".to_string());
    }

    if options.register_browser {
        let summary = install_and_register_all(install_dir, root.clone())
            .map_err(|e| format!("registrasi native host gagal: {e}"))?;
        log.extend(summary.lines().map(str::to_string));
        let icons_dir = install_dir.join(EXT_DIR).join("icons");
        write_extension_icons(&icons_dir)
            .map_err(|e| format!("tulis ikon extension {} gagal: {e}", icons_dir.display()))?;
        write_extension_zip(install_dir)?;
    }

    register_uninstaller(root, install_dir, &uninstaller, VERSION)
        .map_err(|e| format!("tulis key uninstall gagal: {e}"))?;
    notify_shell_icon_refresh();
    log.push("[OK] Hyperfetch installation completed.".to_string());
    Ok(log)
}

/// Salin exe yang sedang berjalan ke `dest`, kecuali path-nya sama
/// (paritas `SetupProgram.cs:193-201`).
fn copy_self_to(dest: &Path) -> Result<(), String> {
    let self_exe = std::env::current_exe().map_err(|e| format!("current_exe gagal: {e}"))?;
    if same_path(&self_exe, dest) {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("gagal membuat {}: {e}", parent.display()))?;
    }
    fs::copy(&self_exe, dest)
        .map(|_| ())
        .map_err(|e| format!("salin {} -> {} gagal: {e}", self_exe.display(), dest.display()))
}

/// `true` bila dua path menunjuk berkas yang sama (case-insensitive, prefix `\\?\` diabaikan).
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('/', "\\")
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// Tulis `HyperFetchExt.zip` = isi direktori `extension/` (tanpa root `extension/`), paritas
/// `ZipFile.CreateFromDirectory(extDir, zipPath)` di `ExtensionRegistrar.InstallAndRegisterAll`.
fn write_extension_zip(install_dir: &Path) -> Result<(), String> {
    let ext = install_dir.join(EXT_DIR);
    let zip_path = install_dir.join(EXT_ZIP_NAME);
    let file = fs::File::create(&zip_path)
        .map_err(|e| format!("gagal membuat {}: {e}", zip_path.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::FileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(6));

    if ext.is_dir() {
        for entry in walkdir::WalkDir::new(&ext) {
            let entry = entry.map_err(|e| format!("telusuri {} gagal: {e}", ext.display()))?;
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(&ext)
                .map_err(|e| format!("path relatif gagal: {e}"))?
                .to_string_lossy()
                .replace('\\', "/");
            writer
                .start_file(rel, options)
                .map_err(|e| format!("entri zip gagal: {e}"))?;
            let mut src = fs::File::open(entry.path())
                .map_err(|e| format!("buka {} gagal: {e}", entry.path().display()))?;
            io::copy(&mut src, &mut writer).map_err(|e| format!("tulis entri zip gagal: {e}"))?;
        }
    }

    writer.finish().map(|_| ()).map_err(|e| format!("finalisasi zip gagal: {e}"))
}

/// Jalur uninstall — paritas `InstallerEngine.RunUninstall` (`SetupProgram.cs:242-307`) dengan
/// ruling Tahap D: **`config.json`/`downloads.json` dipertahankan** (C# menghapus seluruh
/// direktori). Urutan: cari dir (`InstallLocation` → hint → direktori exe) → hentikan proses →
/// hapus autorun → registry uninstall + 4 key native host → hapus `.lnk` → hapus isi direktori
/// kecuali berkas lindung → hapus direktori bila kosong.
pub fn run_uninstall(dir_hint: Option<&Path>, root: RegistryRoot) -> Result<Vec<String>, String> {
    let install_dir = read_install_location(root.clone())
        .or_else(|| dir_hint.map(Path::to_path_buf))
        .or_else(|| {
            // Paritas `AppDomain.CurrentDomain.BaseDirectory` C#: uninstaller = salinan setup.
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
        })
        .unwrap_or_else(default_install_dir);

    let mut log = Vec::new();
    let killed = stop_processes_in_dir(&install_dir);
    if !killed.is_empty() {
        log.push(format!("Stopped {} process(es) in {}", killed.len(), install_dir.display()));
    }

    // Paritas `ConfigureAutostart("", false)`: hapus nilai, jangan gagal bila tidak ada.
    configure_autostart(Path::new(""), false, root.clone())
        .map_err(|e| format!("hapus autorun gagal: {e}"))?;
    unregister(root).map_err(|e| format!("hapus key registry gagal: {e}"))?;

    let lnk = desktop_shortcut_path();
    if lnk.is_file() {
        if let Err(e) = fs::remove_file(&lnk) {
            log.push(format!("peringatan: {} tidak bisa dihapus: {e}", lnk.display()));
        }
    }
    let menu = start_menu_root();
    if menu.is_dir() {
        if let Err(e) = fs::remove_dir_all(&menu) {
            log.push(format!("peringatan: {} tidak bisa dihapus: {e}", menu.display()));
        }
    }

    log.extend(remove_install_files(&install_dir)?);
    if remove_dir_if_empty(&install_dir) {
        log.push(format!("Removed {}", install_dir.display()));
    }
    notify_shell_icon_refresh();
    log.push("[OK] Hyperfetch uninstalled (config.json/downloads.json dipertahankan).".to_string());
    Ok(log)
}

/// Hapus isi `dir` KECUALI berkas di [`PROTECTED_FILES`]. Berkas yang masih terkunci (mis. exe
/// uninstaller yang sedang berjalan) dicoba ulang 3×200 ms lalu **dilewati** dengan peringatan —
/// kegagalan satu berkas bukan kegagalan I/O fatal, jadi exit code tetap 0.
fn remove_install_files(dir: &Path) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    if !dir.is_dir() {
        return Ok(warnings);
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("baca {} gagal: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("entri {} gagal: {e}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if PROTECTED_FILES.iter().any(|p| p.eq_ignore_ascii_case(&name)) {
            continue;
        }
        let path = entry.path();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if !remove_with_retry(&path, is_dir) {
            warnings.push(format!(
                "peringatan: {} masih terkunci dan dilewati",
                path.display()
            ));
        }
    }
    Ok(warnings)
}

/// Hapus berkas/direktori dengan 3 percobaan berjeda 200 ms; `true` bila berhasil.
fn remove_with_retry(path: &Path, is_dir: bool) -> bool {
    for attempt in 0..3u32 {
        let result = if is_dir {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        match result {
            Ok(()) => return true,
            Err(_) if attempt < 2 => std::thread::sleep(std::time::Duration::from_millis(200)),
            Err(_) => return false,
        }
    }
    false
}

/// Hapus `dir` bila sudah kosong; `true` bila benar-benar terhapus.
fn remove_dir_if_empty(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let empty = fs::read_dir(dir)
        .map(|mut it| it.next().is_none())
        .unwrap_or(false);
    empty && fs::remove_dir(dir).is_ok()
}

/// Hentikan proses yang exe-nya berada **di dalam** `dir` (paritas
/// `InstallerEngine.StopRunningProcessesInDir` `:32-54`, tetapi disaring path exe, bukan nama
/// proses — supaya proses di instalasi lain tidak ikut terbunuh). Kembalikan `(pid, path)` yang
/// berhasil dihentikan. Proses pemanggil sendiri selalu dilewati.
#[cfg(windows)]
pub fn stop_processes_in_dir(dir: &Path) -> Vec<(u32, String)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_TERMINATE,
    };

    let target = normalize_path(&dir.to_string_lossy());
    let mut killed = Vec::new();
    if target.is_empty() {
        return killed;
    }
    let self_pid = std::process::id();

    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return killed;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_err() {
            let _ = CloseHandle(snapshot);
            return killed;
        }
        loop {
            let pid = entry.th32ProcessID;
            if pid != 0 && pid != self_pid {
                if let Ok(handle) = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    false,
                    pid,
                ) {
                    if let Some(path) = process_image_path(handle) {
                        if path_is_inside(&path, &target)
                            && TerminateProcess(handle, 0).is_ok()
                        {
                            let _ = WaitForSingleObject(handle, 4000);
                            killed.push((pid, path));
                        }
                    }
                    let _ = CloseHandle(handle);
                }
            }
            if Process32NextW(snapshot, &mut entry).is_err() {
                break;
            }
        }
        let _ = CloseHandle(snapshot);
    }
    killed
}

/// Non-Windows: tidak ada enumerasi proses (port tetap kompilasi lintas platform).
#[cfg(not(windows))]
pub fn stop_processes_in_dir(_dir: &Path) -> Vec<(u32, String)> {
    Vec::new()
}

/// Path exe sebuah proses (`QueryFullProcessImageNameW`); `None` bila tidak terbaca.
#[cfg(windows)]
fn process_image_path(handle: windows::Win32::Foundation::HANDLE) -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::System::Threading::{QueryFullProcessImageNameW, PROCESS_NAME_WIN32};

    let mut buf = vec![0u16; 32768];
    let mut size = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut size)
            .ok()?;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(size as usize);
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// Normalisasi path untuk perbandingan: buang prefix `\\?\`, samakan separator ke `\`,
/// buang separator akhir, huruf kecil.
#[cfg(windows)]
fn normalize_path(path: &str) -> String {
    path.trim_start_matches(r"\\?\")
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// `true` bila `image` (path exe proses) berada di dalam `target` (sudah dinormalisasi).
#[cfg(windows)]
fn path_is_inside(image: &str, target: &str) -> bool {
    let image = normalize_path(image);
    image.len() > target.len() && image.starts_with(&format!("{target}\\"))
}
