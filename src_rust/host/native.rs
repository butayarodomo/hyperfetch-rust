//! Framing native messaging + host klien bridge — port dari `src_host/NativeHostProgram.cs`.
//!
//! Bentuk pesan yang dipakai C# (dibaca apa adanya, tanpa mengubah `src_host/`):
//! - `ReadNativeMessage` (`:70-94`): 4 byte panjang **u32 little-endian** + payload UTF-8.
//! - `WriteNativeMessage` (`:96-103`): `BitConverter.GetBytes(data.Length)` (u32 LE) +
//!   payload + `Flush`.
//! - Balasan host memakai kontrak yang **sama persis** dengan C# (`:36-66`):
//!   * `type == "ping" || "handshake"` -> `{ok:true, type:"pong", host:"HyperFetchHost.exe",
//!     version:"1.0.0", daemonAlive}` (`:38-45`; `daemonAlive` = [`is_daemon_alive`]).
//!   * `type == "download" || !url.is_empty()` -> hidupkan daemon bila mati
//!     ([`spawn_daemon_once`] + [`wait_for_daemon`], paritas `EnsureDaemonRunning` `:141-163`),
//!     lalu `POST` JSON mentah ke `{bridge_base}/api/downloads` (timeout 4000 ms) dan balas
//!     `{ok, type:"download_ack", status:"captured"|"daemon_unreachable"}` — body bridge
//!     **tidak** diteruskan (`:47-57`, `ForwardToDaemon` `:165-189`).
//!   * `type` lain tanpa url -> literal `{"ok":true}` (`:60`).
//! - `catch` C# (`:63-66`) -> `{ok:false,error:...}`; JSON rusak / bukan objek juga frame
//!   error, dan loop tetap hidup (tidak panic, tidak putus).

use std::io::{Read, Write};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use reqwest::header::CONTENT_TYPE;

/// Nama host native messaging yang diregistrasikan ke Chrome/Edge/Brave (`src/ExtensionBridge.cs:638`).
pub const NATIVE_HOST_NAME: &str = "com.hyperfetch.host";

/// Port bridge default bila `config.json` tidak memberi port valid (paritas
/// `NativeHostProgram.DefaultPort`; nilai sama dengan `AppConstants::DEFAULT_PORT`).
pub const DEFAULT_BRIDGE_PORT: i32 = crate::models::AppConstants::DEFAULT_PORT;

/// Client HTTP host tunggal: di-cache sekali lewat [`OnceLock`] supaya koneksi dipakai
/// ulang antar probe/forward. Tetap dibangun oleh [`crate::engine::http::build_client`]
/// sehingga kontrak no-gzip + `Accept-Encoding: identity` tidak berubah.
static BRIDGE_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

/// Client HTTP host (dibangun sekali, lalu di-clone referensinya).
fn bridge_client() -> &'static reqwest::Client {
    BRIDGE_CLIENT.get_or_init(crate::engine::http::build_client)
}

/// Base URL bridge dari `ServerPort` config; port `<= 0` jatuh ke
/// [`DEFAULT_BRIDGE_PORT`] (bukan di-clamp ke 1), paritas `GetConfiguredPort`.
pub fn bridge_base_from(config_port: i32) -> String {
    let port = if config_port > 0 {
        config_port
    } else {
        DEFAULT_BRIDGE_PORT
    };
    format!("http://127.0.0.1:{port}")
}

/// Batas panjang pesan (16 MiB) — paritas `16 * 1024 * 1024` C# (`:82`).
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Timeout `POST /api/downloads` ke bridge, paritas `req.Timeout = 4000` C# (`:175`).
pub const BRIDGE_TIMEOUT_SECS: u64 = 4;

/// Tulis satu pesan native messaging: `u32` little-endian (panjang) + payload mentah, lalu
/// `flush` (paritas `WriteNativeMessage` C#).
pub fn write_message<W: Write>(w: &mut W, payload: &[u8]) -> std::io::Result<()> {
    // Payload di atas `u32::MAX` tidak bisa diframing; jangan diam-diam terpotong.
    let length = u32::try_from(payload.len()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("native message: payload {} byte tidak muat di header u32", payload.len()),
        )
    })?;
    w.write_all(&length.to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

/// Baca satu pesan native messaging.
///
/// - `Ok(None)` = EOF bersih (0 byte terbaca saat header, seperti `ReadNativeMessage` -> `null`);
/// - panjang `0` -> `Ok(Some(Vec::new()))`, bukan error;
/// - panjang `> MAX_MESSAGE_BYTES` -> `Err(InvalidData)` **sebelum** alokasi buffer, supaya
///   header bohong tidak memicu alokasi raksasa;
/// - header/payload terpotong (EOF di tengah) -> `Err(UnexpectedEof)`.
pub fn read_message<R: Read>(r: &mut R) -> std::io::Result<Option<Vec<u8>>> {
    let mut header = [0u8; 4];
    let mut filled = 0usize;
    while filled < 4 {
        let n = r.read(&mut header[filled..])?;
        if n == 0 {
            if filled == 0 {
                return Ok(None);
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!("native message: header terpotong (EOF setelah {filled}/4 byte panjang)"),
            ));
        }
        filled += n;
    }

    let length = u32::from_le_bytes(header) as usize;
    // Tolak SEBELUM `vec![0u8; length]` — header yang berbohong tidak boleh jadi alokasi 4 GB.
    if length > MAX_MESSAGE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("native message: panjang {length} melebihi MAX_MESSAGE_BYTES {MAX_MESSAGE_BYTES}"),
        ));
    }
    if length == 0 {
        return Ok(Some(Vec::new()));
    }

    let mut payload = vec![0u8; length];
    let mut offset = 0usize;
    while offset < length {
        let n = r.read(&mut payload[offset..])?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!("native message: payload terpotong ({offset}/{length} byte)"),
            ));
        }
        offset += n;
    }
    Ok(Some(payload))
}

