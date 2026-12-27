//! `DownloadManager` — queue unduhan dengan concurrency cap, priority scheduling,
//! `.hfpart` lifecycle, per-item/per-host limiter, host rules, post-download automation,
//! dan shutdown deterministik berbasis `CancellationToken`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::engine::runner::{DownloadRunner, RunnerOptions};
use crate::format;
use crate::host_rules;
use crate::integrity::HashExpectation;
use crate::limiter::{GlobalSpeedLimiter, HostSpeedLimiterRegistry, TokenBucketLimiter};
use crate::models::{post_action, status, AppConfig, DownloadItem};
use crate::network;
use crate::postprocess;
use crate::resolvers;
use crate::storage::StorageManager;

/// Payload capture dari bridge/native host (paritas `CapturePayload` C#).
#[derive(Clone, Debug, Default)]
pub struct CaptureRequest {
    pub url: String,
    pub file_name: Option<String>,
    pub referer: Option<String>,
    pub cookies: Option<String>,
    pub user_agent: Option<String>,
    pub hash: Option<String>,
    pub headers: Vec<(String, String)>,
    pub file_size: i64,
    pub priority: i32,
    pub speed_limit_kbps: i32,
    pub source_share_url: Option<String>,
    pub share_item_name: Option<String>,
}

/// State bersama antara `DownloadManager` dan task runner.
struct ManagerInner {
    config: Mutex<AppConfig>,
    queue: Mutex<Vec<DownloadItem>>,
    controls: Mutex<HashMap<String, CancellationToken>>,
    tasks: Mutex<HashMap<String, JoinHandle<()>>>,
    queue_paused: AtomicBool,
    shutdown_token: CancellationToken,
    events_tx: broadcast::Sender<()>,
    capture_prompt_bounded: Mutex<Option<mpsc::Sender<CaptureRequest>>>,
    capture_prompt_unbounded: Mutex<Option<mpsc::UnboundedSender<CaptureRequest>>>,
    ask_before_capture: AtomicBool,
    host_limiters: Arc<HostSpeedLimiterRegistry>,
    item_limiters: Mutex<HashMap<String, Arc<TokenBucketLimiter>>>,
    live_connections: Mutex<HashMap<String, Arc<AtomicUsize>>>,
    stopped_watches: Mutex<HashMap<String, watch::Sender<bool>>>,
    post_queue_tx: Mutex<Option<mpsc::Sender<String>>>,
    gofile_api_base: Mutex<String>,
    sentinel: Arc<()>,
}

/// Pengelola queue unduhan — satu-satunya tempat aksi dan penjadwalan diputuskan.
pub struct DownloadManager {
    base_dir: PathBuf,
    storage: StorageManager,
    inner: Arc<ManagerInner>,
}

