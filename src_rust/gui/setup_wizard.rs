//! GUI Setup Wizard untuk installer single-file `HyperFetch_Setup.exe` dan
//! `Uninstall_HyperFetch.exe`.
//!
//! Ketika dijalankan lewat double-click (tanpa argumen) atau dari Apps & Features Windows
//! (`--uninstall` tanpa `--silent`), wizard interaktif ini terbuka tanpa jendela konsol.
//! Seluruh flag CLI (`--silent`, `/S`, `--uninstall --silent`, `--pack-payload`, `--gen-icon`,
//! `--capture-preview`, `--help`) tetap berjalan headless tanpa membuka GUI.

use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use egui::{vec2, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke};

use crate::gui::{icon, icons, theme, widgets};
use crate::install::registry::{read_install_location, should_keep_autostart};
use crate::install::setup::{
    default_install_dir, registry_root, run_install, run_uninstall, InstallOptions, MAIN_EXE,
};
use crate::VERSION;

/// Ukuran tetap jendela Setup Wizard (px logis).
pub const WIZARD_SIZE: (f32, f32) = (620.0, 480.0);

/// Mode awal wizard saat diluncurkan dalam mode GUI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WizardMode {
    Install,
    Uninstall(Option<PathBuf>),
}

/// Tentukan apakah invocation `setup.exe` harus membuka GUI wizard, atau berjalan headless
/// CLI lewat [`crate::install::setup::run_cli`].
///
/// Aturan:
/// - Tanpa argumen (`args.is_empty()`): buka GUI (`Uninstall` jika nama exe mengandung
///   `"uninstall"`, selain itu `Install`).
/// - `--uninstall` TANPA `--silent`/`/S`: buka GUI konfirmasi uninstall (dipakai Apps &
///   Features Windows karena `UninstallString` = `"...\Uninstall_HyperFetch.exe" --uninstall`).
/// - Selain itu (`--silent`, `/S`, `--uninstall --silent`, `--pack-payload`, `--gen-icon`,
///   `--capture-preview`, `--help`, dll.): `None` -> jalur CLI headless.
pub fn parse_gui_launch(args: &[String], exe_name: &str) -> Option<WizardMode> {
    let has_silent = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--silent") || a.eq_ignore_ascii_case("/s"));

    if args.is_empty() {
        let lower = exe_name.to_ascii_lowercase();
        return if lower.contains("uninstall") {
            Some(WizardMode::Uninstall(None))
        } else {
            Some(WizardMode::Install)
        };
    }

    if args.first().is_some_and(|a| a == "--uninstall") && !has_silent {
        let dir = args.iter().find_map(|arg| {
            let (prefix, value) = arg.split_at_checked(6)?;
            if !prefix.eq_ignore_ascii_case("--dir=") {
                return None;
            }
            let trimmed = value.trim().trim_matches('"').trim();
            (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
        });
        return Some(WizardMode::Uninstall(dir));
    }

    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Screen {
    InstallConfig,
    UninstallConfirm,
    Running { was_uninstall: bool },
    Done { ok: bool, was_uninstall: bool },
}

/// State & renderer GUI Setup Wizard single-file `HyperFetch_Setup.exe`.
pub struct SetupWizard {
    payload: Option<&'static [u8]>,
    screen: Screen,
    install_dir_text: String,
    desktop_shortcut: bool,
    start_menu_shortcut: bool,
    register_browser: bool,
    autostart: bool,
    launch_after_finish: bool,
    upgrade_detected: bool,
    uninstall_hint: Option<PathBuf>,
    log_lines: Vec<String>,
    rx: Option<Receiver<Result<Vec<String>, String>>>,
    started_at: Option<Instant>,
    emblem_tex: Option<egui::TextureHandle>,
}

impl SetupWizard {
    /// Bangun wizard awal dari mode peluncuran & payload tertanam (`EMBEDDED_PAYLOAD`).
    pub fn new(payload: Option<&'static [u8]>, mode: WizardMode) -> Self {
        let root = registry_root();
        let existing = read_install_location(root.clone());
        let default_dir = existing.clone().unwrap_or_else(default_install_dir);
        let install_dir_text = match &mode {
            WizardMode::Uninstall(Some(hint)) => hint.to_string_lossy().to_string(),
            _ => default_dir.to_string_lossy().to_string(),
        };
        let main_exe = default_dir.join(MAIN_EXE);
        let upgrade_detected = main_exe.is_file() || default_dir.join("config.json").is_file();
        let keep_auto = should_keep_autostart(&main_exe, root);

        let (screen, uninstall_hint) = match mode {
            WizardMode::Install => (Screen::InstallConfig, None),
            WizardMode::Uninstall(hint) => (Screen::UninstallConfirm, hint.or(existing)),
        };

        Self {
            payload,
            screen,
            install_dir_text,
            desktop_shortcut: true,
            start_menu_shortcut: true,
            register_browser: true,
            autostart: keep_auto,
            launch_after_finish: true,
            upgrade_detected,
            uninstall_hint,
            log_lines: Vec::new(),
            rx: None,
            started_at: None,
            emblem_tex: None,
        }
    }

    /// Langkah frame `egui::Ui` (dipanggil baik dari `eframe::App::ui` maupun test headless).
    pub fn draw_in(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        theme::apply_egui_visuals(&ctx);
        self.poll_worker(&ctx);

        let p = *theme::palette();

        // Pastikan ikon emblem 64x64 termuat sebagai tekstur egui sekali saja.
        if self.emblem_tex.is_none() {
            let (rgba, w, h) = icon::app_icon_rgba(64);
            let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            self.emblem_tex = Some(ctx.load_texture(
                "hyperfetch_setup_emblem",
                image,
                egui::TextureOptions::LINEAR,
            ));
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg_canvas))
            .show(ui, |ui| {
                // Garis aksen gradien cyan -> purple di tepi atas jendela.
                let full = ui.max_rect();
                let top_bar = Rect::from_min_size(full.min, vec2(full.width(), 3.0));
                icons::paint_gradient_rounded_rect(
                    ui.painter(),
                    top_bar,
                    0.0,
                    p.accent_cyan,
                    p.accent_purple,
                );

                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(22, 18))
                    .show(ui, |ui| {
                        self.draw_header(ui, &p);
                        ui.add_space(14.0);
                        self.draw_step_strip(ui, &p);
                        ui.add_space(12.0);
                        self.draw_main_card(ui, &p);
                        self.draw_footer(ui, &p);
                    });
            });
    }

    fn poll_worker(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(res) => {
                self.rx = None;
                let was_uninstall = matches!(self.screen, Screen::Running { was_uninstall: true });
                match res {
                    Ok(lines) => {
                        self.log_lines = lines;
                        self.screen = Screen::Done {
                            ok: true,
                            was_uninstall,
                        };
                    }
                    Err(err) => {
                        self.log_lines = vec![format!("Error: {err}")];
                        self.screen = Screen::Done {
                            ok: false,
                            was_uninstall,
                        };
                    }
                }
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(40));
            }
            Err(TryRecvError::Disconnected) => {
                self.rx = None;
                let was_uninstall = matches!(self.screen, Screen::Running { was_uninstall: true });
                self.log_lines = vec!["Error: Worker thread terminated unexpectedly.".to_string()];
                self.screen = Screen::Done {
                    ok: false,
                    was_uninstall,
                };
            }
        }
    }

    fn draw_header(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        // Tinggi tetap 48 px: `ui.horizontal_centered` di dalam `CentralPanel` akan
        // mengonsumsi seluruh sisa tinggi jendela dan mendorong card/footer ke luar layar.
        let header_w = ui.available_width();
        ui.allocate_ui_with_layout(
            vec2(header_w, 48.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(header_w);
                if let Some(tex) = &self.emblem_tex {
                    ui.image((tex.id(), vec2(44.0, 44.0)));
                    ui.add_space(12.0);
                }
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        let title = if matches!(
                            self.screen,
                            Screen::UninstallConfirm
                                | Screen::Running { was_uninstall: true }
                                | Screen::Done { was_uninstall: true, .. }
                        ) {
                            "Hyperfetch Uninstaller"
                        } else {
                            "Hyperfetch Setup"
                        };
                        ui.label(
                            egui::RichText::new(title)
                                .size(18.0)
                                .strong()
                                .color(p.text_primary),
                        );
                        ui.add_space(6.0);
                        let badge = egui::Frame::new()
                            .fill(p.bg_elevated)
                            .stroke(Stroke::new(1.0, p.border_subtle))
                            .corner_radius(10.0)
                            .inner_margin(egui::Margin::symmetric(8, 2));
                        badge.show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(format!("Rust v{VERSION}"))
                                    .size(10.5)
                                    .color(p.accent_cyan),
                            );
                        });
                    });
                    ui.label(
                        egui::RichText::new(
                            "Standalone Single-File Installer · Multi-Segment Accelerator",
                        )
                        .size(11.5)
                        .color(p.text_muted),
                    );
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let is_light = theme::is_light();
                    let (icon_name, label) = if is_light {
                        ("sun", "White")
                    } else {
                        ("moon", "Dark")
                    };
                    if theme_pill_button(ui, p, icon_name, label).clicked() {
                        theme::set_mode(if is_light { "Dark" } else { "Light" });
                    }
                });
            },
        );
    }

    fn draw_step_strip(&self, ui: &mut egui::Ui, p: &theme::Palette) {
        let active_step = match &self.screen {
            Screen::InstallConfig | Screen::UninstallConfirm => 0usize,
            Screen::Running { .. } => 1,
            Screen::Done { .. } => 2,
        };
        let is_uninstall = matches!(
            self.screen,
            Screen::UninstallConfirm
                | Screen::Running { was_uninstall: true }
                | Screen::Done { was_uninstall: true, .. }
        );
        let labels = if is_uninstall {
            ["1. Confirm", "2. Removing", "3. Complete"]
        } else {
            ["1. Configure", "2. Installing", "3. Finish"]
        };

        ui.horizontal(|ui| {
            for (idx, label) in labels.iter().enumerate() {
                let active = idx == active_step;
                let done = idx < active_step;
                let (bg, border, fg) = if active {
                    (p.bg_selected, p.accent_primary, p.text_primary)
                } else if done {
                    (p.bg_elevated, p.accent_success, p.accent_success)
                } else {
                    (p.bg_surface, p.border_subtle, p.text_muted)
                };
                egui::Frame::new()
                    .fill(bg)
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(10, 4))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(*label).size(11.0).color(fg));
                    });
                if idx + 1 < labels.len() {
                    ui.add_space(4.0);
                }
            }
        });
    }

    fn draw_main_card(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let card_height = (ui.available_height() - 54.0).max(200.0);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), card_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                widgets::card(ui, p, theme::RADIUS_RAIL_CARD, p.bg_surface, |ui| {
                    ui.set_min_height((card_height - 26.0).max(160.0));
                    ui.set_min_width(ui.available_width());
                    match self.screen.clone() {
                        Screen::InstallConfig => self.draw_install_config(ui, p),
                        Screen::UninstallConfirm => self.draw_uninstall_confirm(ui, p),
                        Screen::Running { was_uninstall } => {
                            self.draw_running(ui, p, was_uninstall)
                        }
                        Screen::Done { ok, was_uninstall } => {
                            self.draw_done(ui, p, ok, was_uninstall)
                        }
                    }
                });
            },
        );
    }

    fn draw_install_config(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("INSTALL LOCATION")
                    .size(10.5)
                    .color(p.text_muted),
            );
            if self.upgrade_detected {
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("● Existing install detected (config preserved)")
                        .size(10.5)
                        .color(p.accent_success),
                );
            }
        });
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            let field_w = (ui.available_width() - 88.0).max(160.0);
            ui.allocate_ui_with_layout(
                vec2(field_w, 32.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    widgets::text_field(
                        ui,
                        p,
                        "Destination folder",
                        &mut self.install_dir_text,
                    );
                },
            );
            let reset_btn = egui::Button::new(
                egui::RichText::new("Default").size(11.5).color(p.text_secondary),
            )
            .fill(p.bg_elevated)
            .stroke(Stroke::new(1.0, p.border_subtle))
            .corner_radius(8.0)
            .min_size(vec2(78.0, 30.0));
            if ui.add(reset_btn).clicked() {
                self.install_dir_text = default_install_dir().to_string_lossy().to_string();
            }
        });

        let target = PathBuf::from(self.install_dir_text.trim());
        self.upgrade_detected =
            target.join(MAIN_EXE).is_file() || target.join("config.json").is_file();

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(10.0);

        ui.label(egui::RichText::new("OPTIONS").size(10.5).color(p.text_muted));
        ui.add_space(8.0);

        hf_checkbox(
            ui,
            p,
            &mut self.desktop_shortcut,
            "Create Desktop shortcut (Hyperfetch.lnk)",
        );
        hf_checkbox(
            ui,
            p,
            &mut self.start_menu_shortcut,
            "Create Start Menu shortcuts (App & Uninstaller)",
        );
        hf_checkbox(
            ui,
            p,
            &mut self.register_browser,
            "Register browser native bridge host (Chrome, Edge, Brave)",
        );
        hf_checkbox(
            ui,
            p,
            &mut self.autostart,
            "Launch minimized to system tray on Windows startup",
        );

        ui.add_space(10.0);
        if self.payload.is_none() {
            ui.label(
                egui::RichText::new(
                    "Note: Payload belum tertanam di biner ini. Jalankan build paket dengan `HyperFetch_Setup.exe` hasil build-rust.sh.",
                )
                .size(11.0)
                .color(p.accent_danger),
            );
        } else {
            ui.label(
                egui::RichText::new(
                    "Semua biner aplikasi, bridge host, ikon, dan ekstensi sudah tertanam di file .exe tunggal ini.",
                )
                .size(11.0)
                .color(p.text_muted),
            );
        }
    }

    fn draw_uninstall_confirm(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let dir = self
            .uninstall_hint
            .clone()
            .unwrap_or_else(|| PathBuf::from(self.install_dir_text.trim()));
        ui.label(
            egui::RichText::new("Remove Hyperfetch from this computer?")
                .size(15.0)
                .strong()
                .color(p.text_primary),
        );
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(format!("Install folder: {}", dir.display()))
                .size(12.0)
                .monospace()
                .color(p.accent_cyan),
        );
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(
                "• Running Hyperfetch processes in this folder will be stopped.\n\
                 • Program binaries, shortcuts, and browser native host keys will be removed.\n\
                 • Your queue (downloads.json) and settings (config.json) will be kept intact.",
            )
            .size(12.0)
            .color(p.text_secondary),
        );
    }

    fn draw_running(&self, ui: &mut egui::Ui, p: &theme::Palette, was_uninstall: bool) {
        let title = if was_uninstall {
            "Uninstalling Hyperfetch..."
        } else {
            "Installing Hyperfetch..."
        };
        ui.label(
            egui::RichText::new(title)
                .size(15.0)
                .strong()
                .color(p.text_primary),
        );
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(format!("Target: {}", self.install_dir_text.trim()))
                .size(11.5)
                .color(p.text_secondary),
        );
        ui.add_space(16.0);

        let elapsed = self
            .started_at
            .map(|t| t.elapsed().as_secs_f32())
            .unwrap_or(0.3);
        let ratio = (0.25 + (elapsed * 0.45) % 0.72).clamp(0.15, 0.96);
        let (bar_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 12.0), Sense::hover());
        widgets::gradient_meter(
            ui.painter(),
            bar_rect,
            ratio,
            p.accent_cyan,
            p.accent_purple,
            p.bg_elevated,
            Some(p.border_subtle),
        );

        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(if was_uninstall {
                "Cleaning up binaries, shortcuts, and registry entries..."
            } else {
                "Extracting embedded payload, icons, and browser bridge configuration..."
            })
            .size(11.5)
            .color(p.text_muted),
        );
    }

    fn draw_done(&mut self, ui: &mut egui::Ui, p: &theme::Palette, ok: bool, was_uninstall: bool) {
        ui.horizontal(|ui| {
            let (badge_rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            icons::draw_icon(
                ui.painter(),
                badge_rect,
                if ok { "finished" } else { "stop" },
                if ok { p.accent_success } else { p.accent_danger },
            );
            let headline = match (ok, was_uninstall) {
                (true, false) => "Hyperfetch installed successfully!",
                (true, true) => "Hyperfetch uninstalled successfully.",
                (false, false) => "Installation failed",
                (false, true) => "Uninstall encountered an error",
            };
            ui.label(
                egui::RichText::new(headline)
                    .size(15.0)
                    .strong()
                    .color(if ok { p.text_primary } else { p.accent_danger }),
            );
        });

        ui.add_space(8.0);

        // Log eksekusi di kartu gelap berscroll.
        egui::Frame::new()
            .fill(p.bg_canvas)
            .stroke(Stroke::new(1.0, p.border_subtle))
            .corner_radius(8.0)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .max_height(68.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for line in &self.log_lines {
                            ui.label(
                                egui::RichText::new(line)
                                    .size(10.5)
                                    .monospace()
                                    .color(p.text_secondary),
                            );
                        }
                    });
            });

        if ok && !was_uninstall {
            let install_dir = PathBuf::from(self.install_dir_text.trim());
            let ext_dir = install_dir.join("extension");
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(p.bg_canvas)
                .stroke(Stroke::new(1.0, p.border_subtle))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        egui::RichText::new("Google Chrome Extension Setup")
                            .size(11.5)
                            .strong()
                            .color(p.text_primary),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new(format!(
                            "1. Open chrome://extensions -> toggle Developer mode (top-right)\n2. Click 'Load unpacked' and choose: {}",
                            ext_dir.display()
                        ))
                        .size(10.5)
                        .color(p.text_secondary),
                    );
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        let copy_btn = egui::Button::new(
                            egui::RichText::new("Copy chrome://extensions")
                                .size(11.0)
                                .color(p.text_primary),
                        )
                        .fill(p.bg_elevated)
                        .stroke(Stroke::new(1.0, p.border_subtle))
                        .corner_radius(7.0);
                        if ui.add(copy_btn).clicked() {
                            ui.ctx().copy_text("chrome://extensions".to_string());
                        }

                        let ext_btn = egui::Button::new(
                            egui::RichText::new("Open extension\\ Folder")
                                .size(11.0)
                                .color(p.text_primary),
                        )
                        .fill(p.bg_elevated)
                        .stroke(Stroke::new(1.0, p.border_subtle))
                        .corner_radius(7.0);
                        if ui.add(ext_btn).clicked() {
                            let target = if ext_dir.is_dir() { &ext_dir } else { &install_dir };
                            let _ = Command::new("explorer.exe").arg(target).spawn();
                        }

                        let open_btn = egui::Button::new(
                            egui::RichText::new("Open Folder")
                                .size(11.0)
                                .color(p.text_primary),
                        )
                        .fill(p.bg_elevated)
                        .stroke(Stroke::new(1.0, p.border_subtle))
                        .corner_radius(7.0);
                        if ui.add(open_btn).clicked() {
                            let _ = Command::new("explorer.exe").arg(&install_dir).spawn();
                        }
                    });
                });
            ui.add_space(6.0);
            hf_checkbox(ui, p, &mut self.launch_after_finish, "Launch Hyperfetch now");
        }
    }

    fn draw_footer(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                match self.screen {
                    Screen::InstallConfig => {
                        let can_install = self.payload.is_some()
                            && !self.install_dir_text.trim().is_empty();
                        if gradient_action_button(ui, p, "Install Hyperfetch", can_install)
                            .clicked()
                            && can_install
                        {
                            self.start_install();
                        }
                        ui.add_space(8.0);
                        if ghost_button(ui, p, "Cancel").clicked() {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    Screen::UninstallConfirm => {
                        let (base, _hover, fg) =
                            widgets::button_colors(widgets::ButtonKind::Danger, p);
                        let btn = egui::Button::new(
                            egui::RichText::new("Uninstall").size(12.5).color(fg),
                        )
                        .fill(base)
                        .corner_radius(17.0)
                        .min_size(vec2(124.0, 34.0));
                        if ui.add(btn).clicked() {
                            self.start_uninstall();
                        }
                        ui.add_space(8.0);
                        if ghost_button(ui, p, "Cancel").clicked() {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    Screen::Running { .. } => {
                        let btn = egui::Button::new(
                            egui::RichText::new("Working...")
                                .size(12.0)
                                .color(p.text_muted),
                        )
                        .fill(p.bg_elevated)
                        .corner_radius(17.0)
                        .min_size(vec2(124.0, 34.0));
                        ui.add_enabled(false, btn);
                    }
                    Screen::Done { ok, was_uninstall } => {
                        if gradient_action_button(ui, p, "Finish", true).clicked() {
                            if ok && !was_uninstall && self.launch_after_finish {
                                let main_exe =
                                    PathBuf::from(self.install_dir_text.trim()).join(MAIN_EXE);
                                if main_exe.is_file() {
                                    let _ = Command::new(&main_exe).spawn();
                                }
                            }
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                }
            });
        });
    }

    fn start_install(&mut self) {
        let Some(payload) = self.payload else {
            return;
        };
        let dir = PathBuf::from(self.install_dir_text.trim());
        let opts = InstallOptions {
            desktop_shortcut: self.desktop_shortcut,
            start_menu_shortcut: self.start_menu_shortcut,
            register_browser: self.register_browser,
            autostart: self.autostart,
        };
        let root = registry_root();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.started_at = Some(Instant::now());
        self.screen = Screen::Running {
            was_uninstall: false,
        };
        std::thread::spawn(move || {
            let res = run_install(&dir, &opts, root, Some(payload));
            let _ = tx.send(res);
        });
    }

    fn start_uninstall(&mut self) {
        let hint = self.uninstall_hint.clone().or_else(|| {
            let trimmed = self.install_dir_text.trim();
            (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
        });
        let root = registry_root();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.started_at = Some(Instant::now());
        self.screen = Screen::Running {
            was_uninstall: true,
        };
        std::thread::spawn(move || {
            let res = run_uninstall(hint.as_deref(), root);
            let _ = tx.send(res);
        });
    }
}

fn hf_checkbox(ui: &mut egui::Ui, p: &theme::Palette, checked: &mut bool, label: &str) {
    let w = ui.available_width().max(180.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 24.0), Sense::click());
    if resp.clicked() {
        *checked = !*checked;
    }
    let painter = ui.painter();
    if resp.hovered() {
        painter.rect_filled(rect, 6.0, p.hover_wash);
    }

    let box_rect = Rect::from_center_size(Pos2::new(rect.min.x + 14.0, rect.center().y), vec2(15.0, 15.0));
    if *checked {
        painter.rect_filled(box_rect, 4.0, p.accent_primary);
        icons::draw_icon(painter, box_rect.shrink(2.0), "check", Color32::WHITE);
    } else {
        painter.rect_filled(box_rect, 4.0, p.bg_canvas);
        painter.rect_stroke(
            box_rect,
            4.0,
            Stroke::new(1.0, p.border_strong),
            egui::StrokeKind::Inside,
        );
    }
    painter.text(
        Pos2::new(rect.min.x + 30.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.0),
        if *checked || resp.hovered() {
            p.text_primary
        } else {
            p.text_secondary
        },
    );
}

fn gradient_action_button(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let w = (label.len() as f32 * 7.5 + 36.0).max(128.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 34.0), sense);
    let hovered = enabled && resp.hovered();
    let painter = ui.painter();
    let radius = 17.0;

    if enabled {
        let left = if hovered {
            widgets::brighten(p.accent_cyan, 0.10)
        } else {
            p.accent_cyan
        };
        let right = if hovered {
            widgets::brighten(p.accent_purple, 0.10)
        } else {
            p.accent_purple
        };
        icons::paint_gradient_rounded_rect(painter, rect, radius, left, right);
    } else {
        painter.rect_filled(rect, radius, p.bg_elevated);
    }

    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(12.5),
        if enabled { Color32::WHITE } else { p.text_muted },
    );
    resp
}

