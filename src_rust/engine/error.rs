//! Klasifikasi error engine + strategi retry.
//!
//! Port dari `src/DownloadEngine.cs`: `HttpStatusException` (baris 89-101),
//! `RateLimitStatus` (725-756), `IsTimeout` (757-778), `IsRetryable` (846-873),
//! `WaitBeforeRetry` (874-894), `ParseRetryAfterSeconds` (895-916).

use std::time::Duration;
use thiserror::Error;

/// Non-2xx answer to a request. Dipisah dari pelanggaran protokol (Range/digest):
/// error HTTP itu kandidat retry, sementara "bukan 206 dengan range yang diminta"
/// berarti byte range tak bisa dipakai dan run harus jatuh ke satu koneksi.
#[derive(Debug, Clone, Error)]
#[error("HTTP {status}: {message}")]
pub struct HttpStatusError {
    pub status: u16,
    pub message: String,
    /// Detik dari header `Retry-After` (sudah di-clamp 0..=60 saat diisi).
    /// 0 = header tidak ada / tidak valid.
    pub retry_after_seconds: i32,
}

/// Error engine. Setiap varian membawa pesan yang bisa dibaca manusia lewat
/// `Display` (thiserror). Enum otomatis `Send + Sync + 'static` (semua field
/// `String`/`u16`/`i32`), jadi aman dioper antar task tokio — dikunci oleh
/// `const _: ...` di bawah.
#[derive(Debug, Error)]
pub enum EngineError {
    /// Jawaban HTTP non-2xx.
    #[error("{0}")]
    Http(HttpStatusError),
    /// Kegagalan I/O (tipe `std::io::Error` tetap dipakai untuk operasi file;
    /// varian ini hanya sinyal kasar saat error I/O harus naik jadi `EngineError`).
    /// Membawa pesan asli `io::Error` supaya diagnosa ke pengguna tidak hilang.
    #[error("I/O error: {0}")]
    Io(String),
    /// Probe gagal (mis. permintaan HEAD/GET awal tidak menghasilkan metadata).
    /// Membawa pesan asli supaya diagnosa ke pengguna tidak hilang.
    #[error("Probe failed: {0}")]
    Probe(String),
    /// Server tidak menghormati byte range yang diminta: `Content-Range` mulai
    /// bukan di offset yang diminta, atau total tidak cocok. Byte ranges tidak
    /// bisa dipakai → run harus discrap dan diulang sebagai satu koneksi.
    #[error("Range not honoured: {reason}")]
    RangeViolation { reason: String },
    /// Isi file tidak cocok dengan digest yang dijanjikan server/pengguna.
    #[error("Digest mismatch: expected {expected}, got {actual}")]
    Digest { expected: String, actual: String },
    /// Portable executable terpotong / tidak valid.
    #[error("Portable executable problem: {0}")]
    Pe(String),
    /// Masalah ruang/layanan disk.
    #[error("Disk problem: {0}")]
    Disk(String),
    /// Pembatalan oleh pengguna (`CancellationTokenSource` di C#).
    #[error("Download cancelled")]
    Cancelled,
    /// Error lain; teksnya dipakai untuk pencocokan reset/timeout (paritas alasan
    /// C# memakai pencocokan teks: `WebException` tidak punya tipe yang lebih baik).
    #[error("{0}")]
    Other(String),
}

// Kunci kontrak eksternal: engine menyeberangkan error ini antar task tokio.
const _: fn() = || {
    fn assert_send_sync_static<T: Send + Sync + 'static>() {}
    assert_send_sync_static::<EngineError>();
};

/// Kelas retry untuk sebuah error. `Client` = permanen (tidak diretry);
/// `RateLimited`/`Timeout`/`Server`/`Other` = transient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryClass {
    /// Error klien / permanen: 400/401/403/404/405/410 dan semua masalah
    /// yang tidak akan membaik sendiri (RangeViolation, digest, PE, disk, cancel).
    Client,
    /// 429/503 — host menolak beban. Membawa status aslinya.
    RateLimited(i32),
    /// 408 atau pesan timeout — host/path jenuh, layak dicoba lagi.
    Timeout,
    /// 5xx — kesalahan sementara di sisi server.
    Server,
    /// Transient lain yang tidak punya kelas lebih spesifik.
    Other,
}

