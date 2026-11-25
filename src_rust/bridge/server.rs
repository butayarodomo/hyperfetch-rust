//! `LocalApiServer` — server HTTP/1.1 minimal di `127.0.0.1:<port>`.
//!
//! Port jalur `LocalApiServer.HandleClient` C# (`src/ExtensionBridge.cs:88-215`, route +
//! body persis). Anatomi:
//! - terima koneksi (satu task per koneksi), baca sampai `\r\n\r\n`, parse baris request
//!   (`METHOD PATH HTTP/1.1`) dan header `Content-Length`, lalu baca body (dipakai Task 3);
//! - balas dengan `Connection: close`, `Content-Length` eksplisit, dan header CORS;
//! - error pada satu koneksi tidak menghentikan loop `accept`.
//!
//! Route yang ada di Task 2:
//! 1. `OPTIONS` apa pun -> `200` body persis `{"ok":true}`;
//! 2. `GET /` atau `GET /dashboard*` -> `200` HTML dari [`crate::bridge::dashboard`];
//! 3. `GET /api/ping|/api/status|/api/downloads` -> `200` `manager.status_payload()`;
//! 4. selain itu -> `404` body persis `{"ok":false,"error":"Not found"}`.
//!
//! `POST /api/downloads` (capture) dan `POST /api/action` juga ditangani di sini (Task 3);
//! body/status persis C# `src/ExtensionBridge.cs:168-205`.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::app::manager::{CaptureRequest, DownloadManager};
use crate::bridge::dashboard::dashboard_html;
use crate::models::AppConfig;

/// Batas header yang diterima (bytes) sebelum koneksi ditutup: jaga-jaga terhadap klien
/// yang tidak pernah mengirim `\r\n\r\n`.
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Body `POST /api/downloads` — paritas `CapturePayload` C# (`src/ExtensionBridge.cs:15-28`).
/// Field camelCase + `default` supaya body parsial (`{}`, `{"url":"..."}`) tetap bisa dibaca.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CapturePayload {
    url: String,
    file_name: Option<String>,
    referer: Option<String>,
    cookies: Option<String>,
    user_agent: Option<String>,
    file_size: i64,
    /// Digest yang sudah diketahui pemanggil (`"sha256:..."`).
    hash: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
}

/// Body `POST /api/action` — paritas `ActionPayload` C#.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct ActionPayload {
    id: String,
    action: String,
}

/// Server HTTP lokal. `cfg` dipertahankan untuk komponen lanjutan (Task 3 memvalidasi host
/// lewat daftar global `AppConfig::is_excluded_host(url, None)`, paritas C# custom list `null`).
pub struct LocalApiServer {
    port: u16,
    manager: Arc<DownloadManager>,
    _config: AppConfig,
}

impl LocalApiServer {
    /// Bangun server pada `port` untuk `manager` (dipakai untuk payload status + aksi).
    pub fn new(port: u16, manager: Arc<DownloadManager>, cfg: AppConfig) -> Self {
        Self {
            port,
            manager,
            _config: cfg,
        }
    }

    /// Coba nyalakan listener + loop `accept`; kembalikan [`Err`] bila bind gagal
    /// (mis. port sudah dipakai) dengan pesan yang menyebut alamat lengkap termasuk port.
    /// Dipakai binary utama supaya port terpakai tidak menghasilkan panic backtrace.
    pub async fn try_start(self) -> std::io::Result<LocalApiServerHandle> {
        let listener = TcpListener::bind(("127.0.0.1", self.port))
            .await
            .map_err(|err| {
                std::io::Error::new(
                    err.kind(),
                    format!("bridge bind 127.0.0.1:{} gagal: {}", self.port, err),
                )
            })?;
        let manager = self.manager;
        let task = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _peer)) => {
                        let mgr = manager.clone();
                        tokio::spawn(async move { handle_client(stream, mgr).await });
                    }
                    // Error `accept` tidak boleh mematikan loop; keluar hanya bila listener
                    // benar-benar tidak bisa dipakai lagi.
                    Err(_) => break,
                }
            }
        });
        Ok(LocalApiServerHandle {
            port: self.port,
            task: Some(task),
        })
    }

    /// Nyalakan listener + loop `accept` di task terpisah; kembalikan segera ke pemanggil.
    /// Panic dengan pesan yang menyebut port bila bind gagal (paritas lama). Pakai
    /// [`try_start`](Self::try_start) bila pemanggil ingin menangani kegagalan bind sendiri.
    pub async fn start(self) -> LocalApiServerHandle {
        let port = self.port;
        self.try_start()
            .await
            .unwrap_or_else(|err| panic!("bridge bind 127.0.0.1:{port}: {err}"))
    }
}