impl DownloadManager {
    /// Bangun manager: muat `downloads.json` dari `base_dir` dan siap menerima item.
    pub fn new(config: AppConfig, base_dir: PathBuf) -> Self {
        let storage = StorageManager::with_base(&base_dir);
        let queue = storage.load_downloads();
        let ask = config.ask_before_capture;
        let (events_tx, _) = broadcast::channel(64);
        Self {
            base_dir,
            storage,
            inner: Arc::new(ManagerInner {
                config: Mutex::new(config),
                queue: Mutex::new(queue),
                controls: Mutex::new(HashMap::new()),
                tasks: Mutex::new(HashMap::new()),
                queue_paused: AtomicBool::new(false),
                shutdown_token: CancellationToken::new(),
                events_tx,
                capture_prompt_bounded: Mutex::new(None),
                capture_prompt_unbounded: Mutex::new(None),
                ask_before_capture: AtomicBool::new(ask),
                host_limiters: Arc::new(HostSpeedLimiterRegistry::default()),
                item_limiters: Mutex::new(HashMap::new()),
                live_connections: Mutex::new(HashMap::new()),
                stopped_watches: Mutex::new(HashMap::new()),
                post_queue_tx: Mutex::new(None),
                gofile_api_base: Mutex::new(resolvers::DEFAULT_GOFILE_API_BASE.to_string()),
                sentinel: Arc::new(()),
            }),
        }
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    pub fn config_snapshot(&self) -> AppConfig {
        self.inner.config.lock().unwrap().clone()
    }

    pub fn update_config(&self, new_cfg: AppConfig) {
        let (old_limit, old_sched_enabled, old_sched_limit) = {
            let mut g = self.inner.config.lock().unwrap();
            let prev = (
                g.speed_limit_kbps,
                g.schedule_enabled,
                g.schedule_speed_limit_kbps,
            );
            *g = new_cfg.clone();
            prev
        };
        self.inner
            .ask_before_capture
            .store(new_cfg.ask_before_capture, Ordering::Release);
        // Sync per-host limiters immediately so edited or deleted host rules never stay stale.
        self.inner.host_limiters.sync_rules(&new_cfg.host_rules);
        let sched_changed = old_sched_enabled != new_cfg.schedule_enabled
            || old_sched_limit != new_cfg.schedule_speed_limit_kbps
            || new_cfg.schedule_enabled;
        if old_limit != new_cfg.speed_limit_kbps || sched_changed {
            let hour = chrono::Timelike::hour(&chrono::Local::now()) as u8;
            let eff_limit = crate::scheduler::DownloadSchedule::from_config(&new_cfg)
                .effective_speed_limit_kbps(new_cfg.speed_limit_kbps, hour);
            GlobalSpeedLimiter::set_limit_kbps(eff_limit);
        }
        pump_queue(&self.inner, &self.storage, &self.base_dir);
        let _ = self.inner.events_tx.send(());
    }

    pub fn set_gofile_api_base(&self, api_base: impl Into<String>) {
        *self.inner.gofile_api_base.lock().unwrap() = api_base.into();
    }

    pub fn set_max_concurrent(&self, n: i32) {
        {
            let mut cfg = self.inner.config.lock().unwrap();
            cfg.max_concurrent_downloads = n.clamp(1, 16);
        }
        pump_queue(&self.inner, &self.storage, &self.base_dir);
        let _ = self.inner.events_tx.send(());
    }

    pub fn set_post_queue_notifier(&self, tx: mpsc::Sender<String>) {
        *self.inner.post_queue_tx.lock().unwrap() = Some(tx);
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<()> {
        self.inner.events_tx.subscribe()
    }

    pub fn active_task_count(&self) -> usize {
        self.inner.tasks.lock().unwrap().len()
    }

    pub fn weak_sentinel(&self) -> Weak<()> {
        Arc::downgrade(&self.inner.sentinel)
    }

    pub fn is_queue_paused(&self) -> bool {
        self.inner.queue_paused.load(Ordering::Acquire)
    }

    pub fn pause_queue(&self) {
        self.inner.queue_paused.store(true, Ordering::Release);
        let _ = self.pause_all();
        let _ = self.inner.events_tx.send(());
    }

    pub fn resume_queue(&self) {
        self.inner.queue_paused.store(false, Ordering::Release);
        {
            let mut q = self.inner.queue.lock().unwrap();
            for item in q.iter_mut() {
                if item.status == status::PAUSED {
                    item.status = status::QUEUED.to_string();
                }
            }
        }
        self.save_queue();
        pump_queue(&self.inner, &self.storage, &self.base_dir);
        let _ = self.inner.events_tx.send(());
    }

    pub fn start_queue(&self) {
        self.resume_queue();
    }

    /// Pasang penerima konfirmasi capture (bounded channel — dipakai GUI).
    pub fn set_capture_prompt_bounded(
        &self,
        tx: mpsc::Sender<CaptureRequest>,
        ask_before_capture: bool,
    ) {
        self.inner
            .ask_before_capture
            .store(ask_before_capture, Ordering::Release);
        *self.inner.capture_prompt_bounded.lock().unwrap() = Some(tx);
    }

    /// Pasang penerima konfirmasi capture (kompatibel test lama).
    pub fn set_capture_prompt(
        &self,
        tx: mpsc::UnboundedSender<CaptureRequest>,
        ask_before_capture: bool,
    ) {
        self.inner
            .ask_before_capture
            .store(ask_before_capture, Ordering::Release);
        *self.inner.capture_prompt_unbounded.lock().unwrap() = Some(tx);
    }

    /// Aktif/nonaktifkan popup konfirmasi sebelum browser capture dimulai.
    pub fn set_ask_before_capture(&self, enabled: bool) {
        self.inner
            .ask_before_capture
            .store(enabled, Ordering::Release);
        self.inner.config.lock().unwrap().ask_before_capture = enabled;
    }

    /// Snapshot queue saat ini (clone). Item yang `delete`-d hilang dari sini.
    pub fn items(&self) -> Vec<DownloadItem> {
        self.inner.queue.lock().unwrap().clone()
    }

    /// Tambah unduhan dari URL telanjang. `Err` bila url kosong atau host dikecualikan.
    pub fn add_url(&self, url: &str, hash: Option<String>) -> Result<String, String> {
        self.enqueue(CaptureRequest {
            url: url.to_string(),
            hash,
            ..Default::default()
        })
    }

    /// Tambah unduhan dengan opsi folder tujuan, jumlah koneksi, dan `start_now`.
    pub fn enqueue_configured(
        &self,
        req: CaptureRequest,
        save_dir: Option<PathBuf>,
        connections: Option<i32>,
        start_now: bool,
    ) -> Result<String, String> {
        let priority = req.priority;
        let speed = req.speed_limit_kbps;
        self.enqueue_with(req, save_dir, connections, priority, speed, start_now)
    }

    /// Tambah unduhan lengkap dengan priority dan batas kecepatan per item.
    pub fn enqueue_with_options(
        &self,
        req: CaptureRequest,
        save_dir: Option<PathBuf>,
        connections: Option<i32>,
        priority: i32,
        speed_limit_kbps: i32,
        start_now: bool,
    ) -> Result<String, String> {
        self.enqueue_with(req, save_dir, connections, priority, speed_limit_kbps, start_now)
    }

    /// Antrekan banyak item sekaligus (maks 500 URL). Mengembalikan `(ids, errors)`.
    pub fn enqueue_batch(
        &self,
        reqs: Vec<CaptureRequest>,
        save_dir: Option<PathBuf>,
        connections: Option<i32>,
        start_now: bool,
    ) -> (Vec<String>, Vec<String>) {
        let mut ids = Vec::new();
        let mut errs = Vec::new();
        for req in reqs.into_iter().take(crate::batch::MAX_BATCH_URLS) {
            let p = req.priority;
            let s = req.speed_limit_kbps;
            match self.enqueue_with(req, save_dir.clone(), connections, p, s, start_now) {
                Ok(id) => ids.push(id),
                Err(e) => errs.push(e),
            }
        }
        (ids, errs)
    }

    /// Tambah unduhan dari payload capture (nama file/header/referer/cookie/user-agent).
    pub fn capture(&self, req: CaptureRequest) -> Result<String, String> {
        let clean_url = req.url.trim();
        if clean_url.is_empty() {
            return Err("Missing url".to_string());
        }
        let excluded = self.inner.config.lock().unwrap().excluded_hosts.clone();
        if AppConfig::is_excluded_host(clean_url, excluded.as_deref()) {
            return Err("Excluded host (in-browser service worker/SPA)".to_string());
        }
        if self.inner.ask_before_capture.load(Ordering::Acquire) {
            if let Some(tx) = self.inner.capture_prompt_bounded.lock().unwrap().clone() {
                if tx.try_send(req.clone()).is_ok() {
                    return Ok("pending-confirmation".to_string());
                }
            }
            if let Some(tx) = self.inner.capture_prompt_unbounded.lock().unwrap().clone() {
                if tx.send(req.clone()).is_ok() {
                    return Ok("pending-confirmation".to_string());
                }
            }
        }
        self.enqueue(req)
    }

    /// Ganti URL/Referer/Cookies item Paused/Error tanpa kehilangan byte/segmen terunduh.
    pub fn refresh_item_url(
        &self,
        id: &str,
        new_url: &str,
        new_referer: Option<&str>,
        new_cookies: Option<&str>,
        auto_resume: bool,
    ) -> Result<(), String> {
        let clean = new_url.trim();
        if clean.is_empty() {
            return Err("New URL cannot be empty".to_string());
        }
        let updated_item = {
            let mut q = self.inner.queue.lock().unwrap();
            let Some(item) = q.iter_mut().find(|i| i.id == id) else {
                return Err("Download item not found".to_string());
            };
            if item.status == status::COMPLETED || item.status == status::VERIFYING {
                return Err("Cannot refresh URL of a completed or verifying download".to_string());
            }
            if item.status == status::DOWNLOADING || item.status == status::CONNECTING {
                return Err("Pause the download before refreshing its address".to_string());
            }
            item.url = clean.to_string();
            item.etag = None;
            item.last_modified = None;
            item.error_message = None;
            if let Some(r) = new_referer.map(str::trim).filter(|s| !s.is_empty()) {
                item.set_header("Referer", r);
            }
            if let Some(c) = new_cookies.map(str::trim).filter(|s| !s.is_empty()) {
                item.set_header("Cookie", c);
            }
            item.clone()
        };
        self.storage.save_item_meta(&updated_item);
        self.save_queue();
        let _ = self.inner.events_tx.send(());
        if auto_resume {
            self.resume_item(id);
        }
        Ok(())
    }

    pub fn set_item_priority(&self, id: &str, priority: i32) -> bool {
        let ok = {
            let mut q = self.inner.queue.lock().unwrap();
            if let Some(item) = q.iter_mut().find(|i| i.id == id) {
                item.priority = priority;
                true
            } else {
                false
            }
        };
        if ok {
            self.save_queue();
            pump_queue(&self.inner, &self.storage, &self.base_dir);
            let _ = self.inner.events_tx.send(());
        }
        ok
    }

    pub fn set_item_speed_limit(&self, id: &str, kbps: i32) -> bool {
        let stored = kbps.max(0);
        let ok = {
            let mut q = self.inner.queue.lock().unwrap();
            if let Some(item) = q.iter_mut().find(|i| i.id == id) {
                item.speed_limit_kbps = stored;
                true
            } else {
                false
            }
        };
        if ok {
            if let Some(lim) = self.inner.item_limiters.lock().unwrap().get(id) {
                lim.set_limit_kbps(stored);
            }
            self.save_queue();
            let _ = self.inner.events_tx.send(());
        }
        ok
    }

    /// Update an item's connection target immediately (live worker scaling when running).
    pub fn set_item_connections(&self, id: &str, connections: i32) -> bool {
        let clamped = connections.clamp(1, 32);
        let ok = {
            let mut q = self.inner.queue.lock().unwrap();
            if let Some(item) = q.iter_mut().find(|i| i.id == id) {
                item.max_connections = clamped;
                true
            } else {
                false
            }
        };
        if ok {
            if let Some(target) = self.inner.live_connections.lock().unwrap().get(id) {
                target.store(clamped as usize, Ordering::SeqCst);
            }
            self.save_queue();
            let _ = self.inner.events_tx.send(());
        }
        ok
    }

    /// Wait until item `id`'s runner has fully stopped without holding any mutex across `.await`.
    /// Returns `true` immediately if no runner is active for `id`, or `false` on timeout.
    pub async fn wait_until_stopped(&self, id: &str, timeout: Duration) -> bool {
        let rx = {
            let map = self.inner.stopped_watches.lock().unwrap();
            map.get(id).map(|tx| tx.subscribe())
        };
        let Some(mut rx) = rx else {
            return true;
        };
        if *rx.borrow() {
            return true;
        }
        tokio::time::timeout(timeout, async move {
            loop {
                if *rx.borrow() {
                    return true;
                }
                if rx.changed().await.is_err() {
                    return true;
                }
            }
        })
        .await
        .unwrap_or(false)
    }

    pub fn set_item_expected_hash(&self, id: &str, hash: Option<&str>) -> bool {
        let ok = {
            let mut q = self.inner.queue.lock().unwrap();
            if let Some(item) = q.iter_mut().find(|i| i.id == id) {
                match hash.map(str::trim).filter(|s| !s.is_empty()) {
                    Some(raw) => {
                        if let Some(parsed) = HashExpectation::parse(raw, "user") {
                            item.expected_hash = Some(parsed.to_storage_string());
                            item.expected_hash_source = Some("user".to_string());
                        } else {
                            item.expected_hash = Some(raw.to_string());
                            item.expected_hash_source = Some("user".to_string());
                        }
                    }
                    None => {
                        item.expected_hash = None;
                        item.expected_hash_source = None;
                    }
                }
                true
            } else {
                false
            }
        };
        if ok {
            self.save_queue();
            let _ = self.inner.events_tx.send(());
        }
        ok
    }

    /// Jalankan satu aksi remote.
    pub fn action(&self, id: &str, action: &str) -> bool {
        if let Some(rest) = action.strip_prefix("limit_mbps:") {
            if let Ok(kbps) = format::parse_speed_limit_mbps_to_kbps(rest.trim()) {
                GlobalSpeedLimiter::set_limit_kbps(kbps);
                let cfg_snap = {
                    let mut g = self.inner.config.lock().unwrap();
                    g.speed_limit_kbps = kbps;
                    g.clone()
                };
                self.storage.save_config(&cfg_snap);
                let _ = self.inner.events_tx.send(());
                return true;
            }
            return false;
        }
        if let Some(rest) = action.strip_prefix("limit:") {
            if let Ok(kbps) = rest.trim().parse::<i32>() {
                let clamped = kbps.clamp(0, 1_000_000);
                GlobalSpeedLimiter::set_limit_kbps(clamped);
                let cfg_snap = {
                    let mut g = self.inner.config.lock().unwrap();
                    g.speed_limit_kbps = clamped;
                    g.clone()
                };
                self.storage.save_config(&cfg_snap);
                let _ = self.inner.events_tx.send(());
                return true;
            }
            return false;
        }
        if let Some(theme) = action.strip_prefix("theme:") {
            let clean = if theme.trim().eq_ignore_ascii_case("Light") {
                "Light"
            } else {
                "Dark"
            };
            let cfg_snap = {
                let mut g = self.inner.config.lock().unwrap();
                g.theme_mode = clean.to_string();
                g.clone()
            };
            self.storage.save_config(&cfg_snap);
            let _ = self.inner.events_tx.send(());
            return true;
        }
        if let Some(prio_s) = action.strip_prefix("priority:") {
            if let Ok(prio) = prio_s.trim().parse::<i32>() {
                return self.set_item_priority(id, prio);
            }
            return false;
        }

        match action {
            "pause" | "cancel" => self.pause_item(id),
            "resume" | "retry" => self.resume_item(id),
            "toggle" => {
                let is_active = {
                    let q = self.inner.queue.lock().unwrap();
                    q.iter().find(|i| i.id == id).is_some_and(|i| {
                        i.status == status::DOWNLOADING
                            || i.status == status::CONNECTING
                            || i.status == status::VERIFYING
                            || i.status == status::QUEUED
                    })
                };
                if is_active {
                    self.pause_item(id)
                } else {
                    self.resume_item(id)
                }
            }
            "delete" => self.delete_item(id),
            "delete_with_files" => self.delete_item_with_files(id, true),
            "clear" => self.clear_items(),
            "open" => self.open_item(id, false),
            "openfolder" => self.open_item(id, true),
            "startall" | "startqueue" | "resumequeue" => {
                self.resume_queue();
                true
            }
            "pauseall" => self.pause_all(),
            "pausequeue" => {
                self.pause_queue();
                true
            }
            _ => false,
        }
    }

    /// JSON yang dibaca dashboard/extension.
    pub fn status_payload(&self) -> serde_json::Value {
        let items = self.items();
        let cfg = self.config_snapshot();
        let active = items
            .iter()
            .filter(|i| {
                i.status == status::DOWNLOADING
                    || i.status == status::CONNECTING
                    || i.status == status::VERIFYING
            })
            .count();
        let total = items.len();
        let downloads: Vec<serde_json::Value> = items.iter().map(item_status_json).collect();
        serde_json::json!({
            "ok": true,
            "app": "Hyperfetch",
            "version": env!("CARGO_PKG_VERSION"),
            "port": cfg.server_port,
            "speedLimitKbps": GlobalSpeedLimiter::limit_kbps(),
            "speedLimitMbps": format::kbps_to_mbps(GlobalSpeedLimiter::limit_kbps()),
            "themeMode": cfg.theme_mode,
            "capturedExtensions": cfg.captured_extensions,
            "excludedHosts": cfg.excluded_hosts.unwrap_or_default(),
            "queuePaused": self.is_queue_paused(),
            "maxConcurrentDownloads": cfg.max_concurrent_downloads,
            "activeDownloads": active,
            "totalDownloads": total,
            "downloads": downloads,
        })
    }

    /// Resume items in `Error` state whose failure message indicates a network drop.
    pub fn resume_network_failed_items(&self) -> usize {
        let ids: Vec<String> = {
            let mut q = self.inner.queue.lock().unwrap();
            let mut ids = Vec::new();
            for item in q.iter_mut() {
                if item.status == status::ERROR {
                    if let Some(msg) = item.error_message.as_deref() {
                        if network::is_network_error_message(msg) {
                            item.status = status::QUEUED.to_string();
                            item.error_message = None;
                            ids.push(item.id.clone());
                        }
                    }
                }
            }
            ids
        };
        if !ids.is_empty() {
            self.save_queue();
            pump_queue(&self.inner, &self.storage, &self.base_dir);
            let _ = self.inner.events_tx.send(());
        }
        ids.len()
    }

    /// Hapus item dari queue (+ meta), dan opsional hapus file final + `.hfpart` di disk.
    pub fn delete_item_with_files(&self, id: &str, delete_files: bool) -> bool {
        let removed = {
            let mut q = self.inner.queue.lock().unwrap();
            q.iter().position(|i| i.id == id).map(|pos| q.remove(pos))
        };
        let Some(item) = removed else {
            return false;
        };
        self.signal_cancel(id);
        self.inner.controls.lock().unwrap().remove(id);
        self.inner.item_limiters.lock().unwrap().remove(id);
        let handle = self.inner.tasks.lock().unwrap().remove(id);
        self.storage.delete_item_meta(&item);
        self.save_queue();

        if delete_files && !item.save_path.is_empty() {
            let save_path = item.save_path.clone();
            let part_path = item.part_file_path();
            if tokio::runtime::Handle::try_current().is_ok() {
                tokio::spawn(async move {
                    if let Some(h) = handle {
                        let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
                    }
                    let _ = std::fs::remove_file(&save_path);
                    let _ = std::fs::remove_file(&part_path);
                });
            } else {
                let _ = std::fs::remove_file(&save_path);
                let _ = std::fs::remove_file(&part_path);
            }
        } else if let Some(h) = handle {
            if tokio::runtime::Handle::try_current().is_ok() {
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
                });
            }
        }

        pump_queue(&self.inner, &self.storage, &self.base_dir);
        let _ = self.inner.events_tx.send(());
        true
    }

