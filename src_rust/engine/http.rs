//! Satu client HTTP bersama untuk engine (kontrak "Global Constraints" Task 1).
//!
//! **Jangan pernah** membangun `reqwest::Client` di modul engine lain — pakai
//! [`build_client`]. Alasan: auto-decompress reqwest menghapus header
//! `Content-Encoding` dan menggeser offset byte, merusak multi-segment `Range` dan
//! membuat aturan engine "coded entity -> single stream" tidak pernah terpicu.
//! Karena itu client mematikan gzip/deflate (`.no_gzip().no_deflate()`) dan mengirim
//! `Accept-Encoding: identity` di setiap request, plus timeout 25 detik per request
//! (paritas `CreateWebRequest` C#).

use std::error::Error as _;
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderValue, ACCEPT_ENCODING};
use reqwest::Client;

/// Nilai `Accept-Encoding` yang dikirim setiap request engine. Server yang jujur
/// membalas entitas identity; server yang mengabaikannya akan tetap di-dekode manual
/// oleh runner sehingga offset byte range tetap benar.
pub const ACCEPT_ENCODING_IDENTITY: &str = "identity";

/// Timeout connect & idle read per operasi (detik). Paritas `CreateWebRequest` C#
/// (`Timeout = 25000` ms per operasi baca/koneksi, bukan batas total seumur transfer).
pub const REQUEST_TIMEOUT_SECS: u64 = 25;

/// Ukuran maksimal koneksi idle per host di pool keep-alive bersama agar
/// worker segmen bisa menggunakan ulang soket TCP/TLS secara langsung.
const POOL_MAX_IDLE_PER_HOST: usize = 64;
/// Masa simpan koneksi idle di pool sebelum ditutup (detik).
const POOL_IDLE_TIMEOUT_SECS: u64 = 90;
/// Interval TCP keepalive agar soket pool tidak diputus diam-diam oleh NAT/router.
const TCP_KEEPALIVE_SECS: u64 = 30;

/// Client HTTP tunggal engine: satu koneksi pool HTTP/1.1 khusus per-worker,
/// `TCP_NODELAY`, keepalive, `.no_gzip().no_deflate()`, `Accept-Encoding: identity`
/// sebagai header default, plus connect & idle read timeout 25 detik.
///
/// `.http1_only()` (sejalan dengan mesin unduh multi-koneksi seperti IDM/MDM) mencegah
/// ALPN HTTP/2 memadatkan seluruh 8–32 segmen ke dalam satu soket TCP tunggal yang rentan
/// stall / congestion collapse bersama ketika terjadi paket hilang.
///
/// Semua request engine (probe, single-stream, segmen range) **wajib** dibangun lewat
/// helper ini.
pub fn build_client() -> Client {
    let mut default_headers = HeaderMap::new();
    default_headers.insert(ACCEPT_ENCODING, HeaderValue::from_static(ACCEPT_ENCODING_IDENTITY));

    Client::builder()
        .http1_only()
        .tcp_nodelay(true)
        .tcp_keepalive(Some(Duration::from_secs(TCP_KEEPALIVE_SECS)))
        .pool_max_idle_per_host(POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(Some(Duration::from_secs(POOL_IDLE_TIMEOUT_SECS)))
        .no_gzip()
        .no_deflate()
        .default_headers(default_headers)
        .connect_timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .read_timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .build()
        .expect("reqwest::Client build tidak boleh gagal (konfigurasi statis)")
}

/// Rangkum `reqwest::Error` berikut rantai penyebabnya (`source`) agar error transport/timeout
/// tengah stream tidak berhenti pada teks generik `"error decoding response body"`.
pub fn describe_reqwest_error(err: &reqwest::Error) -> String {
    let mut parts = vec![err.to_string()];
    let mut cur: Option<&(dyn std::error::Error + 'static)> = err.source();
    while let Some(src) = cur {
        let s = src.to_string();
        if !s.is_empty() && !parts.iter().any(|p| p == &s) {
            parts.push(s);
        }
        cur = src.source();
    }
    let joined = parts.join(": ");
    if err.is_timeout() && !joined.to_ascii_lowercase().contains("timed out") {
        format!("Request timed out: {joined}")
    } else {
        joined
    }
}
