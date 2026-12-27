//! Port Rust dari `FormatUtils` C# (`src/Models.cs:412-507`) plus helper nama file
//! dari `DownloadEngine.cs` (`ParseContentDispositionFileName`, `ExtractFileNameFromUri`,
//! `EnsureUniquePath`). Semua format angka menghasilkan string yang identik dengan C#
//! (culture-invariant: selalu titik desimal, tanpa pemisah ribuan).

use std::path::{Path, PathBuf};
use url::Url;

/// Format byte persis seperti `FormatUtils.FormatBytes`:
/// `-1` -> `"Unknown"`, `0` -> `"0 B"`, indeks unit 0 tanpa desimal (`"999 B"`),
/// selain itu 2 desimal dengan titik (`"1.00 KB"`, `"1.00 MB"`).
pub fn format_bytes(bytes: i64) -> String {
    if bytes < 0 {
        return "Unknown".to_string();
    }
    if bytes == 0 {
        return "0 B".to_string();
    }
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut val = bytes as f64;
    let mut idx = 0usize;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    // `{:.2}` Rust selalu memakai titik (tidak lokal) — sama dengan C# culture-invariant.
    if idx == 0 {
        format!("{:.0} {}", val, UNITS[idx])
    } else {
        format!("{:.2} {}", val, UNITS[idx])
    }
}

/// Batas atas speed limiter internal dalam KB/s (1024 B/s per KB/s).
pub const MAX_SPEED_LIMIT_KBPS: i32 = 1_000_000;
/// Batas atas speed limiter dalam Mbps (~8000 Mbps = ~976,563 KB/s).
pub const MAX_SPEED_LIMIT_MBPS: f64 = 8_000.0;
/// Konversi SI Mbps (1_000_000 bit/s = 125_000 B/s) ke satuan internal KB/s (1024 B/s).
const BYTES_PER_MBIT: f64 = 125_000.0;
const BYTES_PER_KB: f64 = 1024.0;

/// Konversi batas kecepatan Mbps (desimal, SI) ke KB/s internal (`0` = Unlimited).
/// Nilai positif sangat kecil tetap dibulatkan minimal `1` KB/s agar tidak diam-diam
/// berubah menjadi Unlimited.
pub fn mbps_to_kbps(mbps: f64) -> i32 {
    if !mbps.is_finite() || mbps <= 0.0 {
        return 0;
    }
    let clamped = mbps.min(MAX_SPEED_LIMIT_MBPS);
    let kbps = (clamped * BYTES_PER_MBIT / BYTES_PER_KB).round() as i64;
    kbps.clamp(1, MAX_SPEED_LIMIT_KBPS as i64) as i32
}

/// Konversi KB/s internal (1024 B/s) ke Mbps (SI megabit per detik).
pub fn kbps_to_mbps(kbps: i32) -> f64 {
    if kbps <= 0 {
        return 0.0;
    }
    (kbps as f64 * BYTES_PER_KB) / BYTES_PER_MBIT
}

