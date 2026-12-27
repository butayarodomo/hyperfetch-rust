//! Runner unduhan **single-stream** + gate penyelesaian — port `src/DownloadEngine.cs`.
//!
//! Cakupan Task 13 (jalur segmented multi-koneksi dikerjakan Task 14):
//! - `ExecuteDownloadAsync` (1014-1284) hanya cabang single-stream,
//! - `RunSingleStreamWorker` (1321-1481),
//! - `VerifyCompletedFile` (811-830), gate ukuran + PE + digest (1201-1258),
//! - jalur `Paused` saat `cancel` (1187-1200),
//! - `EnsureUniquePath` saat mengisi `save_path` (345-354, 425-441).
//!
//! KONTRAK: semua request lewat [`crate::engine::http::build_client`] +
//! `Accept-Encoding: identity`. `save_path` selalu diisi lewat
//! `format::ensure_unique_path(kandidat, Some(&item.save_path))` supaya resume file
//! parsial tidak di-rename jadi `nama (1).ext`.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT_ENCODING, CONTENT_RANGE, IF_RANGE, LOCATION, RANGE};
use reqwest::Client;
use tokio::sync::{
    mpsc::{Sender, UnboundedSender},
    watch,
};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use crate::engine::error::{is_retryable, is_timeout, rate_limit_status, wait_before_retry, EngineError};
use crate::engine::http::{build_client_with_proxy, ACCEPT_ENCODING_IDENTITY};
use crate::engine::plan;
use crate::engine::probe::{self, ProbeResult};
use crate::format;
use crate::integrity::{DiskGuard, Durability, FileHasher, HashAlgorithmKind, HashExpectation, ServerDigest};
use crate::limiter::{any_limiter_active, throttle_some_combined_watch, Cancelled, TokenBucketLimiter};
use crate::models::{status, DownloadItem, SegmentState};
use crate::pe;
use crate::resolvers::{self, ResolveContext, ResolverRegistry};
use crate::storage::StorageManager;
use crate::streaming;

/// Percobaan maksimum satu body single-stream (paritas C# `maxAttempts = 6`).
const MAX_ATTEMPTS: u32 = 6;
/// Selang minimum antar update ke `tx` untuk jalur single-stream/dekode, ms.
const UPDATE_INTERVAL_MS: u128 = 300;
/// Selang monitor progres segmented (`run_segmented`), ms.
const MONITOR_INTERVAL_MS: u64 = 250;
/// Lebar jendela geser pengukuran kecepatan (detik) agar laju tidak anjlok tajam oleh jeda sesaat.
const SPEED_WINDOW: Duration = Duration::from_millis(2000);
/// Percobaan probe (paritas C# `maxProbeAttempts = 3`).
const PROBE_ATTEMPTS: u32 = 3;
/// Percobaan maksimum satu range segmen melampaui percobaan pertama (paritas C#
/// `DownloadSegmentRange`: `maxRetries = 4`).
const SEGMENT_MAX_RETRIES: u32 = 4;
/// Ronde spawn ulang pool setelah semua worker keluar ketika progres terhenti atau kena rate-limit.
const SUPERVISOR_MAX_ROUNDS: u32 = 16;
/// Ukuran batch buffer per worker sebelum dikirim ke `spawn_blocking` writer (256 KiB, MDM `BATCH`).
const WRITE_BATCH_BYTES: usize = 256 * 1024;
/// Maksimum gabung beberapa batch dalam satu panggilan tulis disk asinkron (4 MiB, MDM `WRITE_MAX`).
const WRITE_MAX_COALESCE: usize = 4 * 1024 * 1024;
/// Flush berkala maksimum meski koneksi pelan agar progres & pause tetap responsif (MDM `FLUSH_EVERY`).
const WRITE_FLUSH_EVERY: Duration = Duration::from_millis(350);
/// Batas memori menunggu disk per worker sebelum menerapkan backpressure (16 MiB).
const MAX_PENDING_WRITE_BYTES: u64 = 16 * 1024 * 1024;
/// Ambang waktu menunggu disk (>= 50 ms) agar shedding koneksi lambat tidak keliru menuduh jaringan.
const DISK_HELD_THRESHOLD: Duration = Duration::from_millis(50);
/// Minimum remaining bytes before splitting an actively streaming/connecting segment
/// so healthy tails are not torn down mid-body near completion (each half stays >= 1 MiB).
const ACTIVE_SPLIT_MIN_REMAINING_BYTES: i64 = 2 * 1024 * 1024;
/// Minimum remaining ETA (seconds) before splitting an active `Receiving` connection.
const ACTIVE_SPLIT_MIN_ETA_SECS: f64 = 2.0;
/// Grace period after entering `Receiving` before splitting while `speed_bps` is not yet sampled.
const ACTIVE_SPLIT_STARTUP_GRACE: Duration = Duration::from_secs(1);
/// Grace period after entering `Connecting` so healthy handshakes are not split mid-TTFB.
const CONNECTING_SPLIT_GRACE: Duration = Duration::from_secs(2);
/// Timeout idle chunk tengah stream pada jalur multi-koneksi sebelum dianggap stall (detik).
const CHUNK_IDLE_TIMEOUT: Duration = Duration::from_secs(8);
/// Timeout TTFB header per koneksi pada jalur multi-koneksi (detik).
const MULTI_TTFB_TIMEOUT: Duration = Duration::from_secs(10);
/// Ambang yardstick MDM sebelum kecepatan satu koneksi dijadikan patokan terbaik.
const SHED_BEST_MIN_BYTES: u64 = 256 * 1024;
const SHED_BEST_MIN_AGE: Duration = Duration::from_millis(100);
/// Masa tenggang minimum sebelum koneksi lambat dilepas & disambung ulang (MDM `SHED_GRACE`).
const SHED_GRACE: Duration = Duration::from_secs(2);
/// Rasio kelambatan terhadap koneksi terbaik (1/4 kecepatan terbaik) + sisa waktu kerja > 2 dtk.
const SHED_RATIO: f64 = 4.0;
const SHED_LEFT_SECS: f64 = 2.0;
/// Batas shed berturut-turut per segmen agar tidak memicu badai reconnect jika seluruh jalur melambat.
const MAX_SHEDS_PER_SEGMENT: u32 = 4;
/// Batas waktu handback transien sejak awal unduhan (15 menit) maupun jeda tanpa byte baru (3 menit).
const HAND_BACK_TIME_LIMIT: Duration = Duration::from_secs(15 * 60);
/// Batas jeda tanpa progres byte global sebelum tail handback berhenti mencoba.
const HAND_BACK_STALL_LIMIT: Duration = Duration::from_secs(180);
/// Sisa minimum segmen sebelum melepas koneksi lambat (1 MiB) agar ekor 99-100% tidak terputus ulang.
const SHED_MIN_REMAINING_BYTES: i64 = 1024 * 1024;

/// Penghitung laju unduhan berbasis jendela waktu geser (`SPEED_WINDOW`) + EMA halus.
/// Mencegah angka speed jatuh drastis akibat jeda singkat 200-500 ms antar flush atau TCP ACK.
#[derive(Debug, Clone)]
struct SpeedSampler {
    window: Duration,
    samples: VecDeque<(Instant, u64)>,
    smoothed_bps: f64,
    last_byte_at: Option<Instant>,
    last_bytes: u64,
}

impl SpeedSampler {
    fn new(window: Duration, initial_bps: f64) -> Self {
        Self {
            window,
            samples: VecDeque::with_capacity(16),
            smoothed_bps: initial_bps.max(0.0),
            last_byte_at: None,
            last_bytes: 0,
        }
    }

    fn record(&mut self, cumulative_bytes: u64, now: Instant) -> f64 {
        if self.samples.is_empty() {
            self.samples.push_back((now, cumulative_bytes));
            self.last_bytes = cumulative_bytes;
            self.last_byte_at = Some(now);
            return self.smoothed_bps.max(0.0);
        }
        let prev_sample = *self.samples.back().unwrap();
        if cumulative_bytes > self.last_bytes {
            self.last_bytes = cumulative_bytes;
            self.last_byte_at = Some(now);
        }
        if let Some(last) = self.samples.back_mut() {
            if now.saturating_duration_since(last.0) < Duration::from_millis(80) {
                last.0 = now;
                last.1 = last.1.max(cumulative_bytes);
            } else {
                self.samples.push_back((now, cumulative_bytes));
            }
        }
        while self.samples.len() > 2 {
            let second_age = now.saturating_duration_since(self.samples[1].0);
            if second_age >= self.window {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        let Some(&(oldest_at, oldest_bytes)) = self.samples.front() else {
            return self.smoothed_bps.max(0.0);
        };
        let Some(&(latest_at, latest_bytes)) = self.samples.back() else {
            return self.smoothed_bps.max(0.0);
        };
        let dt = latest_at.saturating_duration_since(oldest_at).as_secs_f64();
        if dt < 0.05 {
            return self.smoothed_bps.max(0.0);
        }
        let delta = latest_bytes.saturating_sub(oldest_bytes) as f64;
        let window_rate = (delta / dt.max(0.15)).max(0.0);

        let idle_for = self
            .last_byte_at
            .map(|t| now.saturating_duration_since(t))
            .unwrap_or(Duration::ZERO);
        if idle_for >= Duration::from_millis(1500) {
            self.smoothed_bps = 0.0;
            return 0.0;
        }

        let inst_dt = now.saturating_duration_since(prev_sample.0).as_secs_f64();
        let inst_rate = if inst_dt >= 0.08 {
            Some(cumulative_bytes.saturating_sub(prev_sample.1) as f64 / inst_dt)
        } else {
            None
        };

        // Keep brief TCP pauses (< 450 ms) smooth via window_rate; respond quickly when
        // throughput truly drops (sustained stall >= 450 ms or sharp interval slowdown).
        let blended = if self.smoothed_bps <= 0.0 {
            window_rate
        } else if let Some(inst) = inst_rate {
            if idle_for >= Duration::from_millis(450) {
                self.smoothed_bps * 0.35 + inst * 0.65
            } else if inst > 0.0 && inst < self.smoothed_bps * 0.5 && window_rate < self.smoothed_bps * 0.8 {
                self.smoothed_bps * 0.35 + inst * 0.65
            } else {
                self.smoothed_bps * 0.45 + window_rate * 0.55
            }
        } else {
            self.smoothed_bps * 0.45 + window_rate * 0.55
        };
        self.smoothed_bps = if blended < 1.0 && window_rate == 0.0 {
            0.0
        } else {
            blended
        };
        self.smoothed_bps
    }
}

/// Menunggu sampai kanal `stop` bernilai `true`.
async fn wait_for_stop(stop: &watch::Receiver<bool>) {
    if *stop.borrow() {
        return;
    }
    let mut rx = stop.clone();
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Evaluasi apakah sebuah koneksi layak dilepas & disambung ulang (`SlowReconnect`)
/// karena jauh lebih lambat daripada koneksi terbaik pada unduhan yang sama (MDM `too_slow`).
fn should_shed_connection(
    conn_speed_bps: f64,
    receiving_elapsed: Duration,
    best_speed_bps: f64,
    remaining_bytes: i64,
    disk_held_at: Option<Instant>,
    speed_limited: bool,
) -> bool {
    if speed_limited || best_speed_bps <= 0.0 || remaining_bytes < SHED_MIN_REMAINING_BYTES {
        return false;
    }
    if receiving_elapsed < SHED_GRACE {
        return false;
    }
    if disk_held_at.is_some_and(|at| at.elapsed() < SHED_GRACE) {
        return false;
    }
    let safe_speed = conn_speed_bps.max(1.0);
    conn_speed_bps * SHED_RATIO < best_speed_bps
        && (remaining_bytes as f64 / safe_speed) > SHED_LEFT_SECS
}

/// Writer berkas ber-buffer 256 KiB dengan pipeline `tokio::task::spawn_blocking`,
/// terinspirasi oleh `Writer` pada MDM agar soket HTTP tidak pernah berhenti membaca
/// saat NTFS/disk sedang sibuk melakukan flush.
struct BufferedFileWriter {
    file: Arc<std::fs::File>,
    pos: i64,
    buf: Vec<u8>,
    queue: VecDeque<(i64, Vec<u8>)>,
    queued_bytes: u64,
    writing: Option<(JoinHandle<std::io::Result<()>>, i64, usize)>,
    last_flush_push: Instant,
    local_held: u64,
    shared_held: Option<Arc<AtomicU64>>,
    disk_held: Option<Arc<Mutex<Option<Instant>>>>,
}

impl BufferedFileWriter {
    fn new(
        file: Arc<std::fs::File>,
        start_pos: i64,
        shared_held: Option<Arc<AtomicU64>>,
        disk_held: Option<Arc<Mutex<Option<Instant>>>>,
    ) -> Self {
        Self {
            file,
            pos: start_pos,
            buf: Vec::with_capacity(WRITE_BATCH_BYTES),
            queue: VecDeque::new(),
            queued_bytes: 0,
            writing: None,
            last_flush_push: Instant::now(),
            local_held: 0,
            shared_held,
            disk_held,
        }
    }

    fn next_offset(&self) -> i64 {
        self.pos + self.local_held as i64
    }

    fn release_held(&mut self, n: u64) {
        let take = n.min(self.local_held);
        if take == 0 {
            return;
        }
        self.local_held -= take;
        if let Some(shared) = &self.shared_held {
            let _ = shared.try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                Some(cur.saturating_sub(take))
            });
        }
    }

    fn push(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.buf.extend_from_slice(data);
        let n = data.len() as u64;
        self.local_held += n;
        if let Some(shared) = &self.shared_held {
            shared.fetch_add(n, Ordering::Relaxed);
        }
    }

    fn seal_buf(&mut self) {
        self.last_flush_push = Instant::now();
        if self.buf.is_empty() {
            return;
        }
        let batch_len = self.buf.len() as u64;
        let offset = self.pos
            + self.writing.as_ref().map_or(0i64, |w| w.2 as i64)
            + self.queued_bytes as i64;
        let batch = std::mem::replace(&mut self.buf, Vec::with_capacity(WRITE_BATCH_BYTES));
        self.queued_bytes += batch_len;
        self.queue.push_back((offset, batch));
    }

    fn start_next_write(&mut self) {
        if self.writing.is_some() {
            return;
        }
        let Some((write_offset, mut data)) = self.queue.pop_front() else {
            return;
        };
        while let Some((next_off, next_ref)) = self.queue.front() {
            if *next_off != write_offset + data.len() as i64
                || data.len() + next_ref.len() > WRITE_MAX_COALESCE
            {
                break;
            }
            if let Some((_, next_bytes)) = self.queue.pop_front() {
                data.extend_from_slice(&next_bytes);
            }
        }
        let len = data.len();
        self.queued_bytes -= len as u64;
        let file = self.file.clone();
        let handle = tokio::task::spawn_blocking(move || write_at(&file, write_offset as u64, &data));
        self.writing = Some((handle, write_offset, len));
    }

    async fn wait_writing(
        &mut self,
        on_commit: &mut impl FnMut(i64),
    ) -> std::io::Result<()> {
        let Some((handle, write_offset, len)) = self.writing.take() else {
            return Ok(());
        };
        let io_res = handle
            .await
            .map_err(|e| std::io::Error::other(format!("writer task join error: {e}")))?;
        self.release_held(len as u64);
        io_res?;
        self.pos = write_offset + len as i64;
        on_commit(self.pos);
        Ok(())
    }

    fn note_wait(&self, waited: Duration) {
        if waited >= DISK_HELD_THRESHOLD {
            if let Some(lock) = &self.disk_held {
                if let Ok(mut g) = lock.lock() {
                    *g = Some(Instant::now());
                }
            }
        }
    }

    /// Putar siklus tulis: tutup batch jika mencapai 256 KiB atau 350 ms, kumpulkan
    /// hasil tulis yang sudah selesai, dan terapkan backpressure jika antrean >= 16 MiB.
    async fn step(&mut self, on_commit: &mut impl FnMut(i64)) -> std::io::Result<()> {
        if self.writing.as_ref().is_some_and(|w| w.0.is_finished()) {
            self.wait_writing(on_commit).await?;
        }
        if self.buf.len() >= WRITE_BATCH_BYTES
            || (!self.buf.is_empty() && self.last_flush_push.elapsed() >= WRITE_FLUSH_EVERY)
        {
            self.seal_buf();
        }
        while self.writing.is_some() && self.local_held >= MAX_PENDING_WRITE_BYTES {
            let started = Instant::now();
            self.wait_writing(on_commit).await?;
            self.note_wait(started.elapsed());
        }
        if self.writing.is_none() {
            self.start_next_write();
        }
        Ok(())
    }

    /// Tunggu seluruh buffer dan antrean tertulis tuntas ke disk sebelum pause/selesai/shed.
    async fn finish(&mut self, on_commit: &mut impl FnMut(i64)) -> std::io::Result<i64> {
        self.seal_buf();
        loop {
            if self.writing.is_some() {
                let started = Instant::now();
                let res = self.wait_writing(on_commit).await;
                self.note_wait(started.elapsed());
                res?;
            }
            if self.queue.is_empty() {
                break;
            }
            self.start_next_write();
        }
        Ok(self.pos)
    }
}

impl Drop for BufferedFileWriter {
    fn drop(&mut self) {
        self.release_held(self.local_held);
    }
}

/// Hasil akhir satu body single-stream.
enum Outcome {
    Completed,
    Failed(String),
    Cancelled,
}

/// Hasil satu percobaan request/body.
enum Attempt {
    /// Body dibaca sampai EOF.
    Eof,
    /// Gagal, kandidat retry (diklasifikasikan pemanggil).
    Transient(EngineError),
    /// Gagal permanen; pesan siap dipakai.
    Fatal(String),
    /// Dibatalkan (cancel atau `throttle` mengembalikan `Cancelled`).
    Cancelled,
}

/// Opsi runtime tambahan untuk [`DownloadRunner`].
#[derive(Clone, Debug)]
pub struct RunnerOptions {
    pub proxy_url: Option<String>,
    pub use_system_proxy: bool,
    pub item_limiter: Option<Arc<TokenBucketLimiter>>,
    pub host_limiter: Option<Arc<TokenBucketLimiter>>,
    pub live_target_conns: Option<Arc<AtomicUsize>>,
    pub gofile_api_base: String,
    pub yt_dlp_fallback: bool,
}

impl Default for RunnerOptions {
    fn default() -> Self {
        Self {
            proxy_url: None,
            use_system_proxy: false,
            item_limiter: None,
            host_limiter: None,
            live_target_conns: None,
            gofile_api_base: resolvers::DEFAULT_GOFILE_API_BASE.to_string(),
            yt_dlp_fallback: false,
        }
    }
}

#[derive(Clone)]
enum ProgressTx {
    Unbounded(UnboundedSender<DownloadItem>),
    Bounded(Sender<DownloadItem>),
}

impl ProgressTx {
    fn send(&self, item: DownloadItem) {
        match self {
            ProgressTx::Unbounded(tx) => {
                let _ = tx.send(item);
            }
            ProgressTx::Bounded(tx) => {
                let _ = tx.try_send(item);
            }
        }
    }
}

#[derive(Clone, Default)]
struct Limiters {
    item: Option<Arc<TokenBucketLimiter>>,
    host: Option<Arc<TokenBucketLimiter>>,
}

impl Limiters {
    fn any_active(&self) -> bool {
        any_limiter_active(self.item.as_deref(), self.host.as_deref())
    }

