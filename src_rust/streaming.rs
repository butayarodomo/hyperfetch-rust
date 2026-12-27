//! Native HLS (`.m3u8`) parser, sequential segment downloader with pure-Rust
//! AES-128-CBC decryption, and optional `yt-dlp` fallback for video pages.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::Client;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::format;
use crate::integrity::{Durability, FileHasher, HashAlgorithmKind};
use crate::limiter::{throttle_some_combined, TokenBucketLimiter};
use crate::models::{status, DownloadItem};
use crate::storage::StorageManager;

/// Parsed `.m3u8` variant entry from a master playlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HlsVariant {
    pub bandwidth: u64,
    pub resolution: Option<String>,
    pub url: String,
}

/// Segment encryption descriptor (`#EXT-X-KEY`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HlsKey {
    pub method: String,
    pub uri: String,
    pub iv: Option<[u8; 16]>,
}

/// Parsed HLS segment from a media playlist.
#[derive(Clone, Debug, PartialEq)]
pub struct HlsSegment {
    pub sequence: u64,
    pub duration_secs: f64,
    pub url: String,
    pub key: Option<HlsKey>,
}

/// Parsed `.m3u8` playlist (either master variant list or media segments).
#[derive(Clone, Debug, PartialEq)]
pub enum HlsPlaylist {
    Master { variants: Vec<HlsVariant> },
    Media {
        media_sequence: u64,
        segments: Vec<HlsSegment>,
    },
}

pub fn is_hls_url(url_str: &str) -> bool {
    let Ok(uri) = Url::parse(url_str.trim()) else {
        return false;
    };
    uri.path().to_ascii_lowercase().ends_with(".m3u8")
}

pub fn is_video_page_url(url_str: &str) -> bool {
    let Ok(uri) = Url::parse(url_str.trim()) else {
        return false;
    };
    let Some(host) = uri.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    h.contains("youtube.com")
        || h == "youtu.be"
        || h.contains("vimeo.com")
        || h.contains("twitch.tv")
        || h.contains("dailymotion.com")
        || h.contains("tiktok.com")
}

fn resolve_relative_url(base: &Url, rel: &str) -> Result<String, String> {
    let r = rel.trim();
    if r.starts_with("http://") || r.starts_with("https://") {
        return Ok(r.to_string());
    }
    base.join(r)
        .map(|u| u.to_string())
        .map_err(|e| format!("Invalid HLS URL '{r}': {e}"))
}

fn parse_attr_list(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else {
            break;
        };
        let key = rest[..eq].trim().to_ascii_uppercase();
        rest = rest[eq + 1..].trim_start();
        let val = if let Some(after_quote) = rest.strip_prefix('"') {
            if let Some(end_q) = after_quote.find('"') {
                let v = &after_quote[..end_q];
                rest = after_quote[end_q + 1..].trim_start_matches([',', ' ']);
                v.to_string()
            } else {
                rest = "";
                after_quote.to_string()
            }
        } else if let Some(comma) = rest.find(',') {
            let v = rest[..comma].trim();
            rest = rest[comma + 1..].trim_start();
            v.to_string()
        } else {
            let v = rest.trim();
            rest = "";
            v.to_string()
        };
        map.insert(key, val);
    }
    map
}

fn parse_hex_iv(raw: &str) -> Option<[u8; 16]> {
    let trimmed = raw.trim();
    let cleaned = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if cleaned.is_empty() || cleaned.len() > 32 || !cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // RFC 8216 §4.3.2.4: 128-bit hexadecimal-sequence may omit leading zeros (e.g. `0x1`).
    let mut padded = [b'0'; 32];
    padded[32 - cleaned.len()..].copy_from_slice(cleaned.as_bytes());
    let padded_str = std::str::from_utf8(&padded).ok()?;
    let bytes = hex::decode(padded_str).ok()?;
    let mut out = [0u8; 16];
    out.copy_from_slice(&bytes);
    Some(out)
}

