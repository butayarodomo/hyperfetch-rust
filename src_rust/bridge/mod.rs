//! Bridge HTTP lokal HyperFetch (Tahap B).
//!
//! `server` = `LocalApiServer`, server tokio kecil tanpa framework yang membaca request
//! HTTP/1.1 mentah dan memanggil [`crate::app::manager::DownloadManager`].
//! `dashboard` = HTML dashboard dark/light yang diport verbatim dari C#.

pub mod dashboard;
pub mod server;
