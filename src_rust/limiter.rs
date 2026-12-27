//! Reservation-based GCRA speed limiters (global, per-item, and bounded per-host).
//!
//! Uses generation-tracked Theoretical Arrival Time (TAT) reservations with
//! `tokio::sync::watch` wakeup broadcasts (async equivalent of `Monitor.Wait`/`PulseAll`),
//! sliced `throttle_some*` writes, `refund_bytes` on cancellation/short writes, and
//! combined reservation pacing so global/item/host caps never double-throttle.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::models::HostRule;

/// Minimum/maximum slice sizes for `throttle_some*` pacing.
const MIN_SLICE_BYTES: usize = 512;
const MAX_SLICE_BYTES: usize = 256 * 1024;
/// Target slice duration (~40 ms) so low speeds stay smooth and responsive on drops.
const TARGET_SLICE_SECS: f64 = 0.04;
/// Burst window sizing: allows smooth OS timer jitter recovery without false low-speed caps.
const MIN_BURST_BYTES: f64 = 4096.0;
const MAX_BURST_BYTES: f64 = 2.0 * 1024.0 * 1024.0;
const BURST_RATIO_SECS: f64 = 0.25;
const MAX_BURST_SECS: f64 = 0.5;
/// Upper bound on entries in `HostSpeedLimiterRegistry`.
pub const MAX_HOST_LIMITERS: usize = 256;

/// Returned when throttling is interrupted by cancellation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

/// A single GCRA reservation taken from one limiter.
#[derive(Debug, Clone, Copy)]
pub struct Reservation {
    pub allow_at: Instant,
    pub bytes: usize,
    pub generation: u64,
}

/// Combined non-double-throttling reservation across global, per-item, and per-host limiters.
#[derive(Debug, Clone, Copy)]
pub struct CombinedReservation {
    pub global: Option<Reservation>,
    pub item: Option<Reservation>,
    pub host: Option<Reservation>,
    pub bytes: usize,
}

impl CombinedReservation {
    /// Refund bytes that were reserved but not actually consumed (e.g. segment tail or drop).
    pub fn refund_bytes(
        &self,
        unused: usize,
        item: Option<&TokenBucketLimiter>,
        host: Option<&TokenBucketLimiter>,
    ) {
        if unused == 0 {
            return;
        }
        if let Some(res) = self.global {
            GlobalSpeedLimiter::refund_bytes(unused.min(res.bytes), res.generation);
        }
        if let (Some(res), Some(lim)) = (self.item, item) {
            lim.refund_bytes(unused.min(res.bytes), res.generation);
        }
        if let (Some(res), Some(lim)) = (self.host, host) {
            lim.refund_bytes(unused.min(res.bytes), res.generation);
        }
    }
}

#[derive(Debug)]
struct GcraState {
    limit_kbps: i32,
    rate_bps: f64,
    tat: Instant,
    generation: u64,
}

impl GcraState {
    fn new(kbps: i32) -> Self {
        let stored = kbps.max(0);
        Self {
            limit_kbps: stored,
            rate_bps: kbps_to_bps(stored),
            tat: Instant::now(),
            generation: 0,
        }
    }
}

#[inline]
fn kbps_to_bps(kbps: i32) -> f64 {
    if kbps > 0 {
        kbps as f64 * 1024.0
    } else {
        0.0
    }
}

#[inline]
fn burst_duration(rate_bps: f64) -> Duration {
    if rate_bps <= 0.0 {
        return Duration::ZERO;
    }
    let burst_bytes = (rate_bps * BURST_RATIO_SECS).clamp(MIN_BURST_BYTES, MAX_BURST_BYTES);
    let secs = (burst_bytes / rate_bps).min(MAX_BURST_SECS);
    Duration::from_secs_f64(secs)
}

#[inline]
pub fn slice_size_for_rate(rate_bps: f64, requested: usize) -> usize {
    if requested == 0 || rate_bps <= 0.0 {
        return requested;
    }
    let target = (rate_bps * TARGET_SLICE_SECS).clamp(MIN_SLICE_BYTES as f64, MAX_SLICE_BYTES as f64);
    requested.min((target.round() as usize).max(1))
}

/// Reservation-based GCRA speed limiter usable per item, per host, or globally.
#[derive(Debug)]
pub struct TokenBucketLimiter {
    state: Mutex<GcraState>,
    gen_tx: watch::Sender<u64>,
}

