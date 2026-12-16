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
/// Gecko add-on ID untuk Firefox WebExtension (`browser_specific_settings.gecko.id`).
pub const FIREFOX_EXTENSION_ID: &str = "hyperfetch@hyperfetch.app";
/// Key registry Windows untuk Firefox NativeMessagingHosts.
pub const FIREFOX_REG_KEY: &str = r"Software\Mozilla\NativeMessagingHosts\com.hyperfetch.host";

/// Muat daftar ID ekstensi CRX opsional (32 huruf `a`-`p`) dari berkas sistem/instalasi
/// `crx-extension-id.txt` agar origin ekstensi yang dipaketkan secara lokal ikut di-pin.
pub fn load_extra_crx_extension_ids() -> Vec<String> {
    let mut ids = Vec::new();
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join("crx-extension-id.txt"));
        }
    }
    #[cfg(not(windows))]
    candidates.push(std::path::PathBuf::from(
        "/usr/share/hyperfetch/crx-extension-id.txt",
    ));
    for path in candidates {
        let Ok(raw) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in raw.lines() {
            let id = line.trim();
            if id.len() == 32 && id.bytes().all(|b| matches!(b, b'a'..=b'p')) {
                let s = id.to_string();
                if !ids.contains(&s) {
                    ids.push(s);
                }
            }
        }
    }
    ids
}

#[cfg(not(windows))]
fn append_extra_origins_json(manifest: &str, extra_ids: &[String]) -> String {
    if extra_ids.is_empty() {
        return manifest.to_string();
    }
    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(manifest) else {
        return manifest.to_string();
    };
    if let Some(arr) = val
        .get_mut("allowed_origins")
        .and_then(|v| v.as_array_mut())
    {
        for id in extra_ids {
            let entry = serde_json::Value::String(format!("chrome-extension://{id}/"));
            if !arr.contains(&entry) {
                arr.push(entry);
            }
        }
    }
    serde_json::to_string_pretty(&val)
        .map(|s| format!("{s}\n"))
        .unwrap_or_else(|_| manifest.to_string())
}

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
    let raw = unpacked_dir.to_string_lossy();
    let bytes = raw.as_bytes();
    let is_win_abs = (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || raw.starts_with(r"\\");
    let abs = if is_win_abs {
        unpacked_dir.to_path_buf()
    } else {
        std::path::absolute(unpacked_dir).unwrap_or_else(|_| unpacked_dir.to_path_buf())
    };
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
/// - Path POSIX (`/usr/lib/hyperfetch/hf_host`): mempertahankan separator `/` dengan newline `\n`.
/// - Path Windows (`C:\...`): tiap `\` digandakan (`\\`) dan line ending CRLF.
///
/// `allowed_origins` berisi tepat dua entri: id tetap lalu id turunan path, masing-masing
/// diakhiri `/`.
pub fn host_manifest_json(host_exe: &Path, fixed_id: &str, path_id: &str) -> String {
    let raw = host_exe.to_string_lossy();
    if raw.starts_with('/') {
        let escaped_exe = serde_json::to_string(raw.as_ref())
            .unwrap_or_else(|_| format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\"")));
        return format!(
            "{{\n  \"name\": \"{name}\",\n  \"description\": \"{desc}\",\n  \"path\": {exe},\n  \"type\": \"stdio\",\n  \"allowed_origins\": [\n    \"chrome-extension://{fixed}/\",\n    \"chrome-extension://{pathid}/\"\n  ]\n}}\n",
            name = NATIVE_HOST_NAME,
            desc = "Hyperfetch Native Messaging Host Bridge",
            exe = escaped_exe,
            fixed = fixed_id,
            pathid = path_id,
        );
    }
    let exe = raw.replace('/', "\\");
    let escaped_exe = exe.replace('\\', "\\\\");
    format!(
        "{{\r\n  \"name\": \"{name}\",\r\n  \"description\": \"{desc}\",\r\n  \"path\": \"{exe}\",\r\n  \"type\": \"stdio\",\r\n  \"allowed_origins\": [\r\n    \"chrome-extension://{fixed}/\",\r\n    \"chrome-extension://{pathid}/\"\r\n  ]\r\n}}\r\n",
        name = NATIVE_HOST_NAME,
        desc = "Hyperfetch Native Messaging Host Bridge",
        exe = escaped_exe,
        fixed = fixed_id,
        pathid = path_id,
    )
}

