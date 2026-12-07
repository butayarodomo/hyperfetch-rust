//! Windows Taskbar aggregate download progress (`ITaskbarList3`) with deterministic RAII Drop.

use crate::models::{status, DownloadItem};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskbarState {
    NoProgress,
    Indeterminate,
    Normal,
    Paused,
    Error,
}

/// Compute aggregate taskbar state & `(completed_bytes, total_bytes)` across all queue items.
pub fn aggregate_taskbar_progress(items: &[DownloadItem]) -> (TaskbarState, u64, u64) {
    let mut active_count = 0usize;
    let mut total_bytes: u64 = 0;
    let mut done_bytes: u64 = 0;
    let mut unknown_active = false;

    for it in items {
        if matches!(
            it.status.as_str(),
            status::DOWNLOADING | status::CONNECTING | status::VERIFYING | status::QUEUED
        ) {
            active_count += 1;
            if it.total_bytes > 0 {
                let t = it.total_bytes as u64;
                total_bytes = total_bytes.saturating_add(t);
                done_bytes = done_bytes.saturating_add((it.downloaded_bytes.max(0) as u64).min(t));
            } else {
                unknown_active = true;
            }
        }
    }

    if active_count == 0 {
        return (TaskbarState::NoProgress, 0, 0);
    }

    if total_bytes == 0 || unknown_active {
        return (TaskbarState::Indeterminate, 0, 0);
    }

    (TaskbarState::Normal, done_bytes.min(total_bytes), total_bytes)
}

#[cfg(windows)]
mod win_impl {
    use super::TaskbarState;
    use std::ffi::c_void;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        ITaskbarList3, TaskbarList, TBPF_ERROR, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL,
        TBPF_PAUSED,
    };

    /// RAII wrapper around COM `ITaskbarList3` + `CoInitializeEx`/`CoUninitialize`.
    pub struct TaskbarProgress {
        com_initialized: bool,
        list: Option<ITaskbarList3>,
        last_state: Option<(TaskbarState, u64, u64)>,
    }

    impl TaskbarProgress {
        pub fn new() -> Self {
            unsafe {
                let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let com_initialized = hr.is_ok();
                let list: Option<ITaskbarList3> =
                    CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok();
                if let Some(ref tb) = list {
                    let _ = tb.HrInit();
                }
                Self {
                    com_initialized,
                    list,
                    last_state: None,
                }
            }
        }

        pub fn update_raw_hwnd(
            &mut self,
            hwnd_raw: isize,
            state: TaskbarState,
            done: u64,
            total: u64,
        ) {
            if hwnd_raw == 0 {
                return;
            }
            if self.last_state == Some((state, done, total)) {
                return;
            }
            self.last_state = Some((state, done, total));
            let Some(ref tb) = self.list else {
                return;
            };
            let hwnd = HWND(hwnd_raw as *mut c_void);
            let flags = match state {
                TaskbarState::NoProgress => TBPF_NOPROGRESS,
                TaskbarState::Indeterminate => TBPF_INDETERMINATE,
                TaskbarState::Normal => TBPF_NORMAL,
                TaskbarState::Paused => TBPF_PAUSED,
                TaskbarState::Error => TBPF_ERROR,
            };
            unsafe {
                let _ = tb.SetProgressState(hwnd, flags);
                if matches!(state, TaskbarState::Normal | TaskbarState::Paused | TaskbarState::Error)
                    && total > 0
                {
                    let _ = tb.SetProgressValue(hwnd, done, total);
                }
            }
        }
    }

    impl Default for TaskbarProgress {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for TaskbarProgress {
        fn drop(&mut self) {
            self.list = None;
            if self.com_initialized {
                unsafe { CoUninitialize() };
                self.com_initialized = false;
            }
        }
    }
}

#[cfg(not(windows))]
mod fallback_impl {
    use super::TaskbarState;

    #[derive(Default)]
    pub struct TaskbarProgress;

    impl TaskbarProgress {
        pub fn new() -> Self {
            Self
        }

        pub fn update_raw_hwnd(
            &mut self,
            _hwnd_raw: isize,
            _state: TaskbarState,
            _done: u64,
            _total: u64,
        ) {
        }
    }
}

#[cfg(windows)]
pub use win_impl::TaskbarProgress;
#[cfg(not(windows))]
pub use fallback_impl::TaskbarProgress;
