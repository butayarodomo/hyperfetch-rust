//! Download schedule window evaluator (supports midnight wrap, e.g. 23:00..06:00)
//! and background `SchedulerService` using `Weak` manager reference + `CancellationToken`.

use std::sync::Weak;
use std::time::Duration;

use chrono::Timelike;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::app::manager::DownloadManager;
use crate::limiter::GlobalSpeedLimiter;
use crate::models::AppConfig;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadSchedule {
    pub enabled: bool,
    pub start_hour: u8,
    pub end_hour: u8,
    pub speed_limit_kbps: i32,
}

impl DownloadSchedule {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            enabled: cfg.schedule_enabled,
            start_hour: cfg.schedule_start_hour.clamp(0, 23) as u8,
            end_hour: cfg.schedule_end_hour.clamp(0, 23) as u8,
            speed_limit_kbps: cfg.schedule_speed_limit_kbps.max(0),
        }
    }

    pub fn is_active_at_hour(&self, current_hour: u8) -> bool {
        if !self.enabled {
            return true;
        }
        is_within_window(self.start_hour, self.end_hour, current_hour)
    }

    pub fn effective_speed_limit_kbps(&self, base_limit_kbps: i32, current_hour: u8) -> i32 {
        let manual = base_limit_kbps.max(0);
        if self.enabled && self.is_active_at_hour(current_hour) && self.speed_limit_kbps > 0 {
            if manual > 0 {
                manual.min(self.speed_limit_kbps)
            } else {
                self.speed_limit_kbps
            }
        } else {
            manual
        }
    }
}

/// Evaluate `[start_hour, end_hour)` on a 24h clock, including ranges wrapping midnight
/// such as `23..6` (`hour >= 23 || hour < 6`). `start == end` means always active (24h).
pub fn is_within_window(start_hour: u8, end_hour: u8, current_hour: u8) -> bool {
    let s = start_hour % 24;
    let e = end_hour % 24;
    let h = current_hour % 24;
    if s == e {
        return true;
    }
    if s < e {
        h >= s && h < e
    } else {
        h >= s || h < e
    }
}

/// Background scheduler loop holding only a `Weak` reference to `DownloadManager` so no
/// `Arc` cycle can ever keep the manager alive after shutdown.
pub struct SchedulerService {
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
}

impl SchedulerService {
    pub fn start(manager: Weak<DownloadManager>, parent_cancel: &CancellationToken) -> Self {
        let cancel = parent_cancel.child_token();
        let task_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            let mut prev_within: Option<bool> = None;
            loop {
                tokio::select! {
                    _ = task_cancel.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {
                        let Some(mgr) = manager.upgrade() else {
                            break;
                        };
                        let cfg = mgr.config_snapshot();
                        let sched = DownloadSchedule::from_config(&cfg);
                        if !sched.enabled {
                            if prev_within.take().is_some() {
                                GlobalSpeedLimiter::set_limit_kbps(cfg.speed_limit_kbps.max(0));
                            }
                            continue;
                        }
                        let hour = chrono::Local::now().hour() as u8;
                        let within = sched.is_active_at_hour(hour);
                        let eff_limit = sched.effective_speed_limit_kbps(cfg.speed_limit_kbps, hour);
                        GlobalSpeedLimiter::set_limit_kbps(eff_limit);
                        if prev_within != Some(within) {
                            prev_within = Some(within);
                            if within {
                                mgr.resume_queue();
                            } else {
                                mgr.pause_queue();
                            }
                        }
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

impl Drop for SchedulerService {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}
