//! Batch URL pattern expansion (`[01-10]`, `[a-z]`) and `.txt` / `.ef2` import.

use crate::app::manager::CaptureRequest;

/// Hard cap on batch queue size to prevent accidental flooding.
pub const MAX_BATCH_URLS: usize = 500;

/// Find the byte index where the URL path/query/fragment starts so IPv6 host literals
/// like `http://[::1]:8080/part-[01-03].bin` are not mistaken for `[range]` expressions.
fn pattern_scan_offset(s: &str) -> usize {
    if let Some(scheme_sep) = s.find("://") {
        let after_scheme = scheme_sep + 3;
        if let Some(rel_end) = s[after_scheme..].find(['/', '?', '#']) {
            return after_scheme + rel_end;
        }
        return s.len();
    }
    0
}

fn has_http_scheme(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 7 && b[..7].eq_ignore_ascii_case(b"http://"))
        || (b.len() >= 8 && b[..8].eq_ignore_ascii_case(b"https://"))
}

/// Expand a URL pattern containing `[01-10]` or `[a-z]`/`[A-Z]` range brackets
/// (optional `:step`, e.g. `[00-10:2]`). Supports multiple brackets (Cartesian product)
/// capped at `max_urls`, while preserving IPv6 authority brackets (`http://[::1]:8080/...`).
pub fn expand_pattern(pattern: &str, max_urls: usize) -> Result<Vec<String>, String> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let cap = max_urls.clamp(1, MAX_BATCH_URLS);

    let scan_from = pattern_scan_offset(trimmed);
    let Some(rel_open) = trimmed[scan_from..].find('[') else {
        return Ok(vec![trimmed.to_string()]);
    };
    let open = scan_from + rel_open;
    let Some(rel_close) = trimmed[open + 1..].find(']') else {
        return Ok(vec![trimmed.to_string()]);
    };
    let close = open + 1 + rel_close;
    let prefix = &trimmed[..open];
    let spec = &trimmed[open + 1..close];
    let suffix = &trimmed[close + 1..];

    let values = parse_range_spec(spec)?;
    let rest_expanded = expand_pattern(suffix, cap)?;

    let mut out = Vec::new();
    for v in values {
        for tail in &rest_expanded {
            if out.len() >= cap {
                return Ok(out);
            }
            out.push(format!("{prefix}{v}{tail}"));
        }
    }
    Ok(out)
}

fn parse_range_spec(spec: &str) -> Result<Vec<String>, String> {
    let (range_part, step) = match spec.split_once(':') {
        Some((r, s)) => {
            let st: usize = s
                .trim()
                .parse()
                .map_err(|_| format!("Invalid range step ':{s}' in [{spec}]"))?;
            if st == 0 {
                return Err("Range step cannot be 0".to_string());
            }
            (r.trim(), st)
        }
        None => (spec.trim(), 1usize),
    };

    let Some((start_s, end_s)) = range_part.split_once('-') else {
        return Err(format!("Invalid range expression [{spec}]"));
    };
    let start_s = start_s.trim();
    let end_s = end_s.trim();

    if start_s.len() == 1 && end_s.len() == 1 {
        let a = start_s.chars().next().unwrap();
        let b = end_s.chars().next().unwrap();
        if a.is_ascii_alphabetic()
            && b.is_ascii_alphabetic()
            && a.is_ascii_lowercase() == b.is_ascii_lowercase()
        {
            let mut out = Vec::new();
            let (lo, hi) = (a as u8, b as u8);
            if lo <= hi {
                let mut cur = lo;
                while cur <= hi {
                    out.push((cur as char).to_string());
                    if out.len() >= MAX_BATCH_URLS {
                        break;
                    }
                    cur = cur.saturating_add(step as u8);
                    if cur == u8::MAX {
                        break;
                    }
                }
            } else {
                let mut cur = lo;
                while cur >= hi {
                    out.push((cur as char).to_string());
                    if out.len() >= MAX_BATCH_URLS || cur < hi + step as u8 {
                        break;
                    }
                    cur -= step as u8;
                }
            }
            return Ok(out);
        }
    }

    let start: i64 = start_s
        .parse()
        .map_err(|_| format!("Invalid numeric range start '{start_s}' in [{spec}]"))?;
    let end: i64 = end_s
        .parse()
        .map_err(|_| format!("Invalid numeric range end '{end_s}' in [{spec}]"))?;
    let width = if (start_s.starts_with('0') && start_s.len() > 1)
        || (end_s.starts_with('0') && end_s.len() > 1)
    {
        start_s.len().max(end_s.len())
    } else {
        0
    };

    let mut out = Vec::new();
    let step_i = step as i64;
    if start <= end {
        let mut cur = start;
        while cur <= end {
            out.push(format_num(cur, width));
            if out.len() >= MAX_BATCH_URLS {
                break;
            }
            cur = cur.saturating_add(step_i);
        }
    } else {
        let mut cur = start;
        while cur >= end {
            out.push(format_num(cur, width));
            if out.len() >= MAX_BATCH_URLS {
                break;
            }
            cur = cur.saturating_sub(step_i);
        }
    }
    Ok(out)
}

fn format_num(val: i64, width: usize) -> String {
    if width > 0 && val >= 0 {
        format!("{val:0width$}")
    } else {
        val.to_string()
    }
}

/// Parse newline-separated URLs (ignoring blank lines and `#` comments), expanding patterns
/// and capping at `max_urls.min(MAX_BATCH_URLS)`.
pub fn parse_txt_urls(content: &str, max_urls: usize) -> Vec<String> {
    let cap = max_urls.clamp(1, MAX_BATCH_URLS);
    let mut out = Vec::new();
    for line in content.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Ok(expanded) = expand_pattern(t, cap - out.len()) {
            for u in expanded {
                if has_http_scheme(&u) {
                    out.push(u);
                    if out.len() >= cap {
                        return out;
                    }
                }
            }
        }
    }
    out
}

/// Parse IDM `.ef2` export blocks (`<\n url \n cookie: ... \n referer: ... \n>`).
pub fn parse_ef2_entries(content: &str, max_urls: usize) -> Vec<CaptureRequest> {
    let cap = max_urls.clamp(1, MAX_BATCH_URLS);
    let mut out = Vec::new();
    let mut in_block = false;
    let mut current: Option<CaptureRequest> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line == "<" {
            in_block = true;
            current = Some(CaptureRequest::default());
            continue;
        }
        if line == ">" {
            if let Some(req) = current.take() {
                if !req.url.trim().is_empty() {
                    out.push(req);
                    if out.len() >= cap {
                        break;
                    }
                }
            }
            in_block = false;
            continue;
        }
        if !in_block || line.is_empty() {
            continue;
        }
        let Some(req) = current.as_mut() else {
            continue;
        };
        if req.url.is_empty() && has_http_scheme(line) {
            req.url = line.to_string();
        } else if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            match key.as_str() {
                "cookie" | "cookies" => req.cookies = Some(val),
                "referer" => req.referer = Some(val),
                "user-agent" => req.user_agent = Some(val),
                "filename" | "file" => req.file_name = Some(val),
                _ => req.headers.push((k.trim().to_string(), val)),
            }
        }
    }
    out
}
