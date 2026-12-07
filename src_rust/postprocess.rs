//! Post-download automation: safe anti-Zip-Slip `.zip` extraction, external `.7z`/`.rar`
//! extraction, optional Windows Defender (`MpCmdRun.exe`) scan, and cancellable power actions.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use zip::ZipArchive;

use crate::models::post_action;

/// Maximum total uncompressed size extracted from a single archive (2 GiB) to mitigate zip bombs.
const MAX_EXTRACT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DefenderScanResult {
    Clean,
    ThreatDetected(String),
    Unavailable(String),
}

/// Validate a relative archive entry path against Zip-Slip / path traversal.
pub fn validate_archive_entry_path(raw: &str) -> Result<PathBuf, String> {
    if raw.contains('\0') {
        return Err("Archive entry contains NUL byte".to_string());
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(format!("Zip-Slip rejected (absolute path): {raw}"));
    }
    // Reject Windows drive prefix like `C:...`
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!("Zip-Slip rejected (drive prefix): {raw}"));
    }

    let mut rel = PathBuf::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(part) => rel.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Zip-Slip rejected (traversal): {raw}"));
            }
        }
    }
    if rel.as_os_str().is_empty() {
        return Err(format!("Empty archive entry path: {raw}"));
    }
    Ok(rel)
}

/// Extract `.zip` archive safely into `dest_dir`, strictly rejecting any Zip-Slip path traversal.
pub fn safe_extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<Vec<PathBuf>, String> {
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Failed to create extract directory {}: {e}", dest_dir.display()))?;
    let canonical_dest = fs::canonicalize(dest_dir)
        .map_err(|e| format!("Failed to canonicalize {}: {e}", dest_dir.display()))?;

    let file = File::open(zip_path)
        .map_err(|e| format!("Failed to open archive {}: {e}", zip_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| format!("Invalid ZIP archive {}: {e}", zip_path.display()))?;

    let mut extracted = Vec::new();
    let mut total_written: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("ZIP entry error: {e}"))?;
        let raw_name = entry.name().to_string();
        if raw_name.trim_end_matches(['/', '\\']).is_empty() {
            continue;
        }
        let rel = validate_archive_entry_path(&raw_name)?;
        let out_path = canonical_dest.join(&rel);

        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|e| format!("Failed to create dir {}: {e}", out_path.display()))?;
            let canon_dir = fs::canonicalize(&out_path)
                .map_err(|e| format!("Canonicalize dir failed: {e}"))?;
            if !canon_dir.starts_with(&canonical_dest) {
                return Err(format!("Zip-Slip escaped destination: {raw_name}"));
            }
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create parent {}: {e}", parent.display()))?;
            let canon_parent = fs::canonicalize(parent)
                .map_err(|e| format!("Canonicalize parent failed: {e}"))?;
            if !canon_parent.starts_with(&canonical_dest) {
                return Err(format!("Zip-Slip escaped destination: {raw_name}"));
            }
        }

        let mut out_file = File::create(&out_path)
            .map_err(|e| format!("Failed to create extracted file {}: {e}", out_path.display()))?;
        loop {
            let n = entry
                .read(&mut buf)
                .map_err(|e| format!("Failed reading ZIP entry {raw_name}: {e}"))?;
            if n == 0 {
                break;
            }
            total_written = total_written.saturating_add(n as u64);
            if total_written > MAX_EXTRACT_BYTES {
                return Err("Archive extraction aborted: uncompressed size limit exceeded".to_string());
            }
            io::Write::write_all(&mut out_file, &buf[..n])
                .map_err(|e| format!("Failed writing extracted file {}: {e}", out_path.display()))?;
        }
        extracted.push(out_path);
    }

    Ok(extracted)
}