/// Manifest native messaging host untuk Firefox (memakai `allowed_extensions` alih-alih `allowed_origins`).
pub fn firefox_host_manifest_json(host_exe: &Path, gecko_id: &str) -> String {
    let raw = host_exe.to_string_lossy();
    if raw.starts_with('/') {
        let escaped_exe = serde_json::to_string(raw.as_ref())
            .unwrap_or_else(|_| format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\"")));
        return format!(
            "{{\n  \"name\": \"{name}\",\n  \"description\": \"{desc}\",\n  \"path\": {exe},\n  \"type\": \"stdio\",\n  \"allowed_extensions\": [\n    \"{gecko}\"\n  ]\n}}\n",
            name = NATIVE_HOST_NAME,
            desc = "Hyperfetch Native Messaging Host Bridge",
            exe = escaped_exe,
            gecko = gecko_id,
        );
    }
    let exe = raw.replace('/', "\\");
    let escaped_exe = exe.replace('\\', "\\\\");
    format!(
        "{{\r\n  \"name\": \"{name}\",\r\n  \"description\": \"{desc}\",\r\n  \"path\": \"{exe}\",\r\n  \"type\": \"stdio\",\r\n  \"allowed_extensions\": [\r\n    \"{gecko}\"\r\n  ]\r\n}}\r\n",
        name = NATIVE_HOST_NAME,
        desc = "Hyperfetch Native Messaging Host Bridge",
        exe = escaped_exe,
        gecko = gecko_id,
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

/// Windows: daftarkan path manifest `HyperFetchHost.firefox.json` ke HKCU Firefox NativeMessagingHosts.
#[cfg(windows)]
pub fn register_firefox_native_host(
    registry_root: RegistryRoot,
    manifest_path: &str,
) -> std::io::Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key_path = registry_root.key_for(FIREFOX_REG_KEY);
    let (key, _) = hkcu.create_subkey(&key_path)?;
    key.set_value("", &manifest_path.to_string())?;
    Ok(())
}

/// Pembaca untuk test (Windows): path manifest Firefox yang terdaftar di registry.
#[cfg(windows)]
pub fn read_registered_firefox_manifest(root: &RegistryRoot) -> Option<String> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;
    let key_path = root.key_for(FIREFOX_REG_KEY);
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu.open_subkey_with_flags(&key_path, KEY_READ).ok()?;
    key.get_value::<String, _>("").ok()
}

/// Direktori NativeMessagingHosts per-user di Linux (relatif `$XDG_CONFIG_HOME` / `~/.config`).
#[cfg(not(windows))]
pub const LINUX_USER_BROWSER_DIRS: [(&str, &str); 4] = [
    ("Chrome", "google-chrome/NativeMessagingHosts"),
    ("Chromium", "chromium/NativeMessagingHosts"),
    ("Edge", "microsoft-edge/NativeMessagingHosts"),
    ("Brave", "BraveSoftware/Brave-Browser/NativeMessagingHosts"),
];

#[cfg(not(windows))]
fn linux_manifest_dir(root: &RegistryRoot, rel: &str) -> std::path::PathBuf {
    match root {
        RegistryRoot::Production => dirs::config_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join(".config")))
            .unwrap_or_else(|| std::path::PathBuf::from(".config"))
            .join(rel),
        RegistryRoot::Test(sub) => std::env::temp_dir()
            .join("hyperfetch_test_native_hosts")
            .join(sub)
            .join(rel),
    }
}

