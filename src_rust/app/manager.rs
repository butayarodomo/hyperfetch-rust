//! `DownloadManager` — queue unduhan + aksi + spawn [`DownloadRunner`] per item.
//!
//! Port jalur queue/aksi C# `src/MainForm.cs`:
//! - `EnqueueCapturedDownload` (765-874): validasi url/host, turunkan `save_path`
//!   (`BaseDownloadDir` + kategori + nama file + unik), pasang header/hash, simpan lalu
//!   mulai runner.
//! - `HandleRemoteAction` (720-763): `pause`/`resume`/`delete` (+ aksi dashboard lain).
//! - `StartOrResumeItem` (876-916): spawn runner + tulis balik item akhir.
//! - payload status (`_getStatusPayload`, 639-653): `{ok, app, version, port,
//!   speedLimitKbps, downloads:[…]}` (JSON wire queue tetap PascalCase).
//!
//! KONTRAK: semua perubahan queue memanggil [`StorageManager::save_downloads`]; meta per
//! item ditulis runner; item `Completed` menghapus meta. `delete`/`clear` membuang entri
//! dari queue + meta TANPA menghapus file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use url::Url;

use crate::engine::runner::DownloadRunner;
use crate::format;
use crate::integrity::HashExpectation;
use crate::models::{status, AppConfig, DownloadItem};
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
}

/// State bersama antara `DownloadManager` dan task runner (`'static`, bisa di-clone ke task).
struct ManagerInner {
    queue: Mutex<Vec<DownloadItem>>,
    /// Kanal kontrol per item: kirim `true` -> runner membatalkan (pause/cancel/delete).
    controls: Mutex<HashMap<String, watch::Sender<bool>>>,
    /// Handle task runner per item; `resume` menunggu task lama benar-benar berhenti
    /// sebelum spawn ulang (dua runner pada `save_path` yang sama akan saling merusak).
    tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    /// Kanal konfirmasi opsional menuju UI: bila terpasang & `ask_before_capture` aktif,
    /// `capture()` mengirim permintaan ke dialog konfirmasi alih-alih langsung unduh diam-diam.
    capture_prompt: Mutex<Option<mpsc::UnboundedSender<CaptureRequest>>>,
    ask_before_capture: AtomicBool,
}

impl Default for ManagerInner {
    fn default() -> Self {
        Self {
            queue: Mutex::new(Vec::new()),
            controls: Mutex::new(HashMap::new()),
            tasks: Mutex::new(HashMap::new()),
            capture_prompt: Mutex::new(None),
            ask_before_capture: AtomicBool::new(false),
        }
    }
}

/// Pengelola queue unduhan — satu-satunya tempat aksi (`pause`/`resume`/`cancel`/…)
/// diputuskan.
pub struct DownloadManager {
    config: AppConfig,
    base_dir: PathBuf,
    storage: StorageManager,
    inner: Arc<ManagerInner>,
}

impl DownloadManager {
    /// Bangun manager: muat `downloads.json` dari `base_dir` dan siap menerima item.
    /// `config.speed_limit_kbps` hanya dibaca untuk payload status; penerapan batas laju
    /// global dilakukan pemanggil (binary Tahap B) supaya manager tidak bermutasi state
    /// engine global secara diam-diam.
    pub fn new(config: AppConfig, base_dir: PathBuf) -> Self {
        let storage = StorageManager::with_base(&base_dir);
        let queue = storage.load_downloads();
        let ask = config.ask_before_capture;
        Self {
            config,
            base_dir,
            storage,
            inner: Arc::new(ManagerInner {
                queue: Mutex::new(queue),
                controls: Mutex::new(HashMap::new()),
                tasks: Mutex::new(HashMap::new()),
                capture_prompt: Mutex::new(None),
                ask_before_capture: AtomicBool::new(ask),
            }),
        }
    }

    /// Pasang penerima konfirmasi capture GUI agar browser capture menampilkan popup "New Download".
    pub fn set_capture_prompt(
        &self,
        tx: mpsc::UnboundedSender<CaptureRequest>,
        ask_before_capture: bool,
    ) {
        self.inner
            .ask_before_capture
            .store(ask_before_capture, Ordering::Release);
        *self.inner.capture_prompt.lock().unwrap() = Some(tx);
    }

    /// Aktif/nonaktifkan popup konfirmasi sebelum browser capture dimulai.
    pub fn set_ask_before_capture(&self, enabled: bool) {
        self.inner
            .ask_before_capture
            .store(enabled, Ordering::Release);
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
        self.enqueue_with(req, save_dir, connections, start_now)
    }

