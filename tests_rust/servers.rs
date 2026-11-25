//! Server HTTP in-process untuk seluruh suite engine (Task 9).
//!
//! Port perilaku dari `tests/TestSuite.cs`:
//! - `FeatureServer`  -> `FeatureServer` C# (baris 1195-1356)
//! - `MisbehavingServer` -> `MisbehavingServer` C# (baris 957-1187, mode string -> enum `Mode`)
//! - `RangeLieServer` -> `ServeIgnoringRange` C# (baris 702-732), diangkat jadi struct
//!   supaya bisa dipakai berulang oleh test resume/adaptive.
//!
//! Semua server memakai `tokio::net::TcpListener` + parser HTTP manual (baca sampai
//! `\r\n\r\n`, ambil request line + header `Range`/`If-Range`) — tanpa framework HTTP.
//! Setiap server mengekspos `url` dan bisa dimatikan deterministik lewat `shutdown()`
//! (dipanggil otomatis oleh `Drop`); menerima koneksi di task yang di-`abort()` sehingga
//! tidak ada test yang menggantung saat berakhir.
//!
//! Catatan deviasi kecil dari C# (tidak memengaruhi klien yang benar), lihat task-9-report.md:
//! potongan `Chunked` 8 KB (C#: 16 KB) dan batas `DropOnce` 4 KB (C#: 8 KB), plus header
//! digest memakai `Repr-Digest` (C# menulis `Digest`); `ServerDigest::from_headers` membaca
//! keduanya sehingga paritas tetap terjaga.

#![allow(dead_code)]

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

// ---------------------------------------------------------------------------
// Parser + penulis HTTP minimal
// ---------------------------------------------------------------------------

struct Req {
    method: String,
    path: String,
    range: Option<(u64, Option<u64>)>,
    if_range: Option<String>,
    accept_encoding: Option<String>,
    /// SEMUA header request (nama huruf kecil, nilai apa adanya) supaya test capture
    /// bisa membuktikan header sesi extension benar-benar terkirim di jalur unduhan.
    headers: Vec<(String, String)>,
}

fn header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Baca sampai akhir header (`\r\n\r\n`); `None` bila klien menutup lebih dulu.
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut tmp = [0u8; 4096];
    loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(i) = header_end(&buf) {
            return Some(String::from_utf8_lossy(&buf[..i]).into_owned());
        }
        if buf.len() > 64 * 1024 {
            return Some(String::from_utf8_lossy(&buf).into_owned());
        }
    }
}

fn parse_range(value: &str) -> Option<(u64, Option<u64>)> {
    let lower = value.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("bytes=")?.trim();
    let (s, e) = rest.split_once('-')?;
    let start: u64 = s.trim().parse().ok()?;
    let end = if e.trim().is_empty() {
        None
    } else {
        e.trim().parse::<u64>().ok()
    };
    Some((start, end))
}

fn parse_req(head: &str) -> Req {
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let mut range = None;
    let mut if_range = None;
    let mut accept_encoding = None;
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        headers.push((name.to_ascii_lowercase(), value.to_string()));
        if name.eq_ignore_ascii_case("range") {
            range = parse_range(value);
        } else if name.eq_ignore_ascii_case("if-range") {
            if_range = Some(value.to_string());
        } else if name.eq_ignore_ascii_case("accept-encoding") {
            accept_encoding = Some(value.to_string());
        }
    }
    Req {
        method,
        path,
        range,
        if_range,
        accept_encoding,
        headers,
    }
}

async fn send_head(stream: &mut TcpStream, head: &str) {
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.flush().await;
}

async fn send_slice(stream: &mut TcpStream, data: &[u8], offset: usize, len: usize) {
    if len == 0 || offset >= data.len() {
        return;
    }
    let end = (offset + len).min(data.len());
    let _ = stream.write_all(&data[offset..end]).await;
    let _ = stream.flush().await;
}