/// Tanda tangan (handle) server yang sudah berjalan.
pub struct LocalApiServerHandle {
    port: u16,
    task: Option<JoinHandle<()>>,
}

impl LocalApiServerHandle {
    /// Port yang didengarkan server ini.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// URL dasar, mis. `http://127.0.0.1:19000`.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Hentikan server: batalkan loop `accept` (listener di-drop) dan tunggu task selesai.
    /// Setelah ini, koneksi baru ke `port` ditolak.
    pub async fn shutdown(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

/// `GET` helper untuk test: kirim request dan kembalikan `(status_code, body)`.
/// Transport gagal (koneksi ditolak/timeout) dikodekan sebagai `(0, "")`.
pub async fn http_get(port: u16, path: &str) -> (u16, String) {
    request(port, "GET", path, None).await
}

/// `GET` helper untuk test yang juga memerlukan header respons: kembalikan
/// `(status_code, headers, body)` dengan nama header huruf kecil. Transport gagal
/// dikodekan sebagai `(0, [], "")`. Tidak mengubah perilaku [`http_get`].
pub async fn http_get_full(port: u16, path: &str) -> (u16, Vec<(String, String)>, String) {
    request_full(port, "GET", path, None).await
}

/// `POST` helper untuk test (dipakai Task 3).
pub async fn http_post(port: u16, path: &str, body: &str) -> (u16, String) {
    request(port, "POST", path, Some(body)).await
}

/// Kirim satu request HTTP/1.1 mentah ke `127.0.0.1:<port>` dan kembalikan `(code, body)`.
async fn request(port: u16, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let (code, _headers, body) = request_full(port, method, path, body).await;
    (code, body)
}

/// Kirim satu request HTTP/1.1 mentah dan uraikan `(status, headers, body)`.
/// Nama header diturunkan ke huruf kecil; urutan seperti dikirim server.
async fn request_full(
    port: u16,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> (u16, Vec<(String, String)>, String) {
    let fut = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
        let payload = body.unwrap_or("");
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.as_bytes().len()
        );
        stream.write_all(req.as_bytes()).await?;
        stream.flush().await?;
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await?;
        let text = String::from_utf8_lossy(&buf).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
        let mut lines = head.lines();
        let code: u16 = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|tok| tok.parse().ok())
            .unwrap_or(0);
        let headers: Vec<(String, String)> = lines
            .filter_map(|line| {
                line.split_once(':')
                    .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
            })
            .collect();
        Ok::<(u16, Vec<(String, String)>, String), std::io::Error>((code, headers, body.to_string()))
    };
    match tokio::time::timeout(Duration::from_secs(5), fut).await {
        Ok(Ok(triple)) => triple,
        _ => (0, Vec::new(), String::new()),
    }
}

/// Layani satu koneksi; semua error ditelan supaya loop `accept` tetap hidup.
async fn handle_client(mut stream: TcpStream, manager: Arc<DownloadManager>) {
    let _ = serve(&mut stream, &manager).await;
    let _ = stream.shutdown().await;
}

