//! Tray + menu — paritas `MainForm.InitializeTray` (`src/MainForm.cs:568-595`) dan
//! `ClampTrayText` (`:605-609`), tooltip di `OnUiTimerTick` (`:1103-1110`).
//!
//! Bagian yang diuji headless adalah yang murni: daftar entri menu (label, urutan, id,
//! separator, submenu Speed Limiter), peta id → [`TrayCommand`], dan teks tooltip (termasuk
//! pemotongan 63 karakter). Bagian Win32 ([`start_tray`]/[`set_tooltip`]) hanya wajib
//! kompilasi di sini: ia membuat message-only window + `Shell_NotifyIconW` di thread terpisah
//! dan mengirim perintah lewat channel, sehingga kegagalan tanpa sesi desktop keluar sebagai
//! `Err`, bukan panic.
//!
//! Kenapa Win32 langsung, bukan `tray-icon`: crate itu memasang event handler global yang
//! bertabrakan dengan event loop eframe, dan tidak ada di cache offline. `Shell_NotifyIconW`
//! + `TrackPopupMenu` memberi kontrol penuh dan tidak menambah dependensi baru.

use crate::format::format_speed;

/// Nama yang dipakai bila pemanggil tidak memberi nama aplikasi (C# `ClampTrayText`
/// mengembalikan `"Hyperfetch"` untuk teks kosong).
pub const DEFAULT_APP_NAME: &str = "Hyperfetch";

/// Batas panjang tooltip tray. C#: `text.Length > 63 ? text.Substring(0, 63) : text`
/// (`src/MainForm.cs:608`). Batas 64 karakter berasal dari `NOTIFYICONDATA.szTip`; C# memakai
/// 63 karena `.NET` menghitung terminator — port ini meniru angka C# apa adanya.
pub const TRAY_TOOLTIP_MAX_CHARS: usize = 63;

/// Perintah yang dikirim thread tray ke GUI — paritas persis `_trayMenu.Items`
/// (`src/MainForm.cs:568-595`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrayCommand {
    /// `"Open HyperFetch"` → `RestoreFromTray()` (`:572`).
    OpenDashboard,
    /// `"Add URL Download..."` → `RestoreFromTray()` lalu `ShowAddUrlDialog()` (`:573-577`).
    AddUrl,
    /// `"Pause All Downloads"` → `PauseAll()` (`:578`).
    PauseAll,
    /// Submenu `"Speed Limiter"` → `ApplySpeedLimit(cap)` (`:580-588`); `0` = tanpa batas.
    SetSpeedLimit(u32),
    /// `"Switch Theme (Dark / White)"` → `ApplyThemeMode(IsLightMode ? "Dark" : "Light")`
    /// (`:590-593`).
    ToggleTheme,
    /// `"Exit HyperFetch"` setelah `ToolStripSeparator` (`:594-595`).
    Exit,
}

/// Submenu induk menempati id `4`; tiap preset memakai `101..=106` supaya id item datar dan
/// submenu tidak bertabrakan.
pub const SPEED_MENU_ID: u32 = 4;
/// Id preset pertama di submenu speed.
pub const SPEED_PRESET_ID_BASE: u32 = 101;

/// Preset pembatas kecepatan dari C# (`src/MainForm.cs:581`): `[0,512,1024,2048,5120,10240]`.
pub const SPEED_PRESETS_KBPS: [u32; 6] = [0, 512, 1024, 2048, 5120, 10240];

/// Satu entri menu tray. `Item` bisa diklik; `Submenu` hanya wadah (id-nya bukan perintah);
/// `Separator` menggambar garis pemisah (`ToolStripSeparator`, `:594`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuEntry {
    Item { id: u32, label: String },
    Submenu { id: u32, label: String, items: Vec<(u32, String)> },
    Separator,
}

/// Label preset: `0` → `"Unlimited"`, selebihnya `FormatUtils.FormatSpeedLimitShort`
/// (`src/Models.cs:472-483`, dipakai `:585`).
pub fn preset_label(cap: u32) -> String {
    if cap == 0 {
        "Unlimited".to_string()
    } else {
        crate::format::format_speed_limit_short(cap as i32)
    }
}

