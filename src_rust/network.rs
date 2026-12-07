//! OS network connectivity monitoring & automatic resume of failed network downloads.

use std::sync::Weak;
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::app::manager::DownloadManager;

/// Heuristic matching network-drop error strings so only connectivity failures auto-resume.
pub fn is_network_error_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("connection reset")
        || lower.contains("connection refused")
        || lower.contains("connection closed")
        || lower.contains("dns")
        || lower.contains("network")
        || lower.contains("unreachable")
        || lower.contains("broken pipe")
        || lower.contains("eof")
        || lower.contains("error sending request")
}

/// Abstraction over OS connectivity detection (mockable in unit tests).
pub trait ConnectivityProbe: Send + Sync {
    fn is_online(&self) -> bool;
}

/// Real OS connectivity probe (Windows `InternetGetConnectedState`, Linux `/sys/class/net`).
pub struct OsConnectivityProbe;

impl ConnectivityProbe for OsConnectivityProbe {
    fn is_online(&self) -> bool {
        #[cfg(windows)]
        {
            return windows_is_online();
        }
        #[cfg(target_os = "linux")]
        {
            linux_is_online()
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            true
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_is_online() -> bool {
    if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
        let mut saw_any = false;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "lo" {
                continue;
            }
            saw_any = true;
            if let Ok(state) = std::fs::read_to_string(entry.path().join("operstate")) {
                if state.trim().eq_ignore_ascii_case("up") {
                    return true;
                }
            }
        }
        if saw_any {
            return false;
        }
    }
    true
}

#[cfg(windows)]
fn windows_is_online() -> bool {
    use windows::core::s;
    use windows::Win32::System::LibraryLoader::{FreeLibrary, GetProcAddress, LoadLibraryA};

    unsafe {
        let Ok(hmod) = LoadLibraryA(s!("wininet.dll")) else {
            return true;
        };
        struct LibGuard(windows::Win32::Foundation::HMODULE);
        impl Drop for LibGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = FreeLibrary(self.0);
                }
            }
        }
        let _guard = LibGuard(hmod);
        let Some(proc_addr) = GetProcAddress(hmod, s!("InternetGetConnectedState")) else {
            return true;
        };
        let func: unsafe extern "system" fn(*mut u32, u32) -> i32 =
            std::mem::transmute(proc_addr);
        let mut flags = 0u32;
        func(&mut flags as *mut u32, 0) != 0
    }
}

/// Monitors OS network transitions (`offline -> online`) and calls
/// [`DownloadManager::resume_network_failed_items`]. Uses `Weak<DownloadManager>` and
/// `CancellationToken` to guarantee zero `Arc` cycles or orphaned tasks.
pub struct NetworkWatcher {
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
}

impl NetworkWatcher {
    pub fn start<P: ConnectivityProbe + 'static>(
        manager: Weak<DownloadManager>,
        probe: P,
        poll_interval: Duration,
        parent_cancel: &CancellationToken,
    ) -> Self {
        let cancel = parent_cancel.child_token();
        let task_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            let mut was_online = probe.is_online();
            loop {
                tokio::select! {
                    _ = task_cancel.cancelled() => break,
                    _ = tokio::time::sleep(poll_interval) => {
                        let Some(mgr) = manager.upgrade() else {
                            break;
                        };
                        let now_online = probe.is_online();
                        if !was_online && now_online {
                            let cfg = mgr.config_snapshot();
                            if cfg.auto_resume_on_network_restore {
                                mgr.resume_network_failed_items();
                            }
                        }
                        was_online = now_online;
                    }
                }
            }
        });
        Self {
            cancel,
            task: Some(task),
        }
    }

    pub async fn shutdown(mut self) {
        self.cancel.cancel();
        if let Some(t) = self.task.take() {
            let _ = t.await;
        }
    }
}

impl Drop for NetworkWatcher {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}
