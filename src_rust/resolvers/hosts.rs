//! Share resolvers for Pixeldrain (file & album), Google Drive, MediaFire,
//! GitHub Releases, and Hugging Face.

use url::Url;

use super::{ResolveContext, ResolveFuture, ResolveResult, ResolvedFile, ShareResolver};

// ---------------------------------------------------------------------------
// Pixeldrain (/u/<id> and /l/<id>)
// ---------------------------------------------------------------------------

pub struct PixeldrainResolver;

fn pixeldrain_kind_and_id(url_str: &str) -> Option<(char, String)> {
    let uri = Url::parse(url_str.trim()).ok()?;
    let host = uri.host_str()?.to_ascii_lowercase();
    if host != "pixeldrain.com" && !host.ends_with(".pixeldrain.com") {
        return None;
    }
    let segs: Vec<&str> = uri.path().trim_matches('/').split('/').collect();
    if segs.len() >= 2 && (segs[0] == "u" || segs[0] == "l") && !segs[1].is_empty() {
        return Some((segs[0].chars().next().unwrap(), segs[1].to_string()));
    }
    None
}

impl ShareResolver for PixeldrainResolver {
    fn name(&self) -> &'static str {
        "Pixeldrain"
    }

    fn can_resolve(&self, url: &str) -> bool {
        pixeldrain_kind_and_id(url).is_some()
    }

    fn resolve<'a>(&'a self, url: &'a str, ctx: &'a ResolveContext) -> ResolveFuture<'a> {
        Box::pin(async move {
            let (kind, id) = pixeldrain_kind_and_id(url)
                .ok_or_else(|| "Invalid Pixeldrain URL".to_string())?;
            let base = ctx.pixeldrain_api_base.trim_end_matches('/');

            if kind == 'u' {
                let info_url = format!("{base}/api/file/{id}/info");
                let resp = ctx
                    .client
                    .get(&info_url)
                    .send()
                    .await
                    .map_err(|e| format!("Pixeldrain info error: {e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("Pixeldrain API HTTP {}", resp.status().as_u16()));
                }
                let body = resp
                    .text()
                    .await
                    .map_err(|e| format!("Pixeldrain read error: {e}"))?;
                let info: serde_json::Value = serde_json::from_str(&body)
                    .map_err(|e| format!("Pixeldrain JSON error: {e}"))?;
                let name = info
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&id)
                    .to_string();
                let size = info.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
                let hash = info
                    .get("hash_sha256")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|h| format!("sha256:{h}"));

                return Ok(ResolveResult {
                    provider: "Pixeldrain".to_string(),
                    source_url: url.to_string(),
                    title: name.clone(),
                    files: vec![ResolvedFile {
                        name,
                        relative_path: String::new(),
                        size,
                        expected_hash: hash,
                        direct_url: format!("{base}/api/file/{id}?download"),
                        headers: Vec::new(),
                    }],
                });
            }

            let list_url = format!("{base}/api/list/{id}");
            let resp = ctx
                .client
                .get(&list_url)
                .send()
                .await
                .map_err(|e| format!("Pixeldrain list error: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("Pixeldrain album API HTTP {}", resp.status().as_u16()));
            }
            let body = resp
                .text()
                .await
                .map_err(|e| format!("Pixeldrain album read error: {e}"))?;
            let list: serde_json::Value = serde_json::from_str(&body)
                .map_err(|e| format!("Pixeldrain album JSON error: {e}"))?;
            let title = list
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(&id)
                .to_string();
            let arr = list
                .get("files")
                .and_then(|v| v.as_array())
                .ok_or_else(|| "Pixeldrain album has no files array".to_string())?;
            let mut files = Vec::with_capacity(arr.len());
            for entry in arr {
                let fid = entry.get("id").and_then(|v| v.as_str()).unwrap_or("");
                if fid.is_empty() {
                    continue;
                }
                let name = entry
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(fid)
                    .to_string();
                let size = entry.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
                let hash = entry
                    .get("hash_sha256")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|h| format!("sha256:{h}"));
                files.push(ResolvedFile {
                    name,
                    relative_path: String::new(),
                    size,
                    expected_hash: hash,
                    direct_url: format!("{base}/api/file/{fid}?download"),
                    headers: Vec::new(),
                });
            }
            if files.is_empty() {
                return Err("Pixeldrain album is empty".to_string());
            }
            Ok(ResolveResult {
                provider: "Pixeldrain".to_string(),
                source_url: url.to_string(),
                title,
                files,
            })
        })
    }
}