/// Balas 200 dengan seluruh payload.
async fn write_full_ok(stream: &mut TcpStream, payload: &[u8]) {
    let head = format!(
        "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    send_head(stream, &head).await;
    send_slice(stream, payload, 0, payload.len()).await;
}

/// Balas 206 + `Content-Range`/`Content-Length` benar + slice body.
async fn write_range_ok(stream: &mut TcpStream, payload: &[u8], start: usize, end: usize) {
    let total = payload.len();
    let len = end.saturating_sub(start) + 1;
    let head = format!(
        "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
    );
    send_head(stream, &head).await;
    send_slice(stream, payload, start, len).await;
}

fn gzip(data: &[u8]) -> Vec<u8> {
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).expect("gzip write");
    enc.finish().expect("gzip finish")
}

// ---------------------------------------------------------------------------
// Infrastruktur listen/accept
// ---------------------------------------------------------------------------

type BoxFut = Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
type Handler = Arc<dyn Fn(TcpStream) -> BoxFut + Send + Sync>;

fn spawn_accept(
    listener: TcpListener,
    running: Arc<AtomicBool>,
    handler: Handler,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if !running.load(Ordering::SeqCst) {
                break;
            }
            match listener.accept().await {
                Ok((stream, _)) => {
                    let h = handler.clone();
                    tokio::spawn(async move { h(stream).await });
                }
                Err(_) => {
                    if !running.load(Ordering::SeqCst) {
                        break;
                    }
                }
            }
        }
    })
}

/// Kurangi penghitung koneksi aktif saat handler keluar (termasuk pada `return` awal).
struct ActiveGuard<'a>(&'a AtomicUsize);
impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn clamp(total: usize, range: Option<(u64, Option<u64>)>) -> (usize, usize) {
    if total == 0 {
        return (0, 0);
    }
    let last = total - 1;
    match range {
        Some((s, e)) => {
            let start = (s as usize).min(last);
            let end = (e.unwrap_or(last as u64) as usize).min(last);
            (start, end.max(start))
        }
        None => (0, last),
    }
}

// ---------------------------------------------------------------------------
// FeatureServer
// ---------------------------------------------------------------------------

struct FeatureInner {
    payload: Vec<u8>,
    digest_header: Option<String>,
    /// ETag di balik mutex supaya test bisa MENGGANTI validator setelah probe
    /// (`swap_etag`) — jalur `If-Range` mismatch di tengah resume.
    etag: Mutex<Option<String>>,
    max_concurrent: usize,
    requests: AtomicUsize,
    rate_limited: AtomicUsize,
    active: AtomicUsize,
    if_range_headers: Mutex<Vec<String>>,
    /// Header `Accept-Encoding` tiap request (None bila tak dikirim). Dipakai test
    /// Task 10 untuk membuktikan auto-decompress tidak kembali diam-diam.
    accept_encoding_headers: Mutex<Vec<Option<String>>>,
    /// SEMUA header tiap request (satu set per request, nama huruf kecil). Dipakai test
    /// Task 5 untuk membuktikan capture benar-benar mengirim header sesi extension
    /// (Referer/Cookie/User-Agent/kustom) pada permintaan yang dilayani.
    request_header_sets: Mutex<Vec<Vec<(String, String)>>>,
    /// Pasangan `(range_start, if_range)` untuk setiap request (`range_start = -1`
    /// bila request tanpa `Range`). Dipakai test If-Range jalur satu koneksi untuk
    /// membuktikan tiap request `start > 0` membawa validator dan `start = 0` tidak.
    range_if_range_pairs: Mutex<Vec<(i64, Option<String>)>>,
    /// jejak jumlah koneksi in-flight (`active`) pada tiap request, berurutan. Dipakai
    /// test adaptive: puncak koneksi `active` pada SEPARUH terakhir run (setelah pool
    /// menyusut) harus kecil — bukti paralelisme benar-benar turun, bukan hanya angkanya.
    active_trace: Mutex<Vec<usize>>,
    /// Bila true: setiap permintaan rentang kecil (`start > 0`, panjang <= 16 KB)
    /// ditutup tanpa respons. Dipakai test FIX D (overlap check yang seluruhnya gagal
    /// jaringan harus dianggap belum terverifikasi, bukan "terverifikasi").
    fail_overlap: AtomicBool,
    /// Nomor request (`requests`) SETELAH-nya ETag ditukar ke [`Self::swap_to_etag`].
    /// Deterministik: probe = request #1, jadi `swap_etag_after(1, ..)` mengganti
    /// validator tepat setelah probe. `0` = nonaktif.
    swap_after_request: AtomicUsize,
    swap_to_etag: Mutex<Option<String>>,
}