/// Daftar menu tray berurutan — dipakai [`start_tray`] membangun popup menu dan diuji
/// headless terhadap C#. Urutan/label/id **jangan** diubah: id kembali dari `TrackPopupMenu`.
pub fn menu_entries() -> Vec<MenuEntry> {
    let presets = SPEED_PRESETS_KBPS
        .iter()
        .enumerate()
        .map(|(index, cap)| (SPEED_PRESET_ID_BASE + index as u32, preset_label(*cap)))
        .collect();
    vec![
        MenuEntry::Item {
            id: 1,
            label: "Open Hyperfetch".to_string(),
        },
        MenuEntry::Item {
            id: 2,
            label: "Add URL Download...".to_string(),
        },
        MenuEntry::Item {
            id: 3,
            label: "Pause All Downloads".to_string(),
        },
        MenuEntry::Submenu {
            id: SPEED_MENU_ID,
            label: "Speed Limiter".to_string(),
            items: presets,
        },
        MenuEntry::Item {
            id: 5,
            label: "Switch Theme (Dark / White)".to_string(),
        },
        MenuEntry::Separator,
        MenuEntry::Item {
            id: 6,
            label: "Exit Hyperfetch".to_string(),
        },
    ]
}

/// Peta id menu → perintah. `None` untuk id tak dikenal, id submenu induk, atau saat
/// `TrackPopupMenu` mengembalikan 0 (menu dibatalkan).
pub fn command_for_id(id: u32) -> Option<TrayCommand> {
    match id {
        1 => Some(TrayCommand::OpenDashboard),
        2 => Some(TrayCommand::AddUrl),
        3 => Some(TrayCommand::PauseAll),
        5 => Some(TrayCommand::ToggleTheme),
        6 => Some(TrayCommand::Exit),
        id if id >= SPEED_PRESET_ID_BASE
            && (id as usize - SPEED_PRESET_ID_BASE as usize) < SPEED_PRESETS_KBPS.len() =>
        {
            Some(TrayCommand::SetSpeedLimit(
                SPEED_PRESETS_KBPS[(id - SPEED_PRESET_ID_BASE) as usize],
            ))
        }
        _ => None,
    }
}

/// `ClampTrayText` C# (`src/MainForm.cs:605-609`): teks kosong → `"HyperFetch"`, selebihnya
/// dipotong ke [`TRAY_TOOLTIP_MAX_CHARS`] karakter.
///
/// Bedanya: C# memotong berdasarkan `string.Length` (unit kode UTF-16) sedangkan port ini
/// memotong per `char` (scalar Unicode), supaya tidak pernah memutus pasangan surrogate.
pub fn clamp_tray_text(text: &str) -> String {
    if text.is_empty() {
        return DEFAULT_APP_NAME.to_string();
    }
    text.chars().take(TRAY_TOOLTIP_MAX_CHARS).collect()
}

fn app_name_or_default(app_name: &str) -> &str {
    if app_name.trim().is_empty() {
        DEFAULT_APP_NAME
    } else {
        app_name
    }
}

/// Tooltip ringkas: `"<app>: N active"` bila ada unduhan berjalan, selain itu
/// `"<app> - Ready"`. Bentuk teksnya mengikuti C# (`src/MainForm.cs:1105-1107`) tanpa laju
/// dan port karena signature ini tidak membawanya; versi lengkap ada di
/// [`tooltip_text_detailed`]. Hasil selalu ≤ [`TRAY_TOOLTIP_MAX_CHARS`] karakter.
pub fn tooltip_text(app_name: &str, active: usize) -> String {
    let name = app_name_or_default(app_name);
    let text = if active > 0 {
        format!("{name}: {active} active")
    } else {
        format!("{name} - Ready")
    };
    clamp_tray_text(&text)
}

/// Tooltip lengkap persis C# (`src/MainForm.cs:1105-1107`):
/// `"HyperFetch: 2 active (1.43 MB/s)"` atau `"HyperFetch - Ready (port 10014)"`.
pub fn tooltip_text_detailed(
    app_name: &str,
    active: usize,
    total_speed_bps: f64,
    port: i32,
) -> String {
    let name = app_name_or_default(app_name);
    let text = if active > 0 {
        format!("{name}: {active} active ({})", format_speed(total_speed_bps))
    } else {
        format!("{name} - Ready (port {port})")
    };
    clamp_tray_text(&text)
}

// ---------------------------------------------------------------------------------------
// Win32: message-only window + Shell_NotifyIconW di thread terpisah.
// ---------------------------------------------------------------------------------------

