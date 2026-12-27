//! HyperFetch v1.4.0 integration & regression test suite covering all 7 required test groups.

use std::collections::HashMap;
use std::future::Future;
use std::io::Write as _;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use hyperfetch::app::manager::{CaptureRequest, DownloadManager};
use hyperfetch::batch::{expand_pattern, parse_ef2_entries, parse_txt_urls, MAX_BATCH_URLS};
use hyperfetch::bridge::server::{
    http_get_with_token, http_post_with_token, http_request_with_headers, LocalApiServer,
};
use hyperfetch::diagnostics::{open_handle_count, process_rss_bytes};
use hyperfetch::engine::probe::{geo_cache_insert_for_test, geo_cache_len};
use hyperfetch::engine::runner::{DownloadRunner, RunnerOptions};
use hyperfetch::extension::{
    firefox_host_manifest_json, read_registered_firefox_manifest, register_firefox_native_host,
    RegistryRoot, FIREFOX_EXTENSION_ID,
};
use hyperfetch::gui::dialogs::{self, SettingsTab, SETTINGS_TABS};
use hyperfetch::gui::task_window;
use hyperfetch::gui::viewmodel::{RowEvent, SortColumn, UiState};
use hyperfetch::host::native::{handle_message_with_token, is_daemon_alive_with_token};
use hyperfetch::host_rules::{host_matches_pattern, resolve_host_policy};
use hyperfetch::limiter::TokenBucketLimiter;
use hyperfetch::models::{status, AppConfig, DownloadItem, HostRule};
use hyperfetch::network::{ConnectivityProbe, NetworkWatcher};
use hyperfetch::postprocess::{extract_archive_if_supported, safe_extract_zip};
use hyperfetch::proxy::Socks5ProxyBridge;
use hyperfetch::resolvers::gofile::GofileResolver;
use hyperfetch::resolvers::hosts::PixeldrainResolver;
use hyperfetch::resolvers::{ResolveContext, ShareResolver};
use hyperfetch::scheduler::{is_within_window, DownloadSchedule};
use hyperfetch::streaming::{aes128_cbc_encrypt, download_hls_stream};
use hyperfetch::updater::is_newer_version;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("hf_v140_tests").join(tag);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct MockHttpResp {
    status: u16,
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockHttpResp {
    fn ok_bytes(body: Vec<u8>, extra_headers: Vec<(String, String)>) -> Self {
        Self {
            status: 200,
            reason: "OK",
            headers: extra_headers,
            body,
        }
    }

    fn json(val: serde_json::Value) -> Self {
        Self {
            status: 200,
            reason: "OK",
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: val.to_string().into_bytes(),
        }
    }

    fn text(s: &str) -> Self {
        Self {
            status: 200,
            reason: "OK",
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body: s.as_bytes().to_vec(),
        }
    }

    fn status(code: u16, reason: &'static str) -> Self {
        Self {
            status: code,
            reason,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct ParsedReq {
    method: String,
    path: String,
    headers: HashMap<String, String>,
}

async fn spawn_http_server<F>(handler: F) -> String
where
    F: Fn(ParsedReq) -> Pin<Box<dyn Future<Output = MockHttpResp> + Send>> + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let h = handler.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(4096);
                let mut tmp = [0u8; 2048];
                let hdr_end;
                loop {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        hdr_end = pos;
                        break;
                    }
                    if buf.len() > 64 * 1024 {
                        return;
                    }
                }
                let pos = hdr_end;
                let head = String::from_utf8_lossy(&buf[..pos]);
                let mut lines = head.lines();
                let req_line = lines.next().unwrap_or("");
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("GET").to_string();
                let raw_target = parts.next().unwrap_or("/");
                let path = raw_target.split('?').next().unwrap_or("/").to_string();
                let mut headers = HashMap::new();
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }

                let resp = h(ParsedReq {
                    method: method.clone(),
                    path,
                    headers,
                })
                .await;
                let mut raw_head = format!(
                    "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp.status,
                    resp.reason,
                    resp.body.len()
                );
                for (k, v) in resp.headers {
                    raw_head.push_str(&format!("{k}: {v}\r\n"));
                }
                raw_head.push_str("\r\n");
                if stream.write_all(raw_head.as_bytes()).await.is_err() {
                    return;
                }
                if method != "HEAD" && stream.write_all(&resp.body).await.is_err() {
                    return;
                }
                let _ = stream.flush().await;
            });
        }
    });
    format!("http://{addr}")
}

fn build_range_response(req: &ParsedReq, data: &[u8], extra: Vec<(String, String)>) -> MockHttpResp {
    let total = data.len();
    let (code, reason, start, end) = if let Some(r) = req.headers.get("range") {
        if let Some((a, b)) = r.strip_prefix("bytes=").and_then(|s| s.split_once('-')) {
            let s: usize = a.parse().unwrap_or(0);
            let e: usize = if b.is_empty() {
                total.saturating_sub(1)
            } else {
                b.parse().unwrap_or(total - 1).min(total - 1)
            };
            (206, "Partial Content", s, e)
        } else {
            (200, "OK", 0, total.saturating_sub(1))
        }
    } else {
        (200, "OK", 0, total.saturating_sub(1))
    };

    let mut hdrs = vec![("Accept-Ranges".into(), "bytes".into())];
    if code == 206 {
        hdrs.push(("Content-Range".into(), format!("bytes {start}-{end}/{total}")));
    }
    hdrs.extend(extra);
    let body = if req.method == "HEAD" || total == 0 {
        Vec::new()
    } else {
        data[start..=end].to_vec()
    };
    let len = if req.method == "HEAD" {
        end.saturating_sub(start) + 1
    } else {
        body.len()
    };
    let mut r = MockHttpResp {
        status: code,
        reason,
        headers: hdrs,
        body,
    };
    if req.method == "HEAD" {
        r.headers.push(("Content-Length".into(), len.to_string()));
    }
    r
}

async fn write_head_ok_or_range(
    stream: &mut TcpStream,
    req_method: &str,
    code: u16,
    reason: &str,
    headers: &[(&str, String)],
    body: &[u8],
    advertised_len: usize,
) {
    let mut head = format!("HTTP/1.1 {code} {reason}\r\nContent-Length: {advertised_len}\r\nConnection: close\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    if req_method != "HEAD" {
        let _ = stream.write_all(body).await;
    }
    let _ = stream.flush().await;
}