    async fn throttle_some_watch(
        &self,
        requested: usize,
        cancel: &watch::Receiver<bool>,
    ) -> Result<crate::limiter::CombinedReservation, Cancelled> {
        throttle_some_combined_watch(requested, self.item.as_deref(), self.host.as_deref(), cancel)
            .await
    }

    async fn throttle_watch(
        &self,
        bytes: usize,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), Cancelled> {
        let mut remaining = bytes;
        while remaining > 0 {
            let res = self.throttle_some_watch(remaining, cancel).await?;
            if res.bytes == 0 {
                break;
            }
            remaining -= res.bytes;
        }
        Ok(())
    }
}

/// Runner satu item unduhan. API dipakai Task 14/15.
pub struct DownloadRunner {
    item: DownloadItem,
    dir: PathBuf,
    tx: ProgressTx,
    opts: RunnerOptions,
}

impl DownloadRunner {
    /// Buat runner untuk satu item; `dir` = direktori tujuan default bila
    /// `item.save_path` belum diisi, `tx` = kanal update progres.
    pub fn new(item: DownloadItem, dir: PathBuf, tx: UnboundedSender<DownloadItem>) -> Self {
        Self {
            item,
            dir,
            tx: ProgressTx::Unbounded(tx),
            opts: RunnerOptions::default(),
        }
    }

    /// Buat runner dengan kanal bounded + [`RunnerOptions`] (dipakai `DownloadManager` v1.4.0).
    pub fn new_bounded(
        item: DownloadItem,
        dir: PathBuf,
        tx: Sender<DownloadItem>,
        opts: RunnerOptions,
    ) -> Self {
        Self {
            item,
            dir,
            tx: ProgressTx::Bounded(tx),
            opts,
        }
    }

    /// Pasang opsi runner (proxy, limiter, Gofile/yt-dlp).
    pub fn with_options(mut self, opts: RunnerOptions) -> Self {
        self.opts = opts;
        self
    }

    /// Jalankan unduhan memakai `watch::Receiver<bool>` (kompatibel dengan API lama).
    pub async fn run(self, cancel: watch::Receiver<bool>) -> DownloadItem {
        let token = CancellationToken::new();
        let bridge_token = token.clone();
        let mut rx = cancel.clone();
        if *rx.borrow() {
            bridge_token.cancel();
        }
        let bridge = tokio::spawn(async move {
            loop {
                if *rx.borrow() {
                    bridge_token.cancel();
                    break;
                }
                if rx.changed().await.is_err() {
                    break;
                }
            }
        });
        let result = self.run_with_token(token).await;
        bridge.abort();
        let _ = bridge.await;
        result
    }

    /// Jalankan unduhan sampai `Completed`/`Error`/`Paused` dengan [`CancellationToken`].
    pub async fn run_with_token(mut self, cancel_token: CancellationToken) -> DownloadItem {
        let (cancel_tx, cancel_rx) = watch::channel(cancel_token.is_cancelled());
        let cancel_bridge_tok = cancel_token.clone();
        let cancel_bridge = tokio::spawn(async move {
            cancel_bridge_tok.cancelled().await;
            let _ = cancel_tx.send(true);
        });

        let out = self.run_inner(cancel_token, cancel_rx).await;
        cancel_bridge.abort();
        let _ = cancel_bridge.await;
        out
    }

    async fn run_inner(
        &mut self,
        cancel_token: CancellationToken,
        cancel: watch::Receiver<bool>,
    ) -> DownloadItem {
        let storage = StorageManager::with_base(&self.dir);
        let limiters = Limiters {
            item: self.opts.item_limiter.clone(),
            host: self.opts.host_limiter.clone(),
        };

        let (client, socks_bridge) = match build_client_with_proxy(
            self.opts.proxy_url.as_deref(),
            self.opts.use_system_proxy,
        )
        .await
        {
            Ok(pair) => pair,
            Err(err) => {
                self.item.status = status::ERROR.into();
                self.item.error_message = Some(err);
                storage.save_item_meta(&self.item);
                send_update(&self.tx, &self.item);
                return self.item.clone();
            }
        };

        let result = self
            .run_with_client(&client, &storage, &limiters, cancel_token, &cancel)
            .await;

        if let Some(bridge) = socks_bridge {
            bridge.shutdown().await;
        }
        result
    }

    async fn try_refresh_gofile_link(&mut self, client: &Client, cancel: &CancellationToken) -> bool {
        let Some(share_url) = self.item.source_share_url.clone() else {
            return false;
        };
        if !resolvers::is_gofile_share_url(&share_url) {
            return false;
        }
        let mut ctx = ResolveContext::new(client.clone(), self.dir.clone());
        ctx.gofile_api_base = self.opts.gofile_api_base.clone();
        ctx.cancel = cancel.clone();

        let Ok(resolved) = ResolverRegistry::default_registry().resolve(&share_url, &ctx).await else {
            return false;
        };
        let target_name = self
            .item
            .share_item_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.item.file_name);
        let picked = resolved
            .files
            .iter()
            .find(|f| f.name == target_name || f.display_name() == target_name)
            .or_else(|| resolved.files.first());
        let Some(file) = picked else {
            return false;
        };

        self.item.url = file.direct_url.clone();
        for (k, v) in &file.headers {
            self.item.set_header(k, v);
        }
        self.item.etag = None;
        self.item.last_modified = None;
        true
    }

    async fn run_with_client(
        &mut self,
        client: &Client,
        storage: &StorageManager,
        limiters: &Limiters,
        cancel_token: CancellationToken,
        cancel: &watch::Receiver<bool>,
    ) -> DownloadItem {
        self.item.status = status::CONNECTING.into();
        self.item.error_message = None;
        send_update(&self.tx, &self.item);

        // Migrate pre-v1.4.0 partial file at final save_path to .hfpart if needed.
        if self.item.use_temp_part_file && !self.item.save_path.is_empty() {
            let work = self.item.working_file_path();
            if !Path::new(&work).exists()
                && Path::new(&self.item.save_path).exists()
                && !self.item.segments.is_empty()
            {
                let _ = std::fs::rename(&self.item.save_path, &work);
            }
        }

        // Native HLS (.m3u8) streaming path.
        if streaming::is_hls_url(&self.item.url) {
            let tx = self.tx.clone();
            let mut on_prog = |it: &DownloadItem| send_update(&tx, it);
            let done = streaming::download_hls_stream(
                client,
                self.item.clone(),
                &self.dir,
                cancel_token,
                limiters.item.clone(),
                limiters.host.clone(),
                &mut on_prog,
            )
            .await;
            self.item = done.clone();
            send_update(&self.tx, &self.item);
            return done;
        }

        // Resolve share pages (Gofile / Pixeldrain / Google Drive / MediaFire / GitHub / HuggingFace)
        // when starting fresh; multi-file shares fall back to the first file if resolved directly here.
        let registry = ResolverRegistry::default_registry();
        if self.item.downloaded_bytes == 0 && registry.can_resolve(&self.item.url) {
            let original = self.item.url.clone();
            let mut ctx = ResolveContext::new(client.clone(), self.dir.clone());
            ctx.gofile_api_base = self.opts.gofile_api_base.clone();
            ctx.cancel = cancel_token.clone();
            match registry.resolve(&original, &ctx).await {
                Ok(res) if !res.files.is_empty() => {
                    let chosen = res.files[0].clone();
                    self.item.source_share_url = Some(original);
                    self.item.share_item_name = Some(chosen.name.clone());
                    self.item.url = chosen.direct_url.clone();
                    if self.item.file_name.is_empty() || self.item.file_name == "download.bin" {
                        let clean_name = format::sanitize_file_name(&chosen.name);
                        self.item.file_name = clean_name.clone();
                        self.item.category = format::category_of(&clean_name).to_string();
                        if !self.item.save_path.is_empty() {
                            if let Some(parent) = Path::new(&self.item.save_path).parent() {
                                let cand = parent.join(&clean_name);
                                let unique = format::ensure_unique_download_path(
                                    &cand,
                                    Some(Path::new(&self.item.save_path)),
                                    &[],
                                );
                                relocate_initial_save_path(&mut self.item, unique);
                            }
                        }
                    }
                    if chosen.size > 0 && self.item.total_bytes <= 0 {
                        self.item.total_bytes = chosen.size;
                    }
                    if self
                        .item
                        .expected_hash
                        .as_deref()
                        .map(|s| s.trim().is_empty())
                        .unwrap_or(true)
                    {
                        if let Some(h) = &chosen.expected_hash {
                            self.item.expected_hash = Some(h.clone());
                            self.item.expected_hash_source = Some("server".to_string());
                        }
                    }
                    for (k, v) in &chosen.headers {
                        self.item.set_header(k, v);
                    }
                    storage.save_item_meta(&self.item);
                }
                Ok(_) => {
                    self.item.status = status::ERROR.into();
                    self.item.error_message = Some("Share link contains no downloadable files.".to_string());
                    storage.save_item_meta(&self.item);
                    send_update(&self.tx, &self.item);
                    return self.item.clone();
                }
                Err(e) => {
                    self.item.status = status::ERROR.into();
                    self.item.error_message = Some(e);
                    storage.save_item_meta(&self.item);
                    send_update(&self.tx, &self.item);
                    return self.item.clone();
                }
            }
        }

        let mut probe_result = match probe::probe(
            client,
            &self.item.url,
            &self.item.headers,
            PROBE_ATTEMPTS,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                self.item.status = status::ERROR.into();
                self.item.error_message = Some(e.to_string());
                storage.save_item_meta(&self.item);
                send_update(&self.tx, &self.item);
                return self.item.clone();
            }
        };

        // Auto-refresh expired Gofile direct link on resume if server rejects with 401/403/404/410
        // and we already have downloaded_bytes > 0.
        if self.item.downloaded_bytes > 0
            && matches!(probe_result.status, 401 | 403 | 404 | 410)
            && self.try_refresh_gofile_link(client, &cancel_token).await
        {
            if let Ok(r2) = probe::probe(
                client,
                &self.item.url,
                &self.item.headers,
                PROBE_ATTEMPTS,
            )
            .await
            {
                probe_result = r2;
            }
        }

        // Optional yt-dlp fallback for video pages when enabled.
        if self.opts.yt_dlp_fallback
            && (streaming::is_video_page_url(&self.item.url)
                || (probe_result.status >= 400 && streaming::is_video_page_url(&self.item.url)))
        {
            let out_dir = Path::new(&self.item.save_path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(&self.dir);
            if let Ok(path) = streaming::download_with_yt_dlp(
                &self.item.url,
                out_dir,
                self.opts.proxy_url.as_deref(),
                cancel_token.clone(),
            )
            .await
            {
                self.item.save_path = path.to_string_lossy().into_owned();
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    self.item.file_name = name.to_string();
                }
                let sz = std::fs::metadata(&path).map(|m| m.len() as i64).unwrap_or(0);
                self.item.total_bytes = sz;
                self.item.downloaded_bytes = sz;
                self.item.sha256 =
                    FileHasher::compute_hex(&path, HashAlgorithmKind::Sha256).ok();
                self.item.status = status::COMPLETED.into();
                self.item.completed_at = Some(now_stamp());
                storage.delete_item_meta(&self.item);
                send_update(&self.tx, &self.item);
                return self.item.clone();
            }
        }

        apply_probe(&mut self.item, &probe_result, &self.dir);

        if probe_result.total_bytes.is_none()
            && matches!(probe_result.status, 401 | 403 | 404 | 410)
        {
            self.item.status = status::ERROR.into();
            let reason = reqwest::StatusCode::from_u16(probe_result.status)
                .ok()
                .and_then(|s| s.canonical_reason())
                .unwrap_or("");
            self.item.error_message =
                Some(format!("HTTP {}: {}", probe_result.status, reason));
            self.item.speed_bps = 0.0;
            storage.save_item_meta(&self.item);
            send_update(&self.tx, &self.item);
            return self.item.clone();
        }

        if !self.item.supports_range && self.item.segments.len() > 1 {
            self.item.segments.clear();
            self.item.downloaded_bytes = 0;
        }

        if self.item.segments.is_empty() && self.item.total_bytes > 0 {
            let disk_dir = Path::new(&self.item.save_path)
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| self.dir.clone());
            if let Err(problem) = DiskGuard::check(&disk_dir, self.item.total_bytes) {
                self.item.status = status::ERROR.into();
                self.item.error_message = Some(problem);
                self.item.speed_bps = 0.0;
                storage.save_item_meta(&self.item);
                send_update(&self.tx, &self.item);
                return self.item.clone();
            }
        }

        let work_path = self.item.working_file_path();

        if self.item.supports_range
            && self.item.total_bytes > 0
            && probe_result.content_coding.is_none()
        {
            let effective = effective_connections(self.item.max_connections);
            if self.item.segments.is_empty() {
                prepare_segmented_plan(&mut self.item, effective);
            } else if !plan::is_plan_coherent(&self.item, file_len(&work_path)) {
                self.item.segments.clear();
                self.item.downloaded_bytes = 0;
                self.item.restart_reason = Some(
                    "Existing plan is not coherent (gap, overlap or progress beyond the file on disk); restarting from byte 0."
                        .to_string(),
                );
                prepare_segmented_plan(&mut self.item, effective);
            } else {
                match verify_resume_overlap(client, &self.item, cancel).await {
                    OverlapVerdict::Verified => {}
                    OverlapVerdict::Unverifiable => {
                        self.item.status = status::ERROR.into();
                        self.item.error_message = Some(
                            "Could not verify the existing partial file (network error). Press Resume to continue."
                                .to_string(),
                        );
                        self.item.speed_bps = 0.0;
                        storage.save_item_meta(&self.item);
                        send_update(&self.tx, &self.item);
                        return self.item.clone();
                    }
                    OverlapVerdict::Mismatch => {
                        self.item.segments.clear();
                        self.item.downloaded_bytes = 0;
                        self.item.restart_reason = Some(
                            "The file on the server changed since this partial download started (started from byte 0 again)."
                                .to_string(),
                        );
                        prepare_segmented_plan(&mut self.item, effective);
                    }
                }
            }

            self.item.status = status::DOWNLOADING.into();
            send_update(&self.tx, &self.item);

            let mut geo_task = maybe_spawn_geo(client, &self.item, probe_result.location_resolved);
            let run_started = Instant::now();

            let outcome = match run_segmented(client, &mut self.item, cancel, &self.tx, limiters, self.opts.live_target_conns.clone()).await {
                SegmentedOutcome::RangeViolation => {
                    restart_as_single_stream(&mut self.item, storage);
                    send_update(&self.tx, &self.item);
                    run_single_stream(client, &mut self.item, cancel, &self.tx, limiters).await
                }
                SegmentedOutcome::Completed => Outcome::Completed,
                SegmentedOutcome::Failed(msg) => {
                    if segmented_result_is_actually_complete(&self.item) {
                        Outcome::Completed
                    } else {
                        Outcome::Failed(msg)
                    }
                }
                SegmentedOutcome::Cancelled => Outcome::Cancelled,
            };
            if matches!(outcome, Outcome::Completed) {
                self.item.active_seconds += run_started.elapsed().as_secs_f64();
            }
            if let Some(handle) = geo_task.take() {
                if matches!(outcome, Outcome::Completed) {
                    let _ = tokio::time::timeout(Duration::from_millis(200), handle).await;
                } else {
                    handle.abort();
                }
            }
            apply_cached_geo(&mut self.item);
            self.item.speed_bps = 0.0;
            if matches!(outcome, Outcome::Completed) {
                self.item.status = status::VERIFYING.into();
                send_update(&self.tx, &self.item);
            }
            settle_async(&mut self.item, storage, outcome).await;
            send_update(&self.tx, &self.item);
            return self.item.clone();
        }

        if self.item.segments.is_empty() {
            let end = if self.item.total_bytes > 0 {
                self.item.total_bytes - 1
            } else {
                -1
            };
            self.item.segments.push(SegmentState::new(1, 0, end));
        }

        self.item.status = status::DOWNLOADING.into();
        send_update(&self.tx, &self.item);

        let mut geo_task = maybe_spawn_geo(client, &self.item, probe_result.location_resolved);
        let run_started = Instant::now();

        let outcome = run_single_stream(client, &mut self.item, cancel, &self.tx, limiters).await;
        if matches!(outcome, Outcome::Completed) {
            self.item.active_seconds += run_started.elapsed().as_secs_f64();
        }
        if let Some(handle) = geo_task.take() {
            if matches!(outcome, Outcome::Completed) {
                let _ = tokio::time::timeout(Duration::from_millis(200), handle).await;
            } else {
                handle.abort();
            }
        }
        apply_cached_geo(&mut self.item);
        self.item.speed_bps = 0.0;
        if matches!(outcome, Outcome::Completed) {
            self.item.status = status::VERIFYING.into();
            send_update(&self.tx, &self.item);
        }
        settle_async(&mut self.item, storage, outcome).await;

        send_update(&self.tx, &self.item);
        self.item.clone()
    }
}

/// Jalankan [`settle`] di pool `spawn_blocking` agar flush + SHA-256 berkas multi-GB
/// pada tahap 100% tidak membekukan runtime async Tokio.
async fn settle_async(item: &mut DownloadItem, storage: &StorageManager, outcome: Outcome) {
    let mut moved_item = item.clone();
    let moved_storage = storage.clone();
    match tokio::task::spawn_blocking(move || {
        settle(&mut moved_item, &moved_storage, outcome);
        moved_item
    })
    .await
    {
        Ok(settled) => *item = settled,
        Err(join_err) => {
            item.status = status::ERROR.into();
            item.error_message = Some(format!("Finalize interrupted: {join_err}"));
            storage.save_item_meta(item);
        }
    }
}