    pub fn delete_items(&self, ids: &[String], delete_files: bool) -> usize {
        let mut count = 0;
        for id in ids {
            if self.delete_item_with_files(id, delete_files) {
                count += 1;
            }
        }
        count
    }

    /// Tunggu sampai tidak ada item berstatus aktif (`Downloading`/`Connecting`/`Verifying`/`Queued`).
    pub async fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let active = {
                let q = self.inner.queue.lock().unwrap();
                q.iter().any(|i| {
                    i.status == status::DOWNLOADING
                        || i.status == status::CONNECTING
                        || i.status == status::VERIFYING
                        || i.status == status::QUEUED
                })
            };
            if !active && self.inner.tasks.lock().unwrap().is_empty() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Batalkan semua task aktif dan tunggu seluruh worker berhenti cleanly (zero orphaned tasks).
    pub async fn shutdown(&self) {
        self.inner.shutdown_token.cancel();
        {
            let mut controls = self.inner.controls.lock().unwrap();
            for (_, tok) in controls.drain() {
                tok.cancel();
            }
        }
        let handles: Vec<JoinHandle<()>> = {
            let mut tasks = self.inner.tasks.lock().unwrap();
            tasks.drain().map(|(_, h)| h).collect()
        };
        for h in handles {
            let _ = tokio::time::timeout(Duration::from_secs(3), h).await;
        }
        self.inner.item_limiters.lock().unwrap().clear();
    }