/// Extract `.zip` natively or `.7z`/`.rar` via external CLI (`7z`, `7za`, `unrar`) if installed.
pub async fn extract_archive_if_supported(
    archive_path: &Path,
    cancel: CancellationToken,
) -> Result<Option<PathBuf>, String> {
    let ext = archive_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "zip" | "7z" | "rar") {
        return Ok(None);
    }

    let stem = archive_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("extracted");
    let dest_dir = archive_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(stem);

    if ext == "zip" {
        let p = archive_path.to_path_buf();
        let d = dest_dir.clone();
        tokio::task::spawn_blocking(move || safe_extract_zip(&p, &d))
            .await
            .map_err(|e| format!("Extract join error: {e}"))??;
        return Ok(Some(dest_dir));
    }

    let _ = fs::create_dir_all(&dest_dir);
    let tools: &[(&str, &[&str])] = if ext == "rar" {
        &[("unrar", &["x", "-o+"]), ("7z", &["x", "-y"]), ("7za", &["x", "-y"])]
    } else {
        &[("7z", &["x", "-y"]), ("7za", &["x", "-y"])]
    };

    for (bin, args) in tools {
        let mut cmd = Command::new(bin);
        cmd.kill_on_drop(true);
        for a in *args {
            cmd.arg(a);
        }
        if *bin == "unrar" {
            cmd.arg(archive_path).arg(&dest_dir);
        } else {
            cmd.arg(format!("-o{}", dest_dir.display())).arg(archive_path);
        }
        let Ok(mut child) = cmd
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
        else {
            continue;
        };
        let stderr_pipe = child.stderr.take();
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe {
                use tokio::io::AsyncReadExt;
                let _ = pipe.read_to_end(&mut buf).await;
            }
            buf
        });
        let status = tokio::select! {
            _ = cancel.cancelled() => {
                stderr_task.abort();
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err("Extraction cancelled".to_string());
            }
            res = tokio::time::timeout(Duration::from_secs(300), child.wait()) => {
                match res {
                    Ok(Ok(st)) => st,
                    Ok(Err(e)) => {
                        stderr_task.abort();
                        return Err(format!("Archive tool wait error: {e}"));
                    }
                    Err(_) => {
                        stderr_task.abort();
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        return Err("Archive extraction timed out".to_string());
                    }
                }
            }
        };
        let stderr_buf = stderr_task.await.unwrap_or_default();
        if status.success() {
            return Ok(Some(dest_dir));
        }
        return Err(format!(
            "External extractor {bin} failed: {}",
            String::from_utf8_lossy(&stderr_buf).trim()
        ));
    }

    Ok(None)
}

/// Optional Windows Defender (`MpCmdRun.exe`) custom file scan.
pub async fn scan_file_with_defender(
    file_path: &Path,
    cancel: CancellationToken,
) -> Result<DefenderScanResult, String> {
    #[cfg(not(windows))]
    {
        let _ = (file_path, cancel);
        Ok(DefenderScanResult::Unavailable(
            "Windows Defender is only available on Windows.".to_string(),
        ))
    }

    #[cfg(windows)]
    {
        let mut candidates = Vec::new();
        if let Ok(pf) = std::env::var("ProgramFiles") {
            candidates.push(
                PathBuf::from(pf)
                    .join("Windows Defender")
                    .join("MpCmdRun.exe"),
            );
        }
        candidates.push(PathBuf::from(
            r"C:\Program Files\Windows Defender\MpCmdRun.exe",
        ));
        let Some(exe) = candidates.into_iter().find(|p| p.is_file()) else {
            return Ok(DefenderScanResult::Unavailable(
                "MpCmdRun.exe not found".to_string(),
            ));
        };

        let mut child = Command::new(exe)
            .kill_on_drop(true)
            .arg("-Scan")
            .arg("-ScanType")
            .arg("3")
            .arg("-File")
            .arg(file_path)
            .arg("-DisableRemediation")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to spawn MpCmdRun.exe: {e}"))?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let out_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut p) = stdout_pipe {
                use tokio::io::AsyncReadExt;
                let _ = p.read_to_end(&mut buf).await;
            }
            buf
        });
        let err_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut p) = stderr_pipe {
                use tokio::io::AsyncReadExt;
                let _ = p.read_to_end(&mut buf).await;
            }
            buf
        });

        let status = tokio::select! {
            _ = cancel.cancelled() => {
                out_task.abort();
                err_task.abort();
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err("Defender scan cancelled".to_string());
            }
            res = tokio::time::timeout(Duration::from_secs(120), child.wait()) => {
                match res {
                    Ok(Ok(st)) => st,
                    Ok(Err(e)) => {
                        out_task.abort();
                        err_task.abort();
                        return Err(format!("Defender wait failed: {e}"));
                    }
                    Err(_) => {
                        out_task.abort();
                        err_task.abort();
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        return Err("Defender scan timed out".to_string());
                    }
                }
            }
        };
        let stdout_buf = out_task.await.unwrap_or_default();
        let stderr_buf = err_task.await.unwrap_or_default();
        let output = std::process::Output {
            status,
            stdout: stdout_buf,
            stderr: stderr_buf,
        };

        match output.status.code() {
            Some(0) => Ok(DefenderScanResult::Clean),
            Some(2) => Ok(DefenderScanResult::ThreatDetected(
                String::from_utf8_lossy(&output.stdout).trim().to_string(),
            )),
            other => Err(format!(
                "MpCmdRun exited with {:?}: {}",
                other,
                String::from_utf8_lossy(&output.stderr).trim()
            )),
        }
    }
}