/// Parse an M3U8 playlist (master or media).
pub fn parse_m3u8(content: &str, base_url: &str) -> Result<HlsPlaylist, String> {
    let base = Url::parse(base_url).map_err(|e| format!("Invalid playlist base URL: {e}"))?;
    let lines: Vec<&str> = content.lines().map(str::trim).collect();

    if lines.iter().any(|l| l.starts_with("#EXT-X-STREAM-INF:")) {
        let mut variants = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            if let Some(attr_str) = lines[i].strip_prefix("#EXT-X-STREAM-INF:") {
                let attrs = parse_attr_list(attr_str);
                let bw = attrs
                    .get("BANDWIDTH")
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                let res = attrs.get("RESOLUTION").cloned();
                let mut j = i + 1;
                while j < lines.len() && (lines[j].is_empty() || lines[j].starts_with('#')) {
                    j += 1;
                }
                if j < lines.len() {
                    let u = resolve_relative_url(&base, lines[j])?;
                    variants.push(HlsVariant {
                        bandwidth: bw,
                        resolution: res,
                        url: u,
                    });
                }
                i = j + 1;
                continue;
            }
            i += 1;
        }
        if variants.is_empty() {
            return Err("Master HLS playlist contains no variants".to_string());
        }
        return Ok(HlsPlaylist::Master { variants });
    }

    let mut media_sequence: u64 = 0;
    let mut current_key: Option<HlsKey> = None;
    let mut pending_duration: f64 = 0.0;
    let mut segments = Vec::new();
    let mut next_seq: u64 = 0;

    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some(seq_str) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            media_sequence = seq_str.trim().parse::<u64>().unwrap_or(0);
            next_seq = media_sequence;
            continue;
        }
        if let Some(key_str) = line.strip_prefix("#EXT-X-KEY:") {
            let attrs = parse_attr_list(key_str);
            let method = attrs
                .get("METHOD")
                .map(|m| m.to_ascii_uppercase())
                .unwrap_or_else(|| "NONE".to_string());
            if method == "NONE" {
                current_key = None;
            } else if let Some(uri) = attrs.get("URI") {
                let resolved_uri = resolve_relative_url(&base, uri)?;
                let iv = attrs.get("IV").and_then(|s| parse_hex_iv(s));
                current_key = Some(HlsKey {
                    method,
                    uri: resolved_uri,
                    iv,
                });
            }
            continue;
        }
        if let Some(inf) = line.strip_prefix("#EXTINF:") {
            let dur_part = inf.split(',').next().unwrap_or("0").trim();
            pending_duration = dur_part.parse::<f64>().unwrap_or(0.0);
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let seg_url = resolve_relative_url(&base, line)?;
        segments.push(HlsSegment {
            sequence: next_seq,
            duration_secs: pending_duration,
            url: seg_url,
            key: current_key.clone(),
        });
        next_seq += 1;
        pending_duration = 0.0;
    }

    if segments.is_empty() {
        return Err("HLS media playlist contains no segments".to_string());
    }
    Ok(HlsPlaylist::Media {
        media_sequence,
        segments,
    })
}

pub fn select_best_variant(variants: &[HlsVariant]) -> Option<&HlsVariant> {
    variants.iter().max_by_key(|v| v.bandwidth)
}

// ---------------------------------------------------------------------------
// Pure-Rust FIPS-197 AES-128-CBC decryption (for HLS AES-128 segments)
// ---------------------------------------------------------------------------

#[rustfmt::skip]
const SBOX: [u8; 256] = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
];