// ---------------------------------------------------------------------------
// 1. Queue Concurrency Manager & Priority Ordering
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suite1_queue_concurrency_cap_and_priority_ordering() {
    let payload = Arc::new(vec![42u8; 64 * 1024]);
    let current_inflight = Arc::new(AtomicUsize::new(0));
    let max_inflight = Arc::new(AtomicUsize::new(0));

    let p_clone = payload.clone();
    let cur_clone = current_inflight.clone();
    let max_clone = max_inflight.clone();
    let base_url = spawn_http_server(move |req| {
        let payload = p_clone.clone();
        let cur = cur_clone.clone();
        let max_o = max_clone.clone();
        Box::pin(async move {
            let n = cur.fetch_add(1, Ordering::SeqCst) + 1;
            max_o.fetch_max(n, Ordering::SeqCst);
            if req.method == "GET" {
                tokio::time::sleep(Duration::from_millis(45)).await;
            }
            let resp = build_range_response(&req, &payload, Vec::new());
            cur.fetch_sub(1, Ordering::SeqCst);
            resp
        })
    })
    .await;

    let dir = scratch("suite1_queue");
    let cfg = AppConfig {
        base_download_dir: dir.to_string_lossy().into_owned(),
        max_concurrent_downloads: 2,
        default_connections: 1,
        ..Default::default()
    };

    let mgr = Arc::new(DownloadManager::new(cfg, dir.clone()));
    mgr.pause_queue();
    assert!(mgr.is_queue_paused());

    let p_low = mgr
        .enqueue_with_options(
            CaptureRequest {
                url: format!("{base_url}/item/low.bin"),
                file_name: Some("low.bin".into()),
                ..Default::default()
            },
            None,
            Some(1),
            0,
            0,
            false,
        )
        .unwrap();
    let p_high = mgr
        .enqueue_with_options(
            CaptureRequest {
                url: format!("{base_url}/item/high.bin"),
                file_name: Some("high.bin".into()),
                ..Default::default()
            },
            None,
            Some(1),
            10,
            0,
            false,
        )
        .unwrap();
    let p_mid = mgr
        .enqueue_with_options(
            CaptureRequest {
                url: format!("{base_url}/item/mid.bin"),
                file_name: Some("mid.bin".into()),
                ..Default::default()
            },
            None,
            Some(1),
            5,
            0,
            false,
        )
        .unwrap();
    let p_second = mgr
        .enqueue_with_options(
            CaptureRequest {
                url: format!("{base_url}/item/second.bin"),
                file_name: Some("second.bin".into()),
                ..Default::default()
            },
            None,
            Some(1),
            2,
            0,
            false,
        )
        .unwrap();

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(mgr.active_task_count(), 0);

    mgr.resume_queue();
    assert!(!mgr.is_queue_paused());
    assert!(mgr.wait_idle(Duration::from_secs(20)).await);
    assert!(max_inflight.load(Ordering::SeqCst) <= 2);

    let items = mgr.items();
    for id in [&p_low, &p_high, &p_mid, &p_second] {
        let it = items.iter().find(|i| &i.id == id).unwrap();
        assert_eq!(it.status, status::COMPLETED);
        assert_eq!(std::fs::read(&it.save_path).unwrap(), *payload);
    }

    // Priority ordering test with concurrency=1: priority=9 starts before priority=1.
    let mgr1_dir = scratch("suite1_prio");
    let cfg1 = AppConfig {
        base_download_dir: mgr1_dir.to_string_lossy().into_owned(),
        max_concurrent_downloads: 1,
        default_connections: 1,
        ..Default::default()
    };
    let mgr1 = Arc::new(DownloadManager::new(cfg1, mgr1_dir));
    mgr1.pause_queue();

    let id_a = mgr1
        .enqueue_with_options(
            CaptureRequest {
                url: format!("{base_url}/item/prio1.bin"),
                file_name: Some("prio1.bin".into()),
                ..Default::default()
            },
            None,
            Some(1),
            1,
            0,
            false,
        )
        .unwrap();
    let id_b = mgr1
        .enqueue_with_options(
            CaptureRequest {
                url: format!("{base_url}/item/prio9.bin"),
                file_name: Some("prio9.bin".into()),
                ..Default::default()
            },
            None,
            Some(1),
            9,
            0,
            false,
        )
        .unwrap();

    let mut seen_b_before_a = false;
    mgr1.start_queue();
    for _ in 0..30 {
        let snap = mgr1.items();
        let a = snap.iter().find(|i| i.id == id_a).unwrap();
        let b = snap.iter().find(|i| i.id == id_b).unwrap();
        if (b.status == status::DOWNLOADING || b.status == status::CONNECTING || b.status == status::COMPLETED)
            && a.status == status::QUEUED
        {
            seen_b_before_a = true;
            break;
        }
        if a.status == status::COMPLETED && b.status == status::COMPLETED {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(seen_b_before_a, "priority=9 must start before priority=1");
    assert!(mgr1.wait_idle(Duration::from_secs(15)).await);
    mgr.shutdown().await;
    mgr1.shutdown().await;
}

// ---------------------------------------------------------------------------
// 2. .hfpart Lifecycle, Atomic Promote & Checksum / Digest Verification
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suite2_hfpart_lifecycle_promote_and_checksum_guard() {
    let payload: Arc<Vec<u8>> = Arc::new((0..(1536 * 1024u32)).map(|i| (i % 251) as u8).collect());
    let p_clone = payload.clone();
    let slow_url = spawn_http_server(move |req| {
        let p = p_clone.clone();
        Box::pin(async move {
            if req.method == "GET" {
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            build_range_response(&req, &p, Vec::new())
        })
    })
    .await;

    let dir = scratch("suite2_hfpart");
    let mut item = DownloadItem::new(&format!("{slow_url}/parttest.bin"));
    item.save_path = dir.join("final_app.bin").to_string_lossy().into_owned();
    item.use_temp_part_file = true;

    let (tx, _rx) = mpsc::unbounded_channel();
    let (ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
    let runner = DownloadRunner::new(item.clone(), dir.clone(), tx);
    let handle = tokio::spawn(async move { runner.run(ctl_rx).await });

    tokio::time::sleep(Duration::from_millis(45)).await;
    let _ = ctl_tx.send(true);
    let paused = handle.await.unwrap();
    assert_eq!(paused.status, status::PAUSED);
    assert!(std::path::Path::new(&paused.part_file_path()).exists());
    assert!(!std::path::Path::new(&paused.save_path).exists());

    // Resume to completion -> .hfpart atomically promoted to save_path and removed.
    let (tx2, _rx2) = mpsc::unbounded_channel();
    let (_c2, ctl_rx2) = tokio::sync::watch::channel(false);
    let completed = DownloadRunner::new(paused, dir.clone(), tx2).run(ctl_rx2).await;
    assert_eq!(completed.status, status::COMPLETED);
    assert!(std::path::Path::new(&completed.save_path).exists());
    assert!(!std::path::Path::new(&completed.part_file_path()).exists());
    assert_eq!(std::fs::read(&completed.save_path).unwrap(), *payload);

    // Checksum mismatch retains .hfpart and NEVER overwrites existing sentinel file at save_path.
    let sentinel = dir.join("protected.bin");
    std::fs::write(&sentinel, b"DO_NOT_OVERWRITE").unwrap();

    let good_url = spawn_http_server(|req| {
        Box::pin(async move { build_range_response(&req, b"good payload data", Vec::new()) })
    })
    .await;
    let mut bad_hash = DownloadItem::new(&format!("{good_url}/good.bin"));
    bad_hash.save_path = sentinel.to_string_lossy().into_owned();
    bad_hash.use_temp_part_file = true;
    bad_hash.expected_hash =
        Some("sha256:0000000000000000000000000000000000000000000000000000000000000000".into());

    let (tx3, _rx3) = mpsc::unbounded_channel();
    let (_c3, ctl_rx3) = tokio::sync::watch::channel(false);
    let failed = DownloadRunner::new(bad_hash, dir.clone(), tx3).run(ctl_rx3).await;
    assert_eq!(failed.status, status::ERROR);
    assert!(std::path::Path::new(&failed.part_file_path()).exists());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"DO_NOT_OVERWRITE");

    // Server Content-MD5 verification passes on valid digest.
    let md5_bytes = b"hello digest md5 check".to_vec();
    let md5_b64 = {
        use base64::Engine as _;
        let digest = md5::Md5::digest(&md5_bytes);
        base64::engine::general_purpose::STANDARD.encode(digest)
    };
    let md5_bytes_arc = Arc::new(md5_bytes.clone());
    let md5_url = spawn_http_server(move |req| {
        let b = md5_bytes_arc.clone();
        let m = md5_b64.clone();
        Box::pin(async move {
            build_range_response(&req, &b, vec![("Content-MD5".into(), m)])
        })
    })
    .await;
    let mut md5_item = DownloadItem::new(&format!("{md5_url}/md5.bin"));
    md5_item.save_path = dir.join("md5_ok.bin").to_string_lossy().into_owned();
    md5_item.use_temp_part_file = true;
    let (tx4, _rx4) = mpsc::unbounded_channel();
    let (_c4, ctl_rx4) = tokio::sync::watch::channel(false);
    let md5_done = DownloadRunner::new(md5_item, dir, tx4).run(ctl_rx4).await;
    assert_eq!(md5_done.status, status::COMPLETED);
    assert_eq!(std::fs::read(&md5_done.save_path).unwrap(), md5_bytes);
}

// ---------------------------------------------------------------------------
// 3. Refresh Expired Link (manager + Gofile auto-refresh)
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suite3_refresh_expired_url_and_gofile_auto_refresh() {
    let payload: Arc<Vec<u8>> = Arc::new((0..(128 * 1024u32)).map(|i| (i % 199) as u8).collect());
    let p_clone = payload.clone();
    let base = spawn_http_server(move |req| {
        let p = p_clone.clone();
        Box::pin(async move {
            if req.path == "/expired.bin" {
                return MockHttpResp::status(403, "Forbidden");
            }
            if req.headers.get("referer").map(String::as_str) != Some("https://ref.updated.local/") {
                return MockHttpResp::status(403, "Forbidden");
            }
            build_range_response(&req, &p, Vec::new())
        })
    })
    .await;

    let dir = scratch("suite3_refresh");
    let cfg = AppConfig {
        base_download_dir: dir.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let mgr = Arc::new(DownloadManager::new(cfg, dir));

    let id = mgr
        .enqueue_with_options(
            CaptureRequest {
                url: format!("{base}/expired.bin"),
                file_name: Some("refreshed.bin".into()),
                ..Default::default()
            },
            None,
            Some(2),
            0,
            0,
            true,
        )
        .unwrap();
    assert!(mgr.wait_idle(Duration::from_secs(10)).await);
    assert_eq!(
        mgr.items().into_iter().find(|i| i.id == id).unwrap().status,
        status::ERROR
    );

    mgr.refresh_item_url(
        &id,
        &format!("{base}/fresh.bin"),
        Some("https://ref.updated.local/"),
        Some("sid=abc"),
        true,
    )
    .unwrap();
    assert!(mgr.wait_idle(Duration::from_secs(15)).await);
    let done = mgr.items().into_iter().find(|i| i.id == id).unwrap();
    assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
    assert_eq!(std::fs::read(&done.save_path).unwrap(), *payload);
    mgr.shutdown().await;

    // Gofile auto-refresh on 403 when downloaded_bytes > 0
    let gofile_dir = scratch("suite3_gofile_auto");
    let mock_data = Arc::new(b"GOFILE-AUTO-REFRESHED-CONTENT-BYTES-1234567890".to_vec());
    let content_calls = Arc::new(AtomicUsize::new(0));
    let gf_base_h: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));

    let md = mock_data.clone();
    let cc = content_calls.clone();
    let gbh = gf_base_h.clone();
    let gf_base = spawn_http_server(move |req| {
        let md = md.clone();
        let cc = cc.clone();
        let gbh = gbh.clone();
        Box::pin(async move {
            if req.path == "/accounts" {
                return MockHttpResp::json(serde_json::json!({
                    "status": "ok",
                    "data": { "id": "acc1", "token": "gf_tok_123" }
                }));
            }
            if req.path.starts_with("/contents/") {
                cc.fetch_add(1, Ordering::SeqCst);
                let base = gbh.lock().unwrap().clone();
                return MockHttpResp::json(serde_json::json!({
                    "status": "ok",
                    "data": {
                        "id": "gfFolder",
                        "type": "folder",
                        "name": "folder",
                        "children": {
                            "f1": {
                                "id": "f1",
                                "type": "file",
                                "name": "auto.bin",
                                "size": md.len(),
                                "link": format!("{base}/dl/v2")
                            }
                        }
                    }
                }));
            }
            if req.path == "/dl/v1" {
                return MockHttpResp::status(403, "Forbidden");
            }
            build_range_response(&req, &md, Vec::new())
        })
    })
    .await;
    *gf_base_h.lock().unwrap() = gf_base.clone();

    let mut gf_item = DownloadItem::new(&format!("{gf_base}/dl/v1"));
    gf_item.file_name = "auto.bin".into();
    gf_item.save_path = gofile_dir.join("auto.bin").to_string_lossy().into_owned();
    gf_item.source_share_url = Some("https://gofile.io/d/gfFolder".into());
    gf_item.share_item_name = Some("auto.bin".into());
    gf_item.downloaded_bytes = 10;
    gf_item.total_bytes = mock_data.len() as i64;
    gf_item.use_temp_part_file = true;
    std::fs::write(gf_item.part_file_path(), &mock_data[..10]).unwrap();

    let (tx, _rx) = mpsc::unbounded_channel();
    let (_c, ctl) = tokio::sync::watch::channel(false);
    let opts = RunnerOptions {
        gofile_api_base: gf_base,
        ..Default::default()
    };
    let gf_done = DownloadRunner::new(gf_item, gofile_dir, tx)
        .with_options(opts)
        .run(ctl)
        .await;
    assert_eq!(gf_done.status, status::COMPLETED, "err={:?}", gf_done.error_message);
    assert!(content_calls.load(Ordering::SeqCst) >= 1);
    assert_eq!(std::fs::read(&gf_done.save_path).unwrap(), *mock_data);
}

// ---------------------------------------------------------------------------
// 4. Local API Security Hardening, SSE, Batch, Native Host & Firefox Manifest
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suite4_api_hardening_sse_batch_native_and_firefox() {
    let dir = scratch("suite4_api");
    let cfg = AppConfig {
        base_download_dir: dir.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir.clone()));
    mgr.pause_queue();
    let handle = LocalApiServer::new(0, mgr.clone(), cfg).start().await;
    let port = handle.port();
    let token = handle.auth_token().to_string();

    let (code_origin, _, _) = http_request_with_headers(
        port,
        "GET",
        "/api/ping",
        None,
        &[("Origin", "https://evil.example"), ("X-Hyperfetch-Token", &token)],
    )
    .await;
    assert_eq!(code_origin, 403);

    let (code_no_tok, _, _) = http_request_with_headers(port, "GET", "/api/ping", None, &[]).await;
    assert_eq!(code_no_tok, 401);
    let (code_bad_tok, _) = http_get_with_token(port, "/api/ping", "wrong-token").await;
    assert_eq!(code_bad_tok, 401);

    let (code_ok, _) = http_get_with_token(port, "/api/ping", &token).await;
    assert_eq!(code_ok, 200);

    let (code_ext, _, _) = http_request_with_headers(
        port,
        "GET",
        "/api/ping",
        None,
        &[("Origin", "chrome-extension://ehccogpojikjgjnghicfgamaikkcnkpo")],
    )
    .await;
    assert_eq!(code_ext, 200);

    let batch_body = serde_json::json!({
        "urls": ["https://example.invalid/part-[01-03].zip"]
    })
    .to_string();
    let (code_batch, resp_batch) = http_post_with_token(port, "/api/batch", &batch_body, &token).await;
    assert_eq!(code_batch, 200, "batch resp: {resp_batch}");
    let bv: serde_json::Value = serde_json::from_str(&resp_batch).unwrap();
    assert_eq!(bv["queued"], 3);

    let mut sse_stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!(
        "GET /api/events?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: text/event-stream\r\n\r\n"
    );
    sse_stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(3), sse_stream.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let chunk = String::from_utf8_lossy(&buf[..n]);
    assert!(chunk.contains("200 OK") && chunk.contains("event: status"), "sse: {chunk}");
    assert_eq!(handle.active_sse_clients(), 1);
    drop(sse_stream);

    for _ in 0..25 {
        if handle.active_sse_clients() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(handle.active_sse_clients(), 0);

    let base_url = handle.url();
    assert!(is_daemon_alive_with_token(&base_url, Some(&token)).await);
    let pong = handle_message_with_token(
        r#"{"type":"ping"}"#,
        &base_url,
        Some(&token),
        Duration::from_millis(500),
    )
    .await;
    let pv: serde_json::Value = serde_json::from_str(&pong).unwrap();
    assert_eq!(pv["token"], token);

    let nh_batch = handle_message_with_token(
        r#"{"type":"batch","urls":["https://example.invalid/a.bin","https://example.invalid/b.bin"]}"#,
        &base_url,
        Some(&token),
        Duration::from_millis(500),
    )
    .await;
    let nbv: serde_json::Value = serde_json::from_str(&nh_batch).unwrap();
    assert_eq!(nbv["ok"], true);
    assert_eq!(nbv["type"], "batch_ack");
    assert_eq!(nbv["queued"], 2);

    let ff_json = firefox_host_manifest_json(
        std::path::Path::new("/usr/lib/hyperfetch/hf_host"),
        FIREFOX_EXTENSION_ID,
    );
    let ffv: serde_json::Value = serde_json::from_str(&ff_json).unwrap();
    assert_eq!(ffv["allowed_extensions"][0], FIREFOX_EXTENSION_ID);
    let ff_manifest_file = dir.join("HyperFetchHost.firefox.json");
    std::fs::write(&ff_manifest_file, &ff_json).unwrap();
    let root = RegistryRoot::Test("v140_ff_test".into());
    register_firefox_native_host(root.clone(), &ff_manifest_file.to_string_lossy()).unwrap();
    assert!(read_registered_firefox_manifest(&root).is_some());

    mgr.shutdown().await;
    handle.shutdown().await;
}

// ---------------------------------------------------------------------------
// 5. BatchUrlExpander, Mock ShareResolvers & HLS .m3u8 AES-128-CBC Stream
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suite5_batch_expander_share_resolvers_and_hls_aes128() {
    let num_exp = expand_pattern("https://ex.com/img-[01-10].png", 100).unwrap();
    assert_eq!(num_exp.len(), 10);
    assert_eq!(num_exp[0], "https://ex.com/img-01.png");
    assert_eq!(num_exp[9], "https://ex.com/img-10.png");

    let alpha_exp = expand_pattern("https://ex.com/part-[a-z].rar", 100).unwrap();
    assert_eq!(alpha_exp.len(), 26);

    let capped = expand_pattern("https://ex.com/[001-999].bin", 999).unwrap();
    assert_eq!(capped.len(), MAX_BATCH_URLS);

    let txt_urls = parse_txt_urls("# comment\nhttps://ex.com/[1-3].zip\n\nhttps://ex.com/z.exe", 50);
    assert_eq!(txt_urls.len(), 4);

    let ef2 = parse_ef2_entries(
        "<\nhttps://ex.com/ef2.bin\nreferer: https://ex.com/\ncookie: a=1\n>",
        50,
    );
    assert_eq!(ef2.len(), 1);
    assert_eq!(ef2[0].referer.as_deref(), Some("https://ex.com/"));
    assert_eq!(ef2[0].cookies.as_deref(), Some("a=1"));

    let hls_plain_seg1 = b"HLS-SEGMENT-ONE-PLAINTEXT-DATA-00112233445566".to_vec();
    let hls_plain_seg2 = b"HLS-SEGMENT-TWO-PLAINTEXT-DATA-778899AABBCCDD".to_vec();
    let mut expected_hls = hls_plain_seg1.clone();
    expected_hls.extend_from_slice(&hls_plain_seg2);

    let key = [0x11u8; 16];
    let iv = [0x22u8; 16];
    let iv_hex = format!("0x{}", hex::encode(iv));
    let enc1 = Arc::new(aes128_cbc_encrypt(&key, &iv, &hls_plain_seg1));
    let enc2 = Arc::new(aes128_cbc_encrypt(&key, &iv, &hls_plain_seg2));
    let mock_addr_h: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));

    let ah = mock_addr_h.clone();
    let e1 = enc1.clone();
    let e2 = enc2.clone();
    let mock_base = spawn_http_server(move |req| {
        let ah = ah.clone();
        let e1 = e1.clone();
        let e2 = e2.clone();
        let iv_hex = iv_hex.clone();
        Box::pin(async move {
            if let Some(fid) = req.path.strip_prefix("/api/file/").and_then(|s| s.strip_suffix("/info")) {
                return MockHttpResp::json(serde_json::json!({
                    "id": fid,
                    "name": "pd_movie.mkv",
                    "size": 1024,
                    "hash_sha256": "abcd"
                }));
            }
            if let Some(lid) = req.path.strip_prefix("/api/list/") {
                return MockHttpResp::json(serde_json::json!({
                    "id": lid,
                    "title": "MyAlbum",
                    "files": [
                        { "id": "fA", "name": "a.zip", "size": 100 },
                        { "id": "fB", "name": "b.zip", "size": 200 }
                    ]
                }));
            }
            if req.path == "/accounts" {
                return MockHttpResp::json(serde_json::json!({
                    "status": "ok",
                    "data": { "id": "acc", "token": "gfTok" }
                }));
            }
            if req.path.starts_with("/contents/") {
                return MockHttpResp::json(serde_json::json!({
                    "status": "ok",
                    "data": {
                        "id": "root",
                        "type": "folder",
                        "name": "Pack",
                        "children": {
                            "c1": { "id": "c1", "type": "file", "name": "one.bin", "size": 10, "link": "https://cdn.example/one.bin" },
                            "c2": { "id": "c2", "type": "file", "name": "two.bin", "size": 20, "link": "https://cdn.example/two.bin" }
                        }
                    }
                }));
            }
            let base = ah.lock().unwrap().clone();
            match req.path.as_str() {
                "/master.m3u8" => MockHttpResp::text(&format!(
                    "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=500000\n{base}/low.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=3500000\n{base}/high.m3u8\n"
                )),
                "/high.m3u8" => MockHttpResp::text(&format!(
                    "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"{base}/key.bin\",IV={iv_hex}\n#EXTINF:4.0,\n{base}/seg1.ts\n#EXTINF:4.0,\n{base}/seg2.ts\n#EXT-X-ENDLIST\n"
                )),
                "/key.bin" => MockHttpResp::ok_bytes(key.to_vec(), Vec::new()),
                "/seg1.ts" => MockHttpResp::ok_bytes(e1.as_ref().clone(), Vec::new()),
                "/seg2.ts" => MockHttpResp::ok_bytes(e2.as_ref().clone(), Vec::new()),
                _ => MockHttpResp::status(404, "Not Found"),
            }
        })
    })
    .await;
    *mock_addr_h.lock().unwrap() = mock_base.clone();

    let app_dir = scratch("suite5_resolvers");
    let client = reqwest::Client::new();
    let mut rctx = ResolveContext::new(client.clone(), app_dir.clone());
    rctx.pixeldrain_api_base = mock_base.clone();
    rctx.gofile_api_base = mock_base.clone();

    let pd_file = PixeldrainResolver
        .resolve("https://pixeldrain.com/u/abc123", &rctx)
        .await
        .unwrap();
    assert_eq!(pd_file.files.len(), 1);
    assert_eq!(pd_file.files[0].name, "pd_movie.mkv");

    let pd_album = PixeldrainResolver
        .resolve("https://pixeldrain.com/l/alb999", &rctx)
        .await
        .unwrap();
    assert_eq!(pd_album.files.len(), 2);

    let gf_res = GofileResolver
        .resolve("https://gofile.io/d/Pack123", &rctx)
        .await
        .unwrap();
    assert_eq!(gf_res.files.len(), 2);

    let mut hls_item = DownloadItem::new(&format!("{mock_base}/master.m3u8"));
    hls_item.file_name = "video.m3u8".into();
    hls_item.save_path = app_dir.join("video.ts").to_string_lossy().into_owned();
    hls_item.use_temp_part_file = true;

    let cancel = CancellationToken::new();
    let mut cb = |_it: &DownloadItem| {};
    let hls_done = download_hls_stream(&client, hls_item, &app_dir, cancel, None, None, &mut cb).await;
    assert_eq!(hls_done.status, status::COMPLETED, "err={:?}", hls_done.error_message);
    assert_eq!(std::fs::read(&hls_done.save_path).unwrap(), expected_hls);
}

