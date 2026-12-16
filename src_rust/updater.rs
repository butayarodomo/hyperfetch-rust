//! GitHub Releases auto-updater check (semver comparison).

use std::time::Duration;

use reqwest::Client;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub latest_version: String,
    pub release_url: String,
    pub notes: String,
}

pub const DEFAULT_GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/hyperfetch/hyperfetch/releases/latest";

/// Parse `v1.4.0` or `1.4.0` into `(major, minor, patch)`.
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let core = cleaned.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => false,
    }
}

/// Query GitHub Releases latest endpoint; returns `Ok(Some(UpdateInfo))` when a newer
/// version exists, `Ok(None)` when already up to date.
pub async fn check_latest_release(
    client: &Client,
    api_url: &str,
    current_version: &str,
) -> Result<Option<UpdateInfo>, String> {
    let resp = client
        .get(api_url)
        .header("User-Agent", format!("Hyperfetch/{current_version}"))
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("Update check request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Update check HTTP {}", resp.status().as_u16()));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("Failed reading update response: {e}"))?;
    let json: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid update response JSON: {e}"))?;
    let tag = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if tag.is_empty() || !is_newer_version(current_version, tag) {
        return Ok(None);
    }
    let html_url = json
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !html_url.is_empty() {
        let valid_scheme = url::Url::parse(&html_url)
            .ok()
            .is_some_and(|u| matches!(u.scheme(), "http" | "https"));
        if !valid_scheme {
            return Err("Invalid release URL scheme in update response".to_string());
        }
    }
    let notes = json
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(500)
        .collect();
    Ok(Some(UpdateInfo {
        latest_version: tag.trim_start_matches(['v', 'V']).to_string(),
        release_url: html_url,
        notes,
    }))
}
