//! Binary utama HyperFetch (`hyperfetch`) — Tahap C: GUI egui + tray.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//!
//! Alur paritas C# `src/Program.cs`:
//! 1. urai argumen lewat [`hyperfetch::app::cli::parse_args`];
//! 2. `--capture-preview <dir>` belum diimplementasikan di sini (Task 10) — cetak pesan +
//!    keluar 0, tanpa window;
//! 3. named mutex `Local\HyperFetch_SingleInstance_Mutex` (`CreateMutexW` +
//!    `ERROR_ALREADY_EXISTS`): bila instance lain sudah pegang -> forward url ke
//!    `POST http://127.0.0.1:<ServerPort>/api/downloads` lalu keluar 0;
//! 4. instance pertama -> `StorageManager` + `load_config`, terapkan limit kecepatan global,
//!    buat `DownloadManager` + `LocalApiServer` + tray, jalankan GUI eframe. Pada
//!    `--tray`/`--hidden`/... window dibuat **tidak terlihat** (`with_visible(false)`) tetapi
//!    loop tetap jalan sampai `TrayCommand::Exit` (`Models.cs:98-131`).
//!
//! Catatan: mutex memakai crate `windows` (bukan `windows-sys`) karena crate itu sudah menjadi
//! dependensi proyek (dipakai `src_rust/integrity.rs`); mekanisme Win32-nya identik.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use hyperfetch::app::cli::parse_args;
use hyperfetch::app::manager::DownloadManager;
use hyperfetch::bridge::server::{generate_auth_token, LocalApiServer, LocalApiServerHandle};
use hyperfetch::clipboard::ClipboardMonitor;
use hyperfetch::gui::app::{HyperFetchApp, WINDOW_MIN_SIZE, WINDOW_SIZE};
#[cfg(not(unix))]
use hyperfetch::gui::tray::request_show_dashboard;
use hyperfetch::gui::tray::{
    preferred_tray_icon_size, set_tray_wakeup, start_tray, stop_tray, TrayCommand,
};
use hyperfetch::gui::{icon, platform, theme, viewmodel::parse_start_hidden};
use hyperfetch::limiter::GlobalSpeedLimiter;
use hyperfetch::network::{NetworkWatcher, OsConnectivityProbe};
use hyperfetch::scheduler::SchedulerService;
use hyperfetch::storage::StorageManager;
use tokio_util::sync::CancellationToken;

fn main() {
    #[cfg(windows)]
    enable_per_monitor_v2_dpi();
    platform::install_crash_hook("Hyperfetch");
    #[cfg(windows)]
    set_app_user_model_id();
    // C# `Main(string[] args)` menerima args TANPA nama exe.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = parse_args(&args);

    if cli.show_version {
        println!("hyperfetch {}", hyperfetch::VERSION);
        std::process::exit(0);
    }
    if cli.show_help {
        println!(
            "Hyperfetch {} - High-performance segmented download accelerator\n\n\
             Usage:\n  \
               hyperfetch [OPTIONS] [URL]\n\n\
             Options:\n  \
               --url <URL>, /d <URL>      Enqueue a download URL\n  \
               --tray, --hidden, --silent Start minimized in the system tray\n  \
               --capture-preview <DIR>    Render headless UI previews to <DIR>\n  \
               -V, --version              Print version and exit\n  \
               -h, --help                 Print help and exit",
            hyperfetch::VERSION
        );
        std::process::exit(0);
    }

    // (2) Mode capture-preview: render 8 berkas preview offscreen, TANPA jendela.
    if let Some(dir) = cli.capture_preview.clone() {
        let ctx = egui::Context::default();
        match hyperfetch::gui::capture::capture_all(std::path::Path::new(&dir), &ctx) {
            Ok(files) => {
                println!(
                    "Hyperfetch Rust {}: --capture-preview menulis {} berkas ke {}",
                    env!("CARGO_PKG_VERSION"),
                    files.len(),
                    dir.display()
                );
                for path in &files {
                    println!("  {}", path.display());
                }
                let _ = std::io::stdout().flush();
                std::process::exit(0);
            }
            Err(err) => {
                eprintln!("Hyperfetch: --capture-preview gagal - {err}");
                let _ = std::io::stdout().flush();
                std::process::exit(3);
            }
        }
    }

    // (3) single-instance.
    if !acquire_singleton() {
        if let Some(url) = cli.url.as_deref() {
            forward_url(url);
        } else if !parse_start_hidden(&args) {
            signal_existing_instance();
        }
        std::process::exit(0);
    }

    // (4) instance pertama: GUI. `--tray`/`--hidden`/... = mulai tersembunyi.
    let hidden = parse_start_hidden(&args);
    if let Err(err) = run_gui(cli.url.clone(), hidden) {
        eprintln!("Hyperfetch: gagal menjalankan GUI - {err}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn set_app_user_model_id() {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    let mut id: Vec<u16> = "Hyperfetch.DownloadManager.UI".encode_utf16().collect();
    id.push(0);
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr()));
    }
}

