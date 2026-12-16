//! Task 9 — test integrasi end-to-end Tahap B: framing native host (`hf_host`) ke bridge
//! nyata, dashboard dark/light, dan penolakan host dikecualikan.
//!
//! Paritas C# `tests/TestSuite.cs`:
//! - Test 3 (`:121-192`): frame native messaging -> `hf_host` -> `POST /api/downloads`
//!   bridge -> queue; balasan `download_ack`/`pong` dan item benar-benar terunduh.
//! - Test 4 (`:193-205`): dashboard dark/light disajikan bridge (token + panjang HTML).
//! - Test 16 (`:314-322`, `RunExcludedHostTest`): host dikecualikan dibalas 400 persis.
//!
//! Framing native messaging (4 byte panjang little-endian + payload) diimplementasikan
//! LOKAL di berkas ini — lib tidak mengekspor API khusus test. Port test yang dipakai:
//! bridge 19030-19033, FeatureServer 18906. Tidak ada test yang boleh menggantung:
//! setiap `recv` berbatas 60 detik dan tiap proses `hf_host` di-`kill` pada akhir test.

mod servers;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use hyperfetch::app::manager::DownloadManager;
use hyperfetch::bridge::server::{
    http_get_full, http_get_with_token, http_post_with_token, LocalApiServer,
};
use hyperfetch::models::{status, AppConfig};

use servers::FeatureServer;

/// Direktori scratch segar per-test di `std::env::temp_dir()/hf_rust_tests/<tag>`.
fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join("hf_rust_tests").join(tag);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Tulis satu pesan native messaging: 4 byte panjang little-endian (u32) + payload.
fn write_frame<W: Write>(w: &mut W, payload: &[u8]) -> std::io::Result<()> {
    let length = u32::try_from(payload.len()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("payload {} byte tidak muat di header u32", payload.len()),
        )
    })?;
    w.write_all(&length.to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

/// Baca satu pesan native messaging. `Ok(None)` = EOF bersih sebelum header apa pun.
fn read_frame<R: Read>(r: &mut R) -> std::io::Result<Option<Vec<u8>>> {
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
                format!("header terpotong (EOF setelah {filled}/4 byte)"),
            ));
        }
        filled += n;
    }
    let length = u32::from_le_bytes(header) as usize;
    let mut payload = vec![0u8; length];
    let mut offset = 0usize;
    while offset < length {
        let n = r.read(&mut payload[offset..])?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!("payload terpotong ({offset}/{length} byte)"),
            ));
        }
        offset += n;
    }
    Ok(Some(payload))
}

/// Proses `hf_host` yang jalan dengan pipa stdin/stdout, plus thread pembaca frame
/// supaya `recv` berbatas waktu (test tidak boleh menggantung).
struct HostProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<std::io::Result<Vec<u8>>>,
}

impl HostProcess {
    /// Spawn `hf_host` dengan `HYPERFETCH_BRIDGE = bridge_url` + `HYPERFETCH_TOKEN = token`; stdout dibaca di thread.
    fn spawn(bridge_url: &str, token: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_hf_host"))
            .env("HYPERFETCH_BRIDGE", bridge_url)
            .env("HYPERFETCH_TOKEN", token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn hf_host");
        let stdin = child.stdin.take().expect("stdin hf_host harus pipa");
        let stdout = child.stdout.take().expect("stdout hf_host harus pipa");

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut stdout = stdout;
            loop {
                match read_frame(&mut stdout) {
                    Ok(Some(payload)) => {
                        if tx.send(Ok(payload)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send(Err(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "hf_host menutup stdout (EOF bersih)",
                        )));
                        break;
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        break;
                    }
                }
            }
        });

