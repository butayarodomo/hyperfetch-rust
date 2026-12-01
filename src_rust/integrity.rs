//! Port Rust dari `src/Integrity.cs` (28-511): `HashAlgorithmKind`, `HashExpectation`
//! (parser digest user + header), `ServerDigest::from_headers`, `FileHasher`, `DiskGuard`
//! dan `Durability`.
//!
//! Perilaku dipertahankan persis:
//! - Label algoritma dinormalisasi (buang spasi/kuotes, huruf kecil, buang `-`/`_`)
//!   sebelum dipetakan ke enum (`sha-256`, `sha256`, `sha512`, `md5`, `crc32`, `crc`).
//! - Nilai boleh hex (panjang genap, semua digit hex) atau base64 standar (alias
//!   URL-safe `-`/`_` diterima lalu dipetakan ke `+`/`/`, padding ditambahkan bila perlu).
//! - Bentuk `algo=value`, `algo:value`, `algo=:value:` (RFC 9530) dan hash tanpa label
//!   (panjang 4/16/20/32/64 byte menandakan crc32/md5/sha1/sha256/sha512).
//! - Saat server mengumumkan beberapa digest, yang terkuat menang (`strength`).
//! - Hashing streaming buffer 64 KB; crc32 memakai `crc32fast` lalu `to_be_bytes`
//!   (big-endian, sama dengan `ComputeCrc32` C#). Ketidakcocokan `verify` → `Ok(false)`.
//! - `DiskGuard` memakai `GetDiskFreeSpaceExW`; transfer lolos bila
//!   `free >= needed + RESERVE_BYTES` (32 MiB), pesan memakai `format_bytes`.

use crate::format::format_bytes;
use base64::Engine as _;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};


/// Checksum yang didukung, urut dari lemah ke kuat (paritas `HashAlgorithmKind` C#).
/// `Copy` supaya nyaman disimpan/dibandingkan di struct tanpa clone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HashAlgorithmKind {
    Crc32,
    Md5,
    Sha1,
    Sha256,
    Sha512,
}

impl HashAlgorithmKind {
    /// Normalisasi nama algoritma (paritas `TryAlgorithmFromName`): trim, buang kuotes,
    /// huruf kecil, buang `-`/`_`, lalu petakan ke enum. `None` bila tak dikenal.
    pub fn from_name(name: &str) -> Option<Self> {
        let n: String = name
            .trim()
            .trim_matches('"')
            .to_lowercase()
            .chars()
            .filter(|c| *c != '-' && *c != '_')
            .collect();
        match n.as_str() {
            "crc32" | "crc" => Some(Self::Crc32),
            "md5" => Some(Self::Md5),
            "sha1" => Some(Self::Sha1),
            "sha256" | "sha2256" => Some(Self::Sha256),
            "sha512" => Some(Self::Sha512),
            _ => None,
        }
    }

    /// Token stabil untuk `downloads.json` (paritas `AlgoToken`).
    pub fn algo_token(self) -> &'static str {
        match self {
            Self::Crc32 => "crc32",
            Self::Md5 => "md5",
            Self::Sha1 => "sha1",
            Self::Sha512 => "sha512",
            Self::Sha256 => "sha256",
        }
    }

    /// Nama tampilan manusia (paritas `AlgoName`).
    pub fn algo_name(self) -> &'static str {
        match self {
            Self::Crc32 => "CRC32",
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA-1",
            Self::Sha512 => "SHA-512",
            Self::Sha256 => "SHA-256",
        }
    }

    /// Skor kekuatan; yang tertinggi dipilih saat server mengumumkan beberapa digest
    /// (paritas `Strength`): Sha512 > Sha256 > Sha1 > Md5 > Crc32.
    pub fn strength(self) -> i32 {
        match self {
            Self::Sha512 => 5,
            Self::Sha256 => 4,
            Self::Sha1 => 3,
            Self::Md5 => 2,
            Self::Crc32 => 1,
        }
    }

    /// Panjang digest dalam byte (paritas `DigestLength`): crc32=4, md5=16, sha1=20,
    /// sha256=32, sha512=64.
    pub fn digest_length(self) -> usize {
        match self {
            Self::Crc32 => 4,
            Self::Md5 => 16,
            Self::Sha1 => 20,
            Self::Sha256 => 32,
            Self::Sha512 => 64,
        }
    }
}