/// Semantic alias matching C# `PerItemSpeedLimiter`.
pub type PerItemSpeedLimiter = TokenBucketLimiter;

impl TokenBucketLimiter {
    pub fn new(kbps: i32) -> Self {
        let (gen_tx, _) = watch::channel(0u64);
        Self {
            state: Mutex::new(GcraState::new(kbps)),
            gen_tx,
        }
    }

    pub fn limit_kbps(&self) -> i32 {
        self.state.lock().unwrap().limit_kbps
    }

    pub fn rate_bytes_per_sec(&self) -> f64 {
        self.state.lock().unwrap().rate_bps
    }

    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap().generation
    }

    pub fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.gen_tx.subscribe()
    }

    /// Update the rate limit (KB/s; `<= 0` = unlimited).
    /// Bumps generation, resets TAT, and wakes all sleeping waiters immediately.
    pub fn set_limit_kbps(&self, kbps: i32) {
        let stored = kbps.max(0);
        let new_gen = {
            let mut st = self.state.lock().unwrap();
            if st.limit_kbps == stored {
                return;
            }
            st.limit_kbps = stored;
            st.rate_bps = kbps_to_bps(stored);
            st.tat = Instant::now();
            st.generation = st.generation.wrapping_add(1);
            st.generation
        };
        let _ = self.gen_tx.send(new_gen);
    }

    /// Reserve `bytes` in the GCRA schedule. Returns `None` if unlimited or `bytes == 0`.
    pub fn reserve(&self, bytes: usize) -> Option<Reservation> {
        if bytes == 0 {
            return None;
        }
        let mut st = self.state.lock().unwrap();
        if st.rate_bps <= 0.0 {
            return None;
        }
        let now = Instant::now();
        let base = st.tat.max(now);
        let emission = Duration::from_secs_f64(bytes as f64 / st.rate_bps);
        let new_tat = base.checked_add(emission).unwrap_or(base);
        let burst = burst_duration(st.rate_bps);
        let allow_at = new_tat.checked_sub(burst).unwrap_or(now).max(now);
        st.tat = new_tat;
        Some(Reservation {
            allow_at,
            bytes,
            generation: st.generation,
        })
    }

    /// Return unused reserved bytes to the bucket if the limit generation is unchanged.
    pub fn refund_bytes(&self, bytes: usize, generation: u64) {
        if bytes == 0 {
            return;
        }
        let mut st = self.state.lock().unwrap();
        if st.generation != generation || st.rate_bps <= 0.0 {
            return;
        }
        let refund = Duration::from_secs_f64(bytes as f64 / st.rate_bps);
        let now = Instant::now();
        st.tat = st.tat.checked_sub(refund).unwrap_or(now).max(now);
    }

    pub fn suggest_slice(&self, requested: usize) -> usize {
        let rate = self.rate_bytes_per_sec();
        slice_size_for_rate(rate, requested)
    }

    /// Reserve and pace a slice of at most `requested` bytes with a `CancellationToken`.
    /// Returns the number of bytes granted (`<= requested`).
    pub async fn throttle_some(
        &self,
        requested: usize,
        cancel: &CancellationToken,
    ) -> Result<usize, Cancelled> {
        if requested == 0 {
            return Ok(0);
        }
        loop {
            if cancel.is_cancelled() {
                return Err(Cancelled);
            }
            let mut gen_rx = self.subscribe_generation();
            let start_gen = *gen_rx.borrow();
            let slice = self.suggest_slice(requested);
            let Some(res) = self.reserve(slice) else {
                return Ok(requested);
            };
            let now = Instant::now();
            if res.allow_at <= now {
                return Ok(res.bytes);
            }
            let deadline = tokio::time::Instant::from_std(res.allow_at);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    self.refund_bytes(res.bytes, res.generation);
                    return Err(Cancelled);
                }
                changed = wait_gen_change(&mut gen_rx, start_gen) => {
                    if changed {
                        self.refund_bytes(res.bytes, res.generation);
                        continue;
                    }
                    return Ok(res.bytes);
                }
                _ = tokio::time::sleep_until(deadline) => {
                    return Ok(res.bytes);
                }
            }
        }
    }

    /// Reserve and pace a slice of at most `requested` bytes with a `watch::Receiver<bool>`.
    pub async fn throttle_some_watch(
        &self,
        requested: usize,
        cancel: &watch::Receiver<bool>,
    ) -> Result<usize, Cancelled> {
        if requested == 0 {
            return Ok(0);
        }
        let mut cancel_rx = cancel.clone();
        loop {
            if *cancel_rx.borrow() {
                return Err(Cancelled);
            }
            let mut gen_rx = self.subscribe_generation();
            let start_gen = *gen_rx.borrow();
            let slice = self.suggest_slice(requested);
            let Some(res) = self.reserve(slice) else {
                return Ok(requested);
            };
            let now = Instant::now();
            if res.allow_at <= now {
                return Ok(res.bytes);
            }
            let deadline = tokio::time::Instant::from_std(res.allow_at);
            tokio::select! {
                biased;
                _ = wait_watch_true(&mut cancel_rx) => {
                    self.refund_bytes(res.bytes, res.generation);
                    return Err(Cancelled);
                }
                changed = wait_gen_change(&mut gen_rx, start_gen) => {
                    if changed {
                        self.refund_bytes(res.bytes, res.generation);
                        continue;
                    }
                    return Ok(res.bytes);
                }
                _ = tokio::time::sleep_until(deadline) => {
                    return Ok(res.bytes);
                }
            }
        }
    }

    /// Pace the full `bytes` amount using sliced GCRA reservations.
    pub async fn throttle(
        &self,
        bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let mut remaining = bytes;
        while remaining > 0 {
            let granted = self.throttle_some(remaining, cancel).await?;
            if granted == 0 {
                break;
            }
            remaining -= granted;
        }
        Ok(())
    }

    /// Pace the full `bytes` amount using sliced GCRA reservations and `watch::Receiver<bool>`.
    pub async fn throttle_watch(
        &self,
        bytes: usize,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), Cancelled> {
        let mut remaining = bytes;
        while remaining > 0 {
            let granted = self.throttle_some_watch(remaining, cancel).await?;
            if granted == 0 {
                break;
            }
            remaining -= granted;
        }
        Ok(())
    }
}

