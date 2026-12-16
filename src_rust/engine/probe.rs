//! Probe server: dukungan byte-range, validator, dan digest.
//!
//! Port dari `src/DownloadEngine.cs`:
//! - `ProbeServer` (baris 292-395)
//! - `TryParseContentRange` (baris 442-473)
//! - `HasNonIdentityContentCoding` (baris 396-402)
//!
//! Probe mengirim satu permintaan `Range: bytes=0-0` (via `engine::http::build_client()` +
//! `Accept-Encoding: identity`). Dukungan range hanya dipercaya bila jawabannya 206
//! dengan `Content-Range` mulai di byte 0 dan total usable — header `Accept-Ranges: bytes`
//! saja tidak cukup (CDN Proton menjawab 206 untuk `bytes=0-0` tetapi mengabaikan `Range`
//! pada permintaan segmen sungguhan). Kegagalan probe (416/400/405/koneksi) BUKAN error:
//! run lanjut sebagai satu koneksi.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT_ENCODING, RANGE};
use reqwest::Client;

use crate::engine::error::{
    is_retryable, parse_retry_after_seconds, wait_before_retry, EngineError, HttpStatusError,
};
use crate::engine::http::ACCEPT_ENCODING_IDENTITY;
use crate::format::{
    extract_file_name_from_uri, file_name_from_content_disposition, sanitize_file_name,
};
use crate::integrity::{HashExpectation, ServerDigest};

/// Range byte minimum untuk membuktikan dukungan range (paritas `CreateWebRequest(url, 0, 0)`).
const PROBE_RANGE: &str = "bytes=0-0";

/// Hasil satu probe server (port `ProbeServer` C#).
#[derive(Debug, Clone)]
pub struct ProbeResult {
    /// Status HTTP jawaban probe (`0` bila koneksi probe gagal).
    pub status: u16,
    /// Ukuran total byte entity: dari `Content-Range` (206) atau `Content-Length` (200).
    /// `None` bila tak diketahui atau entity di-coding (offset byte tak bermakna).
    pub total_bytes: Option<i64>,
    /// `true` HANYA bila status 206 dan `Content-Range` mulai di byte 0 dengan total usable.
    pub supports_range: bool,
    /// ETag kuat (ETag lemah `W/...` **tidak** diambil).
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// Nama file dari `Content-Disposition`, fallback dari URL.
    pub file_name: Option<String>,
    /// Digest yang diumumkan server (`source = "server"`).
    pub digest: Option<HashExpectation>,
    /// `Content-Encoding` non-identity (mis. "gzip"); `Some` → range tidak bisa dipakai.
    pub content_coding: Option<String>,
    /// URL final setelah redirect.
    pub final_url: String,
    /// Alamat IP remote server hasil koneksi aktual.
    pub server_ip: Option<String>,
    /// Lokasi server awal (CDN PoP / Localhost / Host+IP).
    pub server_location: Option<String>,
    /// Apakah [`Self::server_location`] sudah berisi wilayah/PoP (tidak perlu lookup GeoIP).
    pub location_resolved: bool,
    /// Latensi handshake/TTFB probe HTTP (milidetik).
    pub latency_ms: Option<u32>,
}

impl ProbeResult {
    /// Hasil saat koneksi probe gagal / tak ada jawaban sama sekali: tanpa bukti range,
    /// tanpa ukuran. Run tetap lanjut sebagai satu koneksi (jangan error).
    fn unavailable(final_url: String) -> Self {
        let host = url::Url::parse(&final_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string));
        let server_location = format_server_location(None, host.as_deref(), None);
        Self {
            status: 0,
            total_bytes: None,
            supports_range: false,
            etag: None,
            last_modified: None,
            file_name: None,
            digest: None,
            content_coding: None,
            final_url,
            server_ip: None,
            server_location,
            location_resolved: false,
            latency_ms: None,
        }
    }
}