// ---------------------------------------------------------------------------
// Google Drive
// ---------------------------------------------------------------------------

pub struct GoogleDriveResolver;

pub fn extract_gdrive_file_id(url_str: &str) -> Option<String> {
    let uri = Url::parse(url_str.trim()).ok()?;
    let host = uri.host_str()?.to_ascii_lowercase();
    if host != "drive.google.com" && host != "docs.google.com" {
        return None;
    }
    let segs: Vec<&str> = uri.path().trim_matches('/').split('/').collect();
    if let Some(pos) = segs.iter().position(|&s| s == "d") {
        if let Some(id) = segs.get(pos + 1).filter(|s| !s.is_empty()) {
            return Some((*id).to_string());
        }
    }
    for (k, v) in uri.query_pairs() {
        if k == "id" && !v.trim().is_empty() {
            return Some(v.trim().to_string());
        }
    }
    None
}

impl ShareResolver for GoogleDriveResolver {
    fn name(&self) -> &'static str {
        "GoogleDrive"
    }

    fn can_resolve(&self, url: &str) -> bool {
        extract_gdrive_file_id(url).is_some()
    }

    fn resolve<'a>(&'a self, url: &'a str, ctx: &'a ResolveContext) -> ResolveFuture<'a> {
        Box::pin(async move {
            let id = extract_gdrive_file_id(url)
                .ok_or_else(|| "Could not extract Google Drive file ID".to_string())?;
            let direct =
                format!("https://drive.usercontent.google.com/download?id={id}&export=download&confirm=t");

            let mut final_url = direct.clone();
            let mut name = format!("gdrive_{id}");
            if let Ok(resp) = ctx.client.get(&direct).send().await {
                let ct = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ct.contains("text/html") {
                    let body = resp.text().await.unwrap_or_default();
                    if let Some(confirm) = extract_hidden_input(&body, "confirm") {
                        let uuid = extract_hidden_input(&body, "uuid")
                            .map(|u| format!("&uuid={u}"))
                            .unwrap_or_default();
                        final_url = format!(
                            "https://drive.usercontent.google.com/download?id={id}&export=download&confirm={confirm}{uuid}"
                        );
                    }
                    if let Some(title) = extract_tag_attr_text(&body, "uc-name-size") {
                        if !title.is_empty() {
                            name = title;
                        }
                    }
                }
            }

            Ok(ResolveResult {
                provider: "GoogleDrive".to_string(),
                source_url: url.to_string(),
                title: name.clone(),
                files: vec![ResolvedFile {
                    name,
                    relative_path: String::new(),
                    size: 0,
                    expected_hash: None,
                    direct_url: final_url,
                    headers: Vec::new(),
                }],
            })
        })
    }
}