async fn wait_gen_change(rx: &mut watch::Receiver<u64>, start_gen: u64) -> bool {
    if *rx.borrow() != start_gen {
        return true;
    }
    loop {
        if rx.changed().await.is_err() {
            return false;
        }
        if *rx.borrow() != start_gen {
            return true;
        }
    }
}

async fn wait_opt_gen_change(rx: &mut Option<(watch::Receiver<u64>, u64)>) -> bool {
    let Some((r, start)) = rx.as_mut() else {
        std::future::pending::<()>().await;
        return false;
    };
    wait_gen_change(r, *start).await
}

async fn wait_watch_true(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Returns `true` if any of global, item, or host limiters currently enforces a cap.
pub fn any_limiter_active(
    item: Option<&TokenBucketLimiter>,
    host: Option<&TokenBucketLimiter>,
) -> bool {
    GlobalSpeedLimiter::limit_kbps() > 0
        || item.is_some_and(|l| l.limit_kbps() > 0)
        || host.is_some_and(|l| l.limit_kbps() > 0)
}

/// Pick a slice size governed by the slowest active limiter (global / item / host).
pub fn combined_slice_size(
    requested: usize,
    item: Option<&TokenBucketLimiter>,
    host: Option<&TokenBucketLimiter>,
) -> usize {
    let mut min_rate = f64::INFINITY;
    let g = GlobalSpeedLimiter::instance().rate_bytes_per_sec();
    if g > 0.0 {
        min_rate = min_rate.min(g);
    }
    if let Some(l) = item {
        let r = l.rate_bytes_per_sec();
        if r > 0.0 {
            min_rate = min_rate.min(r);
        }
    }
    if let Some(l) = host {
        let r = l.rate_bytes_per_sec();
        if r > 0.0 {
            min_rate = min_rate.min(r);
        }
    }
    if min_rate.is_finite() {
        slice_size_for_rate(min_rate, requested)
    } else {
        requested
    }
}

fn refund_all(
    r_g: Option<Reservation>,
    r_i: Option<Reservation>,
    r_h: Option<Reservation>,
    item: Option<&TokenBucketLimiter>,
    host: Option<&TokenBucketLimiter>,
) {
    if let Some(r) = r_g {
        GlobalSpeedLimiter::refund_bytes(r.bytes, r.generation);
    }
    if let (Some(r), Some(l)) = (r_i, item) {
        l.refund_bytes(r.bytes, r.generation);
    }
    if let (Some(r), Some(l)) = (r_h, host) {
        l.refund_bytes(r.bytes, r.generation);
    }
}

/// Reserve a single slice across Global, Item, and Host simultaneously and sleep for
/// `max(allow_at)` (NOT the sum), completely eliminating global/item double-throttling.
pub async fn throttle_some_combined(
    requested: usize,
    item: Option<&TokenBucketLimiter>,
    host: Option<&TokenBucketLimiter>,
    cancel: &CancellationToken,
) -> Result<CombinedReservation, Cancelled> {
    if requested == 0 {
        return Ok(CombinedReservation {
            global: None,
            item: None,
            host: None,
            bytes: 0,
        });
    }
    let global = GlobalSpeedLimiter::instance();
    loop {
        if cancel.is_cancelled() {
            return Err(Cancelled);
        }
        let mut g_rx = global.subscribe_generation();
        let g_gen = *g_rx.borrow();
        let mut i_rx = item.map(|l| {
            let rx = l.subscribe_generation();
            let g = *rx.borrow();
            (rx, g)
        });
        let mut h_rx = host.map(|l| {
            let rx = l.subscribe_generation();
            let g = *rx.borrow();
            (rx, g)
        });

        let slice = combined_slice_size(requested, item, host);
        // Canonical locking order: Global -> Item -> Host (deadlock-free).
        let r_g = global.reserve(slice);
        let r_i = item.and_then(|l| l.reserve(slice));
        let r_h = host.and_then(|l| l.reserve(slice));

        let mut target: Option<Instant> = None;
        for r in [r_g, r_i, r_h].into_iter().flatten() {
            target = Some(match target {
                Some(cur) => cur.max(r.allow_at),
                None => r.allow_at,
            });
        }
        let Some(allow_at) = target else {
            return Ok(CombinedReservation {
                global: None,
                item: None,
                host: None,
                bytes: requested,
            });
        };
        if allow_at <= Instant::now() {
            return Ok(CombinedReservation {
                global: r_g,
                item: r_i,
                host: r_h,
                bytes: slice,
            });
        }
        let deadline = tokio::time::Instant::from_std(allow_at);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                refund_all(r_g, r_i, r_h, item, host);
                return Err(Cancelled);
            }
            changed = wait_gen_change(&mut g_rx, g_gen) => {
                if changed {
                    refund_all(r_g, r_i, r_h, item, host);
                    continue;
                }
            }
            changed = wait_opt_gen_change(&mut i_rx) => {
                if changed {
                    refund_all(r_g, r_i, r_h, item, host);
                    continue;
                }
            }
            changed = wait_opt_gen_change(&mut h_rx) => {
                if changed {
                    refund_all(r_g, r_i, r_h, item, host);
                    continue;
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                return Ok(CombinedReservation {
                    global: r_g,
                    item: r_i,
                    host: r_h,
                    bytes: slice,
                });
            }
        }
        return Ok(CombinedReservation {
            global: r_g,
            item: r_i,
            host: r_h,
            bytes: slice,
        });
    }
}