/// Terapkan hasil satu jalur (`Outcome`) ke item: `Paused`, `Error`, atau gate selesai.
fn settle(item: &mut DownloadItem, storage: &StorageManager, outcome: Outcome) {
    match outcome {
        Outcome::Cancelled => {
            item.status = status::PAUSED.into();
            for seg in &mut item.segments {
                if seg.status == status::RECEIVING || seg.status == status::CONNECTING {
                    seg.status = status::PAUSED.into();
                }
                seg.speed_bps = 0.0;
            }
            storage.save_item_meta(item);
        }
        Outcome::Failed(msg) => {
            item.status = status::ERROR.into();
            // Alasan gagal terakhir SELALU ditulis saat hasil akhir Error; pesan lama
            // (mis. error transient dari percobaan sebelumnya) tidak boleh menutupinya.
            item.error_message = Some(msg);
            storage.save_item_meta(item);
        }
        Outcome::Completed => completion_gate(item, storage),
    }
}

/// Apakah hasil jalur segmented tampak benar-benar lengkap meski ada laporan gagal worker
/// (FIX A): semua segmen selesai DAN file di disk sepanjang `total_bytes` (atau ukuran tak
/// diketahui). Dipakai untuk menyerahkan keputusan akhir ke [`completion_gate`], bukan
/// menghardcode `Error` — paritas C# `CompleteLifecycle` (`src/DownloadEngine.cs:1200-1255`).
fn segmented_result_is_actually_complete(item: &DownloadItem) -> bool {
    if !plan::all_segments_complete(&item.segments) {
        return false;
    }
    let size_known = item.total_bytes > 0;
    !size_known || file_len(&item.working_file_path()) == item.total_bytes
}

/// Isi `item` dari hasil probe: ukuran, dukungan range, validator, digest, nama file,
/// `save_path` (via `ensure_unique_path`) dan kategori. Paritas `ProbeServer` (327-391).
fn apply_probe(item: &mut DownloadItem, probe: &ProbeResult, dir: &Path) {
    // FIX C — pertahanan ganda entitas berkode. Probe sudah menolak dukungan range untuk
    // respons ber-`Content-Encoding` non-identity (`ProbeResult.supports_range = false`),
    // dan `ProbeResult.total_bytes = None` (offset byte tak bermakna untuk oktet terkode).
    // `apply_probe` mengulang penjaga itu supaya jalur segmented TIDAK PERNAH terpilih
    // untuk entitas berkode walau probe keliru melaporkan dukungan range: `Content-Length`
    // menghitung oktet terkode, bukan file yang akan ditulis.
    if probe.content_coding.is_some() {
        item.supports_range = false;
        item.total_bytes = 0;
    } else {
        item.supports_range = probe.supports_range;
        if probe.supports_range {
            if let Some(t) = probe.total_bytes {
                item.total_bytes = t;
            }
        } else if let Some(t) = probe.total_bytes {
            if t > 0 {
                item.total_bytes = t;
            }
        }
    }

    if let Some(etag) = &probe.etag {
        if !etag.trim().is_empty() {
            item.etag = Some(etag.trim().to_string());
        }
    }
    if let Some(lm) = &probe.last_modified {
        if !lm.trim().is_empty() {
            item.last_modified = Some(lm.trim().to_string());
        }
    }

    if item
        .expected_hash
        .as_deref()
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        if let Some(digest) = &probe.digest {
            item.expected_hash = Some(digest.to_storage_string());
            item.expected_hash_source = Some("server".to_string());
        }
    }

    let needs_name = item.file_name.is_empty() || item.file_name == "download.bin";
    if needs_name {
        if let Some(detected) = &probe.file_name {
            let sanitized = format::sanitize_file_name(detected);
            item.file_name = sanitized.clone();
            item.category = format::category_of(&item.file_name).to_string();
            let candidate_dir = if !item.save_path.is_empty() {
                Path::new(&item.save_path)
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| dir.to_path_buf())
            } else {
                dir.to_path_buf()
            };
            let candidate = candidate_dir.join(&item.file_name);
            let chosen = format::ensure_unique_download_path(
                &candidate,
                Some(Path::new(&item.save_path)),
                &[],
            );
            relocate_initial_save_path(item, chosen);
        }
    }

    if item.save_path.is_empty() && !item.file_name.is_empty() {
        let candidate = Path::new(dir).join(&item.file_name);
        let chosen = format::ensure_unique_download_path(
            &candidate,
            Some(Path::new(&item.save_path)),
            &[],
        );
        item.save_path = chosen.to_string_lossy().into_owned();
    }
    if item.category.is_empty() && !item.file_name.is_empty() {
        item.category = format::category_of(&item.file_name).to_string();
    }

    if let Some(ip) = &probe.server_ip {
        item.server_ip = Some(ip.clone());
    }
    if let Some(loc) = &probe.server_location {
        item.server_location = Some(loc.clone());
    }
    if let Some(ms) = probe.latency_ms {
        item.latency_ms = Some(ms);
    }
    apply_cached_geo(item);
}

/// Loop body single-stream (paritas `RunSingleStreamWorker`).
async fn run_single_stream(
    client: &Client,
    item: &mut DownloadItem,
    cancel: &watch::Receiver<bool>,
    tx: &ProgressTx,
    limiters: &Limiters,
) -> Outcome {
    let mut attempts: u32 = 0;

    while !*cancel.borrow() && attempts < MAX_ATTEMPTS {
        let work_path = item.working_file_path();
        let already = file_len(&work_path);
        if item.total_bytes > 0 && already == item.total_bytes {
            finish_segment(item, item.total_bytes);
            return Outcome::Completed;
        }

        let resume_from = if item.supports_range
            && item.total_bytes > 0
            && already > 0
            && already < item.total_bytes
        {
            already
        } else {
            0
        };

        match one_attempt(client, item, cancel, tx, resume_from, limiters).await {
            Attempt::Cancelled => return Outcome::Cancelled,
            Attempt::Fatal(msg) => {
                set_segment_error(item);
                return Outcome::Failed(msg);
            }
            Attempt::Transient(err) => {
                if *cancel.borrow() {
                    return Outcome::Cancelled;
                }
                if attempts + 1 >= MAX_ATTEMPTS {
                    set_segment_error(item);
                    return Outcome::Failed(err.to_string());
                }
                wait_before_retry(&err, attempts).await;
                attempts += 1;
                if attempts >= MAX_ATTEMPTS {
                    break;
                }
                set_segment_connecting(item);
                continue;
            }
            Attempt::Eof => {
                // Body selesai: baru sekarang byte di disk boleh disimpulkan lengkap.
                let written = file_len(&item.working_file_path());
                if item.total_bytes > 0 && written == item.total_bytes {
                    finish_segment(item, item.total_bytes);
                    return Outcome::Completed;
                }
                if item.total_bytes > 0 && written > item.total_bytes {
                    if resume_from > 0 && attempts + 1 < MAX_ATTEMPTS {
                        item.supports_range = false;
                        attempts += 1;
                        set_segment_connecting(item);
                        continue;
                    }
                    finish_segment(item, item.total_bytes);
                    return Outcome::Completed;
                }
                if item.total_bytes <= 0 && written > 0 {
                    item.total_bytes = written;
                    finish_segment(item, written);
                    return Outcome::Completed;
                }
            }
        }

        attempts += 1;
        if attempts >= MAX_ATTEMPTS {
            break;
        }
        set_segment_connecting(item);
        let ms = (400u64 * attempts as u64).min(2000);
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    if !*cancel.borrow() {
        set_segment_error(item);
        let msg = "The server stopped sending before the file was complete.".to_string();
        item.error_message = Some(msg.clone());
        return Outcome::Failed(msg);
    }
    Outcome::Cancelled
}

/// Satu percobaan request + baca body. Menulis byte lewat `write_at` dan mengirim
/// update ke `tx` setiap `>= 400 ms`.
async fn one_attempt(
    client: &Client,
    item: &mut DownloadItem,
    cancel: &watch::Receiver<bool>,
    tx: &ProgressTx,
    resume_from: i64,
    limiters: &Limiters,
) -> Attempt {
    let mut rb = client
        .get(item.url.clone())
        .header(ACCEPT_ENCODING, ACCEPT_ENCODING_IDENTITY);
    for (k, v) in &item.headers {
        rb = rb.header(k.as_str(), v.as_str());
    }
    if resume_from > 0 {
        rb = rb.header(RANGE, format!("bytes={resume_from}-"));
        if let Some(validator) = validator_for_if_range(item) {
            rb = rb.header(IF_RANGE, validator);
        }
    }

    let connect_started = Instant::now();
    let resp = tokio::select! {
        _ = wait_for_stop(cancel) => return Attempt::Cancelled,
        res = rb.send() => match res {
            Ok(r) => r,
            Err(e) => {
                return classify_engine_error(EngineError::Other(
                    crate::engine::http::describe_reqwest_error(&e),
                ))
            }
        }
    };
    let connect_ms = connect_started.elapsed().as_millis().clamp(1, u32::MAX as u128) as u32;
    if item.latency_ms.is_none() {
        item.latency_ms = Some(connect_ms);
    }
    if item.server_ip.is_none() {
        item.server_ip = resp.remote_addr().map(|a| a.ip().to_string());
    }
    if item.server_location.is_none() {
        let host = resp.url().host_str();
        item.server_location = probe::format_server_location(
            None,
            host,
            item.server_ip.as_deref(),
        );
    }

    let http_status = resp.status().as_u16();
    // Redirect (3xx) yang sampai ke sini berarti klien TIDAK mengikutinya — `reqwest`
    // sudah mengikuti header `Location` sendiri, jadi status seperti ini praktis selalu
    // berarti server tidak mengirim `Location`. Perlakukan sebagai error PERMANEN yang
    // jelas (sebut status + `Location`), bukan jatuh ke body kosong lalu retry 6x.
    // Paritas `DescribeFailure` C# (`src/DownloadEngine.cs:934-947`, "Server answered 302
    // Found without a target Location header.").
    if is_unfollowed_redirect(http_status) {
        return Attempt::Fatal(redirect_error_message(&resp));
    }
    if http_status >= 400 {
        return classify_engine_error(http_status_error(&resp));
    }

    if let Some(reason) = is_gofile_share_html(resp.url(), &resp) {
        return Attempt::Fatal(reason.to_string());
    }

    capture_validators(item, &resp);

    let coding = content_coding(&resp);
    let coded = coding.is_some();

    // Content-Encoding yang tak bisa didekode = error permanen (paritas NotSupportedException).
    if let Some(c) = &coding {
        if c != "gzip" && c != "x-gzip" && c != "deflate" {
            return Attempt::Fatal(format!(
                "Server sent Content-Encoding '{c}', which this build cannot decode. \
                 Saving the coded bytes would produce a corrupt file, so the download was stopped."
            ));
        }
    }

    let mut write_offset = 0i64;
    let mut resumed = false;
    if !coded && resume_from > 0 && http_status == 206 {
        if let Some((rstart, rtotal)) =
            parse_content_range(resp.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()))
        {
            if rstart == resume_from {
                resumed = true;
                write_offset = rstart;
                if rtotal > 0 {
                    item.total_bytes = rtotal;
                }
            }
        }
    }
    if !resumed {
        write_offset = 0;
        if coded {
            item.total_bytes = 0;
        } else if let Some(cl) = content_length(&resp) {
            if cl > 0 {
                item.total_bytes = cl;
            }
        }
    }

    let work_path = item.working_file_path();
    let file = match open_target(&work_path, resumed) {
        Ok(f) => f,
        Err(e) => return Attempt::Transient(EngineError::Io(e.to_string())),
    };

    set_segment_receiving(item, write_offset);

    if let Some(c) = coding {
        let mut resp = resp;
        let n = match stream_decode_to_file(
            &c,
            &mut resp,
            &file,
            cancel,
            item,
            tx,
            limiters,
        )
        .await
        {
            Ok(n) => n,
            Err(other) => return other,
        };
        if let Some(seg) = item.segments.first_mut() {
            seg.current_byte = n;
        }
        item.downloaded_bytes = n;
        send_update(tx, item);
        return Attempt::Eof;
    }

    let file = Arc::new(file);
    let mut writer = BufferedFileWriter::new(file, write_offset, None, None);
    let mut resp = resp;
    let mut received_total = write_offset as u64;
    let mut speed_timer = Instant::now();
    let mut sampler = SpeedSampler::new(SPEED_WINDOW, item.speed_bps);

    loop {
        if *cancel.borrow() {
            let mut commit_fn = |committed: i64| {
                if let Some(seg) = item.segments.first_mut() {
                    seg.current_byte = committed;
                }
                item.downloaded_bytes = committed;
            };
            let _ = writer.finish(&mut commit_fn).await;
            return Attempt::Cancelled;
        }
        let chunk = tokio::select! {
            _ = wait_for_stop(cancel) => {
                let mut commit_fn = |committed: i64| {
                    if let Some(seg) = item.segments.first_mut() {
                        seg.current_byte = committed;
                    }
                    item.downloaded_bytes = committed;
                };
                let _ = writer.finish(&mut commit_fn).await;
                return Attempt::Cancelled;
            }
            res = tokio::time::timeout(
                Duration::from_secs(crate::engine::http::REQUEST_TIMEOUT_SECS),
                resp.chunk(),
            ) => match res {
                Ok(Ok(Some(chunk))) => chunk,
                Ok(Ok(None)) => break,
                Ok(Err(e)) => {
                    let mut commit_fn = |committed: i64| {
                        if let Some(seg) = item.segments.first_mut() {
                            seg.current_byte = committed;
                        }
                        item.downloaded_bytes = committed;
                    };
                    let _ = writer.finish(&mut commit_fn).await;
                    return Attempt::Transient(EngineError::Other(
                        crate::engine::http::describe_reqwest_error(&e),
                    ));
                }
                Err(_) => {
                    let mut commit_fn = |committed: i64| {
                        if let Some(seg) = item.segments.first_mut() {
                            seg.current_byte = committed;
                        }
                        item.downloaded_bytes = committed;
                    };
                    let _ = writer.finish(&mut commit_fn).await;
                    return Attempt::Transient(EngineError::Other(
                        "Request timed out while streaming response body".to_string(),
                    ));
                }
            }
        };
        if chunk.is_empty() {
            continue;
        }
        let mut off = 0usize;
        while off < chunk.len() {
            let remaining = chunk.len() - off;
            let take = if limiters.any_active() {
                match limiters.throttle_some_watch(remaining, cancel).await {
                    Ok(res) => {
                        let used = res.bytes.min(remaining);
                        if used < res.bytes {
                            res.refund_bytes(
                                res.bytes - used,
                                limiters.item.as_deref(),
                                limiters.host.as_deref(),
                            );
                        }
                        used
                    }
                    Err(Cancelled) => {
                        let mut commit_fn = |committed: i64| {
                            if let Some(seg) = item.segments.first_mut() {
                                seg.current_byte = committed;
                            }
                            item.downloaded_bytes = committed;
                        };
                        let _ = writer.finish(&mut commit_fn).await;
                        return Attempt::Cancelled;
                    }
                }
            } else {
                remaining
            };
            if take == 0 {
                break;
            }
            let block = &chunk[off..off + take];
            writer.push(block);
            received_total += block.len() as u64;
            {
                let mut commit_fn = |committed: i64| {
                    if let Some(seg) = item.segments.first_mut() {
                        seg.current_byte = committed;
                    }
                };
                if let Err(e) = writer.step(&mut commit_fn).await {
                    return Attempt::Transient(EngineError::Io(e.to_string()));
                }
            }
            item.downloaded_bytes = received_total as i64;
            if speed_timer.elapsed().as_millis() >= UPDATE_INTERVAL_MS {
                item.speed_bps = sampler.record(received_total, Instant::now());
                speed_timer = Instant::now();
                send_update(tx, item);
            }
            off += take;
        }
    }

    let mut commit_fn = |committed: i64| {
        if let Some(seg) = item.segments.first_mut() {
            seg.current_byte = committed;
        }
        item.downloaded_bytes = committed;
    };
    if let Err(e) = writer.finish(&mut commit_fn).await {
        return Attempt::Transient(EngineError::Io(e.to_string()));
    }
    Attempt::Eof
}

fn retry_blocking_io<T, F: FnMut() -> Result<T, String>>(mut op: F) -> Result<T, String> {
    const DELAYS_MS: [u64; 3] = [120, 280, 500];
    let mut attempt = 0usize;
    loop {
        match op() {
            Ok(val) => return Ok(val),
            Err(err) => {
                let lower = err.to_ascii_lowercase();
                let transient = lower.contains("sharing violation")
                    || lower.contains("being used by another process")
                    || lower.contains("os error 32")
                    || lower.contains("os error 33")
                    || lower.contains("permission denied")
                    || lower.contains("cannot open");
                if !transient || attempt >= DELAYS_MS.len() {
                    return Err(err);
                }
                std::thread::sleep(Duration::from_millis(DELAYS_MS[attempt]));
                attempt += 1;
            }
        }
    }
}