/// Format angka Mbps bersih untuk input/field UI (mis. `1`, `2.5`, `10`, `0.25`).
pub fn format_mbps_value(mbps: f64) -> String {
    if !mbps.is_finite() || mbps <= 0.0 {
        return "0".to_string();
    }
    if (mbps - mbps.round()).abs() < 0.05 {
        return format!("{}", mbps.round() as i64);
    }
    let s1 = format!("{mbps:.1}");
    if let Ok(v1) = s1.parse::<f64>() {
        if (v1 - mbps).abs() < 0.02 || mbps >= 1.0 {
            return s1.trim_end_matches('0').trim_end_matches('.').to_string();
        }
    }
    let s2 = format!("{mbps:.2}");
    s2.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Parse string input batas kecepatan dalam Mbps (`.` atau `,` desimal) ke KB/s internal.
/// String kosong atau `"0"` berarti `0` (Unlimited).
pub fn parse_speed_limit_mbps_to_kbps(raw: &str) -> Result<i32, String> {
    let normalized = raw.trim().replace(',', ".");
    if normalized.is_empty() {
        return Ok(0);
    }
    let val: f64 = normalized
        .parse()
        .map_err(|_| "Invalid speed limit — enter a value in Mbps (e.g. 10 or 2.5).".to_string())?;
    if !val.is_finite() || val < 0.0 {
        return Err("Speed limit cannot be negative.".to_string());
    }
    if val == 0.0 {
        return Ok(0);
    }
    if val > MAX_SPEED_LIMIT_MBPS {
        return Ok(mbps_to_kbps(MAX_SPEED_LIMIT_MBPS));
    }
    Ok(mbps_to_kbps(val))
}

/// Format kecepatan live dalam Mbps: non-finite atau `<= 0.1` -> `"-"`,
/// `(0..0.01)` -> `"<0.01 Mbps"`, `< 100` -> `"{:.2} Mbps"`, `>= 100` -> `"{:.1} Mbps"`.
pub fn format_speed(bps: f64) -> String {
    if !bps.is_finite() || bps <= 0.1 {
        return "-".to_string();
    }
    let mbps = bps / BYTES_PER_MBIT;
    if mbps < 0.01 {
        "<0.01 Mbps".to_string()
    } else if mbps >= 100.0 {
        format!("{mbps:.1} Mbps")
    } else {
        format!("{mbps:.2} Mbps")
    }
}

/// Format batas kecepatan Mbps: `<= 0` -> `"Unlimited"`, selain itu mis. `"5 Mbps"`, `"2.5 Mbps"`.
pub fn format_speed_limit_mbps(mbps: f64) -> String {
    if !mbps.is_finite() || mbps <= 0.0 {
        return "Unlimited".to_string();
    }
    format!("{} Mbps", format_mbps_value(mbps))
}

/// Format batas kecepatan dari KB/s internal ke label Mbps (`<= 0` -> `"Unlimited"`).
pub fn format_speed_limit_short(kbps: i32) -> String {
    if kbps <= 0 {
        return "Unlimited".to_string();
    }
    format_speed_limit_mbps(kbps_to_mbps(kbps))
}

/// `FormatUtils.FormatEta`: `remaining <= 0` -> `"0s"`, non-finite atau `speed <= 1.0` -> `"--"`,
/// lalu bentuk persis `"{s} sec"`, `"{m} min {s} sec"`, `"{h} hr {m} min"`.
pub fn format_eta(remaining_bytes: i64, speed_bps: f64) -> String {
    if remaining_bytes <= 0 {
        return "0s".to_string();
    }
    if !speed_bps.is_finite() || speed_bps <= 1.0 {
        return "--".to_string();
    }
    let raw_sec = remaining_bytes as f64 / speed_bps;
    if !raw_sec.is_finite() {
        return "--".to_string();
    }
    let sec = raw_sec.min(i64::MAX as f64) as i64;
    if sec < 60 {
        return format!("{} sec", sec);
    }
    if sec < 3600 {
        return format!("{} min {} sec", sec / 60, sec % 60);
    }
    format!("{} hr {} min", sec / 3600, (sec % 3600) / 60)
}

/// `FormatUtils.FormatRelativeAddedTime` C# (`MainForm.cs:979-990`): waktu relatif dari
/// `added_at` terhadap sekarang. `Just now` bila < 1 menit; `N mins ago` (< 1 jam);
/// `N hours ago` (< 24 jam); `N days ago` (< 30 hari); selain itu potongan `yyyy-MM-dd`.
///
/// `stamp` adalah bentuk yang ditulis `DownloadItem.added_at`
/// (`yyyy-MM-dd HH:mm:ss` waktu lokal) atau `CompletedAt`. Stamp kosong → `Just now`
/// (paritas `string.IsNullOrEmpty`); stamp yang tidak bisa di-parse dikembalikan apa adanya
/// (paritas `DateTime.TryParse` gagal → `addedAt`). Parser manual via `chrono` (dependensi
/// yang sudah ada) — tanpa menambah crate baru.
pub fn format_relative_added_time(stamp: &str) -> String {
    if stamp.is_empty() {
        return "Just now".to_string();
    }
    let dt = match chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S") {
        Ok(d) => d,
        Err(_) => return stamp.to_string(),
    };
    let diff = chrono::Local::now().naive_local() - dt;
    if diff.num_seconds() < 60 {
        return "Just now".to_string();
    }
    if diff.num_minutes() < 60 {
        return format!("{} mins ago", diff.num_minutes());
    }
    if diff.num_hours() < 24 {
        return format!("{} hours ago", diff.num_hours());
    }
    if diff.num_days() < 30 {
        return format!("{} days ago", diff.num_days());
    }
    dt.format("%Y-%m-%d").to_string()
}

