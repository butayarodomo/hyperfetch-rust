//! HyperFetch engine — port Rust dari implementasi C# (`src/`), byte-compatible.
//! Tahap A: models, format, integrity, pe, limiter, storage, engine.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod app;
pub mod batch;
pub mod bridge;
pub mod clipboard;
pub mod diagnostics;
pub mod engine;
pub mod extension;
pub mod format;
pub mod gui;
pub mod host;
pub mod host_rules;
pub mod install;
pub mod integrity;
pub mod limiter;
pub mod models;
pub mod network;
pub mod pe;
pub mod postprocess;
pub mod proxy;
pub mod resolvers;
pub mod scheduler;
pub mod storage;
pub mod streaming;
pub mod taskbar;
pub mod updater;