/// Jalankan tray di thread sendiri dan kembalikan receiver perintah.
///
/// `icon_rgba` adalah buffer RGBA kuadrat (mis. `gui::icon::app_icon_rgba(16)`, 16*16*4 byte).
/// `port` dipakai tooltip awal: `"HyperFetch - Ready (port <port>)"` (`MainForm.cs:596`,
/// di-clamp [`clamp_tray_text`]).
///
/// Fungsi ini **tidak** panic pada lingkungan tanpa sesi desktop: kegagalan
/// `Shell_NotifyIconW(NIM_ADD)`, `RegisterClassW`, `CreateWindowExW`, atau pembuatan ikon
/// dipulangkan sebagai `Err` dengan pesan yang menyebut langkah yang gagal. Thread tray
/// berhenti sendiri setelah melaporkan error, jadi pemanggil cukup memperlakukan `Err` sebagai
/// "tray tidak tersedia, lanjut tanpa tray".
#[cfg(windows)]
pub fn start_tray(
    icon_rgba: Vec<u8>,
    port: i32,
) -> std::io::Result<std::sync::mpsc::Receiver<TrayCommand>> {
    use std::sync::mpsc;

    win32::stop_tray();

    let (command_tx, command_rx) = mpsc::channel::<TrayCommand>();
    let (ready_tx, ready_rx) = mpsc::channel::<std::io::Result<()>>();

    let handle = std::thread::Builder::new()
        .name("hyperfetch-tray".to_string())
        .spawn(move || {
            if let Err(err) = unsafe { tray_thread_main(icon_rgba, port, command_tx, &ready_tx) } {
                // Kalau pendaftaran sudah sukses, receiver `ready_rx` sudah dibuang pemanggil
                // dan `send` ini gagal dengan tenang (tidak panic).
                let _ = ready_tx.send(Err(err));
            }
        })?;

    match ready_rx.recv() {
        Ok(Ok(())) => {
            win32::set_thread_handle(handle);
            Ok(command_rx)
        }
        Ok(Err(err)) => {
            let _ = handle.join();
            Err(err)
        }
        Err(_) => {
            let _ = handle.join();
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "tray: thread berhenti sebelum ikon terdaftar",
            ))
        }
    }
}

/// Daftarkan `egui::Context` supaya klik tray langsung membangunkan loop GUI (`Visible(false)`).
#[cfg(windows)]
pub fn set_tray_wakeup(ctx: egui::Context) {
    win32::set_wakeup_context(ctx);
}

/// Hentikan thread tray secara bersih dan hapus ikon tray sebelum proses keluar.
#[cfg(windows)]
pub fn stop_tray() {
    win32::stop_tray();
}

/// Minta instance HyperFetch yang sedang berjalan membuka kembali dashboard lewat jendela tray.
#[cfg(windows)]
pub fn request_show_dashboard() -> bool {
    win32::request_show_dashboard()
}

/// Ukuran sisi ikon tray yang disarankan (>= 32 px agar tajam di layar HiDPI).
#[cfg(windows)]
pub fn preferred_tray_icon_size() -> u32 {
    win32::preferred_tray_icon_size()
}

/// Perbarui tooltip ikon tray (dipanggil root GUI tiap 400 ms, paritas
/// `OnUiTimerTick` `MainForm.cs:1103-1110`). Gagal dengan tenang bila tray tidak aktif.
#[cfg(windows)]
pub fn set_tooltip(text: &str) -> std::io::Result<()> {
    win32::set_tooltip(text)
}

/// Tray di Linux via StatusNotifierItem (`ksni`); fallback `Err` jika sesi desktop / watcher
/// tidak tersedia (headless / CI / DE tanpa SNI).
#[cfg(target_os = "linux")]
pub fn start_tray(
    icon_rgba: Vec<u8>,
    port: i32,
) -> std::io::Result<std::sync::mpsc::Receiver<TrayCommand>> {
    linux_tray::start_tray(icon_rgba, port)
}

#[cfg(target_os = "linux")]
pub fn set_tray_wakeup(ctx: egui::Context) {
    linux_tray::set_wakeup_context(ctx);
}

#[cfg(target_os = "linux")]
pub fn stop_tray() {
    linux_tray::stop_tray();
}

#[cfg(target_os = "linux")]
pub fn request_show_dashboard() -> bool {
    false
}

#[cfg(target_os = "linux")]
pub fn preferred_tray_icon_size() -> u32 {
    32
}

#[cfg(target_os = "linux")]
pub fn set_tooltip(text: &str) -> std::io::Result<()> {
    linux_tray::set_tooltip(text)
}

/// Tray hanya ada di Windows/Linux; di platform lain pemanggil mendapat `Err` yang jelas.
#[cfg(all(not(windows), not(target_os = "linux")))]
pub fn start_tray(
    _icon_rgba: Vec<u8>,
    _port: i32,
) -> std::io::Result<std::sync::mpsc::Receiver<TrayCommand>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "tray hanya tersedia di Windows/Linux",
    ))
}