fn extension_of(file_name: &str) -> &str {
    // Setara `Path.GetExtension`: komponen terakhir path, lalu dari titik terakhir.
    let last = file_name.rsplit(['/', '\\']).next().unwrap_or("");
    match last.rfind('.') {
        Some(i) => &last[i..],
        None => "",
    }
}

/// `FormatUtils.GetCategory` — tabel ekstensi identik (case-insensitive).
pub fn category_of(file_name: &str) -> &'static str {
    let ext = extension_of(file_name);
    if ext.is_empty() {
        return "General";
    }
    match ext.to_ascii_lowercase().as_str() {
        ".zip" | ".rar" | ".7z" | ".tar" | ".gz" | ".bz2" | ".xz" | ".zst" | ".tgz" | ".cab"
        | ".arj" | ".lzh" => "Compressed",
        ".exe" | ".msi" | ".msu" | ".apk" | ".dmg" | ".iso" | ".img" | ".bin" | ".bat"
        | ".cmd" => "Programs",
        ".mp4" | ".mkv" | ".avi" | ".mov" | ".wmv" | ".flv" | ".webm" | ".m4v" | ".mpg"
        | ".mpeg" | ".3gp" | ".ts" => "Video",
        ".mp3" | ".flac" | ".wav" | ".aac" | ".ogg" | ".wma" | ".m4a" | ".opus" => "Music",
        ".pdf" | ".doc" | ".docx" | ".xls" | ".xlsx" | ".ppt" | ".pptx" | ".txt" | ".epub"
        | ".csv" | ".chm" => "Documents",
        _ => "General",
    }
}

/// Batas panjang byte UTF-8 maksimum nama berkas hasil sanitasi agar penambahan
/// sufiks ` (999)`, `.hfpart`, atau `.hyperfetch.json.<pid>.<seq>.tmp` tidak pernah
/// melampaui batas `NAME_MAX` (255 byte) sistem berkas Linux/Windows.
pub const MAX_SANITIZED_FILENAME_BYTES: usize = 200;

fn truncate_utf8_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn clamp_filename_bytes(name: &str, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name.to_string();
    }
    if let Some(dot) = name.rfind('.') {
        let ext = &name[dot..];
        if dot > 0 && ext.len() <= 32 && ext.len() < max_bytes {
            let stem_budget = max_bytes - ext.len();
            let stem = truncate_utf8_boundary(&name[..dot], stem_budget).trim_end();
            if !stem.is_empty() && stem != "." && stem != ".." {
                return format!("{stem}{ext}");
            }
        }
    }
    let cut = truncate_utf8_boundary(name, max_bytes).trim_end();
    if cut.is_empty() || cut == "." || cut == ".." {
        "download.bin".to_string()
    } else {
        cut.to_string()
    }
}

/// `FormatUtils.SanitizeFileName`: ganti karakter ilegal Windows/POSIX
/// (`<>:"/\|?*` + seluruh karakter kontrol termasuk DEL `0x7F`) dengan `_`,
/// trim, tolak traversal `"."`/`".."`, batasi panjang byte agar aman untuk `.hfpart`/meta,
/// dan fallback `"download.bin"`.
pub fn sanitize_file_name(name: &str) -> String {
    if name.trim().is_empty() {
        return "download.bin".to_string();
    }
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        let invalid =
            c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
        out.push(if invalid { '_' } else { c });
    }
    let trimmed = out.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "download.bin".to_string()
    } else {
        clamp_filename_bytes(trimmed, MAX_SANITIZED_FILENAME_BYTES)
    }
}

