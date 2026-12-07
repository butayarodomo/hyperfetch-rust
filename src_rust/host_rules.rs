//! Per-host rules matching (wildcard `*.example.com`, exact, glob) and policy resolution.

use url::Url;

use crate::models::HostRule;

/// Resolved overrides for a URL matching a configured [`HostRule`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EffectiveHostPolicy {
    pub max_connections: Option<i32>,
    pub speed_limit_kbps: Option<i32>,
    pub auth_header: Option<String>,
    pub proxy_url: Option<String>,
    pub matched_pattern: Option<String>,
}

/// Returns `true` when `host` matches `pattern` (case-insensitive).
///
/// Supports:
/// - Exact host (`cdn.example.com`)
/// - Subdomain wildcard (`*.example.com` matches `sub.example.com`, `a.b.example.com`, and `example.com`)
/// - General glob wildcards (`*` and `?`)
pub fn host_matches_pattern(host: &str, pattern: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    let p = pattern.trim().to_ascii_lowercase();
    if h.is_empty() || p.is_empty() {
        return false;
    }
    if let Some(root) = p.strip_prefix("*.") {
        if root.is_empty() {
            return false;
        }
        if !root.contains('*') && !root.contains('?') {
            return h == root || h.ends_with(&format!(".{root}"));
        }
    }
    glob_match(&p, &h)
}

fn glob_match(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn specificity_score(pattern: &str) -> (u8, usize) {
    let clean = pattern.trim();
    let has_wild = clean.contains('*') || clean.contains('?');
    let literal_chars = clean.chars().filter(|c| *c != '*' && *c != '?').count();
    (if has_wild { 0 } else { 1 }, literal_chars)
}

/// Find the highest-specificity [`HostRule`] matching `url`'s host.
pub fn resolve_host_policy(url_str: &str, rules: &[HostRule]) -> EffectiveHostPolicy {
    let Ok(parsed) = Url::parse(url_str.trim()) else {
        return EffectiveHostPolicy::default();
    };
    let Some(host) = parsed.host_str() else {
        return EffectiveHostPolicy::default();
    };

    let mut best: Option<&HostRule> = None;
    let mut best_score = (0u8, 0usize);

    for rule in rules {
        if !host_matches_pattern(host, &rule.host_pattern) {
            continue;
        }
        let score = specificity_score(&rule.host_pattern);
        if best.is_none() || score > best_score {
            best = Some(rule);
            best_score = score;
        }
    }

    let Some(rule) = best else {
        return EffectiveHostPolicy::default();
    };

    EffectiveHostPolicy {
        max_connections: (rule.max_connections > 0).then(|| rule.max_connections.clamp(1, 32)),
        speed_limit_kbps: (rule.speed_limit_kbps > 0).then_some(rule.speed_limit_kbps),
        auth_header: rule
            .auth_header
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        proxy_url: rule
            .proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        matched_pattern: Some(rule.host_pattern.clone()),
    }
}
