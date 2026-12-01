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
use std::path::{Path, PathBuf};

/// Deskripsi shortcut aplikasi.
pub const APP_DESC: &str = "Hyperfetch Multi-Segment Download Manager";
/// Deskripsi shortcut uninstaller.
pub const UNINSTALL_DESC: &str = "Uninstall Hyperfetch";

/// Properti shortcut yang dibaca kembali — dipakai untuk verifikasi/inspeksi.
pub struct ShortcutInfo {
    /// Target (`SetPath` di Windows / `Exec=` di Linux).
    pub target: PathBuf,
    /// Direktori kerja (`SetWorkingDirectory` di Windows / `Path=` di Linux).
    pub working_dir: PathBuf,
    /// Deskripsi (`SetDescription` di Windows / `Comment=` di Linux).
    pub description: String,
    /// Lokasi ikon (`SetIconLocation` di Windows / `Icon=` di Linux); kosong bila tidak diset.
    pub icon_location: String,
}

#[cfg(windows)]
mod win32 {
    use super::{fs, Path, PathBuf, ShortcutInfo};
    use std::os::windows::ffi::OsStrExt;

    use windows::core::{Interface, PCWSTR, PWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::{
        IShellLinkW, SHChangeNotify, SHGetKnownFolderPath, ShellLink, FOLDERID_Desktop,
        FOLDERID_Programs, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SLGP_RAWPATH,
    };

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

    pub(super) fn create_shortcut(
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

    pub(super) fn read_shortcut(lnk: &Path) -> windows::core::Result<ShortcutInfo> {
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

    pub(super) fn notify_shell_icon_refresh() {
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    }

    pub(super) fn desktop_lnk() -> PathBuf {
        let base = known_folder(&FOLDERID_Desktop)
            .or_else(|| env_dir("USERPROFILE").map(|p| p.join("Desktop")));
        match base {
            Some(dir) => dir.join("Hyperfetch.lnk"),
            None => PathBuf::from("Hyperfetch.lnk"),
        }
    }

    pub(super) fn start_menu_dir() -> PathBuf {
        let base = known_folder(&FOLDERID_Programs).or_else(|| {
            env_dir("APPDATA").map(|p| {
                p.join("Microsoft")
                    .join("Windows")
                    .join("Start Menu")
                    .join("Programs")
            })
        });
        match base {
            Some(dir) => dir.join("Hyperfetch"),
            None => PathBuf::from("Hyperfetch"),
        }
    }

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

    fn env_dir(name: &str) -> Option<PathBuf> {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    }

    fn wide(path: &Path) -> Vec<u16> {
        let mut v: Vec<u16> = path.as_os_str().encode_wide().collect();
        v.push(0);
        v
    }

    fn str_wide(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }
}

/// Buat shortcut di `lnk` menunjuk `target` dengan `working_dir`, ikon opsional (`icon`),
/// dan `description`. Direktori induk `lnk` dibuat bila belum ada.
#[cfg(windows)]
pub fn create_shortcut(
    lnk: &Path,
    target: &Path,
    working_dir: &Path,
    icon: Option<&Path>,
    description: &str,
) -> windows::core::Result<()> {
    win32::create_shortcut(lnk, target, working_dir, icon, description)
}

/// Baca kembali properti `.lnk` lewat `IShellLinkW` + `IPersistFile::Load`.
#[cfg(windows)]
pub fn read_shortcut(lnk: &Path) -> windows::core::Result<ShortcutInfo> {
    win32::read_shortcut(lnk)
}

/// Beri tahu shell agar cache ikon disegarkan.
#[cfg(windows)]
pub fn notify_shell_icon_refresh() {
    win32::notify_shell_icon_refresh();
}

/// Path shortcut Desktop — `Desktop\Hyperfetch.lnk`.
#[cfg(windows)]
pub fn desktop_lnk() -> PathBuf {
    win32::desktop_lnk()
}

/// Direktori shortcut Start Menu — `...\Start Menu\Programs\Hyperfetch`.
#[cfg(windows)]
pub fn start_menu_dir() -> PathBuf {
    win32::start_menu_dir()
}

/// Non-Windows (Linux): tulis Freedesktop `.desktop` entry ke `lnk`.
#[cfg(not(windows))]
pub fn create_shortcut(
    lnk: &Path,
    target: &Path,
    working_dir: &Path,
    icon: Option<&Path>,
    description: &str,
) -> std::io::Result<()> {
    if let Some(parent) = lnk.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let name = lnk
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Hyperfetch".to_string());
    let mut entry = format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec=\"{}\"\nPath={}\nTerminal=false\nCategories=Network;FileTransfer;\n",
        target.display(),
        working_dir.display(),
    );
    if !description.is_empty() {
        entry.push_str(&format!("Comment={description}\n"));
    }
    if let Some(ic) = icon.filter(|p| p.is_file()) {
        entry.push_str(&format!("Icon={}\n", ic.display()));
    }
    fs::write(lnk, entry)
}

/// Non-Windows (Linux): baca kembali Freedesktop `.desktop` entry ke [`ShortcutInfo`].
#[cfg(not(windows))]
pub fn read_shortcut(lnk: &Path) -> std::io::Result<ShortcutInfo> {
    let text = fs::read_to_string(lnk)?;
    let mut target = PathBuf::new();
    let mut working_dir = PathBuf::new();
    let mut description = String::new();
    let mut icon_location = String::new();
    for line in text.lines() {
        if let Some(val) = line.strip_prefix("Exec=") {
            target = PathBuf::from(val.trim().trim_matches('"'));
        } else if let Some(val) = line.strip_prefix("Path=") {
            working_dir = PathBuf::from(val.trim());
        } else if let Some(val) = line.strip_prefix("Comment=") {
            description = val.trim().to_string();
        } else if let Some(val) = line.strip_prefix("Icon=") {
            icon_location = val.trim().to_string();
        }
    }
    Ok(ShortcutInfo {
        target,
        working_dir,
        description,
        icon_location,
    })
}

/// Non-Windows: refresh ikon shell ditangani oleh skrip paket `.deb`.
#[cfg(not(windows))]
pub fn notify_shell_icon_refresh() {}

/// Non-Windows (Linux): `~/Desktop/hyperfetch.desktop`.
#[cfg(not(windows))]
pub fn desktop_lnk() -> PathBuf {
    dirs::desktop_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Desktop")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("hyperfetch.desktop")
}

/// Non-Windows (Linux): `~/.local/share/applications`.
#[cfg(not(windows))]
pub fn start_menu_dir() -> PathBuf {
    dirs::data_local_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("applications")
}
