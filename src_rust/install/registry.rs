//! Key registry installer HyperFetch (Tahap D) — port dari `src_setup/SetupProgram.cs`
//! (`ConfigureAutostart` 141-155, `RegisterUninstaller` 157-171, `RunUninstall` 242-307)
//! dan `src/Models.cs` (`HasRunEntry` 184-204, `BuildRunCommand` 127-130).
//!
//! Tiga tanggung jawab, semuanya lewat [`RegistryRoot`] (dipakai ulang dari `extension.rs`):
//! 1. [`register_uninstaller`] — 8 nilai key uninstall per-user (6 REG_SZ + 2 REG_DWORD).
//! 2. [`configure_autostart`]/[`should_keep_autostart`]/[`read_install_location`] — entri
//!    autorun dengan preservasi: upgrade tidak menjatuhkan entri pengguna, nilainya ditulis
//!    ulang ke bentuk `"<exe>" --tray` (paritas `BuildRunCommand`).
//! 3. [`unregister`] + [`remove_native_host_keys`] — hapus subkey uninstall + 4 key native
//!    messaging.
//!
//! RULING (penyimpangan sengaja dari C#): [`unregister`] **hanya** menyentuh registry. Ia
//! TIDAK menghapus direktori instalasi, jadi `config.json`/`downloads.json` (queue pengguna)
//! tetap utuh. C# (`RunUninstall`) menghapus seluruh direktori via `rmdir /s /q`.
//!
//! Semua test memakai `RegistryRoot::Test(...)` supaya key produksi
//! (`HKCU\...\Uninstall\HyperFetch`, `Run\HyperFetch`, 4 key native host) tidak tersentuh.
use crate::extension::RegistryRoot;
use std::path::{Path, PathBuf};

/// Key uninstall per-user — persis `InstallerEngine.UninstallRegKey`
/// (`src_setup/SetupProgram.cs:19`). Di `RegistryRoot::Test` key ini hidup di bawah
/// `Software\HyperFetchTest\<sub>\...`, jadi produksi aman.
pub const UNINSTALL_REG_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\HyperFetch";

/// Nama exe utama di direktori instalasi — dipakai `DisplayIcon` (`<dir>\HyperFetch.exe`).
pub const MAIN_EXE_NAME: &str = "HyperFetch.exe";

#[cfg(windows)]
use crate::extension::BROWSER_KEYS;
#[cfg(windows)]
use crate::storage::{RUN_REG_KEY, RUN_VALUE_NAME};

/// Bentuk string path untuk nilai registry: pemisah selalu `\`.
///
/// `--dir` boleh diberikan dengan pemisah campuran (`C:\...\Local/Programs/HyperFetch`) dan
/// Windows menerimanya untuk operasi berkas, tetapi nilai registry harus satu bentuk: nilai
/// autorun lama memakai `\` sehingga perbandingan literal di `should_keep_autostart` gagal dan
/// entri autorun pengguna ikut terhapus saat upgrade (bug nyata yang ditemukan saat D8).
#[cfg(windows)]
fn win_string(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\")
}

/// Tulis 8 nilai key uninstall (paritas `RegisterUninstaller` C#).
///
/// `DisplayVersion` = `version` (C# hardcode `"1.1.0"`; parameter di sini supaya pemanggil
/// Rust bisa memakai versi paket nyata). `UninstallString` = `"<uninstaller>" --uninstall`
/// (kutip ganda persis C#: `"\"" + uninstallerExe + "\" --uninstall"`). Kind persis:
/// `NoModify`/`NoRepair` REG_DWORD 1, sisanya REG_SZ.
#[cfg(windows)]
pub fn register_uninstaller(
    root: RegistryRoot,
    install_dir: &Path,
    uninstaller: &Path,
    version: &str,
) -> std::io::Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu.create_subkey(root.key_for(UNINSTALL_REG_KEY))?;

    let install_location = win_string(install_dir);
    let display_icon = win_string(&install_dir.join(MAIN_EXE_NAME));
    let uninstall_string = format!("\"{}\" --uninstall", win_string(uninstaller));

    key.set_value("DisplayName", &"Hyperfetch Download Accelerator".to_string())?;
    key.set_value("DisplayVersion", &version.to_string())?;
    key.set_value("Publisher", &"Hyperfetch".to_string())?;
    key.set_value("InstallLocation", &install_location)?;
    key.set_value("DisplayIcon", &display_icon)?;
    key.set_value("UninstallString", &uninstall_string)?;
    key.set_value("NoModify", &1u32)?;
    key.set_value("NoRepair", &1u32)?;
    Ok(())
}