/// Cancellable countdown state for post-queue power action (`Lock` / `Sleep` / `Shutdown`).
#[derive(Clone, Debug)]
pub struct PostQueueCountdown {
    pub action: String,
    pub total_secs: u64,
    pub started_at: Instant,
    pub cancelled: bool,
    pub executed: bool,
}

impl PostQueueCountdown {
    pub fn new(action: impl Into<String>, total_secs: u64) -> Self {
        Self {
            action: action.into(),
            total_secs: total_secs.max(1),
            started_at: Instant::now(),
            cancelled: false,
            executed: false,
        }
    }

    pub fn remaining_secs(&self) -> u64 {
        let elapsed = self.started_at.elapsed().as_secs();
        self.total_secs.saturating_sub(elapsed)
    }

    pub fn is_ready(&self) -> bool {
        !self.cancelled && !self.executed && self.remaining_secs() == 0
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }
}

/// Execute OS power action (`Lock`, `Sleep`, `Shutdown`).
pub fn execute_power_action(action: &str) -> Result<(), String> {
    match action {
        post_action::NONE | "" => Ok(()),
        post_action::LOCK => {
            #[cfg(windows)]
            {
                std::process::Command::new("rundll32.exe")
                    .args(["user32.dll,LockWorkStation"])
                    .spawn()
                    .map_err(|e| format!("Lock failed: {e}"))?;
            }
            #[cfg(not(windows))]
            {
                let _ = std::process::Command::new("loginctl")
                    .arg("lock-session")
                    .spawn();
            }
            Ok(())
        }
        post_action::SLEEP => {
            #[cfg(windows)]
            {
                std::process::Command::new("rundll32.exe")
                    .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                    .spawn()
                    .map_err(|e| format!("Sleep failed: {e}"))?;
            }
            #[cfg(not(windows))]
            {
                let _ = std::process::Command::new("systemctl")
                    .arg("suspend")
                    .spawn();
            }
            Ok(())
        }
        post_action::SHUTDOWN => {
            #[cfg(windows)]
            {
                std::process::Command::new("shutdown")
                    .args(["/s", "/t", "5"])
                    .spawn()
                    .map_err(|e| format!("Shutdown failed: {e}"))?;
            }
            #[cfg(not(windows))]
            {
                let _ = std::process::Command::new("systemctl")
                    .arg("poweroff")
                    .spawn();
            }
            Ok(())
        }
        other => Err(format!("Unknown power action: {other}")),
    }
}