impl FeatureInner {
    fn extra_headers(&self) -> String {
        let mut extra = String::new();
        if let Some(e) = self.etag.lock().unwrap().as_ref() {
            extra.push_str(&format!("ETag: {e}\r\n"));
        }
        if let Some(d) = &self.digest_header {
            extra.push_str(&format!("Repr-Digest: {d}\r\n"));
        }
        extra.push_str("Last-Modified: Wed, 01 Jan 2025 00:00:00 GMT\r\n");
        extra
    }
}

/// Server byte-range jujur dengan kenop yang dibutuhkan test robustness: mengumumkan
/// digest seluruh berkas, menerbitkan ETag, dan menegakkan batas koneksi (429 bila
/// koneksi aktif melebihi `max_concurrent`). Semantik `If-Range`: header yang TIDAK sama
/// dengan ETag server -> balas 200 + body penuh (bukan 206).
pub struct FeatureServer {
    pub url: String,
    inner: Arc<FeatureInner>,
    running: Arc<AtomicBool>,
    task: Option<JoinHandle<()>>,
}

impl FeatureServer {
    pub async fn new(
        port: u16,
        payload: Vec<u8>,
        digest_header: Option<&str>,
        etag: Option<&str>,
        max_concurrent: usize,
    ) -> Self {
        let inner = Arc::new(FeatureInner {
            payload,
            digest_header: digest_header.map(str::to_string),
            etag: Mutex::new(etag.map(str::to_string)),
            max_concurrent,
            requests: AtomicUsize::new(0),
            rate_limited: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
            if_range_headers: Mutex::new(Vec::new()),
            accept_encoding_headers: Mutex::new(Vec::new()),
            request_header_sets: Mutex::new(Vec::new()),
            range_if_range_pairs: Mutex::new(Vec::new()),
            active_trace: Mutex::new(Vec::new()),
            fail_overlap: AtomicBool::new(false),
            swap_after_request: AtomicUsize::new(0),
            swap_to_etag: Mutex::new(None),
        });
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap_or_else(|e| panic!("FeatureServer bind 127.0.0.1:{port} gagal: {e}"));
        let running = Arc::new(AtomicBool::new(true));
        let handler: Handler = {
            let inner = inner.clone();
            Arc::new(move |stream: TcpStream| -> BoxFut {
                let inner = inner.clone();
                Box::pin(async move { serve_feature(stream, inner).await })
            })
        };
        let task = spawn_accept(listener, running.clone(), handler);
        Self {
            url: format!("http://127.0.0.1:{port}/payload"),
            inner,
            running,
            task: Some(task),
        }
    }

    pub fn requests(&self) -> usize {
        self.inner.requests.load(Ordering::SeqCst)
    }

    pub fn if_range_headers(&self) -> Vec<String> {
        self.inner.if_range_headers.lock().unwrap().clone()
    }

    /// Semua nilai header `Accept-Encoding` yang pernah diterima (None = tidak ada).
    pub fn accept_encoding_headers(&self) -> Vec<Option<String>> {
        self.inner.accept_encoding_headers.lock().unwrap().clone()
    }

    /// Satu set header lengkap per request yang pernah diterima (nama huruf kecil).
    /// Dipakai test Task 5 untuk membuktikan header sesi capture benar-benar terkirim.
    pub fn request_header_sets(&self) -> Vec<Vec<(String, String)>> {
        self.inner.request_header_sets.lock().unwrap().clone()
    }

    /// Set header request TERAKHIR yang diterima (kosong bila belum ada).
    pub fn last_request_headers(&self) -> Vec<(String, String)> {
        self.inner
            .request_header_sets
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default()
    }

    /// Ganti ETag server SETELAH probe berjalan. Dipakai test If-Range mismatch di
    /// tengah resume: probe sudah memanen validator lama, lalu server berganti, sehingga
    /// permintaan range sungguhan membawa `If-Range` basi dan dibalas 200 + body penuh.
    pub fn swap_etag(&self, new: &str) {
        *self.inner.etag.lock().unwrap() = Some(new.to_string());
    }

