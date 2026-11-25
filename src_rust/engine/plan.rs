//! Rencana segmen unduhan multi-koneksi — port `src/DownloadEngine.cs`.
//!
//! Semua keputusan "bolehkah rencana ini dipakai lagi?" hidup di sini supaya engine
//! (Task 13/14) dan UI memakai aturan yang sama:
//! - hitungan segmen awal `run` (1109)
//! - `IsPlanCoherent` (541-583) — rencana harus menggambarkan file persis
//! - `CollectPendingSegments` (1599-1611)
//! - `TrySplitLargestRemainingSegment` (1612-1654)
//! - `CalculateTotalDownloaded` (1822-1836)
//! - `AreAllSegmentsComplete` (1851-1862)
//! - jendela spot-check `VerifyResumeOverlap` (592-633)
//!
//! Kontrak rentang tetap sama dengan `models::SegmentState`: `StartByte..=EndByte`
//! inklusif dan segmen selesai ketika `CurrentByte > EndByte`.

use crate::models::{status, DownloadItem, SegmentState};

/// Byte sisa minimum (C# `MinSplitBytes`) sebelum satu segmen boleh dibelah. Dibuat
/// publik supaya Task 13/14 memakai konstanta yang sama, bukan angka literal.
pub const MIN_SPLIT_BYTES: i64 = 256 * 1024;

/// Lebar jendela spot-check resume (C# `OverlapWindowBytes`): byte sebelum cursor yang
/// dibandingkan ulang dengan server sebelum resume dipercaya.
pub const OVERLAP_WINDOW_BYTES: i64 = 16 * 1024;

/// Batas atas jumlah segmen (C# `if (_item.Segments.Count >= 64) return null;`,
/// `src/DownloadEngine.cs:1616`). `split_largest_remaining` menolak membelah begitu
/// jumlah segmen mencapai nilai ini, sehingga work stealing tidak menumbuhkan segmen
/// tanpa henti. Dibuat publik supaya engine/UI memakai konstanta yang sama.
pub const MAX_SEGMENTS: usize = 64;

/// Rencana segmen awal: membagi `total` menjadi
/// `min(max_conn, max(1, total / min_split))` blok berurutan yang menutup seluruh rentang
/// `0..=total-1` tanpa celah dan tanpa tumpang tindih (paritas baris 1109-1123).
///
/// `total <= 0` menghasilkan satu segmen degenerat `[0, total-1]`; pemanggil yang tahu
/// `total <= 0` tidak seharusnya memakai rencana multi-segmen.
pub fn build_plan(total: i64, max_conn: usize, min_split: i64) -> Vec<SegmentState> {
    let min_split = min_split.max(1);
    // max_conn == 0 tidak masuk akal untuk unduhan; C# menjepitnya ke minimal 1.
    let max_conn = max_conn.max(1) as i64;
    let by_size = if total > 0 { total / min_split } else { 0 };
    let count = max_conn.min(by_size.max(1));
    let count = count as usize;
    let chunk = total / count as i64;

    (0..count)
        .map(|i| {
            let start = i as i64 * chunk;
            let end = if i == count - 1 {
                total - 1
            } else {
                (i as i64 + 1) * chunk - 1
            };
            SegmentState::new(i as i32 + 1, start, end)
        })
        .collect()
}

/// Urutan `StartByte` dari `segments` (tanpa memodifikasi masukan pemanggil).
fn sorted_by_start(segments: &[SegmentState]) -> Vec<&SegmentState> {
    let mut segs: Vec<&SegmentState> = segments.iter().collect();
    segs.sort_by_key(|s| s.start_byte);
    segs
}

/// Rencana menutup `0..total-1` tepat sekali: segmen pertama mulai di 0, tiap segmen
/// lanjut di `end_byte + 1` segmen sebelumnya, dan segmen terakhir berakhir di `total - 1`.
/// Menolak celah, tumpang tindih, segmen di luar `total`, dan rencana kosong.
pub fn plan_coverage_ok(segments: &[SegmentState], total: i64) -> bool {
    if segments.is_empty() {
        return false;
    }
    let mut expected = 0i64;
    for s in sorted_by_start(segments) {
        if s.start_byte < 0 || s.end_byte < s.start_byte {
            return false;
        }
        if s.start_byte >= total || s.end_byte >= total {
            return false;
        }
        // Setiap byte file harus ditutup tepat sekali.
        if s.start_byte != expected {
            return false;
        }
        expected = s.end_byte + 1;
    }
    expected == total
}

/// Rencana yang bisa dipakai lagi harus menggambarkan file persis: segmen di dalam ukuran
/// yang diketahui, tanpa celah/tumpang tindih, dan progress yang muat terhadap byte di
/// disk (`file_len`, `-1` berarti "tak diketahui"). Plan yang berasal dari file yang
/// berubah ukuran, meta setengah tertulis, atau entri basi yang menunjuk melewati EOF
/// ditolak, bukan diresume.
pub fn is_plan_coherent(item: &DownloadItem, file_len: i64) -> bool {
    if item.segments.is_empty() {
        return false;
    }

    let total = item.total_bytes;
    if total > 0 {
        for s in &item.segments {
            if s.start_byte < 0 || s.end_byte < s.start_byte {
                return false;
            }
            if s.start_byte >= total || s.end_byte >= total {
                return false;
            }
            // CurrentByte adalah byte terakhir yang diterima, jadi paling jauh `EndByte + 1`.
            if s.current_byte < s.start_byte || s.current_byte > s.end_byte + 1 {
                return false;
            }
        }

        let mut expected = 0i64;
        for s in sorted_by_start(&item.segments) {
            if s.start_byte != expected {
                return false;
            }
            expected = s.end_byte + 1;
        }
        if expected != total {
            return false;
        }
    }

    if file_len >= 0 {
        if total > 0 && file_len > total {
            return false; // lebih tinggi dari target
        }
        for s in &item.segments {
            // Progress tidak boleh lebih jauh dari byte yang benar-benar ada di disk.
            if s.current_byte > file_len {
                return false;
            }
        }
    }

    true
}

