//! Optional clipboard URL monitor with bounded channel + Win32 RAII listener guard.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;

/// Extract a downloadable URL from clipboard text if it looks like an HTTP(S) download
/// matching configured extensions or a supported share/stream host.
pub fn extract_clipboard_download_url(text: &str, captured_extensions: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') || trimmed.len() > 2048 {
        return None;
    }
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host == "127.0.0.1" || host == "localhost" {
        return None;
    }

    if crate::resolvers::ResolverRegistry::default_registry().can_resolve(trimmed)
        || crate::streaming::is_hls_url(trimmed)
    {
        return Some(trimmed.to_string());
    }

    let path = parsed.path().to_ascii_lowercase();
    let ext = path
        .rsplit('/')
        .next()
        .and_then(|f| f.rsplit_once('.'))
        .map(|(_, e)| e)
        .unwrap_or("");
    if ext.is_empty() {
        return None;
    }
    for pat in captured_extensions.split([' ', ',', ';', '\t', '\r', '\n']) {
        let p = pat.trim().trim_start_matches('.').to_ascii_lowercase();
        if !p.is_empty() && p == ext {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Optional background clipboard monitor using a bounded channel (`mpsc::channel(16)`) and
/// `CancellationToken`. Safe no-op when clipboard daemon is unavailable (e.g. headless CI).
pub struct ClipboardMonitor {
    enabled: Arc<AtomicBool>,
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
    pub rx: mpsc::Receiver<String>,
}

impl ClipboardMonitor {
    pub fn start(
        initially_enabled: bool,
        captured_extensions: String,
        parent_cancel: &CancellationToken,
    ) -> Self {
        let (tx, rx) = mpsc::channel(16);
        let enabled = Arc::new(AtomicBool::new(initially_enabled));
        let cancel = parent_cancel.child_token();

        let task_enabled = enabled.clone();
        let task_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            let mut last_seen = String::new();
            loop {
                tokio::select! {
                    _ = task_cancel.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_millis(900)) => {
                        if !task_enabled.load(Ordering::Acquire) {
                            continue;
                        }
                        let text = tokio::task::spawn_blocking(|| {
                            arboard::Clipboard::new().ok().and_then(|mut cb| cb.get_text().ok())
                        })
                        .await
                        .ok()
                        .flatten();
                        if let Some(raw) = text {
                            if raw != last_seen {
                                last_seen = raw.clone();
                                if let Some(url) = extract_clipboard_download_url(&raw, &captured_extensions) {
                                    let _ = tx.try_send(url);
                                }
                            }
                        }
                    }
                }
            }
        });

        Self {
            enabled,
            cancel,
            task: Some(task),
            rx,
        }
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Release);
    }

    pub async fn shutdown(mut self) {
        self.cancel.cancel();
        if let Some(t) = self.task.take() {
            let _ = t.await;
        }
    }
}

impl Drop for ClipboardMonitor {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}

/// Windows RAII guard for `AddClipboardFormatListener` / `RemoveClipboardFormatListener`.
#[cfg(windows)]
pub struct ClipboardListenerGuard {
    hwnd_raw: isize,
}

#[cfg(windows)]
impl ClipboardListenerGuard {
    pub fn attach(hwnd_raw: isize) -> Option<Self> {
        use std::ffi::c_void;
        use windows::core::s;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::LibraryLoader::{FreeLibrary, GetProcAddress, LoadLibraryA};
        if hwnd_raw == 0 {
            return None;
        }
        unsafe {
            let Ok(hmod) = LoadLibraryA(s!("user32.dll")) else {
                return None;
            };
            let proc = GetProcAddress(hmod, s!("AddClipboardFormatListener"));
            let ok = if let Some(p) = proc {
                let f: unsafe extern "system" fn(HWND) -> i32 = std::mem::transmute(p);
                f(HWND(hwnd_raw as *mut c_void)) != 0
            } else {
                false
            };
            let _ = FreeLibrary(hmod);
            if ok {
                Some(Self { hwnd_raw })
            } else {
                None
            }
        }
    }
}

#[cfg(windows)]
impl Drop for ClipboardListenerGuard {
    fn drop(&mut self) {
        use std::ffi::c_void;
        use windows::core::s;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::LibraryLoader::{FreeLibrary, GetProcAddress, LoadLibraryA};
        if self.hwnd_raw == 0 {
            return;
        }
        unsafe {
            if let Ok(hmod) = LoadLibraryA(s!("user32.dll")) {
                if let Some(p) = GetProcAddress(hmod, s!("RemoveClipboardFormatListener")) {
                    let f: unsafe extern "system" fn(HWND) -> i32 = std::mem::transmute(p);
                    let _ = f(HWND(self.hwnd_raw as *mut c_void));
                }
                let _ = FreeLibrary(hmod);
            }
        }
    }
}
