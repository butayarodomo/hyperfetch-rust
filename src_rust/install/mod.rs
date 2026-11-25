//! Logika pemasangan HyperFetch (Tahap D) — port dari `src_setup/` + `src_installer/` C#.
//!
//! Semua fungsi di sini dirancang supaya bisa diuji tanpa menyentuh sistem nyata:
//! pembuat/pengekstrak payload zip (`payload`), penulis shortcut `.lnk` (`shortcut`),
//! key registry (`registry`), dan penulis ikon (`icon`).
pub mod icon;
pub mod payload;
pub mod registry;
pub mod setup;
pub mod shortcut;