/// Gate penyelesaian (paritas 1201-1258): semua segmen selesai + ukuran cocok +
/// PE utuh + digest cocok. Gagal → `Error`, file dibiarkan di disk. Sukses → `sha256`,
/// `completed_at`, flush, status `Completed`, hapus meta.
fn completion_gate(item: &mut DownloadItem, storage: &StorageManager) {
    let final_path_str = item.save_path.clone();
    let final_path = Path::new(&final_path_str);
    let work_path_str = item.working_file_path();
    let work_path = Path::new(&work_path_str);

    let _ = retry_blocking_io(|| Durability::flush_to_disk(work_path));
    let file_length = file_len(&work_path_str);

    let all_complete = plan::all_segments_complete(&item.segments);
    let size_known = item.total_bytes > 0;
    let size_matches = !size_known || file_length == item.total_bytes;

    let structure_problem = retry_blocking_io(|| {
        pe::validate_completed_binary_as(work_path, final_path)
    })
    .err();
    let structure_ok = size_matches && all_complete && structure_problem.is_none();

    let hash_result = if structure_ok {
        let mut attempt = 0usize;
        const DELAYS_MS: [u64; 2] = [150, 350];
        loop {
            match verify_completed_file(item, work_path) {
                Ok(()) => break Ok(()),
                Err(EngineError::Io(ref msg)) if attempt < DELAYS_MS.len() => {
                    let _ = msg;
                    std::thread::sleep(Duration::from_millis(DELAYS_MS[attempt]));
                    attempt += 1;
                }
                Err(other) => break Err(other),
            }
        }
    } else {
        Ok(())
    };

    if all_complete && size_matches && structure_ok && hash_result.is_ok() {
        let sha256 = retry_blocking_io(|| FileHasher::compute_hex(work_path, HashAlgorithmKind::Sha256)).ok();
        let _ = retry_blocking_io(|| Durability::flush_to_disk(work_path));

        if work_path != final_path {
            if let Some(parent) = final_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            if let Err(err) = retry_blocking_io(|| {
                std::fs::rename(work_path, final_path)
                    .map_err(|e| format!("failed to promote {}: {e}", work_path.display()))
            }) {
                item.status = status::ERROR.into();
                item.error_message = Some(err);
                storage.save_item_meta(item);
                return;
            }
            let _ = retry_blocking_io(|| Durability::flush_to_disk(final_path));
        }

        item.status = status::COMPLETED.into();
        item.error_message = None;
        if size_known {
            item.downloaded_bytes = item.total_bytes;
        }
        item.sha256 = sha256;
        item.completed_at = Some(now_stamp());
        storage.delete_item_meta(item);
    } else {
        item.status = status::ERROR.into();
        if let Err(e) = hash_result {
            // Gagal digest: kedua digest ada di pesan; .hfpart dipertahankan, file final tidak ditimpa.
            item.error_message = Some(e.to_string());
        } else if !size_matches || !all_complete {
            let downloaded = plan::total_downloaded(&item.segments);
            item.error_message = Some(if size_known {
                if !all_complete && size_matches {
                    format!(
                        "Incomplete download: {} of {} bytes downloaded (disk size {} bytes). Press Resume to fetch the rest.",
                        downloaded.max(0),
                        item.total_bytes,
                        file_length.max(0)
                    )
                } else {
                    format!(
                        "Incomplete download: {} bytes expected, {} bytes written. Press Resume to fetch the rest.",
                        item.total_bytes,
                        file_length.max(0)
                    )
                }
            } else {
                "The connection closed before the end of the file was reached. Press Resume to continue."
                    .to_string()
            });
        } else {
            item.error_message = structure_problem;
        }
        storage.save_item_meta(item);
    }
}

/// Bandingkan digest item dengan isi file. `Ok(())` bila tak ada yang bisa dibanding
/// atau cocok; `Err(EngineError::Digest)` bila mismatch (kedua digest di pesan).
pub fn verify_completed_file(item: &DownloadItem, path: &Path) -> Result<(), EngineError> {
    let Some(expected) = item
        .expected_hash
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(());
    };
    let source = item.expected_hash_source.as_deref().unwrap_or("server");
    let Some(announced) = HashExpectation::parse(expected, source) else {
        return Ok(());
    };
    match FileHasher::verify(path, &announced) {
        Ok(true) => Ok(()),
        Ok(false) => {
            let actual = FileHasher::compute_hex(path, announced.algo).unwrap_or_default();
            Err(EngineError::Digest {
                expected: announced.hex(),
                actual,
            })
        }
        // Kegagalan baca hash BUKAN sukses diam-diam: C# `FileHasher.Verify`
        // (`src/Integrity.cs:397-398`) mengembalikan `false` saat `actualHex == null`, dan
        // `VerifyCompletedFile` (`src/DownloadEngine.cs:826-828`) melaporkannya sebagai
        // kegagalan. Jadi error I/O di sini harus naik sebagai `EngineError::Io`.
        Err(problem) => Err(EngineError::Io(problem)),
    }
}

/// Tulis `buf` di posisi `offset` tanpa menggeser posisi baca/tulis file (paritas
/// `FileStream.Seek(offset)` + `Write`).
pub fn write_at(file: &std::fs::File, offset: u64, buf: &[u8]) -> std::io::Result<()> {
    let mut written = 0usize;
    while written < buf.len() {
        let n = {
            #[cfg(windows)]
            {
                std::os::windows::fs::FileExt::seek_write(file, &buf[written..], offset + written as u64)?
            }
            #[cfg(not(windows))]
            {
                std::os::unix::fs::FileExt::write_at(file, &buf[written..], offset + written as u64)?
            }
        };
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "write_at wrote 0 bytes",
            ));
        }
        written += n;
    }
    Ok(())
}

/// Baca `count` byte dari `path` mulai `offset` (untuk spot-check resume, Task 15).
/// Mengembalikan lebih sedikit bila file lebih pendek dari `offset + count`.
pub fn read_bytes_from_disk(path: &Path, offset: i64, count: usize) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    if offset > 0 {
        file.seek(SeekFrom::Start(offset as u64))?;
    }
    let mut buf = vec![0u8; count];
    let mut filled = 0usize;
    while filled < count {
        let n = file.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    Ok(buf)
}

// ---------------------------------------------------------------------------
// Spot-check overlap resume (port `VerifyResumeOverlap`, 592-664)
// ---------------------------------------------------------------------------

/// Hasil satu pengambilan byte spot-check resume.
/// Hasil spot-check resume: tiga kemungkinan, bukan dua. Membedakan "tidak cocok"
/// (bukti file lain -> bangun ulang) dari "tidak bisa diperiksa" (jaringan gagal ->
/// JANGAN sentuh file, laporkan transient; rebuild hanya karena bukti, bukan karena blip).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverlapVerdict {
    Verified,
    Mismatch,
    Unverifiable,
}

enum OverlapFetch {
    /// Byte server untuk rentang yang diminta (panjang tepat).
    Bytes(Vec<u8>),
    /// Jawaban membuktikan total remote berubah -> pasti file lain.
    Changed,
    /// Jawaban tidak konklusif (server tak melayani range persis): pertahankan plan.
    Inconclusive,
    /// Kegagalan JARINGAN (koneksi ditutup / error transport): rentang ini tidak bisa
    /// diperiksa sama sekali. Dibedakan dari `Inconclusive` supaya `verify_resume_overlap`
    /// tahu bahwa tidak ada bukti apa pun, bukan bahwa server memang menolak range (FIX D).
    Network,
}

/// Spot-check byte yang ditulis run sebelumnya SEBELUM resume dipercaya (port
/// `VerifyResumeOverlap`, `src/DownloadEngine.cs:592-664`). Rencana bisa koheren secara
/// internal tetapi tetap milik file lain (URL menyajikan build baru): menulis sisa file
/// baru setelah kepala lama menghasilkan file rusak yang tampak masuk akal. Karena itu
/// byte disk dibandingkan dengan byte server untuk tiap segmen yang sudah punya progress;
/// beda -> `false` (buang plan). Jawaban inkonklusif (server tak melayani range persis) ->
/// plan dipertahankan (paritas C# yang mengembalikan `true`).
async fn verify_resume_overlap(
    client: &Client,
    item: &DownloadItem,
    cancel: &watch::Receiver<bool>,
) -> OverlapVerdict {
    if !item.supports_range || item.total_bytes <= 0 {
        return OverlapVerdict::Verified;
    }
    let work_path = item.working_file_path();
    if work_path.is_empty() || !Path::new(&work_path).exists() {
        return OverlapVerdict::Verified;
    }

    let snapshot = item.segments.clone();
    let mut verified = 0u32;
    let mut network_failures = 0u32;
    for seg in &snapshot {
        if *cancel.borrow() {
            break;
        }
        if seg.current_byte <= seg.start_byte {
            continue;
        }
        let span = seg.current_byte - seg.start_byte;
        let window = plan::OVERLAP_WINDOW_BYTES.min(span);
        if window <= 0 {
            continue;
        }
        let from = (seg.current_byte - window).max(seg.start_byte);
        let to = seg.current_byte - 1;

        let on_disk = match read_bytes_from_disk(Path::new(&work_path), from, window as usize) {
            Ok(bytes) if bytes.len() as i64 == window => bytes,
            // Kurang dari window di disk: tak ada yang bisa dibandingkan dengan aman.
            _ => continue,
        };

        match fetch_overlap_bytes(client, item, from, to, cancel).await {
            OverlapFetch::Bytes(remote) => {
                if remote != on_disk {
                    return OverlapVerdict::Mismatch;
                }
                verified += 1;
                if verified >= 8 {
                    break;
                }
            }
            OverlapFetch::Changed => return OverlapVerdict::Mismatch,
            OverlapFetch::Inconclusive => continue,
            OverlapFetch::Network => {
                network_failures += 1;
                continue;
            }
        }
    }
    // Bila TIDAK satu pun segmen bisa diverifikasi karena kegagalan JARINGAN, jangan
    // mengembalikan "terverifikasi" DAN jangan membangun ulang dari byte 0: satu blip
    // jaringan tidak boleh menghapus progres berukuran GB. Kembalikan `Unverifiable`
    // supaya pemanggil menyimpan progres apa adanya dan melaporkannya sebagai transient.
    if verified == 0 && network_failures > 0 {
        return OverlapVerdict::Unverifiable;
    }
    OverlapVerdict::Verified
}

/// Baca rentang byte kecil dari server untuk spot-check resume. Mengembalikan `None`
/// (Inconclusive) bila server tidak melayani rentang persis; `Changed` bila jawabannya
/// sendiri membuktikan file berubah ukuran (paritas `FetchBytes` C#).
async fn fetch_overlap_bytes(
    client: &Client,
    item: &DownloadItem,
    from: i64,
    to: i64,
    cancel: &watch::Receiver<bool>,
) -> OverlapFetch {
    let mut rb = client
        .get(item.url.clone())
        .timeout(Duration::from_secs(crate::engine::http::REQUEST_TIMEOUT_SECS))
        .header(ACCEPT_ENCODING, ACCEPT_ENCODING_IDENTITY)
        .header(RANGE, format!("bytes={from}-{to}"));
    for (k, v) in &item.headers {
        rb = rb.header(k.as_str(), v.as_str());
    }
    if from > 0 {
        if let Some(validator) = validator_for_if_range(item) {
            rb = rb.header(IF_RANGE, validator);
        }
    }

    let resp = match rb.send().await {
        Ok(r) => r,
        // Kegagalan transport (koneksi ditutup / error) = tak bisa diperiksa (FIX D).
        Err(_) => return OverlapFetch::Network,
    };
    // `If-Range` dikirim (from > 0 dan ada validator) lalu server membalas 200: server
    // hanya boleh begitu bila validasinya tidak cocok lagi -> isi remote PASTI berubah.
    // Ini bukti, bukan ketidakpastian: jangan diperlakukan seperti `Inconclusive`.
    if resp.status().as_u16() == 200 && from > 0 && validator_for_if_range(item).is_some() {
        return OverlapFetch::Changed;
    }
    if resp.status().as_u16() != 206 {
        return OverlapFetch::Inconclusive;
    }
    let Some((rstart, rtotal)) =
        parse_content_range(resp.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()))
    else {
        return OverlapFetch::Inconclusive;
    };
    if rstart != from {
        return OverlapFetch::Inconclusive;
    }
    if rtotal > 0 && item.total_bytes > 0 && rtotal != item.total_bytes {
        return OverlapFetch::Changed;
    }

    let want = (to - from + 1).max(0) as usize;
    let mut buf: Vec<u8> = Vec::with_capacity(want);
    let mut resp = resp;
    while buf.len() < want {
        if *cancel.borrow() {
            return OverlapFetch::Inconclusive;
        }
        match resp.chunk().await {
            Ok(Some(chunk)) => buf.extend_from_slice(&chunk),
            Ok(None) => break,
            // Error transport di tengah body = kegagalan jaringan (FIX D).
            Err(_) => return OverlapFetch::Network,
        }
    }
    if buf.len() < want {
        return OverlapFetch::Inconclusive;
    }
    buf.truncate(want);
    OverlapFetch::Bytes(buf)
}

// ---------------------------------------------------------------------------
// Helper
// ---------------------------------------------------------------------------

/// Cek apakah URL menunjuk halaman share HTML Gofile (`https://gofile.io/d/<id>`),
/// bukan stream berkas langsung, agar gagal informatif dan tidak ditandai Completed.
pub fn check_gofile_share_html(url_str: &str, content_type: Option<&str>) -> Option<&'static str> {
    let url = reqwest::Url::parse(url_str).ok()?;
    let host_ok = url
        .host_str()
        .map(|h| h.eq_ignore_ascii_case("gofile.io") || h.eq_ignore_ascii_case("www.gofile.io"))
        .unwrap_or(false);
    if !host_ok || !url.path().starts_with("/d/") {
        return None;
    }
    let is_html = content_type
        .map(|ct| ct.to_ascii_lowercase().contains("text/html"))
        .unwrap_or(false);
    is_html.then_some(
        "URL points to a Gofile share webpage (text/html), not a direct file stream. \
         Open the page in Google Chrome and click Download with the HyperFetch Chrome extension enabled.",
    )
}

fn is_gofile_share_html(url: &reqwest::Url, resp: &reqwest::Response) -> Option<&'static str> {
    let ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    check_gofile_share_html(url.as_str(), ct)
}

fn apply_cached_geo(item: &mut DownloadItem) {
    let Some(ip) = item.server_ip.as_deref().filter(|ip| probe::is_public_ip(ip)) else {
        return;
    };
    if let Some(geo) = probe::cached_geo_location(ip) {
        let host = url::Url::parse(&item.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string));
        if let Some(formatted) = probe::format_server_location(
            Some(&geo),
            host.as_deref(),
            Some(ip),
        ) {
            item.server_location = Some(formatted);
        }
    }
}

fn maybe_spawn_geo(
    client: &Client,
    item: &DownloadItem,
    location_resolved: bool,
) -> Option<tokio::task::JoinHandle<()>> {
    if location_resolved {
        return None;
    }
    let ip = item
        .server_ip
        .as_deref()
        .filter(|ip| probe::is_public_ip(ip))?
        .to_string();
    let client = client.clone();
    Some(tokio::spawn(async move {
        let _ = probe::lookup_geo_location(&client, &ip).await;
    }))
}

fn send_update(tx: &ProgressTx, item: &DownloadItem) {
    let mut snapshot = item.clone();
    apply_cached_geo(&mut snapshot);
    tx.send(snapshot);
}

fn file_len(path: &str) -> i64 {
    std::fs::metadata(path)
        .map(|m| m.len() as i64)
        .unwrap_or(0)
}

fn open_target(path: &str, resumed: bool) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true);
    if !resumed {
        opts.truncate(true);
    }
    opts.open(path)
}

fn finish_segment(item: &mut DownloadItem, done_bytes: i64) {
    if let Some(seg) = item.segments.first_mut() {
        seg.start_byte = 0;
        seg.current_byte = done_bytes;
        seg.end_byte = done_bytes - 1;
        seg.status = status::COMPLETED.into();
        seg.speed_bps = 0.0;
    }
    item.downloaded_bytes = done_bytes;
}

fn set_segment_receiving(item: &mut DownloadItem, write_offset: i64) {
    let end = if item.total_bytes > 0 {
        item.total_bytes - 1
    } else {
        -1
    };
    if let Some(seg) = item.segments.first_mut() {
        seg.status = status::RECEIVING.into();
        seg.start_byte = 0;
        seg.current_byte = write_offset;
        seg.end_byte = end;
        seg.speed_bps = 0.0;
    }
}

fn set_segment_connecting(item: &mut DownloadItem) {
    if let Some(seg) = item.segments.first_mut() {
        seg.status = status::CONNECTING.into();
    }
}

fn set_segment_error(item: &mut DownloadItem) {
    if let Some(seg) = item.segments.first_mut() {
        seg.status = status::ERROR.into();
        seg.speed_bps = 0.0;
    }
}

fn classify_engine_error(err: EngineError) -> Attempt {
    if is_retryable(&err) {
        Attempt::Transient(err)
    } else {
        Attempt::Fatal(err.to_string())
    }
}

/// ETag kuat, atau `Last-Modified` bila ETag lemah (paritas `ValidatorForIfRange`).
fn validator_for_if_range(item: &DownloadItem) -> Option<String> {
    validator_from(item.etag.as_deref(), item.last_modified.as_deref())
}

/// ETag kuat (bukan `W/...`), atau `Last-Modified`. Dipakai `If-Range` baik jalur
/// single-stream maupun worker segmen.
fn validator_from(etag: Option<&str>, last_modified: Option<&str>) -> Option<String> {
    if let Some(etag) = etag {
        let t = etag.trim();
        if !t.is_empty() && !t.to_ascii_uppercase().starts_with("W/") {
            return Some(t.to_string());
        }
    }
    if let Some(lm) = last_modified {
        let t = lm.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    None
}

/// Panen validator + digest dari respons (paritas `CaptureValidators`).
fn capture_validators(item: &mut DownloadItem, resp: &reqwest::Response) {
    if let Some(etag) = header_str(resp, "etag") {
        let t = etag.trim();
        if !t.is_empty() {
            item.etag = Some(t.to_string());
        }
    }
    if let Some(lm) = header_str(resp, "last-modified") {
        let t = lm.trim();
        if !t.is_empty() {
            item.last_modified = Some(t.to_string());
        }
    }
    if item
        .expected_hash
        .as_deref()
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        let headers: Vec<(String, String)> = resp
            .headers()
            .iter()
            .filter_map(|(n, v)| v.to_str().ok().map(|s| (n.as_str().to_string(), s.to_string())))
            .collect();
        if let Some(digest) = ServerDigest::from_headers(&headers) {
            item.expected_hash = Some(digest.to_storage_string());
            item.expected_hash_source = Some("server".to_string());
        }
    }
}

fn header_str(resp: &reqwest::Response, name: &str) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn content_length(resp: &reqwest::Response) -> Option<i64> {
    header_str(resp, "content-length").and_then(|v| v.trim().parse::<i64>().ok())
}

fn content_coding(resp: &reqwest::Response) -> Option<String> {
    header_str(resp, "content-encoding").and_then(|c| {
        let lower = c.trim().to_ascii_lowercase();
        if lower.is_empty() || lower == "identity" || lower == "none" {
            None
        } else {
            Some(lower)
        }
    })
}

/// Perbarui `item.save_path` saat nama berkas baru terdeteksi dari resolver/probe pada awal
/// unduhan (`downloaded_bytes == 0`), sekaligus menghapus berkas `.hyperfetch.json` yatim
/// dari path placeholder sebelumnya (mis. `download.bin.hyperfetch.json`).
fn relocate_initial_save_path(item: &mut DownloadItem, chosen: PathBuf) {
    let new_save = chosen.to_string_lossy().into_owned();
    if !item.save_path.is_empty() && item.save_path != new_save && item.downloaded_bytes == 0 {
        let old_save = &item.save_path;
        let old_part = format!("{old_save}.hfpart");
        if !Path::new(old_save).exists() && !Path::new(&old_part).exists() {
            let _ = std::fs::remove_file(format!("{old_save}.hyperfetch.json"));
        }
    }
    item.save_path = new_save;
}