#[rustfmt::skip]
const INV_SBOX: [u8; 256] = [
    0x52,0x09,0x6a,0xd5,0x30,0x36,0xa5,0x38,0xbf,0x40,0xa3,0x9e,0x81,0xf3,0xd7,0xfb,
    0x7c,0xe3,0x39,0x82,0x9b,0x2f,0xff,0x87,0x34,0x8e,0x43,0x44,0xc4,0xde,0xe9,0xcb,
    0x54,0x7b,0x94,0x32,0xa6,0xc2,0x23,0x3d,0xee,0x4c,0x95,0x0b,0x42,0xfa,0xc3,0x4e,
    0x08,0x2e,0xa1,0x66,0x28,0xd9,0x24,0xb2,0x76,0x5b,0xa2,0x49,0x6d,0x8b,0xd1,0x25,
    0x72,0xf8,0xf6,0x64,0x86,0x68,0x98,0x16,0xd4,0xa4,0x5c,0xcc,0x5d,0x65,0xb6,0x92,
    0x6c,0x70,0x48,0x50,0xfd,0xed,0xb9,0xda,0x5e,0x15,0x46,0x57,0xa7,0x8d,0x9d,0x84,
    0x90,0xd8,0xab,0x00,0x8c,0xbc,0xd3,0x0a,0xf7,0xe4,0x58,0x05,0xb8,0xb3,0x45,0x06,
    0xd0,0x2c,0x1e,0x8f,0xca,0x3f,0x0f,0x02,0xc1,0xaf,0xbd,0x03,0x01,0x13,0x8a,0x6b,
    0x3a,0x91,0x11,0x41,0x4f,0x67,0xdc,0xea,0x97,0xf2,0xcf,0xce,0xf0,0xb4,0xe6,0x73,
    0x96,0xac,0x74,0x22,0xe7,0xad,0x35,0x85,0xe2,0xf9,0x37,0xe8,0x1c,0x75,0xdf,0x6e,
    0x47,0xf1,0x1a,0x71,0x1d,0x29,0xc5,0x89,0x6f,0xb7,0x62,0x0e,0xaa,0x18,0xbe,0x1b,
    0xfc,0x56,0x3e,0x4b,0xc6,0xd2,0x79,0x20,0x9a,0xdb,0xc0,0xfe,0x78,0xcd,0x5a,0xf4,
    0x1f,0xdd,0xa8,0x33,0x88,0x07,0xc7,0x31,0xb1,0x12,0x10,0x59,0x27,0x80,0xec,0x5f,
    0x60,0x51,0x7f,0xa9,0x19,0xb5,0x4a,0x0d,0x2d,0xe5,0x7a,0x9f,0x93,0xc9,0x9c,0xef,
    0xa0,0xe0,0x3b,0x4d,0xae,0x2a,0xf5,0xb0,0xc8,0xeb,0xbb,0x3c,0x83,0x53,0x99,0x61,
    0x17,0x2b,0x04,0x7e,0xba,0x77,0xd6,0x26,0xe1,0x69,0x14,0x63,0x55,0x21,0x0c,0x7d,
];

const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

#[inline]
fn xtime(x: u8) -> u8 {
    (x << 1) ^ (((x >> 7) & 1) * 0x1b)
}

#[inline]
fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    p
}

fn aes128_key_expansion(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut rk = [[0u8; 16]; 11];
    rk[0] = *key;
    for round in 1..=10 {
        let prev = rk[round - 1];
        let mut next = [0u8; 16];
        let mut temp = [
            SBOX[prev[13] as usize] ^ RCON[round - 1],
            SBOX[prev[14] as usize],
            SBOX[prev[15] as usize],
            SBOX[prev[12] as usize],
        ];
        for i in 0..4 {
            next[i] = prev[i] ^ temp[i];
        }
        for col in 1..4 {
            let off = col * 4;
            for j in 0..4 {
                temp[j] = next[off - 4 + j];
                next[off + j] = prev[off + j] ^ temp[j];
            }
        }
        rk[round] = next;
    }
    rk
}

fn aes128_decrypt_block(rk: &[[u8; 16]; 11], input: &[u8; 16]) -> [u8; 16] {
    let mut state = *input;
    for i in 0..16 {
        state[i] ^= rk[10][i];
    }
    for round in (1..10).rev() {
        inv_shift_rows(&mut state);
        for b in &mut state {
            *b = INV_SBOX[*b as usize];
        }
        for i in 0..16 {
            state[i] ^= rk[round][i];
        }
        inv_mix_columns(&mut state);
    }
    inv_shift_rows(&mut state);
    for b in &mut state {
        *b = INV_SBOX[*b as usize];
    }
    for i in 0..16 {
        state[i] ^= rk[0][i];
    }
    state
}