/// Durasi tunggu default saat menyalakan daemon: 15 x 200 ms = 3000 ms (paritas
/// `EnsureDaemonRunning` C# `:155-159`).
pub const DEFAULT_DAEMON_WAIT_MS: u64 = 3000;

/// Tangani satu pesan native messaging dengan durasi tunggu daemon default (`3000 ms`).
pub async fn handle_message(msg: &str, bridge_base: &str) -> String {
    handle_message_with(
        msg,
        bridge_base,
        Duration::from_millis(DEFAULT_DAEMON_WAIT_MS),
    )
    .await
}

/// Tangani satu pesan native messaging dengan durasi tunggu daemon eksplisit
/// (`daemon_wait` = batas waktu menunggu daemon hidup setelah [`spawn_daemon_once`]).
pub async fn handle_message_with(msg: &str, bridge_base: &str, daemon_wait: Duration) -> String {
    let env_token = std::env::var("HYPERFETCH_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty());
    handle_message_with_token(msg, bridge_base, env_token.as_deref(), daemon_wait).await
}

/// Tangani satu pesan native messaging dengan token autentikasi bridge opsional.
pub async fn handle_message_with_token(
    msg: &str,
    bridge_base: &str,
    auth_token: Option<&str>,
    daemon_wait: Duration,
) -> String {
    let parsed: serde_json::Value = match serde_json::from_str(msg) {
        Ok(value) => value,
        Err(e) => return error_frame(&format!("Invalid JSON message: {e}")),
    };
    let object = match parsed.as_object() {
        Some(object) => object,
        None => return error_frame("Invalid JSON message: bukan objek JSON"),
    };

    let kind = object
        .get("type")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let url = object
        .get("url")
        .and_then(|value| value.as_str())
        .unwrap_or("");

    // C# menangani `handshake` bersama `ping` (`:36`) dan menyertakan `daemonAlive` (`:44`).
    if kind == "ping" || kind == "handshake" {
        let alive = is_daemon_alive_with_token(bridge_base, auth_token).await;
        let mut obj = serde_json::json!({
            "ok": true,
            "type": "pong",
            "host": "HyperFetchHost.exe",
            "version": "1.0.0",
            "daemonAlive": alive
        });
        if let Some(tok) = auth_token.filter(|t| !t.trim().is_empty()) {
            obj["token"] = serde_json::Value::String(tok.to_string());
        }
        return obj.to_string();
    }

    if kind == "batch" {
        return forward_batch(msg, bridge_base, auth_token, daemon_wait).await;
    }

    // C#: `type == "download" || !string.IsNullOrEmpty(url)` (`:47`).
    if kind == "download" || !url.is_empty() {
        return forward_download(msg, bridge_base, auth_token, daemon_wait).await;
    }

    // C# `:60`: literal persis, tanpa medan tambahan.
    "{\"ok\":true}".to_string()
}

/// Hidupkan daemon bila perlu, lalu `POST` JSON mentah ke `{bridge_base}/api/downloads`
/// (timeout 4 dtk) dan bentuk balasan `download_ack`. `ok` hanya bila status respons 200;
/// body respons bridge **tidak** diteruskan (paritas `ForwardToDaemon` C# `:165-189`).
async fn forward_download(
    raw_json: &str,
    bridge_base: &str,
    auth_token: Option<&str>,
    daemon_wait: Duration,
) -> String {
    if !is_daemon_alive_with_token(bridge_base, auth_token).await {
        spawn_daemon_once(None);
        wait_for_daemon(bridge_base, auth_token, daemon_wait).await;
    }

    let url = format!("{}/api/downloads", bridge_base.trim_end_matches('/'));
    // Client bersama (OnceLock) — tetap dari `engine::http` (no-gzip/identity).
    let client = bridge_client();
    let mut req = client
        .post(&url)
        .header(CONTENT_TYPE, "application/json; charset=utf-8")
        .timeout(Duration::from_secs(BRIDGE_TIMEOUT_SECS))
        .body(raw_json.to_string());
    if let Some(tok) = auth_token.filter(|t| !t.trim().is_empty()) {
        req = req.header("X-Hyperfetch-Token", tok);
    }
    let ok = match req.send().await {
        Ok(response) => response.status().as_u16() == 200,
        Err(_) => false,
    };

    serde_json::json!({
        "ok": ok,
        "type": "download_ack",
        "status": if ok { "captured" } else { "daemon_unreachable" }
    })
    .to_string()
}

/// Teruskan payload batch URL ke `{bridge_base}/api/batch`.
async fn forward_batch(
    raw_json: &str,
    bridge_base: &str,
    auth_token: Option<&str>,
    daemon_wait: Duration,
) -> String {
    if !is_daemon_alive_with_token(bridge_base, auth_token).await {
        spawn_daemon_once(None);
        wait_for_daemon(bridge_base, auth_token, daemon_wait).await;
    }

    let url = format!("{}/api/batch", bridge_base.trim_end_matches('/'));
    let client = bridge_client();
    let mut req = client
        .post(&url)
        .header(CONTENT_TYPE, "application/json; charset=utf-8")
        .timeout(Duration::from_secs(BRIDGE_TIMEOUT_SECS))
        .body(raw_json.to_string());
    if let Some(tok) = auth_token.filter(|t| !t.trim().is_empty()) {
        req = req.header("X-Hyperfetch-Token", tok);
    }
    let (ok, queued) = match req.send().await {
        Ok(response) if response.status().as_u16() == 200 => {
            let body = response.text().await.unwrap_or_default();
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let q = v.get("queued").and_then(|x| x.as_u64()).unwrap_or(0);
            (true, q)
        }
        _ => (false, 0),
    };

    serde_json::json!({
        "ok": ok,
        "type": "batch_ack",
        "queued": queued,
        "status": if ok { "captured" } else { "daemon_unreachable" }
    })
    .to_string()
}

/// Tunggu daemon hidup paling lama `daemon_wait`, poll [`is_daemon_alive_with_token`] tiap 200 ms.
async fn wait_for_daemon(bridge_base: &str, auth_token: Option<&str>, daemon_wait: Duration) {
    let deadline = Instant::now() + daemon_wait;
    loop {
        if is_daemon_alive_with_token(bridge_base, auth_token).await {
            return;
        }
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let sleep = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(200));
        if sleep.is_zero() {
            return;
        }
        tokio::time::sleep(sleep).await;
    }
}