#[cfg(windows)]
fn enable_per_monitor_v2_dpi() {
    use windows::core::s;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{FreeLibrary, GetProcAddress, LoadLibraryA};
    struct LibGuard(HMODULE);
    impl Drop for LibGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = FreeLibrary(self.0);
            }
        }
    }
    unsafe {
        let Ok(hmod) = LoadLibraryA(s!("user32.dll")) else {
            return;
        };
        let _guard = LibGuard(hmod);
        if let Some(proc_addr) = GetProcAddress(hmod, s!("SetProcessDpiAwarenessContext")) {
            let func: unsafe extern "system" fn(isize) -> i32 = std::mem::transmute(proc_addr);
            // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4
            let _ = func(-4isize);
        }
    }
}

/// Wayland `winit::Window::set_visible(false)` adalah no-op, jadi menyembunyikan jendela
/// lewat `ViewportCommand::Visible(false)` membuat jendela tetap terbuka dengan kanvas kosong.
fn display_supports_window_hide(cc: &eframe::CreationContext<'_>) -> bool {
    use eframe::wgpu::rwh::{HasDisplayHandle, RawDisplayHandle};
    !matches!(
        cc.display_handle().map(|h| h.as_raw()),
        Ok(RawDisplayHandle::Wayland(_))
    )
}

/// State settle pasca-map untuk memusatkan jendela utama setelah WM/XWayland selesai
/// memetakan dekorasi dan posisi awal.
struct RootWindowSettle {
    active: bool,
    enforce_size: bool,
    frames: u16,
    center_ok_streak: u8,
    started_at: std::time::Instant,
}

impl RootWindowSettle {
    fn new(active: bool, enforce_size: bool) -> Self {
        Self {
            active,
            enforce_size,
            frames: 0,
            center_ok_streak: 0,
            started_at: std::time::Instant::now(),
        }
    }

    fn start(&mut self, enforce_size: bool) {
        self.active = true;
        self.enforce_size = enforce_size;
        self.frames = 0;
        self.center_ok_streak = 0;
        self.started_at = std::time::Instant::now();
    }
}

/// Wrapper `eframe::App`: memompa tray + logika latar belakang baik saat window terlihat
/// maupun saat tersembunyi (`--tray` atau setelah tombol X close-to-tray), dan menerjemahkan
/// permintaan restore menjadi `ViewportCommand` (`RestoreFromTray`, C# `:611-619`).
struct GuiRunner {
    app: HyperFetchApp,
    /// Runtime tokio hidup selama window hidup; `tokio::spawn` dari manager butuh konteks ini.
    runtime: tokio::runtime::Runtime,
    /// Root cancellation token untuk seluruh layanan latar belakang.
    root_cancel: CancellationToken,
    /// Manager unduhan (untuk graceful async shutdown).
    manager: Arc<DownloadManager>,
    /// Bridge HTTP; di-shutdown saat keluar eksplisit.
    api: Option<LocalApiServerHandle>,
    /// Layanan penjadwalan kecepatan & jam aktif.
    scheduler: Option<SchedulerService>,
    /// Pemantau konektivitas jaringan OS untuk auto-resume.
    network_watcher: Option<NetworkWatcher>,
    /// Monitor clipboard opsional.
    clipboard_monitor: Option<ClipboardMonitor>,
    /// Snapshot terakhir `(clipboard_monitor, captured_extensions)` untuk sinkronisasi live.
    last_clipboard_cfg: (bool, String),
    /// Guard idempoten agar `shutdown_background()` hanya dieksekusi satu kali.
    shutting_down: bool,
    /// Permintaan tampilkan dashboard dari instance kedua (lewat named event).
    wake_requested: Arc<AtomicBool>,
    /// Counter frame awal untuk memaksa `Visible(false)` ulang setelah `eframe`
    /// memanggil `window.set_visible(true)` pada `post_rendering` frame pertama (`--tray`).
    hide_enforce_frames: u8,
    /// `false` pada backend Wayland yang tidak mendukung `set_visible(false)`.
    supports_window_hide: bool,
    /// `true` bila start dengan `--tray`: saat pertama kali ditampilkan, pastikan ukuran &
    /// posisi window utama dipulihkan ke `WINDOW_SIZE` di tengah layar.
    needs_initial_restore_layout: bool,
    /// Loop settle ukuran + posisi tengah window utama saat tampil / dipulihkan dari tray.
    root_settle: RootWindowSettle,
    /// Listener thread wake single-instance (Windows event / Unix socket).
    #[cfg(any(windows, unix))]
    wake_listener: Option<WakeListener>,
}