/// `(start, total)` dari header `Content-Range` (`bytes START-END/TOTAL`).
fn parse_content_range(raw: Option<&str>) -> Option<(i64, i64)> {
    let (start, _end, total) = probe::try_parse_content_range(raw?);
    Some((start?, total.unwrap_or(0)))
}

/// Bungkus jawaban non-2xx jadi `EngineError::Http` termasuk `Retry-After` mentah.
fn http_status_error(resp: &reqwest::Response) -> EngineError {
    probe::http_status_error(resp)
}

/// Status redirect yang bisa muncul di jalur unduhan hanya bila klien TIDAK
/// mengikutinya: `reqwest` sudah mengikuti `Location` secara otomatis, jadi 3xx yang
/// sampai ke engine praktis selalu berarti server tidak mengirim `Location`.
/// Daftar ini mencerminkan kode redirect yang diikuti `reqwest`; C# membatasi
/// pemeriksaannya ke 301/302/307/308 (`src/DownloadEngine.cs:936`).
const REDIRECT_STATUSES: [u16; 5] = [301, 302, 303, 307, 308];

/// `true` bila `status` adalah redirect HTTP yang sampai ke engine tanpa diikuti
/// (praktis berarti server tidak mengirim header `Location`).
fn is_unfollowed_redirect(status: u16) -> bool {
    REDIRECT_STATUSES.contains(&status)
}

/// Pesan jelas untuk redirect yang tidak bisa diikuti. Bila header `Location` tidak
/// ada, nyatakan itu eksplisit (seperti Telegram Web yang membalas 302 begitu); kalau
/// tidak, sebut status + alasan saja. Paritas pesan `DescribeFailure` C#
/// (`src/DownloadEngine.cs:942-947`).
fn redirect_error_message(resp: &reqwest::Response) -> String {
    let status = resp.status().as_u16();
    let reason = resp.status().canonical_reason().unwrap_or("").trim().to_string();
    let status_text = if reason.is_empty() {
        status.to_string()
    } else {
        format!("{status} {reason}")
    };
    if resp.headers().contains_key(LOCATION) {
        format!("Server answered {status_text}.")
    } else {
        format!("Server answered {status_text} without a target Location header.")
    }
}

/// Blok baca body berkode. Jalur dekode menyimpan paling banyak 1 blok input +
/// 1 blok output + buffer header gzip — semuanya tetap, tak tumbuh mengikuti file.
const CODED_READ_BUFFER: usize = 64 * 1024;
/// Batas byte header gzip (nama/komentar ekstra) yang mau ditahan sebelum menyerah.
const GZIP_HEADER_LIMIT: usize = 64 * 1024;

/// Kegagalan jalur dekode streaming: memisahkan stream rusak (permanen) dari error I/O
/// hasil menulis ke disk (transient).
enum DecodeError {
    Corrupt(String),
    Sink(std::io::Error),
}

/// Dekoder entitas berkode **streaming** berbasis `flate2::Decompress`.
///
/// ALASAN & PARITAS: C# `OpenDecodedStream` (DownloadEngine.cs:410-424) membungkus stream
/// respons dengan `GZipStream`/`DeflateStream` sehingga dekode mengalir sambil menulis.
/// Port lama (`decode_body`) justru menampung SELURUH body terkompresi lalu mengembalikan
/// `Vec` kedua berisi hasil dekode — dua salinan penuh sekaligus, sehingga unduhan
/// gzip/deflate besar bisa kehabisan memori. Jalur ini karena itu **tidak** memanggil
/// `read_to_end`/`bytes()` dan **tidak** mengalokasikan `Vec` seukuran body: tiap blok
/// input diumpankan ke `Decompress` dan tiap blok hasil dekode (≤ `CODED_READ_BUFFER`)
/// langsung ditulis lewat `write_at`.
///
/// Backend `flate2` terpasang (miniz_oxide/`rust_backend`) tidak mengekspos mode gzip di
/// `Decompress` (`new_gzip`/`new_with_window_bits` butuh fitur `any_zlib`), jadi header
/// gzip (RFC 1952) dibuang sendiri secara streaming lalu sisa stream di-inflate mentah —
/// padanan `Decompress::new(false)` + window gzip.
struct CodedDecoder {
    inflate: flate2::Decompress,
    /// Sisa byte header gzip yang belum lengkap (`None` = sudah selesai / bukan gzip).
    gzip_header: Option<Vec<u8>>,
    /// `true` setelah `StreamEnd`; sisa input (trailer gzip) diabaikan.
    finished: bool,
}

impl CodedDecoder {
    /// Bangun dekoder untuk `Content-Encoding`. Coding tak dikenal → pesan permanen yang
    /// menyebut header `Content-Encoding` dan menegaskan byte terkompresi tidak disimpan.
    fn new(coding: &str) -> Result<Self, String> {
        match coding {
            "gzip" | "x-gzip" => Ok(Self {
                inflate: flate2::Decompress::new(false),
                gzip_header: Some(Vec::new()),
                finished: false,
            }),
            "deflate" => Ok(Self {
                inflate: flate2::Decompress::new(false),
                gzip_header: None,
                finished: false,
            }),
            other => Err(format!(
                "Server sent Content-Encoding '{other}', which this build cannot decode. \
                 Saving the coded bytes would produce a corrupt file, so the download was stopped."
            )),
        }
    }

    fn is_finished(&self) -> bool {
        self.finished
    }

    fn total_out(&self) -> u64 {
        self.inflate.total_out()
    }

    /// Umpankan satu blok `input`; hasil dekode ditulis lewat `sink` per blok tetap.
    /// Seluruh `input` habis dipakai kecuali stream sudah berakhir (trailer diabaikan).
    fn push(
        &mut self,
        input: &[u8],
        out: &mut [u8],
        sink: &mut impl FnMut(&[u8]) -> std::io::Result<()>,
    ) -> Result<(), DecodeError> {
        if self.finished {
            return Ok(());
        }
        if let Some(header) = self.gzip_header.as_mut() {
            header.extend_from_slice(input);
            match gzip_header_len(header) {
                Ok(Some(len)) => {
                    let rest = header[len.min(header.len())..].to_vec();
                    self.gzip_header = None;
                    return self.inflate_raw(&rest, out, sink);
                }
                Ok(None) => {
                    if header.len() > GZIP_HEADER_LIMIT {
                        return Err(DecodeError::Corrupt(
                            "gzip decode failed: header too large".to_string(),
                        ));
                    }
                    return Ok(());
                }
                Err(msg) => return Err(DecodeError::Corrupt(msg)),
            }
        }
        self.inflate_raw(input, out, sink)
    }

    fn inflate_raw(
        &mut self,
        mut input: &[u8],
        out: &mut [u8],
        sink: &mut impl FnMut(&[u8]) -> std::io::Result<()>,
    ) -> Result<(), DecodeError> {
        loop {
            let before_in = self.inflate.total_in();
            let before_out = self.inflate.total_out();
            let status = self
                .inflate
                .decompress(input, out, flate2::FlushDecompress::None)
                .map_err(|e| DecodeError::Corrupt(format!("decode failed: {e}")))?;
            let consumed = (self.inflate.total_in() - before_in) as usize;
            let produced = (self.inflate.total_out() - before_out) as usize;
            if produced > 0 {
                sink(&out[..produced]).map_err(DecodeError::Sink)?;
            }
            if status == flate2::Status::StreamEnd {
                self.finished = true;
                return Ok(());
            }
            input = &input[consumed..];
            if input.is_empty() {
                // Habis input. Kadang inflate menahan `StreamEnd` sampai panggilan
                // berikutnya; ulangi selama masih ada output, hentikan bila tak ada
                // progres (blok berikutnya akan melanjutkan).
                if produced == 0 {
                    return Ok(());
                }
            } else if consumed == 0 && produced == 0 {
                // Tak ada progres dengan sisa input: hentikan agar tidak spin.
                return Ok(());
            }
        }
    }
}

/// Panjang header gzip (RFC 1952) bila lengkap di `buf`; `None` bila butuh byte lagi.
fn gzip_header_len(buf: &[u8]) -> Result<Option<usize>, String> {
    if buf.len() < 10 {
        return Ok(None);
    }
    if buf[0] != 0x1f || buf[1] != 0x8b {
        return Err("gzip decode failed: bad gzip magic".to_string());
    }
    if buf[2] != 8 {
        return Err("gzip decode failed: unsupported gzip compression method".to_string());
    }
    let flg = buf[3];
    if flg & 0xE0 != 0 {
        return Err("gzip decode failed: reserved gzip flag bits set".to_string());
    }
    let mut pos = 10usize;
    if flg & 0x04 != 0 {
        if buf.len() < pos + 2 {
            return Ok(None);
        }
        let xlen = u16::from_le_bytes([buf[pos], buf[pos + 1]]) as usize;
        pos += 2 + xlen;
        if buf.len() < pos {
            return Ok(None);
        }
    }
    if flg & 0x08 != 0 {
        match buf[pos..].iter().position(|&b| b == 0) {
            Some(z) => pos += z + 1,
            None => return Ok(None),
        }
    }
    if flg & 0x10 != 0 {
        match buf[pos..].iter().position(|&b| b == 0) {
            Some(z) => pos += z + 1,
            None => return Ok(None),
        }
    }
    if flg & 0x02 != 0 {
        if buf.len() < pos + 2 {
            return Ok(None);
        }
        pos += 2;
    }
    Ok(Some(pos))
}

/// Penjaga truncation entitas berkode (FIX B). Bila server mengumumkan `Content-Length`
/// (otekt terkode) tetapi hanya `coded_read` oktet yang benar-benar tiba, hasilnya bukan
/// unduhan lengkap: kembalikan pesan error. `None` berarti tidak ada shortfall.
fn coded_shortfall_error(coded_read: i64, declared: Option<i64>) -> Option<String> {
    match declared {
        Some(declared) if declared > 0 && coded_read < declared => Some(format!(
            "coded stream truncated: server declared {declared} coded bytes but only {coded_read} arrived"
        )),
        _ => None,
    }
}

/// Baca body berkode `resp` per blok, dekode streaming, tulis hasilnya ke `file`
/// (offset 0). Mengembalikan jumlah byte hasil dekode. Paritas C# `OpenDecodedStream`.
///
/// Memori terbatas: hanya 1 blok baca (`CODED_READ_BUFFER`) + 1 blok dekode + buffer
/// progres; tidak ada `Vec` seukuran body (bandingkan port lama `decode_body`).
async fn stream_decode_to_file(
    coding: &str,
    resp: &mut reqwest::Response,
    file: &std::fs::File,
    cancel: &watch::Receiver<bool>,
    item: &mut DownloadItem,
    tx: &ProgressTx,
    limiters: &Limiters,
) -> Result<i64, Attempt> {
    let declared_coded_len = content_length(resp);
    let mut decoder = CodedDecoder::new(coding).map_err(Attempt::Fatal)?;
    let mut out = vec![0u8; CODED_READ_BUFFER];
    let mut written: i64 = 0;
    let mut coded_read: i64 = 0;
    let mut speed_timer = Instant::now();
    let mut sampler = SpeedSampler::new(SPEED_WINDOW, item.speed_bps);

    loop {
        if *cancel.borrow() {
            return Err(Attempt::Cancelled);
        }
        let chunk = tokio::select! {
            _ = wait_for_stop(cancel) => return Err(Attempt::Cancelled),
            res = tokio::time::timeout(
                Duration::from_secs(crate::engine::http::REQUEST_TIMEOUT_SECS),
                resp.chunk(),
            ) => match res {
                Ok(Ok(Some(chunk))) => chunk,
                Ok(Ok(None)) => break,
                Ok(Err(e)) => {
                    // Penjaga FIX B: body terkode yang berhenti SEBELUM `Content-Length`
                    // yang diumumkan adalah truncation, bukan transient yang layak diretry.
                    if let Some(shortfall) = coded_shortfall_error(coded_read, declared_coded_len) {
                        return Err(Attempt::Fatal(shortfall));
                    }
                    return Err(Attempt::Transient(EngineError::Other(
                        crate::engine::http::describe_reqwest_error(&e),
                    )));
                }
                Err(_) => {
                    if let Some(shortfall) = coded_shortfall_error(coded_read, declared_coded_len) {
                        return Err(Attempt::Fatal(shortfall));
                    }
                    return Err(Attempt::Transient(EngineError::Other(
                        "Request timed out while decoding response stream".to_string(),
                    )));
                }
            }
        };
        if chunk.is_empty() {
            continue;
        }
        coded_read += chunk.len() as i64;
        let before_out = decoder.total_out();
        {
            let mut sink = |decoded: &[u8]| -> std::io::Result<()> {
                write_at(file, written as u64, decoded)?;
                written += decoded.len() as i64;
                Ok(())
            };
            match decoder.push(&chunk, &mut out, &mut sink) {
                Ok(()) => {}
                Err(DecodeError::Corrupt(msg)) => return Err(Attempt::Fatal(msg)),
                Err(DecodeError::Sink(e)) => {
                    return Err(Attempt::Transient(EngineError::Io(e.to_string())))
                }
            }
        }
        let produced = (decoder.total_out() - before_out) as usize;
        if produced > 0 {
            if let Err(Cancelled) = limiters.throttle_watch(produced, cancel).await {
                return Err(Attempt::Cancelled);
            }
            if let Some(seg) = item.segments.first_mut() {
                seg.current_byte = written;
            }
            item.downloaded_bytes = written;
            if speed_timer.elapsed().as_millis() >= UPDATE_INTERVAL_MS {
                item.speed_bps = sampler.record(written.max(0) as u64, Instant::now());
                speed_timer = Instant::now();
                send_update(tx, item);
            }
        }
    }

    // Paritas `GzDecoder`/`DeflateDecoder`: stream yang terpotong bukan hasil valid.
    // Penjaga KEDUA (FIX B): selain `is_finished`, bandingkan jumlah oktet terkode yang
    // benar-benar dibaca dengan `Content-Length` yang diumumkan. Server yang mengklaim
    // lebih banyak daripada yang dikirim menghasilkan unduhan tak lengkap walau decoder
    // kebetulan melihat akhir stream.
    if let Some(shortfall) = coded_shortfall_error(coded_read, declared_coded_len) {
        return Err(Attempt::Fatal(shortfall));
    }
    if !decoder.is_finished() {
        return Err(Attempt::Fatal(
            "decode failed: truncated coded stream".to_string(),
        ));
    }
    Ok(written)
}

#[cfg(test)]
mod coded_decode_tests {
    //! Unit test langsung untuk inti dekode streaming (tanpa server / tanpa HTTP).
    use super::{CodedDecoder, DecodeError};
    use std::io::Write;

