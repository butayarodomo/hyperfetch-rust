//! Verifikasi dunia nyata (Task 18): satu unduhan nyata dari internet dibandingkan
//! byte-per-byte dengan `curl.exe` lewat sha256.
//!
//! Test ini `#[ignore]` supaya suite normal tetap hermetik. Jalankan eksplisit:
//!
//! ```bash
//! curl.exe -sL -o gh_ref.msi https://github.com/cli/cli/releases/download/v2.63.2/gh_2.63.2_windows_amd64.msi
//! export HF_REAL_SHA256=$(sha256sum gh_ref.msi | cut -d' ' -f1)
//! cargo test --release --test real_world -- --ignored --nocapture
//! ```
//!
//! `HF_REAL_SHA256` WAJIB: tanpa acuan eksternal test hanya membuktikan "engine
//! menghasilkan sha256", bukan "engine menghasilkan file yang benar".

use std::path::PathBuf;

/// Direktori scratch segar di `$TEMP` (di luar repo, jadi tidak pernah masuk `git status`).
fn scratch() -> PathBuf {
    let base = std::env::var("TEMP")
        .or_else(|_| std::env::var("TMPDIR"))
        .expect("TEMP/TMPDIR harus ada");
    let d = PathBuf::from(base)
        .join("hf_rust_tests")
        .join("real_world");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[tokio::test]
#[ignore = "mengunduh dari internet; jalankan eksplisit dengan --ignored"]
async fn github_release_asset_matches_curl_sha256() {
    let url = std::env::var("HF_REAL_URL").unwrap_or_else(|_| {
        "https://github.com/cli/cli/releases/download/v2.63.2/gh_2.63.2_windows_amd64.msi".into()
    });
    let expected = std::env::var("HF_REAL_SHA256")
        .expect("set HF_REAL_SHA256 dari `sha256sum` hasil curl.exe (acuan eksternal wajib)");
    let expected = expected.trim().to_ascii_lowercase();
    assert_eq!(
        expected.len(),
        64,
        "sha256 dari curl.exe harus 64 hex, dapat {expected:?}"
    );
    assert!(
        expected.bytes().all(|b| b.is_ascii_hexdigit()),
        "sha256 acuan bukan hex: {expected:?}"
    );

    let dir = scratch();
    let mut item = hyperfetch::models::DownloadItem::new(&url);
    item.save_path = dir.join("gh.msi").to_string_lossy().into_owned();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let (_c, ctl) = tokio::sync::watch::channel(false);

    let started = std::time::Instant::now();
    let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
        .run(ctl)
        .await;
    let elapsed = started.elapsed();

    let engine_sha = done.sha256.clone().unwrap_or_default();
    eprintln!("url                    = {url}");
    eprintln!("status                 = {}", done.status);
    eprintln!("error                  = {:?}", done.error_message);
    eprintln!("total_bytes            = {}", done.total_bytes);
    eprintln!("downloaded_bytes       = {}", done.downloaded_bytes);
    eprintln!("segments               = {}", done.segments.len());
    eprintln!("adaptive_connections   = {}", done.adaptive_connections);
    eprintln!("supports_range         = {}", done.supports_range);
    eprintln!("if_range validator     = etag={:?} last_modified={:?}", done.etag, done.last_modified);
    eprintln!("curl sha256 (acuan)    = {expected}");
    eprintln!("engine sha256          = {engine_sha}");
    eprintln!("elapsed                = {:.2?}", elapsed);

    assert_eq!(
        done.status,
        "Completed",
        "unduhan tidak selesai; err={:?}",
        done.error_message
    );
    assert_eq!(
        engine_sha, expected,
        "sha256 engine != sha256 curl.exe — file hasil engine BUKAN byte yang sama dengan referensi"
    );
    assert!(
        done.segments.len() >= 2,
        "aset GitHub mendukung byte range; segmen={} (jalur segmented tidak terpakai)",
        done.segments.len()
    );
    // Segmen >= 2 hanya berarti kalau file di disk memang seukuran yang diklaim.
    let on_disk = std::fs::metadata(&done.save_path)
        .unwrap_or_else(|e| panic!("file hasil tidak ada di {}: {e}", done.save_path))
        .len();
    assert_eq!(
        on_disk, done.total_bytes as u64,
        "ukuran file di disk ({on_disk}) != total_bytes ({})",
        done.total_bytes
    );
}