fn aes128_encrypt_block(rk: &[[u8; 16]; 11], input: &[u8; 16]) -> [u8; 16] {
    let mut state = *input;
    for i in 0..16 {
        state[i] ^= rk[0][i];
    }
    for rk_round in rk.iter().take(10).skip(1) {
        for b in &mut state {
            *b = SBOX[*b as usize];
        }
        shift_rows(&mut state);
        mix_columns(&mut state);
        for i in 0..16 {
            state[i] ^= rk_round[i];
        }
    }
    for b in &mut state {
        *b = SBOX[*b as usize];
    }
    shift_rows(&mut state);
    for i in 0..16 {
        state[i] ^= rk[10][i];
    }
    state
}

fn shift_rows(s: &mut [u8; 16]) {
    let t = s[1];
    s[1] = s[5];
    s[5] = s[9];
    s[9] = s[13];
    s[13] = t;

    s.swap(2, 10);
    s.swap(6, 14);

    let t = s[15];
    s[15] = s[11];
    s[11] = s[7];
    s[7] = s[3];
    s[3] = t;
}

fn inv_shift_rows(s: &mut [u8; 16]) {
    let t = s[13];
    s[13] = s[9];
    s[9] = s[5];
    s[5] = s[1];
    s[1] = t;

    s.swap(2, 10);
    s.swap(6, 14);

    let t = s[3];
    s[3] = s[7];
    s[7] = s[11];
    s[11] = s[15];
    s[15] = t;
}

fn mix_columns(s: &mut [u8; 16]) {
    for c in 0..4 {
        let i = c * 4;
        let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
        s[i] = gmul(a0, 2) ^ gmul(a1, 3) ^ a2 ^ a3;
        s[i + 1] = a0 ^ gmul(a1, 2) ^ gmul(a2, 3) ^ a3;
        s[i + 2] = a0 ^ a1 ^ gmul(a2, 2) ^ gmul(a3, 3);
        s[i + 3] = gmul(a0, 3) ^ a1 ^ a2 ^ gmul(a3, 2);
    }
}

fn inv_mix_columns(s: &mut [u8; 16]) {
    for c in 0..4 {
        let i = c * 4;
        let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
        s[i] = gmul(a0, 14) ^ gmul(a1, 11) ^ gmul(a2, 13) ^ gmul(a3, 9);
        s[i + 1] = gmul(a0, 9) ^ gmul(a1, 14) ^ gmul(a2, 11) ^ gmul(a3, 13);
        s[i + 2] = gmul(a0, 13) ^ gmul(a1, 9) ^ gmul(a2, 14) ^ gmul(a3, 11);
        s[i + 3] = gmul(a0, 11) ^ gmul(a1, 13) ^ gmul(a2, 9) ^ gmul(a3, 14);
    }
}

/// Encrypt with AES-128-CBC + PKCS#7 padding (used in tests and fixtures).
pub fn aes128_cbc_encrypt(key: &[u8; 16], iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let rk = aes128_key_expansion(key);
    let pad = 16 - (plaintext.len() % 16);
    let mut padded = Vec::with_capacity(plaintext.len() + pad);
    padded.extend_from_slice(plaintext);
    padded.resize(plaintext.len() + pad, pad as u8);

    let mut out = Vec::with_capacity(padded.len());
    let mut prev = *iv;
    for chunk in padded.as_chunks::<16>().0 {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev[i];
        }
        let enc = aes128_encrypt_block(&rk, &block);
        out.extend_from_slice(&enc);
        prev = enc;
    }
    out
}