/// Satu digest yang diharapkan, lengkap dengan algoritmanya (paritas `HashExpectation`).
#[derive(Clone, PartialEq, Eq)]
pub struct HashExpectation {
    pub algo: HashAlgorithmKind,
    pub value: Vec<u8>,
    pub source: String,
}

impl fmt::Debug for HashExpectation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HashExpectation")
            .field("algo", &self.algo)
            .field("value", &hex::encode(&self.value))
            .field("source", &self.source)
            .finish()
    }
}

impl HashExpectation {
    pub fn new(algo: HashAlgorithmKind, value: Vec<u8>, source: impl Into<String>) -> Self {
        Self {
            algo,
            value,
            source: source.into(),
        }
    }

    /// Digest sebagai hex huruf kecil (paritas `Hex` / `FileHasher.ToHex`).
    pub fn hex(&self) -> String {
        hex::encode(&self.value)
    }

    /// Bentuk round-trip stabil untuk `downloads.json` (`"sha256:ab12..."`).
    pub fn to_storage_string(&self) -> String {
        format!("{}:{}", self.algo.algo_token(), self.hex())
    }

    /// Digest yang diketik/ditempel user: `"sha256:ab..."`, `"sha-256=ab..."`, atau hash
    /// hex tanpa label (panjang menentukan), opsional diikuti nama file (`... *file.iso`).
    /// `None` bila teks tak terbaca sebagai digest (paritas `Parse`).
    pub fn parse(text: &str, source: &str) -> Option<Self> {
        if text.trim().is_empty() {
            return None;
        }

        let mut body = text.trim();
        let mut named: Option<HashAlgorithmKind> = None;

        // Pemisah = posisi ':' atau '=' yang paling awal (hanya dipakai bila > 0).
        let sep = match (body.find(':'), body.find('=')) {
            (Some(c), Some(e)) => Some(c.min(e)),
            (Some(c), None) => Some(c),
            (None, Some(e)) => Some(e),
            (None, None) => None,
        };

        if let Some(s) = sep {
            if s > 0 {
                if let Some(a) = HashAlgorithmKind::from_name(&body[..s]) {
                    named = Some(a);
                    body = &body[s + 1..];
                }
            }
        }

        let mut token = body.trim();
        if let Some(i) = token.find(|c: char| c == ' ' || c == '\t' || c == '*') {
            token = &token[..i];
        }
        let token = token.trim().trim_matches(':').trim_matches('"').trim();

        let (algo, value) = match named {
            Some(a) => (a, decode_digest(token, Some(a.digest_length()))?),
            None => {
                let value = decode_digest(token, None)?;
                (algorithm_from_length(value.len())?, value)
            }
        };

        Some(HashExpectation::new(algo, value, source))
    }

    /// Satu pasangan `name=value` dari header server (paritas `FromHeaderValue`).
    /// Nilai telanjang (Content-MD5, dan pasangan `md5`/`crc32c` pada x-goog-hash)
    /// didekode lalu ditipekan berdasarkan panjangnya.
    pub fn from_header_value(_header_name: &str, part: &str, source: &str) -> Option<Self> {
        if part.trim().is_empty() {
            return None;
        }

        let mut text = part.trim();
        let mut named: Option<HashAlgorithmKind> = None;

        if let Some(eq) = text.find('=') {
            if eq > 0 {
                if let Some(a) = HashAlgorithmKind::from_name(&text[..eq]) {
                    named = Some(a);
                    text = &text[eq + 1..];
                }
            }
        }

        let mut text = text.trim();
        text = text.trim_matches(':').trim_matches('"');
        if let Some(i) = text.find(|c: char| c == ' ' || c == '\t') {
            text = &text[..i];
        }
        if text.is_empty() {
            return None;
        }

        let value = decode_digest(text, named.map(|a| a.digest_length()))?;
        let algo = match named {
            Some(a) => a,
            None => algorithm_from_length(value.len())?,
        };

        Some(HashExpectation::new(algo, value, source))
    }
}