    /// Tambah unduhan dari payload capture (nama file/header/referer/cookie/user-agent).
    /// `Err` bila url kosong atau host dikecualikan.
    pub fn capture(&self, req: CaptureRequest) -> Result<String, String> {
        let clean_url = req.url.trim();
        if clean_url.is_empty() {
            return Err("Missing url".to_string());
        }
        if AppConfig::is_excluded_host(clean_url, self.config.excluded_hosts.as_deref()) {
            return Err("Excluded host (in-browser service worker/SPA)".to_string());
        }
        if self.inner.ask_before_capture.load(Ordering::Acquire) {
            if let Some(tx) = self.inner.capture_prompt.lock().unwrap().clone() {
                if tx.send(req.clone()).is_ok() {
                    return Ok("pending-confirmation".to_string());
                }
            }
        }
        self.enqueue(req)
    }

    /// Jalankan satu aksi remote. `true` bila aksi dikenali (dan item ada bila relevan),
    /// `false` untuk aksi tak dikenal atau id yang tidak ada.
    pub fn action(&self, id: &str, action: &str) -> bool {
        match action {
            "pause" | "cancel" => self.pause_item(id),
            "resume" | "retry" => self.resume_item(id),
            "delete" => self.delete_item(id),
            "clear" => self.clear_items(),
            "open" => self.open_item(id, false),
            "openfolder" => self.open_item(id, true),
            "startall" => self.start_all(),
            "pauseall" => self.pause_all(),
            _ => false,
        }
    }

    /// JSON yang dibaca dashboard/extension: `{ok, app, version, port, speedLimitKbps,
    /// downloads:[…]}` (+ `themeMode`/`activeDownloads`/`totalDownloads` paritas C#).
    /// Setiap entri queue memuat kunci PascalCase `Sha256`, `ExpectedHash`,
    /// `RestartReason`, `AdaptiveConnections` walau nilainya `null`.
    pub fn status_payload(&self) -> serde_json::Value {
        let items = self.items();
        let active = items
            .iter()
            .filter(|i| {
                i.status == status::DOWNLOADING
                    || i.status == status::CONNECTING
                    || i.status == status::VERIFYING
            })
            .count();
        let total = items.len();
        let downloads: Vec<serde_json::Value> =
            items.iter().map(item_status_json).collect();
        serde_json::json!({
            "ok": true,
            "app": "Hyperfetch",
            "version": env!("CARGO_PKG_VERSION"),
            "port": self.config.server_port,
            "speedLimitKbps": self.config.speed_limit_kbps,
            "themeMode": self.config.theme_mode,
            "activeDownloads": active,
            "totalDownloads": total,
            "downloads": downloads,
        })
    }

