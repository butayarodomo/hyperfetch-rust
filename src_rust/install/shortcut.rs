//! Penulis shortcut `.lnk` via COM `IShellLinkW` + `IPersistFile`.
//! Port dari `src_setup/SetupProgram.cs:112-139` (`CreateShortcut` lewat `WScript.Shell`)
//! dan 205-220 (target/working dir/ikon/deskripsi Desktop + Start Menu).
//!
//! Semua `.lnk` ditulis ke path yang diberikan pemanggil; test memakai direktori scratch
//! (`std::env::temp_dir()`), **tidak pernah** Desktop/Start Menu asli.
//!
//! Paritas properti (C# → di sini):
//! - `TargetPath`       → `IShellLinkW::SetPath`
//! - `WorkingDirectory` → `IShellLinkW::SetWorkingDirectory`
//! - `IconLocation`     → `IShellLinkW::SetIconLocation`, **hanya bila berkas ikon ada**
//!   (C# `if (!string.IsNullOrEmpty(iconPath) && File.Exists(iconPath))`)
//! - `Description`      → `IShellLinkW::SetDescription`, **hanya bila tidak kosong**
//! - `Save`             → `IPersistFile::Save`
//!
//! `CoInitializeEx`/`CoUninitialize` per panggilan (`ComGuard`), jadi fungsi aman dipanggil
//! dari thread mana pun; `RPC_E_CHANGED_MODE` (apartment sudah di-set mode lain) dianggap
//! sukses tanpa memiliki inisialisasi.
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHChangeNotify, SHGetKnownFolderPath, ShellLink, FOLDERID_Desktop,
    FOLDERID_Programs, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SLGP_RAWPATH,
};

/// Deskripsi shortcut aplikasi — persis `SetupProgram.cs:206,216`.
pub const APP_DESC: &str = "HyperFetch Multi-Segment Download Manager";
/// Deskripsi shortcut uninstaller — persis `SetupProgram.cs:219`.
pub const UNINSTALL_DESC: &str = "Uninstall HyperFetch";

/// Ukuran buffer lebar untuk membaca kembali properti `.lnk` (long-path aman).
const WIDE_BUF: usize = 32768;

/// `RPC_E_CHANGED_MODE` (0x80010106): `CoInitializeEx` gagal karena apartment sudah
/// diinisialisasi dengan mode lain — bukan kegagalan pemanggil.
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

/// Penjaga inisialisasi COM: `CoUninitialize` hanya untuk yang benar-benar memiliki.
struct ComGuard {
    owned: bool,
}

impl ComGuard {
    fn init() -> windows::core::Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Ok(ComGuard { owned: true })
        } else if hr.0 == RPC_E_CHANGED_MODE {
            Ok(ComGuard { owned: false })
        } else {
            Err(hr.into())
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.owned {
            unsafe { CoUninitialize() };
        }
    }
}

/// Buat `.lnk` di `lnk` menunjuk `target` dengan `working_dir`, ikon opsional (`icon`),
/// dan `description`. Direktori induk `lnk` dibuat bila belum ada.
///
/// `icon` diabaikan bila `None` **atau** berkasnya tidak ada (paritas C# `File.Exists`).
pub fn create_shortcut(
    lnk: &Path,
    target: &Path,
    working_dir: &Path,
    icon: Option<&Path>,
    description: &str,
) -> windows::core::Result<()> {
    if let Some(parent) = lnk.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let _com = ComGuard::init()?;

    let target_w = wide(target);
    let working_w = wide(working_dir);
    // Ikon opsional: hanya diset bila berkasnya benar-benar ada (paritas C#).
    let icon_w = match icon {
        Some(p) if p.is_file() => Some(wide(p)),
        _ => None,
    };
    let desc_w: Option<Vec<u16>> = if description.is_empty() {
        None
    } else {
        Some(str_wide(description))
    };
    let lnk_w = wide(lnk);

    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(target_w.as_ptr()))?;
        link.SetWorkingDirectory(PCWSTR(working_w.as_ptr()))?;
        if let Some(w) = &icon_w {
            link.SetIconLocation(PCWSTR(w.as_ptr()), 0)?;
        }
        if let Some(w) = &desc_w {
            link.SetDescription(PCWSTR(w.as_ptr()))?;
        }
        let file: IPersistFile = link.cast()?;
        file.Save(PCWSTR(lnk_w.as_ptr()), true)?;
    }
    Ok(())
}