    // -----------------------------------------------------------------------
    // Internals
    // -----------------------------------------------------------------------

    fn enqueue(&self, req: CaptureRequest) -> Result<String, String> {
        let p = req.priority;
        let s = req.speed_limit_kbps;
        self.enqueue_with(req, None, None, p, s, true)
    }

    fn enqueue_with(
        &self,
        req: CaptureRequest,
        save_dir: Option<PathBuf>,
        connections: Option<i32>,
        priority: i32,
        speed_limit_kbps: i32,
        start_now: bool,
    ) -> Result<String, String> {
        let clean_url = req.url.trim();
        if clean_url.is_empty() {
            return Err("Missing url".to_string());
        }
        let cfg = self.config_snapshot();
        if AppConfig::is_excluded_host(clean_url, cfg.excluded_hosts.as_deref()) {
            return Err("Excluded host (in-browser service worker/SPA)".to_string());
        }

        let mut item = DownloadItem::new(clean_url);
        let policy = host_rules::resolve_host_policy(clean_url, &cfg.host_rules);
        item.max_connections = connections
            .or(policy.max_connections)
            .unwrap_or(cfg.default_connections)
            .clamp(1, 32);
        item.total_bytes = if req.file_size > 0 { req.file_size } else { 0 };
        item.priority = priority;
        item.speed_limit_kbps = speed_limit_kbps.max(0);
        item.use_temp_part_file = cfg.use_temp_part_file;
        item.source_share_url = req.source_share_url.clone();
        item.share_item_name = req.share_item_name.clone();

        let explicit = req
            .file_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut file_name = match explicit {
            Some(name) => format::sanitize_file_name(name),
            None => match Url::parse(clean_url) {
                Ok(u) => format::extract_file_name_from_uri(&u),
                Err(_) => "download.bin".to_string(),
            },
        };
        if file_name.trim().is_empty() {
            file_name = "download.bin".to_string();
        }

        let category = format::category_of(&file_name).to_string();
        let cat_folder = if let Some(custom) = save_dir.filter(|p| !p.as_os_str().is_empty()) {
            custom
        } else {
            let base = if cfg.base_download_dir.trim().is_empty() {
                self.base_dir.clone()
            } else {
                PathBuf::from(cfg.base_download_dir.trim())
            };
            base.join(&category)
        };
        let _ = std::fs::create_dir_all(&cat_folder);
        let candidate = cat_folder.join(&file_name);
        let reserved: Vec<PathBuf> = {
            let q = self.inner.queue.lock().unwrap();
            q.iter()
                .filter(|it| !it.save_path.is_empty())
                .map(|it| PathBuf::from(&it.save_path))
                .collect()
        };
        let chosen =
            format::ensure_unique_download_path(&candidate, Some(Path::new("")), &reserved);
        if let Some(name) = chosen.file_name().and_then(|s| s.to_str()) {
            file_name = name.to_string();
        }

        item.file_name = file_name;
        item.category = category;
        item.save_path = chosen.to_string_lossy().into_owned();
        apply_headers(&mut item, &req);
        if let Some(auth) = policy.auth_header {
            if item.header("Authorization").is_none() {
                item.set_header("Authorization", &auth);
            }
        }

        if let Some(hash) = req.hash.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(expected) = HashExpectation::parse(hash, "user") {
                item.expected_hash = Some(expected.to_storage_string());
                item.expected_hash_source = Some("user".to_string());
            } else {
                item.expected_hash = Some(hash.to_string());
                item.expected_hash_source = Some("user".to_string());
            }
        }