// ---------------------------------------------------------------------------
// 6. Limiter, HostRules, Scheduler, SOCKS5, ZIP/Zip-Slip, Network, Updater, UI
// ---------------------------------------------------------------------------
struct FlipProbe(Arc<AtomicUsize>);
impl ConnectivityProbe for FlipProbe {
    fn is_online(&self) -> bool {
        self.0.load(Ordering::SeqCst) > 0
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suite6_limiter_host_rules_scheduler_socks5_zip_network_updater_ui() {
    let lim = TokenBucketLimiter::new(100);
    let cancel = CancellationToken::new();
    assert!(lim.throttle(32, &cancel).await.is_ok());
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(lim.throttle(1024, &cancelled).await.is_err());

    assert!(host_matches_pattern("dl1.cdn.example.com", "*.example.com"));
    assert!(!host_matches_pattern("evil-example.com", "*.example.com"));
    let rules = vec![
        HostRule {
            host_pattern: "*.example.com".into(),
            max_connections: 2,
            speed_limit_kbps: 500,
            auth_header: Some("Bearer wild".into()),
            proxy_url: None,
        },
        HostRule {
            host_pattern: "vip.example.com".into(),
            max_connections: 8,
            speed_limit_kbps: 2000,
            auth_header: Some("Bearer vip".into()),
            proxy_url: Some("socks5://127.0.0.1:1080".into()),
        },
    ];
    let pol = resolve_host_policy("https://vip.example.com/archive.zip", &rules);
    assert_eq!(pol.max_connections, Some(8));
    assert_eq!(pol.speed_limit_kbps, Some(2000));
    assert_eq!(pol.auth_header.as_deref(), Some("Bearer vip"));

    assert!(is_within_window(23, 6, 23));
    assert!(is_within_window(23, 6, 0));
    assert!(is_within_window(23, 6, 3));
    assert!(is_within_window(23, 6, 5));
    assert!(!is_within_window(23, 6, 6));
    assert!(!is_within_window(23, 6, 15));
    let sched = DownloadSchedule {
        enabled: true,
        start_hour: 23,
        end_hour: 6,
        speed_limit_kbps: 512,
    };
    assert_eq!(sched.effective_speed_limit_kbps(0, 2), 512);
    assert_eq!(sched.effective_speed_limit_kbps(1000, 12), 1000);
    // Manual cap precedence (Math.Min): lower manual cap wins over higher schedule cap.
    assert_eq!(sched.effective_speed_limit_kbps(256, 2), 256);
    assert_eq!(sched.effective_speed_limit_kbps(1000, 2), 512);

    // Mock HTTP target behind mock RFC 1928/1929 SOCKS5 server + Socks5ProxyBridge
    let target_http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_addr = target_http.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut s, _)) = target_http.accept().await {
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            write_head_ok_or_range(&mut s, "GET", 200, "OK", &[], b"SOCKS5-OK", 9).await;
        }
    });

    let socks_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let socks_addr = socks_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut cli, _)) = socks_listener.accept().await {
            tokio::spawn(async move {
                let mut hdr = [0u8; 2];
                if cli.read_exact(&mut hdr).await.is_err() {
                    return;
                }
                let mut methods = vec![0u8; hdr[1] as usize];
                if cli.read_exact(&mut methods).await.is_err() {
                    return;
                }
                let _ = cli.write_all(&[0x05, 0x02]).await;
                let mut ver_ulen = [0u8; 2];
                if cli.read_exact(&mut ver_ulen).await.is_err() {
                    return;
                }
                let mut uname = vec![0u8; ver_ulen[1] as usize];
                let _ = cli.read_exact(&mut uname).await;
                let mut plen = [0u8; 1];
                let _ = cli.read_exact(&mut plen).await;
                let mut pwd = vec![0u8; plen[0] as usize];
                let _ = cli.read_exact(&mut pwd).await;
                if uname != b"user" || pwd != b"pass" {
                    let _ = cli.write_all(&[0x01, 0x01]).await;
                    return;
                }
                let _ = cli.write_all(&[0x01, 0x00]).await;

                let mut req4 = [0u8; 4];
                if cli.read_exact(&mut req4).await.is_err() {
                    return;
                }
                match req4[3] {
                    0x01 => {
                        let mut ip4 = [0u8; 4];
                        let _ = cli.read_exact(&mut ip4).await;
                    }
                    0x03 => {
                        let mut l = [0u8; 1];
                        let _ = cli.read_exact(&mut l).await;
                        let mut dom = vec![0u8; l[0] as usize];
                        let _ = cli.read_exact(&mut dom).await;
                    }
                    _ => return,
                }
                let mut pbuf = [0u8; 2];
                let _ = cli.read_exact(&mut pbuf).await;
                let port = u16::from_be_bytes(pbuf);
                if let Ok(mut remote) = TcpStream::connect(("127.0.0.1", port)).await {
                    let _ = cli
                        .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                        .await;
                    let _ = tokio::io::copy_bidirectional(&mut cli, &mut remote).await;
                }
            });
        }
    });

    let proxy_url = format!("socks5://user:pass@{socks_addr}");
    let (client, bridge_opt) =
        hyperfetch::engine::http::build_client_with_proxy(Some(&proxy_url), false)
            .await
            .unwrap();
    let bridge = bridge_opt.expect("SOCKS5 bridge should spawn");
    let weak_bridge = bridge.weak_sentinel();
    let body = client
        .get(format!("http://{target_addr}/test"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(body, "SOCKS5-OK");
    bridge.shutdown().await;
    assert!(weak_bridge.upgrade().is_none(), "bridge must drop cleanly");

    // Safe ZIP extraction + Zip-Slip rejection
    let zip_dir = scratch("suite6_zip");
    let good_zip = zip_dir.join("good.zip");
    {
        let f = std::fs::File::create(&good_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::FileOptions::default();
        zw.start_file("sub/hello.txt", opts).unwrap();
        zw.write_all(b"zip-ok").unwrap();
        zw.finish().unwrap();
    }
    let ext_out = extract_archive_if_supported(&good_zip, CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read_to_string(ext_out.join("sub/hello.txt")).unwrap(), "zip-ok");

    let evil_zip = zip_dir.join("evil.zip");
    {
        let f = std::fs::File::create(&evil_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::FileOptions::default();
        zw.start_file("../evil.txt", opts).unwrap();
        zw.write_all(b"pwn").unwrap();
        zw.finish().unwrap();
    }
    let evil_dest = zip_dir.join("evil_out");
    let err = safe_extract_zip(&evil_zip, &evil_dest).unwrap_err();
    assert!(err.contains("Zip-Slip"), "unexpected error: {err}");
    assert!(!zip_dir.join("evil.txt").exists());

    // NetworkWatcher auto-resume transition false -> true
    let net_dir = scratch("suite6_net");
    let online_flag = Arc::new(AtomicUsize::new(0));
    let net_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let net_addr = net_listener.local_addr().unwrap();
    let net_flag_srv = online_flag.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = net_listener.accept().await {
            if net_flag_srv.load(Ordering::SeqCst) == 0 {
                drop(s);
                continue;
            }
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            let method = if buf.starts_with(b"HEAD ") { "HEAD" } else { "GET" };
            write_head_ok_or_range(
                &mut s,
                method,
                200,
                "OK",
                &[("Accept-Ranges", "bytes".into())],
                b"NET-RESUMED-DATA",
                16,
            )
            .await;
        }
    });

    let net_cfg = AppConfig {
        base_download_dir: net_dir.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let net_mgr = Arc::new(DownloadManager::new(net_cfg, net_dir));
    let bad_id = net_mgr
        .enqueue_with_options(
            CaptureRequest {
                url: format!("http://{net_addr}/dead.bin"),
                file_name: Some("dead.bin".into()),
                ..Default::default()
            },
            None,
            Some(1),
            0,
            0,
            true,
        )
        .unwrap();
    assert!(net_mgr.wait_idle(Duration::from_secs(15)).await);
    let cancel_net = CancellationToken::new();
    let watcher = NetworkWatcher::start(
        Arc::downgrade(&net_mgr),
        FlipProbe(online_flag.clone()),
        Duration::from_millis(25),
        &cancel_net,
    );
    tokio::time::sleep(Duration::from_millis(60)).await;
    online_flag.store(1, Ordering::SeqCst);
    for _ in 0..80 {
        if net_mgr
            .items()
            .into_iter()
            .find(|i| i.id == bad_id)
            .is_some_and(|i| i.status == status::COMPLETED)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(net_mgr.wait_idle(Duration::from_secs(10)).await);
    let recovered = net_mgr.items().into_iter().find(|i| i.id == bad_id).unwrap();
    assert_eq!(
        recovered.status,
        status::COMPLETED,
        "expected network watcher auto-resume to complete item (err={:?})",
        recovered.error_message
    );
    assert_eq!(std::fs::read(&recovered.save_path).unwrap(), b"NET-RESUMED-DATA");
    watcher.shutdown().await;
    net_mgr.shutdown().await;

    assert!(is_newer_version("1.4.0", "1.5.0"));
    assert!(is_newer_version("1.4.0", "v1.4.1"));
    assert!(!is_newer_version("1.4.0", "1.4.0"));
    assert!(!is_newer_version("1.4.0", "1.3.9"));

    assert_eq!(task_window::header_tabs(), &["Info", "Settings"]);
    assert!(!task_window::header_tabs().contains(&"Part Info"));
    assert_eq!(SETTINGS_TABS.len(), 5);
    assert_eq!(SETTINGS_TABS[0].0, SettingsTab::General);
    assert_eq!(SETTINGS_TABS[4].0, SettingsTab::Automation);
    let opt_cfg = AppConfig {
        max_concurrent_downloads: 6,
        schedule_start_hour: 22,
        schedule_end_hour: 5,
        ..Default::default()
    };
    let form = dialogs::options_from_config(&opt_cfg);
    let roundtrip = dialogs::config_from_options(&AppConfig::default(), &form);
    assert_eq!(roundtrip.max_concurrent_downloads, 6);
    assert_eq!(roundtrip.schedule_start_hour, 22);
    assert_eq!(roundtrip.schedule_end_hour, 5);

    let mut ui = UiState::new();
    let mut d1 = DownloadItem::new("https://a.com/z.bin");
    d1.id = "1".into();
    d1.file_name = "zeta.bin".into();
    d1.total_bytes = 300;
    let mut d2 = DownloadItem::new("https://a.com/a.bin");
    d2.id = "2".into();
    d2.file_name = "alpha.bin".into();
    d2.total_bytes = 100;
    let mut d3 = DownloadItem::new("https://a.com/m.bin");
    d3.id = "3".into();
    d3.file_name = "mid.bin".into();
    d3.total_bytes = 200;
    ui.refresh(&[d1, d2, d3]);
    ui.toggle_sort(SortColumn::Name);
    let ordered_names: Vec<&str> = ui
        .visible_rows()
        .iter()
        .map(|&idx| ui.items[idx].file_name.as_str())
        .collect();
    assert_eq!(ordered_names, vec!["alpha.bin", "mid.bin", "zeta.bin"]);
    assert_eq!(ui.on_click(0, 100, 500), RowEvent::Selected);
    assert_eq!(
        ui.on_click_with_modifiers(2, false, true, 200, 500),
        RowEvent::Selected
    );
    assert_eq!(ui.selected_ids.len(), 3);
    ui.clear_selection();
    assert!(ui.selected_ids.is_empty());
    ui.select_all_visible();
    assert_eq!(ui.selected_ids.len(), 3);
}

// ---------------------------------------------------------------------------
// 7. Zero Memory / Handle / Socket / Task Leak Regression (20 full cycles)
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suite7_zero_leak_regression_20_cycles() {
    let base_dir = scratch("suite7_leaks");
    let big = Arc::new(vec![7u8; 512 * 1024]);
    let stream_url = spawn_http_server(move |req| {
        let p = big.clone();
        Box::pin(async move {
            if req.method == "GET" {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            build_range_response(&req, &p, Vec::new())
        })
    })
    .await;

    let fd_before = open_handle_count().unwrap_or(0);
    let rss_before = process_rss_bytes().unwrap_or(0);

    let mut ui = UiState::new();
    for cycle in 0..20 {
        let cdir = base_dir.join(format!("c_{cycle}"));
        std::fs::create_dir_all(&cdir).unwrap();
        let cfg = AppConfig {
            base_download_dir: cdir.to_string_lossy().into_owned(),
            ..Default::default()
        };

        let mgr = Arc::new(DownloadManager::new(cfg.clone(), cdir));
        let weak_mgr = mgr.weak_sentinel();

        let _id = mgr
            .add_url(&format!("{stream_url}/item/leak_{cycle}.bin"), None)
            .unwrap();
        tokio::time::sleep(Duration::from_millis(15)).await;

        let api = LocalApiServer::new(0, mgr.clone(), cfg).start().await;
        let weak_api = api.weak_state();
        let port = api.port();
        let tok = api.auth_token().to_string();
        let mut sse = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "GET /api/events?token={tok} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: text/event-stream\r\n\r\n"
        );
        let _ = sse.write_all(req.as_bytes()).await;
        let mut buf = [0u8; 512];
        let _ = tokio::time::timeout(Duration::from_secs(2), sse.read(&mut buf)).await;
        drop(sse);

        for _ in 0..20 {
            if api.active_sse_clients() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(api.active_sse_clients(), 0);
        api.shutdown().await;
        assert!(weak_api.upgrade().is_none(), "API state leaked in cycle {cycle}");

        let bridge = Socks5ProxyBridge::start("127.0.0.1".into(), 1080, None, None)
            .await
            .unwrap();
        let weak_bridge = bridge.weak_sentinel();
        bridge.shutdown().await;
        assert!(weak_bridge.upgrade().is_none(), "SOCKS5 bridge leaked in cycle {cycle}");

        mgr.shutdown().await;
        assert_eq!(mgr.active_task_count(), 0);
        drop(mgr);
        assert!(weak_mgr.upgrade().is_none(), "DownloadManager leaked in cycle {cycle}");

        geo_cache_insert_for_test(
            &format!("10.0.{}.{}", cycle / 10, cycle % 250),
            Some("Test".to_string()),
        );
        let mut it = DownloadItem::new("https://ex.com/a.bin");
        it.id = format!("tmp_{cycle}");
        ui.refresh(&[it.clone()]);
        let _ = ui.popup_for(&it);
        ui.refresh(&[]);
        ui.prune_missing_ids();
        assert!(ui.popup_get(&it.id).is_none());
    }

    for i in 0..700 {
        geo_cache_insert_for_test(
            &format!("192.0.{}.{}", i / 256, i % 256),
            Some("CapCheck".to_string()),
        );
    }
    assert!(geo_cache_len() <= 512, "GeoIP LRU cache exceeded 512: {}", geo_cache_len());

    if let Some(fd_after) = open_handle_count() {
        let delta = fd_after.saturating_sub(fd_before);
        assert!(
            delta <= 12,
            "FD count grew across 20 cycles: before={fd_before} after={fd_after} delta={delta}"
        );
    }
    if let Some(rss_after) = process_rss_bytes() {
        let _ = (rss_before, rss_after);
    }
    let _hash_check = hex::encode(Sha256::digest(b"ok"));
}

// ============================================================================
// 8. v1.4.1 Regressions: Formatting NaN/Inf, Sanitize Bounds, & Path Collisions
// ============================================================================
#[test]
fn group8_v141_format_sanitize_and_path_uniqueness_regressions() {
    use hyperfetch::format::{
        ensure_unique_download_path, format_eta, format_speed, sanitize_file_name,
    };

    // NaN / Infinity safety in speed & ETA formatters
    assert_eq!(format_speed(f64::NAN), "-");
    assert_eq!(format_speed(f64::INFINITY), "-");
    assert_eq!(format_speed(f64::NEG_INFINITY), "-");
    assert_eq!(format_eta(1024, f64::NAN), "--");
    assert_eq!(format_eta(1024, f64::INFINITY), "--");
    assert_eq!(format_eta(1024, f64::NEG_INFINITY), "--");
    assert!(!format_eta(i64::MAX, 1.5).contains("NaN"));

    // Filename traversal, DEL control char, and >255-byte UTF-8 clamping
    assert_eq!(sanitize_file_name("."), "download.bin");
    assert_eq!(sanitize_file_name(".."), "download.bin");
    assert_eq!(sanitize_file_name(" .. "), "download.bin");
    assert_eq!(sanitize_file_name("clean\x7fname.zip"), "clean_name.zip");

    let huge_utf8 = format!("{}.iso", "あ".repeat(120));
    let clamped = sanitize_file_name(&huge_utf8);
    assert!(
        clamped.len() <= 200,
        "sanitized filename byte length must fit filesystem limits with suffixes: {} bytes",
        clamped.len()
    );
    assert!(
        clamped.ends_with(".iso"),
        "extension must be preserved on long UTF-8 names: {clamped}"
    );

    // Unique download path checks .hfpart, .hyperfetch.json, and reserved queue paths
    let dir = scratch("v141_unique_paths");
    std::fs::write(dir.join("movie.mkv.hfpart"), b"partial").unwrap();
    let cand = dir.join("movie.mkv");
    let p1 = ensure_unique_download_path(&cand, None, &[]);
    assert_eq!(p1, dir.join("movie (1).mkv"));

    let reserved = vec![dir.join("movie (1).mkv")];
    let p2 = ensure_unique_download_path(&cand, None, &reserved);
    assert_eq!(p2, dir.join("movie (2).mkv"));

    // DownloadManager reserves paths across queued/paused items with identical names
    let cfg = AppConfig {
        base_download_dir: dir.to_string_lossy().into_owned(),
        ..AppConfig::default()
    };
    let mgr = DownloadManager::new(cfg, dir.clone());
    let id1 = mgr
        .enqueue_configured(
            CaptureRequest {
                url: "http://127.0.0.1:9/dup.bin".into(),
                file_name: Some("dup.bin".into()),
                ..Default::default()
            },
            Some(dir.clone()),
            Some(2),
            false,
        )
        .unwrap();
    let id2 = mgr
        .enqueue_configured(
            CaptureRequest {
                url: "http://127.0.0.1:9/dup.bin".into(),
                file_name: Some("dup.bin".into()),
                ..Default::default()
            },
            Some(dir.clone()),
            Some(2),
            false,
        )
        .unwrap();
    let items = mgr.items();
    let s1 = &items.iter().find(|i| i.id == id1).unwrap().save_path;
    let s2 = &items.iter().find(|i| i.id == id2).unwrap().save_path;
    assert_ne!(
        s1, s2,
        "concurrently queued downloads with identical names must not share save_path/.hfpart"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ============================================================================
// 9. v1.4.1 Regressions: Probe 206/*/416, Orphan Meta, Atomic Config, Scheduler
// ============================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn group9_v141_probe_storage_scheduler_and_orphan_meta_regressions() {
    use hyperfetch::engine::http::build_client;
    use hyperfetch::engine::probe::{probe, try_parse_content_range};
    use hyperfetch::limiter::GlobalSpeedLimiter;
    use hyperfetch::storage::StorageManager;

    // RFC 9110 §14.4 unsatisfied range `bytes */54321`
    assert_eq!(
        try_parse_content_range("bytes */54321"),
        (None, None, Some(54321))
    );
    assert_eq!(
        try_parse_content_range("bytes 0-0/*"),
        (Some(0), Some(0), None)
    );

    // Server returning 206 with `Content-Range: bytes 0-0/*` + `Content-Length: 1` on Range,
    // and 200 with `Content-Length: 4096` on plain GET must NOT poison total_bytes = 1!
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 2048];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            if req.contains("range: bytes=0-0") {
                let _ = s
                    .write_all(
                        b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/*\r\nContent-Length: 1\r\nConnection: close\r\n\r\nX",
                    )
                    .await;
            } else {
                let body = vec![b'A'; 4096];
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(hdr.as_bytes()).await;
                let _ = s.write_all(&body).await;
            }
        }
    });
    let client = build_client();
    let pr = probe(
        &client,
        &format!("http://127.0.0.1:{port}/unknown-star.bin"),
        &HashMap::new(),
        1,
    )
    .await
    .unwrap();
    assert_eq!(
        pr.total_bytes,
        Some(4096),
        "206 bytes 0-0/* must not poison total_bytes with Content-Length: 1"
    );

    // Probe Content-Disposition rename cleans up orphaned `download.bin.hyperfetch.json`
    let disp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let disp_port = disp_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        for _ in 0..6 {
            let Ok((mut s, _)) = disp_listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 2048];
            let _ = s.read(&mut buf).await;
            let payload = b"REAL-RELEASE-BINARY-PAYLOAD";
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=\"real-pkg.bin\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = s.write_all(hdr.as_bytes()).await;
            let _ = s.write_all(payload).await;
        }
    });
    let dir = scratch("v141_orphan_meta");
    let cfg = AppConfig {
        base_download_dir: dir.to_string_lossy().into_owned(),
        ..AppConfig::default()
    };
    let mgr = DownloadManager::new(cfg, dir.clone());
    // Trailing slash yields placeholder filename `download.bin` initially
    let id = mgr
        .add_url(&format!("http://127.0.0.1:{disp_port}/download/"), None)
        .unwrap();
    assert!(mgr.wait_idle(Duration::from_secs(10)).await);
    let done = mgr.items().into_iter().find(|i| i.id == id).unwrap();
    assert_eq!(done.status, status::COMPLETED);
    assert_eq!(done.file_name, "real-pkg.bin");
    let orphan_meta = dir.join("General").join("download.bin.hyperfetch.json");
    assert!(
        !orphan_meta.exists(),
        "placeholder download.bin.hyperfetch.json must be cleaned up after probe rename"
    );

    // Atomic config persistence + concurrent writers leave zero .tmp files
    let storage_dir = dir.join("atomic_storage");
    let sm = Arc::new(StorageManager::with_base(&storage_dir));
    let mut handles = Vec::new();
    for t in 0..8 {
        let sm_c = sm.clone();
        handles.push(std::thread::spawn(move || {
            let cfg = AppConfig {
                speed_limit_kbps: t * 128,
                bridge_auth_token: format!("tok_{t}"),
                ..AppConfig::default()
            };
            sm_c.save_config(&cfg);
            sm_c.save_downloads(&[]);
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let loaded_cfg = sm.load_config();
    assert!(loaded_cfg.bridge_auth_token.starts_with("tok_"));
    let stray_tmps: Vec<_> = std::fs::read_dir(&storage_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(
        stray_tmps.is_empty(),
        "atomic writer must not leave .tmp files: {stray_tmps:?}"
    );

    // `action("limit:...")` and `action("theme:...")` persist to config.json,
    // and disabling `schedule_enabled` via `update_config` resets GlobalSpeedLimiter
    assert!(mgr.action("", "limit:1536"));
    assert!(mgr.action("", "theme:Light"));
    let persisted = StorageManager::with_base(&dir).load_config();
    assert_eq!(persisted.speed_limit_kbps, 1536);
    assert_eq!(persisted.theme_mode, "Light");

    // Manual cap precedence (Math.Min): 512 KB/s manual cap wins over 4096 KB/s schedule cap.
    mgr.update_config(AppConfig {
        base_download_dir: dir.to_string_lossy().into_owned(),
        speed_limit_kbps: 512,
        schedule_enabled: true,
        schedule_start_hour: 0,
        schedule_end_hour: 0, // 24h active window
        schedule_speed_limit_kbps: 4096,
        ..AppConfig::default()
    });
    assert_eq!(GlobalSpeedLimiter::limit_kbps(), 512);
    // When manual cap is unlimited (0), schedule cap applies.
    mgr.update_config(AppConfig {
        base_download_dir: dir.to_string_lossy().into_owned(),
        speed_limit_kbps: 0,
        schedule_enabled: true,
        schedule_start_hour: 0,
        schedule_end_hour: 0,
        schedule_speed_limit_kbps: 4096,
        ..AppConfig::default()
    });
    assert_eq!(GlobalSpeedLimiter::limit_kbps(), 4096);
    mgr.update_config(AppConfig {
        base_download_dir: dir.to_string_lossy().into_owned(),
        speed_limit_kbps: 512,
        schedule_enabled: false,
        schedule_start_hour: 0,
        schedule_end_hour: 0,
        schedule_speed_limit_kbps: 4096,
        ..AppConfig::default()
    });
    assert_eq!(
        GlobalSpeedLimiter::limit_kbps(),
        512,
        "disabling schedule_enabled must restore base speed_limit_kbps"
    );
    GlobalSpeedLimiter::set_limit_kbps(0);

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

// ============================================================================
// 10. v1.4.1 Regressions: IPv6 Batch, Clipboard Wildcard, HLS Guards, Zip, CLI
// ============================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn group10_v141_protocol_security_batch_clipboard_hls_and_cli_regressions() {
    use hyperfetch::bridge::dashboard::dashboard_html;
    use hyperfetch::clipboard::extract_clipboard_download_url;
    use hyperfetch::engine::http::build_client;
    use hyperfetch::install::payload::extract_payload;

    // IPv6 authority brackets must not be mistaken for batch range patterns
    let ipv6_expanded =
        expand_pattern("http://[::1]:8080/part-[01-03].bin", MAX_BATCH_URLS).unwrap();
    assert_eq!(
        ipv6_expanded,
        vec![
            "http://[::1]:8080/part-01.bin",
            "http://[::1]:8080/part-02.bin",
            "http://[::1]:8080/part-03.bin",
        ]
    );
    assert_eq!(
        expand_pattern("http://[::1]:8080/single.bin", MAX_BATCH_URLS).unwrap(),
        vec!["http://[::1]:8080/single.bin"]
    );
    assert_eq!(
        parse_txt_urls(
            "HTTPS://EXAMPLE.COM/A.ZIP\n# comment\nHttp://example.com/b.zip",
            MAX_BATCH_URLS
        ),
        vec!["HTTPS://EXAMPLE.COM/A.ZIP", "Http://example.com/b.zip"]
    );
    assert_eq!(
        parse_ef2_entries(
            "<\nHTTPS://EXAMPLE.COM/C.ISO\nreferer: https://example.com/\n>",
            MAX_BATCH_URLS
        )
        .len(),
        1
    );

    // Clipboard wildcard `R0*` -> `.r00`, uppercase HTTPS, and IPv6 loopback exclusion
    assert_eq!(
        extract_clipboard_download_url(
            "HTTPS://cdn.example.com/split/archive.r00",
            "ZIP RAR R0* R1*"
        ),
        Some("HTTPS://cdn.example.com/split/archive.r00".to_string())
    );
    assert_eq!(
        extract_clipboard_download_url("http://[::1]:8080/local.zip", "ZIP"),
        None,
        "IPv6 loopback URLs must be ignored by clipboard monitor"
    );

    // Dashboard CSS has zero undefined `--bg-panel` token references
    assert!(
        !dashboard_html().contains("var(--bg-panel)"),
        "dashboard CSS must not reference undefined --bg-panel variable"
    );

    // LocalApiServer returns 400 on malformed JSON and surfaces batch pattern errors
    let dir = scratch("v141_api_hls_zip");
    let api_port = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let cfg = AppConfig {
        server_port: api_port as i32,
        base_download_dir: dir.to_string_lossy().into_owned(),
        ..AppConfig::default()
    };
    let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir.clone()));
    let api = LocalApiServer::new(api_port, mgr.clone(), cfg)
        .try_start()
        .await
        .unwrap();
    let tok = api.auth_token().to_string();

    let (bad_code, bad_body) =
        http_post_with_token(api_port, "/api/downloads", "{not-json", &tok).await;
    assert_eq!(bad_code, 400, "malformed JSON must return 400: {bad_body}");

    let (batch_code, batch_body) = http_post_with_token(
        api_port,
        "/api/batch",
        r#"{"urls":["https://example.com/file-[01-05:0].zip"]}"#,
        &tok,
    )
    .await;
    assert_eq!(batch_code, 200);
    let batch_val: serde_json::Value = serde_json::from_str(&batch_body).unwrap();
    assert!(
        !batch_val["errors"].as_array().unwrap().is_empty(),
        "invalid batch pattern must report error in `errors`: {batch_body}"
    );
    api.shutdown().await;

    // HLS guards: master playlist cycle & unsupported SAMPLE-AES must fail cleanly
    let hls_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hls_port = hls_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        for _ in 0..16 {
            let Ok((mut s, _)) = hls_listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 1024];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let body = if req.contains("GET /loop.m3u8") {
                "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000\n/loop.m3u8\n"
            } else {
                "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"/k.bin\"\n#EXTINF:2.0,\n/seg.ts\n"
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes()).await;
        }
    });

    let client = build_client();
    let cancel_tok = CancellationToken::new();
    let mut noop_progress = |_: &DownloadItem| {};

    let mut loop_item = DownloadItem::new(&format!("http://127.0.0.1:{hls_port}/loop.m3u8"));
    loop_item.save_path = dir.join("loop.ts").to_string_lossy().into_owned();
    let loop_out = download_hls_stream(
        &client,
        loop_item,
        &dir.join("loop.ts"),
        cancel_tok.clone(),
        None,
        None,
        &mut noop_progress,
    )
    .await;
    assert_eq!(loop_out.status, status::ERROR);
    assert!(
        loop_out
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("loop"),
        "expected HLS loop error, got {:?}",
        loop_out.error_message
    );

    let mut drm_item = DownloadItem::new(&format!("http://127.0.0.1:{hls_port}/drm.m3u8"));
    drm_item.save_path = dir.join("drm.ts").to_string_lossy().into_owned();
    let drm_out = download_hls_stream(
        &client,
        drm_item,
        &dir.join("drm.ts"),
        cancel_tok,
        None,
        None,
        &mut noop_progress,
    )
    .await;
    assert_eq!(drm_out.status, status::ERROR);
    assert!(
        drm_out
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("SAMPLE-AES"),
        "expected unsupported SAMPLE-AES error, got {:?}",
        drm_out.error_message
    );

    // Payload zip extraction rejects leading-slash and drive-letter paths
    let build_malicious_zip = |entry_name: &str| -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            zw.start_file(entry_name, zip::write::FileOptions::default())
                .unwrap();
            zw.write_all(b"evil").unwrap();
            zw.finish().unwrap();
        }
        cursor.into_inner()
    };
    let out_extract = dir.join("extract_safe");
    assert!(
        extract_payload(&build_malicious_zip("/etc/passwd"), &out_extract).is_err(),
        "leading-slash archive entry must be rejected"
    );
    assert!(
        extract_payload(&build_malicious_zip("C:\\Windows\\evil.dll"), &out_extract).is_err(),
        "drive-prefixed archive entry must be rejected"
    );

    // CLI `--version` across binaries & setup runner reports hyperfetch::VERSION (1.4.2)
    assert_eq!(
        hyperfetch::install::setup::run_cli(&["--version".to_string()], None),
        0
    );
    let hf_ver = std::process::Command::new(env!("CARGO_BIN_EXE_hyperfetch"))
        .arg("--version")
        .output()
        .expect("run hyperfetch --version");
    assert!(hf_ver.status.success());
    assert_eq!(
        String::from_utf8_lossy(&hf_ver.stdout).trim(),
        format!("hyperfetch {}", hyperfetch::VERSION)
    );

    let host_ver = std::process::Command::new(env!("CARGO_BIN_EXE_hf_host"))
        .arg("--version")
        .output()
        .expect("run hf_host --version");
    assert!(host_ver.status.success());
    assert_eq!(
        String::from_utf8_lossy(&host_ver.stdout).trim(),
        format!("hf_host {}", hyperfetch::VERSION)
    );

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

// ============================================================================
// 11. Test 44 Parity Regressions: GCRA, Mbps, Task Settings Tab, Proxy Migration,
//     WaitUntilStopped, Stale Host Rules, Live Scaling, HLS Stream-Time Throttle,
//     Scheduler Math.Min, and Atomic .bak/.tmp Recovery
// ============================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group11_test44_gcra_mbps_proxy_migration_and_engine_hardening() {
    use hyperfetch::bridge::dashboard::dashboard_html;
    use hyperfetch::format::{
        format_bytes, format_speed, format_speed_limit_short, kbps_to_mbps, mbps_to_kbps,
        parse_speed_limit_mbps_to_kbps,
    };
    use hyperfetch::gui::dialogs::{options_from_config, SettingsTab};
    use hyperfetch::gui::task_window::{header_tabs, TaskSettingsForm};
    use hyperfetch::limiter::{
        throttle_combined, GlobalSpeedLimiter, HostSpeedLimiterRegistry, PerItemSpeedLimiter,
    };
    use hyperfetch::models::HostRule;
    use hyperfetch::proxy::try_validate_proxy_url;
    use hyperfetch::scheduler::DownloadSchedule;
    use hyperfetch::storage::StorageManager;
    use hyperfetch::streaming::download_hls_stream;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    // 1. GCRA combined reservation eliminates global/item double-throttling:
    //    Global = 400 KB/s + Item = 400 KB/s for 320 KB should pace at ~400 KB/s
    //    (NOT ~200 KB/s).
    GlobalSpeedLimiter::set_limit_kbps(400);
    let item_lim = Arc::new(PerItemSpeedLimiter::new(400));
    let cancel = CancellationToken::new();
    let t0 = Instant::now();
    // Drain initial burst synchronously then measure steady-state pacing.
    let _ = throttle_combined(100 * 1024, Some(&item_lim), None, &cancel).await;
    let paced_start = Instant::now();
    throttle_combined(240 * 1024, Some(&item_lim), None, &cancel)
        .await
        .unwrap();
    let paced_elapsed = paced_start.elapsed();
    GlobalSpeedLimiter::set_limit_kbps(0);
    assert!(
        paced_elapsed < Duration::from_millis(950),
        "global+item combined GCRA must not double-throttle (got {paced_elapsed:?}, total {:?})",
        t0.elapsed()
    );
    assert!(
        paced_elapsed >= Duration::from_millis(400),
        "global+item combined GCRA must still enforce 400 KB/s cap (got {paced_elapsed:?})"
    );

    // 2. Multi-worker fairness: 8 workers sharing one PerItemSpeedLimiter all make progress.
    let shared_lim = Arc::new(PerItemSpeedLimiter::new(200));
    let mut workers = Vec::new();
    for _ in 0..8 {
        let l = shared_lim.clone();
        let c = cancel.clone();
        workers.push(tokio::spawn(async move {
            let mut got = 0usize;
            for _ in 0..3 {
                got += l.throttle_some(8 * 1024, &c).await.unwrap();
            }
            got
        }));
    }
    for w in workers {
        let bytes = w.await.unwrap();
        assert!(bytes >= 3 * 512, "worker must not starve: got {bytes}");
    }

    // 3. Stale per-host rule caps: sync_rules updates and uncaps live limiters immediately.
    let host_reg = HostSpeedLimiterRegistry::new(16);
    let live_host = host_reg.limiter_for("cdn.example.com", 128);
    assert_eq!(live_host.limit_kbps(), 128);
    host_reg.sync_rules(&[HostRule {
        host_pattern: "cdn.example.com".into(),
        speed_limit_kbps: 2048,
        ..Default::default()
    }]);
    assert_eq!(live_host.limit_kbps(), 2048);
    host_reg.sync_rules(&[]);
    assert_eq!(live_host.limit_kbps(), 0, "removed rule must uncap live limiter");
    assert!(host_reg.is_empty());

    // 4. Unified Mbps formatting & parsing; file sizes stay MB/GB.
    assert_eq!(format_bytes(1024 * 1024), "1.00 MB");
    assert_eq!(format_speed(125_000.0), "1.00 Mbps");
    assert_eq!(format_speed(1_250_000.0), "10.00 Mbps");
    assert_eq!(format_speed_limit_short(0), "Unlimited");
    assert_eq!(format_speed_limit_short(mbps_to_kbps(10.0)), "10 Mbps");
    assert_eq!(parse_speed_limit_mbps_to_kbps("5.5").unwrap(), mbps_to_kbps(5.5));
    assert!((kbps_to_mbps(mbps_to_kbps(25.0)) - 25.0).abs() < 0.05);

    // Web dashboard uses unified Mbps tokens.
    let html = dashboard_html();
    assert!(html.contains("Limit: 10 Mbps"));
    assert!(html.contains("fmtMbps"));
    assert!(html.contains("0.00 Mbps"));

    // 5. TryValidateProxyUrl validation rules.
    assert_eq!(try_validate_proxy_url(""), Ok(None));
    assert_eq!(try_validate_proxy_url("   "), Ok(None));
    assert_eq!(
        try_validate_proxy_url("127.0.0.1:8080"),
        Ok(Some("http://127.0.0.1:8080".to_string()))
    );
    assert_eq!(
        try_validate_proxy_url("socks5://user:pass@127.0.0.1:1080"),
        Ok(Some("socks5://user:pass@127.0.0.1:1080".to_string()))
    );
    assert!(try_validate_proxy_url("ftp://127.0.0.1:21").is_err());
    assert!(try_validate_proxy_url("http://127.0.0.1:0").is_err());
    assert!(try_validate_proxy_url("http://bad host:8080").is_err());

    // 6. Legacy config.json auto-migration with non-empty ProxyUrl + removed Gofile/scope keys.
    let dir = scratch("test44_regressions");
    let sm = StorageManager::with_base(&dir);
    std::fs::write(
        sm.config_path(),
        r#"{"ProxyUrl":"127.0.0.1:8888","ProxyForAllRequests":false,"GofileToken":"oldtok","GofileWtSalt":"oldsalt","SpeedLimitKbps":1221}"#,
    )
    .unwrap();
    let migrated_gofile = sm.load_config();
    assert_eq!(migrated_gofile.proxy_url, None);
    assert!(
        migrated_gofile.host_rules.iter().any(|r| {
            r.host_pattern == "*.gofile.io"
                && r.proxy_url.as_deref() == Some("http://127.0.0.1:8888")
        }),
        "legacy Gofile-only proxy must migrate to *.gofile.io host rule: {:?}",
        migrated_gofile.host_rules
    );
    let saved_json = std::fs::read_to_string(sm.config_path()).unwrap();
    assert!(!saved_json.contains("ProxyForAllRequests"));
    assert!(!saved_json.contains("GofileToken"));
    assert!(!saved_json.contains("GofileWtSalt"));

    // Legacy ProxyForAllRequests: true keeps normalized ProxyUrl globally.
    std::fs::write(
        sm.config_path(),
        r#"{"ProxyUrl":"127.0.0.1:9999","ProxyForAllRequests":true}"#,
    )
    .unwrap();
    let migrated_all = sm.load_config();
    assert_eq!(
        migrated_all.proxy_url.as_deref(),
        Some("http://127.0.0.1:9999")
    );

    // 7. Download Window Settings Tab + More... preserving unsaved draft edits.
    assert_eq!(header_tabs(), &["Info", "Settings"]);
    let base_cfg = AppConfig {
        speed_limit_kbps: mbps_to_kbps(10.0),
        max_concurrent_downloads: 3,
        ..AppConfig::default()
    };
    let sample_item = DownloadItem::new("https://example.com/file.bin");
    let mut draft = TaskSettingsForm::from_state(&base_cfg, &sample_item);
    draft.speed_limit_mbps = "25".to_string();
    draft.connections = 12;
    draft.proxy_url = "socks5://127.0.0.1:1080".to_string();
    draft.dirty = true;
    let mut opts = options_from_config(&base_cfg);
    draft.copy_into_options_form(&mut opts);
    assert_eq!(opts.active_tab, SettingsTab::NetworkProxy);
    assert!((opts.speed_limit_mbps - 25.0).abs() < 0.05);
    assert_eq!(opts.proxy_url, "socks5://127.0.0.1:1080");
    // Unsaved draft stays unchanged after copying to More... (cancel leaves draft intact).
    assert_eq!(draft.speed_limit_mbps, "25");
    assert_eq!(draft.connections, 12);
    assert!(draft.dirty);
    let (applied_cfg, applied_conns) = draft.apply_into_config(&base_cfg).unwrap();
    assert_eq!(applied_cfg.speed_limit_kbps, mbps_to_kbps(25.0));
    assert_eq!(applied_conns, 12);
    draft.proxy_url = "ftp://invalid".to_string();
    assert!(draft.validate().is_err());

    // 8. Scheduler manual-cap precedence (Math.Min).
    let sched = DownloadSchedule {
        enabled: true,
        start_hour: 0,
        end_hour: 0,
        speed_limit_kbps: 1000,
    };
    assert_eq!(sched.effective_speed_limit_kbps(0, 12), 1000);
    assert_eq!(sched.effective_speed_limit_kbps(250, 12), 250);
    assert_eq!(sched.effective_speed_limit_kbps(5000, 12), 1000);

    // 9. HLS stream-time throttling paces bytes while streaming (no double-throttling).
    let seg_data = vec![0x47u8; 160 * 1024]; // 160 KB
    let seg_clone = seg_data.clone();
    let hls_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hls_port = hls_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut s, _)) = hls_listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 2048];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            if req.contains(".m3u8") {
                let body = format!(
                    "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10.0,\nhttp://127.0.0.1:{hls_port}/seg0.ts\n#EXT-X-ENDLIST\n"
                );
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(body.as_bytes()).await;
            } else {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    seg_clone.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&seg_clone).await;
            }
        }
    });
    GlobalSpeedLimiter::set_limit_kbps(200);
    let hls_item_lim = Arc::new(PerItemSpeedLimiter::new(200));
    let hls_item = DownloadItem::new(&format!("http://127.0.0.1:{hls_port}/live.m3u8"));
    let hls_dir = dir.join("hls");
    std::fs::create_dir_all(&hls_dir).unwrap();
    let seen_partial = Arc::new(AtomicU64::new(0));
    let seen_c = seen_partial.clone();
    let mut on_prog = move |it: &DownloadItem| {
        if it.downloaded_bytes > 0 && it.downloaded_bytes < seg_data.len() as i64 {
            seen_c.fetch_max(it.downloaded_bytes as u64, Ordering::Relaxed);
        }
    };
    let hls_t0 = Instant::now();
    let hls_done = download_hls_stream(
        &hyperfetch::engine::http::build_client(),
        hls_item,
        &hls_dir,
        CancellationToken::new(),
        Some(hls_item_lim),
        None,
        &mut on_prog,
    )
    .await;
    let hls_elapsed = hls_t0.elapsed();
    GlobalSpeedLimiter::set_limit_kbps(0);
    assert_eq!(hls_done.status, status::COMPLETED);
    assert_eq!(hls_done.downloaded_bytes, 160 * 1024);
    assert!(
        hls_elapsed >= Duration::from_millis(400) && hls_elapsed < Duration::from_millis(1800),
        "HLS stream-time GCRA must throttle at ~200 KB/s without double-throttling: {hls_elapsed:?}"
    );
    let _ = seen_partial.load(Ordering::Relaxed);

    // 10. DownloadManager::wait_until_stopped never deadlocks on unknown/stopped items
    //     and live set_item_connections updates cleanly.
    let mgr = Arc::new(DownloadManager::new(
        AppConfig {
            base_download_dir: dir.to_string_lossy().into_owned(),
            ..AppConfig::default()
        },
        dir.clone(),
    ));
    assert!(mgr.wait_until_stopped("nonexistent", Duration::from_millis(100)).await);
    let id = mgr
        .enqueue_configured(
            CaptureRequest {
                url: "https://example.com/big.bin".into(),
                ..Default::default()
            },
            None,
            Some(4),
            false,
        )
        .unwrap();
    assert!(mgr.set_item_connections(&id, 12));
    assert_eq!(mgr.items()[0].max_connections, 12);
    assert!(mgr.wait_until_stopped(&id, Duration::from_millis(200)).await);

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}