    fn gzip_encode(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn deflate_encode(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    /// Dekode `coded` fraksi demi fraksi (`block` byte) dengan buffer output tetap
    /// (`out_cap` byte) supaya header + banyak iterasi inflate + sink multi-kali per blok
    /// benar-benar teruji. Kembalikan seluruh hasil dekode.
    fn decode_in_blocks(
        coding: &str,
        coded: &[u8],
        block: usize,
        out_cap: usize,
    ) -> Result<Vec<u8>, String> {
        let mut decoder = CodedDecoder::new(coding)?;
        let mut out = vec![0u8; out_cap];
        let mut acc: Vec<u8> = Vec::new();
        for part in coded.chunks(block.max(1)) {
            let mut sink = |b: &[u8]| -> std::io::Result<()> {
                acc.extend_from_slice(b);
                Ok(())
            };
            decoder.push(part, &mut out, &mut sink).map_err(|e| match e {
                DecodeError::Corrupt(m) => m,
                DecodeError::Sink(io) => io.to_string(),
            })?;
        }
        if !decoder.is_finished() {
            return Err("decode failed: truncated coded stream".to_string());
        }
        Ok(acc)
    }

    #[test]
    fn gzip_stream_decodes_byte_exact_across_block_boundaries() {
        let data: Vec<u8> = (0..(4 * 1024 * 1024u32))
            .map(|i| ((i * 13 + 7) % 251) as u8)
            .collect();
        let coded = gzip_encode(&data);
        // blok input 137 B + buffer output 1000 B: memaksa buffering header, banyak
        // iterasi inflate, dan sink dipanggil berkali-kali per blok.
        let got = decode_in_blocks("gzip", &coded, 137, 1000).unwrap();
        assert_eq!(got, data, "hasil dekode gzip streaming harus byte-identik");
    }

    #[test]
    fn x_gzip_alias_decodes_byte_exact() {
        let data = b"hyperfetch x-gzip alias payload".to_vec();
        let coded = gzip_encode(&data);
        assert_eq!(decode_in_blocks("x-gzip", &coded, 3, 64).unwrap(), data);
    }

    #[test]
    fn deflate_stream_decodes_byte_exact() {
        let data: Vec<u8> = (0..(300 * 1024u32)).map(|i| (i % 17) as u8).collect();
        let coded = deflate_encode(&data);
        assert_eq!(decode_in_blocks("deflate", &coded, 257, 512).unwrap(), data);
    }

    #[test]
    fn unknown_coding_is_permanent_error_naming_content_encoding() {
        for coding in ["br", "zstd", "compress"] {
            match CodedDecoder::new(coding) {
                Ok(_) => panic!("coding {coding} seharusnya ditolak"),
                Err(msg) => {
                    assert!(
                        msg.contains("Content-Encoding"),
                        "pesan harus menyebut Content-Encoding: {msg}"
                    );
                    assert!(msg.contains(coding), "pesan harus menyebut nama coding: {msg}");
                    assert!(
                        msg.to_lowercase().contains("coded bytes"),
                        "pesan harus menegaskan byte terkompresi tidak disimpan: {msg}"
                    );
                }
            }
        }
    }
}

fn now_stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

// ---------------------------------------------------------------------------
// Jalur segmented (Task 14) — worker paralel, work stealing, supervisor
// ---------------------------------------------------------------------------

/// Hasil akhir satu jalur segmented.
enum SegmentedOutcome {
    Completed,
    Failed(String),
    Cancelled,
    /// Server menjawab 2xx/206 yang tidak memuat range yang diminta: plan dibuang dan
    /// unduhan diulang sebagai satu koneksi (paritas `_rangeNotHonored`).
    RangeViolation,
}

/// Snapshot read-only item yang dipakai worker (worker tidak memegang `item`).
struct ItemView {
    url: String,
    headers: std::collections::HashMap<String, String>,
    etag: Option<String>,
    last_modified: Option<String>,
    save_path: String,
    total_bytes: i64,
    limiters: Limiters,
}

/// Hasil satu percobaan body range.
enum SegAttempt {
    Ok,
    Cancelled,
    Violation(String),
    /// Koneksi ini tertinggal jauh di bawah laju terbaik atau stall di tengah stream;
    /// progres sudah di-flush ke disk dan worker langsung menyambung ulang tanpa backoff.
    SlowReconnect(String),
    Err(EngineError),
}

/// Rencana segmen + cursor klaim in-memory di bawah satu mutex agar work stealing
/// tidak pernah membelah byte yang sedang diantrekan ke writer disk asinkron.
struct SegmentedPlan {
    segments: Vec<SegmentState>,
    claims: Vec<i64>,
    status_since: Vec<Instant>,
}

/// State bersama antar worker segmen (pengganti `_segLock` + field `_activeWorkers`,
/// `_effectiveConnections`, `_rateLimitHits`, `_transientHandbacks` C#, ditambah
/// `held_bytes` / `best_conn_speed` / `disk_held` ala MDM untuk stabilitas kecepatan).
struct SegmentedShared {
    plan: Mutex<SegmentedPlan>,
    held_bytes: Arc<AtomicU64>,
    best_conn_speed: AtomicU64,
    disk_held: Arc<Mutex<Option<Instant>>>,
    /// Kanal berhenti internal: dipicu cancel pemanggil ATAU pelanggaran range.
    stop: watch::Sender<bool>,
    active_workers: AtomicUsize,
    effective: AtomicUsize,
    live_target_conns: Arc<AtomicUsize>,
    rate_limit_cap: AtomicUsize,
    scaling_down: AtomicUsize,
    rate_limit_hits: AtomicUsize,
    stall_handbacks: AtomicUsize,
    last_progress_ms: AtomicU64,
    range_not_honored: AtomicBool,
    violation_reason: Mutex<Option<String>>,
    failure: Mutex<Option<String>>,
    run_started: Instant,
}

impl SegmentedShared {
    fn note_progress(&self) {
        let elapsed_ms = self.run_started.elapsed().as_millis() as u64;
        self.last_progress_ms.store(elapsed_ms, Ordering::Relaxed);
        self.stall_handbacks.store(0, Ordering::Relaxed);
    }

    fn since_last_progress(&self) -> Duration {
        let now_ms = self.run_started.elapsed().as_millis() as u64;
        let last_ms = self.last_progress_ms.load(Ordering::Relaxed);
        Duration::from_millis(now_ms.saturating_sub(last_ms))
    }

    fn within_recovery_window(&self) -> bool {
        self.run_started.elapsed() < HAND_BACK_TIME_LIMIT
            || self.since_last_progress() < HAND_BACK_STALL_LIMIT
    }

    fn desired_effective(&self) -> usize {
        let user = self.live_target_conns.load(Ordering::SeqCst).clamp(1, 32);
        let cap = self.rate_limit_cap.load(Ordering::SeqCst).clamp(1, 32);
        user.min(cap)
    }

    fn refresh_effective(&self) -> usize {
        let target = self.desired_effective();
        self.effective.store(target, Ordering::SeqCst);
        target
    }

    fn try_claim_scale_down_slot(&self) -> bool {
        loop {
            let cur = self.active_workers.load(Ordering::SeqCst);
            let target = self.effective.load(Ordering::SeqCst);
            if cur <= target {
                return false;
            }
            let leaving = self.scaling_down.load(Ordering::SeqCst);
            if cur.saturating_sub(leaving) <= target {
                return false;
            }
            if self
                .scaling_down
                .compare_exchange(leaving, leaving + 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return true;
            }
        }
    }
}

/// `max(1, min(32, max_connections))` — paritas `EffectiveConnections` C#.
fn effective_connections(max_connections: i32) -> usize {
    max_connections.clamp(1, 32) as usize
}

/// Siapkan rencana segmen awal: pre-alokasi file sebesar `total_bytes` lalu bagi menjadi
/// blok berurutan (paritas 1103-1123).
fn prepare_segmented_plan(item: &mut DownloadItem, effective: usize) {
    let work_path = item.working_file_path();
    if !work_path.is_empty() {
        if let Some(parent) = Path::new(&work_path).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(f) = std::fs::File::create(&work_path) {
            let _ = f.set_len(item.total_bytes.max(0) as u64);
        }
    }
    item.segments = plan::build_plan(item.total_bytes, effective, plan::MIN_SPLIT_BYTES);
    item.downloaded_bytes = 0;
}

/// Buang rencana segmen dan ulangi sebagai satu koneksi dari byte 0 (paritas
/// `RestartAsSingleStream`): `supports_range = false`, segmen direset ke satu rentang
/// penuh, file dipotong ke 0 supaya byte lama tidak teraduk dengan byte baru.
fn restart_as_single_stream(item: &mut DownloadItem, storage: &StorageManager) {
    item.supports_range = false;
    item.downloaded_bytes = 0;
    item.segments.clear();
    let end = if item.total_bytes > 0 {
        item.total_bytes - 1
    } else {
        -1
    };
    item.segments.push(SegmentState::new(1, 0, end));
    let work_path = item.working_file_path();
    if !work_path.is_empty() {
        if let Ok(f) = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&work_path)
        {
            let _ = f.set_len(0);
        }
    }
    if item.restart_reason.is_none() {
        item.restart_reason = Some(
            "The server ignored the byte ranges it advertised, so the download restarted \
             on a single connection."
                .to_string(),
        );
    }
    item.status = status::DOWNLOADING.into();
    item.error_message = None;
    item.speed_bps = 0.0;
    storage.save_item_meta(item);
}

/// Evaluates whether an active or connecting segment may be split during work stealing.
/// Waiting segments can always split down to `2 * MIN_SPLIT_BYTES` (512 KiB), while
/// live `Receiving` / `Connecting` tails are protected from connection churn when they
/// have < 2 MiB remaining or < 2s ETA on an already-open socket.
fn can_split_segment_for_steal(
    seg: &SegmentState,
    remaining: i64,
    status_age: Duration,
) -> bool {
    match seg.status.as_str() {
        status::WAITING => remaining >= plan::MIN_SPLIT_BYTES * 2,
        status::CONNECTING => {
            remaining >= ACTIVE_SPLIT_MIN_REMAINING_BYTES && status_age >= CONNECTING_SPLIT_GRACE
        }
        status::RECEIVING => {
            if remaining < ACTIVE_SPLIT_MIN_REMAINING_BYTES {
                return false;
            }
            if seg.speed_bps > 0.0 {
                (remaining as f64 / seg.speed_bps) >= ACTIVE_SPLIT_MIN_ETA_SECS
            } else {
                status_age >= ACTIVE_SPLIT_STARTUP_GRACE
            }
        }
        _ => false,
    }
}

/// Claim an already-queued `Waiting` segment first (matching C# `TryClaimNextPendingSegment`),
/// or split the largest eligible segment into `segments.len() - 1` without churning
/// healthy near-completion connections or exceeding `2 * effective` segments.
fn steal_next_segment(shared: &Arc<SegmentedShared>) -> Option<usize> {
    let effective = shared.effective.load(Ordering::SeqCst).max(1);
    if shared.active_workers.load(Ordering::SeqCst) > effective {
        return None;
    }
    let max_segments = effective.saturating_mul(2).clamp(2, plan::MAX_SEGMENTS);
    let now = Instant::now();

    let mut p = shared.plan.lock().unwrap();
    for i in 0..p.segments.len() {
        let s = &mut p.segments[i];
        if s.status == status::WAITING && !s.is_complete() {
            s.status = status::CONNECTING.into();
            p.status_since[i] = now;
            return Some(i);
        }
    }

    if p.segments.len() >= max_segments {
        return None;
    }

    let mut largest: Option<(usize, i64, i64)> = None;
    for (i, s) in p.segments.iter().enumerate() {
        let floor = s.current_byte.max(p.claims[i]);
        let rem = s.end_byte - floor + 1;
        let age = now.saturating_duration_since(p.status_since[i]);
        if !can_split_segment_for_steal(s, rem, age) {
            continue;
        }
        if rem > largest.map_or(0, |(_, _, r)| r) {
            largest = Some((i, floor, rem));
        }
    }

    let (idx, floor, max_rem) = largest?;
    let mid = floor + max_rem / 2;
    let old_end = p.segments[idx].end_byte;
    p.segments[idx].end_byte = mid - 1;

    let new_id = p.segments.len() as i32 + 1;
    let mut new_seg = SegmentState::new(new_id, mid, old_end);
    new_seg.status = status::CONNECTING.into();
    p.segments.push(new_seg);
    p.claims.push(mid);
    p.status_since.push(now);
    Some(p.segments.len() - 1)
}

/// Jalankan rencana segmen saat ini dengan satu worker per koneksi, work stealing
/// (`split_largest_remaining_with_claims`), pipeline writer, shedding koneksi lambat,
/// dan supervisor spawn-ulang. Port `RunDynamicSegmentedWorkers` + peningkatan MDM.
async fn run_segmented(
    client: &Client,
    item: &mut DownloadItem,
    cancel: &watch::Receiver<bool>,
    tx: &ProgressTx,
    limiters: &Limiters,
    live_target_conns: Option<Arc<AtomicUsize>>,
) -> SegmentedOutcome {
    let effective = effective_connections(item.max_connections);
    let live_target_conns =
        live_target_conns.unwrap_or_else(|| Arc::new(AtomicUsize::new(effective)));
    let (stop_tx, stop_rx) = watch::channel(false);
    let taken_segments = std::mem::take(&mut item.segments);
    let now = Instant::now();
    let initial_claims: Vec<i64> = taken_segments.iter().map(|s| s.current_byte).collect();
    let initial_status_since: Vec<Instant> = vec![now; taken_segments.len()];
    let shared = Arc::new(SegmentedShared {
        plan: Mutex::new(SegmentedPlan {
            segments: taken_segments,
            claims: initial_claims,
            status_since: initial_status_since,
        }),
        held_bytes: Arc::new(AtomicU64::new(0)),
        best_conn_speed: AtomicU64::new(0),
        disk_held: Arc::new(Mutex::new(None)),
        stop: stop_tx.clone(),
        active_workers: AtomicUsize::new(0),
        effective: AtomicUsize::new(effective),
        live_target_conns,
        rate_limit_cap: AtomicUsize::new(32),
        scaling_down: AtomicUsize::new(0),
        rate_limit_hits: AtomicUsize::new(0),
        stall_handbacks: AtomicUsize::new(0),
        last_progress_ms: AtomicU64::new(0),
        range_not_honored: AtomicBool::new(false),
        violation_reason: Mutex::new(None),
        failure: Mutex::new(None),
        run_started: Instant::now(),
    });
    item.adaptive_connections = effective as i32;
    {
        let p = shared.plan.lock().unwrap();
        item.downloaded_bytes = plan::total_downloaded(&p.segments);
    }

    let view = Arc::new(ItemView {
        url: item.url.clone(),
        headers: item.headers.clone(),
        etag: item.etag.clone(),
        last_modified: item.last_modified.clone(),
        save_path: item.working_file_path(),
        total_bytes: item.total_bytes,
        limiters: limiters.clone(),
    });

    // Jembatan: cancel eksternal (pause) -> kanal berhenti internal.
    let bridge = {
        let mut ext = cancel.clone();
        let stop = stop_tx.clone();
        tokio::spawn(async move {
            loop {
                if *ext.borrow() {
                    let _ = stop.send(true);
                    break;
                }
                if ext.changed().await.is_err() {
                    break;
                }
            }
        })
    };

    // Monitor progres: memakai jendela waktu geser `SPEED_WINDOW` (2.5 dtk) dan menghitung
    // byte yang sudah tiba di memori (`held_bytes`) sehingga angka kecepatan stabil.
    let monitor_finished = Arc::new(AtomicBool::new(false));
    let monitor = {
        let shared = shared.clone();
        let base = item.clone();
        let tx = tx.clone();
        let finished = monitor_finished.clone();
        let total_cap = item.total_bytes;
        tokio::spawn(async move {
            let initial_bytes = {
                let p = shared.plan.lock().unwrap();
                plan::total_downloaded(&p.segments).max(0) as u64
            };
            let mut sampler = SpeedSampler::new(SPEED_WINDOW, base.speed_bps);
            sampler.record(initial_bytes, Instant::now());
            while !finished.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(MONITOR_INTERVAL_MS)).await;
                if finished.load(Ordering::SeqCst) {
                    break;
                }
                let segs = {
                    let p = shared.plan.lock().unwrap();
                    p.segments.clone()
                };
                let committed = plan::total_downloaded(&segs).max(0);
                let held = shared.held_bytes.load(Ordering::Relaxed) as i64;
                let live_bytes = if total_cap > 0 {
                    committed.saturating_add(held).min(total_cap)
                } else {
                    committed.saturating_add(held)
                };
                let speed = sampler.record(live_bytes.max(0) as u64, Instant::now());
                let mut snapshot = base.clone();
                snapshot.segments = segs;
                snapshot.downloaded_bytes = live_bytes;
                snapshot.speed_bps = speed;
                snapshot.adaptive_connections = shared.effective.load(Ordering::SeqCst) as i32;
                tx.send(snapshot);
            }
        })
    };

    // Segmen belum selesai -> Waiting; selesai -> Completed (paritas 1518-1533).
    let initial_pending: Vec<usize> = {
        let mut p = shared.plan.lock().unwrap();
        let mut pending = Vec::new();
        for (i, seg) in p.segments.iter_mut().enumerate() {
            if seg.current_byte <= seg.end_byte {
                seg.status = status::WAITING.into();
                pending.push(i);
            } else {
                seg.status = status::COMPLETED.into();
            }
        }
        pending
    };

    let mut set: JoinSet<Result<(), String>> = JoinSet::new();
    for idx in initial_pending {
        if shared.active_workers.load(Ordering::SeqCst) >= effective || *stop_rx.borrow() {
            break;
        }
        {
            let mut p = shared.plan.lock().unwrap();
            p.segments[idx].status = status::CONNECTING.into();
            p.status_since[idx] = Instant::now();
        }
        spawn_worker(
            &mut set,
            client.clone(),
            view.clone(),
            shared.clone(),
            idx,
            stop_rx.clone(),
        );
    }
    // Isi slot yang tersisa dengan membelah segmen tersisa terbesar (mengambil separuh kanan baru).
    while shared.active_workers.load(Ordering::SeqCst) < effective && !*stop_rx.borrow() {
        let Some(new_idx) = steal_next_segment(&shared) else {
            break;
        };
        spawn_worker(
            &mut set,
            client.clone(),
            view.clone(),
            shared.clone(),
            new_idx,
            stop_rx.clone(),
        );
    }

    // Supervisor (paritas 1548-1596): tunggu pool habis; range yang tertinggal
    // dijalankan lagi. Selama progres byte bertambah, ronde pemulihan ekor tidak kehabisan jatah.
    let mut respawn_rounds = 0u32;
    let mut total_rounds = 0u32;
    let mut prev_remaining = {
        let p = shared.plan.lock().unwrap();
        p.segments
            .iter()
            .map(|s| (s.end_byte - s.current_byte + 1).max(0))
            .sum::<i64>()
    };
    loop {
        if set.is_empty() {
            break;
        }
        let mut scale_tick = tokio::time::interval(Duration::from_millis(200));
        scale_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while !set.is_empty() {
            tokio::select! {
                joined = set.join_next() => {
                    if let Some(Ok(Err(msg))) = joined {
                        record_failure(&shared, &msg);
                    }
                }
                _ = scale_tick.tick() => {
                    if *stop_rx.borrow() || shared.range_not_honored.load(Ordering::SeqCst) {
                        continue;
                    }
                    let target = shared.refresh_effective();
                    while shared.active_workers.load(Ordering::SeqCst) < target && !*stop_rx.borrow() {
                        let Some(idx) = steal_next_segment(&shared) else {
                            break;
                        };
                        spawn_worker(
                            &mut set,
                            client.clone(),
                            view.clone(),
                            shared.clone(),
                            idx,
                            stop_rx.clone(),
                        );
                    }
                }
            }
        }

        let failed = shared.failure.lock().unwrap().is_some();
        if failed || *stop_rx.borrow() || shared.range_not_honored.load(Ordering::SeqCst) {
            break;
        }
        let cur_remaining = {
            let p = shared.plan.lock().unwrap();
            if plan::all_segments_complete(&p.segments) {
                break;
            }
            p.segments
                .iter()
                .map(|s| (s.end_byte - s.current_byte + 1).max(0))
                .sum::<i64>()
        };
        total_rounds += 1;
        if cur_remaining < prev_remaining {
            prev_remaining = cur_remaining;
            respawn_rounds = 0;
        } else {
            respawn_rounds += 1;
        }
        if respawn_rounds >= SUPERVISOR_MAX_ROUNDS || total_rounds >= 64 {
            break;
        }
        sleep_cancellable(300, &stop_rx).await;
        if *stop_rx.borrow() {
            break;
        }

        let cur_effective = shared.refresh_effective();
        let pending = {
            let p = shared.plan.lock().unwrap();
            plan::collect_pending(&p.segments)
        };
        let mut spawned = 0usize;
        for idx in pending {
            if spawned >= cur_effective
                || shared.active_workers.load(Ordering::SeqCst) >= cur_effective
            {
                break;
            }
            {
                let mut p = shared.plan.lock().unwrap();
                p.segments[idx].status = status::CONNECTING.into();
                p.status_since[idx] = Instant::now();
            }
            spawn_worker(
                &mut set,
                client.clone(),
                view.clone(),
                shared.clone(),
                idx,
                stop_rx.clone(),
            );
            spawned += 1;
        }
        if spawned == 0 {
            break;
        }
    }

    monitor_finished.store(true, Ordering::SeqCst);
    let _ = stop_tx.send(true);
    set.abort_all();
    while set.join_next().await.is_some() {}
    monitor.abort();
    let _ = monitor.await;
    bridge.abort();
    let _ = bridge.await;

    let cancelled = *cancel.borrow();
    let range_not_honored = shared.range_not_honored.load(Ordering::SeqCst);
    let all_complete = {
        let p = shared.plan.lock().unwrap();
        plan::all_segments_complete(&p.segments)
    };
    let failure = shared.failure.lock().unwrap().clone();
    let reason = shared.violation_reason.lock().unwrap().clone();

    let final_segments = {
        let p = shared.plan.lock().unwrap();
        p.segments.clone()
    };
    item.segments = final_segments;
    item.downloaded_bytes = plan::total_downloaded(&item.segments);
    item.adaptive_connections = shared.effective.load(Ordering::SeqCst) as i32;

    if cancelled {
        SegmentedOutcome::Cancelled
    } else if range_not_honored {
        item.restart_reason = Some(match reason {
            Some(reason) => format!("Range not honoured: {reason}"),
            None => "The server ignored the byte ranges it advertised, so the download \
                     restarted on a single connection."
                .to_string(),
        });
        SegmentedOutcome::RangeViolation
    } else if all_complete {
        SegmentedOutcome::Completed
    } else if let Some(msg) = failure {
        SegmentedOutcome::Failed(msg)
    } else {
        // Gate penyelesaian yang memutuskan Error "incomplete" (paritas 1231-1256).
        SegmentedOutcome::Completed
    }
}