        item.status = if start_now {
            status::QUEUED.to_string()
        } else {
            status::PAUSED.to_string()
        };
        {
            let mut q = self.inner.queue.lock().unwrap();
            q.insert(0, item.clone());
        }
        self.storage.save_item_meta(&item);
        self.save_queue();

        if start_now {
            pump_queue(&self.inner, &self.storage, &self.base_dir);
        }
        let _ = self.inner.events_tx.send(());
        Ok(item.id)
    }

    fn save_queue(&self) {
        let snapshot = self.inner.queue.lock().unwrap().clone();
        self.storage.save_downloads(&snapshot);
    }

    /// `pause`/`cancel`: setel `Paused` (kecuali sudah `Completed`) dan picu cancel runner.
    fn pause_item(&self, id: &str) -> bool {
        let found = {
            let mut q = self.inner.queue.lock().unwrap();
            match q.iter_mut().find(|i| i.id == id) {
                Some(item) => {
                    if item.status != status::COMPLETED && item.status != status::VERIFYING {
                        item.status = status::PAUSED.to_string();
                        item.speed_bps = 0.0;
                        for seg in &mut item.segments {
                            if seg.status == status::RECEIVING || seg.status == status::CONNECTING {
                                seg.status = status::PAUSED.to_string();
                            }
                            seg.speed_bps = 0.0;
                        }
                    }
                    true
                }
                None => false,
            }
        };
        if !found {
            return false;
        }
        self.signal_cancel(id);
        self.save_queue();
        let _ = self.inner.events_tx.send(());
        true
    }

    /// `resume`/`retry`: menunggu runner lama berhenti (bila ada), lalu antrekan ulang ke scheduler.
    fn resume_item(&self, id: &str) -> bool {
        let can_start = {
            let mut q = self.inner.queue.lock().unwrap();
            match q.iter_mut().find(|i| i.id == id) {
                Some(item)
                    if item.status != status::COMPLETED && item.status != status::VERIFYING =>
                {
                    item.status = status::QUEUED.to_string();
                    item.error_message = None;
                    true
                }
                _ => false,
            }
        };
        if !can_start {
            return false;
        }
        self.save_queue();

        let previous = self.inner.tasks.lock().unwrap().remove(id);
        if previous.is_none() {
            pump_queue(&self.inner, &self.storage, &self.base_dir);
            let _ = self.inner.events_tx.send(());
            return true;
        }

        let inner = self.inner.clone();
        let storage = self.storage.clone();
        let dir = self.base_dir.clone();
        tokio::spawn(async move {
            if let Some(handle) = previous {
                let _ = handle.await;
            }
            pump_queue(&inner, &storage, &dir);
            let _ = inner.events_tx.send(());
        });
        true
    }

    /// `delete`: buang entri dari queue + meta; FILE tidak dihapus.
    fn delete_item(&self, id: &str) -> bool {
        self.delete_item_with_files(id, false)
    }

    /// `clear`: buang SELURUH entri dari queue + meta; FILE tidak dihapus.
    fn clear_items(&self) -> bool {
        let removed: Vec<DownloadItem> = {
            let mut q = self.inner.queue.lock().unwrap();
            std::mem::take(&mut *q)
        };
        {
            let mut controls = self.inner.controls.lock().unwrap();
            for (_, tok) in controls.drain() {
                tok.cancel();
            }
        }
        let handles: Vec<JoinHandle<()>> = self
            .inner
            .tasks
            .lock()
            .unwrap()
            .drain()
            .map(|(_, h)| h)
            .collect();
        self.inner.item_limiters.lock().unwrap().clear();
        for item in &removed {
            self.storage.delete_item_meta(item);
        }
        self.save_queue();
        if !handles.is_empty() && tokio::runtime::Handle::try_current().is_ok() {
            tokio::spawn(async move {
                for h in handles {
                    let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
                }
            });
        }
        let _ = self.inner.events_tx.send(());
        true
    }

    /// `open`/`openfolder`: buka file/folder lewat shell OS.
    fn open_item(&self, id: &str, folder: bool) -> bool {
        let target = {
            let q = self.inner.queue.lock().unwrap();
            q.iter().find(|i| i.id == id).map(|i| i.save_path.clone())
        };
        let Some(save_path) = target else {
            return false;
        };
        open_native(&save_path, folder);
        true
    }

    /// `pauseall`: pause semua item yang sedang aktif/queued.
    fn pause_all(&self) -> bool {
        let ids: Vec<String> = {
            let q = self.inner.queue.lock().unwrap();
            q.iter()
                .filter(|i| {
                    i.status == status::DOWNLOADING
                        || i.status == status::CONNECTING
                        || i.status == status::VERIFYING
                        || i.status == status::QUEUED
                })
                .map(|i| i.id.clone())
                .collect()
        };
        for id in ids {
            self.pause_item(&id);
        }
        true
    }

    fn signal_cancel(&self, id: &str) {
        if let Some(tok) = self.inner.controls.lock().unwrap().get(id) {
            tok.cancel();
        }
    }
}

