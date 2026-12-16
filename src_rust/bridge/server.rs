//! `LocalApiServer` — hardened HTTP/1.1 server on `127.0.0.1:<port>` with:
//! - Foreign `Origin` rejection (`403 Forbidden`, allowing loopback & pinned extension origins)
//! - CSPRNG `bridge_auth_token` (`X-Hyperfetch-Token` / `?token=`, `401 Unauthorized` when invalid)
//! - `GET /api/events` (SSE live status push with fast disconnect detection & socket cleanup)
//! - `POST /api/batch` (batch queue up to 500 URLs)
//! - `POST /api/refresh-url` (refresh expired URL/Referer/Cookies without losing partial bytes)

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::app::manager::{CaptureRequest, DownloadManager};
use crate::batch;
use crate::bridge::dashboard::dashboard_html_with_token;
use crate::extension::FIXED_EXTENSION_ID;
use crate::models::AppConfig;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_SSE_CLIENTS: usize = 32;

/// Generate a 256-bit (64 hex chars) CSPRNG token using OS entropy (`getrandom`).
pub fn generate_auth_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("OS CSPRNG getrandom failed");
    hex::encode(bytes)
}

fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CapturePayload {
    url: String,
    file_name: Option<String>,
    referer: Option<String>,
    cookies: Option<String>,
    user_agent: Option<String>,
    file_size: i64,
    hash: Option<String>,
    priority: Option<i32>,
    speed_limit_kbps: Option<i32>,
    headers: Option<std::collections::HashMap<String, String>>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct BatchPayload {
    urls: Vec<String>,
    items: Vec<CapturePayload>,
    referer: Option<String>,
    cookies: Option<String>,
    user_agent: Option<String>,
    start_now: Option<bool>,
    priority: Option<i32>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RefreshUrlPayload {
    id: String,
    url: String,
    referer: Option<String>,
    cookies: Option<String>,
    resume: Option<bool>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct ActionPayload {
    id: String,
    action: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OriginVerdict {
    AllowedLoopbackOrNone,
    AllowedPinnedExtension,
    AllowedFirefoxExtension,
    Forbidden,
}

fn classify_origin(origin: Option<&str>, pinned_origins: &[String]) -> OriginVerdict {
    let Some(raw) = origin.map(str::trim).filter(|s| !s.is_empty()) else {
        return OriginVerdict::AllowedLoopbackOrNone;
    };
    let lower = raw.to_ascii_lowercase();
    if pinned_origins.iter().any(|p| p == &lower) {
        return OriginVerdict::AllowedPinnedExtension;
    }
    if lower.starts_with("moz-extension://") && lower.len() > "moz-extension://".len() {
        return OriginVerdict::AllowedFirefoxExtension;
    }
    let Ok(parsed) = Url::parse(raw) else {
        return OriginVerdict::Forbidden;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return OriginVerdict::Forbidden;
    }
    let Some(host) = parsed.host_str() else {
        return OriginVerdict::Forbidden;
    };
    let h = host.to_ascii_lowercase();
    if h == "127.0.0.1" || h == "localhost" || h == "::1" || h == "[::1]" {
        OriginVerdict::AllowedLoopbackOrNone
    } else {
        OriginVerdict::Forbidden
    }
}

struct SseClientGuard(Arc<AtomicUsize>);
impl Drop for SseClientGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct ServerState {
    port: u16,
    manager: Arc<DownloadManager>,
    auth_token: String,
    pinned_extension_origins: Vec<String>,
    active_sse_clients: Arc<AtomicUsize>,
    cancel: CancellationToken,
    #[allow(dead_code)]
    alive_marker: Arc<()>,
}

/// Server HTTP lokal hardened.
pub struct LocalApiServer {
    port: u16,
    manager: Arc<DownloadManager>,
    config: AppConfig,
    extra_extension_origins: Vec<String>,
}

impl LocalApiServer {
    pub fn new(port: u16, manager: Arc<DownloadManager>, cfg: AppConfig) -> Self {
        Self {
            port,
            manager,
            config: cfg,
            extra_extension_origins: Vec::new(),
        }
    }

    pub fn with_extension_origin(mut self, origin: impl Into<String>) -> Self {
        self.extra_extension_origins
            .push(origin.into().trim().trim_end_matches('/').to_ascii_lowercase());
        self
    }

    pub async fn try_start(self) -> std::io::Result<LocalApiServerHandle> {
        let listener = TcpListener::bind(("127.0.0.1", self.port))
            .await
            .map_err(|err| {
                std::io::Error::new(
                    err.kind(),
                    format!("bridge bind 127.0.0.1:{} gagal: {}", self.port, err),
                )
            })?;
        let actual_port = listener.local_addr()?.port();
        let auth_token = if !self.config.bridge_auth_token.trim().is_empty() {
            self.config.bridge_auth_token.trim().to_string()
        } else {
            generate_auth_token()
        };

        let mut pinned = vec![format!("chrome-extension://{FIXED_EXTENSION_ID}")];
        for ext in self.extra_extension_origins {
            if !ext.is_empty() && !pinned.contains(&ext) {
                pinned.push(ext);
            }
        }

        let cancel = CancellationToken::new();
        let active_sse_clients = Arc::new(AtomicUsize::new(0));
        let alive_marker = Arc::new(());
        let weak_marker = Arc::downgrade(&alive_marker);
        let state = Arc::new(ServerState {
            port: actual_port,
            manager: self.manager,
            auth_token: auth_token.clone(),
            pinned_extension_origins: pinned,
            active_sse_clients: active_sse_clients.clone(),
            cancel: cancel.clone(),
            alive_marker,
        });

        let accept_state = state;
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = accept_state.cancel.cancelled() => break,
                    res = listener.accept() => {
                        match res {
                            Ok((stream, _peer)) => {
                                let st = accept_state.clone();
                                tokio::spawn(async move {
                                    handle_client(stream, st).await;
                                });
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        });

        Ok(LocalApiServerHandle {
            port: actual_port,
            auth_token,
            active_sse_clients,
            cancel,
            weak_marker,
            task: Some(task),
        })
    }

    pub async fn start(self) -> LocalApiServerHandle {
        let port = self.port;
        self.try_start()
            .await
            .unwrap_or_else(|err| panic!("bridge bind 127.0.0.1:{port}: {err}"))
    }
}

/// Handle server HTTP lokal yang sedang berjalan.
pub struct LocalApiServerHandle {
    port: u16,
    auth_token: String,
    active_sse_clients: Arc<AtomicUsize>,
    cancel: CancellationToken,
    weak_marker: Weak<()>,
    task: Option<JoinHandle<()>>,
}

impl LocalApiServerHandle {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn auth_token(&self) -> &str {
        &self.auth_token
    }

    pub fn active_sse_clients(&self) -> usize {
        self.active_sse_clients.load(Ordering::Acquire)
    }

    pub fn weak_state(&self) -> Weak<()> {
        self.weak_marker.clone()
    }

    pub async fn shutdown(mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while self.active_sse_clients.load(Ordering::Acquire) > 0
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

impl Drop for LocalApiServerHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

// ---------------------------------------------------------------------------
// Test HTTP helpers
// ---------------------------------------------------------------------------

pub async fn http_get(port: u16, path: &str) -> (u16, String) {
    request(port, "GET", path, None, &[]).await
}

pub async fn http_get_with_token(port: u16, path: &str, token: &str) -> (u16, String) {
    request(port, "GET", path, None, &[("X-Hyperfetch-Token", token)]).await
}

pub async fn http_get_full(port: u16, path: &str) -> (u16, Vec<(String, String)>, String) {
    request_full(port, "GET", path, None, &[]).await
}

pub async fn http_post(port: u16, path: &str, body: &str) -> (u16, String) {
    request(port, "POST", path, Some(body), &[]).await
}

pub async fn http_post_with_token(
    port: u16,
    path: &str,
    body: &str,
    token: &str,
) -> (u16, String) {
    request(
        port,
        "POST",
        path,
        Some(body),
        &[("X-Hyperfetch-Token", token)],
    )
    .await
}

pub async fn http_request_with_headers(
    port: u16,
    method: &str,
    path: &str,
    body: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> (u16, Vec<(String, String)>, String) {
    request_full(port, method, path, body, extra_headers).await
}

async fn request(
    port: u16,
    method: &str,
    path: &str,
    body: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> (u16, String) {
    let (code, _headers, body) = request_full(port, method, path, body, extra_headers).await;
    (code, body)
}

async fn request_full(
    port: u16,
    method: &str,
    path: &str,
    body: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> (u16, Vec<(String, String)>, String) {
    let fut = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
        let payload = body.unwrap_or("");
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\nConnection: close\r\n",
            payload.len()
        );
        for (k, v) in extra_headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(payload);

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

// ---------------------------------------------------------------------------
// Connection handler
// ---------------------------------------------------------------------------

async fn handle_client(mut stream: TcpStream, state: Arc<ServerState>) {
    let _ = serve(&mut stream, &state).await;
    let _ = stream.shutdown().await;
}

fn extract_query_token(target: &str) -> Option<String> {
    let (_, query) = target.split_once('?')?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "token" && !v.trim().is_empty() {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

async fn serve(stream: &mut TcpStream, state: &ServerState) -> std::io::Result<()> {
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];

    let header_end = loop {
        let n = tokio::select! {
            _ = state.cancel.cancelled() => return Ok(()),
            res = stream.read(&mut chunk) => res?,
        };
        if n == 0 {
            return Ok(());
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
    let raw_target = tokens.next().unwrap_or("/").to_string();
    let path_only = raw_target.split('?').next().unwrap_or("/");

    let mut content_length = 0usize;
    let mut origin_header: Option<String> = None;
    let mut token_header: Option<String> = None;

    for line in lines {
        if let Some(value) = strip_ci_prefix(line, "content-length:") {
            content_length = value.trim().parse().unwrap_or(0);
        } else if let Some(value) = strip_ci_prefix(line, "origin:") {
            origin_header = Some(value.trim().to_string());
        } else if let Some(value) = strip_ci_prefix(line, "x-hyperfetch-token:") {
            token_header = Some(value.trim().to_string());
        }
    }

    if content_length > MAX_BODY_BYTES {
        return write_response(
            stream,
            400,
            "application/json; charset=utf-8",
            "{\"ok\":false,\"error\":\"Body too large\"}",
            None,
            state.port,
        )
        .await;
    }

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

    // 1. Origin validation (403 Forbidden for foreign origins)
    let origin_verdict = classify_origin(origin_header.as_deref(), &state.pinned_extension_origins);
    if origin_verdict == OriginVerdict::Forbidden {
        return write_response(
            stream,
            403,
            "application/json; charset=utf-8",
            "{\"ok\":false,\"error\":\"Forbidden origin\"}",
            None,
            state.port,
        )
        .await;
    }
    let cors_origin = origin_header.as_deref();

    if method == "OPTIONS" {
        return write_response(
            stream,
            200,
            "application/json; charset=utf-8",
            "{\"ok\":true}",
            cors_origin,
            state.port,
        )
        .await;
    }

    // Dashboard HTML (localhost web UI) — injects CSPRNG token for authenticated fetch/SSE.
    if method == "GET" && (path_only == "/" || path_only.starts_with("/dashboard")) {
        let html = dashboard_html_with_token(&state.auth_token);
        return write_response(
            stream,
            200,
            "text/html; charset=utf-8",
            &html,
            cors_origin,
            state.port,
        )
        .await;
    }

    // 2. Auth token check on all `/api/*` routes (pinned Chrome extension origin exempt).
    if path_only.starts_with("/api/") {
        let is_pinned_ext = origin_verdict == OriginVerdict::AllowedPinnedExtension;
        let query_tok = extract_query_token(&raw_target);
        let provided = token_header.as_deref().or(query_tok.as_deref()).unwrap_or("");
        if !is_pinned_ext && !ct_eq(provided, &state.auth_token) {
            return write_response(
                stream,
                401,
                "application/json; charset=utf-8",
                "{\"ok\":false,\"error\":\"Unauthorized\"}",
                cors_origin,
                state.port,
            )
            .await;
        }
    }

    // 3. SSE endpoint: `GET /api/events`
    if method == "GET" && path_only == "/api/events" {
        return serve_sse(stream, state, cors_origin).await;
    }

    if method == "GET"
        && (path_only.starts_with("/api/ping")
            || path_only.starts_with("/api/status")
            || path_only.starts_with("/api/downloads"))
    {
        let payload = serde_json::to_string(&state.manager.status_payload()).unwrap_or_default();
        return write_response(
            stream,
            200,
            "application/json; charset=utf-8",
            &payload,
            cors_origin,
            state.port,
        )
        .await;
    }

    if method == "POST" && path_only.starts_with("/api/downloads") {
        let raw: serde_json::Value = match serde_json::from_slice(&body_bytes) {
            Ok(v) => v,
            Err(_) => {
                return write_response(
                    stream,
                    400,
                    "application/json; charset=utf-8",
                    "{\"ok\":false,\"error\":\"Invalid JSON\"}",
                    cors_origin,
                    state.port,
                )
                .await;
            }
        };
        if raw.is_null() {
            return write_response(
                stream,
                400,
                "application/json; charset=utf-8",
                "{\"ok\":false,\"error\":\"Missing url\"}",
                cors_origin,
                state.port,
            )
            .await;
        }
        let payload: CapturePayload = match serde_json::from_value(raw) {
            Ok(p) => p,
            Err(_) => {
                return write_response(
                    stream,
                    400,
                    "application/json; charset=utf-8",
                    "{\"ok\":false,\"error\":\"Invalid capture payload\"}",
                    cors_origin,
                    state.port,
                )
                .await;
            }
        };
        if payload.url.trim().is_empty() {
            return write_response(
                stream,
                400,
                "application/json; charset=utf-8",
                "{\"ok\":false,\"error\":\"Missing url\"}",
                cors_origin,
                state.port,
            )
            .await;
        }
        if AppConfig::is_excluded_host(&payload.url, None) {
            return write_response(
                stream,
                400,
                "application/json; charset=utf-8",
                "{\"ok\":false,\"error\":\"Excluded host (in-browser service worker/SPA)\"}",
                cors_origin,
                state.port,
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
            priority: payload.priority.unwrap_or(0),
            speed_limit_kbps: payload.speed_limit_kbps.unwrap_or(0),
            ..Default::default()
        };
        return match state.manager.capture(request) {
            Ok(_) => {
                write_response(
                    stream,
                    200,
                    "application/json; charset=utf-8",
                    "{\"ok\":true,\"status\":\"captured\"}",
                    cors_origin,
                    state.port,
                )
                .await
            }
            Err(message) => {
                let body = serde_json::json!({ "ok": false, "error": message }).to_string();
                write_response(
                    stream,
                    400,
                    "application/json; charset=utf-8",
                    &body,
                    cors_origin,
                    state.port,
                )
                .await
            }
        };
    }

    if method == "POST" && path_only == "/api/batch" {
        let payload: BatchPayload = match serde_json::from_slice(&body_bytes) {
            Ok(p) => p,
            Err(_) => {
                return write_response(
                    stream,
                    400,
                    "application/json; charset=utf-8",
                    "{\"ok\":false,\"error\":\"Invalid batch JSON\"}",
                    cors_origin,
                    state.port,
                )
                .await;
            }
        };

        let mut requests = Vec::new();
        let mut pattern_errors = Vec::new();
        for raw_u in payload.urls {
            match batch::expand_pattern(&raw_u, batch::MAX_BATCH_URLS) {
                Ok(expanded) => {
                    for url in expanded {
                        if requests.len() >= batch::MAX_BATCH_URLS {
                            break;
                        }
                        requests.push(CaptureRequest {
                            url,
                            referer: payload.referer.clone(),
                            cookies: payload.cookies.clone(),
                            user_agent: payload.user_agent.clone(),
                            priority: payload.priority.unwrap_or(0),
                            ..Default::default()
                        });
                    }
                }
                Err(err) => pattern_errors.push(err),
            }
        }
        for item in payload.items {
            if requests.len() >= batch::MAX_BATCH_URLS {
                break;
            }
            if item.url.trim().is_empty() {
                continue;
            }
            requests.push(CaptureRequest {
                url: item.url,
                file_name: item.file_name,
                referer: item.referer.or_else(|| payload.referer.clone()),
                cookies: item.cookies.or_else(|| payload.cookies.clone()),
                user_agent: item.user_agent.or_else(|| payload.user_agent.clone()),
                hash: item.hash,
                headers: item.headers.unwrap_or_default().into_iter().collect(),
                file_size: item.file_size,
                priority: item.priority.or(payload.priority).unwrap_or(0),
                speed_limit_kbps: item.speed_limit_kbps.unwrap_or(0),
                ..Default::default()
            });
        }

        let start_now = payload.start_now.unwrap_or(true);
        let (ids, mut errors) = state.manager.enqueue_batch(requests, None, None, start_now);
        pattern_errors.append(&mut errors);
        let errors = pattern_errors;
        let resp = serde_json::json!({
            "ok": true,
            "queued": ids.len(),
            "ids": ids,
            "errors": errors,
        })
        .to_string();
        return write_response(
            stream,
            200,
            "application/json; charset=utf-8",
            &resp,
            cors_origin,
            state.port,
        )
        .await;
    }

    if method == "POST" && path_only == "/api/refresh-url" {
        let payload: RefreshUrlPayload = match serde_json::from_slice(&body_bytes) {
            Ok(p) => p,
            Err(_) => {
                return write_response(
                    stream,
                    400,
                    "application/json; charset=utf-8",
                    "{\"ok\":false,\"error\":\"Invalid JSON\"}",
                    cors_origin,
                    state.port,
                )
                .await;
            }
        };
        return match state.manager.refresh_item_url(
            &payload.id,
            &payload.url,
            payload.referer.as_deref(),
            payload.cookies.as_deref(),
            payload.resume.unwrap_or(false),
        ) {
            Ok(()) => {
                write_response(
                    stream,
                    200,
                    "application/json; charset=utf-8",
                    "{\"ok\":true}",
                    cors_origin,
                    state.port,
                )
                .await
            }
            Err(e) => {
                let body = serde_json::json!({"ok": false, "error": e}).to_string();
                write_response(
                    stream,
                    400,
                    "application/json; charset=utf-8",
                    &body,
                    cors_origin,
                    state.port,
                )
                .await
            }
        };
    }

    if method == "POST" && path_only.starts_with("/api/action") {
        let raw: serde_json::Value = match serde_json::from_slice(&body_bytes) {
            Ok(v) => v,
            Err(_) => {
                return write_response(
                    stream,
                    400,
                    "application/json; charset=utf-8",
                    "{\"ok\":false}",
                    cors_origin,
                    state.port,
                )
                .await;
            }
        };
        if raw.is_null() {
            return write_response(
                stream,
                400,
                "application/json; charset=utf-8",
                "{\"ok\":false}",
                cors_origin,
                state.port,
            )
            .await;
        }
        let act: ActionPayload = match serde_json::from_value(raw) {
            Ok(a) => a,
            Err(_) => {
                return write_response(
                    stream,
                    400,
                    "application/json; charset=utf-8",
                    "{\"ok\":false}",
                    cors_origin,
                    state.port,
                )
                .await;
            }
        };
        if act.id.is_empty() || act.action.is_empty() {
            return write_response(
                stream,
                400,
                "application/json; charset=utf-8",
                "{\"ok\":false}",
                cors_origin,
                state.port,
            )
            .await;
        }
        let _ = state.manager.action(&act.id, &act.action);
        return write_response(
            stream,
            200,
            "application/json; charset=utf-8",
            "{\"ok\":true}",
            cors_origin,
            state.port,
        )
        .await;
    }

    write_response(
        stream,
        404,
        "application/json; charset=utf-8",
        "{\"ok\":false,\"error\":\"Not found\"}",
        cors_origin,
        state.port,
    )
    .await
}

async fn serve_sse(
    stream: &mut TcpStream,
    state: &ServerState,
    cors_origin: Option<&str>,
) -> std::io::Result<()> {
    let cur = state.active_sse_clients.load(Ordering::Acquire);
    if cur >= MAX_SSE_CLIENTS {
        return write_response(
            stream,
            503,
            "application/json; charset=utf-8",
            "{\"ok\":false,\"error\":\"Too many SSE clients\"}",
            cors_origin,
            state.port,
        )
        .await;
    }

    state.active_sse_clients.fetch_add(1, Ordering::AcqRel);
    let _guard = SseClientGuard(state.active_sse_clients.clone());

    let allow_origin = cors_origin
        .map(str::to_string)
        .unwrap_or_else(|| format!("http://127.0.0.1:{}", state.port));
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nAccess-Control-Allow-Origin: {allow_origin}\r\nVary: Origin\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await?;

    let initial = serde_json::to_string(&state.manager.status_payload()).unwrap_or_default();
    let frame = format!("event: status\ndata: {initial}\n\n");
    stream.write_all(frame.as_bytes()).await?;
    stream.flush().await?;

    let mut rx = state.manager.subscribe_events();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(10));
    heartbeat.tick().await;
    let mut read_probe = [0u8; 64];

    loop {
        tokio::select! {
            biased;
            _ = state.cancel.cancelled() => break,
            // Fast client disconnect detection without spawning a separate reader task.
            rd = stream.read(&mut read_probe) => {
                match rd {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            recv = rx.recv() => {
                match recv {
                    Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        while rx.try_recv().is_ok() {}
                        let payload = serde_json::to_string(&state.manager.status_payload()).unwrap_or_default();
                        let msg = format!("event: status\ndata: {payload}\n\n");
                        if stream.write_all(msg.as_bytes()).await.is_err() || stream.flush().await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = heartbeat.tick() => {
                if stream.write_all(b": keepalive\n\n").await.is_err() || stream.flush().await.is_err() {
                    break;
                }
            }
        }
    }

    Ok(())
}

async fn write_response(
    stream: &mut TcpStream,
    code: u16,
    content_type: &str,
    body: &str,
    cors_origin: Option<&str>,
    port: u16,
) -> std::io::Result<()> {
    let status_text = match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        503 => "Service Unavailable",
        _ => "Not Found",
    };
    let allow_origin = cors_origin
        .map(str::to_string)
        .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
    let head = format!(
        "HTTP/1.1 {code} {status_text}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nAccess-Control-Allow-Origin: {allow_origin}\r\nVary: Origin\r\nAccess-Control-Allow-Headers: Content-Type, X-Hyperfetch-Token\r\nAccess-Control-Allow-Methods: GET,POST,OPTIONS\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.flush().await
}

fn find_header_end(data: &[u8]) -> Option<usize> {
    if data.len() < 4 {
        return None;
    }
    (0..=data.len() - 4).find(|&i| &data[i..i + 4] == b"\r\n\r\n")
}

fn strip_ci_prefix<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    if line.len() >= prefix.len() && line[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&line[prefix.len()..])
    } else {
        None
    }
}