#[cfg(all(not(windows), not(target_os = "linux")))]
pub fn set_tray_wakeup(_ctx: egui::Context) {}

#[cfg(all(not(windows), not(target_os = "linux")))]
pub fn stop_tray() {}

#[cfg(all(not(windows), not(target_os = "linux")))]
pub fn request_show_dashboard() -> bool {
    false
}

#[cfg(all(not(windows), not(target_os = "linux")))]
pub fn preferred_tray_icon_size() -> u32 {
    32
}

#[cfg(all(not(windows), not(target_os = "linux")))]
pub fn set_tooltip(_text: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "tray hanya tersedia di Windows/Linux",
    ))
}

#[cfg(target_os = "linux")]
mod linux_tray {
    use super::{
        command_for_id, menu_entries, tooltip_text_detailed, MenuEntry, TrayCommand,
        DEFAULT_APP_NAME,
    };
    use std::io;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::Mutex;

    use ksni::blocking::{Handle, TrayMethods};

    static TRAY_WAKE_CTX: Mutex<Option<egui::Context>> = Mutex::new(None);
    static TRAY_HANDLE: Mutex<Option<Handle<HyperFetchTray>>> = Mutex::new(None);

    #[derive(Clone)]
    struct HyperFetchTray {
        icon: ksni::Icon,
        tooltip: String,
        tx: Sender<TrayCommand>,
    }

    impl HyperFetchTray {
        fn send_cmd(&self, cmd: TrayCommand) {
            let _ = self.tx.send(cmd);
            if let Ok(guard) = TRAY_WAKE_CTX.lock() {
                if let Some(ctx) = guard.as_ref() {
                    ctx.request_repaint();
                }
            }
        }
    }

    impl ksni::Tray for HyperFetchTray {
        fn id(&self) -> String {
            "hyperfetch".to_string()
        }

        fn title(&self) -> String {
            DEFAULT_APP_NAME.to_string()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            vec![self.icon.clone()]
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: self.tooltip.clone(),
                ..Default::default()
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            self.send_cmd(TrayCommand::OpenDashboard);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::{StandardItem, SubMenu};
            let mut items = Vec::new();
            for entry in menu_entries() {
                match entry {
                    MenuEntry::Item { id, label } => {
                        if let Some(cmd) = command_for_id(id) {
                            items.push(
                                StandardItem {
                                    label,
                                    activate: Box::new(move |tray: &mut Self| tray.send_cmd(cmd)),
                                    ..Default::default()
                                }
                                .into(),
                            );
                        }
                    }
                    MenuEntry::Submenu { label, items: sub, .. } => {
                        let sub_items = sub
                            .into_iter()
                            .filter_map(|(id, text)| {
                                command_for_id(id).map(|cmd| {
                                    StandardItem {
                                        label: text,
                                        activate: Box::new(move |tray: &mut Self| {
                                            tray.send_cmd(cmd);
                                        }),
                                        ..Default::default()
                                    }
                                    .into()
                                })
                            })
                            .collect();
                        items.push(
                            SubMenu {
                                label,
                                submenu: sub_items,
                                ..Default::default()
                            }
                            .into(),
                        );
                    }
                    MenuEntry::Separator => {
                        items.push(ksni::MenuItem::Separator);
                    }
                }
            }
            items
        }
    }