/// Hasil mentah satu respons yang sudah dipanen: validator, digest, nama, dan bagian
/// `Content-Range`/`Content-Length` yang menentukan dukungan range.
struct Capture {
    status: u16,
    content_length: Option<i64>,
    range_start: Option<i64>,
    range_total: Option<i64>,
    etag: Option<String>,
    last_modified: Option<String>,
    file_name: Option<String>,
    digest: Option<HashExpectation>,
    content_coding: Option<String>,
    final_url: String,
    server_ip: Option<String>,
    server_location: Option<String>,
    location_resolved: bool,
    latency_ms: Option<u32>,
}

impl Capture {
    fn from_response(resp: &reqwest::Response, latency_ms: Option<u32>) -> Self {
        let headers = resp.headers();
        let hstr = |name: &str| -> Option<String> {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };

        let content_length = hstr("content-length").and_then(|v| v.trim().parse::<i64>().ok());

        let (range_start, range_total) = match hstr("content-range") {
            Some(cr) => {
                let (start, _end, total) = try_parse_content_range(&cr);
                (start, total)
            }
            None => (None, None),
        };

        // Coding non-identity (paritas `HasNonIdentityContentCoding`): simpan bentuk
        // huruf kecil agar perbandingan di runner stabil.
        let content_coding = hstr("content-encoding").and_then(|c| {
            let lower = c.trim().to_ascii_lowercase();
            if lower.is_empty() || lower == "identity" || lower == "none" {
                None
            } else {
                Some(lower)
            }
        });

        // ETag lemah (`W/"..."`) tidak boleh dipakai untuk resume.
        let etag = hstr("etag").and_then(|v| {
            let v = v.trim().to_string();
            if v.is_empty() || v.starts_with("W/") || v.starts_with("w/") {
                None
            } else {
                Some(v)
            }
        });

        let last_modified = hstr("last-modified").filter(|v| !v.trim().is_empty());

        let file_name = hstr("content-disposition")
            .and_then(|cd| file_name_from_content_disposition(&cd))
            .map(|name| sanitize_file_name(&name))
            .or_else(|| Some(extract_file_name_from_uri(resp.url())));

        let digest_headers: Vec<(String, String)> = headers
            .iter()
            .filter_map(|(n, v)| v.to_str().ok().map(|s| (n.as_str().to_string(), s.to_string())))
            .collect();
        let pop_geo = pop_location_from_headers(&digest_headers);
        let digest = ServerDigest::from_headers(&digest_headers);
        let server_ip = resp.remote_addr().map(|a| a.ip().to_string());
        let host = resp.url().host_str();
        let server_location =
            format_server_location(pop_geo, host, server_ip.as_deref());
        let location_resolved = pop_geo.is_some()
            || server_ip
                .as_deref()
                .map(|ip| !is_public_ip(ip))
                .unwrap_or(false);

        Self {
            status: resp.status().as_u16(),
            content_length,
            range_start,
            range_total,
            etag,
            last_modified,
            file_name,
            digest,
            content_coding,
            final_url: resp.url().to_string(),
            server_ip,
            server_location,
            location_resolved,
            latency_ms,
        }
    }

    /// Ukuran total yang bisa dipakai dari satu respons: `Content-Range` (bila 206 dan range
    /// mulai di byte 0) atau `Content-Length` (HANYA pada status 200 OK — pada 206 `Content-Length`
    /// adalah panjang irisan 1-byte, dan pada 4xx/5xx adalah panjang halaman error).
    /// Entity di-coding → `None`.
    fn usable_total(&self) -> Option<i64> {
        if self.content_coding.is_some() {
            return None;
        }
        if self.status == 206 && self.range_start == Some(0) {
            if let Some(t) = self.range_total {
                if t > 0 {
                    return Some(t);
                }
            }
        }
        if self.status == 200 {
            return self.content_length.filter(|c| *c > 0);
        }
        None
    }