/// Non-Windows (Linux): tulis `<browser_dir>/com.hyperfetch.host.json` ke keempat browser.
#[cfg(not(windows))]
pub fn register_native_host(registry_root: RegistryRoot, manifest_path: &str) -> std::io::Result<()> {
    let content = std::fs::read(manifest_path)?;
    for (_, rel) in LINUX_USER_BROWSER_DIRS {
        let dir = linux_manifest_dir(&registry_root, rel);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(format!("{NATIVE_HOST_NAME}.json")), &content)?;
    }
    Ok(())
}

/// Pembaca untuk test (Linux): path file manifest terdaftar bila sudah ada di disk.
#[cfg(not(windows))]
pub fn read_registered_manifest(root: &RegistryRoot, browser: &str) -> Option<String> {
    let rel = LINUX_USER_BROWSER_DIRS
        .iter()
        .find(|(b, _)| *b == browser)
        .map(|(_, r)| *r)?;
    let path = linux_manifest_dir(root, rel).join(format!("{NATIVE_HOST_NAME}.json"));
    if path.is_file() {
        Some(path.to_string_lossy().to_string())
    } else {
        None
    }
}

#[cfg(not(windows))]
fn linux_firefox_manifest_dir(root: &RegistryRoot) -> std::path::PathBuf {
    match root {
        RegistryRoot::Production => dirs::home_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join(".mozilla/native-messaging-hosts"),
        RegistryRoot::Test(sub) => std::env::temp_dir()
            .join("hyperfetch_test_native_hosts")
            .join(sub)
            .join("mozilla/native-messaging-hosts"),
    }
}

/// Linux: tulis `~/.mozilla/native-messaging-hosts/com.hyperfetch.host.json` untuk Firefox.
#[cfg(not(windows))]
pub fn register_firefox_native_host(
    registry_root: RegistryRoot,
    manifest_path: &str,
) -> std::io::Result<()> {
    let content = std::fs::read(manifest_path)?;
    let dir = linux_firefox_manifest_dir(&registry_root);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(format!("{NATIVE_HOST_NAME}.json")), &content)?;
    if matches!(registry_root, RegistryRoot::Production) {
        if let Some(home) = dirs::home_dir() {
            let xdg_mozilla = home.join(".config/mozilla");
            if xdg_mozilla.is_dir() {
                let xdg_hosts = xdg_mozilla.join("native-messaging-hosts");
                if std::fs::create_dir_all(&xdg_hosts).is_ok() {
                    let _ = std::fs::write(
                        xdg_hosts.join(format!("{NATIVE_HOST_NAME}.json")),
                        &content,
                    );
                }
            }
        }
    }
    Ok(())
}

/// Pembaca untuk test (Linux): path manifest Firefox bila sudah ada di disk.
#[cfg(not(windows))]
pub fn read_registered_firefox_manifest(root: &RegistryRoot) -> Option<String> {
    let path = linux_firefox_manifest_dir(root).join(format!("{NATIVE_HOST_NAME}.json"));
    if path.is_file() {
        Some(path.to_string_lossy().to_string())
    } else {
        None
    }
}

/// Buat folder `extension`, tulis manifest ke `<base_dir>/HyperFetchHost.json`
/// (UTF-8 **tanpa BOM**, CRLF), daftarkan ke empat key, lalu kembalikan ringkasan
/// (paritas pesan C# `InstallAndRegisterAll` `ExtensionBridge.cs:717-723`).
#[cfg(windows)]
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

    let ff_manifest_path = base_dir.join("HyperFetchHost.firefox.json");
    let ff_manifest = firefox_host_manifest_json(&host_exe, FIREFOX_EXTENSION_ID);
    std::fs::write(&ff_manifest_path, ff_manifest.as_bytes())?;
    register_firefox_native_host(registry_root.clone(), &ff_manifest_path.to_string_lossy())?;

    let chrome_key = registry_root.key_for(BROWSER_KEYS[0].1);
    let ff_key = registry_root.key_for(FIREFOX_REG_KEY);
    Ok(format!(
        "Extension ID: {FIXED_EXTENSION_ID}\r\nFirefox ID: {FIREFOX_EXTENSION_ID}\r\nUnpacked Folder: {}\r\nNative Host Manifest: {}\r\nRegistry: HKCU\\{chrome_key}\r\nFirefox Registry: HKCU\\{ff_key}",
        ext_dir.display(),
        manifest_path.display(),
    ))
}