    fn rgba_to_argb_icon(rgba: &[u8]) -> io::Result<ksni::Icon> {
        if rgba.is_empty() || rgba.len() % 4 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("tray: buffer ikon RGBA tidak valid ({} byte)", rgba.len()),
            ));
        }
        let pixels = rgba.len() / 4;
        let side = (pixels as f64).sqrt().round() as i32;
        if side <= 0 || (side as usize) * (side as usize) != pixels {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("tray: ikon {pixels} piksel bukan persegi"),
            ));
        }
        let mut data = rgba.to_vec();
        for px in data.chunks_exact_mut(4) {
            px.rotate_right(1);
        }
        Ok(ksni::Icon {
            width: side,
            height: side,
            data,
        })
    }

    fn has_session_dbus() -> bool {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty()) {
            return true;
        }
        if let Some(rt) = std::env::var_os("XDG_RUNTIME_DIR") {
            return std::path::Path::new(&rt).join("bus").exists();
        }
        false
    }

    pub(super) fn start_tray(
        icon_rgba: Vec<u8>,
        port: i32,
    ) -> io::Result<Receiver<TrayCommand>> {
        if !has_session_dbus() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "tray: tidak ada D-Bus session bus",
            ));
        }
        stop_tray();
        let icon = rgba_to_argb_icon(&icon_rgba)?;
        let (tx, rx) = mpsc::channel();
        let tray = HyperFetchTray {
            icon,
            tooltip: tooltip_text_detailed(DEFAULT_APP_NAME, 0, 0.0, port),
            tx,
        };
        let handle = tray
            .spawn()
            .map_err(|err| io::Error::other(format!("tray: StatusNotifierItem gagal: {err}")))?;
        if let Ok(mut guard) = TRAY_HANDLE.lock() {
            *guard = Some(handle);
        }
        Ok(rx)
    }

    pub(super) fn set_wakeup_context(ctx: egui::Context) {
        if let Ok(mut guard) = TRAY_WAKE_CTX.lock() {
            *guard = Some(ctx);
        }
    }

    pub(super) fn stop_tray() {
        if let Ok(mut guard) = TRAY_WAKE_CTX.lock() {
            *guard = None;
        }
        let handle = TRAY_HANDLE.lock().ok().and_then(|mut g| g.take());
        if let Some(handle) = handle {
            handle.shutdown().wait();
        }
    }

    pub(super) fn set_tooltip(text: &str) -> io::Result<()> {
        let guard = TRAY_HANDLE
            .lock()
            .map_err(|_| io::Error::other("tray: mutex poisoned"))?;
        let Some(handle) = guard.as_ref() else {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "tray: ikon belum terdaftar",
            ));
        };
        let tip = text.to_string();
        if handle.update(move |tray| tray.tooltip = tip).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "tray: service sudah berhenti",
            ));
        }
        Ok(())
    }
}

#[cfg(windows)]
mod win32 {
    use super::{
        command_for_id, menu_entries, tooltip_text_detailed, MenuEntry, TrayCommand,
        DEFAULT_APP_NAME,
    };
    use std::ffi::c_void;
    use std::io;
    use std::mem::size_of;
    use std::ptr::{copy_nonoverlapping, null_mut};
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
    use std::sync::mpsc::Sender;
    use std::thread::JoinHandle;