impl GuiRunner {
    fn step_root_window_settle(&mut self, ctx: &egui::Context) {
        if !self.root_settle.active {
            return;
        }
        if ctx.input(|i| i.pointer.any_down()) {
            self.root_settle.active = false;
            return;
        }
        let inner_rect = ctx.input(|i| i.viewport().inner_rect);
        let outer_rect = ctx.input(|i| i.viewport().outer_rect);
        let too_small = inner_rect.is_some_and(|r| {
            r.width() < WINDOW_SIZE.0 - 20.0 || r.height() < WINDOW_SIZE.1 - 20.0
        });
        let target_size = if (self.root_settle.enforce_size && self.root_settle.frames < 8)
            || too_small
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                WINDOW_SIZE.0,
                WINDOW_SIZE.1,
            )));
            [WINDOW_SIZE.0, WINDOW_SIZE.1]
        } else {
            inner_rect
                .map(|r| [r.width().max(WINDOW_MIN_SIZE.0), r.height().max(WINDOW_MIN_SIZE.1)])
                .unwrap_or([WINDOW_SIZE.0, WINDOW_SIZE.1])
        };

        let chrome_pad = hyperfetch::gui::app::viewport_chrome_pad(outer_rect, inner_rect);
        let work = hyperfetch::gui::app::monitor_work_area_points(ctx, true, None);
        let target = hyperfetch::gui::app::centered_popup_position_with_chrome(
            work,
            target_size,
            chrome_pad,
            None,
        );
        let close_enough = outer_rect
            .is_some_and(|r| (r.min.x - target.x).abs() <= 2.0 && (r.min.y - target.y).abs() <= 2.0);
        self.root_settle.frames = self.root_settle.frames.saturating_add(1);
        let elapsed = self.root_settle.started_at.elapsed();

        if close_enough {
            if elapsed >= Duration::from_millis(180) && self.root_settle.frames >= 5 {
                self.root_settle.center_ok_streak =
                    self.root_settle.center_ok_streak.saturating_add(1);
            }
        } else {
            self.root_settle.center_ok_streak = 0;
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(target));
        }

        if self.root_settle.center_ok_streak >= 3
            || (self.root_settle.frames >= 36 && elapsed >= Duration::from_millis(600))
        {
            self.root_settle.active = false;
        } else {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn sync_clipboard_monitor(&mut self) {
        let (enabled, exts) = self.app.clipboard_settings();
        if self.last_clipboard_cfg.0 != enabled || self.last_clipboard_cfg.1 != exts {
            if let Some(clip) = self.clipboard_monitor.as_ref() {
                clip.set_enabled(enabled);
                clip.set_captured_extensions(exts.to_string());
            }
            self.last_clipboard_cfg = (enabled, exts.to_string());
        }
    }

    fn shutdown_background(&mut self) {
        if self.shutting_down {
            return;
        }
        self.shutting_down = true;
        self.root_cancel.cancel();
        #[cfg(any(windows, unix))]
        if let Some(mut listener) = self.wake_listener.take() {
            listener.shutdown();
        }
        stop_tray();
        let manager = self.manager.clone();
        let api = self.api.take();
        let scheduler = self.scheduler.take();
        let net = self.network_watcher.take();
        let clip = self.clipboard_monitor.take();
        self.runtime.block_on(async move {
            manager.shutdown().await;
            if let Some(a) = api {
                a.shutdown().await;
            }
            if let Some(s) = scheduler {
                s.shutdown().await;
            }
            if let Some(n) = net {
                n.shutdown().await;
            }
            if let Some(c) = clip {
                c.shutdown().await;
            }
        });
    }
}