    fn into_result(self, total_bytes: Option<i64>, supports_range: bool) -> ProbeResult {
        ProbeResult {
            status: self.status,
            total_bytes,
            supports_range,
            etag: self.etag,
            last_modified: self.last_modified,
            file_name: self.file_name,
            digest: self.digest,
            content_coding: self.content_coding,
            final_url: self.final_url,
            server_ip: self.server_ip,
            server_location: self.server_location,
            location_resolved: self.location_resolved,
            latency_ms: self.latency_ms,
        }
    }
}

/// Probe server: satu GET ber-`Range: bytes=0-0`, sampai `attempts` percobaan, retry
/// hanya untuk transient (429/408/5xx/timeout/reset menurut [`crate::engine::error`]).
///
/// Tidak pernah gagal karena server pelit range: 416/400/405 atau koneksi yang gagal
/// hanya berarti `supports_range = false`, dan run lanjut sebagai satu koneksi.
pub async fn probe(
    client: &Client,
    url: &str,
    headers: &HashMap<String, String>,
    attempts: u32,
) -> Result<ProbeResult, EngineError> {
    let attempts = attempts.max(1);

    for attempt in 1..=attempts {
        let (resp, latency_ms) = match send_ranged(client, url, headers).await {
            Ok(pair) => pair,
            Err(err) => {
                // Koneksi probe gagal: coba lagi bila transient, kalau tidak serahkan.
                if is_retryable(&err) && attempt < attempts {
                    wait_before_retry(&err, attempt).await;
                    continue;
                }
                return Ok(ProbeResult::unavailable(url.to_string()));
            }
        };

        let status = resp.status().as_u16();

        // 429/408/5xx layak dicoba lagi sebelum range dituliskan off; 416/400/405 tidak
        // akan berubah, jadi langsung dipanen.
        if status >= 400 {
            let err = http_status_error(&resp);
            if is_retryable(&err) && attempt < attempts {
                wait_before_retry(&err, attempt).await;
                continue;
            }
        }

        let capture = Capture::from_response(&resp, Some(latency_ms));

        let verified = capture.status == 206
            && capture.content_coding.is_none()
            && capture.range_start == Some(0)
            && capture.range_total.map(|t| t > 0).unwrap_or(false);

        if verified {
            let total = capture.range_total;
            return Ok(capture.into_result(total, true));
        }

        // Range tidak terbukti. Bila ukuran belum diketahui (mis. 416 atau 206 `bytes 0-0/*`),
        // ambil total + metadata dari satu permintaan tanpa `Range` — masih satu koneksi juga.
        if capture.usable_total().is_none() && capture.content_coding.is_none() {
            if let Ok((plain, plain_ms)) = send_plain(client, url, headers).await {
                if plain.status().as_u16() == 200 {
                    let mut harvested = Capture::from_response(&plain, Some(plain_ms));
                    let total = harvested.usable_total().or_else(|| {
                        if harvested.content_coding.is_none() {
                            capture.range_total.filter(|t| *t > 0)
                        } else {
                            None
                        }
                    });
                    // Status yang dilaporkan adalah status jawaban probe yang sebenarnya.
                    harvested.status = capture.status;
                    return Ok(harvested.into_result(total, false));
                }
            }
        }

        let total = capture.usable_total().or_else(|| {
            if capture.status == 416 && capture.content_coding.is_none() {
                capture.range_total.filter(|t| *t > 0)
            } else {
                None
            }
        });
        return Ok(capture.into_result(total, false));
    }

    // Semua percobaan habis lewat retry transient: tanpa bukti range, jangan error.
    Ok(ProbeResult::unavailable(url.to_string()))
}

