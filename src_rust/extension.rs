//! `ExtensionRegistrar` — port `src/ExtensionBridge.cs:636-725`.
//!
//! Tiga bagian, paritas byte-per-byte dengan C#:
//! 1. `compute_path_extension_id`: id extension turunan path (SHA-256 atas path
//!    absolut UTF-16 LE, drive letter di-uppercase, 16 byte pertama → 32 karakter `a`-`p`).
//! 2. `host_manifest_json`: manifest native messaging host (`com.hyperfetch.host`).
//! 3. `register_native_host`: tulis path manifest ke empat key per-user (Chrome/Edge/
//!    Brave/Chromium) sebagai **nilai default**. Di test pakai [`RegistryRoot::Test`]
//!    supaya key produksi tidak pernah tersentuh.
//!
//! Catatan penyimpangan yang disengaja (dicatat di laporan): C# juga menulis ikon extension
//! dan zip paket di `InstallAndRegisterAll`; di sini hanya manifest + key registry yang
//! direplikasi (ikon/zip di luar cakupan Task 8).

use std::path::Path;

use sha2::{Digest, Sha256};

/// Nama native messaging host (paritas `ExtensionRegistrar.NativeHostName`).
pub const NATIVE_HOST_NAME: &str = "com.hyperfetch.host";
/// ID extension tetap `extension/` yang dipaketkan (paritas `FixedExtensionId`).
pub const FIXED_EXTENSION_ID: &str = "ehccogpojikjgjnghicfgamaikkcnkpo";

/// Root registry tempat key native host didaftarkan.
///
/// `Production` memakai key per-user sebenarnya; `Test(sub)` menyisipkan
/// `Software\HyperFetchTest\<sub>\` di depan setiap key supaya test tidak pernah
/// menulis ke key produksi (pola sama seperti `StartupRegistrar`).
#[derive(Clone, Debug)]
pub enum RegistryRoot {
    Production,
    Test(String),
}

impl RegistryRoot {
    /// Key registry lengkap untuk satu key dasar (relatif HKCU).
    pub fn key_for(&self, base: &str) -> String {
        match self {
            RegistryRoot::Production => base.to_string(),
            RegistryRoot::Test(sub) => format!("Software\\HyperFetchTest\\{sub}\\{base}"),
        }
    }
}

/// Key native host per browser — paritas daftar `regPaths` C# (`ExtensionBridge.cs:694-700`).
/// Urutan mengikuti C#: Chrome, Edge, Brave, Chromium.
pub const BROWSER_KEYS: [(&str, &str); 4] = [
    (
        "Chrome",
        r"Software\Google\Chrome\NativeMessagingHosts\com.hyperfetch.host",
    ),
    (
        "Edge",
        r"Software\Microsoft\Edge\NativeMessagingHosts\com.hyperfetch.host",
    ),
    (
        "Brave",
        r"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.hyperfetch.host",
    ),
    (
        "Chromium",
        r"Software\Chromium\NativeMessagingHosts\com.hyperfetch.host",
    ),
];

/// ID extension turunan path (paritas `ComputePathExtensionId`, `ExtensionBridge.cs:641-660`).
///
/// Path dibuat absolut, separator dinormalkan ke `\`, trailing separator dibuang, drive
/// letter di-uppercase, lalu di-encode UTF-16 LE dan di-SHA-256. 16 byte pertama hash
/// menjadi 32 karakter: tiap nibble tinggi lalu rendah dipetakan ke `'a'..'p'`.
pub fn compute_path_extension_id(unpacked_dir: &Path) -> String {
    let abs = std::path::absolute(unpacked_dir).unwrap_or_else(|_| unpacked_dir.to_path_buf());
    let normalized = abs.to_string_lossy().replace('/', "\\");
    let trimmed = normalized.trim_end_matches('\\');
    let mut chars: Vec<char> = trimmed.chars().collect();
    if chars.len() >= 2 && chars[1] == ':' {
        chars[0] = chars[0].to_ascii_uppercase();
    }
    let full: String = chars.into_iter().collect();

    let utf16: Vec<u8> = full.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let hash = Sha256::digest(&utf16);

    let mut id = String::with_capacity(32);
    for b in hash.iter().take(16) {
        id.push((b'a' + ((b >> 4) & 0x0F)) as char);
        id.push((b'a' + (b & 0x0F)) as char);
    }
    id
}

