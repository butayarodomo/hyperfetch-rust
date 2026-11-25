//! Test integrasi Tahap D (Task 5): biner `setup`.
//!
//! Menjalankan `env!("CARGO_BIN_EXE_setup")` di direktori scratch (`std::env::temp_dir()`),
//! dengan root registry test lewat env `HYPERFETCH_REGISTRY_ROOT=<sub unik>` dan root shortcut
//! test lewat `HYPERFETCH_SHORTCUT_ROOT`. **Tidak ada** test yang menyentuh
//! `%LOCALAPPDATA%\Programs\HyperFetch`, key registry produksi, Desktop/Start Menu asli, atau
//! `taskkill` proses nyata.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use hyperfetch::storage::{RUN_REG_KEY, RUN_VALUE_NAME};
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

/// Nama exe utama di direktori instalasi (paritas C#).
const MAIN_EXE: &str = "HyperFetch.exe";
const HOST_EXE: &str = "HyperFetchHost.exe";
const EXT_INSTALLER_EXE: &str = "HyperFetch_Extension_Installer.exe";
const UNINSTALLER_EXE: &str = "Uninstall_HyperFetch.exe";

/// Biner `setup` yang dibangun cargo untuk test ini — satu-satunya biner yang dijalankan.
fn setup_bin() -> &'static str {
    env!("CARGO_BIN_EXE_setup")
}

/// Biner `hf_extinstaller` (TANPA payload tertanam) — sumber entri
/// `HyperFetch_Extension_Installer.exe` di payload (fix-round D1, anti-rekursi).
fn extinstaller_bin() -> &'static str {
    env!("CARGO_BIN_EXE_hf_extinstaller")
}

/// Subkey registry test `Software\HyperFetchTest\<pid>-<nanos>`; dihapus saat `Drop`.
struct TempSub {
    name: String,
}

impl TempSub {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        TempSub {
            name: format!("hf-d5-{tag}-{}-{nanos}", std::process::id()),
        }
    }
}

impl Drop for TempSub {
    fn drop(&mut self) {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let _ = hkcu.delete_subkey_all(format!("Software\\HyperFetchTest\\{}", self.name));
    }
}