/// GET ber-`Range: bytes=0-0` dengan `Accept-Encoding: identity` + header kustom.
async fn send_ranged(
    client: &Client,
    url: &str,
    headers: &HashMap<String, String>,
) -> Result<(reqwest::Response, u32), EngineError> {
    let mut rb = client
        .get(url)
        .timeout(Duration::from_secs(crate::engine::http::REQUEST_TIMEOUT_SECS))
        .header(ACCEPT_ENCODING, ACCEPT_ENCODING_IDENTITY)
        .header(RANGE, PROBE_RANGE);
    for (name, value) in headers {
        rb = rb.header(name.as_str(), value.as_str());
    }
    let started = Instant::now();
    let resp = rb
        .send()
        .await
        .map_err(|e| EngineError::Other(crate::engine::http::describe_reqwest_error(&e)))?;
    let latency_ms = started.elapsed().as_millis().clamp(1, u32::MAX as u128) as u32;
    Ok((resp, latency_ms))
}

/// GET tanpa `Range` (untuk memanen ukuran dari server yang menolak range).
async fn send_plain(
    client: &Client,
    url: &str,
    headers: &HashMap<String, String>,
) -> Result<(reqwest::Response, u32), EngineError> {
    let mut rb = client
        .get(url)
        .timeout(Duration::from_secs(crate::engine::http::REQUEST_TIMEOUT_SECS))
        .header(ACCEPT_ENCODING, ACCEPT_ENCODING_IDENTITY);
    for (name, value) in headers {
        rb = rb.header(name.as_str(), value.as_str());
    }
    let started = Instant::now();
    let resp = rb
        .send()
        .await
        .map_err(|e| EngineError::Other(crate::engine::http::describe_reqwest_error(&e)))?;
    let latency_ms = started.elapsed().as_millis().clamp(1, u32::MAX as u128) as u32;
    Ok((resp, latency_ms))
}

/// Bungkus jawaban non-2xx jadi `EngineError::Http`, termasuk `Retry-After` mentah.
pub(crate) fn http_status_error(resp: &reqwest::Response) -> EngineError {
    let status = resp.status().as_u16();
    let message = resp
        .status()
        .canonical_reason()
        .unwrap_or("")
        .to_string();
    let retry_after_seconds = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(parse_retry_after_seconds)
        .unwrap_or(0);
    EngineError::Http(HttpStatusError {
        status,
        message,
        retry_after_seconds,
    })
}

/// Port `TryParseContentRange` C# + RFC 9110 §14.4 unsatisfied-range (`bytes */12345`):
/// `(start, end, total)`, tiap bagian `None` bila tak terbaca. `end` boleh `None`
/// (mis. `bytes 0-0/*`); `total` hanya diisi bila `> 0`.
pub fn try_parse_content_range(raw: &str) -> (Option<i64>, Option<i64>, Option<i64>) {
    let value = raw.trim();
    let value = match value.get(..5) {
        Some(prefix) if prefix.eq_ignore_ascii_case("bytes") => value[5..].trim(),
        _ => value,
    };

    let Some(slash) = value.rfind('/') else {
        return (None, None, None);
    };
    let range_part = value[..slash].trim();
    let total_part = value[slash + 1..].trim();
    let total = total_part.parse::<i64>().ok().filter(|t| *t > 0);

    if range_part == "*" {
        return (None, None, total);
    }

    let Some(dash) = range_part.find('-') else {
        return (None, None, None);
    };
    let Ok(start) = range_part[..dash].trim().parse::<i64>() else {
        return (None, None, None);
    };

    let end = range_part[dash + 1..].trim().parse::<i64>().ok();

    (Some(start), end, total)
}