/// Meniru `DownloadEngine.EnsureUniquePath(candidatePath, currentPath)` (paritas C#):
///   1. kalau `Some(current)` ada dan sama dengan `path` secara case-insensitive
///      (`OrdinalIgnoreCase`) -> kembalikan `path` apa adanya, tanpa cek eksistensi.
///      Ini kasus resume: file parsial yang sudah ada tetap dipakai, tidak di-rename.
///   2. kalau `path` tidak ada di disk -> `path`.
///   3. kalau ada -> `"{stem} ({i}){ext}"` pertama yang belum ada, `i` dari 1 sampai `i < 1000`.
///   4. semua terpakai -> `path` apa adanya.
///
/// (Catatan: brief menulis contoh `(2)`, `(3)`; kode C# memakai `i = 1` sehingga
/// kandidat pertama adalah `(1)`. Port mengikuti C# — lihat task-3-report.md.)
pub fn ensure_unique_path(path: &Path, current: Option<&Path>) -> PathBuf {
    ensure_unique_path_with(path, current, |cand| cand.exists())
}

/// Varian [`ensure_unique_path`] untuk penjadwalan unduhan nyata: selain memeriksa berkas
/// final `cand`, juga memeriksa berkas aktif/parsial `<cand>.hfpart`, meta `<cand>.hyperfetch.json`,
/// serta daftar `reserved` (`save_path` item lain yang sedang ada di antrean) agar dua unduhan
/// berbarengan dengan nama sama tidak pernah menimpa `.hfpart` yang sama.
pub fn ensure_unique_download_path(
    path: &Path,
    current: Option<&Path>,
    reserved: &[PathBuf],
) -> PathBuf {
    ensure_unique_path_with(path, current, |cand| {
        cand.exists()
            || PathBuf::from(format!("{}.hfpart", cand.display())).exists()
            || PathBuf::from(format!("{}.hyperfetch.json", cand.display())).exists()
            || reserved.iter().any(|r| paths_eq_ignore_case(cand, r))
    })
}

fn ensure_unique_path_with<F>(path: &Path, current: Option<&Path>, mut is_taken: F) -> PathBuf
where
    F: FnMut(&Path) -> bool,
{
    if let Some(cur) = current {
        if paths_eq_ignore_case(path, cur) {
            return path.to_path_buf();
        }
    }
    if !is_taken(path) {
        return path.to_path_buf();
    }
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let (stem, ext) = match fname.rfind('.') {
        Some(i) if i > 0 => (fname[..i].to_string(), fname[i..].to_string()),
        _ => (fname, String::new()),
    };
    let dir = path.parent();
    for i in 1..1000 {
        let cand_name = format!("{} ({}){}", stem, i, ext);
        let cand = match dir {
            Some(d) => d.join(&cand_name),
            None => PathBuf::from(&cand_name),
        };
        if !is_taken(&cand) {
            return cand;
        }
    }
    path.to_path_buf()
}

/// Perbandingan path case-insensitive meniru `string.Equals(..., StringComparison.OrdinalIgnoreCase)`.
/// (`OrdinalIgnoreCase` penuh Unicode; di sini ASCII-case-fold, cukup untuk nama file praktis.)
fn paths_eq_ignore_case(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .as_ref()
        .eq_ignore_ascii_case(b.to_string_lossy().as_ref())
}

/// `DownloadRunner.ExtractFileNameFromUri`: percent-decode `AbsolutePath`, ambil komponen
/// terakhir, lalu `sanitize_file_name`; gagal/kosong -> `"download.bin"`.
pub fn extract_file_name_from_uri(uri: &Url) -> String {
    let path = percent_decode_utf8(uri.path());
    let name = path.rsplit(['/', '\\']).next().unwrap_or("");
    if !name.trim().is_empty() && name != "/" {
        return sanitize_file_name(name);
    }
    "download.bin".to_string()
}