    /// Tunggu sampai tidak ada item berstatus aktif (`Downloading`/`Connecting`/
    /// `Queued`). `false` bila `timeout` habis lebih dulu.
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
            if !active {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    // -----------------------------------------------------------------------
    // Internals
    // -----------------------------------------------------------------------

    fn enqueue(&self, req: CaptureRequest) -> Result<String, String> {
        self.enqueue_with(req, None, None, true)
    }

    fn enqueue_with(
        &self,
        req: CaptureRequest,
        save_dir: Option<PathBuf>,
        connections: Option<i32>,
        start_now: bool,
    ) -> Result<String, String> {
        let clean_url = req.url.trim();
        if clean_url.is_empty() {
            return Err("Missing url".to_string());
        }
        if AppConfig::is_excluded_host(clean_url, self.config.excluded_hosts.as_deref()) {
            return Err("Excluded host (in-browser service worker/SPA)".to_string());
        }

        let mut item = DownloadItem::new(clean_url);
        item.max_connections = connections
            .unwrap_or(self.config.default_connections)
            .clamp(1, 32);
        item.total_bytes = if req.file_size > 0 { req.file_size } else { 0 };

        // Nama file: eksplisit (capture) atau diturunkan dari URI (add_url). Nama eksplisit
        // penting supaya runner tidak memindahkan `save_path` saat probe menemukan nama lain.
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
            let base = if self.config.base_download_dir.trim().is_empty() {
                self.base_dir.clone()
            } else {
                PathBuf::from(self.config.base_download_dir.trim())
            };
            base.join(&category)
        };
        let _ = std::fs::create_dir_all(&cat_folder);
        let candidate = cat_folder.join(&file_name);
        let chosen = format::ensure_unique_path(&candidate, Some(Path::new("")));
        if let Some(name) = chosen.file_name().and_then(|s| s.to_str()) {
            file_name = name.to_string();
        }

        item.file_name = file_name;
        item.category = category;
        item.save_path = chosen.to_string_lossy().into_owned();
        apply_headers(&mut item, &req);

        if let Some(hash) = req.hash.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(expected) = HashExpectation::parse(hash, "user") {
                item.expected_hash = Some(expected.to_storage_string());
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
        // Simpan meta + queue SEBELUM spawn supaya crash di tengah unduh tetap punya plan.
        self.storage.save_item_meta(&item);
        self.save_queue();

        if start_now {
            spawn_download(
                self.inner.clone(),
                self.storage.clone(),
                self.base_dir.clone(),
                item.clone(),
            );
        }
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
        true
    }

    /// `resume`/`retry`: menunggu runner lama berhenti (bila ada), lalu spawn ulang dari
    /// item di queue. `false` bila id tidak ada atau sudah `Completed`.
    fn resume_item(&self, id: &str) -> bool {
        let can_start = {
            let q = self.inner.queue.lock().unwrap();
            q.iter()
                .any(|i| i.id == id && i.status != status::COMPLETED && i.status != status::VERIFYING)
        };
        if !can_start {
            return false;
        }
        let inner = self.inner.clone();
        let storage = self.storage.clone();
        let dir = self.base_dir.clone();
        let id = id.to_string();
        let previous = self.inner.tasks.lock().unwrap().remove(&id);
        tokio::spawn(async move {
            if let Some(handle) = previous {
                let _ = handle.await;
            }
            let item = {
                let q = inner.queue.lock().unwrap();
                q.iter().find(|i| i.id == id).cloned()
            };
            if let Some(item) = item {
                spawn_download(inner, storage, dir, item);
            }
        });
        true
    }

    /// `delete`: buang entri dari queue + meta; FILE tidak dihapus.
    fn delete_item(&self, id: &str) -> bool {
        let removed = {
            let mut q = self.inner.queue.lock().unwrap();
            match q.iter().position(|i| i.id == id) {
                Some(pos) => Some(q.remove(pos)),
                None => None,
            }
        };
        let Some(item) = removed else {
            return false;
        };
        self.signal_cancel(id);
        self.inner.controls.lock().unwrap().remove(id);
        self.inner.tasks.lock().unwrap().remove(id);
        self.storage.delete_item_meta(&item);
        self.save_queue();
        true
    }

    /// `clear`: buang SELURUH entri dari queue + meta; FILE tidak dihapus.
    fn clear_items(&self) -> bool {
        let removed: Vec<DownloadItem> = {
            let mut q = self.inner.queue.lock().unwrap();
            std::mem::take(&mut *q)
        };
        {
            let mut controls = self.inner.controls.lock().unwrap();
            for (_, tx) in controls.drain() {
                let _ = tx.send(true);
            }
        }
        self.inner.tasks.lock().unwrap().clear();
        for item in &removed {
            self.storage.delete_item_meta(item);
        }
        self.save_queue();
        true
    }

    /// `open`/`openfolder`: buka file/folder lewat shell OS. Selalu `true` bila item ada
    /// (spawn bisa no-op di platform tanpa `explorer`/`cmd`).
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

    /// `startall`: spawn ulang semua item yang belum selesai dan tidak sedang aktif.
    fn start_all(&self) -> bool {
        let ids: Vec<String> = {
            let q = self.inner.queue.lock().unwrap();
            q.iter()
                .filter(|i| {
                    i.status != status::COMPLETED
                        && i.status != status::VERIFYING
                        && i.status != status::DOWNLOADING
                        && i.status != status::CONNECTING
                        && i.status != status::QUEUED
                })
                .map(|i| i.id.clone())
                .collect()
        };
        for id in ids {
            self.resume_item(&id);
        }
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
        if let Some(tx) = self.inner.controls.lock().unwrap().get(id) {
            let _ = tx.send(true);
        }
    }
}

/// Jeda minimum antar persistensi progres `downloads.json` ke disk selama transfer aktif.
/// Update RAM (`inner.queue`) tetap instan agar UI/API selalu real-time tanpa terhambat
/// `FlushFileBuffers` / `sync_all()` NTFS tiap 250 ms.
const PROGRESS_PERSIST_INTERVAL: Duration = Duration::from_secs(3);

/// Perbarui entri di memori seketika dan kembalikan `(status_changed, snapshot)` jika ada.
fn update_queue_in_memory(
    inner: &ManagerInner,
    item: &DownloadItem,
) -> Option<(bool, Vec<DownloadItem>)> {
    let mut q = inner.queue.lock().unwrap();
    let slot = q.iter_mut().find(|i| i.id == item.id)?;
    let status_changed = slot.status != item.status;
    *slot = item.clone();
    Some((status_changed, q.clone()))
}

/// Tulis `item` balik ke queue (update in-place) lalu simpan. Item yang sudah dihapus
/// dari queue (mis. `delete` saat runner masih jalan) TIDAK dimunculkan kembali.
fn store_item(inner: &ManagerInner, storage: &StorageManager, item: &DownloadItem) {
    if let Some((_, snapshot)) = update_queue_in_memory(inner, item) {
        storage.save_downloads(&snapshot);
    }
}

/// Spawn satu runner + konsumen progres. Semua update dari `tx` ditulis balik ke queue;
/// item akhir ditulis setelah `tx` di-drop (runner selesai) supaya status akhir menang.
fn spawn_download(
    inner: Arc<ManagerInner>,
    storage: StorageManager,
    dir: PathBuf,
    item: DownloadItem,
) {
    let id = item.id.clone();
    let (tx, mut rx) = mpsc::unbounded_channel::<DownloadItem>();
    let (ctl_tx, ctl_rx) = watch::channel(false);
    inner.controls.lock().unwrap().insert(id.clone(), ctl_tx);

    let consumer_inner = inner.clone();
    let consumer_storage = storage.clone();
    let consumer = tokio::spawn(async move {
        let mut last_persisted = std::time::Instant::now();
        while let Some(mut updated) = rx.recv().await {
            // Gabung semua pesan antrean yang sudah tiba agar snapshot terakhir langsung tampil.
            while let Ok(newer) = rx.try_recv() {
                updated = newer;
            }
            if let Some((status_changed, snapshot)) =
                update_queue_in_memory(&consumer_inner, &updated)
            {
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

    let runner = DownloadRunner::new(item, dir, tx);
    let main_inner = inner.clone();
    let handle = tokio::spawn(async move {
        let final_item = runner.run(ctl_rx).await;
        // `tx` sudah di-drop bersama runner -> konsumen menguras sisa lalu berhenti.
        let _ = consumer.await;
        store_item(&main_inner, &storage, &final_item);
        main_inner.controls.lock().unwrap().remove(&final_item.id);
    });
    inner.tasks.lock().unwrap().insert(id, handle);
}

/// Pasang header capture: `referer`/`cookies`/`user_agent` lalu `headers` (non-kosong,
/// menimpa). Paritas `EnqueueCapturedDownload` C#.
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

/// Serialize satu item untuk payload status; pastikan kunci yang dijamin dashboard ada
/// walau `null` (jaga-jaga meski model sudah menyerahkan semuanya).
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
        // `ProgressPercent` bukan field tersimpan — di C# ia properti getter-only
        // (`src/Models.cs:319-327`) yang tetap diserialisasi `JavaScriptSerializer`.
        // Hitung di sini agar dashboard (JS membaca `it.ProgressPercent`) tidak selalu 0.0%.
        map.insert(
            "ProgressPercent".to_string(),
            serde_json::json!(item.progress_percent()),
        );
    }
    value
}

/// Argumen untuk membuka file/folder lewat shell Windows.
///
/// `open` (file): `cmd /C start "" "<path>"` — judul jendela kosong eksplisit, lalu path
/// **diapit kutip sebagai satu argumen** supaya spasi tidak memecah path. `openfolder`:
/// `explorer.exe /select,"<path>"` — paritas `OpenSelectedFolder` C# (`src/MainForm.cs:1200`).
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

/// Buka file (`folder = false`) atau pilih di folder induknya (`folder = true`) lewat shell.
/// Argumen dikirim dengan `raw_arg`: tanda kutip sudah final, jadi std tidak meng-escape
/// ulang dan path ber-spasi tetap utuh.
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

/// Buka direktori/berkas dengan file manager OS (`explorer.exe` di Windows, `xdg-open` di Linux/Unix).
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

/// Di platform non-Windows: buka berkas atau folder induknya lewat `xdg-open`.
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