fn extract_hidden_input(html: &str, name: &str) -> Option<String> {
    let needle = format!("name=\"{name}\"");
    let idx = html.find(&needle)?;
    let window = &html[idx..html.len().min(idx + 256)];
    let v_idx = window.find("value=\"")?;
    let rest = &window[v_idx + 7..];
    let end = rest.find('"')?;
    let val = rest[..end].trim();
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

fn extract_tag_attr_text(html: &str, class_needle: &str) -> Option<String> {
    let idx = html.find(class_needle)?;
    let rest = &html[idx..html.len().min(idx + 512)];
    let gt = rest.find('>')?;
    let after = &rest[gt + 1..];
    let lt = after.find('<')?;
    let text = after[..lt].trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

// ---------------------------------------------------------------------------
// MediaFire
// ---------------------------------------------------------------------------

pub struct MediaFireResolver;

fn is_mediafire_share_url(url_str: &str) -> bool {
    let Ok(uri) = Url::parse(url_str.trim()) else {
        return false;
    };
    let Some(host) = uri.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    if h != "mediafire.com" && !h.ends_with(".mediafire.com") {
        return false;
    }
    let path = uri.path().to_ascii_lowercase();
    path.starts_with("/file/") || path.starts_with("/download/")
}

pub fn extract_mediafire_direct_link(html: &str) -> Option<String> {
    if let Some(pos) = html.find("id=\"downloadButton\"") {
        let slice = &html[pos.saturating_sub(256)..html.len().min(pos + 512)];
        if let Some(hpos) = slice.find("href=\"") {
            let rest = &slice[hpos + 6..];
            if let Some(end) = rest.find('"') {
                let href = rest[..end].trim();
                if href.starts_with("http://") || href.starts_with("https://") {
                    return Some(href.to_string());
                }
            }
        }
    }
    if let Some(pos) = html.find("data-scrambled-url=\"") {
        let rest = &html[pos + 20..];
        if let Some(end) = rest.find('"') {
            if let Ok(decoded) =
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &rest[..end])
            {
                if let Ok(s) = String::from_utf8(decoded) {
                    if s.starts_with("http://") || s.starts_with("https://") {
                        return Some(s);
                    }
                }
            }
        }
    }
    None
}

impl ShareResolver for MediaFireResolver {
    fn name(&self) -> &'static str {
        "MediaFire"
    }

    fn can_resolve(&self, url: &str) -> bool {
        is_mediafire_share_url(url)
    }

    fn resolve<'a>(&'a self, url: &'a str, ctx: &'a ResolveContext) -> ResolveFuture<'a> {
        Box::pin(async move {
            let resp = ctx
                .client
                .get(url)
                .send()
                .await
                .map_err(|e| format!("MediaFire fetch error: {e}"))?;
            let html = resp
                .text()
                .await
                .map_err(|e| format!("MediaFire read error: {e}"))?;
            let direct = extract_mediafire_direct_link(&html)
                .ok_or_else(|| "Could not find MediaFire direct download link".to_string())?;
            let name = Url::parse(&direct)
                .ok()
                .map(|u| crate::format::extract_file_name_from_uri(&u))
                .unwrap_or_else(|| "mediafire_download.bin".to_string());
            Ok(ResolveResult {
                provider: "MediaFire".to_string(),
                source_url: url.to_string(),
                title: name.clone(),
                files: vec![ResolvedFile {
                    name,
                    relative_path: String::new(),
                    size: 0,
                    expected_hash: None,
                    direct_url: direct,
                    headers: vec![("Referer".to_string(), url.to_string())],
                }],
            })
        })
    }
}

// ---------------------------------------------------------------------------
// GitHub Releases
// ---------------------------------------------------------------------------

pub struct GitHubReleasesResolver;

fn parse_github_release_target(url_str: &str) -> Option<(String, String, Option<String>)> {
    let uri = Url::parse(url_str.trim()).ok()?;
    let host = uri.host_str()?.to_ascii_lowercase();
    if host != "github.com" && host != "www.github.com" {
        return None;
    }
    let segs: Vec<&str> = uri.path().trim_matches('/').split('/').collect();
    if segs.len() < 3 || segs[2] != "releases" {
        return None;
    }
    // Exclude direct binary download links (`/releases/download/<tag>/<file>`).
    if segs.get(3) == Some(&"download") {
        return None;
    }
    let owner = segs[0].to_string();
    let repo = segs[1].to_string();
    let tag = if segs.get(3) == Some(&"tag") && segs.get(4).is_some() {
        Some(segs[4].to_string())
    } else {
        None
    };
    Some((owner, repo, tag))
}