/// Decrypt AES-128-CBC with PKCS#7 unpadding.
pub fn aes128_cbc_decrypt(key: &[u8; 16], iv: &[u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err(format!(
            "AES-128-CBC ciphertext length ({}) must be a non-zero multiple of 16",
            ciphertext.len()
        ));
    }
    let rk = aes128_key_expansion(key);
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = *iv;
    for block in ciphertext.as_chunks::<16>().0 {
        let dec = aes128_decrypt_block(&rk, block);
        for i in 0..16 {
            out.push(dec[i] ^ prev[i]);
        }
        prev = *block;
    }
    let pad = *out.last().unwrap() as usize;
    if pad == 0 || pad > 16 || pad > out.len() {
        return Err("Invalid PKCS#7 padding in AES-128-CBC stream".to_string());
    }
    if out[out.len() - pad..].iter().any(|&b| b as usize != pad) {
        return Err("Corrupt PKCS#7 padding bytes in AES-128-CBC stream".to_string());
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

/// Download an HLS `.m3u8` stream sequentially to `<save_path>.hfpart` (or `<save_path>`),
/// decrypting AES-128 segments if `#EXT-X-KEY` is present, then atomically promoting.
#[allow(clippy::too_many_arguments)]
pub async fn download_hls_stream(
    client: &Client,
    mut item: DownloadItem,
    dir: &Path,
    cancel: CancellationToken,
    item_limiter: Option<Arc<TokenBucketLimiter>>,
    host_limiter: Option<Arc<TokenBucketLimiter>>,
    on_progress: &mut (dyn FnMut(&DownloadItem) + Send),
) -> DownloadItem {
    let storage = StorageManager::with_base(dir);
    item.status = status::CONNECTING.into();
    item.error_message = None;

    if item.file_name.is_empty() || item.file_name.to_ascii_lowercase().ends_with(".m3u8") {
        let stem = item
            .file_name
            .strip_suffix(".m3u8")
            .or_else(|| item.file_name.strip_suffix(".M3U8"))
            .unwrap_or("stream");
        let base_name = if stem.is_empty() { "stream" } else { stem };
        item.file_name = format::sanitize_file_name(&format!("{base_name}.ts"));
        item.category = format::category_of(&item.file_name).to_string();
        let folder = if item.save_path.is_empty() {
            dir.to_path_buf()
        } else {
            Path::new(&item.save_path)
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| dir.to_path_buf())
        };
        let cand = folder.join(&item.file_name);
        item.save_path = format::ensure_unique_path(&cand, None)
            .to_string_lossy()
            .into_owned();
    }
    on_progress(&item);

    const MAX_HLS_PLAYLIST_HOPS: usize = 5;
    let mut playlist_url = item.url.clone();
    let mut visited_playlists = std::collections::HashSet::new();
    let mut playlist_hops = 0usize;
    let media_segments = loop {
        if !visited_playlists.insert(playlist_url.clone()) || playlist_hops > MAX_HLS_PLAYLIST_HOPS
        {
            item.status = status::ERROR.into();
            item.error_message =
                Some("HLS master playlist redirect loop or exceeded maximum depth".to_string());
            storage.save_item_meta(&item);
            return item;
        }
        playlist_hops += 1;
        if cancel.is_cancelled() {
            item.status = status::PAUSED.into();
            storage.save_item_meta(&item);
            return item;
        }
        let mut req = client.get(&playlist_url);
        for (k, v) in &item.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = match tokio::select! {
            _ = cancel.cancelled() => {
                item.status = status::PAUSED.into();
                storage.save_item_meta(&item);
                return item;
            }
            r = req.send() => r,
        } {
            Ok(r) => r,
            Err(e) => {
                item.status = status::ERROR.into();
                item.error_message = Some(format!("HLS playlist request failed: {e}"));
                storage.save_item_meta(&item);
                return item;
            }
        };
        if !resp.status().is_success() {
            item.status = status::ERROR.into();
            item.error_message = Some(format!("HLS playlist HTTP {}", resp.status().as_u16()));
            storage.save_item_meta(&item);
            return item;
        }
        let text = match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                item.status = status::ERROR.into();
                item.error_message = Some(format!("HLS playlist read failed: {e}"));
                storage.save_item_meta(&item);
                return item;
            }
        };
        match parse_m3u8(&text, &playlist_url) {
            Ok(HlsPlaylist::Master { variants }) => {
                let Some(best) = select_best_variant(&variants) else {
                    item.status = status::ERROR.into();
                    item.error_message = Some("No HLS variants available".to_string());
                    storage.save_item_meta(&item);
                    return item;
                };
                playlist_url = best.url.clone();
            }
            Ok(HlsPlaylist::Media { segments, .. }) => break segments,
            Err(e) => {
                item.status = status::ERROR.into();
                item.error_message = Some(e);
                storage.save_item_meta(&item);
                return item;
            }
        }
    };

    let work_path_str = item.working_file_path();
    let work_path = Path::new(&work_path_str);
    if let Some(parent) = work_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut out_file = match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(work_path)
    {
        Ok(f) => f,
        Err(e) => {
            item.status = status::ERROR.into();
            item.error_message = Some(format!("Cannot open HLS output file: {e}"));
            storage.save_item_meta(&item);
            return item;
        }
    };

    item.status = status::DOWNLOADING.into();
    item.downloaded_bytes = 0;
    on_progress(&item);

    let started = Instant::now();
    let mut key_cache: HashMap<String, [u8; 16]> = HashMap::new();
    let mut speed_window_start = Instant::now();
    let mut speed_window_bytes: u64 = 0;
    let mut smoothed_bps: f64 = 0.0;
    let mut last_progress_emit = Instant::now();
    let mut last_byte_at = Instant::now();

    for seg in &media_segments {
        if cancel.is_cancelled() {
            item.status = status::PAUSED.into();
            item.speed_bps = 0.0;
            storage.save_item_meta(&item);
            return item;
        }
        let mut req = client.get(&seg.url);
        for (k, v) in &item.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let mut resp = match tokio::select! {
            _ = cancel.cancelled() => {
                item.status = status::PAUSED.into();
                item.speed_bps = 0.0;
                storage.save_item_meta(&item);
                return item;
            }
            r = req.send() => r,
        } {
            Ok(r) => {
                if !r.status().is_success() {
                    item.status = status::ERROR.into();
                    item.speed_bps = 0.0;
                    item.error_message = Some(format!("HLS segment HTTP {}", r.status().as_u16()));
                    storage.save_item_meta(&item);
                    return item;
                }
                r
            }
            Err(e) => {
                item.status = status::ERROR.into();
                item.speed_bps = 0.0;
                item.error_message = Some(format!("HLS segment error: {e}"));
                storage.save_item_meta(&item);
                return item;
            }
        };

        let is_aes128 = seg
            .key
            .as_ref()
            .is_some_and(|k| k.method.eq_ignore_ascii_case("AES-128"));
        let is_unsupported_key = seg
            .key
            .as_ref()
            .is_some_and(|k| !k.method.eq_ignore_ascii_case("NONE") && !k.method.eq_ignore_ascii_case("AES-128"));
        if is_unsupported_key {
            let method = seg.key.as_ref().map(|k| k.method.as_str()).unwrap_or("");
            item.status = status::ERROR.into();
            item.speed_bps = 0.0;
            item.error_message = Some(format!("Unsupported HLS encryption method '{method}'"));
            storage.save_item_meta(&item);
            return item;
        }

        // Stream chunk-by-chunk with combined GCRA throttling so bytes are paced in real
        // time as they arrive (no full-segment unthrottled buffering, no double-throttling).
        let mut encrypted_buf: Vec<u8> = Vec::new();
        loop {
            let chunk = match tokio::select! {
                _ = cancel.cancelled() => {
                    item.status = status::PAUSED.into();
                    item.speed_bps = 0.0;
                    storage.save_item_meta(&item);
                    return item;
                }
                r = tokio::time::timeout(Duration::from_millis(500), resp.chunk()) => r,
            } {
                Ok(Ok(Some(c))) => c,
                Ok(Ok(None)) => break,
                Ok(Err(e)) => {
                    item.status = status::ERROR.into();
                    item.speed_bps = 0.0;
                    item.error_message = Some(format!("HLS segment body error: {e}"));
                    storage.save_item_meta(&item);
                    return item;
                }
                Err(_) => {
                    let idle = last_byte_at.elapsed();
                    if idle >= Duration::from_secs(crate::engine::http::REQUEST_TIMEOUT_SECS) {
                        item.status = status::ERROR.into();
                        item.speed_bps = 0.0;
                        item.error_message =
                            Some("HLS segment timed out waiting for data".to_string());
                        storage.save_item_meta(&item);
                        return item;
                    }
                    if idle >= Duration::from_millis(1500) {
                        smoothed_bps = 0.0;
                        item.speed_bps = 0.0;
                        on_progress(&item);
                    }
                    continue;
                }
            };
            if chunk.is_empty() {
                continue;
            }

            let mut off = 0usize;
            while off < chunk.len() {
                let remaining = chunk.len() - off;
                let res = match throttle_some_combined(
                    remaining,
                    item_limiter.as_deref(),
                    host_limiter.as_deref(),
                    &cancel,
                )
                .await
                {
                    Ok(r) => r,
                    Err(_) => {
                        item.status = status::PAUSED.into();
                        item.speed_bps = 0.0;
                        storage.save_item_meta(&item);
                        return item;
                    }
                };
                let take = res.bytes.min(remaining);
                if take < res.bytes {
                    res.refund_bytes(
                        res.bytes - take,
                        item_limiter.as_deref(),
                        host_limiter.as_deref(),
                    );
                }
                if take == 0 {
                    break;
                }
                let slice = &chunk[off..off + take];
                if is_aes128 {
                    encrypted_buf.extend_from_slice(slice);
                } else {
                    if let Err(e) = out_file.write_all(slice) {
                        item.status = status::ERROR.into();
                        item.error_message = Some(format!("HLS write error: {e}"));
                        storage.save_item_meta(&item);
                        return item;
                    }
                    item.downloaded_bytes += slice.len() as i64;
                }
                off += take;
                speed_window_bytes += take as u64;
                last_byte_at = Instant::now();

                let dt = speed_window_start.elapsed().as_secs_f64();
                if dt >= 0.25 {
                    let inst = speed_window_bytes as f64 / dt;
                    let alpha = if inst < smoothed_bps * 0.5 { 0.65 } else { 0.45 };
                    smoothed_bps = if smoothed_bps <= 0.0 {
                        inst
                    } else {
                        smoothed_bps * (1.0 - alpha) + inst * alpha
                    };
                    item.speed_bps = smoothed_bps;
                    speed_window_start = Instant::now();
                    speed_window_bytes = 0;
                }
                if last_progress_emit.elapsed() >= Duration::from_millis(250) {
                    if last_byte_at.elapsed() >= Duration::from_millis(1500) {
                        smoothed_bps = 0.0;
                        item.speed_bps = 0.0;
                    }
                    on_progress(&item);
                    last_progress_emit = Instant::now();
                }
            }
        }

        if is_aes128 {
            let k = seg.key.as_ref().unwrap();
            let key_bytes = if let Some(cached) = key_cache.get(&k.uri) {
                *cached
            } else {
                let mut key_req = client.get(&k.uri);
                for (hk, hv) in &item.headers {
                    key_req = key_req.header(hk.as_str(), hv.as_str());
                }
                let resp = match key_req.send().await {
                    Ok(r) if r.status().is_success() => r,
                    _ => {
                        item.status = status::ERROR.into();
                        item.error_message = Some("Failed to fetch HLS AES-128 key".to_string());
                        storage.save_item_meta(&item);
                        return item;
                    }
                };
                let kb = resp.bytes().await.unwrap_or_default();
                if kb.len() != 16 {
                    item.status = status::ERROR.into();
                    item.error_message = Some("Invalid HLS AES-128 key length".to_string());
                    storage.save_item_meta(&item);
                    return item;
                }
                let mut arr = [0u8; 16];
                arr.copy_from_slice(&kb);
                if key_cache.len() < 64 {
                    key_cache.insert(k.uri.clone(), arr);
                }
                arr
            };
            let iv = k.iv.unwrap_or_else(|| {
                let mut iv = [0u8; 16];
                iv[8..16].copy_from_slice(&seg.sequence.to_be_bytes());
                iv
            });
            let plain = match aes128_cbc_decrypt(&key_bytes, &iv, &encrypted_buf) {
                Ok(p) => p,
                Err(e) => {
                    item.status = status::ERROR.into();
                    item.error_message = Some(e);
                    storage.save_item_meta(&item);
                    return item;
                }
            };
            if let Err(e) = out_file.write_all(&plain) {
                item.status = status::ERROR.into();
                item.error_message = Some(format!("HLS write error: {e}"));
                storage.save_item_meta(&item);
                return item;
            }
            item.downloaded_bytes += plain.len() as i64;
        }
        on_progress(&item);
    }

    let _ = out_file.flush();
    drop(out_file);

    item.status = status::VERIFYING.into();
    item.speed_bps = 0.0;
    on_progress(&item);

    item.total_bytes = item.downloaded_bytes;
    let _ = Durability::flush_to_disk(work_path);
    item.sha256 = FileHasher::compute_hex(work_path, HashAlgorithmKind::Sha256).ok();

    let final_path = Path::new(&item.save_path);
    if work_path != final_path {
        if let Err(e) = std::fs::rename(work_path, final_path) {
            item.status = status::ERROR.into();
            item.error_message = Some(format!("Failed to promote .hfpart: {e}"));
            storage.save_item_meta(&item);
            return item;
        }
    }

    item.status = status::COMPLETED.into();
    item.active_seconds += started.elapsed().as_secs_f64();
    item.completed_at = Some(chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string());
    storage.delete_item_meta(&item);
    item
}