/// Jadwalkan item berstatus `Queued` berdasarkan `priority` (tertinggi dulu; seri -> terlama)
/// sampai `controls.len() == max_concurrent_downloads`.
fn pump_queue(inner: &Arc<ManagerInner>, storage: &StorageManager, base_dir: &Path) {
    if inner.shutdown_token.is_cancelled() || inner.queue_paused.load(Ordering::Acquire) {
        return;
    }

    let cfg = inner.config.lock().unwrap().clone();
    let max_concurrent = cfg.max_concurrent_downloads.clamp(1, 16) as usize;

    let to_start: Vec<DownloadItem> = {
        let mut q = inner.queue.lock().unwrap();
        let controls = inner.controls.lock().unwrap();
        let active_slots = controls.len();
        if active_slots >= max_concurrent {
            return;
        }
        let avail = max_concurrent - active_slots;

        // Pilih item `Queued` yang belum memiliki active control token.
        let mut candidates: Vec<usize> = q
            .iter()
            .enumerate()
            .filter(|(_, it)| it.status == status::QUEUED && !controls.contains_key(&it.id))
            .map(|(idx, _)| idx)
            .collect();

        // Priority lebih tinggi lebih dulu; pada priority sama, item yang lebih dulu
        // ditambahkan (indeks lebih besar karena `insert(0, ...)`) didahulukan.
        candidates.sort_by(|&a, &b| {
            q[b].priority
                .cmp(&q[a].priority)
                .then_with(|| b.cmp(&a))
        });

        let mut picked = Vec::new();
        for idx in candidates.into_iter().take(avail) {
            q[idx].status = status::CONNECTING.to_string();
            picked.push(q[idx].clone());
        }
        picked
    };

    for item in to_start {
        spawn_download(inner.clone(), storage.clone(), base_dir.to_path_buf(), item);
    }
}