/// Direktori scratch unik per-test; dihapus saat `Drop` (termasuk saat assert panik).
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("hyperfetch_setup_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir harus bisa dibuat");
        Scratch(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Jalankan biner `setup` (biner cargo) dengan env test.
fn run_setup(env: &[(&str, &Path)], cwd: Option<&Path>, args: &[&OsStr]) -> Output {
    run_exe(Path::new(setup_bin()), env, cwd, args)
}

/// Jalankan biner apa pun (mis. salinan `setup.exe` di direktori scratch — penting karena
/// `--pack-payload`/`--gen-icon` memakai direktori exe yang sedang berjalan, paritas
/// `AppDomain.CurrentDomain.BaseDirectory` C#).
fn run_exe(exe: &Path, env: &[(&str, &Path)], cwd: Option<&Path>, args: &[&OsStr]) -> Output {
    let mut cmd = Command::new(exe);
    cmd.args(args);
    for (key, value) in env {
        cmd.env(key, value);
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.output().expect("biner harus bisa dijalankan")
}

/// Pesan diagnostik saat biner keluar non-zero.
fn diag(out: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Penjaga supaya RED/GREEN jelas: keluar 0 wajib, kecuali Kalau payload belum tertanam
/// (keluar 2 + pesan "payload") — test 1 memerlukan payload tertanam.
fn assert_installed(out: &Output) {
    assert!(out.status.success(), "install harus keluar 0: {}", diag(out));
}

/// `true` bila kedua path menunjuk direktori yang sama (case-insensitive, Windows).
fn same_dir(a: &str, b: &Path) -> bool {
    let a = a.replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let b = b.to_string_lossy().replace('/', "\\");
    let b = b.trim_end_matches('\\').to_lowercase();
    !a.is_empty() && a == b
}

/// Step 1(a): `--silent --dir=<scratch>` menghasilkan layout lengkap, tanpa menyentuh
/// Desktop/Start Menu asli (shortcut dialihkan ke `HYPERFETCH_SHORTCUT_ROOT`).
#[test]
fn silent_install_to_scratch_dir() {
    let scratch = Scratch::new("install");
    let inst = scratch.path().join("inst");
    let shortcuts = scratch.path().join("shortcuts");
    let sub = TempSub::new("install");
    let dir_arg = format!("--dir={}", inst.display());

    let out = run_setup(
        &[
            ("HYPERFETCH_REGISTRY_ROOT", Path::new(&sub.name)),
            ("HYPERFETCH_SHORTCUT_ROOT", shortcuts.as_path()),
        ],
        None,
        &[OsStr::new("--silent"), OsStr::new(&dir_arg)],
    );
    assert_installed(&out);

    // Binari + 2 ICO + manifest native host.
    for name in [
        MAIN_EXE,
        HOST_EXE,
        EXT_INSTALLER_EXE,
        UNINSTALLER_EXE,
        "HyperFetch.ico",
        "HyperFetch_ab_v2.ico",
        "HyperFetchHost.json",
    ] {
        assert!(
            inst.join(name).is_file(),
            "berkas hilang setelah install: {name}\n{}",
            diag(&out)
        );
    }

    // Isi payload `extension/**` + ikon extension + zip paket (paritas InstallAndRegisterAll).
    assert!(inst.join("extension").join("manifest.json").is_file());
    for size in [16u32, 32, 48, 128] {
        let png = inst.join("extension").join("icons").join(format!("icon{size}.png"));
        assert!(png.is_file(), "ikon extension hilang: {}", png.display());
    }
    assert!(inst.join("HyperFetchExt.zip").is_file());

    // Shortcut ditulis di root scratch (Desktop/Start Menu test), bukan milik OS.
    assert!(shortcuts.join("Desktop").join("HyperFetch.lnk").is_file());
    let sm = shortcuts.join("Start Menu").join("HyperFetch");
    assert!(sm.join("HyperFetch.lnk").is_file());
    assert!(sm.join("Uninstall HyperFetch.lnk").is_file());

    // Key uninstall hidup di bawah root test dan menunjuk direktori instalasi ini.
    let key_path = format!(
        "Software\\HyperFetchTest\\{}\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\HyperFetch",
        sub.name
    );
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(&key_path, winreg::enums::KEY_READ)
        .expect("key uninstall harus ada di root test");
    let location: String = key.get_value("InstallLocation").expect("InstallLocation");
    assert!(
        same_dir(&location, &inst),
        "InstallLocation harus {inst:?}, dapat {location:?}"
    );
    let uninstall_string: String = key.get_value("UninstallString").expect("UninstallString");
    assert!(
        uninstall_string.starts_with('"') && uninstall_string.ends_with("--uninstall"),
        "UninstallString harus \"<exe>\" --uninstall, dapat {uninstall_string:?}"
    );
}

/// Step 1(b): `config.json` + `downloads.json` yang sudah ada **tidak** berubah byte-nya.
#[test]
fn install_preserves_existing_config() {
    let scratch = Scratch::new("preserve");
    let inst = scratch.path().join("inst");
    std::fs::create_dir_all(&inst).expect("direktori instalasi scratch");

    let config = br#"{"ServerPort":19060,"ThemeMode":"Dark"}"#.to_vec();
    let downloads = br#"[{"Id":"user-queue-marker","DownloadedBytes":42}]"#.to_vec();
    std::fs::write(inst.join("config.json"), &config).unwrap();
    std::fs::write(inst.join("downloads.json"), &downloads).unwrap();

    let shortcuts = scratch.path().join("shortcuts");
    let sub = TempSub::new("preserve");
    let dir_arg = format!("--dir={}", inst.display());
    let out = run_setup(
        &[
            ("HYPERFETCH_REGISTRY_ROOT", Path::new(&sub.name)),
            ("HYPERFETCH_SHORTCUT_ROOT", shortcuts.as_path()),
        ],
        None,
        &[OsStr::new("--silent"), OsStr::new(&dir_arg)],
    );
    assert_installed(&out);

    assert_eq!(
        std::fs::read(inst.join("config.json")).unwrap(),
        config,
        "config.json pengguna tidak boleh berubah"
    );
    assert_eq!(
        std::fs::read(inst.join("downloads.json")).unwrap(),
        downloads,
        "queue pengguna (downloads.json) tidak boleh berubah"
    );
    assert!(inst.join(MAIN_EXE).is_file(), "install tetap harus berjalan");
}

/// Ruling D8: jalur senyap C# tidak menulis autostart, tetapi installer C# punya checkbox
/// "Start with Windows". Port kita memberi jalan eksplisit: `--autostart` menulis
/// `Run\<nama> = "<exe>" --tray`; tanpa flag itu nilainya tidak ditulis. Entri lama yang
/// menunjuk exe ini tetap dipertahankan apa pun flag-nya (diuji di `install_registry`).
#[test]
fn autostart_flag_writes_run_entry() {
    let scratch = Scratch::new("autostart");
    let inst = scratch.path().join("inst");
    std::fs::create_dir_all(&inst).unwrap();
    let shortcuts = scratch.path().join("shortcuts");
    let sub = TempSub::new("autostart");
    let dir_arg = format!("--dir={}", inst.display());
    let env: [(&str, &Path); 2] = [
        ("HYPERFETCH_REGISTRY_ROOT", Path::new(&sub.name)),
        ("HYPERFETCH_SHORTCUT_ROOT", shortcuts.as_path()),
    ];
    let key_path = format!("Software\\HyperFetchTest\\{}\\{}", sub.name, RUN_REG_KEY);
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);

    let out = run_setup(
        &env,
        None,
        &[OsStr::new("--silent"), OsStr::new(&dir_arg)],
    );
    assert_installed(&out);
    let without = hkcu
        .open_subkey_with_flags(&key_path, winreg::enums::KEY_READ)
        .ok()
        .and_then(|k| k.get_value::<String, _>(RUN_VALUE_NAME).ok());
    assert!(
        without.is_none(),
        "tanpa --autostart tidak boleh ada nilai autorun, dapat {without:?}"
    );

    let out = run_setup(
        &env,
        None,
        &[
            OsStr::new("--silent"),
            OsStr::new(&dir_arg),
            OsStr::new("--autostart"),
        ],
    );
    assert_installed(&out);
    let written = hkcu
        .open_subkey_with_flags(&key_path, winreg::enums::KEY_READ)
        .expect("key Run harus ada setelah --autostart")
        .get_value::<String, _>(RUN_VALUE_NAME)
        .expect("nilai autorun harus tertulis dengan --autostart");
    assert!(
        written.ends_with("--tray") && written.starts_with('"'),
        "entri autorun wajib bentuk \"<exe>\" --tray, dapat {written:?}"
    );
}

/// Step 1(c): `--pack-payload <zip>` memaketkan berkas root yang ada + `extension/**`
/// dengan urutan/nama entri persis. Sumber entri = direktori exe (paritas C#), jadi biner
/// disalin ke direktori fixture dengan nama `packer.exe` supaya `setup.exe` tidak ada.
#[test]
fn pack_payload_matches_expected_entries() {
    let scratch = Scratch::new("pack");
    let fixture = scratch.path().join("fixture");
    std::fs::create_dir_all(fixture.join("extension").join("icons")).unwrap();
    std::fs::write(fixture.join("hyperfetch.exe"), b"main-binary").unwrap();
    std::fs::write(fixture.join("hf_host.exe"), b"host-binary").unwrap();
    std::fs::write(fixture.join("HyperFetch.ico"), b"ico").unwrap();
    std::fs::write(fixture.join("extension").join("manifest.json"), b"{}").unwrap();
    std::fs::write(fixture.join("extension").join("icons").join("icon16.png"), b"png").unwrap();
    std::fs::copy(setup_bin(), fixture.join("packer.exe")).expect("salin biner setup");

    let out_zip = fixture.join("payload.zip");
    let out = run_exe(
        &fixture.join("packer.exe"),
        &[],
        Some(&fixture),
        &[
            OsStr::new("--pack-payload"),
            OsStr::new(out_zip.as_os_str()),
        ],
    );
    assert!(out.status.success(), "pack-payload harus keluar 0: {}", diag(&out));

    let bytes = std::fs::read(&out_zip).expect("zip payload harus ada");
    let entries = hyperfetch::install::payload::payload_entries(&bytes).expect("zip harus bisa dibaca");
    assert_eq!(
        entries,
        vec![
            "HyperFetch.exe".to_string(),
            "HyperFetchHost.exe".to_string(),
            "HyperFetch.ico".to_string(),
            "extension/manifest.json".to_string(),
            "extension/icons/icon16.png".to_string(),
        ],
        "daftar entri payload harus persis (setup.exe dilewati karena sumbernya tidak ada)"
    );
}

/// Step 1(f) — KUNCI ANTI-REKURSI (fix-round D1).
///
/// Payload tidak boleh memuat dirinya sendiri. Di direktori build ada DUA kandidat: `setup.exe`
/// (MEMUAT payload installer lewat `build.rs`) dan `hf_extinstaller.exe` (biner kecil TANPA
/// payload). Fixture di bawah menyediakan KEDUANYA dengan nama build-nya, jadi entri mana yang
/// masuk payload ditentukan murni oleh pemetaan `PAYLOAD_ROOT_FILES`.
///
/// Bentuk asersi yang dipilih (bukan ambang ">= 20 MB": biner Rust menautkan lib penuh
/// egui/wgpu secara statis sehingga `hf_extinstaller.exe` sendiri sudah ~20 MB — ambang absolut
/// terlalu rapat dan rapuh):
/// 1. entri `HyperFetch_Extension_Installer.exe` harus ADA;
/// 2. ukurannya harus PERSIS sama dengan `hf_extinstaller.exe` (terbukti berasal dari biner
///    tanpa payload, bukan sekadar "kebetulan kecil");
/// 3. ukurannya harus LEBIH KECIL dari `setup.exe` yang memuat payload.
///
/// Pre-fix (pemetaan lama `setup.exe -> HyperFetch_Extension_Installer.exe`) asersi (2) gagal:
/// `left = <ukuran setup.exe>`, `right = <ukuran hf_extinstaller.exe>`.
#[test]
fn payload_extension_installer_is_not_recursive() {
    let scratch = Scratch::new("antirec");
    let fixture = scratch.path().join("fixture");
    std::fs::create_dir_all(&fixture).unwrap();

    // Kedua kandidat disalin dengan NAMA SUMBER yang diharapkan `PAYLOAD_ROOT_FILES`.
    std::fs::copy(setup_bin(), fixture.join("setup.exe")).expect("salin setup.exe");
    std::fs::copy(extinstaller_bin(), fixture.join("hf_extinstaller.exe"))
        .expect("salin hf_extinstaller.exe");
    std::fs::copy(setup_bin(), fixture.join("packer.exe")).expect("salin biner packer");

    let setup_size = std::fs::metadata(setup_bin()).unwrap().len();
    let ext_size = std::fs::metadata(extinstaller_bin()).unwrap().len();

    let out_zip = fixture.join("payload.zip");
    let out = run_exe(
        &fixture.join("packer.exe"),
        &[],
        Some(&fixture),
        &[OsStr::new("--pack-payload"), OsStr::new(out_zip.as_os_str())],
    );
    assert!(out.status.success(), "pack-payload harus keluar 0: {}", diag(&out));

    let bytes = std::fs::read(&out_zip).expect("zip payload harus ada");
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("zip payload harus valid");
    let mut found: Option<u64> = None;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).unwrap();
        if entry.name() == EXT_INSTALLER_EXE {
            found = Some(entry.size());
        }
    }
    let size = found.unwrap_or_else(|| {
        panic!(
            "entri {EXT_INSTALLER_EXE} harus ada di payload \
             (fixture menyediakan hf_extinstaller.exe)"
        )
    });

    assert_eq!(
        size, ext_size,
        "entri {EXT_INSTALLER_EXE} harus berasal dari hf_extinstaller.exe (tanpa payload), \
         bukan dari setup.exe (yang memuat payload) — kalau tidak, payload memuat dirinya \
         sendiri dan setiap rebuild membesarkan binernya"
    );
    assert!(
        size < setup_size,
        "entri {EXT_INSTALLER_EXE} ({size} byte) harus lebih kecil dari setup.exe \
         ({setup_size} byte) yang memuat payload"
    );
}