/// Indeks segmen yang belum selesai (`!is_complete`, yaitu `current_byte <= end_byte`),
/// mempertahankan urutan asli `segments` (port `CollectPendingSegments`).
pub fn collect_pending(segments: &[SegmentState]) -> Vec<usize> {
    segments
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.is_complete())
        .map(|(i, _)| i)
        .collect()
}

/// Membelah segmen aktif yang punya sisa terbesar menjadi dua separuh yang tetap menutup
/// rentang tanpa celah. Hanya membelah bila sisa itu minimal `2 * min_split` dan jumlah
/// segmen belum mencapai batas (port `TrySplitLargestRemainingSegment`).
///
/// Mengembalikan indeks segmen yang dibelah (separuh kiri); separuh kanan yang baru
/// selalu menjadi elemen terakhir `segments`.
pub fn split_largest_remaining(segments: &mut Vec<SegmentState>, min_split: i64) -> Option<usize> {
    split_largest_remaining_with_claims(segments, None, min_split)
}

/// Varian [`split_largest_remaining`] yang memperhitungkan `claims` (cursor klaim di memori/
/// writer asinkron yang belum seluruhnya tercatat ke `current_byte` di disk), sehingga
/// work stealing tidak pernah membelah byte yang sedang diantrekan ke disk (paritas MDM
/// `Planner::claim` / `reserved`). Bila diberikan, `claims` juga diperbarui untuk segmen baru.
pub fn split_largest_remaining_with_claims(
    segments: &mut Vec<SegmentState>,
    claims: Option<&mut Vec<i64>>,
    min_split: i64,
) -> Option<usize> {
    if segments.len() >= MAX_SEGMENTS {
        return None;
    }
    let min_split = min_split.max(1);

    let mut largest: Option<(usize, i64, i64)> = None;
    for (i, s) in segments.iter().enumerate() {
        let st = s.status.as_str();
        if st == status::RECEIVING || st == status::CONNECTING || st == status::WAITING {
            let claimed = claims
                .as_deref()
                .and_then(|c| c.get(i).copied())
                .unwrap_or(s.current_byte);
            let floor = s.current_byte.max(claimed);
            let rem = s.end_byte - floor + 1;
            if rem > largest.map_or(0, |(_, _, r)| r) {
                largest = Some((i, floor, rem));
            }
        }
    }

    let (idx, floor, max_rem) = largest?;
    if max_rem < min_split * 2 {
        return None;
    }

    let mid = floor + max_rem / 2;
    let old_end = segments[idx].end_byte;
    segments[idx].end_byte = mid - 1;

    let new_id = segments.len() as i32 + 1;
    let mut new_seg = SegmentState::new(new_id, mid, old_end);
    new_seg.status = status::WAITING.into();
    segments.push(new_seg);
    if let Some(c) = claims {
        c.push(mid);
    }

    Some(idx)
}

/// Semua segmen selesai (`CurrentByte > EndByte`). Rencana kosong tidak dianggap selesai
/// (port `AreAllSegmentsComplete`).
pub fn all_segments_complete(segments: &[SegmentState]) -> bool {
    if segments.is_empty() {
        return false;
    }
    segments.iter().all(|s| s.is_complete())
}

/// Total byte terunduh: untuk tiap segmen `clamp(CurrentByte, StartByte, EndByte+1) - StartByte`,
/// dijumlah (port `CalculateTotalDownloaded`). Tanpa penjepitan terhadap `total_bytes`
/// karena pemanggil (engine) yang memegang `item`.
pub fn total_downloaded(segments: &[SegmentState]) -> i64 {
    segments
        .iter()
        .map(|s| {
            let done = s.current_byte.min(s.end_byte + 1) - s.start_byte;
            done.max(0)
        })
        .sum()
}

/// Rentang spot-check resume untuk tiap segmen yang sudah punya progress
/// (`CurrentByte > StartByte`). Tupel yang dikembalikan adalah `(id, from, to_exclusive)`:
/// `from = max(StartByte, CurrentByte - OVERLAP_WINDOW_BYTES)`, dan `to_exclusive` adalah
/// batas **EKSKLUSIF** = `CurrentByte`, setara rentang inklusif `from ..= to_exclusive - 1`
/// di C# (`src/DownloadEngine.cs:605-606`, `VerifyResumeOverlap`). Rentang `[from,
/// to_exclusive)` identik dengan `[from, CurrentByte - 1]`.
///
/// Pemanggil yang membangun header HTTP harus memakai `bytes=from-(to_exclusive - 1)`
/// (yaitu byte terakhir = `to_exclusive - 1`), bukan `bytes=from-to_exclusive`.
///
/// `total <= 0` berarti tidak ada rencana untuk diperiksa, jadi hasilnya kosong (paritas
/// `VerifyResumeOverlap` yang keluar lebih awal).
pub fn overlap_offsets(segments: &[SegmentState], window: i64, total: i64) -> Vec<(i32, i64, i64)> {
    if total <= 0 || window <= 0 {
        return Vec::new();
    }

    let mut out = Vec::new();
    for s in segments {
        if s.current_byte <= s.start_byte {
            continue;
        }
        let span = s.current_byte - s.start_byte;
        let win = window.min(span);
        if win <= 0 {
            continue;
        }
        let from = (s.current_byte - win).max(s.start_byte);
        let to = s.current_byte;
        out.push((s.id, from, to));
    }
    out
}