/// Algoritma dari panjang digest tanpa label (paritas cabang `switch (value.Length)`).
/// 4=crc32, 16=md5, 20=sha1, 32=sha256, 64=sha512; selain itu `None`.
fn algorithm_from_length(len: usize) -> Option<HashAlgorithmKind> {
    match len {
        4 => Some(HashAlgorithmKind::Crc32),
        16 => Some(HashAlgorithmKind::Md5),
        20 => Some(HashAlgorithmKind::Sha1),
        32 => Some(HashAlgorithmKind::Sha256),
        64 => Some(HashAlgorithmKind::Sha512),
        _ => None,
    }
}

/// Dekode token digest (paritas `DecodeDigest` + perbaikan review "major"): kandidat hex
/// dan base64 dihitung, lalu dipilih berdasar **panjang byte** yang diminta.
///
/// - `expected = Some(n)` (label algoritma diketahui): pakai hex bila hasilnya tepat `n`
///   byte; kalau tidak, base64 bila tepat `n` byte; bila dua-duanya tidak cocok,
///   kembalikan `None` (jangan pernah menghasilkan byte dengan panjang salah). Bila
///   kedua bentuk cocok, hex menang (port C# memakai hex lebih dulu).
/// - `expected = None` (tanpa label): hex didahulukan bila ada, jatuh ke base64 (paritas
///   `DecodeDigest` C#); algoritma ditentukan belakangan dari panjangnya.
///
/// Alias URL-safe base64 `-`/`_` dipetakan ke `+`/`/`, padding ditambahkan bila perlu;
/// panjang `% 4 == 1` mustahil → base64 gagal.
fn decode_digest(token: &str, expected: Option<usize>) -> Option<Vec<u8>> {
    if token.is_empty() {
        return None;
    }

    let hex_candidate: Option<Vec<u8>> =
        if token.len() % 2 == 0 && token.chars().all(|c| c.is_ascii_hexdigit()) {
            hex::decode(token).ok()
        } else {
            None
        };

    let base64_candidate: Option<Vec<u8>> = {
        let normalized: String = token
            .chars()
            .map(|c| match c {
                '-' => '+',
                '_' => '/',
                other => other,
            })
            .collect();

        let rem = normalized.len() % 4;
        if rem == 1 {
            None
        } else {
            let padded = match rem {
                2 => format!("{normalized}=="),
                3 => format!("{normalized}="),
                _ => normalized,
            };
            base64::engine::general_purpose::STANDARD
                .decode(padded)
                .ok()
        }
    };

    match expected {
        Some(n) => {
            if let Some(bytes) = &hex_candidate {
                if bytes.len() == n {
                    return Some(bytes.clone());
                }
            }
            if let Some(bytes) = &base64_candidate {
                if bytes.len() == n {
                    return Some(bytes.clone());
                }
            }
            None
        }
        None => hex_candidate.or(base64_candidate),
    }
}

/// Membaca digest whole-file yang diumumkan server (paritas `ServerDigest`).
///
/// Memindai header dengan urutan seperti C# dan memilih kekuatan tertinggi; setiap
/// nilai dapat memuat beberapa digest dipisah koma (mis. `crc32=...,md5=...`).
/// Prefiks Google `crc32c=` sengaja tidak dipetakan (bukan `crc32`) dan diabaikan;
/// pasangan `md5=` pada `x-goog-hash` tetap ditipekan berdasarkan panjang.
pub struct ServerDigest;

impl ServerDigest {
    /// Urutan pemindaian sama dengan `ServerDigest.HeaderNames` C#.
    const HEADER_NAMES: [&'static str; 6] = [
        "Repr-Digest",
        "Content-Digest",
        "Digest",
        "x-goog-hash",
        "Content-MD5",
        "Content-SHA256",
    ];

    pub fn from_headers(headers: &[(String, String)]) -> Option<HashExpectation> {
        let mut best: Option<HashExpectation> = None;

        for name in Self::HEADER_NAMES {
            for (header_name, raw) in headers {
                if !header_name.eq_ignore_ascii_case(name) {
                    continue;
                }
                let raw = raw.trim();
                if raw.is_empty() {
                    continue;
                }

                for part in raw.split(',') {
                    let candidate = HashExpectation::from_header_value(name, part, "server");
                    let Some(candidate) = candidate else { continue };
                    let replace = match &best {
                        None => true,
                        // Strictly greater: pada seri, yang pertama ditemukan menang.
                        Some(current) => candidate.algo.strength() > current.algo.strength(),
                    };
                    if replace {
                        best = Some(candidate);
                    }
                }
            }
        }

        best
    }
}