impl ShareResolver for GitHubReleasesResolver {
    fn name(&self) -> &'static str {
        "GitHubReleases"
    }

    fn can_resolve(&self, url: &str) -> bool {
        parse_github_release_target(url).is_some()
    }

    fn resolve<'a>(&'a self, url: &'a str, ctx: &'a ResolveContext) -> ResolveFuture<'a> {
        Box::pin(async move {
            let (owner, repo, tag) = parse_github_release_target(url)
                .ok_or_else(|| "Invalid GitHub Releases URL".to_string())?;
            let api_base = ctx.github_api_base.trim_end_matches('/');
            let endpoint = match tag {
                Some(t) => format!("{api_base}/repos/{owner}/{repo}/releases/tags/{t}"),
                None => format!("{api_base}/repos/{owner}/{repo}/releases/latest"),
            };
            let resp = ctx
                .client
                .get(&endpoint)
                .header("User-Agent", concat!("Hyperfetch/", env!("CARGO_PKG_VERSION")))
                .header("Accept", "application/vnd.github+json")
                .send()
                .await
                .map_err(|e| format!("GitHub API error: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("GitHub API HTTP {}", resp.status().as_u16()));
            }
            let body = resp
                .text()
                .await
                .map_err(|e| format!("GitHub API read error: {e}"))?;
            let json: serde_json::Value = serde_json::from_str(&body)
                .map_err(|e| format!("GitHub API JSON error: {e}"))?;
            let title = json
                .get("tag_name")
                .and_then(|v| v.as_str())
                .unwrap_or("release")
                .to_string();
            let assets = json
                .get("assets")
                .and_then(|v| v.as_array())
                .ok_or_else(|| "GitHub release contains no assets".to_string())?;
            let mut files = Vec::new();
            for asset in assets {
                let Some(dl) = asset.get("browser_download_url").and_then(|v| v.as_str()) else {
                    continue;
                };
                let name = asset
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("asset.bin")
                    .to_string();
                let size = asset.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
                let digest = asset
                    .get("digest")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                files.push(ResolvedFile {
                    name,
                    relative_path: String::new(),
                    size,
                    expected_hash: digest,
                    direct_url: dl.to_string(),
                    headers: Vec::new(),
                });
            }
            if files.is_empty() {
                return Err("GitHub release has zero downloadable assets".to_string());
            }
            Ok(ResolveResult {
                provider: "GitHubReleases".to_string(),
                source_url: url.to_string(),
                title,
                files,
            })
        })
    }
}

// ---------------------------------------------------------------------------
// Hugging Face (/blob/ -> /resolve/)
// ---------------------------------------------------------------------------

pub struct HuggingFaceResolver;

pub fn rewrite_huggingface_url(url_str: &str) -> Option<(String, String)> {
    let uri = Url::parse(url_str.trim()).ok()?;
    let host = uri.host_str()?.to_ascii_lowercase();
    if host != "huggingface.co" && host != "www.huggingface.co" {
        return None;
    }
    let path = uri.path();
    let rewritten_path = if path.contains("/blob/") {
        path.replacen("/blob/", "/resolve/", 1)
    } else if path.contains("/resolve/") {
        path.to_string()
    } else {
        return None;
    };
    let mut out = uri.clone();
    out.set_path(&rewritten_path);
    if !out.query_pairs().any(|(k, _)| k == "download") {
        out.query_pairs_mut().append_pair("download", "true");
    }
    let name = crate::format::extract_file_name_from_uri(&out);
    Some((out.to_string(), name))
}

impl ShareResolver for HuggingFaceResolver {
    fn name(&self) -> &'static str {
        "HuggingFace"
    }

    fn can_resolve(&self, url: &str) -> bool {
        rewrite_huggingface_url(url).is_some()
    }

    fn resolve<'a>(&'a self, url: &'a str, _ctx: &'a ResolveContext) -> ResolveFuture<'a> {
        Box::pin(async move {
            let (direct_url, name) = rewrite_huggingface_url(url)
                .ok_or_else(|| "Not a Hugging Face file URL".to_string())?;
            Ok(ResolveResult {
                provider: "HuggingFace".to_string(),
                source_url: url.to_string(),
                title: name.clone(),
                files: vec![ResolvedFile {
                    name,
                    relative_path: String::new(),
                    size: 0,
                    expected_hash: None,
                    direct_url,
                    headers: Vec::new(),
                }],
            })
        })
    }
}