impl eframe::App for GuiRunner {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let can_hide_to_tray = self.app.has_tray() && self.supports_window_hide;

        // Tombol X / Alt+F4 menyembunyikan window ke tray hanya bila tray aktif & backend
        // mendukung `set_visible(false)` (Windows/X11). Di Wayland atau tanpa tray, tutup bersih
        // agar window tidak pernah terjebak blank/tak bisa ditutup.
        if ctx.input(|i| i.viewport().close_requested()) && !self.app.shell().exit_requested {
            if can_hide_to_tray && self.app.hide_to_tray() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else {
                self.app.handle_tray_event(TrayCommand::Exit);
                self.shutdown_background();
            }
        }
        if self.wake_requested.swap(false, Ordering::AcqRel) {
            self.hide_enforce_frames = 0;
            self.app.handle_tray_event(TrayCommand::OpenDashboard);
        }

        // Manager memanggil `tokio::spawn`; masuk ke konteks runtime sebelum tick.
        let guard = self.runtime.enter();
        self.app.tick_background(ctx);
        drop(guard);
        self.sync_clipboard_monitor();

        if self.app.take_restore_request() {
            self.hide_enforce_frames = 0;
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            if self.supports_window_hide {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            }
            self.root_settle.start(self.needs_initial_restore_layout);
            self.needs_initial_restore_layout = false;
            self.step_root_window_settle(ctx);
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
        } else if self.app.shell().ui.dashboard_visible() && self.root_settle.active {
            self.step_root_window_settle(ctx);
        } else if self.supports_window_hide && !self.app.shell().ui.dashboard_visible() {
            if self.hide_enforce_frames > 0
                || ctx.input(|i| i.viewport().visible()) == Some(true)
            {
                self.hide_enforce_frames = self.hide_enforce_frames.saturating_sub(1);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                ctx.request_repaint();
            }
            if self.app.take_popup_wake() {
                // Bangunkan `ui()` sementara root tetap tersembunyi di tray untuk memunculkan
                // child OS viewport baru; sesudahnya `is_viewport_or_descendant_visible` menjaganya hidup.
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
                ctx.request_repaint();
            } else if self.app.has_active_popups() {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            }
        }

        if self.app.shell().exit_requested {
            self.shutdown_background();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let guard = self.runtime.enter();
        if !self.supports_window_hide || self.app.shell().ui.dashboard_visible() {
            self.app.draw_visible(ui);
        } else {
            self.app.draw_popups_only(ui);
        }
        drop(guard);
        self.sync_clipboard_monitor();
        if self.app.shell().exit_requested {
            let ctx = ui.ctx().clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            self.shutdown_background();
        }
    }

    fn on_exit(&mut self) {
        self.shutdown_background();
    }
}