/// Meniru `DownloadRunner.ParseContentDispositionFileName` (regex C#):
///   1. `filename*=UTF-8''<percent-encoded>` (marker tidak case-sensitive) -> decode `%XX` + UTF-8.
///   2. `filename="<quoted>"` -> nilai di-trim.
///   3. `filename=<bare>` -> di-trim `"`/spasi.
///
/// `"inline"` tanpa `filename` -> `None`. Charset non-UTF-8 pada `filename*` juga `None`
/// (paritas regex C# yang hanya mengenali `UTF-8''`).
pub fn file_name_from_content_disposition(cd: &str) -> Option<String> {
    if cd.trim().is_empty() {
        return None;
    }
    // `to_ascii_lowercase` hanya mengubah A-Z dan mempertahankan offset byte, jadi index
    // di `lower` valid untuk `cd` aslinya.
    let lower = cd.to_ascii_lowercase();
    if let Some(v) = scan_filename_star_utf8(cd, &lower) {
        return Some(v);
    }
    if let Some(v) = scan_filename_quoted(cd, &lower) {
        return Some(v);
    }
    scan_filename_bare(cd, &lower)
}

const NEEDLE: &[u8] = b"filename";

fn filename_occurrences(lower: &str) -> Vec<usize> {
    let bytes = lower.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + NEEDLE.len() <= bytes.len() {
        if &bytes[i..i + NEEDLE.len()] == NEEDLE {
            out.push(i);
            i += NEEDLE.len();
        } else {
            i += 1;
        }
    }
    out
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && is_ws(bytes[i]) {
        i += 1;
    }
    i
}

fn scan_filename_star_utf8(cd: &str, lower: &str) -> Option<String> {
    let lb = lower.as_bytes();
    let ob = cd.as_bytes();
    for pos in filename_occurrences(lower) {
        let mut i = pos + NEEDLE.len();
        i = skip_ws(lb, i);
        if i >= lb.len() || lb[i] != b'*' {
            continue;
        }
        i += 1;
        i = skip_ws(lb, i);
        if i >= lb.len() || lb[i] != b'=' {
            continue;
        }
        i += 1;
        i = skip_ws(lb, i);
        let marker: &[u8] = b"utf-8''";
        if i + marker.len() > lb.len() || &lb[i..i + marker.len()] != marker {
            continue;
        }
        i += marker.len();
        let start = i;
        let mut j = i;
        while j < ob.len() && ob[j] != b';' {
            j += 1;
        }
        if j == start {
            continue; // `[^;]+` butuh >= 1 karakter
        }
        let raw = cd[start..j].trim_matches(|c| c == '"' || c == ' ');
        return Some(percent_decode_utf8(raw));
    }
    None
}

fn scan_filename_quoted(cd: &str, lower: &str) -> Option<String> {
    let lb = lower.as_bytes();
    let ob = cd.as_bytes();
    for pos in filename_occurrences(lower) {
        let mut i = pos + NEEDLE.len();
        i = skip_ws(lb, i);
        if i >= lb.len() || lb[i] != b'=' {
            continue;
        }
        i += 1;
        i = skip_ws(lb, i);
        if i >= lb.len() || lb[i] != b'"' {
            continue;
        }
        i += 1;
        let start = i;
        let mut j = i;
        while j < ob.len() && ob[j] != b'"' {
            j += 1;
        }
        if j >= ob.len() || j == start {
            continue; // tanpa kutip penutup / kosong (`[^"]+`)
        }
        return Some(cd[start..j].trim().to_string());
    }
    None
}

fn scan_filename_bare(cd: &str, lower: &str) -> Option<String> {
    let lb = lower.as_bytes();
    let ob = cd.as_bytes();
    for pos in filename_occurrences(lower) {
        let mut i = pos + NEEDLE.len();
        i = skip_ws(lb, i);
        if i >= lb.len() || lb[i] != b'=' {
            continue;
        }
        i += 1;
        i = skip_ws(lb, i);
        let start = i;
        let mut j = i;
        while j < ob.len() && ob[j] != b';' {
            j += 1;
        }
        if j == start {
            continue;
        }
        return Some(
            cd[start..j]
                .trim_matches(|c| c == '"' || c == ' ')
                .to_string(),
        );
    }
    None
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Decode `%XX` -> byte lalu UTF-8 lossy (meniru `Uri.UnescapeDataString` + pemakaian UTF-8).
/// `+` TIDAK diartikan spasi (bukan form-encoding).
fn percent_decode_utf8(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

