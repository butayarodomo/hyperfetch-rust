//! Token bucket speed limiters (global, per-item, and bounded per-host).
//!
//! Backwards compatible with `GlobalSpeedLimiter::{limit_kbps, set_limit_kbps, throttle}`
//! while adding `CancellationToken`-aware throttling, `TokenBucketLimiter`, and
//! `HostSpeedLimiterRegistry` (capped at `MAX_HOST_LIMITERS = 256` entries).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use tokio::sync::watch;
use tokio::time::{sleep, Duration};
use tokio_util::sync::CancellationToken;

/// Ukuran chunk maksimum per giliran (paritas C# `Math.Min(remaining, 16384)`).
const CHUNK: usize = 16 * 1024;
/// Burst minimum token (paritas C# `Math.Max(16384.0, rate * 0.25)`).
const MIN_BURST: f64 = 16384.0;
/// Batas bawah/atas tidur per giliran, ms (paritas clamp C# `[5, 250]`).
const MIN_SLEEP_MS: u64 = 5;
const MAX_SLEEP_MS: u64 = 250;
/// Irisan tidur supaya `cancel` diperiksa secara responsif saat memakai `watch::Receiver`.
const SLEEP_SLICE_MS: u64 = 25;
/// Batas atas jumlah entri di `HostSpeedLimiterRegistry` agar memori tidak tumbuh tanpa batas.
pub const MAX_HOST_LIMITERS: usize = 256;

/// Hasil `throttle` ketika `cancel` sudah bernilai `true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

#[derive(Debug)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

impl Bucket {
    fn new() -> Self {
        Self {
            tokens: 0.0,
            last: Instant::now(),
        }
    }

    fn reset_for_limit(&mut self, kbps: i32) {
        if kbps > 0 {
            let bps = kbps as f64 * 1024.0;
            self.tokens = self.tokens.min(bps * 0.25);
        } else {
            self.tokens = 0.0;
        }
        self.last = Instant::now();
    }

    fn take_or_sleep_ms(&mut self, remaining: usize, rate: f64) -> (usize, u64) {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;

        let max_burst = (rate * 0.25).max(MIN_BURST);
        self.tokens = (self.tokens + elapsed * rate).min(max_burst);

        let chunk = remaining.min(CHUNK);
        if self.tokens >= chunk as f64 {
            self.tokens -= chunk as f64;
            (remaining - chunk, 0)
        } else {
            let deficit = chunk as f64 - self.tokens;
            let ms = (deficit / rate * 1000.0).ceil();
            (remaining, (ms as u64).clamp(MIN_SLEEP_MS, MAX_SLEEP_MS))
        }
    }
}

/// Limit dalam KB/s; `0` = tanpa batas. State global (bukan thread-local).
static LIMIT_KBPS: AtomicI32 = AtomicI32::new(0);

fn global_bucket() -> &'static Mutex<Bucket> {
    static BUCKET: OnceLock<Mutex<Bucket>> = OnceLock::new();
    BUCKET.get_or_init(|| Mutex::new(Bucket::new()))
}

/// Token bucket limiter yang dapat dipakai per item atau per host.
#[derive(Debug)]
pub struct TokenBucketLimiter {
    limit_kbps: AtomicI32,
    bucket: Mutex<Bucket>,
}

impl TokenBucketLimiter {
    pub fn new(kbps: i32) -> Self {
        let stored = kbps.max(0);
        Self {
            limit_kbps: AtomicI32::new(stored),
            bucket: Mutex::new(Bucket::new()),
        }
    }

    pub fn limit_kbps(&self) -> i32 {
        self.limit_kbps.load(Ordering::SeqCst)
    }

    pub fn set_limit_kbps(&self, kbps: i32) {
        let stored = kbps.max(0);
        self.limit_kbps.store(stored, Ordering::SeqCst);
        let mut b = self.bucket.lock().unwrap();
        b.reset_for_limit(stored);
    }

    fn rate_bytes_per_sec(&self) -> f64 {
        let kbps = self.limit_kbps.load(Ordering::SeqCst);
        if kbps > 0 {
            kbps as f64 * 1024.0
        } else {
            0.0
        }
    }