/// Jalankan GUI: config + limit + manager + bridge + tray + window eframe.
/// `startup_url` (bila ada) diantrekan — paritas `ProcessCommandLineArgs` C#.
fn run_gui(startup_url: Option<String>, hidden: bool) -> Result<(), String> {
    let base_dir = StorageManager::base_app_dir();
    let storage = StorageManager::with_base(&base_dir);
    let mut cfg = storage.load_config();
    if cfg.bridge_auth_token.trim().is_empty() {
        cfg.bridge_auth_token = generate_auth_token();
        storage.save_config(&cfg);
    }
    GlobalSpeedLimiter::set_limit_kbps(cfg.speed_limit_kbps);
    if !cfg.theme_mode.trim().is_empty() {
        theme::set_mode(&cfg.theme_mode);
    }

    let port = cfg.server_port.clamp(1, u16::MAX as i32) as u16;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())?;
    let manager = Arc::new(DownloadManager::new(cfg.clone(), base_dir));
    let root_cancel = CancellationToken::new();

    let (api, scheduler, network_watcher, mut clipboard_monitor) = {
        let manager_api = manager.clone();
        let manager_weak = Arc::downgrade(&manager);
        let cfg_api = cfg.clone();
        let cancel_bg = root_cancel.clone();
        runtime.block_on(async move {
            let mut api_builder = LocalApiServer::new(port, manager_api, cfg_api.clone());
            for id in hyperfetch::extension::load_extra_crx_extension_ids() {
                api_builder = api_builder.with_extension_origin(format!("chrome-extension://{id}"));
            }
            let api = api_builder.try_start().await;
            let sched = SchedulerService::start(manager_weak.clone(), &cancel_bg);
            let net = NetworkWatcher::start(
                manager_weak,
                OsConnectivityProbe,
                Duration::from_secs(10),
                &cancel_bg,
            );
            let clip = ClipboardMonitor::start(
                cfg_api.clipboard_monitor,
                cfg_api.captured_extensions.clone(),
                &cancel_bg,
            );
            (api, sched, net, clip)
        })
    };
    let api = match api {
        Ok(handle) => handle,
        Err(err) => {
            eprintln!(
                "Hyperfetch: gagal memulai bridge di port {port} - port sedang dipakai atau tidak bisa dibind ({err})"
            );
            std::process::exit(2);
        }
    };

    let (app_icon_rgba, icon_w, icon_h) = icon::app_icon_rgba(64);

    // Tray opsional: kegagalan (tanpa sesi desktop) cukup dilaporkan, GUI tetap jalan.
    let tray_rx = {
        let (rgba, _, _) = icon::app_icon_rgba(preferred_tray_icon_size());
        match start_tray(rgba, cfg.server_port) {
            Ok(rx) => Some(rx),
            Err(err) => {
                eprintln!("Hyperfetch: tray tidak tersedia - {err}");
                None
            }
        }
    };

    let mut app = HyperFetchApp::new(manager.clone(), cfg.clone(), hidden, tray_rx);
    {
        let (_dummy_tx, dummy_rx) = tokio::sync::mpsc::channel(1);
        let real_rx = std::mem::replace(&mut clipboard_monitor.rx, dummy_rx);
        app.set_clipboard_receiver(real_rx);
    }
    if cfg.check_updates_on_startup {
        let _guard = runtime.enter();
        app.trigger_update_check();
    }
    if let Some(url) = startup_url.as_deref() {
        let _guard = runtime.enter();
        let _ = manager.add_url(url, None);
    }
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("Hyperfetch v{}", env!("CARGO_PKG_VERSION")))
            .with_app_id("org.hyperfetch.app")
            .with_icon(Arc::new(egui::IconData {
                rgba: app_icon_rgba,
                width: icon_w,
                height: icon_h,
            }))
            .with_inner_size([WINDOW_SIZE.0, WINDOW_SIZE.1])
            .with_min_inner_size([WINDOW_MIN_SIZE.0, WINDOW_MIN_SIZE.1])
            // `--tray`: sembunyikan sejak awal + paksa ulang di `logic` setelah frame pertama `eframe`.
            .with_visible(!hidden),
        centered: true,
        wgpu_options: platform::safe_wgpu_configuration(),
        ..Default::default()
    };

    #[cfg(target_os = "linux")]
    {
        // Pilih X11/XWayland saat `DISPLAY` tersedia agar `set_visible(false)` (close-to-tray
        // dan `--tray`) berfungsi penuh di latar belakang tanpa jendela blank. Set
        // `HYPERFETCH_WAYLAND=1` bila ingin memaksa Wayland murni.
        let prefer_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
            && std::env::var("HYPERFETCH_WAYLAND").as_deref() != Ok("1");
        if prefer_x11 {
            options.event_loop_builder = Some(Box::new(|builder| {
                use winit::platform::x11::EventLoopBuilderExtX11;
                builder.with_x11();
            }));
        }
    }

    eframe::run_native(
        "Hyperfetch",
        options,
        Box::new(move |cc| {
            theme::install_fallback_fonts(&cc.egui_ctx);
            platform::attach_wgpu_diagnostics(cc.wgpu_render_state.as_ref());
            set_tray_wakeup(cc.egui_ctx.clone());
            let supports_window_hide = display_supports_window_hide(cc);
            if !supports_window_hide && hidden {
                // Wayland tidak mendukung `set_visible(false)`: minimalkan window dan pastikan UI
                // tetap tergambar saat dipulihkan.
                app.handle_tray_event(TrayCommand::OpenDashboard);
                cc.egui_ctx
                    .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
            let wake_requested = Arc::new(AtomicBool::new(false));
            #[cfg(any(windows, unix))]
            let wake_listener =
                spawn_wake_listener(cc.egui_ctx.clone(), wake_requested.clone());
            #[cfg(windows)]
            {
                use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
                if let Ok(wh) = cc.window_handle() {
                    if let RawWindowHandle::Win32(h) = wh.as_raw() {
                        app.set_window_hwnd_raw(h.hwnd.get());
                    }
                }
            }
            let last_clipboard_cfg = (
                cfg.clipboard_monitor,
                cfg.captured_extensions.clone(),
            );
            Ok(Box::new(GuiRunner {
                app,
                runtime,
                root_cancel,
                manager,
                api: Some(api),
                scheduler: Some(scheduler),
                network_watcher: Some(network_watcher),
                clipboard_monitor: Some(clipboard_monitor),
                last_clipboard_cfg,
                shutting_down: false,
                wake_requested,
                hide_enforce_frames: if hidden && supports_window_hide { 3 } else { 0 },
                supports_window_hide,
                needs_initial_restore_layout: hidden,
                root_settle: RootWindowSettle::new(!hidden, false),
                #[cfg(any(windows, unix))]
                wake_listener,
            }))
        }),
    )
    .map_err(|err| err.to_string())?;

    Ok(())
}