/// Properti `.lnk` yang dibaca kembali lewat COM — dipakai untuk verifikasi/inspeksi.
pub struct ShortcutInfo {
    /// Target (`SetPath`), jalur mentah tanpa ekspansi variabel (`SLGP_RAWPATH`).
    pub target: PathBuf,
    /// Direktori kerja (`SetWorkingDirectory`).
    pub working_dir: PathBuf,
    /// Deskripsi (`SetDescription`).
    pub description: String,
    /// Lokasi ikon (`SetIconLocation`); string kosong bila tidak diset.
    pub icon_location: String,
}

/// Baca kembali properti `.lnk` lewat `IShellLinkW` + `IPersistFile::Load`.
/// Dipakai test untuk membuktikan `.lnk` yang dibuat benar-benar berisi nilai yang diminta.
pub fn read_shortcut(lnk: &Path) -> windows::core::Result<ShortcutInfo> {
    let _com = ComGuard::init()?;
    let lnk_w = wide(lnk);

    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let file: IPersistFile = link.cast()?;
        file.Load(PCWSTR(lnk_w.as_ptr()), STGM_READ)?;

        let mut buf = vec![0u16; WIDE_BUF];
        link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
        let target = PathBuf::from(from_wide(&buf));

        buf.fill(0);
        link.GetWorkingDirectory(&mut buf)?;
        let working_dir = PathBuf::from(from_wide(&buf));

        buf.fill(0);
        link.GetDescription(&mut buf)?;
        let description = from_wide(&buf);

        let mut icon_buf = vec![0u16; WIDE_BUF];
        let mut icon_index: i32 = 0;
        // Ikon opsional: jangan gagalkan pembacaan bila `GetIconLocation` error.
        let icon_location = if link.GetIconLocation(&mut icon_buf, &mut icon_index).is_ok() {
            from_wide(&icon_buf)
        } else {
            String::new()
        };

        Ok(ShortcutInfo {
            target,
            working_dir,
            description,
            icon_location,
        })
    }
}

/// Beri tahu shell agar cache ikon disegarkan — paritas `IconFactory.NotifyShellIconCacheRefresh`
/// (`SHChangeNotify(0x08000000, 0x0000, null, null)`). No-op bila shell mengabaikannya.
pub fn notify_shell_icon_refresh() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// Path shortcut Desktop — `Desktop\HyperFetch.lnk` (paritas `SetupProgram.cs:205`).
pub fn desktop_lnk() -> PathBuf {
    let base =
        known_folder(&FOLDERID_Desktop).or_else(|| env_dir("USERPROFILE").map(|p| p.join("Desktop")));
    match base {
        Some(dir) => dir.join("HyperFetch.lnk"),
        None => PathBuf::from("HyperFetch.lnk"),
    }
}

/// Direktori shortcut Start Menu — `...\Start Menu\Programs\HyperFetch`
/// (paritas `SetupProgram.cs:212`). `HyperFetch.lnk` + `Uninstall HyperFetch.lnk` ditulis ke sini.
pub fn start_menu_dir() -> PathBuf {
    let base = known_folder(&FOLDERID_Programs).or_else(|| {
        env_dir("APPDATA").map(|p| {
            p.join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
        })
    });
    match base {
        Some(dir) => dir.join("HyperFetch"),
        None => PathBuf::from("HyperFetch"),
    }
}

/// Resolusi known folder lewat `SHGetKnownFolderPath` (paritas
/// `Environment.GetFolderPath(...)`), `None` bila gagal.
fn known_folder(rfid: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let raw: PWSTR = SHGetKnownFolderPath(rfid, KF_FLAG_DEFAULT, None).ok()?;
        let text = String::from_utf16_lossy(raw.as_wide());
        CoTaskMemFree(Some(raw.0 as *const core::ffi::c_void));
        if text.is_empty() {
            None
        } else {
            Some(PathBuf::from(text))
        }
    }
}

/// Nilai variabel lingkungan sebagai direktori absolut.
fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// `Path` → buffer UTF-16 bertrailing NUL (`PCWSTR`-siap).
fn wide(path: &Path) -> Vec<u16> {
    let mut v: Vec<u16> = path.as_os_str().encode_wide().collect();
    v.push(0);
    v
}

/// `str` → buffer UTF-16 bertrailing NUL.
fn str_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

/// Buffer UTF-16 bertrailing NUL → `String` (memotong pada NUL pertama).
fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}