const PROGRESS_PERSIST_INTERVAL: Duration = Duration::from_secs(3);

fn update_queue_in_memory(
    inner: &ManagerInner,
    item: &DownloadItem,
) -> Option<(bool, Vec<DownloadItem>)> {
    let mut q = inner.queue.lock().unwrap();
    let controls = inner.controls.lock().unwrap();
    let slot = q.iter_mut().find(|i| i.id == item.id)?;
    let mut next = item.clone();

    let is_cancelled = controls.get(&item.id).is_some_and(|t| t.is_cancelled());
    let running_snapshot = matches!(
        next.status.as_str(),
        status::DOWNLOADING | status::CONNECTING
    );

    if is_cancelled && running_snapshot {
        next.status = slot.status.clone();
    } else if slot.status == status::QUEUED && next.status == status::PAUSED {
        next.status = status::QUEUED.to_string();
    } else if slot.status == status::PAUSED && running_snapshot {
        next.status = status::PAUSED.to_string();
    }

    // Pertahankan suntingan user terhadap priority / speed limit per item bila belum disinkronkan runner.
    next.priority = slot.priority;
    next.speed_limit_kbps = slot.speed_limit_kbps;
    next.max_connections = slot.max_connections;

    let status_changed = slot.status != next.status;
    *slot = next;
    Some((status_changed, q.clone()))
}

fn store_item(inner: &ManagerInner, storage: &StorageManager, item: &DownloadItem) {
    if let Some((_, snapshot)) = update_queue_in_memory(inner, item) {
        storage.save_downloads(&snapshot);
    }
}

fn build_runner_options(inner: &ManagerInner, item: &DownloadItem, cfg: &AppConfig) -> RunnerOptions {
    let policy = host_rules::resolve_host_policy(&item.url, &cfg.host_rules);
    let proxy_url = policy.proxy_url.or_else(|| {
        cfg.proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });

    let item_limiter = if item.speed_limit_kbps > 0 {
        let mut map = inner.item_limiters.lock().unwrap();
        let lim = map
            .entry(item.id.clone())
            .or_insert_with(|| Arc::new(TokenBucketLimiter::new(item.speed_limit_kbps)))
            .clone();
        lim.set_limit_kbps(item.speed_limit_kbps);
        Some(lim)
    } else {
        None
    };

    let host_limiter = policy.speed_limit_kbps.map(|kbps| {
        let key = policy
            .matched_pattern
            .unwrap_or_else(|| {
                Url::parse(&item.url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .unwrap_or_default()
            });
        inner.host_limiters.limiter_for(&key, kbps)
    });

    let live_target_conns = {
        let mut map = inner.live_connections.lock().unwrap();
        let target = map
            .entry(item.id.clone())
            .or_insert_with(|| Arc::new(AtomicUsize::new(item.max_connections.clamp(1, 32) as usize)))
            .clone();
        target.store(item.max_connections.clamp(1, 32) as usize, Ordering::SeqCst);
        target
    };

    let gofile_api_base = inner.gofile_api_base.lock().unwrap().clone();
    RunnerOptions {
        proxy_url,
        use_system_proxy: cfg.use_system_proxy,
        item_limiter,
        host_limiter,
        live_target_conns: Some(live_target_conns),
        gofile_api_base,
        yt_dlp_fallback: cfg.yt_dlp_fallback,
    }
}

fn spawn_download(
    inner: Arc<ManagerInner>,
    storage: StorageManager,
    dir: PathBuf,
    item: DownloadItem,
) {
    let id = item.id.clone();
    let cfg = inner.config.lock().unwrap().clone();
    let opts = build_runner_options(&inner, &item, &cfg);

    // Bounded progress channel (kapasitas 64) untuk mencegah pertumbuhan memori tanpa batas.
    let (tx, mut rx) = mpsc::channel::<DownloadItem>(64);
    let child_token = inner.shutdown_token.child_token();
    let (stop_tx, _) = watch::channel(false);
    inner
        .controls
        .lock()
        .unwrap()
        .insert(id.clone(), child_token.clone());
    inner
        .stopped_watches
        .lock()
        .unwrap()
        .insert(id.clone(), stop_tx.clone());

    let consumer_inner = inner.clone();
    let consumer_storage = storage.clone();
    let consumer = tokio::spawn(async move {
        let mut last_persisted = std::time::Instant::now();
        while let Some(mut updated) = rx.recv().await {
            while let Ok(newer) = rx.try_recv() {
                updated = newer;
            }
            if let Some((status_changed, snapshot)) =
                update_queue_in_memory(&consumer_inner, &updated)
            {
                let _ = consumer_inner.events_tx.send(());
                if status_changed || last_persisted.elapsed() >= PROGRESS_PERSIST_INTERVAL {
                    let st = consumer_storage.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        st.save_downloads(&snapshot);
                    })
                    .await;
                    last_persisted = std::time::Instant::now();
                }
            }
        }
    });

    let runner = DownloadRunner::new_bounded(item, dir.clone(), tx, opts);
    let main_inner = inner.clone();
    let handle = tokio::spawn(async move {
        let mut final_item = runner.run_with_token(child_token.clone()).await;
        let _ = consumer.await;

        let post_cfg = main_inner.config.lock().unwrap().clone();
        if final_item.status == status::COMPLETED && !main_inner.shutdown_token.is_cancelled() {
            let path = PathBuf::from(&final_item.save_path);
            if post_cfg.auto_extract_archives {
                if let Err(e) =
                    postprocess::extract_archive_if_supported(&path, main_inner.shutdown_token.clone())
                        .await
                {
                    final_item.restart_reason = Some(format!("Auto-extract warning: {e}"));
                }
            }
            if post_cfg.scan_with_defender {
                if let Ok(postprocess::DefenderScanResult::ThreatDetected(info)) =
                    postprocess::scan_file_with_defender(&path, main_inner.shutdown_token.clone())
                        .await
                {
                    final_item.status = status::ERROR.into();
                    final_item.error_message = Some(format!("Defender detected threat: {info}"));
                }
            }
        }

        store_item(&main_inner, &storage, &final_item);
        main_inner.controls.lock().unwrap().remove(&final_item.id);
        main_inner.tasks.lock().unwrap().remove(&final_item.id);
        main_inner.live_connections.lock().unwrap().remove(&final_item.id);
        if final_item.status == status::COMPLETED {
            main_inner.item_limiters.lock().unwrap().remove(&final_item.id);
        }
        if let Some(stx) = main_inner
            .stopped_watches
            .lock()
            .unwrap()
            .remove(&final_item.id)
        {
            let _ = stx.send(true);
        }
        let _ = stop_tx.send(true);
        let _ = main_inner.events_tx.send(());

        pump_queue(&main_inner, &storage, &dir);

        if final_item.status == status::COMPLETED
            && !main_inner.shutdown_token.is_cancelled()
            && !post_cfg.post_queue_action.eq_ignore_ascii_case(post_action::NONE)
            && !post_cfg.post_queue_action.trim().is_empty()
        {
            let any_remaining = {
                let q = main_inner.queue.lock().unwrap();
                q.iter().any(|i| {
                    i.status == status::QUEUED
                        || i.status == status::CONNECTING
                        || i.status == status::DOWNLOADING
                        || i.status == status::VERIFYING
                })
            };
            if !any_remaining {
                if let Some(tx) = main_inner.post_queue_tx.lock().unwrap().clone() {
                    let _ = tx.try_send(post_cfg.post_queue_action);
                }
            }
        }
    });
    inner.tasks.lock().unwrap().insert(id, handle);
}