/// `true` bila `GET {bridge_base}/api/ping` membalas 200.
pub async fn is_daemon_alive(bridge_base: &str) -> bool {
    let env_token = std::env::var("HYPERFETCH_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty());
    is_daemon_alive_with_token(bridge_base, env_token.as_deref()).await
}

/// `true` bila `GET {bridge_base}/api/ping` dengan token opsional membalas 200.
pub async fn is_daemon_alive_with_token(bridge_base: &str, auth_token: Option<&str>) -> bool {
    let url = format!("{}/api/ping", bridge_base.trim_end_matches('/'));
    let mut req = bridge_client()
        .get(&url)
        .timeout(Duration::from_millis(1000));
    if let Some(tok) = auth_token.filter(|t| !t.trim().is_empty()) {
        req = req.header("X-Hyperfetch-Token", tok);
    }
    req.send()
        .await
        .map(|response| response.status().as_u16() == 200)
        .unwrap_or(false)
}

/// Spawn daemon `hyperfetch` detached sekali (paritas `EnsureDaemonRunning` `:141-163`).
/// `true` bila proses terbuat. `exe_hint` memaksa jalur exe; `None` = cari `hyperfetch.exe`
/// (Windows) atau `hyperfetch` di direktori host / `/usr/bin` / `/usr/local/bin` (Linux).
pub fn spawn_daemon_once(exe_hint: Option<&std::path::Path>) -> bool {
    let candidate = match exe_hint {
        Some(path) => Some(path.to_path_buf()),
        None => {
            #[cfg(windows)]
            {
                std::env::current_exe()
                    .ok()
                    .and_then(|exe| exe.parent().map(|dir| dir.join("hyperfetch.exe")))
            }
            #[cfg(not(windows))]
            {
                let mut candidates = Vec::new();
                if let Ok(exe) = std::env::current_exe() {
                    if let Some(dir) = exe.parent() {
                        candidates.push(dir.join("hyperfetch"));
                    }
                }
                candidates.push(std::path::PathBuf::from("/usr/bin/hyperfetch"));
                candidates.push(std::path::PathBuf::from("/usr/local/bin/hyperfetch"));
                candidates.into_iter().find(|p| p.is_file())
            }
        }
    };
    let Some(exe) = candidate else {
        return false;
    };
    if !exe.is_file() {
        return false;
    }

    let mut command = std::process::Command::new(&exe);
    if let Some(dir) = exe.parent() {
        command.current_dir(dir);
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW: paritas
        // `UseShellExecute = true` C# tanpa jendela konsol.
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    command.spawn().is_ok()
}

/// Frame error JSON (paritas `catch` C# `{ok:false,error:...}`, `:65`); pesan di-escape serde.
fn error_frame(message: &str) -> String {
    serde_json::json!({ "ok": false, "error": message }).to_string()
}
