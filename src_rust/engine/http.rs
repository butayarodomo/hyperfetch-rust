//! Satu client HTTP bersama untuk engine (kontrak "Global Constraints" Task 1).
//!
//! **Jangan pernah** membangun `reqwest::Client` di modul engine lain — pakai
//! [`build_client`] atau [`build_client_with_proxy`]. Auto-decompress reqwest dimatikan
//! (`.no_gzip().no_deflate()`) dan `Accept-Encoding: identity` dikirim di setiap request.

use std::error::Error as _;
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderValue, ACCEPT_ENCODING};
use reqwest::{Client, Proxy};

use crate::proxy::{detect_system_proxy, parse_proxy_spec, ProxySpec, Socks5ProxyBridge};

/// Nilai `Accept-Encoding` yang dikirim setiap request engine.
pub const ACCEPT_ENCODING_IDENTITY: &str = "identity";

/// Timeout connect & idle read per operasi (detik).
pub const REQUEST_TIMEOUT_SECS: u64 = 25;

const POOL_MAX_IDLE_PER_HOST: usize = 64;
const POOL_IDLE_TIMEOUT_SECS: u64 = 90;
const TCP_KEEPALIVE_SECS: u64 = 30;

fn base_client_builder() -> reqwest::ClientBuilder {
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
}

/// Client HTTP tunggal engine (tanpa proxy kustom).
pub fn build_client() -> Client {
    base_client_builder()
        .build()
        .expect("reqwest::Client build tidak boleh gagal (konfigurasi statis)")
}

/// Bangun client HTTP dengan dukungan HTTP/HTTPS proxy, SOCKS5 (RFC 1928/1929 via
/// [`Socks5ProxyBridge`]), dan opsi `use_system_proxy`.
pub async fn build_client_with_proxy(
    proxy_url: Option<&str>,
    use_system_proxy: bool,
) -> Result<(Client, Option<Socks5ProxyBridge>), String> {
    let effective = proxy_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            if use_system_proxy {
                detect_system_proxy()
            } else {
                None
            }
        });

    let mut builder = base_client_builder();
    let mut bridge: Option<Socks5ProxyBridge> = None;

    match effective {
        Some(raw) => match parse_proxy_spec(&raw)? {
            ProxySpec::Http {
                url,
                username,
                password,
            } => {
                let mut proxy = Proxy::all(&url).map_err(|e| format!("Invalid HTTP proxy: {e}"))?;
                if let Some(user) = username {
                    proxy = proxy.basic_auth(&user, password.as_deref().unwrap_or(""));
                }
                builder = builder.proxy(proxy);
            }
            ProxySpec::Socks5 {
                host,
                port,
                username,
                password,
            } => {
                let b = Socks5ProxyBridge::start(host, port, username, password)
                    .await
                    .map_err(|e| format!("Failed to start SOCKS5 bridge: {e}"))?;
                let proxy =
                    Proxy::all(b.local_url()).map_err(|e| format!("Invalid SOCKS5 bridge URL: {e}"))?;
                builder = builder.proxy(proxy);
                bridge = Some(b);
            }
        },
        None => {
            if !use_system_proxy {
                builder = builder.no_proxy();
            }
        }
    }

    let client = builder
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))?;
    Ok((client, bridge))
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