/// Pemetaan kode PoP IATA datacenter CDN (`cf-ray`, `x-amz-cf-pop`, `x-served-by`).
fn pop_city_for_code(code: &str) -> Option<&'static str> {
    match code.to_ascii_uppercase().as_str() {
        "CGK" => Some("Jakarta, Indonesia"),
        "SUB" => Some("Surabaya, Indonesia"),
        "SIN" => Some("Singapore"),
        "KUL" => Some("Kuala Lumpur, Malaysia"),
        "BKK" => Some("Bangkok, Thailand"),
        "HKG" => Some("Hong Kong"),
        "TPE" => Some("Taipei, Taiwan"),
        "NRT" | "HND" => Some("Tokyo, Japan"),
        "KIX" => Some("Osaka, Japan"),
        "ICN" => Some("Seoul, South Korea"),
        "BOM" => Some("Mumbai, India"),
        "MAA" => Some("Chennai, India"),
        "DEL" => Some("New Delhi, India"),
        "SYD" => Some("Sydney, Australia"),
        "MEL" => Some("Melbourne, Australia"),
        "LHR" => Some("London, UK"),
        "AMS" => Some("Amsterdam, Netherlands"),
        "FRA" => Some("Frankfurt, Germany"),
        "CDG" => Some("Paris, France"),
        "SJC" | "SFO" => Some("San Jose, US"),
        "LAX" => Some("Los Angeles, US"),
        "SEA" => Some("Seattle, US"),
        "ORD" => Some("Chicago, US"),
        "IAD" => Some("Ashburn, US"),
        "DFW" => Some("Dallas, US"),
        "EWR" | "JFK" => Some("New York, US"),
        "MIA" => Some("Miami, US"),
        "ATL" => Some("Atlanta, US"),
        "YYZ" => Some("Toronto, Canada"),
        "GRU" => Some("Sao Paulo, Brazil"),
        _ => None,
    }
}

/// Deteksi lokasi edge CDN dari header HTTP (`cf-ray`, `x-amz-cf-pop`, `x-served-by`).
pub fn pop_location_from_headers(headers: &[(String, String)]) -> Option<&'static str> {
    for (name, val) in headers {
        let key = name.trim().to_ascii_lowercase();
        let trimmed = val.trim();
        if key == "cf-ray" {
            if let Some((_, code)) = trimmed.rsplit_once('-') {
                let code: String = code.chars().take(3).collect();
                if let Some(city) = pop_city_for_code(&code) {
                    return Some(city);
                }
            }
        } else if key == "x-amz-cf-pop" {
            let code: String = trimmed.chars().take(3).collect();
            if let Some(city) = pop_city_for_code(&code) {
                return Some(city);
            }
        } else if key == "x-served-by" {
            if let Some((_, tail)) = trimmed.rsplit_once('-') {
                let code: String = tail.chars().take(3).collect();
                if let Some(city) = pop_city_for_code(&code) {
                    return Some(city);
                }
            }
        }
    }
    None
}

/// `true` bila `ip_str` adalah alamat IP publik (bukan loopback/privat/link-local).
pub fn is_public_ip(ip_str: &str) -> bool {
    let Ok(ip) = ip_str.trim().parse::<IpAddr>() else {
        return false;
    };
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast())
        }
        IpAddr::V6(v6) => {
            let s0 = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s0 & 0xfe00) == 0xfc00
                || (s0 & 0xffc0) == 0xfe80)
        }
    }
}

/// Format teks lokasi server yang ringkas untuk ditampilkan di jendela task unduhan.
pub fn format_server_location(
    geo_or_pop: Option<&str>,
    host: Option<&str>,
    ip: Option<&str>,
) -> Option<String> {
    let geo = geo_or_pop.map(str::trim).filter(|s| !s.is_empty());
    let host = host.map(str::trim).filter(|s| !s.is_empty());
    let ip = ip.map(str::trim).filter(|s| !s.is_empty());

    if let Some(ip_str) = ip {
        if let Ok(parsed) = ip_str.parse::<IpAddr>() {
            if parsed.is_loopback() {
                return Some(format!("Localhost ({ip_str})"));
            }
            if !is_public_ip(ip_str) {
                return Some(format!("Local Network ({ip_str})"));
            }
        }
    }

    let endpoint = match (host, ip) {
        (Some(h), Some(i)) if !h.eq_ignore_ascii_case(i) => Some(format!("{h} ({i})")),
        (Some(h), _) => Some(h.to_string()),
        (None, Some(i)) => Some(i.to_string()),
        (None, None) => None,
    };

    match (geo, endpoint) {
        (Some(loc), Some(ep)) => Some(format!("{loc} · {ep}")),
        (Some(loc), None) => Some(loc.to_string()),
        (None, Some(ep)) => Some(ep),
        (None, None) => None,
    }
}