/// Kelas retry sebuah error. Lihat [`RetryClass`].
pub fn classify(err: &EngineError) -> RetryClass {
    match err {
        EngineError::Http(h) => classify_status(h.status),
        EngineError::Other(text) => {
            if looks_like_timeout(text) {
                RetryClass::Timeout
            } else {
                // C# `IsRetryable`: non-WebException → transient (true).
                RetryClass::Other
            }
        }
        // Non-HttpException di C# bersifat retryable kecuali `NotSupportedException`.
        EngineError::Io(_) | EngineError::Probe(_) => RetryClass::Other,
        // Terminal: mengulang hanya menunda laporan.
        EngineError::RangeViolation { .. }
        | EngineError::Digest { .. }
        | EngineError::Pe(_)
        | EngineError::Disk(_)
        | EngineError::Cancelled => RetryClass::Client,
    }
}

/// Klasifikasi murni dari status HTTP. 408/429 dan semua 5xx transient;
/// sisanya (termasuk 403/404/410 dan 400/401/405) error klien.
pub fn classify_status(status: u16) -> RetryClass {
    match status {
        429 | 503 => RetryClass::RateLimited(status as i32),
        408 => RetryClass::Timeout,
        s if s >= 500 => RetryClass::Server,
        _ => RetryClass::Client,
    }
}

/// Apakah error layak dicoba lagi. Paritas `IsRetryable` C#: 408/429 dan 5xx
/// transient, timeout/reset/unexpected-eof transient; client error tidak.
pub fn is_retryable(err: &EngineError) -> bool {
    !matches!(classify(err), RetryClass::Client)
}

/// Status yang memicu backoff rate-limit (429/503), atau `None`.
/// Paritas `RateLimitStatus` C#: hanya 429 dan 503.
pub fn rate_limit_status(err: &EngineError) -> Option<u16> {
    match err {
        EngineError::Http(h) if h.status == 429 || h.status == 503 => Some(h.status),
        _ => None,
    }
}

/// Apakah error mewakili timeout. 408 dan pesan bertanda timeout = true;
/// 429 (rate limit) bukan timeout.
pub fn is_timeout(err: &EngineError) -> bool {
    match err {
        EngineError::Http(h) => h.status == 408,
        EngineError::Other(text) => looks_like_timeout(text),
        _ => false,
    }
}

/// Tunggu sebelum percobaan ulang. Menghormati `Retry-After` (detik) bila ada,
/// kalau tidak memakai backoff eksponensial 300 ms × 2^attempt dengan plafon 5 dtk.
pub async fn wait_before_retry(err: &EngineError, attempt: u32) {
    let ms = match err {
        EngineError::Http(h) => {
            let secs = h.retry_after_seconds.clamp(0, 60);
            if secs > 0 {
                (secs as u64) * 1000
            } else {
                backoff_ms(attempt)
            }
        }
        _ => backoff_ms(attempt),
    };
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// 300 ms × 2^attempt, plafon 5000 ms. `attempt` di-min-kan supaya tidak overflow.
fn backoff_ms(attempt: u32) -> u64 {
    300u64.saturating_mul(1u64 << attempt.min(10)).min(5000)
}

fn looks_like_timeout(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("timed out") || t.contains("timeout")
}

/// Parse nilai header `Retry-After`: angka detik, atau tanggal HTTP (RFC 2822),
/// di-clamp ke rentang 0..=60 detik. Port `ParseRetryAfterSeconds` C#.
pub fn parse_retry_after_seconds(raw: &str) -> i32 {
    let raw = raw.trim();
    if raw.is_empty() {
        return 0;
    }
    if let Ok(seconds) = raw.parse::<i64>() {
        return seconds.clamp(0, 60) as i32;
    }
    if let Ok(when) = chrono::DateTime::parse_from_rfc2822(raw) {
        let delta = (when.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_seconds();
        if delta > 0 {
            return delta.min(60) as i32;
        }
    }
    0
}
