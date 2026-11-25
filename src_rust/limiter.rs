//! `GlobalSpeedLimiter` — port dari `src/DownloadEngine.cs:13-83`.
//!
//! Token bucket global (state bersama antar worker engine, bukan thread-local): laju =
//! `kbps * 1024` byte/detik. `set_limit_kbps(0)` = tanpa batas -> `throttle` langsung
//! kembali. Pembatalan diwakili `tokio::sync::watch::Receiver<bool>` (tanpa `tokio-util`).

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use tokio::sync::watch;
use tokio::time::{sleep, Duration};

/// Ukuran chunk maksimum per giliran (paritas C# `Math.Min(remaining, 16384)`).
const CHUNK: usize = 16 * 1024;
/// Burst minimum token (paritas C# `Math.Max(16384.0, rate * 0.25)`).
const MIN_BURST: f64 = 16384.0;
/// Batas bawah/atas tidur per giliran, ms (paritas clamp C# `[5, 250]`).
const MIN_SLEEP_MS: u64 = 5;
const MAX_SLEEP_MS: u64 = 250;
/// Irisan tidur supaya `cancel` diperiksa secara responsif (tanpa `tokio-util`).
const SLEEP_SLICE_MS: u64 = 25;

/// Hasil `throttle` ketika `cancel` sudah bernilai `true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

struct Bucket {
    tokens: f64,
    last: Instant,
}

/// Limit dalam KB/s; `0` = tanpa batas. State global (bukan thread-local).
static LIMIT_KBPS: AtomicI32 = AtomicI32::new(0);

fn bucket() -> &'static Mutex<Bucket> {
    static BUCKET: OnceLock<Mutex<Bucket>> = OnceLock::new();
    BUCKET.get_or_init(|| {
        Mutex::new(Bucket {
            tokens: 0.0,
            last: Instant::now(),
        })
    })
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
        let mut b = bucket().lock().unwrap();
        if stored > 0 {
            let bps = stored as f64 * 1024.0;
            // Paritas C#: `_availableTokens = Math.Min(_availableTokens, bps * 0.25)`.
            b.tokens = b.tokens.min(bps * 0.25);
        } else {
            b.tokens = 0.0;
        }
        b.last = Instant::now();
    }

    fn rate_bytes_per_sec() -> f64 {
        let kbps = LIMIT_KBPS.load(Ordering::SeqCst);
        if kbps > 0 {
            kbps as f64 * 1024.0
        } else {
            0.0
        }
    }

    /// Tiadakan `bytes` byte terhadap anggaran global. Saat token kurang, tunggu
    /// (`tokio::time::sleep`) sejumlah kekurangan dibagi laju sambil memeriksa `cancel`
    /// tiap giliran; `cancel == true` -> `Err(Cancelled)`.
    pub async fn throttle(bytes: usize, cancel: &watch::Receiver<bool>) -> Result<(), Cancelled> {
        if bytes == 0 {
            return Ok(());
        }
        if *cancel.borrow() {
            return Err(Cancelled);
        }
        // Tanpa batas -> langsung kembali.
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

            let mut sleep_ms: u64 = 0;
            {
                let mut b = bucket().lock().unwrap();
                let now = Instant::now();
                let elapsed = now.saturating_duration_since(b.last).as_secs_f64();
                b.last = now;

                let max_burst = (rate * 0.25).max(MIN_BURST);
                b.tokens = (b.tokens + elapsed * rate).min(max_burst);

                let chunk = remaining.min(CHUNK);
                if b.tokens >= chunk as f64 {
                    b.tokens -= chunk as f64;
                    remaining -= chunk;
                } else {
                    // Token kurang: tunggu kekurangan/laju, lalu ulangi giliran berikutnya;
                    // isi-ulang berikutnya tepat menutup kekurangan. Token TIDAK di-nol-kan
                    // dan `remaining` TIDAK di-debit di sini (debit di sini -> kurang
                    // men-throttle; itu sebabnya port literal C# mendarat di bawah batas uji).
                    let deficit = chunk as f64 - b.tokens;
                    let ms = (deficit / rate * 1000.0).ceil();
                    sleep_ms = (ms as u64).clamp(MIN_SLEEP_MS, MAX_SLEEP_MS);
                }
            }

            if sleep_ms > 0 {
                Self::sleep_cancellable(sleep_ms, cancel).await?;
            }
        }
        Ok(())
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
}

#[cfg(test)]
mod tests {
    use super::*;

    // Limit dinaikkan saat transfer berjalan harus berlaku (tidak menunggu penuh).
    #[tokio::test]
    async fn raising_limit_mid_transfer_takes_effect() {
        let (_tx, rx) = watch::channel(false);
        GlobalSpeedLimiter::set_limit_kbps(64);
        let worker_rx = rx.clone();
        let start = Instant::now();
        let worker = tokio::spawn(async move {
            // 256 KB pada 64 KB/s butuh ~4 dtk bila limit tidak ikut berubah.
            GlobalSpeedLimiter::throttle(256 * 1024, &worker_rx).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        GlobalSpeedLimiter::set_limit_kbps(0); // naikkan ke tanpa batas
        worker.await.unwrap();
        let elapsed = start.elapsed();
        GlobalSpeedLimiter::set_limit_kbps(0);
        assert!(elapsed < Duration::from_millis(1500), "limit naik tidak berlaku: {elapsed:?}");
    }

    // `cancel == true` -> `Err(Cancelled)` dan tidak menunggu penuh.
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
        assert!(elapsed < Duration::from_millis(500), "cancel harus segera: {elapsed:?}");
    }
}