/// Forward url ke instance yang sudah jalan (paritas `ForwardUrlToRunningInstance` C#).
/// Port dari `config.json` (`ServerPort`). Semua error ditelan.
fn forward_url(url: &str) {
    let cfg = StorageManager::with_base(StorageManager::base_app_dir()).load_config();
    let target = format!("http://127.0.0.1:{}/api/downloads", cfg.server_port);
    let body = serde_json::json!({ "url": url }).to_string();

    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };

    let client = hyperfetch::engine::http::build_client();
    let token = cfg.bridge_auth_token;
    let _ = runtime.block_on(async move {
        let mut req = client
            .post(&target)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .timeout(Duration::from_secs(3))
            .body(body);
        if !token.trim().is_empty() {
            req = req.header("X-Hyperfetch-Token", token);
        }
        req.send().await
    });
}

/// Nama mutex single-instance default (paritas `Program.MutexName` C#).
#[cfg(windows)]
const MUTEX_NAME_DEFAULT: &str = "Local\\HyperFetch_SingleInstance_Mutex";

/// Nama mutex yang dipakai: `HYPERFETCH_MUTEX_NAME` bila diisi (dipakai untuk mengumpulkan
/// bukti manual di mesin yang sudah menjalankan aplikasi C# terpasang, yang memegang mutex
/// default); kalau tidak, [`MUTEX_NAME_DEFAULT`].
#[cfg(windows)]
fn mutex_name() -> String {
    std::env::var("HYPERFETCH_MUTEX_NAME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| MUTEX_NAME_DEFAULT.to_string())
}

/// `true` bila proses ini instance pertama (mutex baru dibuat). Bila instance lain sudah
/// memegang mutex yang sama, Win32 mengembalikan handle valid dengan
/// `GetLastError() == ERROR_ALREADY_EXISTS`.
#[cfg(windows)]
fn acquire_singleton() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;

    let mut name_utf16: Vec<u16> = mutex_name().encode_utf16().collect();
    name_utf16.push(0);

    // binitialowner = TRUE (paritas `new Mutex(true, ...)`). Handle SENGAJA tidak ditutup
    // supaya mutex tetap dipegang seumur proses; kalau ditutup, instance lain bisa masuk.
    match unsafe { CreateMutexW(None, true, PCWSTR(name_utf16.as_ptr())) } {
        Ok(_handle) => (unsafe { GetLastError() }) != ERROR_ALREADY_EXISTS,
        // Gagal membuat mutex (sangat jarang): perlakukan sebagai instance tunggal
        // supaya aplikasi tetap bisa jalan, paritas semangat C#.
        Err(_) => true,
    }
}

#[cfg(windows)]
fn wake_event_name() -> String {
    format!("{}_Wake", mutex_name())
}

#[cfg(windows)]
fn signal_existing_instance() {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE};

    let wide: Vec<u16> = wake_event_name()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        if let Ok(handle) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(wide.as_ptr())) {
            let _ = SetEvent(handle);
            let _ = CloseHandle(handle);
        }
    }
    let _ = request_show_dashboard();
}