/// Optional `yt-dlp` fallback for video sites when enabled in settings.
pub async fn download_with_yt_dlp(
    url: &str,
    out_dir: &Path,
    proxy_url: Option<&str>,
    cancel: CancellationToken,
) -> Result<PathBuf, String> {
    let mut cmd = Command::new("yt-dlp");
    cmd.kill_on_drop(true)
        .arg("--no-playlist")
        .arg("-P")
        .arg(out_dir)
        .arg("-o")
        .arg("%(title).120s.%(ext)s")
        .arg("--print")
        .arg("after_move:filepath");
    if let Some(p) = proxy_url.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("--proxy").arg(p);
    }
    cmd.arg("--").arg(url);

    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("yt-dlp not available: {e}"))?;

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
            return Err("yt-dlp cancelled".to_string());
        }
        res = tokio::time::timeout(Duration::from_secs(600), child.wait()) => {
            match res {
                Ok(Ok(st)) => st,
                Ok(Err(e)) => {
                    out_task.abort();
                    err_task.abort();
                    return Err(format!("yt-dlp wait failed: {e}"));
                }
                Err(_) => {
                    out_task.abort();
                    err_task.abort();
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err("yt-dlp timed out".to_string());
                }
            }
        }
    };
    let stdout_buf = out_task.await.unwrap_or_default();
    let stderr_buf = err_task.await.unwrap_or_default();
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_buf);
        return Err(format!("yt-dlp failed: {}", stderr.trim()));
    }
    let stdout = String::from_utf8_lossy(&stdout_buf);
    let last_line = stdout.lines().last().map(str::trim).unwrap_or("");
    if last_line.is_empty() {
        return Err("yt-dlp completed but did not report output file path".to_string());
    }
    Ok(PathBuf::from(last_line))
}