    /// Pasangan `(range_start, if_range)` tiap request (`range_start = -1` bila tanpa
    /// `Range`). Dipakai test If-Range jalur satu koneksi (FIX E2).
    pub fn range_if_range_pairs(&self) -> Vec<(i64, Option<String>)> {
        self.inner.range_if_range_pairs.lock().unwrap().clone()
    }

    /// Puncak koneksi in-flight (`active`) pada RONDE TERAKHIR run. Engine membuka
    /// sekumpulan koneksi per ronde supervisor; setelah pool menyusut (429 berulang),
    /// ronde terakhir membuka jauh lebih sedikit koneksi. Ronde terakhir dideteksi
    /// sebagai potongan yang dimulai pada indeks terakhir dengan nilai `1` yang
    /// didahului nilai `> 1` (awal ronde baru setelah semua koneksi sebelumnya tutup).
    pub fn late_peak_active(&self) -> usize {
        let trace = self.inner.active_trace.lock().unwrap();
        let mut start = 0usize;
        for i in 1..trace.len() {
            if trace[i] == 1 && trace[i - 1] > 1 {
                start = i;
            }
        }
        trace[start..].iter().copied().max().unwrap_or(0)
    }

    /// Puncak koneksi in-flight sepanjang run (bukti paralelisme pernah besar).
    pub fn peak_active(&self) -> usize {
        self.inner
            .active_trace
            .lock()
            .unwrap()
            .iter()
            .copied()
            .max()
            .unwrap_or(0)
    }

    /// Seluruh jejak `active` per request (diagnostik).
    pub fn active_trace(&self) -> Vec<usize> {
        self.inner.active_trace.lock().unwrap().clone()
    }

    /// Aktifkan mode "tutup koneksi untuk rentang kecil": setiap permintaan dengan
    /// `start > 0` dan panjang <= 16 KB ditutup tanpa respons (gagal jaringan) — dipakai
    /// test FIX D agar semua spot-check overlap gagal karena jaringan, bukan karena
    /// server menolak melayani range.
    pub fn fail_overlap_requests(&self) {
        self.inner.fail_overlap.store(true, Ordering::SeqCst);
    }

    /// Tukar ETag menjadi `new` SETELAH request ke-`n`. Deterministik (probe = request
    /// #1) dan dipakai test If-Range mismatch mid-resume (FIX E1): probe memanen
    /// validator lama, request range sesudahnya membawa `If-Range` basi.
    pub fn swap_etag_after(&self, n: usize, new: &str) {
        *self.inner.swap_to_etag.lock().unwrap() = Some(new.to_string());
        self.inner.swap_after_request.store(n, Ordering::SeqCst);
    }

    /// Apakah request mana pun pernah membawa header `If-Range`.
    pub fn sent_any_if_range(&self) -> bool {
        !self.inner.if_range_headers.lock().unwrap().is_empty()
    }

    /// Apakah server pernah membalas 429 (batas `max_concurrent` terlampaui).
    pub fn saw_rate_limited_requests(&self) -> bool {
        self.inner.rate_limited.load(Ordering::SeqCst) > 0
    }

    /// Jumlah balasan 429 yang sudah dikirim (dilaporkan oleh test adaptive).
    pub fn rate_limited_requests(&self) -> usize {
        self.inner.rate_limited.load(Ordering::SeqCst)
    }

    pub fn shutdown(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}

impl Drop for FeatureServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn serve_feature(mut stream: TcpStream, inner: Arc<FeatureInner>) {
    let active = inner.active.fetch_add(1, Ordering::SeqCst) + 1;
    let _guard = ActiveGuard(&inner.active);

    // Catat jumlah koneksi in-flight saat request ini datang; test adaptive memakai
    // puncak pada separuh terakhir sebagai bukti paralelisme benar-benar menyusut.
    inner.active_trace.lock().unwrap().push(active);