/// Tulis atau hapus entri autorun `Run\HyperFetch` (paritas `ConfigureAutostart` C#).
///
/// `enabled == true` → nilai = `"<exe>" --tray` (`StartupOptions::build_run_command`,
/// persis `BuildRunCommand` C#). `enabled == false` → hapus nilai (`DeleteValue(name, false)`,
/// jadi nilai yang memang tidak ada bukan kegagalan).
#[cfg(windows)]
pub fn configure_autostart(exe: &Path, enabled: bool, root: RegistryRoot) -> std::io::Result<()> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key_path = root.key_for(RUN_REG_KEY);

    if enabled {
        let (key, _) = hkcu.create_subkey(&key_path)?;
        let command = crate::models::StartupOptions::build_run_command(&win_string(exe));
        key.set_value(RUN_VALUE_NAME, &command)?;
    } else if let Ok(key) = hkcu.open_subkey_with_flags(&key_path, KEY_READ | KEY_WRITE) {
        // Paritas `DeleteValue(RunValueName, false)`: `false` = jangan throw bila tidak ada.
        let _ = key.delete_value(RUN_VALUE_NAME);
    }
    Ok(())
}

/// `true` bila entri autorun ada dan memuat path `exe` ini (case-insensitive).
/// Paritas `StartupRegistrar.HasRunEntry` (`src/Models.cs:184-204`) — dipakai install supaya
/// upgrade tidak menjatuhkan autorun yang sudah dimiliki pengguna.
#[cfg(windows)]
pub fn should_keep_autostart(exe: &Path, root: RegistryRoot) -> bool {
    let exe = exe.to_string_lossy();
    if exe.is_empty() {
        return false;
    }
    let Some(key) = open_run_key_read(&root) else {
        return false;
    };
    match key.get_value::<String, _>(RUN_VALUE_NAME) {
        Ok(current) => {
            // Kedua sisi dinormalkan ke satu bentuk (`\`) sebelum dibandingkan: `--dir` boleh
            // memakai pemisah campuran, nilai registry lama memakai `\`.
            let current = current.replace('/', "\\").to_lowercase();
            current.contains(&exe.replace('/', "\\").to_lowercase())
        }
        Err(_) => false,
    }
}

/// Baca `InstallLocation` dari key uninstall (dipakai jalur `--uninstall` untuk menemukan
/// direktori terpasang; paritas `RunUninstall` C# yang menimpakan hint dengan nilai registry).
/// `None` bila key/nilai tidak ada atau kosong.
#[cfg(windows)]
pub fn read_install_location(root: RegistryRoot) -> Option<PathBuf> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu
        .open_subkey_with_flags(root.key_for(UNINSTALL_REG_KEY), KEY_READ)
        .ok()?;
    let loc = key.get_value::<String, _>("InstallLocation").ok()?;
    if loc.is_empty() {
        None
    } else {
        Some(PathBuf::from(loc))
    }
}

/// Hapus subkey uninstall + 4 key native messaging di bawah `root`
/// (paritas `DeleteSubKeyTree(..., false)` C#: key yang tidak ada bukan kegagalan).
///
/// **Tidak** menyentuh berkas pengguna — hanya registry.
#[cfg(windows)]
pub fn unregister(root: RegistryRoot) -> std::io::Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let _ = hkcu.delete_subkey_all(root.key_for(UNINSTALL_REG_KEY));
    remove_native_host_keys(root)?;
    Ok(())
}

/// Hapus kelima key native host (Chrome/Edge/Brave/Chromium + Firefox).
/// Paritas loop `DeleteSubKeyTree(rp, false)` di `RunUninstall` C#.
#[cfg(windows)]
pub fn remove_native_host_keys(root: RegistryRoot) -> std::io::Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for (_, base) in BROWSER_KEYS {
        let _ = hkcu.delete_subkey_all(root.key_for(base));
    }
    let _ = hkcu.delete_subkey_all(root.key_for(crate::extension::FIREFOX_REG_KEY));
    Ok(())
}

/// Buka key `Run` untuk dibaca (paritas `Registry.CurrentUser.OpenSubKey(regKey, false)`).
#[cfg(windows)]
fn open_run_key_read(root: &RegistryRoot) -> Option<winreg::RegKey> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(root.key_for(RUN_REG_KEY), KEY_READ)
        .ok()
}

// --- Non-Windows: tidak ada registry; port tetap kompilasi lintas platform. ---

#[cfg(not(windows))]
pub fn register_uninstaller(
    _root: RegistryRoot,
    _install_dir: &Path,
    _uninstaller: &Path,
    _version: &str,
) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn configure_autostart(_exe: &Path, _enabled: bool, _root: RegistryRoot) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn should_keep_autostart(_exe: &Path, _root: RegistryRoot) -> bool {
    false
}

#[cfg(not(windows))]
pub fn read_install_location(_root: RegistryRoot) -> Option<PathBuf> {
    None
}

#[cfg(not(windows))]
pub fn unregister(_root: RegistryRoot) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn remove_native_host_keys(_root: RegistryRoot) -> std::io::Result<()> {
    Ok(())
}