/// Pasang header capture: `referer`/`cookies`/`user_agent` lalu `headers`.
fn apply_headers(item: &mut DownloadItem, req: &CaptureRequest) {
    if let Some(v) = req.referer.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        item.set_header("Referer", v);
    }
    if let Some(v) = req.cookies.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        item.set_header("Cookie", v);
    }
    if let Some(v) = req
        .user_agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        item.set_header("User-Agent", v);
    }
    for (k, v) in &req.headers {
        if !k.trim().is_empty() && !v.trim().is_empty() {
            item.set_header(k.trim(), v.trim());
        }
    }
}

fn item_status_json(item: &DownloadItem) -> serde_json::Value {
    let mut value = serde_json::to_value(item).unwrap_or(serde_json::Value::Null);
    if let serde_json::Value::Object(map) = &mut value {
        for key in [
            "Sha256",
            "ExpectedHash",
            "RestartReason",
            "AdaptiveConnections",
            "ServerLocation",
            "ServerIp",
            "LatencyMs",
        ] {
            map.entry(key.to_string()).or_insert(serde_json::Value::Null);
        }
        map.insert(
            "ProgressPercent".to_string(),
            serde_json::json!(item.progress_percent()),
        );
    }
    value
}

pub fn open_command_args(target: &str, folder: bool) -> Vec<String> {
    let quoted = format!("\"{target}\"");
    if folder {
        vec![format!("/select,{quoted}")]
    } else {
        vec![
            "/C".to_string(),
            "start".to_string(),
            "\"\"".to_string(),
            quoted,
        ]
    }
}

#[cfg(windows)]
fn open_native(save_path: &str, folder: bool) {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    let trimmed = save_path.trim();
    if trimmed.is_empty() {
        return;
    }
    let mut command = if folder {
        Command::new("explorer.exe")
    } else {
        if !Path::new(trimmed).exists() {
            return;
        }
        Command::new("cmd")
    };
    for arg in open_command_args(trimmed, folder) {
        command.raw_arg(arg);
    }
    let _ = command.spawn();
}

pub fn open_in_file_manager(target: &Path) {
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    {
        let _ = Command::new("explorer.exe").arg(target).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("xdg-open")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

/// Buka URL HTTP/HTTPS eksternal di peramban default hanya bila skemanya valid (`http`/`https`).
pub fn open_external_url(raw_url: &str) {
    use std::process::{Command, Stdio};
    let trimmed = raw_url.trim();
    let Ok(parsed) = Url::parse(trimmed) else {
        return;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return;
    }
    let clean = parsed.as_str();
    #[cfg(windows)]
    {
        let _ = Command::new("rundll32.exe")
            .arg("url.dll,FileProtocolHandler")
            .arg(clean)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("xdg-open")
            .arg(clean)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

#[cfg(not(windows))]
fn open_native(save_path: &str, folder: bool) {
    use std::process::{Command, Stdio};
    let trimmed = save_path.trim();
    if trimmed.is_empty() {
        return;
    }
    let path = Path::new(trimmed);
    let target = if folder {
        if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        }
    } else {
        path
    };
    if !target.exists() {
        return;
    }
    let _ = Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}