fn ghost_button(ui: &mut egui::Ui, p: &theme::Palette, label: &str) -> egui::Response {
    let btn = egui::Button::new(egui::RichText::new(label).size(12.0).color(p.text_secondary))
        .fill(p.bg_elevated)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(17.0)
        .min_size(vec2(88.0, 34.0));
    ui.add(btn)
}

fn theme_pill_button(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    icon_name: &str,
    label: &str,
) -> egui::Response {
    let w = (label.len() as f32 * 6.8 + 38.0).max(72.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::click());
    let hovered = resp.hovered();
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        13.0,
        if hovered { p.hover_wash } else { p.bg_surface },
    );
    painter.rect_stroke(
        rect,
        13.0,
        Stroke::new(1.0, if hovered { p.border_strong } else { p.border_subtle }),
        egui::StrokeKind::Inside,
    );
    let icon_rect = Rect::from_center_size(Pos2::new(rect.min.x + 14.0, rect.center().y), vec2(12.0, 12.0));
    icons::draw_icon(painter, icon_rect, icon_name, p.text_secondary);
    painter.text(
        Pos2::new(rect.min.x + 26.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(11.0),
        p.text_secondary,
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn parse_gui_launch_empty_args_follows_exe_name() {
        assert_eq!(
            parse_gui_launch(&[], "HyperFetch_Setup.exe"),
            Some(WizardMode::Install)
        );
        assert_eq!(
            parse_gui_launch(&[], "setup.exe"),
            Some(WizardMode::Install)
        );
        assert_eq!(
            parse_gui_launch(&[], "Uninstall_HyperFetch.exe"),
            Some(WizardMode::Uninstall(None))
        );
    }

    #[test]
    fn parse_gui_launch_uninstall_without_silent_opens_gui() {
        assert_eq!(
            parse_gui_launch(&s(&["--uninstall"]), "Uninstall_HyperFetch.exe"),
            Some(WizardMode::Uninstall(None))
        );
        assert_eq!(
            parse_gui_launch(
                &s(&["--uninstall", "--dir=C:\\Custom\\HyperFetch"]),
                "HyperFetch_Setup.exe"
            ),
            Some(WizardMode::Uninstall(Some(PathBuf::from(
                r"C:\Custom\HyperFetch"
            ))))
        );
    }

    #[test]
    fn parse_gui_launch_keeps_cli_flags_headless() {
        for cli in [
            vec!["--silent"],
            vec!["/S"],
            vec!["--uninstall", "--silent"],
            vec!["--pack-payload", "out.zip"],
            vec!["--gen-icon"],
            vec!["--capture-preview", "preview.jpg"],
            vec!["--help"],
        ] {
            assert_eq!(
                parse_gui_launch(&s(&cli), "HyperFetch_Setup.exe"),
                None,
                "CLI flag {cli:?} harus tetap headless"
            );
        }
    }

    /// Runs one headless frame and discards texture deltas: epaint panics when a
    /// `TexturesDelta` with unapplied deltas is dropped, and tests have no renderer.
    fn run_frame(
        ctx: &egui::Context,
        raw: egui::RawInput,
        wizard: &mut SetupWizard,
    ) -> egui::FullOutput {
        let mut out = ctx.run_ui(raw, |ui| {
            wizard.draw_in(ui);
        });
        out.textures_delta.clear();
        out
    }

    #[test]
    fn wizard_renders_headless_without_panic() {
        let ctx = egui::Context::default();
        let mut wizard = SetupWizard::new(Some(b"dummy-payload"), WizardMode::Install);
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                vec2(WIZARD_SIZE.0, WIZARD_SIZE.1),
            )),
            ..Default::default()
        };
        let out = run_frame(&ctx, raw, &mut wizard);
        assert!(!out.shapes.is_empty(), "wizard harus merender shape egui");
    }

    #[test]
    fn wizard_install_config_and_done_fit_inside_viewport() {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                vec2(WIZARD_SIZE.0, WIZARD_SIZE.1),
            )),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut wizard = SetupWizard::new(Some(b"dummy-payload"), WizardMode::Install);
        let out_cfg = run_frame(&ctx, raw.clone(), &mut wizard);
        let max_y_cfg = out_cfg
            .shapes
            .iter()
            .map(|s| s.shape.visual_bounding_rect().max.y)
            .fold(0.0_f32, f32::max);
        assert!(
            max_y_cfg <= WIZARD_SIZE.1 + 1.0,
            "InstallConfig meluap ke luar 480px: max_y={max_y_cfg}"
        );

        // Uji klik pada tombol "Install Hyperfetch" di footer kanan bawah tidak tertutup header.
        let ctx_click = egui::Context::default();
        let mut clicked = SetupWizard::new(Some(b"dummy-payload"), WizardMode::Install);
        let _ = run_frame(&ctx_click, raw.clone(), &mut clicked);
        let mut click_raw = raw.clone();
        let install_pos = Pos2::new(WIZARD_SIZE.0 - 90.0, WIZARD_SIZE.1 - 36.0);
        click_raw.events = vec![
            egui::Event::PointerMoved(install_pos),
            egui::Event::PointerButton {
                pos: install_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: install_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let _ = run_frame(&ctx_click, click_raw, &mut clicked);
        assert!(
            !matches!(clicked.screen, Screen::InstallConfig),
            "Tombol Install Hyperfetch di kanan bawah harus bisa diklik"
        );

        let ctx_done = egui::Context::default();
        let mut done_wizard = SetupWizard::new(Some(b"dummy-payload"), WizardMode::Install);
        done_wizard.screen = Screen::Done {
            ok: true,
            was_uninstall: false,
        };
        done_wizard.log_lines = vec![
            "Extracted HyperFetch.exe".to_string(),
            "Registered browser native bridge host".to_string(),
        ];
        let out_done = run_frame(&ctx_done, raw, &mut done_wizard);
        let max_y_done = out_done
            .shapes
            .iter()
            .map(|s| s.shape.visual_bounding_rect().max.y)
            .fold(0.0_f32, f32::max);
        assert!(
            max_y_done <= WIZARD_SIZE.1 + 1.0,
            "Screen::Done meluap ke luar 480px: max_y={max_y_done}"
        );
    }
}