/// Baca request, pilih route, tulis balasan.
async fn serve(stream: &mut TcpStream, manager: &DownloadManager) -> std::io::Result<()> {
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];

    // --- header sampai `\r\n\r\n` ---
    let header_end = loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(()); // klien menutup tanpa mengirim header lengkap
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Ok(());
        }
    };

    let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_str.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut tokens = request_line.split(' ');
    let method = tokens.next().unwrap_or("GET").to_uppercase();
    let path = tokens.next().unwrap_or("/").to_string();

    let mut content_length = 0usize;
    for line in lines {
        if let Some(value) = strip_ci_prefix(line, "content-length:") {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }

    // --- body (dipakai Task 3) ---
    let body_start = header_end + 4;
    let mut body: Vec<u8> = buf[body_start..].to_vec();
    while body.len() < content_length {
        let need = content_length - body.len();
        let want = chunk.len().min(need);
        let n = stream.read(&mut chunk[..want]).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let body_bytes: Vec<u8> = if content_length > 0 && body.len() >= content_length {
        body[..content_length].to_vec()
    } else {
        Vec::new()
    };

    // --- route ---
    if method == "OPTIONS" {
        return write_response(stream, 200, "application/json; charset=utf-8", "{\"ok\":true}").await;
    }

    if method == "GET" && (path == "/" || path.starts_with("/dashboard")) {
        return write_response(stream, 200, "text/html; charset=utf-8", dashboard_html()).await;
    }

    if method == "GET"
        && (path.starts_with("/api/ping")
            || path.starts_with("/api/status")
            || path.starts_with("/api/downloads"))
    {
        let payload = serde_json::to_string(&manager.status_payload()).unwrap_or_default();
        return write_response(stream, 200, "application/json; charset=utf-8", &payload).await;
    }

    // --- `POST /api/downloads` (capture) — paritas C# 168-190 ---
    if method == "POST" && path.starts_with("/api/downloads") {
        // C# `ser.Deserialize<CapturePayload>` melempar pada body tak terbaca dan
        // `catch {}` menutup koneksi tanpa balasan -> paritas: drop koneksi.
        let raw: serde_json::Value = match serde_json::from_slice(&body_bytes) {
            Ok(v) => v,
            Err(_) => return Ok(()),
        };
        // C#: JSON literal `null` ter-deserialize jadi payload null -> jatuh ke cabang
        // "Missing url". Tanpa cabang ini kita drop koneksi, padahal C# membalas 400.
        if raw.is_null() {
            return write_response(
                stream,
                400,
                "application/json; charset=utf-8",
                "{\"ok\":false,\"error\":\"Missing url\"}",
            )
            .await;
        }
        let payload: CapturePayload = match serde_json::from_value(raw) {
            Ok(p) => p,
            Err(_) => return Ok(()),
        };
        if payload.url.trim().is_empty() {
            return write_response(
                stream,
                400,
                "application/json; charset=utf-8",
                "{\"ok\":false,\"error\":\"Missing url\"}",
            )
            .await;
        }
        if AppConfig::is_excluded_host(&payload.url, None) {
            return write_response(
                stream,
                400,
                "application/json; charset=utf-8",
                "{\"ok\":false,\"error\":\"Excluded host (in-browser service worker/SPA)\"}",
            )
            .await;
        }
        let request = CaptureRequest {
            url: payload.url,
            file_name: payload.file_name,
            referer: payload.referer,
            cookies: payload.cookies,
            user_agent: payload.user_agent,
            hash: payload.hash,
            headers: payload.headers.unwrap_or_default().into_iter().collect(),
            file_size: payload.file_size,
        };
        return match manager.capture(request) {
            Ok(_) => {
                write_response(
                    stream,
                    200,
                    "application/json; charset=utf-8",
                    "{\"ok\":true,\"status\":\"captured\"}",
                )
                .await
            }
            Err(message) => {
                // `Err` dari manager di-escape lewat serde_json (bukan rangkai manual).
                let body = serde_json::json!({ "ok": false, "error": message }).to_string();
                write_response(stream, 400, "application/json; charset=utf-8", &body).await
            }
        };
    }

    // --- `POST /api/action` — paritas C# 192-205 (aksi tak dikenal tetap 200) ---
    if method == "POST" && path.starts_with("/api/action") {
        let raw: serde_json::Value = match serde_json::from_slice(&body_bytes) {
            Ok(v) => v,
            Err(_) => return Ok(()),
        };
        // Paritas C#: payload `null` -> `act == null` -> 400 `{ok:false}`.
        if raw.is_null() {
            return write_response(
                stream,
                400,
                "application/json; charset=utf-8",
                "{\"ok\":false}",
            )
            .await;
        }
        let act: ActionPayload = match serde_json::from_value(raw) {
            Ok(a) => a,
            Err(_) => return Ok(()),
        };
        // C# memakai `string.IsNullOrEmpty` (bukan whitespace) untuk kedua field.
        if act.id.is_empty() || act.action.is_empty() {
            return write_response(
                stream,
                400,
                "application/json; charset=utf-8",
                "{\"ok\":false}",
            )
            .await;
        }
        let _ = manager.action(&act.id, &act.action);
        return write_response(
            stream,
            200,
            "application/json; charset=utf-8",
            "{\"ok\":true}",
        )
        .await;
    }

    write_response(
        stream,
        404,
        "application/json; charset=utf-8",
        "{\"ok\":false,\"error\":\"Not found\"}",
    )
    .await
}

/// Tulis balasan lengkap (header + body) dengan `Content-Length` eksplisit dan CORS.
async fn write_response(
    stream: &mut TcpStream,
    code: u16,
    content_type: &str,
    body: &str,
) -> std::io::Result<()> {
    let status_text = match code {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let head = format!(
        "HTTP/1.1 {code} {status_text}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Content-Type\r\nAccess-Control-Allow-Methods: GET,POST,OPTIONS\r\n\r\n",
        body.as_bytes().len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.flush().await
}

/// Cari offset `\r\n\r\n` (akhir header) pada buffer.
fn find_header_end(data: &[u8]) -> Option<usize> {
    if data.len() < 4 {
        return None;
    }
    (0..=data.len() - 4).find(|&i| &data[i..i + 4] == b"\r\n\r\n")
}

/// `Some(rest)` bila `line` diawali `prefix` tanpa peduli besar-kecil huruf.
fn strip_ci_prefix<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    if line.len() >= prefix.len() && line[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&line[prefix.len()..])
    } else {
        None
    }
}