/// Combined non-double-throttling reservation paced with a `watch::Receiver<bool>`.
pub async fn throttle_some_combined_watch(
    requested: usize,
    item: Option<&TokenBucketLimiter>,
    host: Option<&TokenBucketLimiter>,
    cancel: &watch::Receiver<bool>,
) -> Result<CombinedReservation, Cancelled> {
    if requested == 0 {
        return Ok(CombinedReservation {
            global: None,
            item: None,
            host: None,
            bytes: 0,
        });
    }
    let global = GlobalSpeedLimiter::instance();
    let mut cancel_rx = cancel.clone();
    loop {
        if *cancel_rx.borrow() {
            return Err(Cancelled);
        }
        let mut g_rx = global.subscribe_generation();
        let g_gen = *g_rx.borrow();
        let mut i_rx = item.map(|l| {
            let rx = l.subscribe_generation();
            let g = *rx.borrow();
            (rx, g)
        });
        let mut h_rx = host.map(|l| {
            let rx = l.subscribe_generation();
            let g = *rx.borrow();
            (rx, g)
        });

        let slice = combined_slice_size(requested, item, host);
        let r_g = global.reserve(slice);
        let r_i = item.and_then(|l| l.reserve(slice));
        let r_h = host.and_then(|l| l.reserve(slice));

        let mut target: Option<Instant> = None;
        for r in [r_g, r_i, r_h].into_iter().flatten() {
            target = Some(match target {
                Some(cur) => cur.max(r.allow_at),
                None => r.allow_at,
            });
        }
        let Some(allow_at) = target else {
            return Ok(CombinedReservation {
                global: None,
                item: None,
                host: None,
                bytes: requested,
            });
        };
        if allow_at <= Instant::now() {
            return Ok(CombinedReservation {
                global: r_g,
                item: r_i,
                host: r_h,
                bytes: slice,
            });
        }
        let deadline = tokio::time::Instant::from_std(allow_at);
        tokio::select! {
            biased;
            _ = wait_watch_true(&mut cancel_rx) => {
                refund_all(r_g, r_i, r_h, item, host);
                return Err(Cancelled);
            }
            changed = wait_gen_change(&mut g_rx, g_gen) => {
                if changed {
                    refund_all(r_g, r_i, r_h, item, host);
                    continue;
                }
            }
            changed = wait_opt_gen_change(&mut i_rx) => {
                if changed {
                    refund_all(r_g, r_i, r_h, item, host);
                    continue;
                }
            }
            changed = wait_opt_gen_change(&mut h_rx) => {
                if changed {
                    refund_all(r_g, r_i, r_h, item, host);
                    continue;
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                return Ok(CombinedReservation {
                    global: r_g,
                    item: r_i,
                    host: r_h,
                    bytes: slice,
                });
            }
        }
        return Ok(CombinedReservation {
            global: r_g,
            item: r_i,
            host: r_h,
            bytes: slice,
        });
    }
}

/// Pace the full `bytes` amount across Global, Item, and Host without double-throttling.
pub async fn throttle_combined(
    bytes: usize,
    item: Option<&TokenBucketLimiter>,
    host: Option<&TokenBucketLimiter>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let mut remaining = bytes;
    while remaining > 0 {
        let res = throttle_some_combined(remaining, item, host, cancel).await?;
        if res.bytes == 0 {
            break;
        }
        remaining -= res.bytes;
    }
    Ok(())
}

/// Pace the full `bytes` amount across Global, Item, and Host with `watch::Receiver<bool>`.
pub async fn throttle_combined_watch(
    bytes: usize,
    item: Option<&TokenBucketLimiter>,
    host: Option<&TokenBucketLimiter>,
    cancel: &watch::Receiver<bool>,
) -> Result<(), Cancelled> {
    let mut remaining = bytes;
    while remaining > 0 {
        let res = throttle_some_combined_watch(remaining, item, host, cancel).await?;
        if res.bytes == 0 {
            break;
        }
        remaining -= res.bytes;
    }
    Ok(())
}

/// Bounded LRU registry for per-host speed limiters (`MAX_HOST_LIMITERS = 256`).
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
                if let Some(evicted) = guard.map.remove(&oldest) {
                    // Do not leave a removed host limiter stale? No, evicted entries may still
                    // be referenced by active downloads; keep their cap unless rule sync clears it.
                    let _ = evicted;
                }
            } else {
                break;
            }
        }
        let limiter = Arc::new(TokenBucketLimiter::new(kbps));
        guard.map.insert(normalized.clone(), limiter.clone());
        guard.order.push_back(normalized);
        limiter
    }

    /// Synchronize every cached per-host limiter with the latest `host_rules`.
    /// Entries whose rule was removed or set to `<= 0` are immediately uncapped (`0`)
    /// and evicted so active workers never stay stuck on stale caps.
    pub fn sync_rules(&self, rules: &[HostRule]) {
        let mut desired: HashMap<String, i32> = HashMap::new();
        for rule in rules {
            let k = rule.host_pattern.trim().to_ascii_lowercase();
            if !k.is_empty() && rule.speed_limit_kbps > 0 {
                desired.insert(k, rule.speed_limit_kbps);
            }
        }
        let mut guard = self.inner.lock().unwrap();
        let mut to_remove = Vec::new();
        for (key, lim) in &guard.map {
            match desired.get(key) {
                Some(&kbps) => lim.set_limit_kbps(kbps),
                None => {
                    lim.set_limit_kbps(0);
                    to_remove.push(key.clone());
                }
            }
        }
        for key in to_remove {
            guard.map.remove(&key);
            guard.order.retain(|k| k != &key);
        }
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Global speed limiter shared across all engine workers and streams.
pub struct GlobalSpeedLimiter;

impl GlobalSpeedLimiter {
    pub fn instance() -> &'static TokenBucketLimiter {
        static GLOBAL: OnceLock<TokenBucketLimiter> = OnceLock::new();
        GLOBAL.get_or_init(|| TokenBucketLimiter::new(0))
    }

    /// Current global cap in KB/s (`0` = unlimited).
    pub fn limit_kbps() -> i32 {
        Self::instance().limit_kbps()
    }

    /// Set global cap in KB/s (`<= 0` = unlimited). Wakes all waiting workers immediately.
    pub fn set_limit_kbps(kbps: i32) {
        Self::instance().set_limit_kbps(kbps);
    }

    pub fn generation() -> u64 {
        Self::instance().generation()
    }

    pub fn subscribe_generation() -> watch::Receiver<u64> {
        Self::instance().subscribe_generation()
    }

    pub fn reserve(bytes: usize) -> Option<Reservation> {
        Self::instance().reserve(bytes)
    }

    pub fn refund_bytes(bytes: usize, generation: u64) {
        Self::instance().refund_bytes(bytes, generation);
    }

    /// Throttle using `watch::Receiver<bool>`.
    pub async fn throttle(bytes: usize, cancel: &watch::Receiver<bool>) -> Result<(), Cancelled> {
        Self::instance().throttle_watch(bytes, cancel).await
    }

    /// Throttle using `tokio_util::sync::CancellationToken`.
    pub async fn throttle_token(
        bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        Self::instance().throttle(bytes, cancel).await
    }

    /// Sliced throttle using `CancellationToken`.
    pub async fn throttle_some(
        requested: usize,
        cancel: &CancellationToken,
    ) -> Result<usize, Cancelled> {
        Self::instance().throttle_some(requested, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn raising_limit_mid_transfer_takes_effect_immediately() {
        let (_tx, rx) = watch::channel(false);
        GlobalSpeedLimiter::set_limit_kbps(64);
        let worker_rx = rx.clone();
        let start = Instant::now();
        let worker = tokio::spawn(async move {
            GlobalSpeedLimiter::throttle(256 * 1024, &worker_rx)
                .await
                .unwrap();
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        GlobalSpeedLimiter::set_limit_kbps(0);
        worker.await.unwrap();
        let elapsed = start.elapsed();
        GlobalSpeedLimiter::set_limit_kbps(0);
        assert!(
            elapsed < Duration::from_millis(500),
            "limit raise must wake immediately: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn cancelled_transfer_returns_err_and_refunds() {
        let lim = TokenBucketLimiter::new(64);
        let (tx, rx) = watch::channel(false);
        tx.send(true).unwrap();
        let start = Instant::now();
        let res = lim.throttle_watch(256 * 1024, &rx).await;
        let elapsed = start.elapsed();
        assert_eq!(res, Err(Cancelled));
        assert!(elapsed < Duration::from_millis(200));

        // Ensure cancelling a waiting reservation refunds its TAT so a subsequent waiter
        // does not inherit stale debt.
        let tok = CancellationToken::new();
        let tok_c = tok.clone();
        let lim = Arc::new(TokenBucketLimiter::new(100)); // ~100 KB/s
        // Drain burst first with a small reserve.
        let _ = lim.reserve(25 * 1024);
        let lim_w = lim.clone();
        let waiter = tokio::spawn(async move { lim_w.throttle(64 * 1024, &tok_c).await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        tok.cancel();
        assert_eq!(waiter.await.unwrap(), Err(Cancelled));

        let t0 = Instant::now();
        let fresh = lim.throttle_some(4 * 1024, &CancellationToken::new()).await;
        assert!(fresh.is_ok());
        assert!(
            t0.elapsed() < Duration::from_millis(300),
            "refunded reservation should not stall next caller: {:?}",
            t0.elapsed()
        );
    }
}