    let Some(head) = read_head(&mut stream).await else {
        return;
    };
    inner.requests.fetch_add(1, Ordering::SeqCst);
    let req_no = inner.requests.load(Ordering::SeqCst);
    // FIX E1 fixture: tukar validator SETELAH request ke-`swap_after_request` (probe = #1),
    // supaya permintaan range berikutnya membawa `If-Range` yang sudah basi.
    let swap_after = inner.swap_after_request.load(Ordering::SeqCst);
    if swap_after != 0 && req_no > swap_after {
        if let Some(new) = inner.swap_to_etag.lock().unwrap().clone() {
            *inner.etag.lock().unwrap() = Some(new);
        }
    }
    let req = parse_req(&head);
    if let Some(ir) = &req.if_range {
        inner.if_range_headers.lock().unwrap().push(ir.clone());
    }
    inner
        .accept_encoding_headers
        .lock()
        .unwrap()
        .push(req.accept_encoding.clone());
    inner
        .request_header_sets
        .lock()
        .unwrap()
        .push(req.headers.clone());
    inner.range_if_range_pairs.lock().unwrap().push((
        req.range.map(|(s, _)| s as i64).unwrap_or(-1),
        req.if_range.clone(),
    ));

    // FIX D fixture: tutup koneksi tanpa respons untuk permintaan rentang kecil.
    if inner.fail_overlap.load(Ordering::SeqCst) {
        if let Some((s, e)) = req.range {
            if s > 0 && (e.unwrap_or(s) - s + 1) <= 16 * 1024 {
                return;
            }
        }
    }