/// Batas atas entri cache GeoIP agar memori selalu terikat (maks 512 entri).
pub const MAX_GEO_CACHE_ENTRIES: usize = 512;

struct BoundedGeoCache {
    map: HashMap<String, Option<String>>,
    order: VecDeque<String>,
}

impl BoundedGeoCache {
    fn new() -> Self {
        Self {
            map: HashMap::with_capacity(64),
            order: VecDeque::with_capacity(64),
        }
    }

    fn get(&mut self, key: &str) -> Option<Option<String>> {
        let val = self.map.get(key).cloned()?;
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_string());
        Some(val)
    }

    fn peek(&self, key: &str) -> Option<Option<String>> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: String, val: Option<String>) {
        if self.map.contains_key(&key) {
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
            self.order.push_back(key.clone());
            self.map.insert(key, val);
            return;
        }
        while self.map.len() >= MAX_GEO_CACHE_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, val);
    }
}

static GEO_CACHE: OnceLock<Mutex<BoundedGeoCache>> = OnceLock::new();

/// Lookup kota + negara untuk IP publik (di-cache per proses maks 512 entri, timeout 900 ms).
pub async fn lookup_geo_location(client: &Client, ip_str: &str) -> Option<String> {
    let trimmed = ip_str.trim();
    if !is_public_ip(trimmed) {
        return None;
    }

    let cache = GEO_CACHE.get_or_init(|| Mutex::new(BoundedGeoCache::new()));
    if let Ok(mut guard) = cache.lock() {
        if let Some(cached) = guard.get(trimmed) {
            return cached;
        }
    }

    let url = format!("https://ipwho.is/{trimmed}");
    let resolved = match client
        .get(&url)
        .timeout(Duration::from_millis(900))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => resp
            .bytes()
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|v| {
                if !v.get("success").and_then(|b| b.as_bool()).unwrap_or(false) {
                    return None;
                }
                let city = v.get("city").and_then(|s| s.as_str()).unwrap_or("").trim();
                let country = v
                    .get("country")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .trim();
                match (city.is_empty(), country.is_empty()) {
                    (false, false) if !city.eq_ignore_ascii_case(country) => {
                        Some(format!("{city}, {country}"))
                    }
                    (_, false) => Some(country.to_string()),
                    (false, true) => Some(city.to_string()),
                    (true, true) => None,
                }
            }),
        _ => None,
    };

    if let Ok(mut guard) = cache.lock() {
        guard.insert(trimmed.to_string(), resolved.clone());
    }
    resolved
}

/// Cek sinkron cache GeoIP yang sudah selesai di background tanpa melakukan request baru.
pub fn cached_geo_location(ip_str: &str) -> Option<String> {
    let cache = GEO_CACHE.get()?;
    cache.lock().ok()?.peek(ip_str.trim()).flatten()
}

/// Helper uji untuk memasukkan entri GeoIP ke cache terikat.
pub fn geo_cache_insert_for_test(ip: &str, loc: Option<String>) {
    let cache = GEO_CACHE.get_or_init(|| Mutex::new(BoundedGeoCache::new()));
    if let Ok(mut guard) = cache.lock() {
        guard.insert(ip.trim().to_string(), loc);
    }
}

/// Jumlah entri cache GeoIP saat ini (selalu `<= MAX_GEO_CACHE_ENTRIES`).
pub fn geo_cache_len() -> usize {
    GEO_CACHE
        .get()
        .and_then(|c| c.lock().ok().map(|g| g.map.len()))
        .unwrap_or(0)
}