    pub async fn throttle(
        &self,
        bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        if bytes == 0 {
            return Ok(());
        }
        if cancel.is_cancelled() {
            return Err(Cancelled);
        }
        if self.rate_bytes_per_sec() <= 0.0 {
            return Ok(());
        }

        let mut remaining = bytes;
        while remaining > 0 {
            if cancel.is_cancelled() {
                return Err(Cancelled);
            }
            let rate = self.rate_bytes_per_sec();
            if rate <= 0.0 {
                return Ok(());
            }
            let sleep_ms = {
                let mut b = self.bucket.lock().unwrap();
                let (next_rem, ms) = b.take_or_sleep_ms(remaining, rate);
                remaining = next_rem;
                ms
            };
            if sleep_ms > 0 {
                tokio::select! {
                    _ = cancel.cancelled() => return Err(Cancelled),
                    _ = sleep(Duration::from_millis(sleep_ms)) => {}
                }
            }
        }
        Ok(())
    }

    pub async fn throttle_watch(
        &self,
        bytes: usize,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), Cancelled> {
        if bytes == 0 {
            return Ok(());
        }
        if *cancel.borrow() {
            return Err(Cancelled);
        }
        if self.rate_bytes_per_sec() <= 0.0 {
            return Ok(());
        }

        let mut remaining = bytes;
        while remaining > 0 {
            if *cancel.borrow() {
                return Err(Cancelled);
            }
            let rate = self.rate_bytes_per_sec();
            if rate <= 0.0 {
                return Ok(());
            }
            let sleep_ms = {
                let mut b = self.bucket.lock().unwrap();
                let (next_rem, ms) = b.take_or_sleep_ms(remaining, rate);
                remaining = next_rem;
                ms
            };
            if sleep_ms > 0 {
                sleep_cancellable(sleep_ms, cancel).await?;
            }
        }
        Ok(())
    }
}

/// Bounded LRU registry untuk per-host speed limiters (`MAX_HOST_LIMITERS = 256`).
pub struct HostSpeedLimiterRegistry {
    cap: usize,
    inner: Mutex<HostLimiterMap>,
}

struct HostLimiterMap {
    map: HashMap<String, Arc<TokenBucketLimiter>>,
    order: VecDeque<String>,
}

impl Default for HostSpeedLimiterRegistry {
    fn default() -> Self {
        Self::new(MAX_HOST_LIMITERS)
    }
}