    if inner.max_concurrent > 0 && active > inner.max_concurrent {
        inner.rate_limited.fetch_add(1, Ordering::SeqCst);
        send_head(
            &mut stream,
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        return;
    }

    let total = inner.payload.len();
    let extra = inner.extra_headers();
    let (start, end) = clamp(total, req.range);

    let current_etag = inner.etag.lock().unwrap().clone();
    let if_range_ok = match &req.if_range {
        None => true,
        Some(v) => current_etag.as_deref() == Some(v.as_str()),
    };
    let served206 = req.range.is_some() && if_range_ok;

    if served206 {
        let len = end - start + 1;
        let head = format!(
            "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\n{extra}Content-Type: application/octet-stream\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
        );
        send_head(&mut stream, &head).await;
        send_slice(&mut stream, &inner.payload, start, len).await;
    } else {
        let head = format!(
            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\n{extra}Content-Type: application/octet-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
        );
        send_head(&mut stream, &head).await;
        send_slice(&mut stream, &inner.payload, 0, total).await;
    }
}

// ---------------------------------------------------------------------------
// MisbehavingServer
// ---------------------------------------------------------------------------

/// Setiap mode mereproduksi satu cacat server dunia nyata yang harus ditelan engine
/// tanpa merusak berkas.
#[derive(Clone, Debug)]
pub enum Mode {
    /// Server byte-range jujur.
    Normal,
    /// Mengaku 206 tapi `Content-Range` selalu mulai di offset salah (head berkas).
    Shifted,
    /// Header `Content-Length` penuh tapi body dipotong lalu koneksi ditutup.
    ShortBody,
    /// `Transfer-Encoding: chunked`, potongan 8 KB.
    Chunked,
    /// Body di-gzip + `Content-Encoding: gzip` + `Content-Length` terkompresi.
    Gzip,
    /// 416 untuk setiap request ber-`Range`; 200 + body penuh tanpa `Range`.
    Range416,
    /// `limit` permintaan pertama -> 429 + `Retry-After: 1`; setelah itu normal.
    Flaky429 { limit: usize },
    /// Tutup koneksi setelah 4 KB body pada permintaan ber-`Range` pertama.
    DropOnce,
    /// Satu slice file (offset 1.048.576..1.310.720) PERMANEN `403 Forbidden`; permintaan
    /// lain normal. Paritas `case "failone"` C# (`tests/TestSuite.cs:1105-1113`): error
    /// klien permanen harus muncul sebagai 403 dengan alasan nyata, bukan sukses diam-diam
    /// atau retry tak berujung.
    FailOne,
    /// `Range: bytes=0-0` dibalas **206 jujur** (probe menyimpulkan `supports_range = true`),
    /// tetapi setiap range sungguhan dibalas **200 + body penuh dari byte 0** sementara
    /// `Accept-Ranges: bytes` tetap diumumkan. Kelas korupsi nyata (CDN Proton): engine
    /// harus mendeteksi respons range yang tidak diminta dan jatuh ke satu koneksi,
    /// bukan menulis body penuh di offset segmen. Berbeda dari `RangeLieServer`, yang
    /// membohongi sejak probe sehingga validasi level segmen tak pernah teruji.
    RangeIgnoredAfterProbe,
    /// Membalas `403 Forbidden` tanpa body signifikan untuk SETIAP permintaan. Error
    /// klien permanen seperti ini tidak akan membaik sendiri, jadi engine TIDAK boleh
    /// meretry-nya (paritas `IsRetryable` C# `src/DownloadEngine.cs:846-873`).
    ForbiddenAlways,
    /// `Content-Encoding: gzip` + `Accept-Ranges: bytes`, dan `bytes=0-0` dibalas **206**
    /// dengan `Content-Range` atas oktet terkode — probe sempat melihat "range didukung"
    /// pada respons berkode. Engine wajib menolak jalur segmented untuk entitas berkode
    /// dan menyelesaikan byte-exact sebagai satu koneksi (FIX C).
    GzipRanged,
    /// `Content-Encoding: gzip` + `Content-Length` penuh, tetapi koneksi ditutup setelah
    /// separuh body terkode (stream gzip terpotong). Engine TIDAK boleh mengklaim selesai
    /// (FIX B).
    GzipTruncated,
    /// Balas `HTTP/1.1 302 Found` + `Content-Length: 0` + `Connection: close` **tanpa**
    /// header `Location` (seperti nginx Telegram Web untuk `/k/d/...` langsung). Paritas
    /// mock server C# `RunExcludedHostTest` (`tests/TestSuite.cs:1959-1989`): engine harus
    /// melaporkan error permanen yang jelas (menyebut `302` dan `Location`), bukan
    /// menggantung atau meretry tanpa ujung.
    RedirectNoLocation,
}

struct MisInner {
    payload: Vec<u8>,
    requests: AtomicUsize,
    range_hits: AtomicUsize,
    fail_one: Mutex<HashMap<String, usize>>,
    /// Header `Accept-Encoding` tiap request (None bila tak dikirim); dipakai test Task 10.
    accept_encoding_headers: Mutex<Vec<Option<String>>>,
}

pub struct MisbehavingServer {
    pub url: String,
    inner: Arc<MisInner>,
    running: Arc<AtomicBool>,
    task: Option<JoinHandle<()>>,
}

impl MisbehavingServer {
    pub async fn new(port: u16, payload: Vec<u8>, mode: Mode) -> Self {
        let inner = Arc::new(MisInner {
            payload,
            requests: AtomicUsize::new(0),
            range_hits: AtomicUsize::new(0),
            fail_one: Mutex::new(HashMap::new()),
            accept_encoding_headers: Mutex::new(Vec::new()),
        });
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap_or_else(|e| panic!("MisbehavingServer bind 127.0.0.1:{port} gagal: {e}"));
        let running = Arc::new(AtomicBool::new(true));
        let handler: Handler = {
            let inner = inner.clone();
            Arc::new(move |stream: TcpStream| -> BoxFut {
                let inner = inner.clone();
                let mode = mode.clone();
                Box::pin(async move { serve_misbehaving(stream, inner, mode).await })
            })
        };
        let task = spawn_accept(listener, running.clone(), handler);
        Self {
            url: format!("http://127.0.0.1:{port}/payload"),
            inner,
            running,
            task: Some(task),
        }
    }

    pub fn requests(&self) -> usize {
        self.inner.requests.load(Ordering::SeqCst)
    }

    /// Jumlah permintaan yang benar-benar diterima server. Dipakai test error-klien
    /// permanen (`ForbiddenAlways`) untuk membuktikan tidak ada retry storm.
    pub fn request_count(&self) -> usize {
        self.inner.requests.load(Ordering::SeqCst)
    }

    /// Semua nilai header `Accept-Encoding` yang pernah diterima (None = tidak ada).
    pub fn accept_encoding_headers(&self) -> Vec<Option<String>> {
        self.inner.accept_encoding_headers.lock().unwrap().clone()
    }

