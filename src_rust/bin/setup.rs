//! Biner `setup` (installer & uninstaller single-file `HyperFetch_Setup.exe` /
//! `Uninstall_HyperFetch.exe`).
//!
//! - Ketika dijalankan tanpa argumen (double-click Explorer/Start Menu) atau `--uninstall`
//!   tanpa `--silent` (Apps & Features Windows), membuka **GUI Setup Wizard**
//!   tanpa memunculkan jendela terminal konsol.
//! - Semua flag CLI (`--silent`, `/S`, `--uninstall --silent`, `--pack-payload <zip>`,
//!   `--gen-icon`, `--capture-preview <berkas>`, `--help`) tetap berjalan headless persis.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::io::Write;
use std::sync::Arc;

use hyperfetch::gui::{icon, platform};
use hyperfetch::gui::setup_wizard::{parse_gui_launch, SetupWizard, WizardMode, WIZARD_SIZE};
use hyperfetch::install::setup;

// Payload installer yang dihasilkan `build.rs` ketika biner ini dikompilasi.
// `None` bila `payload.zip`/`HYPERFETCH_PAYLOAD` tidak ada saat build.
include!(concat!(env!("OUT_DIR"), "/hf_payload.rs"));

struct SetupRunner {
    wizard: SetupWizard,
}

impl eframe::App for SetupRunner {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.wizard.draw_in(ui);
    }
}

fn run_gui_wizard(mode: WizardMode) -> i32 {
    let title = match mode {
        WizardMode::Install => "Hyperfetch Setup",
        WizardMode::Uninstall(_) => "Hyperfetch Uninstaller",
    };
    let (rgba, width, height) = icon::app_icon_rgba(64);
    let app_icon = egui::IconData {
        rgba,
        width,
        height,
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([WIZARD_SIZE.0, WIZARD_SIZE.1])
            .with_min_inner_size([WIZARD_SIZE.0, WIZARD_SIZE.1])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_icon(Arc::new(app_icon)),
        centered: true,
        wgpu_options: platform::safe_wgpu_configuration(),
        ..Default::default()
    };

    let wizard = SetupWizard::new(EMBEDDED_PAYLOAD, mode);
    if let Err(err) = eframe::run_native(
        title,
        options,
        Box::new(move |cc| {
            platform::attach_wgpu_diagnostics(cc.wgpu_render_state.as_ref());
            Ok(Box::new(SetupRunner { wizard }))
        }),
    ) {
        eprintln!("Hyperfetch setup GUI gagal: {err}");
        return setup::EXIT_FATAL;
    }
    0
}

fn main() {
    platform::install_crash_hook("Hyperfetch Setup");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().to_string()))
        .unwrap_or_default();

    let code = if let Some(mode) = parse_gui_launch(&args, &exe_name) {
        run_gui_wizard(mode)
    } else {
        setup::run_cli(&args, EMBEDDED_PAYLOAD)
    };

    let _ = std::io::stdout().flush();
    if code != 0 {
        std::process::exit(code);
    }
}