/// Linux: tulis manifest native host dan daftarkan ke Chrome/Chromium/Edge/Brave.
#[cfg(not(windows))]
pub fn install_and_register_all(
    base_dir: &Path,
    registry_root: RegistryRoot,
) -> std::io::Result<String> {
    let sys_ext = Path::new("/usr/share/hyperfetch/extension");
    let ext_dir = if base_dir == Path::new("/usr/share/hyperfetch")
        || (!base_dir.join("extension").join("manifest.json").is_file()
            && sys_ext.join("manifest.json").is_file())
    {
        sys_ext.to_path_buf()
    } else {
        let d = base_dir.join("extension");
        std::fs::create_dir_all(&d)?;
        d
    };

    let mut host_candidates = vec![base_dir.join("hf_host")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            host_candidates.push(parent.join("hf_host"));
        }
    }
    host_candidates.push(std::path::PathBuf::from("/usr/lib/hyperfetch/hf_host"));
    host_candidates.push(std::path::PathBuf::from("/usr/bin/hf_host"));
    let host_bin = host_candidates
        .into_iter()
        .find(|p| p.is_file())
        .unwrap_or_else(|| Path::new("/usr/lib/hyperfetch/hf_host").to_path_buf());

    let path_id = compute_path_extension_id(&ext_dir);
    let base_manifest = host_manifest_json(&host_bin, FIXED_EXTENSION_ID, &path_id);
    let extra_ids = load_extra_crx_extension_ids();
    let manifest = append_extra_origins_json(&base_manifest, &extra_ids);

    let local_manifest = base_dir.join("HyperFetchHost.json");
    let manifest_path = if std::fs::write(&local_manifest, manifest.as_bytes()).is_ok() {
        local_manifest
    } else {
        let app_dir = crate::storage::StorageManager::base_app_dir();
        std::fs::create_dir_all(&app_dir)?;
        let fallback = app_dir.join("HyperFetchHost.json");
        std::fs::write(&fallback, manifest.as_bytes())?;
        fallback
    };

    register_native_host(registry_root.clone(), &manifest_path.to_string_lossy())?;

    let ff_manifest = firefox_host_manifest_json(&host_bin, FIREFOX_EXTENSION_ID);
    let ff_local = base_dir.join("HyperFetchHost.firefox.json");
    let ff_path = if std::fs::write(&ff_local, ff_manifest.as_bytes()).is_ok() {
        ff_local
    } else {
        let app_dir = crate::storage::StorageManager::base_app_dir();
        std::fs::create_dir_all(&app_dir)?;
        let fallback = app_dir.join("HyperFetchHost.firefox.json");
        std::fs::write(&fallback, ff_manifest.as_bytes())?;
        fallback
    };
    register_firefox_native_host(registry_root.clone(), &ff_path.to_string_lossy())?;

    let chrome_dir = linux_manifest_dir(&registry_root, LINUX_USER_BROWSER_DIRS[0].1);
    Ok(format!(
        "Extension ID: {FIXED_EXTENSION_ID}\nFirefox ID: {FIREFOX_EXTENSION_ID}\nUnpacked Folder: {}\nNative Host Binary: {}\nNative Host Manifest: {}\nRegistered Dir: {}",
        ext_dir.display(),
        host_bin.display(),
        manifest_path.display(),
        chrome_dir.display(),
    ))
}