/// Step 1(d): `--gen-icon` menulis 2 ICO (byte-identik) + 4 PNG ikon extension.
#[test]
fn gen_icon_writes_two_ico_and_four_png() {
    let scratch = Scratch::new("icon");
    let root = scratch.path().join("iconroot");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::copy(setup_bin(), root.join("setup.exe")).expect("salin biner setup");

    let out = run_exe(&root.join("setup.exe"), &[], None, &[OsStr::new("--gen-icon")]);
    assert!(out.status.success(), "gen-icon harus keluar 0: {}", diag(&out));

    let ico = root.join("HyperFetch.ico");
    let sibling = root.join("HyperFetch_ab_v2.ico");
    assert!(ico.is_file(), "HyperFetch.ico harus ada");
    assert!(sibling.is_file(), "HyperFetch_ab_v2.ico harus ada");
    assert_eq!(
        std::fs::read(&ico).unwrap(),
        std::fs::read(&sibling).unwrap(),
        "kedua ICO harus byte-identik"
    );

    for size in [16u32, 32, 48, 128] {
        let png = root.join("extension").join("icons").join(format!("icon{size}.png"));
        assert!(png.is_file(), "ikon extension hilang: {}", png.display());
        let (w, h) = hyperfetch::gui::capture::read_image_size(&png).expect("PNG harus bisa dibaca");
        assert_eq!((w, h), (size, size), "dimensi {size}px");
    }
}