        Self {
            child,
            stdin: Some(stdin),
            rx,
        }
    }

    /// Tulis satu frame JSON ke stdin `hf_host`.
    fn send(&mut self, payload: &str) {
        let stdin = self.stdin.as_mut().expect("stdin hf_host terbuka");
        write_frame(stdin, payload.as_bytes()).expect("tulis frame ke hf_host");
    }

    /// Tutup stdin (kirim EOF ke `hf_host`).
    fn close_stdin(&mut self) {
        // Drop `ChildStdin` menutup pipa -> `hf_host` melihat EOF.
        self.stdin.take();
    }

    /// Terima satu frame; panic (bukan menggantung) bila melewati 60 detik.
    fn recv(&self, what: &str) -> Vec<u8> {
        match self.rx.recv_timeout(Duration::from_secs(60)) {
            Ok(Ok(payload)) => payload,
            Ok(Err(e)) => panic!("{what}: hf_host tidak mengirim balasan: {e}"),
            Err(RecvTimeoutError::Timeout) => {
                panic!("{what}: timeout 60 dtk menunggu frame balasan hf_host")
            }
            Err(RecvTimeoutError::Disconnected) => {
                panic!("{what}: channel balasan hf_host putus sebelum frame tiba")
            }
        }
    }

    /// Terima satu frame lalu uraikan sebagai JSON (panic dengan isi balasan bila gagal).
    fn recv_json(&self, what: &str) -> serde_json::Value {
        let bytes = self.recv(what);
        let text = String::from_utf8(bytes).unwrap_or_else(|e| {
            panic!("{what}: balasan hf_host bukan UTF-8: {e}")
        });
        serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("{what}: balasan hf_host bukan JSON ({e}): {text}"))
    }

    /// Tunggu `hf_host` keluar (bounded 60 dtk); kembalikan status keluar.
    fn wait(&mut self) -> ExitStatus {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait hf_host") {
                return status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("hf_host tidak keluar dalam 60 dtk");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Bunuh proses (dipanggil di akhir test supaya tidak ada proses nyangkut).
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Bangun manager + bridge pada `port` dengan base dir `dir`.
async fn start_bridge(port: u16, dir: PathBuf) -> (std::sync::Arc<DownloadManager>, LocalApiServer) {
    let cfg = AppConfig {
        server_port: port as i32,
        base_download_dir: dir.to_string_lossy().into_owned(),
        ..AppConfig::default()
    };
    let manager = std::sync::Arc::new(DownloadManager::new(cfg, dir));
    let server = LocalApiServer::new(port, manager.clone(), AppConfig::default());
    (manager, server)
}

/// Jumlah item pada `GET /api/downloads` (0 bila transport/JSON gagal).
async fn download_count(port: u16, token: &str) -> usize {
    let (code, body) = http_get_with_token(port, "/api/downloads", token).await;
    assert_eq!(code, 200, "GET /api/downloads harus 200");
    let v: serde_json::Value = serde_json::from_str(&body).expect("payload status JSON valid");
    v["downloads"].as_array().map(|a| a.len()).unwrap_or(0)
}

/// Test 3 (`tests/TestSuite.cs:121-192`): ping + download lewat `hf_host` nyata ->
/// bridge -> queue -> byte-exact, plus kontrak balasan.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test3_native_host_framing_to_bridge_end_to_end() {
    let payload: Vec<u8> = (0..(700 * 1024u32)).map(|i| ((i * 7) % 241) as u8).collect();
    let srv = FeatureServer::new(18906, payload.clone(), None, Some("\"v1\""), 8).await;

    let dir = scratch("bridge_test3");
    let (manager, handle) = start_bridge(19030, dir).await;
    let bridge = handle.start().await;

    let mut host = HostProcess::spawn("http://127.0.0.1:19030", bridge.auth_token());

    // --- ping ---
    host.send(r#"{"type":"ping"}"#);
    let pong = host.recv_json("ping");
    println!("TEST 3 ping balasan: {pong}");
    assert_eq!(pong["ok"], serde_json::json!(true), "ping harus ok=true: {pong}");
    assert_eq!(
        pong["type"],
        serde_json::json!("pong"),
        "ping harus type=pong: {pong}"
    );

    // --- download ---
    let frame = serde_json::json!({
        "type": "download",
        "url": srv.url,
        "fileName": "p.bin",
    })
    .to_string();
    host.send(&frame);
    let ack = host.recv_json("download_ack");
    println!("TEST 3 download_ack balasan: {ack}");
    assert_eq!(ack["ok"], serde_json::json!(true), "ack harus ok=true: {ack}");
    assert_eq!(
        ack["type"],
        serde_json::json!("download_ack"),
        "ack harus type=download_ack: {ack}"
    );
    assert_eq!(
        ack["status"],
        serde_json::json!("captured"),
        "ack harus status=captured: {ack}"
    );

    // --- item muncul di GET /api/downloads dengan Url benar ---
    let (code, body) = http_get_with_token(19030, "/api/downloads", bridge.auth_token()).await;
    assert_eq!(code, 200);
    let v: serde_json::Value = serde_json::from_str(&body).expect("payload status JSON");
    let downloads = v["downloads"].as_array().expect("downloads harus array");
    assert!(
        downloads
            .iter()
            .any(|d| d["Url"] == serde_json::json!(srv.url)),
        "queue harus memuat item dengan Url {}: {body}",
        srv.url
    );

    // --- tunggu Completed + byte-exact ---
    assert!(
        manager.wait_idle(Duration::from_secs(60)).await,
        "unduhan tidak idle dalam 60 dtk"
    );
    let item = manager
        .items()
        .into_iter()
        .find(|i| i.url == srv.url)
        .expect("item harus ada di queue setelah unduh");
    assert_eq!(
        item.status,
        status::COMPLETED,
        "err={:?}",
        item.error_message
    );
    assert_eq!(
        std::fs::read(&item.save_path).unwrap(),
        payload,
        "isi file harus byte-identik dengan payload server"
    );

    host.kill();
    bridge.shutdown().await;
}

/// Test 4 (`tests/TestSuite.cs:193-205`): dashboard dark/light disajikan lewat bridge
/// nyata — status 200, Content-Type HTML, panjang > 8000 byte, dan token tema ada.
#[tokio::test]
async fn test4_dashboard_over_bridge_has_theme_tokens() {
    let dir = scratch("bridge_test4");
    let (_manager, handle) = start_bridge(19031, dir).await;
    let bridge = handle.start().await;

    for path in ["/", "/dashboard"] {
        let (code, headers, body) = http_get_full(19031, path).await;
        assert_eq!(code, 200, "{path} harus 200");
        let content_type = headers
            .iter()
            .find(|(k, _)| k == "content-type")
            .map(|(_, v)| v.as_str())
            .unwrap_or("");
        assert!(
            content_type.starts_with("text/html"),
            "{path}: Content-Type harus HTML, dapat {content_type:?}"
        );
        assert!(
            body.len() > 8000,
            "{path}: dashboard terlalu pendek: {} byte",
            body.len()
        );
        for token in ["Hyperfetch Accelerator", "#0d0e10", "data-theme=\"light\""] {
            assert!(
                body.contains(token),
                "{path}: dashboard kehilangan token {token} ({} byte)",
                body.len()
            );
        }
    }

    bridge.shutdown().await;
}

/// Test 16 (`tests/TestSuite.cs:314-322`, `RunExcludedHostTest`): `POST /api/downloads`
/// dengan host Telegram Web dibalas 400 persis dan tidak menambah item ke queue.
#[tokio::test]
async fn test16_bridge_rejects_excluded_host() {
    let dir = scratch("bridge_test16");
    let (_manager, handle) = start_bridge(19032, dir).await;
    let bridge = handle.start().await;

    let before = download_count(19032, bridge.auth_token()).await;
    assert_eq!(before, 0, "queue harus kosong di awal");

    let body = r#"{"url":"https://web.telegram.org/k/d/123","fileName":"a.bin"}"#;
    let (code, resp) = http_post_with_token(19032, "/api/downloads", body, bridge.auth_token()).await;
    assert_eq!(code, 400, "host dikecualikan harus 400: {resp}");
    assert_eq!(
        resp, r#"{"ok":false,"error":"Excluded host (in-browser service worker/SPA)"}"#,
        "body harus persis paritas C#"
    );

    let after = download_count(19032, bridge.auth_token()).await;
    assert_eq!(after, before, "capture dikecualikan tidak boleh menambah item");

    bridge.shutdown().await;
}

/// Kontrak EOF Task 7: setelah satu frame diproses, menutup stdin membuat `hf_host`
/// keluar dengan kode 0 (`read_message` -> `Ok(None)` -> `std::process::exit(0)`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hf_host_exits_zero_when_stdin_closes() {
    let dir = scratch("bridge_test17_eof");
    let (_manager, handle) = start_bridge(19033, dir).await;
    let bridge = handle.start().await;

    let mut host = HostProcess::spawn("http://127.0.0.1:19033", bridge.auth_token());
    host.send(r#"{"type":"ping"}"#);
    let pong = host.recv_json("ping");
    assert_eq!(pong["type"], serde_json::json!("pong"), "ping harus dibalas dulu: {pong}");

    host.close_stdin();
    let status = host.wait();
    assert!(
        status.success(),
        "hf_host harus keluar dengan kode 0 saat stdin ditutup, dapat {status:?}"
    );

    bridge.shutdown().await;
}