impl HostSpeedLimiterRegistry {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            inner: Mutex::new(HostLimiterMap {
                map: HashMap::new(),
                order: VecDeque::new(),
            }),
        }
    }

    pub fn limiter_for(&self, key: &str, kbps: i32) -> Arc<TokenBucketLimiter> {
        let normalized = key.trim().to_ascii_lowercase();
        let mut guard = self.inner.lock().unwrap();
        if let Some(existing) = guard.map.get(&normalized).cloned() {
            if existing.limit_kbps() != kbps.max(0) {
                existing.set_limit_kbps(kbps);
            }
            if let Some(pos) = guard.order.iter().position(|k| k == &normalized) {
                guard.order.remove(pos);
            }
            guard.order.push_back(normalized);
            return existing;
        }
        while guard.map.len() >= self.cap {
            if let Some(oldest) = guard.order.pop_front() {
                guard.map.remove(&oldest);
            } else {
                break;
            }
        }
        let limiter = Arc::new(TokenBucketLimiter::new(kbps));
        guard.map.insert(normalized.clone(), limiter.clone());
        guard.order.push_back(normalized);
        limiter
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Limiter kecepatan global untuk seluruh worker engine.
pub struct GlobalSpeedLimiter;

impl GlobalSpeedLimiter {
    /// Batas laju saat ini (KB/s). `0` = tanpa batas.
    pub fn limit_kbps() -> i32 {
        LIMIT_KBPS.load(Ordering::SeqCst)
    }

    /// Tetapkan batas laju (KB/s). Nilai `<= 0` berarti tanpa batas.
    pub fn set_limit_kbps(kbps: i32) {
        let stored = if kbps > 0 { kbps } else { 0 };
        LIMIT_KBPS.store(stored, Ordering::SeqCst);
        let mut b = global_bucket().lock().unwrap();
        b.reset_for_limit(stored);
    }

    fn rate_bytes_per_sec() -> f64 {
        let kbps = LIMIT_KBPS.load(Ordering::SeqCst);
        if kbps > 0 {
            kbps as f64 * 1024.0
        } else {
            0.0
        }
    }

    /// Throttle memakai `watch::Receiver<bool>`.
    pub async fn throttle(bytes: usize, cancel: &watch::Receiver<bool>) -> Result<(), Cancelled> {
        if bytes == 0 {
            return Ok(());
        }
        if *cancel.borrow() {
            return Err(Cancelled);
        }
        if Self::rate_bytes_per_sec() <= 0.0 {
            return Ok(());
        }

        let mut remaining = bytes;
        while remaining > 0 {
            if *cancel.borrow() {
                return Err(Cancelled);
            }
            let rate = Self::rate_bytes_per_sec();
            if rate <= 0.0 {
                return Ok(());
            }

            let sleep_ms = {
                let mut b = global_bucket().lock().unwrap();
                let (next_rem, ms) = b.take_or_sleep_ms(remaining, rate);
                remaining = next_rem;
                ms
            };

            if sleep_ms > 0 {
                sleep_cancellable(sleep_ms, cancel).await?;
            }
        }
        Ok(())
    }

    /// Throttle memakai `tokio_util::sync::CancellationToken`.
    pub async fn throttle_token(
        bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        if bytes == 0 {
            return Ok(());
        }
        if cancel.is_cancelled() {
            return Err(Cancelled);
        }
        if Self::rate_bytes_per_sec() <= 0.0 {
            return Ok(());
        }

        let mut remaining = bytes;
        while remaining > 0 {
            if cancel.is_cancelled() {
                return Err(Cancelled);
            }
            let rate = Self::rate_bytes_per_sec();
            if rate <= 0.0 {
                return Ok(());
            }

            let sleep_ms = {
                let mut b = global_bucket().lock().unwrap();
                let (next_rem, ms) = b.take_or_sleep_ms(remaining, rate);
                remaining = next_rem;
                ms
            };

            if sleep_ms > 0 {
                tokio::select! {
                    _ = cancel.cancelled() => return Err(Cancelled),
                    _ = sleep(Duration::from_millis(sleep_ms)) => {}
                }
            }
        }
        Ok(())
    }
}

/// `sleep` sejumlah `ms`, memeriksa `cancel` di antara irisan supaya responsif.
async fn sleep_cancellable(ms: u64, cancel: &watch::Receiver<bool>) -> Result<(), Cancelled> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        if *cancel.borrow() {
            return Err(Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        let slice = (deadline - now).min(Duration::from_millis(SLEEP_SLICE_MS));
        sleep(slice).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn raising_limit_mid_transfer_takes_effect() {
        let (_tx, rx) = watch::channel(false);
        GlobalSpeedLimiter::set_limit_kbps(64);
        let worker_rx = rx.clone();
        let start = Instant::now();
        let worker = tokio::spawn(async move {
            GlobalSpeedLimiter::throttle(256 * 1024, &worker_rx)
                .await
                .unwrap();
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        GlobalSpeedLimiter::set_limit_kbps(0);
        worker.await.unwrap();
        let elapsed = start.elapsed();
        GlobalSpeedLimiter::set_limit_kbps(0);
        assert!(
            elapsed < Duration::from_millis(1500),
            "limit naik tidak berlaku: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn cancelled_transfer_returns_err() {
        let (tx, rx) = watch::channel(false);
        GlobalSpeedLimiter::set_limit_kbps(64);
        tx.send(true).unwrap();
        let start = Instant::now();
        let res = GlobalSpeedLimiter::throttle(256 * 1024, &rx).await;
        let elapsed = start.elapsed();
        GlobalSpeedLimiter::set_limit_kbps(0);
        assert_eq!(res, Err(Cancelled));
        assert!(
            elapsed < Duration::from_millis(500),
            "cancel harus segera: {elapsed:?}"
        );
    }
}