/// Step 1(e): `--uninstall --silent --dir=<scratch>` menghapus binari tetapi mempertahankan
/// `config.json` + `downloads.json` byte-identik (ruling Tahap D).
#[test]
fn uninstall_keeps_user_files() {
    let scratch = Scratch::new("uninstall");
    let inst = scratch.path().join("inst");
    std::fs::create_dir_all(inst.join("extension")).unwrap();
    for name in [MAIN_EXE, HOST_EXE, EXT_INSTALLER_EXE, UNINSTALLER_EXE] {
        std::fs::write(inst.join(name), b"binary-marker").unwrap();
    }
    std::fs::write(inst.join("extension").join("manifest.json"), b"{}").unwrap();

    let config = br#"{"ServerPort":10014}"#.to_vec();
    let downloads = br#"[{"Id":"keep-me"}]"#.to_vec();
    std::fs::write(inst.join("config.json"), &config).unwrap();
    std::fs::write(inst.join("downloads.json"), &downloads).unwrap();

    // Shortcut test (root scratch) yang harus ikut dibersihkan.
    let shortcuts = scratch.path().join("shortcuts");
    let desk = shortcuts.join("Desktop");
    std::fs::create_dir_all(&desk).unwrap();
    std::fs::write(desk.join("HyperFetch.lnk"), b"lnk").unwrap();

    let sub = TempSub::new("uninstall");
    let dir_arg = format!("--dir={}", inst.display());
    let out = run_setup(
        &[
            ("HYPERFETCH_REGISTRY_ROOT", Path::new(&sub.name)),
            ("HYPERFETCH_SHORTCUT_ROOT", shortcuts.as_path()),
        ],
        None,
        &[
            OsStr::new("--uninstall"),
            OsStr::new("--silent"),
            OsStr::new(&dir_arg),
        ],
    );
    assert!(out.status.success(), "uninstall harus keluar 0: {}", diag(&out));

    for name in [MAIN_EXE, HOST_EXE, EXT_INSTALLER_EXE, UNINSTALLER_EXE] {
        assert!(
            !inst.join(name).exists(),
            "binari harus terhapus oleh uninstall: {name}"
        );
    }
    assert!(!inst.join("extension").exists(), "isi payload harus terhapus");
    assert!(!desk.join("HyperFetch.lnk").exists(), "shortcut test harus terhapus");

    assert_eq!(
        std::fs::read(inst.join("config.json")).unwrap(),
        config,
        "config.json harus tetap byte-identik setelah uninstall"
    );
    assert_eq!(
        std::fs::read(inst.join("downloads.json")).unwrap(),
        downloads,
        "downloads.json harus tetap byte-identik setelah uninstall"
    );
}