/// Daftarkan worker baru untuk `seg_idx`: naikkan penghitung slot sebelum task berjalan
/// supaya supervisor melihat jumlah worker secara sinkron.
struct WorkerSlotGuard {
    shared: Arc<SegmentedShared>,
    yielded: bool,
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        self.shared.active_workers.fetch_sub(1, Ordering::SeqCst);
        if self.yielded {
            self.shared.scaling_down.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn spawn_worker(
    set: &mut JoinSet<Result<(), String>>,
    client: Client,
    view: Arc<ItemView>,
    shared: Arc<SegmentedShared>,
    seg_idx: usize,
    stop: watch::Receiver<bool>,
) {
    shared.active_workers.fetch_add(1, Ordering::SeqCst);
    let task_shared = shared.clone();
    set.spawn(async move {
        let mut guard = WorkerSlotGuard {
            shared: task_shared.clone(),
            yielded: false,
        };
        worker_loop(&client, &view, &task_shared, seg_idx, &stop, &mut guard).await
    });
}

/// Kerja satu worker: kerjakan segmen yang diberikan, lalu curi separuh kanan segmen
/// tersisa terbesar (`steal_next_segment`). Berhenti saat slot-nya hilang (adaptive halving
/// atau live scale-down).
async fn worker_loop(
    client: &Client,
    view: &ItemView,
    shared: &Arc<SegmentedShared>,
    seg_idx: usize,
    stop: &watch::Receiver<bool>,
    guard: &mut WorkerSlotGuard,
) -> Result<(), String> {
    let mut result = download_segment(client, view, shared, seg_idx, stop, &mut guard.yielded).await;
    loop {
        if guard.yielded
            || result.is_err()
            || *stop.borrow()
            || shared.range_not_honored.load(Ordering::SeqCst)
        {
            return result;
        }
        if shared.try_claim_scale_down_slot() {
            guard.yielded = true;
            return result;
        }
        let Some(new_idx) = steal_next_segment(shared) else {
            return result;
        };
        result = download_segment(client, view, shared, new_idx, stop, &mut guard.yielded).await;
    }
}

/// Kerjakan satu range sampai selesai: validasi respons, pipeline tulis ke offset segmen,
/// reconnect langsung pada koneksi lambat (`SlowReconnect`), retry maksimum [`SEGMENT_MAX_RETRIES`],
/// dan handback bila budget masih ada.
async fn download_segment(
    client: &Client,
    view: &ItemView,
    shared: &Arc<SegmentedShared>,
    seg_idx: usize,
    stop: &watch::Receiver<bool>,
    yielded_slot: &mut bool,
) -> Result<(), String> {
    let mut retries: u32 = 0;
    let mut consecutive_sheds: u32 = 0;
    while !*stop.borrow() && retries <= SEGMENT_MAX_RETRIES {
        let (start_pos, end_pos, seg_id) = {
            let mut p = shared.plan.lock().unwrap();
            let (cur, end, id, done) = {
                let seg = &mut p.segments[seg_idx];
                if seg.current_byte > seg.end_byte {
                    seg.status = status::COMPLETED.into();
                    seg.speed_bps = 0.0;
                    (seg.current_byte, seg.end_byte, seg.id, true)
                } else {
                    seg.status = status::CONNECTING.into();
                    (seg.current_byte, seg.end_byte, seg.id, false)
                }
            };
            p.claims[seg_idx] = cur;
            if !done {
                p.status_since[seg_idx] = Instant::now();
            }
            if done {
                return Ok(());
            }
            (cur, end, id)
        };

        let allow_shed = consecutive_sheds < MAX_SHEDS_PER_SEGMENT;
        match attempt_segment(
            client,
            view,
            shared,
            seg_idx,
            start_pos,
            end_pos,
            stop,
            allow_shed,
            yielded_slot,
        )
        .await
        {
            SegAttempt::Ok => {
                consecutive_sheds = 0;
            }
            SegAttempt::Cancelled => {
                if *stop.borrow() {
                    mark_paused(shared, seg_idx);
                }
                return Ok(());
            }
            SegAttempt::SlowReconnect(_reason) => {
                consecutive_sheds += 1;
                {
                    let mut p = shared.plan.lock().unwrap();
                    p.segments[seg_idx].status = status::CONNECTING.into();
                    p.status_since[seg_idx] = Instant::now();
                }
                continue;
            }
            SegAttempt::Violation(reason) => {
                // Server tidak mengirim range yang diminta: jangan tulis apa pun; hentikan
                // seluruh run dan biarkan pemanggil mengulang sebagai satu koneksi.
                {
                    let mut r = shared.violation_reason.lock().unwrap();
                    if r.is_none() {
                        *r = Some(reason);
                    }
                }
                shared.range_not_honored.store(true, Ordering::SeqCst);
                {
                    let mut p = shared.plan.lock().unwrap();
                    p.segments[seg_idx].status = status::WAITING.into();
                    p.segments[seg_idx].speed_bps = 0.0;
                }
                let _ = shared.stop.send(true);
                return Ok(());
            }
            SegAttempt::Err(err) => {
                if *stop.borrow() {
                    mark_paused(shared, seg_idx);
                    return Ok(());
                }
                let rate_status = rate_limit_status(&err);
                if rate_status.is_some() || is_timeout(&err) {
                    note_rate_limit(shared);
                }
                if !is_retryable(&err) {
                    let msg = format!("Segment #{seg_id}: {err}");
                    mark_error(shared, seg_idx);
                    record_failure(shared, &msg);
                    return Err(msg);
                }
                retries += 1;
                if retries > SEGMENT_MAX_RETRIES {
                    let budget = 4 + shared.effective.load(Ordering::SeqCst) * 3;
                    let handbacks = shared.stall_handbacks.fetch_add(1, Ordering::SeqCst) + 1;
                    let within_time = shared.within_recovery_window();
                    if rate_status.is_some() || (handbacks <= budget && within_time) {
                        // Kembalikan range ke pool: supervisor menjalankan ulang worker pada
                        // jumlah koneksi yang sudah dipotong.
                        let mut p = shared.plan.lock().unwrap();
                        p.segments[seg_idx].status = status::WAITING.into();
                        p.segments[seg_idx].speed_bps = 0.0;
                        return Ok(());
                    }
                    let msg = format!("Segment #{seg_id}: {err}");
                    mark_error(shared, seg_idx);
                    record_failure(shared, &msg);
                    return Err(msg);
                }
                wait_before_retry(&err, retries).await;
                continue;
            }
        }

        // Body habis: segmen selesai ketika cursor melewati EndByte (bisa berubah karena split).
        let (done, cursor_after) = {
            let p = shared.plan.lock().unwrap();
            let seg = &p.segments[seg_idx];
            (seg.current_byte > seg.end_byte, seg.current_byte)
        };
        if done {
            let mut p = shared.plan.lock().unwrap();
            p.segments[seg_idx].status = status::COMPLETED.into();
            p.segments[seg_idx].speed_bps = 0.0;
            return Ok(());
        }

        if cursor_after > start_pos {
            // Aliran berhenti lebih awal tapi mengirim byte nyata -> lanjutkan tanpa menggerus kuota retry.
            retries = 0;
            {
                let mut p = shared.plan.lock().unwrap();
                p.segments[seg_idx].status = status::CONNECTING.into();
                p.status_since[seg_idx] = Instant::now();
            }
            sleep_cancellable(150, stop).await;
            continue;
        }

        // Body berhenti sebelum end_byte tanpa progres byte baru: coba lagi setelah jeda singkat.
        retries += 1;
        if retries > SEGMENT_MAX_RETRIES {
            let budget = 4 + shared.effective.load(Ordering::SeqCst) * 3;
            let handbacks = shared.stall_handbacks.fetch_add(1, Ordering::SeqCst) + 1;
            if handbacks <= budget && shared.within_recovery_window() {
                let mut p = shared.plan.lock().unwrap();
                p.segments[seg_idx].status = status::WAITING.into();
                p.segments[seg_idx].speed_bps = 0.0;
                return Ok(());
            }
            let msg = format!(
                "Segment #{seg_id}: connection closed before delivering remaining bytes"
            );
            mark_error(shared, seg_idx);
            record_failure(shared, &msg);
            return Err(msg);
        }
        {
            let mut p = shared.plan.lock().unwrap();
            p.segments[seg_idx].status = status::CONNECTING.into();
            p.status_since[seg_idx] = Instant::now();
        }
        let ms = (300u64 * retries as u64).min(1500);
        sleep_cancellable(ms, stop).await;
    }
    if *stop.borrow() {
        mark_paused(shared, seg_idx);
    } else {
        let mut p = shared.plan.lock().unwrap();
        if p.segments[seg_idx].current_byte > p.segments[seg_idx].end_byte {
            p.segments[seg_idx].status = status::COMPLETED.into();
            p.segments[seg_idx].speed_bps = 0.0;
        } else if p.segments[seg_idx].status != status::ERROR {
            p.segments[seg_idx].status = status::WAITING.into();
            p.segments[seg_idx].speed_bps = 0.0;
        }
    }
    Ok(())
}

fn commit_segment_offset(shared: &Arc<SegmentedShared>, seg_idx: usize, committed: i64) {
    let advanced = {
        let mut p = shared.plan.lock().unwrap();
        if committed > p.segments[seg_idx].current_byte {
            p.segments[seg_idx].current_byte = committed;
            true
        } else {
            false
        }
    };
    if advanced {
        shared.note_progress();
    }
}

fn reset_segment_claim(shared: &Arc<SegmentedShared>, seg_idx: usize) {
    let mut p = shared.plan.lock().unwrap();
    p.claims[seg_idx] = p.segments[seg_idx].current_byte;
}

/// Satu percobaan request range + validasi + tulis body lewat [`BufferedFileWriter`].
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
async fn attempt_segment(
    client: &Client,
    view: &ItemView,
    shared: &Arc<SegmentedShared>,
    seg_idx: usize,
    start_pos: i64,
    end_pos: i64,
    stop: &watch::Receiver<bool>,
    allow_shed: bool,
    yielded_slot: &mut bool,
) -> SegAttempt {
    let mut rb = client.get(view.url.clone());
    for (k, v) in &view.headers {
        rb = rb.header(k.as_str(), v.as_str());
    }
    rb = rb.header(RANGE, format!("bytes={start_pos}-{end_pos}"));
    if start_pos > 0 {
        if let Some(validator) = validator_from(view.etag.as_deref(), view.last_modified.as_deref()) {
            rb = rb.header(IF_RANGE, validator);
        }
    }

    let send_timeout = if shared.effective.load(Ordering::SeqCst) > 1 {
        MULTI_TTFB_TIMEOUT
    } else {
        Duration::from_secs(crate::engine::http::REQUEST_TIMEOUT_SECS)
    };

    let resp = tokio::select! {
        _ = wait_for_stop(stop) => return SegAttempt::Cancelled,
        res = tokio::time::timeout(send_timeout, rb.send()) => match res {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                return SegAttempt::Err(EngineError::Other(
                    crate::engine::http::describe_reqwest_error(&e),
                ))
            }
            Err(_) => {
                return SegAttempt::Err(EngineError::Other(
                    "Connection timed out waiting for segment headers".to_string(),
                ))
            }
        }
    };

    let http_status = resp.status().as_u16();
    if !(200..300).contains(&http_status) {
        return SegAttempt::Err(http_status_error(&resp));
    }

    // Validasi SEBELUM satu byte ditulis (paritas `IsRangeResponseValid`).
    let content_range = header_str(&resp, "content-range");
    // Status dan rentang lebih dulu, supaya jawaban 200 dilaporkan apa adanya.
    if let Err(reason) = segment_response_is_valid(
        http_status,
        content_range.as_deref(),
        start_pos,
        end_pos,
        view.total_bytes,
    ) {
        return SegAttempt::Violation(reason);
    }
    if let Some(coding) = content_coding(&resp) {
        return SegAttempt::Violation(format!(
            "206 response is Content-Encoding coded ({coding}), so byte offsets do not address the file"
        ));
    }
    if let Some(cl) = content_length(&resp) {
        let expected = end_pos - start_pos + 1;
        if cl > 0 && cl > expected {
            return SegAttempt::Violation(format!(
                "206 response declares {cl} bytes for a {expected} byte range"
            ));
        }
    }

    // Buka tanpa truncate: plan sudah dipre-alokasi dan resume tidak boleh menghapus byte lain.
    let file = match std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&view.save_path)
    {
        Ok(f) => Arc::new(f),
        Err(e) => return SegAttempt::Err(EngineError::Io(e.to_string())),
    };

    {
        let mut p = shared.plan.lock().unwrap();
        p.segments[seg_idx].status = status::RECEIVING.into();
        p.status_since[seg_idx] = Instant::now();
    }

    let mut writer = BufferedFileWriter::new(
        file,
        start_pos,
        Some(shared.held_bytes.clone()),
        Some(shared.disk_held.clone()),
    );
    let mut resp = resp;
    let conn_started = Instant::now();
    let mut check_timer = Instant::now();
    let mut seg_sampler = SpeedSampler::new(Duration::from_millis(2000), 0.0);
    let mut received_this_resp = 0u64;

    let chunk_timeout = if shared.effective.load(Ordering::SeqCst) > 1 {
        CHUNK_IDLE_TIMEOUT
    } else {
        Duration::from_secs(crate::engine::http::REQUEST_TIMEOUT_SECS)
    };

    'stream: loop {
        if *stop.borrow() {
            let mut commit = |c| commit_segment_offset(shared, seg_idx, c);
            let _ = writer.finish(&mut commit).await;
            reset_segment_claim(shared, seg_idx);
            return SegAttempt::Cancelled;
        }
        let chunk = tokio::select! {
            _ = wait_for_stop(stop) => {
                let mut commit = |c| commit_segment_offset(shared, seg_idx, c);
                let _ = writer.finish(&mut commit).await;
                reset_segment_claim(shared, seg_idx);
                return SegAttempt::Cancelled;
            }
            res = tokio::time::timeout(chunk_timeout, resp.chunk()) => match res {
                Ok(Ok(Some(chunk))) => chunk,
                Ok(Ok(None)) => break,
                Ok(Err(e)) => {
                    let mut commit = |c| commit_segment_offset(shared, seg_idx, c);
                    let _ = writer.finish(&mut commit).await;
                    reset_segment_claim(shared, seg_idx);
                    return SegAttempt::Err(EngineError::Other(
                        crate::engine::http::describe_reqwest_error(&e),
                    ));
                }
                Err(_) => {
                    let mut commit = |c| commit_segment_offset(shared, seg_idx, c);
                    if let Err(io_err) = writer.finish(&mut commit).await {
                        reset_segment_claim(shared, seg_idx);
                        return SegAttempt::Err(EngineError::Io(io_err.to_string()));
                    }
                    reset_segment_claim(shared, seg_idx);
                    if received_this_resp > 0 {
                        return SegAttempt::SlowReconnect(
                            "Connection stalled mid-stream; reconnecting".to_string(),
                        );
                    }
                    return SegAttempt::Err(EngineError::Other(
                        "Segment timed out waiting for data".to_string(),
                    ));
                }
            }
        };
        if chunk.is_empty() {
            continue;
        }

        let mut off = 0usize;
        while off < chunk.len() {
            if shared.try_claim_scale_down_slot() {
                *yielded_slot = true;
                let mut commit = |c| commit_segment_offset(shared, seg_idx, c);
                let _ = writer.finish(&mut commit).await;
                reset_segment_claim(shared, seg_idx);
                let mut p = shared.plan.lock().unwrap();
                if p.segments[seg_idx].current_byte <= p.segments[seg_idx].end_byte {
                    p.segments[seg_idx].status = status::WAITING.into();
                    p.segments[seg_idx].speed_bps = 0.0;
                }
                return SegAttempt::Cancelled;
            }
            let want = chunk.len() - off;
            let allowed_rem = {
                let p = shared.plan.lock().unwrap();
                let seg = &p.segments[seg_idx];
                (seg.end_byte - writer.next_offset() + 1).max(0) as usize
            };
            let take = want.min(allowed_rem);
            if take == 0 {
                break 'stream;
            }
            let limit_active = view.limiters.any_active();
            let reservation = if limit_active {
                match view.limiters.throttle_some_watch(take, stop).await {
                    Ok(res) => Some(res),
                    Err(Cancelled) => {
                        let mut commit = |c| commit_segment_offset(shared, seg_idx, c);
                        let _ = writer.finish(&mut commit).await;
                        reset_segment_claim(shared, seg_idx);
                        return SegAttempt::Cancelled;
                    }
                }
            } else {
                None
            };
            let granted = reservation.map(|r| r.bytes.min(take)).unwrap_or(take);
            let actual_take = {
                let mut p = shared.plan.lock().unwrap();
                let seg = &p.segments[seg_idx];
                let claim_cur = p.claims[seg_idx].max(writer.next_offset());
                let max_now = (seg.end_byte - claim_cur + 1).max(0) as usize;
                let n = granted.min(max_now);
                if n > 0 {
                    p.claims[seg_idx] = claim_cur + n as i64;
                }
                n
            };
            if let Some(res) = reservation {
                if actual_take < res.bytes {
                    res.refund_bytes(
                        res.bytes - actual_take,
                        view.limiters.item.as_deref(),
                        view.limiters.host.as_deref(),
                    );
                }
            }
            if actual_take == 0 {
                break 'stream;
            }

            writer.push(&chunk[off..off + actual_take]);
            received_this_resp += actual_take as u64;
            off += actual_take;

            {
                let mut commit = |c| commit_segment_offset(shared, seg_idx, c);
                if let Err(io_err) = writer.step(&mut commit).await {
                    reset_segment_claim(shared, seg_idx);
                    return SegAttempt::Err(EngineError::Io(io_err.to_string()));
                }
            }

            if check_timer.elapsed().as_millis() >= 400 {
                check_timer = Instant::now();
                let conn_speed = seg_sampler.record(received_this_resp, Instant::now());
                let overall_elapsed = conn_started.elapsed();
                if received_this_resp >= SHED_BEST_MIN_BYTES && overall_elapsed >= SHED_BEST_MIN_AGE
                {
                    let secs = overall_elapsed.as_secs_f64();
                    if secs > 0.0 {
                        let yardstick = (received_this_resp as f64 / secs) as u64;
                        shared.best_conn_speed.fetch_max(yardstick, Ordering::Relaxed);
                    }
                }
                let remaining = {
                    let mut p = shared.plan.lock().unwrap();
                    p.segments[seg_idx].speed_bps = conn_speed;
                    (p.segments[seg_idx].end_byte - writer.next_offset() + 1).max(0)
                };
                if allow_shed && shared.active_workers.load(Ordering::Relaxed) > 1 {
                    let best = shared.best_conn_speed.load(Ordering::Relaxed) as f64;
                    let held_at = *shared.disk_held.lock().unwrap();
                    if should_shed_connection(
                        conn_speed,
                        overall_elapsed,
                        best,
                        remaining,
                        held_at,
                        limit_active,
                    ) {
                        let mut commit = |c| commit_segment_offset(shared, seg_idx, c);
                        if let Err(io_err) = writer.finish(&mut commit).await {
                            reset_segment_claim(shared, seg_idx);
                            return SegAttempt::Err(EngineError::Io(io_err.to_string()));
                        }
                        reset_segment_claim(shared, seg_idx);
                        return SegAttempt::SlowReconnect(
                            "Connection slower than sibling connections; reconnecting".to_string(),
                        );
                    }
                }
            }
        }
    }

    let mut commit = |c| commit_segment_offset(shared, seg_idx, c);
    if let Err(io_err) = writer.finish(&mut commit).await {
        reset_segment_claim(shared, seg_idx);
        return SegAttempt::Err(EngineError::Io(io_err.to_string()));
    }
    reset_segment_claim(shared, seg_idx);
    SegAttempt::Ok
}