    pub fn shutdown(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}

impl Drop for MisbehavingServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn serve_misbehaving(mut stream: TcpStream, inner: Arc<MisInner>, mode: Mode) {
    let Some(head) = read_head(&mut stream).await else {
        return;
    };
    let request_no = inner.requests.fetch_add(1, Ordering::SeqCst) + 1;
    let req = parse_req(&head);
    inner
        .accept_encoding_headers
        .lock()
        .unwrap()
        .push(req.accept_encoding.clone());
    let total = inner.payload.len();
    let has_range = req.range.is_some();
    let (start, end) = clamp(total, req.range);
    let range_hit = if has_range {
        inner.range_hits.fetch_add(1, Ordering::SeqCst) + 1
    } else {
        0
    };
    let payload = inner.payload.clone();

    match mode {
        Mode::Normal => {
            if has_range {
                write_range_ok(&mut stream, &payload, start, end).await;
            } else {
                write_full_ok(&mut stream, &payload).await;
            }
        }

        Mode::Shifted => {
            if has_range {
                // Mengaku 206 tetapi selalu mengirim head berkas + `Content-Range` mulai 0,
                // jadi setiap permintaan ber-start > 0 melihat offset yang salah.
                let last = total.saturating_sub(1);
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes 0-{last}/{total}\r\nContent-Type: application/octet-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                );
                send_head(&mut stream, &head).await;
                send_slice(&mut stream, &payload, 0, total).await;
            } else {
                write_full_ok(&mut stream, &payload).await;
            }
        }

        Mode::ShortBody => {
            let len = end.saturating_sub(start) + 1;
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
            );
            send_head(&mut stream, &head).await;
            // Klaim `len` byte, kirim hanya paling banyak 16 KB, lalu tutup koneksi.
            let send = len.min(16384);
            send_slice(&mut stream, &payload, start, send).await;
        }

        Mode::Chunked => {
            send_head(
                &mut stream,
                "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            )
            .await;
            let mut off = 0usize;
            while off < total {
                let n = (total - off).min(8192);
                let size = format!("{n:x}\r\n");
                let _ = stream.write_all(size.as_bytes()).await;
                let _ = stream.write_all(&payload[off..off + n]).await;
                let _ = stream.write_all(b"\r\n").await;
                off += n;
            }
            let _ = stream.write_all(b"0\r\n\r\n").await;
            let _ = stream.flush().await;
        }

        Mode::Gzip => {
            let coded = gzip(&payload);
            let head = format!(
                "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Encoding: gzip\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                coded.len()
            );
            send_head(&mut stream, &head).await;
            let _ = stream.write_all(&coded).await;
            let _ = stream.flush().await;
        }

        Mode::Range416 => {
            if has_range {
                send_head(
                    &mut stream,
                    &format!(
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                )
                .await;
            } else {
                write_full_ok(&mut stream, &payload).await;
            }
        }

        Mode::Flaky429 { limit } => {
            if request_no <= limit {
                send_head(
                    &mut stream,
                    "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            } else if has_range {
                write_range_ok(&mut stream, &payload, start, end).await;
            } else {
                write_full_ok(&mut stream, &payload).await;
            }
        }

        Mode::DropOnce => {
            if !has_range {
                write_full_ok(&mut stream, &payload).await;
            } else if range_hit == 1 {
                // Header benar, lalu koneksi mati di tengah body (setelah 4 KB).
                let len = end.saturating_sub(start) + 1;
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                );
                send_head(&mut stream, &head).await;
                let send = len.min(4096);
                send_slice(&mut stream, &payload, start, send).await;
            } else {
                write_range_ok(&mut stream, &payload, start, end).await;
            }
        }

        Mode::RangeIgnoredAfterProbe => {
            match req.range {
                // Probe 1 byte dilayani jujur supaya engine mempercayai byte range...
                Some((0, Some(0))) => write_range_ok(&mut stream, &payload, 0, 0).await,
                // ...lalu setiap range sungguhan diabaikan: 200 + body penuh dari byte 0.
                Some(_) => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                    );
                    send_head(&mut stream, &head).await;
                    send_slice(&mut stream, &payload, 0, total).await;
                }
                None => write_full_ok(&mut stream, &payload).await,
            }
        }