/// Unix (Linux): single-instance via `flock` pada runtime lockfile + Unix domain socket wake.
#[cfg(unix)]
mod unix_singleton {
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};

    static SINGLETON_LOCK: OnceLock<File> = OnceLock::new();

    fn lock_tag() -> String {
        let raw = std::env::var("HYPERFETCH_MUTEX_NAME")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "hyperfetch".to_string());
        let cleaned: String = raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if cleaned.is_empty() {
            "hyperfetch".to_string()
        } else {
            cleaned
        }
    }

    fn runtime_dir_and_prefix() -> (PathBuf, String) {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
        {
            (dir, format!("hyperfetch-{}", lock_tag()))
        } else {
            // Saat fallback ke `/tmp` bersama, sertakan UID agar akun OS lain tidak bisa
            // mendahului/memblokir lockfile atau socket pengguna ini.
            let uid = unsafe { libc::geteuid() };
            (
                std::env::temp_dir(),
                format!("hyperfetch-{uid}-{}", lock_tag()),
            )
        }
    }

    fn lock_path() -> PathBuf {
        let (dir, prefix) = runtime_dir_and_prefix();
        dir.join(format!("{prefix}.lock"))
    }

    fn sock_path() -> PathBuf {
        let (dir, prefix) = runtime_dir_and_prefix();
        dir.join(format!("{prefix}.sock"))
    }

    pub(super) fn acquire_singleton() -> bool {
        use std::os::unix::fs::OpenOptionsExt;
        let path = lock_path();
        let Ok(file) = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&path)
        else {
            return true;
        };
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            let _ = SINGLETON_LOCK.set(file);
            true
        } else {
            false
        }
    }

    pub(super) fn signal_existing_instance() {
        let path = sock_path();
        if let Ok(mut stream) = UnixStream::connect(&path) {
            let _ = stream.write_all(b"SHOW\n");
        }
    }

    pub(super) struct WakeListener {
        sock_path: PathBuf,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl WakeListener {
        pub(super) fn shutdown(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = UnixStream::connect(&self.sock_path);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            let _ = std::fs::remove_file(&self.sock_path);
        }
    }

    impl Drop for WakeListener {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    pub(super) fn spawn_wake_listener(
        ctx: egui::Context,
        wake_flag: Arc<AtomicBool>,
    ) -> Option<WakeListener> {
        let path = sock_path();
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = stop.clone();

        let thread = std::thread::Builder::new()
            .name("hyperfetch-wake".to_string())
            .spawn(move || {
                for conn in listener.incoming() {
                    if stop_clone.load(Ordering::Acquire) {
                        break;
                    }
                    if conn.is_ok() {
                        wake_flag.store(true, Ordering::Release);
                        ctx.request_repaint();
                    }
                }
            })
            .ok()?;

        Some(WakeListener {
            sock_path: path,
            stop,
            thread: Some(thread),
        })
    }
}

#[cfg(unix)]
use unix_singleton::{
    acquire_singleton, signal_existing_instance, spawn_wake_listener, WakeListener,
};

/// Non-Windows, non-Unix fallback.
#[cfg(all(not(windows), not(unix)))]
fn acquire_singleton() -> bool {
    true
}

#[cfg(all(not(windows), not(unix)))]
fn signal_existing_instance() {
    let _ = request_show_dashboard();
}

#[cfg(windows)]
struct WakeListener {
    handle_raw: isize,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl WakeListener {
    fn shutdown(&mut self) {
        use std::ffi::c_void;
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::Threading::SetEvent;

        self.stop.store(true, Ordering::Release);
        let handle = HANDLE(self.handle_raw as *mut c_void);
        unsafe {
            let _ = SetEvent(handle);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        unsafe {
            let _ = CloseHandle(handle);
        }
    }
}

#[cfg(windows)]
impl Drop for WakeListener {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(windows)]
fn spawn_wake_listener(ctx: egui::Context, wake_flag: Arc<AtomicBool>) -> Option<WakeListener> {
    use std::ffi::c_void;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};

    let wide: Vec<u16> = wake_event_name()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe { CreateEventW(None, false, false, PCWSTR(wide.as_ptr())) }.ok()?;
    let handle_raw = handle.0 as isize;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();

    let thread = std::thread::Builder::new()
        .name("hyperfetch-wake".to_string())
        .spawn(move || loop {
            let res = unsafe { WaitForSingleObject(HANDLE(handle_raw as *mut c_void), INFINITE) };
            if stop_clone.load(Ordering::Acquire) || res != WAIT_OBJECT_0 {
                break;
            }
            wake_flag.store(true, Ordering::Release);
            ctx.request_repaint();
        })
        .ok();

    if thread.is_none() {
        unsafe {
            let _ = CloseHandle(handle);
        }
        return None;
    }

    Some(WakeListener {
        handle_raw,
        stop,
        thread,
    })
}