    use windows::core::{Error as WinError, PCWSTR};
    use windows::Win32::Foundation::{
        GetLastError, ERROR_CLASS_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
        WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, HDC,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos,
        GetMessageW, GetSystemMetrics, PostMessageW, PostQuitMessage, RegisterClassW,
        RegisterWindowMessageW, SetForegroundWindow, TrackPopupMenu, TranslateMessage, HICON,
        HMENU, ICONINFO, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, SM_CXSMICON, TPM_LEFTALIGN,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY,
        WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    /// Id ikon di `NOTIFYICONDATAW.uID` — bebas, yang penting unik per window.
    const TRAY_ICON_ID: u32 = 1;
    /// Pesan callback tray: `WM_APP + 1`.
    const WM_TRAYICON: u32 = WM_APP + 1;
    /// Pesan dari instance kedua untuk memulihkan dashboard.
    const WM_TRAY_SHOW_DASHBOARD: u32 = WM_APP + 2;
    const TRAY_WINDOW_CLASS: &str = "HyperFetchTrayWindow";
    const TRAY_WINDOW_NAME: &str = "HyperFetch Tray";

    /// Satu tray per proses; `wndproc` tidak punya konteks lain untuk mengirim perintah.
    static TRAY_SENDER: std::sync::Mutex<Option<Sender<TrayCommand>>> = std::sync::Mutex::new(None);

    /// HWND tersembunyi milik thread tray, dipakai [`set_tooltip`] & [`stop_tray`].
    static TRAY_HWND: std::sync::Mutex<Option<isize>> = std::sync::Mutex::new(None);

    /// Konteks egui untuk membangunkan loop UI saat user klik tray sementara window tersembunyi.
    static TRAY_WAKE_CTX: std::sync::Mutex<Option<egui::Context>> = std::sync::Mutex::new(None);

    /// Handle thread tray agar `stop_tray` bisa menunggu `NIM_DELETE` selesai saat exit.
    static TRAY_THREAD: std::sync::Mutex<Option<JoinHandle<()>>> = std::sync::Mutex::new(None);

    /// Handle `HICON` aktif + pesan broadcast Explorer restart + tooltip terakhir.
    static TRAY_HICON: AtomicIsize = AtomicIsize::new(0);
    static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
    static LAST_TOOLTIP: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

    pub(super) fn set_thread_handle(handle: JoinHandle<()>) {
        if let Ok(mut guard) = TRAY_THREAD.lock() {
            *guard = Some(handle);
        }
    }

    pub(super) fn set_wakeup_context(ctx: egui::Context) {
        if let Ok(mut guard) = TRAY_WAKE_CTX.lock() {
            *guard = Some(ctx);
        }
    }

    pub(super) fn preferred_tray_icon_size() -> u32 {
        let sm = unsafe { GetSystemMetrics(SM_CXSMICON) };
        (sm.max(32)) as u32
    }

    pub(super) fn stop_tray() {
        let hwnd = TRAY_HWND.lock().ok().and_then(|mut guard| guard.take());
        if let Some(raw) = hwnd {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut c_void)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        if let Ok(mut guard) = TRAY_WAKE_CTX.lock() {
            *guard = None;
        }
        let handle = TRAY_THREAD.lock().ok().and_then(|mut guard| guard.take());
        if let Some(handle) = handle {
            if handle.thread().id() != std::thread::current().id() {
                let _ = handle.join();
            }
        }
    }

    pub(super) fn request_show_dashboard() -> bool {
        let class_name = utf16(TRAY_WINDOW_CLASS);
        let window_name = utf16(TRAY_WINDOW_NAME);
        unsafe {
            let Ok(hwnd) = FindWindowW(
                PCWSTR(class_name.as_ptr()),
                PCWSTR(window_name.as_ptr()),
            ) else {
                return false;
            };
            if hwnd.is_invalid() {
                return false;
            }
            PostMessageW(Some(hwnd), WM_TRAY_SHOW_DASHBOARD, WPARAM(0), LPARAM(0)).is_ok()
        }
    }

    fn utf16(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error(context: &str) -> io::Error {
        let code = unsafe { GetLastError() };
        io::Error::new(
            io::ErrorKind::Other,
            format!("tray: {context} gagal (Win32 error {})", code.0),
        )
    }

    fn api_error(context: &str, err: WinError) -> io::Error {
        io::Error::new(io::ErrorKind::Other, format!("tray: {context} gagal: {err}"))
    }

    /// Sisi ikon dari panjang buffer RGBA. Buffer non-kuadrat/tidak habis dibagi 4 ditolak
    /// supaya tidak membaca keluar batas saat `CreateDIBSection`.
    fn icon_side(bytes: usize) -> io::Result<u32> {
        if bytes == 0 || bytes % 4 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("tray: buffer ikon RGBA tidak valid ({bytes} byte)"),
            ));
        }
        let pixels = bytes / 4;
        let pixels = (side as usize) * (side as usize);
        let side = (pixels as f64).sqrt().round() as u32;
        if (side as usize) * (side as usize) != pixels {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("tray: ikon {pixels} piksel bukan persegi"),
            ));
        }
        Ok(side)
    }

    struct OwnedBitmap(HBITMAP);
    impl Drop for OwnedBitmap {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = DeleteObject(self.0.into());
                }
            }
        }
    }

    struct OwnedIcon(HICON);
    impl Drop for OwnedIcon {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = DestroyIcon(self.0);
                }
            }
        }
    }

    struct OwnedMenu(HMENU);
    impl Drop for OwnedMenu {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = DestroyMenu(self.0);
                }
            }
        }
    }

    struct OwnedWindow(HWND);
    impl Drop for OwnedWindow {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
    }

    /// RGBA → HICON lewat DIB 32bpp dengan guard RAII `OwnedBitmap` (anti GDI leak).
    unsafe fn create_icon(rgba: &[u8], side: u32) -> io::Result<OwnedIcon> {
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = side as i32;
        info.bmiHeader.biHeight = -(side as i32);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;

        let mut bits: *mut c_void = null_mut();
        let color = OwnedBitmap(
            CreateDIBSection(
                Some(HDC::default()),
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                Some(HANDLE::default()),
                0,
            )
            .map_err(|err| api_error("CreateDIBSection", err))?,
        );
        if bits.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                "tray: CreateDIBSection tidak memberi pointer piksel",
            ));
        }

        let pixels = (side as usize) * (side as usize);
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, pixels * 4);
        for index in 0..pixels {
            let src = index * 4;
            let (r, g, b, a) = (
                rgba[src] as u32,
                rgba[src + 1] as u32,
                rgba[src + 2] as u32,
                rgba[src + 3] as u32,
            );
            let premultiply = |channel: u32| ((channel * a + 127) / 255) as u8;
            dst[src] = premultiply(b);
            dst[src + 1] = premultiply(g);
            dst[src + 2] = premultiply(r);
            dst[src + 3] = a as u8;
        }

        let stride_bytes = ((side as usize + 15) / 16) * 2;
        let zero_mask = vec![0u8; stride_bytes * (side as usize)];
        let mask = OwnedBitmap(CreateBitmap(
            side as i32,
            side as i32,
            1,
            1,
            Some(zero_mask.as_ptr() as *const c_void),
        ));
        if mask.0.is_invalid() {
            return Err(last_error("CreateBitmap(mask)"));
        }

        let icon_info = ICONINFO {
            fIcon: windows::core::BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask.0,
            hbmColor: color.0,
        };
        let icon = CreateIconIndirect(&icon_info).map_err(|err| api_error("CreateIconIndirect", err))?;
        Ok(OwnedIcon(icon))
    }

    pub(super) fn set_tooltip(text: &str) -> io::Result<()> {
        let hwnd = TRAY_HWND
            .lock()
            .ok()
            .and_then(|guard| *guard)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "tray: ikon belum terdaftar"))?;

        if let Ok(mut guard) = LAST_TOOLTIP.lock() {
            *guard = Some(text.to_string());
        }

        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: HWND(hwnd as *mut c_void),
            uID: TRAY_ICON_ID,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        let tip = utf16(text);
        let tip_len = tip.len().min(data.szTip.len());
        // `utf16` selalu menyertakan terminator; `copy_nonoverlapping` aman karena
        // `tip_len <= szTip.len()`, dan `NOTIFYICONDATAW` di-zero-init (bila terpotong,
        // elemen terakhir tetap 0).
        unsafe {
            copy_nonoverlapping(tip.as_ptr(), data.szTip.as_mut_ptr(), tip_len);
            if !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
                return Err(last_error("Shell_NotifyIconW(NIM_MODIFY)"));
            }
        }
        Ok(())
    }

    unsafe fn re_add_tray_icon(hwnd: HWND) {
        let raw_icon = TRAY_HICON.load(Ordering::Acquire);
        if raw_icon == 0 {
            return;
        }
        let tip_text = LAST_TOOLTIP
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
            .unwrap_or_else(|| DEFAULT_APP_NAME.to_string());
        let tip = utf16(&tip_text);
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: HICON(raw_icon as *mut c_void),
            ..Default::default()
        };
        let tip_len = tip.len().min(data.szTip.len());
        copy_nonoverlapping(tip.as_ptr(), data.szTip.as_mut_ptr(), tip_len);
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }

    fn send_command(command: TrayCommand) {
        if let Ok(guard) = TRAY_SENDER.lock() {
            if let Some(tx) = guard.as_ref() {
                // Channel putus berarti GUI sudah keluar: abaikan, jangan panic di wndproc.
                let _ = tx.send(command);
            }
        }
        if let Ok(guard) = TRAY_WAKE_CTX.lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.request_repaint();
            }
        }
    }

    /// Tambahkan entri menu (rekursif untuk submenu) — satu sumber dengan [`menu_entries`].
    unsafe fn append_entries(menu: HMENU, entries: &[MenuEntry]) {
        for entry in entries {
            match entry {
                MenuEntry::Item { id, label } => {
                    let wide = utf16(label);
                    let _ = AppendMenuW(menu, MF_STRING, *id as usize, PCWSTR(wide.as_ptr()));
                }
                MenuEntry::Separator => {
                    // `AppendMenuW` menyalin string, jadi buffer wide boleh dibuang.
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                }
                MenuEntry::Submenu { label, items, .. } => {
                    let Ok(submenu) = CreatePopupMenu() else {
                        continue;
                    };
                    for (id, text) in items {
                        let wide = utf16(text);
                        let _ = AppendMenuW(submenu, MF_STRING, *id as usize, PCWSTR(wide.as_ptr()));
                    }
                    let wide = utf16(label);
                    // Id submenu induk tidak pernah kembali dari `TrackPopupMenu`.
                    let _ = AppendMenuW(
                        menu,
                        MF_POPUP,
                        submenu.0 as usize,
                        PCWSTR(wide.as_ptr()),
                    );
                }
            }
        }
    }

    unsafe fn show_menu(hwnd: HWND) {
        let menu = match CreatePopupMenu() {
            Ok(menu) => OwnedMenu(menu),
            Err(_) => return,
        };
        append_entries(menu.0, &menu_entries());

        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(hwnd);

        let selected = TrackPopupMenu(
            menu.0,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN,
            point.x,
            point.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), 0, WPARAM(0), LPARAM(0));

        if let Some(command) = command_for_id(selected.0 as u32) {
            send_command(command);
        }
    }

    unsafe extern "system" fn wndproc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let taskbar_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
        if taskbar_msg != 0 && message == taskbar_msg {
            re_add_tray_icon(hwnd);
            return LRESULT(0);
        }

        match message {
            WM_TRAYICON => {
                let event = (lparam.0 as u32) & 0xFFFF;
                match event {
                    // Klik kiri atau double-click tray = buka kembali & fokus dashboard.
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => send_command(TrayCommand::OpenDashboard),
                    WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_TRAY_SHOW_DASHBOARD => {
                send_command(TrayCommand::OpenDashboard);
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }

    pub(super) unsafe fn tray_thread_main(
        icon_rgba: Vec<u8>,
        port: i32,
        command_tx: Sender<TrayCommand>,
        ready: &Sender<io::Result<()>>,
    ) -> io::Result<()> {
        let side = icon_side(icon_rgba.len())?;
        let instance = GetModuleHandleW(None).map_err(|err| api_error("GetModuleHandleW", err))?;
        let class_name = utf16(TRAY_WINDOW_CLASS);
        let window_name = utf16(TRAY_WINDOW_NAME);

        let taskbar_msg_name = utf16("TaskbarCreated");
        TASKBAR_CREATED_MSG.store(
            RegisterWindowMessageW(PCWSTR(taskbar_msg_name.as_ptr())),
            Ordering::Relaxed,
        );

        let window_class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: HINSTANCE(instance.0),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        if RegisterClassW(&window_class) == 0 {
            let code = GetLastError();
            if code != ERROR_CLASS_ALREADY_EXISTS {
                return Err(io::Error::new(
                    io::ErrorKind::Other,
                    format!("tray: RegisterClassW gagal (Win32 error {})", code.0),
                ));
            }
        }

        // Jendela tool top-level tersembunyi (tanpa WS_VISIBLE): tidak muncul di taskbar/Alt+Tab
        // tetapi tetap menerima broadcast top-level `TaskbarCreated` dan FindWindowW.
        let hwnd_guard = OwnedWindow(
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(window_name.as_ptr()),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                Some(HMENU::default()),
                Some(HINSTANCE(instance.0)),
                None,
            )
            .map_err(|err| api_error("CreateWindowExW", err))?,
        );
        let hwnd = hwnd_guard.0;

        let icon_guard = create_icon(&icon_rgba, side)?;
        let icon = icon_guard.0;
        TRAY_HICON.store(icon.0 as isize, Ordering::Release);

        let initial_tip = tooltip_text_detailed(DEFAULT_APP_NAME, 0, 0.0, port);
        if let Ok(mut guard) = LAST_TOOLTIP.lock() {
            *guard = Some(initial_tip.clone());
        }

        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: icon,
            ..Default::default()
        };
        let tip = utf16(&initial_tip);
        let tip_len = tip.len().min(data.szTip.len());
        copy_nonoverlapping(tip.as_ptr(), data.szTip.as_mut_ptr(), tip_len);

        if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
            TRAY_HICON.store(0, Ordering::Release);
            if let Ok(mut guard) = LAST_TOOLTIP.lock() {
                *guard = None;
            }
            let code = GetLastError();
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!(
                    "tray: Shell_NotifyIconW(NIM_ADD) gagal (Win32 error {}); \
                     tray butuh sesi desktop interaktif",
                    code.0
                ),
            ));
        }

        if let Ok(mut guard) = TRAY_SENDER.lock() {
            *guard = Some(command_tx);
        }
        if let Ok(mut guard) = TRAY_HWND.lock() {
            *guard = Some(hwnd.0 as isize);
        }

        // Ikon terdaftar: beri tahu pemanggil sebelum masuk loop yang memblokir.
        let _ = ready.send(Ok(()));

        let mut message = MSG::default();
        while GetMessageW(&mut message, Some(HWND::default()), 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        TRAY_HICON.store(0, Ordering::Release);
        drop(icon_guard);
        drop(hwnd_guard);
        if let Ok(mut guard) = TRAY_SENDER.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = TRAY_HWND.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = TRAY_WAKE_CTX.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = LAST_TOOLTIP.lock() {
            *guard = None;
        }
        Ok(())
    }
}

#[cfg(windows)]
use win32::tray_thread_main;