        Mode::FailOne => {
            // Paritas C# `case "failone"`: satu slice file permanen 403, sisanya normal.
            if let Some((range_start, _)) = req.range {
                if (1_048_576..1_310_720).contains(&range_start) {
                    send_head(
                        &mut stream,
                        "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                    return;
                }
            }
            if has_range {
                write_range_ok(&mut stream, &payload, start, end).await;
            } else {
                write_full_ok(&mut stream, &payload).await;
            }
        }

        Mode::ForbiddenAlways => {
            // 403 tanpa body signifikan untuk SETIAP permintaan (error klien permanen).
            send_head(
                &mut stream,
                "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        }

        Mode::GzipRanged => {
            let coded = gzip(&payload);
            match req.range {
                // Probe satu byte dilayani 206 — tetapi responsnya berkode, jadi engine
                // tidak boleh mempercayai dukungan range.
                Some((0, Some(0))) => {
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Encoding: gzip\r\nContent-Type: application/octet-stream\r\nContent-Range: bytes 0-0/{}\r\nContent-Length: 1\r\nConnection: close\r\n\r\n",
                        coded.len()
                    );
                    send_head(&mut stream, &head).await;
                    send_slice(&mut stream, &coded, 0, 1).await;
                }
                _ => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Encoding: gzip\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        coded.len()
                    );
                    send_head(&mut stream, &head).await;
                    let _ = stream.write_all(&coded).await;
                    let _ = stream.flush().await;
                }
            }
        }

        Mode::GzipTruncated => {
            let coded = gzip(&payload);
            let head = format!(
                "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Encoding: gzip\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                coded.len()
            );
            send_head(&mut stream, &head).await;
            // Klaim seluruh panjang terkode, kirim hanya separuh, lalu tutup koneksi.
            let half = (coded.len() / 2).max(1);
            send_slice(&mut stream, &coded, 0, half).await;
        }

        Mode::RedirectNoLocation => {
            // 302 tanpa header `Location` sama sekali; body kosong (Content-Length: 0).
            send_head(
                &mut stream,
                "HTTP/1.1 302 Found\r\nContent-Type: text/html\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        }
    }
}

// ---------------------------------------------------------------------------
// RangeLieServer
// ---------------------------------------------------------------------------

struct LieInner {
    payload: Vec<u8>,
}

/// Mengumumkan `Accept-Ranges: bytes` tetapi mengabaikan setiap `Range` (termasuk
/// `bytes=0-0`): selalu menjawab 200 + body penuh dari byte 0. (Port persis dari
/// `ServeIgnoringRange` C#, `tests/TestSuite.cs:702-732` — server pembohong Proton.)
/// Probe melihat 200 sehingga `supports_range = false` dan engine jatuh ke satu koneksi.
pub struct RangeLieServer {
    pub url: String,
    inner: Arc<LieInner>,
    running: Arc<AtomicBool>,
    task: Option<JoinHandle<()>>,
}

impl RangeLieServer {
    pub async fn new(port: u16, payload: Vec<u8>) -> Self {
        let inner = Arc::new(LieInner { payload });
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap_or_else(|e| panic!("RangeLieServer bind 127.0.0.1:{port} gagal: {e}"));
        let running = Arc::new(AtomicBool::new(true));
        let handler: Handler = {
            let inner = inner.clone();
            Arc::new(move |stream: TcpStream| -> BoxFut {
                let inner = inner.clone();
                Box::pin(async move { serve_lie(stream, inner).await })
            })
        };
        let task = spawn_accept(listener, running.clone(), handler);
        Self {
            url: format!("http://127.0.0.1:{port}/payload"),
            inner,
            running,
            task: Some(task),
        }
    }

    pub fn shutdown(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}

impl Drop for RangeLieServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn serve_lie(mut stream: TcpStream, inner: Arc<LieInner>) {
    let Some(_head) = read_head(&mut stream).await else {
        return;
    };
    let total = inner.payload.len();
    let payload = &inner.payload;

    // Abaikan `Range` sepenuhnya (termasuk `bytes=0-0`), tetap klaim `Accept-Ranges: bytes`.
    // Paritas `ServeIgnoringRange` C#: selalu 200 + body penuh + nama file Proton.
    let head = format!(
        "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Disposition: attachment; filename=\"ProtonVPN_like_setup.exe\"\r\nContent-Type: application/octet-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
    );
    send_head(&mut stream, &head).await;
    send_slice(&mut stream, payload, 0, total).await;
}