/// Port Rust dari `FileHasher` C# (`src/Integrity.cs:326-441`). Hashing streaming
/// (buffer 64 KB) dan perbandingan digest yang dapat ditindaklanjuti.
pub struct FileHasher;

impl FileHasher {
    /// Digest sebagai hex huruf kecil (paritas `FileHasher.ToHex`).
    pub fn to_hex(value: &[u8]) -> String {
        hex::encode(value)
    }

    /// Hitung digest mentah dari file (paritas `Compute(out problem)`).
    /// Hanya kegagalan I/O (file tak ada / tak terbaca) yang menjadi `Err`.
    pub fn compute(path: &Path, algo: HashAlgorithmKind) -> Result<Vec<u8>, String> {
        if path.as_os_str().is_empty() || !path.is_file() {
            return Err(format!("file not found: {}", path.display()));
        }
        let mut file =
            File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;

        match algo {
            HashAlgorithmKind::Crc32 => {
                // Paritas `ComputeCrc32`: CRC-32/ISO-HDLC, hasil 4 byte big-endian.
                let mut hasher = crc32fast::Hasher::new();
                let mut buf = vec![0u8; 1 << 16];
                loop {
                    let n = file
                        .read(&mut buf)
                        .map_err(|e| format!("read {}: {e}", path.display()))?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                }
                Ok(hasher.finalize().to_be_bytes().to_vec())
            }
            HashAlgorithmKind::Md5 => stream_digest::<md5::Md5>(&mut file, path),
            HashAlgorithmKind::Sha1 => stream_digest::<sha1::Sha1>(&mut file, path),
            HashAlgorithmKind::Sha256 => stream_digest::<sha2::Sha256>(&mut file, path),
            HashAlgorithmKind::Sha512 => stream_digest::<sha2::Sha512>(&mut file, path),
        }
    }

    /// `compute` sebagai hex huruf kecil (paritas `ComputeHex`).
    pub fn compute_hex(path: &Path, algo: HashAlgorithmKind) -> Result<String, String> {
        Ok(Self::to_hex(&Self::compute(path, algo)?))
    }

    /// Hitung dan bandingkan dengan digest yang diharapkan (paritas `Verify`).
    /// Ketidakcocokan → `Ok(false)`; `Err` hanya bila file tidak terbaca.
    pub fn verify(path: &Path, expected: &HashExpectation) -> Result<bool, String> {
        // Tanpa nilai yang diharapkan tidak ada yang bisa diverifikasi — C# mengembalikan
        // `true` untuk `expected == null` / `Value == null`, jadi kosong dianggap lolos.
        if expected.value.is_empty() {
            return Ok(true);
        }
        let actual = Self::compute(path, expected.algo)?;
        Ok(actual == expected.value)
    }
}

/// Aliran file lewat trait `Digest` (sha2/sha1/md-5), buffer 64 KB.
fn stream_digest<D: sha2::Digest>(file: &mut File, path: &Path) -> Result<Vec<u8>, String> {
    let mut hasher = D::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_vec())
}

/// Port Rust dari `DiskGuard` C# (`src/Integrity.cs:448-485`). Guard ruang bebas:
/// transfer ditolak sebelum satu byte pun ditulis bila volume tak cukup.
pub struct DiskGuard;

impl DiskGuard {
    /// Ruang yang ditahan di atas kebutuhan transfer (paritas `ReserveBytes`): 32 MiB.
    pub const RESERVE_BYTES: i64 = 32 * 1024 * 1024;

