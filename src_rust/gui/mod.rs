//! GUI HyperFetch (egui/eframe) — Tahap C.
//!
//! Modul `theme` memuat token palet/radius/status (port `src/DarkTheme.cs`); `viewmodel`
//! aturan UI murni; `widgets`/`table`/`task_window`/`dialogs` menggambar; `icon` + `tray`
//! notification area; `app` root egui (layout, tray polling, `--tray`). `capture` masuk pada
//! Task 10.

pub mod theme;
pub mod icons;
pub mod viewmodel;
pub mod widgets;
pub mod table;
pub mod task_window;
pub mod dialogs;
pub mod icon;
pub mod tray;
pub mod app;
pub mod platform;
pub mod setup_wizard;
pub mod capture;