/// Manifest native messaging host (paritas `hostManifest` C# `ExtensionBridge.cs:679-690`).
///
/// `path` berisi path exe dengan tiap `\` digandakan (`\\`) supaya JSON escape benar;
/// `allowed_origins` berisi tepat dua entri: id tetap lalu id turunan path, masing-masing
/// diakhiri `/`. Line ending CRLF.
pub fn host_manifest_json(host_exe: &Path, fixed_id: &str, path_id: &str) -> String {
    let exe = host_exe.to_string_lossy().replace('/', "\\");
    let escaped_exe = exe.replace('\\', "\\\\");
    format!(
        "{{\r\n  \"name\": \"{name}\",\r\n  \"description\": \"{desc}\",\r\n  \"path\": \"{exe}\",\r\n  \"type\": \"stdio\",\r\n  \"allowed_origins\": [\r\n    \"chrome-extension://{fixed}/\",\r\n    \"chrome-extension://{pathid}/\"\r\n  ]\r\n}}\r\n",
        name = NATIVE_HOST_NAME,
        desc = "HyperFetch Native Messaging Host Bridge",
        exe = escaped_exe,
        fixed = fixed_id,
        pathid = path_id,
    )
}

/// Tulis path manifest ke keempat key native host sebagai nilai **default** (nama kosong).
///
/// Paritas `foreach (rp in regPaths) ... key.SetValue("", msgHostJsonPath)` C#.
#[cfg(windows)]
pub fn register_native_host(registry_root: RegistryRoot, manifest_path: &str) -> std::io::Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for (_, base) in BROWSER_KEYS {
        let key_path = registry_root.key_for(base);
        let (key, _) = hkcu.create_subkey(&key_path)?;
        key.set_value("", &manifest_path.to_string())?;
    }
    Ok(())
}

/// Pembaca untuk test: nilai default key native host untuk satu browser.
#[cfg(windows)]
pub fn read_registered_manifest(root: &RegistryRoot, browser: &str) -> Option<String> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;
    let base = BROWSER_KEYS
        .iter()
        .find(|(b, _)| *b == browser)
        .map(|(_, k)| *k)?;
    let key_path = root.key_for(base);
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu.open_subkey_with_flags(&key_path, KEY_READ).ok()?;
    key.get_value::<String, _>("").ok()
}

/// Non-Windows: tidak ada registry native host (port tetap kompilasi lintas platform).
#[cfg(not(windows))]
pub fn register_native_host(_registry_root: RegistryRoot, _manifest_path: &str) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn read_registered_manifest(_root: &RegistryRoot, _browser: &str) -> Option<String> {
    None
}

/// Buat folder `extension`, tulis manifest ke `<base_dir>/HyperFetchHost.json`
/// (UTF-8 **tanpa BOM**, CRLF), daftarkan ke empat key, lalu kembalikan ringkasan
/// (paritas pesan C# `InstallAndRegisterAll` `ExtensionBridge.cs:717-723`).
///
/// Penyimpangan disengaja: ikon extension + zip paket belum direplikasi (di luar Task 8),
/// jadi baris `Zip Package` C# tidak ada di ringkasan.
pub fn install_and_register_all(
    base_dir: &Path,
    registry_root: RegistryRoot,
) -> std::io::Result<String> {
    let ext_dir = base_dir.join("extension");
    std::fs::create_dir_all(&ext_dir)?;

    let path_id = compute_path_extension_id(&ext_dir);
    let host_exe = base_dir.join("HyperFetchHost.exe");
    let manifest_path = base_dir.join("HyperFetchHost.json");
    let manifest = host_manifest_json(&host_exe, FIXED_EXTENSION_ID, &path_id);
    std::fs::write(&manifest_path, manifest.as_bytes())?;

    register_native_host(registry_root.clone(), &manifest_path.to_string_lossy())?;

    let chrome_key = registry_root.key_for(BROWSER_KEYS[0].1);
    Ok(format!(
        "Extension ID: {FIXED_EXTENSION_ID}\r\nUnpacked Folder: {}\r\nNative Host Manifest: {}\r\nRegistry: HKCU\\{chrome_key}",
        ext_dir.display(),
        manifest_path.display(),
    ))
}
