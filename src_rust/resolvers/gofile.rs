//! Gofile native share resolver (`https://gofile.io/d/<code>`), ported from `csharp/src/Gofile.cs`.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use super::{ResolveContext, ResolveFuture, ResolveResult, ResolvedFile, ShareResolver};

pub const DEFAULT_GOFILE_API_BASE: &str = "https://api.gofile.io";
pub const DEFAULT_GOFILE_WT_SALT: &str = "12af056dacea0b";
pub const DEFAULT_GOFILE_LANGUAGE: &str = "en-US";
pub const DEFAULT_GOFILE_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

const WEBSITE_TOKEN_WINDOW_SECS: i64 = 14_400;
const NESTED_FOLDER_DEPTH_LIMIT: usize = 8;
const MAX_FILES_PER_SHARE: usize = 5000;

static ACCOUNT_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[derive(Serialize, Deserialize, Clone, Debug)]
struct GuestAccount {
    #[serde(default)]
    id: String,
    #[serde(default)]
    token: String,
}

pub fn is_gofile_host(url_str: &str) -> bool {
    let Ok(uri) = Url::parse(url_str.trim()) else {
        return false;
    };
    let Some(host) = uri.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    h == "gofile.io" || h.ends_with(".gofile.io")
}

pub fn try_get_content_id(url_str: &str) -> Option<String> {
    let uri = Url::parse(url_str.trim()).ok()?;
    let host = uri.host_str()?.to_ascii_lowercase();
    if host != "gofile.io" && !host.ends_with(".gofile.io") {
        return None;
    }
    let path = uri.path();
    if path.len() < 3 || !path[..3].eq_ignore_ascii_case("/d/") {
        return None;
    }
    let rest = &path[3..];
    let id = rest.split('/').next().unwrap_or("").trim();
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

pub fn is_share_url(url_str: &str) -> bool {
    try_get_content_id(url_str).is_some()
}

pub fn compute_website_token(
    user_agent: &str,
    language: &str,
    account_token: &str,
    unix_secs: i64,
    salt: &str,
) -> String {
    let window = unix_secs / WEBSITE_TOKEN_WINDOW_SECS;
    let raw = format!("{user_agent}::{language}::{account_token}::{window}::{salt}");
    let digest = Sha256::digest(raw.as_bytes());
    hex::encode(digest)
}

fn account_store_path(app_dir: &Path) -> std::path::PathBuf {
    app_dir.join("gofile_account.json")
}

fn load_cached_account(path: &Path) -> Option<GuestAccount> {
    let text = std::fs::read_to_string(path).ok()?;
    let acct: GuestAccount = serde_json::from_str(&text).ok()?;
    if acct.token.trim().is_empty() {
        None
    } else {
        Some(acct)
    }
}

fn save_cached_account(path: &Path, acct: &GuestAccount) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(acct) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json.as_bytes()).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

async fn ensure_account_token(ctx: &ResolveContext) -> Result<String, String> {
    if let Some(tok) = ctx
        .gofile_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(tok.to_string());
    }

    let store_path = account_store_path(&ctx.app_dir);
    {
        let _g = ACCOUNT_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap();
        if let Some(acct) = load_cached_account(&store_path) {
            return Ok(acct.token);
        }
    }

    let url = format!("{}/accounts", ctx.gofile_api_base.trim_end_matches('/'));
    let resp = ctx
        .client
        .post(&url)
        .header("Origin", "https://gofile.io")
        .header("Referer", "https://gofile.io/")
        .header("User-Agent", DEFAULT_GOFILE_USER_AGENT)
        .header("Content-Type", "application/json")
        .body("{}")
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("Could not reach Gofile API ({e})"))?;

    let status_code = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    let v: serde_json::Value = serde_json::from_str(&body)
        .map_err(|_| format!("Gofile /accounts invalid response (HTTP {status_code})"))?;
    let api_status = v.get("status").and_then(|s| s.as_str()).unwrap_or("");
    let token = v
        .get("data")
        .and_then(|d| d.get("token"))
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let id = v
        .get("data")
        .and_then(|d| d.get("id"))
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();

    if api_status != "ok" || token.is_empty() {
        return Err(format!(
            "Gofile refused to create guest account (status: {api_status}, HTTP {status_code})"
        ));
    }

    {
        let _g = ACCOUNT_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap();
        save_cached_account(
            &store_path,
            &GuestAccount {
                id,
                token: token.clone(),
            },
        );
    }
    Ok(token)
}

fn collect_files(
    data: &serde_json::Value,
    relative_path: &str,
    account_token: &str,
    files: &mut Vec<ResolvedFile>,
    pending: &mut VecDeque<(String, String)>,
) {
    let Some(children) = data.get("children").and_then(|c| c.as_object()) else {
        return;
    };
    for node in children.values() {
        let kind = node.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let name = node.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let id = node.get("id").and_then(|v| v.as_str()).unwrap_or("");

        if kind.eq_ignore_ascii_case("file") {
            let link = node
                .get("link")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if link.is_empty() || files.len() >= MAX_FILES_PER_SHARE {
                continue;
            }
            let size = node.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
            let md5 = node
                .get("md5")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|m| format!("md5:{m}"));
            files.push(ResolvedFile {
                name: name.to_string(),
                relative_path: relative_path.to_string(),
                size,
                expected_hash: md5,
                direct_url: link.to_string(),
                headers: vec![
                    ("Cookie".to_string(), format!("accountToken={account_token}")),
                    ("Referer".to_string(), "https://gofile.io/".to_string()),
                ],
            });
        } else if kind.eq_ignore_ascii_case("folder") && !id.is_empty() {
            let child_path = if relative_path.is_empty() {
                name.to_string()
            } else {
                format!("{relative_path}/{name}")
            };
            if node.get("children").and_then(|c| c.as_object()).is_some() {
                collect_files(node, &child_path, account_token, files, pending);
            } else {
                pending.push_back((id.to_string(), child_path));
            }
        }
    }
}