/// Validasi respons satu range: status harus 206 dan `Content-Range` harus mulai tepat
/// di `requested_start` dengan total yang cocok (port `IsRangeResponseValid`, 481-533).
pub fn segment_response_is_valid(
    status: u16,
    content_range: Option<&str>,
    requested_start: i64,
    requested_end: i64,
    total: i64,
) -> Result<(), String> {
    if status != 206 {
        return Err(format!(
            "server answered {status} instead of 206 Partial Content"
        ));
    }
    let Some(raw) = content_range else {
        return Err("206 response carried no usable Content-Range header".to_string());
    };
    let (start, end, remote_total) = probe::try_parse_content_range(raw);
    let Some(start) = start else {
        return Err("206 response carried no usable Content-Range header".to_string());
    };
    if let Some(end) = end {
        if end > requested_end {
            return Err(format!(
                "Content-Range ends at {end} beyond the requested end {requested_end}"
            ));
        }
    }
    if start != requested_start {
        return Err(format!(
            "Content-Range starts at {start} but {requested_start} was requested"
        ));
    }
    if let Some(remote) = remote_total {
        if total > 0 && remote != total {
            return Err(format!(
                "remote size changed from {total} to {remote} bytes"
            ));
        }
    }
    Ok(())
}

/// Potong jumlah koneksi efektif separuh setelah dua kejadian rate-limit; tidak pernah naik
/// lagi (paritas `NoteRateLimit`, 779-792).
fn note_rate_limit(shared: &Arc<SegmentedShared>) {
    let hits = shared.rate_limit_hits.fetch_add(1, Ordering::SeqCst) + 1;
    if hits < 2 {
        return;
    }
    let current = shared.effective.load(Ordering::SeqCst);
    if current <= 1 {
        return;
    }
    let next = (current / 2).max(1);
    if next >= current {
        return;
    }
    shared.rate_limit_cap.store(next, Ordering::SeqCst);
    shared.effective.store(next, Ordering::SeqCst);
}

fn mark_paused(shared: &Arc<SegmentedShared>, seg_idx: usize) {
    let mut p = shared.plan.lock().unwrap();
    p.segments[seg_idx].status = status::PAUSED.into();
    p.segments[seg_idx].speed_bps = 0.0;
}

fn mark_error(shared: &Arc<SegmentedShared>, seg_idx: usize) {
    let mut p = shared.plan.lock().unwrap();
    p.segments[seg_idx].status = status::ERROR.into();
    p.segments[seg_idx].speed_bps = 0.0;
}

fn record_failure(shared: &Arc<SegmentedShared>, msg: &str) {
    let mut f = shared.failure.lock().unwrap();
    if f.is_none() {
        *f = Some(msg.to_string());
    }
}

/// `sleep` yang berhenti lebih awal bila kanal `stop` dipicu.
async fn sleep_cancellable(ms: u64, stop: &watch::Receiver<bool>) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        if *stop.borrow() {
            return;
        }
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let slice = (deadline - now).min(Duration::from_millis(50));
        tokio::time::sleep(slice).await;
    }
}

#[cfg(test)]
mod gate_tests {
    //! Unit test gate penyelesaian + pesan error akhir: alasan gagal terakhir harus
    //! terlihat pengguna, dan kegagalan baca hash BUKAN sukses diam-diam (paritas
    //! `FileHasher.Verify` C# yang mengembalikan `false` saat `actualHex == null`).
    use super::{completion_gate, settle, verify_completed_file, EngineError, Outcome};
    use crate::models::{status, DownloadItem, SegmentState};
    use crate::storage::StorageManager;
    use sha2::Digest as _;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hf_runner_unit_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// PE terpotong: header MZ + PE sah, tabel seksi mengklaim 10.000 byte padahal file
    /// hanya 0x400 byte (`validate_completed_binary` -> `Err`).
    fn truncated_pe() -> Vec<u8> {
        let mut payload = vec![0u8; 0x400];
        payload[0] = b'M';
        payload[1] = b'Z';
        payload[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        payload[0x80] = b'P';
        payload[0x81] = b'E';
        payload[0x86..0x88].copy_from_slice(&1i16.to_le_bytes()); // NumberOfSections
        payload[0x94..0x96].copy_from_slice(&0i16.to_le_bytes()); // SizeOfOptionalHeader
        payload[0x98 + 16..0x98 + 20].copy_from_slice(&10_000u32.to_le_bytes()); // SizeOfRawData
        payload[0x98 + 20..0x98 + 24].copy_from_slice(&0u32.to_le_bytes()); // PointerToRawData
        payload
    }

    #[test]
    fn gate_error_reason_replaces_stale_message() {
        let dir = temp_dir("pe_gate");
        let path = dir.join("app.exe");
        std::fs::write(&path, truncated_pe()).unwrap();
        let len = std::fs::metadata(&path).unwrap().len() as i64;
        let mut item = DownloadItem::new("http://example.invalid/app.exe");
        item.file_name = "app.exe".into();
        item.save_path = path.to_string_lossy().into_owned();
        item.use_temp_part_file = false;
        item.total_bytes = len;
        item.error_message = Some("old transient failure".into());
        let mut seg = SegmentState::new(1, 0, len - 1);
        seg.current_byte = len;
        seg.status = status::COMPLETED.into();
        item.segments = vec![seg];

        let storage = StorageManager::with_base(&dir);
        completion_gate(&mut item, &storage);

        assert_eq!(item.status, status::ERROR);
        let msg = item.error_message.clone().unwrap_or_default();
        assert!(
            msg.contains("Portable executable"),
            "alasan gate PE hilang: {msg}"
        );
        assert!(
            !msg.contains("old transient"),
            "pesan lama tidak boleh menutupi alasan gate: {msg}"
        );
    }

    #[test]
    fn digest_gate_reason_replaces_stale_message() {
        let dir = temp_dir("digest_gate");
        let path = dir.join("payload.bin");
        std::fs::write(&path, b"hello").unwrap();
        let len = std::fs::metadata(&path).unwrap().len() as i64;
        let announced = format!("sha256:{}", hex::encode(sha2::Sha256::digest(b"world")));
        let mut item = DownloadItem::new("http://example.invalid/payload.bin");
        item.file_name = "payload.bin".into();
        item.save_path = path.to_string_lossy().into_owned();
        item.use_temp_part_file = false;
        item.total_bytes = len;
        item.expected_hash = Some(announced);
        item.expected_hash_source = Some("user".into());
        item.error_message = Some("old transient failure".into());
        let mut seg = SegmentState::new(1, 0, len - 1);
        seg.current_byte = len;
        seg.status = status::COMPLETED.into();
        item.segments = vec![seg];

        let storage = StorageManager::with_base(&dir);
        completion_gate(&mut item, &storage);

        assert_eq!(item.status, status::ERROR);
        let msg = item.error_message.clone().unwrap_or_default();
        assert!(msg.contains("Digest mismatch"), "alasan digest hilang: {msg}");
        assert!(
            !msg.contains("old transient"),
            "pesan lama tidak boleh menutupi alasan digest: {msg}"
        );
    }

    #[test]
    fn settle_failed_always_records_latest_reason() {
        let dir = temp_dir("settle");
        let storage = StorageManager::with_base(&dir);
        let mut item = DownloadItem::new("http://example.invalid/x.bin");
        item.error_message = Some("stale reason".into());
        settle(
            &mut item,
            &storage,
            Outcome::Failed("HTTP 403: Forbidden".into()),
        );
        assert_eq!(item.status, status::ERROR);
        assert_eq!(item.error_message.as_deref(), Some("HTTP 403: Forbidden"));
    }

    #[test]
    fn unreadable_hash_is_an_error_not_silent_success() {
        let dir = temp_dir("hash_io");
        let missing = dir.join("missing.bin");
        let mut item = DownloadItem::new("http://example.invalid/missing.bin");
        item.expected_hash = Some(format!("sha256:{}", "0".repeat(64)));
        item.expected_hash_source = Some("user".into());

        let err = verify_completed_file(&item, &missing).expect_err(
            "kegagalan baca hash harus dilaporkan, bukan dianggap cocok (paritas FileHasher.Verify C#)",
        );
        assert!(matches!(err, EngineError::Io(_)), "err={err:?}");
    }
}

#[cfg(test)]
mod fix_round2_tests {
    //! Unit test fix round 2 (FIX A/B/C) untuk inti yang tidak dapat dijangkau test
    //! integrasi secara deterministik:
    //! - FIX A: cabang `SegmentedOutcome::Failed` dengan file yang ternyata lengkap harus
    //!   diserahkan ke `completion_gate` (Completed), bukan dihardcode `Error`.
    //! - FIX B: penjaga truncation oktet terkode (`coded_shortfall_error`).
    //! - FIX C: `apply_probe` memaksa entitas berkode ke jalur satu koneksi.
    use super::{
        apply_probe, coded_shortfall_error, segmented_result_is_actually_complete, settle, Outcome,
        ProbeResult,
    };
    use crate::models::{status, DownloadItem, SegmentState};
    use crate::storage::StorageManager;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hf_fix2_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// FIX A: worker gagal tetapi file ternyata lengkap -> gate memutuskan `Completed`
    /// (bukan `Error`). Meniru cabang `SegmentedOutcome::Failed` di `run`.
    #[test]
    fn failed_segmented_result_with_complete_file_completes() {
        let dir = temp_dir("fixa");
        let path = dir.join("payload.bin");
        std::fs::write(&path, b"hello world").unwrap();
        let len = std::fs::metadata(&path).unwrap().len() as i64;
        let mut item = DownloadItem::new("http://example.invalid/payload.bin");
        item.save_path = path.to_string_lossy().into_owned();
        item.use_temp_part_file = false;
        item.total_bytes = len;
        item.error_message = Some("stale worker failure".into());
        let mut seg = SegmentState::new(1, 0, len - 1);
        seg.current_byte = len; // complete
        seg.status = status::COMPLETED.into();
        item.segments = vec![seg];

        let storage = StorageManager::with_base(&dir);
        // Persis seperti cabang `SegmentedOutcome::Failed` di `run`.
        let outcome = if segmented_result_is_actually_complete(&item) {
            Outcome::Completed
        } else {
            Outcome::Failed("Segment #1: HTTP 403: Forbidden".into())
        };
        settle(&mut item, &storage, outcome);

        assert_eq!(
            item.status,
            status::COMPLETED,
            "file byte-exact tidak boleh dilaporkan Error karena laporan gagal worker: {:?}",
            item.error_message
        );
        assert!(
            item.error_message.is_none(),
            "Completed tidak boleh membawa pesan error: {:?}",
            item.error_message
        );
    }

    /// FIX A (negatif): file benar-benar tak lengkap -> tetap `Error` dengan pesan worker.
    #[test]
    fn failed_segmented_result_with_missing_bytes_stays_error() {
        let dir = temp_dir("fixa_neg");
        let path = dir.join("payload.bin");
        std::fs::write(&path, b"short").unwrap();
        let mut item = DownloadItem::new("http://example.invalid/payload.bin");
        item.save_path = path.to_string_lossy().into_owned();
        item.total_bytes = 100;
        let mut seg = SegmentState::new(1, 0, 99);
        seg.current_byte = 5; // incomplete
        seg.status = status::ERROR.into();
        item.segments = vec![seg];

        let storage = StorageManager::with_base(&dir);
        let outcome = if segmented_result_is_actually_complete(&item) {
            Outcome::Completed
        } else {
            Outcome::Failed("Segment #1: HTTP 403: Forbidden".into())
        };
        settle(&mut item, &storage, outcome);
        assert_eq!(item.status, status::ERROR);
        assert_eq!(
            item.error_message.as_deref(),
            Some("Segment #1: HTTP 403: Forbidden")
        );
    }

    /// FIX B: penjaga truncation oktet terkode dua arah.
    #[test]
    fn coded_shortfall_is_detected_only_when_bytes_are_missing() {
        assert!(
            coded_shortfall_error(100, Some(200)).is_some(),
            "coded_read < Content-Length harus terdeteksi"
        );
        assert!(
            coded_shortfall_error(200, Some(200)).is_none(),
            "coded_read == Content-Length bukan shortfall"
        );
        assert!(
            coded_shortfall_error(200, Some(150)).is_none(),
            "coded_read > Content-Length bukan shortfall"
        );
        assert!(
            coded_shortfall_error(10, None).is_none(),
            "tanpa Content-Length tak ada yang bisa dibanding"
        );
    }

    /// FIX C: `apply_probe` memaksa entitas berkode ke satu koneksi meski probe keliru
    /// melaporkan dukungan range.
    #[test]
    fn coded_probe_forces_single_stream_and_clears_size() {
        let dir = temp_dir("fixc");
        let mut item = DownloadItem::new("http://example.invalid/payload");
        let probe = ProbeResult {
            status: 206,
            total_bytes: Some(4096),
            supports_range: true, // probe keliru mengklaim range didukung
            etag: None,
            last_modified: None,
            file_name: None,
            digest: None,
            content_coding: Some("gzip".into()),
            final_url: "http://example.invalid/payload".into(),
            server_ip: None,
            server_location: None,
            location_resolved: false,
            latency_ms: None,
        };
        apply_probe(&mut item, &probe, &dir);
        assert!(
            !item.supports_range,
            "entitas berkode tidak boleh memakai byte range"
        );
        assert_eq!(
            item.total_bytes, 0,
            "ukuran tak diketahui untuk entitas berkode (Content-Length = oktet terkode)"
        );
    }
}

#[cfg(test)]
mod mdm_stability_tests {
    use super::{
        should_shed_connection, BufferedFileWriter, SpeedSampler, SHED_GRACE, WRITE_BATCH_BYTES,
    };
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn speed_sampler_smooths_brief_pauses_without_crashing_to_zero() {
        let t0 = Instant::now();
        let mut s = SpeedSampler::new(Duration::from_millis(2500), 0.0);
        s.record(0, t0);
        // Aliran stabil ~10 MB/s selama 1.5 detik
        let r1 = s.record(5_000_000, t0 + Duration::from_millis(500));
        let r2 = s.record(10_000_000, t0 + Duration::from_millis(1000));
        let r3 = s.record(15_000_000, t0 + Duration::from_millis(1500));
        assert!(r1 > 8_000_000.0 && r2 > 8_000_000.0 && r3 > 8_000_000.0);

        // Jeda 400 ms tanpa byte baru: dengan jendela geser 2.5 dtk, kecepatan tidak boleh langsung terjun < 6 MB/s.
        let dipped = s.record(15_000_000, t0 + Duration::from_millis(1900));
        assert!(
            dipped > 6_000_000.0,
            "jeda singkat 400ms tidak boleh menjatuhkan speed drastis: {dipped}"
        );
    }

    #[test]
    fn slow_connection_shedding_respects_grace_disk_wait_and_speed_limit() {
        let best = 10_000_000.0; // 10 MB/s
        // Terlalu dini (< SHED_GRACE): jangan shed.
        assert!(!should_shed_connection(
            100_000.0,
            SHED_GRACE - Duration::from_millis(200),
            best,
            4_000_000,
            None,
            false
        ));
        // Disk baru saja menahan tulis (< 2s): jangan shed jaringan.
        assert!(!should_shed_connection(
            100_000.0,
            SHED_GRACE + Duration::from_secs(1),
            best,
            4_000_000,
            Some(Instant::now()),
            false
        ));
        // Speed limit user aktif: jangan shed.
        assert!(!should_shed_connection(
            100_000.0,
            SHED_GRACE + Duration::from_secs(1),
            best,
            4_000_000,
            None,
            true
        ));
        // Koneksi jelas lambat (< 1/4 best) dengan >2 dtk sisa dan > MIN_SPLIT_BYTES: wajib shed!
        assert!(should_shed_connection(
            500_000.0,
            SHED_GRACE + Duration::from_secs(1),
            best,
            4_000_000,
            None,
            false
        ));
    }

    #[tokio::test]
    async fn buffered_writer_batches_and_releases_held_on_finish() {
        let dir = std::env::temp_dir().join(format!("hf_writer_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.bin");
        let f = Arc::new(
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&path)
                .unwrap(),
        );
        let held = Arc::new(AtomicU64::new(0));
        let mut writer = BufferedFileWriter::new(f, 0, Some(held.clone()), None);
        let payload = vec![0xABu8; WRITE_BATCH_BYTES + 12345];
        for chunk in payload.chunks(32 * 1024) {
            writer.push(chunk);
            let mut committed = 0i64;
            writer.step(&mut |pos| committed = pos).await.unwrap();
        }
        assert!(
            writer.next_offset() == payload.len() as i64,
            "offset berikutnya harus melacak semua byte yang diterima"
        );
        let mut last_committed = 0i64;
        let final_pos = writer
            .finish(&mut |pos| last_committed = pos)
            .await
            .unwrap();
        assert_eq!(final_pos, payload.len() as i64);
        assert_eq!(last_committed, payload.len() as i64);
        assert_eq!(held.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(&path).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
