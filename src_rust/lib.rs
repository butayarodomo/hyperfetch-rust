//! HyperFetch engine — port Rust dari implementasi C# (`src/`), byte-compatible.
//! Tahap A: models, format, integrity, pe, limiter, storage, engine.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod app;
pub mod bridge;
pub mod engine;
pub mod extension;
pub mod format;
pub mod gui;
pub mod host;
pub mod install;
pub mod integrity;
pub mod limiter;
pub mod models;
pub mod pe;
pub mod storage;