async fn fetch_contents(
    content_id: &str,
    token: &mut String,
    ctx: &ResolveContext,
) -> Result<serde_json::Value, String> {
    let url = format!(
        "{}/contents/{}?contentFilter=&page=1&pageSize=1000&sortField=createTime&sortDirection=-1&maxdepth=1",
        ctx.gofile_api_base.trim_end_matches('/'),
        content_id
    );
    let salt = if ctx.gofile_wt_salt.trim().is_empty() {
        DEFAULT_GOFILE_WT_SALT
    } else {
        ctx.gofile_wt_salt.trim()
    };

    let rate_delays_ms = [2000u64, 5000, 10000];
    let mut rate_attempt = 0usize;
    let mut window_offset: i64 = 0;
    let mut window_retried = false;
    let mut token_retried = false;

    for attempt in 0..6 {
        if ctx.cancel.is_cancelled() {
            return Err("Gofile resolution cancelled".to_string());
        }
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64
            + window_offset * WEBSITE_TOKEN_WINDOW_SECS;
        let wt = compute_website_token(
            DEFAULT_GOFILE_USER_AGENT,
            DEFAULT_GOFILE_LANGUAGE,
            token,
            now_secs,
            salt,
        );

        let resp = match ctx
            .client
            .get(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("X-Website-Token", wt)
            .header("X-BL", DEFAULT_GOFILE_LANGUAGE)
            .header("Cookie", format!("accountToken={token}"))
            .header("Origin", "https://gofile.io")
            .header("Referer", "https://gofile.io/")
            .header("User-Agent", DEFAULT_GOFILE_USER_AGENT)
            .timeout(Duration::from_secs(25))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                if attempt < 2 {
                    tokio::time::sleep(Duration::from_millis(500 * (attempt as u64 + 1))).await;
                    continue;
                }
                return Err(format!("Could not reach Gofile API ({e})"));
            }
        };

        let status_code = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        let env: serde_json::Value = serde_json::from_str(&body).unwrap_or(serde_json::Value::Null);
        let api_status = env.get("status").and_then(|s| s.as_str()).unwrap_or("");

        if api_status == "ok" {
            let Some(data) = env.get("data") else {
                return Err("Gofile response missing data field".to_string());
            };
            return Ok(data.clone());
        }
        if api_status == "error-rateLimit" && rate_attempt < rate_delays_ms.len() {
            tokio::select! {
                _ = ctx.cancel.cancelled() => return Err("Gofile resolution cancelled".to_string()),
                _ = tokio::time::sleep(Duration::from_millis(rate_delays_ms[rate_attempt])) => {}
            }
            rate_attempt += 1;
            continue;
        }
        if api_status == "error-notPremium" && !window_retried {
            window_retried = true;
            window_offset = -1;
            continue;
        }
        if (api_status == "error-token" || api_status == "error-accountId")
            && !token_retried
            && ctx
                .gofile_token
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            token_retried = true;
            let _ = std::fs::remove_file(account_store_path(&ctx.app_dir));
            *token = ensure_account_token(ctx).await?;
            continue;
        }
        if !api_status.is_empty() {
            return Err(format!("Gofile error: {api_status}"));
        }
        if attempt < 2 && status_code >= 500 {
            tokio::time::sleep(Duration::from_millis(500 * (attempt as u64 + 1))).await;
            continue;
        }
        return Err(format!("Gofile API answered HTTP {status_code}"));
    }

    Err("Gofile listing failed after retries".to_string())
}

pub struct GofileResolver;

impl ShareResolver for GofileResolver {
    fn name(&self) -> &'static str {
        "Gofile"
    }

    fn can_resolve(&self, url: &str) -> bool {
        is_share_url(url)
    }

    fn resolve<'a>(&'a self, url: &'a str, ctx: &'a ResolveContext) -> ResolveFuture<'a> {
        Box::pin(async move {
            let content_id = try_get_content_id(url)
                .ok_or_else(|| "Not a Gofile share link (expected /d/<id>)".to_string())?;
            let mut token = ensure_account_token(ctx).await?;
            let mut files = Vec::new();
            let mut pending = VecDeque::new();
            pending.push_back((content_id.clone(), String::new()));

            let mut title = content_id.clone();
            let mut depth = 0usize;
            while !pending.is_empty()
                && depth <= NESTED_FOLDER_DEPTH_LIMIT
                && files.len() < MAX_FILES_PER_SHARE
            {
                let level_count = pending.len();
                for _ in 0..level_count {
                    let Some((cid, rel)) = pending.pop_front() else {
                        break;
                    };
                    let data = fetch_contents(&cid, &mut token, ctx).await?;
                    if depth == 0 {
                        if let Some(name) = data.get("name").and_then(|v| v.as_str()) {
                            if !name.trim().is_empty() {
                                title = name.trim().to_string();
                            }
                        }
                    }
                    collect_files(&data, &rel, &token, &mut files, &mut pending);
                }
                depth += 1;
            }

            if files.is_empty() {
                return Err("That Gofile share contains no downloadable files.".to_string());
            }

            Ok(ResolveResult {
                provider: "Gofile".to_string(),
                source_url: url.to_string(),
                title,
                files,
            })
        })
    }
}