    /// Pastikan `needed` byte plus cadangan `RESERVE_BYTES` muat di volume yang memuat `dir`.
    ///
    /// - `Ok(free)` — ruang bebas cukup (`free >= needed + RESERVE_BYTES`).
    /// - `Err(pesan)` — transfer ditolak; pesan memuat `Not enough free disk space`.
    ///
    /// Transfer dengan `needed <= 0` diloloskan tanpa cek. Bila ruang bebas tak bisa
    /// ditentukan, unduhan **tidak** diblokir (paritas C# yang menelan kegagalan cek).
    pub fn check(dir: &Path, needed: i64) -> Result<i64, String> {
        if needed <= 0 {
            return Ok(-1);
        }

        // Naik ke direktori yang benar-benar ada (paritas walk-up C#).
        let mut probe = dir;
        loop {
            if probe.as_os_str().is_empty() {
                return Ok(-1);
            }
            if probe.exists() {
                break;
            }
            match probe.parent() {
                Some(p) if !p.as_os_str().is_empty() => probe = p,
                _ => return Ok(-1),
            }
        }

        let Some(root) = drive_root(probe) else {
            return Ok(-1);
        };

        let free = match available_free_bytes(&root) {
            Ok(v) => v.min(i64::MAX as u64) as i64,
            // C# menelan kegagalan cek dan tetap mengizinkan unduhan.
            Err(_) => return Ok(-1),
        };

        if free >= needed.saturating_add(Self::RESERVE_BYTES) {
            return Ok(free);
        }

        let drive = root.to_string_lossy();
        let drive = if drive == "/" {
            "/"
        } else {
            drive.trim_end_matches('\\')
        };
        Err(format!(
            "Not enough free disk space on {drive}: {} is needed but only {} is available. \
             Free some space, then press Resume.",
            format_bytes(needed),
            format_bytes(free)
        ))
    }
}

/// Akar volume dari sebuah path Windows (`C:\a\b` → `C:\`; UNC `\\srv\share\a` →
/// `\\srv\share\`). `None` bila path tidak punya prefiks volume (mis. relatif).
#[cfg(windows)]
fn drive_root(dir: &Path) -> Option<PathBuf> {
    use std::path::Component;
    match dir.components().next() {
        Some(Component::Prefix(prefix)) => {
            let mut s = prefix.as_os_str().to_os_string();
            s.push("\\");
            Some(PathBuf::from(s))
        }
        Some(Component::RootDir) => Some(PathBuf::from("\\")),
        _ => None,
    }
}

/// Di non-Windows, naik ke ancestor terdekat yang ada (fallback `/`) agar `statvfs`
/// memeriksa mount point aktual direktori tujuan.
#[cfg(not(windows))]
fn drive_root(dir: &Path) -> Option<PathBuf> {
    for anc in dir.ancestors() {
        if anc.exists() && !anc.as_os_str().is_empty() {
            return Some(anc.to_path_buf());
        }
    }
    Some(PathBuf::from("/"))
}

/// Ruang bebas tersedia bagi pemanggil di `root` (paritas `DriveInfo.AvailableFreeSpace`
/// lewat `GetDiskFreeSpaceExW`).
#[cfg(windows)]
fn available_free_bytes(root: &Path) -> Result<u64, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = root
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free as *mut u64),
            Some(&mut total as *mut u64),
            Some(&mut total_free as *mut u64),
        )
    }
    .map_err(|e| format!("GetDiskFreeSpaceExW({}) gagal: {e}", root.display()))?;
    Ok(free)
}

/// Ruang bebas tersedia bagi pemanggil di `root` Linux via `libc::statvfs`.
#[cfg(target_os = "linux")]
fn available_free_bytes(root: &Path) -> Result<u64, String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(root.as_os_str().as_bytes())
        .map_err(|e| format!("path mengandung NUL byte ({}): {e}", root.display()))?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return Err(format!(
            "statvfs({}) gagal: {}",
            root.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

/// Platform non-Windows/non-Linux: jangan pernah memblokir unduhan.
#[cfg(all(not(windows), not(target_os = "linux")))]
fn available_free_bytes(_root: &Path) -> Result<u64, String> {
    Ok(u64::MAX)
}

/// Port Rust dari `Durability` C# (`src/Integrity.cs:492-509`). Membuat file selesai
/// benar-benar durable sebelum dilaporkan lengkap (setara `FlushFileBuffers`).
pub struct Durability;

impl Durability {
    /// Paksa byte turun ke disk (paritas `FlushToDisk`): buka untuk tulis lalu `sync_all`.
    /// `Err` bila file tidak ada / tak bisa dibuka / gagal flush.
    pub fn flush_to_disk(path: &Path) -> Result<(), String> {
        if path.as_os_str().is_empty() {
            return Err("file not found".to_string());
        }
        let file = OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|e| format!("cannot flush {}: {e}", path.display()))?;
        file.sync_all()
            .map_err(|e| format!("cannot flush {}: {e}", path.display()))?;
        Ok(())
    }
}
