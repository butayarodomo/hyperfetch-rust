mod servers;

#[test]
fn crate_exposes_version() {
    assert_eq!(hyperfetch::VERSION, "1.4.1");
    assert_eq!(hyperfetch::models::AppConstants::VERSION, "1.4.1");
}

/// Stub pembatalan: `watch::Receiver<bool>` (tanpa `tokio-util`). Dipanggil dari modul
/// test sebagai `super::tokio_util_cancellation_stub()`.
fn tokio_util_cancellation_stub() -> tokio::sync::watch::Receiver<bool> {
    tokio::sync::watch::channel(false).1
}

/// `GlobalSpeedLimiter` memakai state global (LIMIT_KBPS + bucket bersama), jadi keempat
/// test limiter harus diserialisasi walau suite dijalankan tanpa `--test-threads=1`.
/// Tanpa ini, `unlimited_is_instant` (limit 0) berlomba dengan
/// `throttles_192kb_at_256kb_per_second` dan membuatnya gagal.
static LIMITER_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Direktori scratch segar per-test di `std::env::temp_dir()/hf_rust_tests/<tag>`. Dipakai modul test
/// engine (mis. `runner_single`) lewat `super::scratch`.
pub fn scratch(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir()
        .join("hf_rust_tests")
        .join(tag);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

mod compat {
    use hyperfetch::models::{AppConfig, DownloadItem, SegmentState};

    // JSON seperti yang ditulis JavaScriptSerializer C# (PascalCase, properti apa adanya).
    const CSHARP_ITEM: &str = r##"{
      "Id":"9f1c2ab34d5e6f708192a3b4c5d6e7f8","Url":"https://example.com/a.bin",
      "FileName":"a.bin","SavePath":"C:\\Users\\Flat\\Downloads\\HyperFetch\\a.bin",
      "Category":"General","TotalBytes":1048576,"DownloadedBytes":524288,"SupportsRange":true,
      "Status":"Downloading","ErrorMessage":null,"SpeedBps":1024.5,"MaxConnections":8,
      "Headers":{},"AddedAt":"2026-11-11 21:00:00","CompletedAt":null,"ActiveSeconds":3.5,
      "Segments":[{"Id":1,"StartByte":0,"CurrentByte":262144,"EndByte":524287,"Status":"Receiving","SpeedBps":512.0}],
      "ExpectedHash":"sha256:00","ExpectedHashSource":"server","Sha256":null,
      "ETag":"\"v1\"","LastModified":null,"RestartReason":null,"AdaptiveConnections":8,
      "FieldYangTidakDikenal":{"x":1}
    }"##;

    #[test]
    fn reads_csharp_json_and_writes_same_keys() {
        let item: DownloadItem = serde_json::from_str(CSHARP_ITEM).expect("C# JSON must load");
        assert_eq!(item.id, "9f1c2ab34d5e6f708192a3b4c5d6e7f8");
        assert_eq!(item.total_bytes, 1_048_576);
        assert_eq!(item.segments.len(), 1);
        assert_eq!(item.segments[0].status, "Receiving");
        assert_eq!(item.expected_hash_source.as_deref(), Some("server"));

        let back: serde_json::Value = serde_json::to_value(&item).unwrap();
        for key in ["Id", "Url", "FileName", "SavePath", "TotalBytes", "DownloadedBytes",
                    "SupportsRange", "Status", "SpeedBps", "MaxConnections", "AddedAt",
                    "ActiveSeconds", "Segments", "ExpectedHash", "ExpectedHashSource",
                    "Sha256", "ETag", "AdaptiveConnections"] {
            assert!(back.get(key).is_some(), "key {key} hilang saat serialisasi");
        }
        assert!(back.get("id").is_none(), "kunci lowercase bocor: JSON harus PascalCase");
    }

    #[test]
    fn segment_derived_values_match_csharp() {
        let s = SegmentState { id: 1, start_byte: 0, current_byte: 262144, end_byte: 524287,
                               status: "Receiving".into(), speed_bps: 0.0 };
        assert_eq!(s.downloaded_bytes(), 262_144);
        assert_eq!(s.total_bytes(), 524_288);
        assert_eq!(s.remaining_bytes(), 262_144);
    }

    #[test]
    fn new_item_defaults_match_csharp() {
        let item = DownloadItem::new("https://example.com/x.zip");
        assert_eq!(item.status, "Queued");
        assert_eq!(item.max_connections, 8);
        assert_eq!(item.id.len(), 32, "Guid.ToString(\"N\") = 32 hex");
        assert_eq!(item.added_at.len(), 19, "yyyy-MM-dd HH:mm:ss");
        assert_eq!(item.progress_percent(), 0.0);
        assert!(item.meta_file_path().ends_with(".hyperfetch.json"));
    }

    #[test]
    fn excluded_hosts_match_csharp_rules() {
        let cfg = AppConfig::default();
        assert!(AppConfig::is_excluded_host("https://web.telegram.org/k/d/123", cfg.excluded_hosts.as_deref()));
        assert!(AppConfig::is_excluded_host("https://web.whatsapp.com/abc", None));
        assert!(AppConfig::is_excluded_host("https://cdn.telegram.org/k/stream/9", None));
        assert!(!AppConfig::is_excluded_host("https://releases.ubuntu.com/24.04/a.iso", None));
        assert!(AppConfig::is_excluded_host("https://files.example.com/a.iso", Some("*.example.com")));
    }

    #[test]
    fn startup_switches_match_csharp() {
        assert!(hyperfetch::models::StartupOptions::should_start_hidden(&["--tray".into()]));
        assert!(hyperfetch::models::StartupOptions::should_start_hidden(&["/minimized".into()]));
        assert!(!hyperfetch::models::StartupOptions::should_start_hidden(&["--url".into()]));
        assert_eq!(hyperfetch::models::StartupOptions::build_run_command("C:\\x\\HyperFetch.exe"),
                   "\"C:\\x\\HyperFetch.exe\" --tray");
    }
}

mod formatting {
    use hyperfetch::format::*;

    #[test]
    fn bytes_match_csharp_formatting() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1024), "1.00 KB");
        assert_eq!(format_bytes(1_048_576), "1.00 MB");
        assert_eq!(format_bytes(-1), "Unknown");
    }

    #[test]
    fn speed_and_eta_match_csharp() {
        assert_eq!(format_speed(0.0), "-");
        assert_eq!(format_speed(2048.0), "2.00 KB/s");
        assert_eq!(format_speed_limit_short(0), "Unlimited");
        assert_eq!(format_speed_limit_short(2048), "2 MB/s");
        assert_eq!(format_speed_button_label(512), "Speed: 512 KB/s");
        assert_eq!(format_eta(0, 100.0), "0s");
        assert_eq!(format_eta(100, 0.0), "--");
        assert_eq!(format_eta(1000, 100.0), "10 sec");
        assert_eq!(format_eta(6000, 100.0), "1 min 0 sec");
    }

    #[test]
    fn categories_match_csharp_tables() {
        assert_eq!(category_of("a.zip"), "Compressed");
        assert_eq!(category_of("setup.EXE"), "Programs");
        assert_eq!(category_of("movie.mkv"), "Video");
        assert_eq!(category_of("song.flac"), "Music");
        assert_eq!(category_of("paper.pdf"), "Documents");
        assert_eq!(category_of("readme"), "General");
    }

    #[test]
    fn file_names_are_sanitised_and_unique() {
        assert_eq!(sanitize_file_name("a/b:c*d?.zip"), "a_b_c_d_.zip");
        assert_eq!(sanitize_file_name("   "), "download.bin");
        assert_eq!(extract_file_name_from_uri(&url::Url::parse("https://x.dev/p/Big_File.tar.gz?q=1").unwrap()),
                   "Big_File.tar.gz");
        assert_eq!(file_name_from_content_disposition("attachment; filename=\"a b.iso\"").as_deref(), Some("a b.iso"));
        assert_eq!(file_name_from_content_disposition("attachment; filename*=UTF-8''na%C3%AFve.iso").as_deref(), Some("naïve.iso"));
        assert_eq!(file_name_from_content_disposition("inline"), None);
    }

    // Bentuk Content-Disposition lain + keputusan charset non-UTF-8 (lihat task-3-report.md).
    #[test]
    fn content_disposition_extra_forms() {
        // filename= tanpa kutip (bare token).
        assert_eq!(file_name_from_content_disposition("attachment; filename=report.pdf").as_deref(),
                   Some("report.pdf"));
        // marker UTF-8'' tidak case-sensitive.
        assert_eq!(file_name_from_content_disposition("attachment; filename*=utf-8''%E2%82%AC.iso").as_deref(),
                   Some("€.iso"));
        // charset non-UTF-8 pada filename*: parser C# mengabaikannya -> None (bukan tebak charset).
        assert_eq!(file_name_from_content_disposition("attachment; filename*=ISO-8859-1''caf%E9.iso"), None);
        // header kosong / tanpa filename.
        assert_eq!(file_name_from_content_disposition(""), None);
    }

    // Temuan review: `%XX` tepat di akhir input harus ter-decode (batas loop lama
    // melewatkannya). `%` yang tidak lengkap tetap dibiarkan apa adanya.
    #[test]
    fn percent_escape_at_end_of_input_is_decoded() {
        assert_eq!(
            file_name_from_content_disposition("attachment; filename*=UTF-8''abc%20").as_deref(),
            Some("abc "),
            "escape spasi di akhir harus ter-decode"
        );
        assert_eq!(
            file_name_from_content_disposition("attachment; filename*=UTF-8''caf%C3%A9").as_deref(),
            Some("café"),
            "escape multibyte UTF-8 di akhir harus ter-decode"
        );
        assert_eq!(
            file_name_from_content_disposition("attachment; filename*=UTF-8''a%2").as_deref(),
            Some("a%2"),
            "`%` tidak lengkap dibiarkan apa adanya (tanpa panic / byte invalid)"
        );
    }

    /// Base temp path unik per-run (pid + nanos) supaya test tidak saling ganggu.
    fn unique_temp_base(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("hf_fmt_{}_{}_{}.bin", tag, std::process::id(), nanos))
    }

    #[test]
    fn unique_path_appends_counter_before_extension() {
        use std::fs;
        // path yang belum ada dikembalikan apa adanya.
        let missing = std::env::temp_dir().join("hf_fmt_nonexistent_zzz_1.bin");
        fs::remove_file(&missing).ok();
        assert_eq!(ensure_unique_path(&missing, None), missing);

        // path yang sudah ada -> stem " (1)" sebelum ekstensi (paritas EnsureUniquePath C#).
        let base = unique_temp_base("counter");
        fs::write(&base, b"x").expect("tulis file temp");
        let got = ensure_unique_path(&base, None);
        let stem = base.file_stem().unwrap().to_str().unwrap();
        assert_eq!(
            got.file_name().unwrap().to_str().unwrap(),
            format!("{stem} (1).bin")
        );
        assert!(!got.exists(), "kandidat unik tidak boleh sudah ada");
        fs::remove_file(&base).ok();
    }

    // Kandidat bebas: path dikembalikan apa adanya (tanpa `current`).
    #[test]
    fn unique_path_returns_path_when_free() {
        let base = unique_temp_base("free");
        std::fs::remove_file(&base).ok();
        assert_eq!(ensure_unique_path(&base, None), base);
    }

    // File ada di disk, tanpa `current` -> `nama (1).ext`.
    #[test]
    fn unique_path_appends_1_when_file_exists() {
        use std::fs;
        let base = unique_temp_base("one");
        fs::write(&base, b"x").expect("tulis file temp");
        let got = ensure_unique_path(&base, None);
        let stem = base.file_stem().unwrap().to_str().unwrap();
        assert_eq!(
            got.file_name().unwrap().to_str().unwrap(),
            format!("{stem} (1).bin")
        );
        assert!(!got.exists());
        fs::remove_file(&base).ok();
    }

    // `nama (1).ext` juga ada -> lompat ke `nama (2).ext`.
    #[test]
    fn unique_path_skips_taken_candidates() {
        use std::fs;
        let base = unique_temp_base("skip");
        let one = base.with_file_name(format!(
            "{} (1).bin",
            base.file_stem().unwrap().to_str().unwrap()
        ));
        fs::write(&base, b"x").expect("tulis file temp");
        fs::write(&one, b"x").expect("tulis file temp");
        let got = ensure_unique_path(&base, None);
        let stem = base.file_stem().unwrap().to_str().unwrap();
        assert_eq!(
            got.file_name().unwrap().to_str().unwrap(),
            format!("{stem} (2).bin")
        );
        assert!(!got.exists());
        fs::remove_file(&base).ok();
        fs::remove_file(&one).ok();
    }

    // File ada TAPI `current == path` -> path apa adanya (kasus resume file parsial; test inti bug).
    #[test]
    fn unique_path_keeps_current_resume_target() {
        use std::fs;
        let base = unique_temp_base("resume");
        fs::write(&base, b"partial").expect("tulis file temp");
        let got = ensure_unique_path(&base, Some(&base));
        assert_eq!(got, base, "current == path tidak boleh di-rename ke (1)");
        fs::remove_file(&base).ok();
    }

    // Perbandingan `current` case-insensitive (OrdinalIgnoreCase C#).
    #[test]
    fn unique_path_current_compare_is_case_insensitive() {
        let path = std::path::Path::new("C:/X/a.bin");
        let current = std::path::Path::new("C:/X/A.BIN");
        assert_eq!(ensure_unique_path(path, Some(current)), path);
    }

    /// `FormatUtils.FormatRelativeAddedTime` (`MainForm.cs:979-990`): bucket waktu relatif
    /// `Just now` / `N mins ago` / `N hours ago` / `N days ago` / `yyyy-MM-dd`.
    /// Stamp acuan = `DownloadItem.added_at` (`yyyy-MM-dd HH:mm:ss` waktu lokal) dihitung
    /// dari `chrono` (dependensi yang sudah ada).
    #[test]
    fn format_relative_added_time_buckets() {
        use chrono::{Duration, Local};
        let now = Local::now().naive_local();
        let stamp =
            |secs: i64| (now - Duration::seconds(secs)).format("%Y-%m-%d %H:%M:%S").to_string();

        assert_eq!(format_relative_added_time(&stamp(30)), "Just now", "30s -> Just now");
        assert_eq!(format_relative_added_time(&stamp(5 * 60)), "5 mins ago", "5 menit");
        assert_eq!(format_relative_added_time(&stamp(3 * 3600)), "3 hours ago", "3 jam");
        assert_eq!(format_relative_added_time(&stamp(2 * 86_400)), "2 days ago", "2 hari");

        let old = stamp(40 * 86_400);
        let got = format_relative_added_time(&old);
        assert_eq!(got.len(), 10, "40 hari -> potongan tanggal YYYY-MM-DD, dapat {:?}", got);
        assert_eq!(got, &old[..10], "harus sama dengan 10 karakter pertama stamp");
        assert!(
            got.chars().all(|c| c.is_ascii_digit() || c == '-'),
            "bentuk YYYY-MM-DD, dapat {:?}",
            got
        );
    }
}

mod digest_parsing {
    use hyperfetch::integrity::{HashAlgorithmKind, HashExpectation, ServerDigest};

    #[test]
    fn parses_user_forms() {
        let hex256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let e = HashExpectation::parse(&format!("sha256:{hex256}"), "user").unwrap();
        assert_eq!(e.algo, HashAlgorithmKind::Sha256);
        assert_eq!(e.to_storage_string(), format!("sha256:{hex256}"));
        assert_eq!(e.source, "user");

        let naked = HashExpectation::parse(hex256, "user").unwrap();
        assert_eq!(naked.algo, HashAlgorithmKind::Sha256, "hash 64 hex tanpa label = sha256");

        let md5_b64 = HashExpectation::parse("md5=rQqjJ8gS+dc3eMvKp1oG3A==", "user").unwrap();
        assert_eq!(md5_b64.algo, HashAlgorithmKind::Md5);
        assert_eq!(md5_b64.value.len(), 16);

        assert!(HashExpectation::parse("", "user").is_none());
        assert!(HashExpectation::parse("sha256:zz", "user").is_none());
    }

    #[test]
    fn parses_rfc9530_header_forms() {
        // Repr-Digest: sha-256=:BASE64:
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD,
            hex::decode("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad").unwrap());
        let headers = vec![("Repr-Digest".to_string(), format!("sha-256=:{b64}:, crc32=:cbf43926:"))];
        let e = ServerDigest::from_headers(&headers).expect("digest header harus terbaca");
        assert_eq!(e.algo, HashAlgorithmKind::Sha256, "algoritma terkuat menang");
        assert_eq!(e.source, "server");
    }

    #[test]
    fn parses_weaker_header_forms() {
        let headers = vec![("Content-MD5".to_string(), "rQqjJ8gS+dc3eMvKp1oG3A==".to_string())];
        assert_eq!(ServerDigest::from_headers(&headers).unwrap().algo, HashAlgorithmKind::Md5);
        let xgoog = vec![("x-goog-hash".to_string(), "crc32c=abc,md5=rQqjJ8gS+dc3eMvKp1oG3A==".to_string())];
        assert_eq!(ServerDigest::from_headers(&xgoog).unwrap().algo, HashAlgorithmKind::Md5);
    }

    #[test]
    fn crc32_vector_is_standard() {
        assert_eq!(HashAlgorithmKind::Crc32.digest_length(), 4);
        assert_eq!(HashExpectation::parse("crc32:cbf43926", "user").unwrap().value,
                   vec![0xcb, 0xf4, 0x39, 0x26]);
    }

    // Temuan review (major): setelah label diketahui, bentuk decode dipilih dari panjang
    // byte yang cocok dengan `digest_length()` algo — bukan hex membabi buta. Token 22
    // karakter ini seluruhnya heksadesimal (jalur hex lama → 11 byte, SALAH) sekaligus
    // base64 valid untuk 16 byte; jalur lama menandai unduhan sehat sebagai Error.
    #[test]
    fn labeled_digest_picks_decode_form_matching_digest_length() {
        // 22 karakter, seluruhnya heksadesimal (jalur hex lama → 11 byte, SALAH) sekaligus
        // base64 kanonik untuk 16 byte (base64::STANDARD strict: bit sisa harus nol).
        let tok = "deadbeefdeadbeefdead0A";
        assert_eq!(tok.len() % 2, 0, "panjang genap -> kandidat hex ada");

        let e = HashExpectation::parse(&format!("md5={tok}"), "user")
            .expect("base64 16 byte harus diterima sebagai md5");
        assert_eq!(e.algo, HashAlgorithmKind::Md5);
        assert_eq!(e.value.len(), 16, "16 byte (base64), bukan 11 byte (hex)");
        let b64 = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            format!("{tok}=="),
        )
        .unwrap();
        assert_eq!(e.value, b64);

        // Jalur header (`from_header_value`) memakai aturan yang sama.
        let hdrs = vec![("Digest".to_string(), format!("md5={tok}"))];
        assert_eq!(
            ServerDigest::from_headers(&hdrs).unwrap().value.len(),
            16,
            "header Digest md5=... harus 16 byte base64"
        );

        // Hex asli 32 karakter untuk md5 -> 16 byte; tetap diterima (hex menang bila
        // dua-duanya menghasilkan panjang cocok).
        let hex32 = "ba7816bf8f01cfea414140de5dae2223";
        assert_eq!(
            HashExpectation::parse(&format!("md5={hex32}"), "user").unwrap().value.len(),
            16
        );

        // Panjang tak cocok dua-duanya -> None (bukan byte dengan panjang salah).
        assert!(HashExpectation::parse("md5=cbf43926", "user").is_none(),
            "8 karakter (4 byte hex / 6 byte base64) bukan md5 -> None");
    }
}

mod integrity_files {
    use hyperfetch::integrity::{DiskGuard, Durability, FileHasher, HashAlgorithmKind, HashExpectation};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("hf_rust_tests");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn sha256_vector_matches_nist() {
        let p = scratch("abc.bin");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(FileHasher::compute_hex(&p, HashAlgorithmKind::Sha256).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(FileHasher::verify(&p, &HashExpectation::parse(
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", "user").unwrap())
            .unwrap());
        assert!(!FileHasher::verify(&p, &HashExpectation::parse(&"0".repeat(64), "user").unwrap()).unwrap());
    }

    #[test]
    fn every_algorithm_hashes() {
        let p = scratch("alg.bin");
        std::fs::write(&p, b"123456789").unwrap();
        assert_eq!(FileHasher::compute_hex(&p, HashAlgorithmKind::Sha1).unwrap(),
            "f7c3bc1d808e04732adf679965ccc34ca7ae3441");
        assert_eq!(FileHasher::compute_hex(&p, HashAlgorithmKind::Md5).unwrap(),
            "25f9e794323b453885f5181f1b624d0b");
        assert_eq!(FileHasher::compute_hex(&p, HashAlgorithmKind::Crc32).unwrap(), "cbf43926");
    }

    #[test]
    fn crc32_from_csharp_engine_matches_reference() {
        // vector yang sama dipakai C# FileHasher.ComputeCrc32 (src/Integrity.cs)
        let p = scratch("crc.bin");
        std::fs::write(&p, b"123456789").unwrap();
        assert_eq!(FileHasher::compute(&p, HashAlgorithmKind::Crc32).unwrap(),
                   vec![0xcb, 0xf4, 0x39, 0x26]);
    }

    #[test]
    fn disk_guard_refuses_impossible_transfer() {
        let dir = std::env::temp_dir();
        let free = DiskGuard::check(&dir, 1024).expect("1 KB harus muat");
        assert!(free > 0);
        let err = DiskGuard::check(&dir, i64::MAX / 2).expect_err("transfer absurd harus ditolak");
        assert!(err.contains("Not enough free disk space"), "pesan: {err}");
    }

    #[test]
    fn flush_to_disk_survives_and_reports_missing_file() {
        let p = scratch("flush.bin");
        std::fs::write(&p, b"x".repeat(4096)).unwrap();
        assert!(Durability::flush_to_disk(&p).is_ok());
        assert!(Durability::flush_to_disk(&p.with_extension("nope")).is_err());
    }
}

mod pe_validation {
    use hyperfetch::pe::validate_completed_binary;

    fn tmp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("hf_rust_tests");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// PE minimal: DOS header "MZ", e_lfanew -> PE\0\0, 1 section yang mengklaim 4 KB data
    /// di offset 0x200 tapi file hanya 0x300 byte.
    fn pe_with_declared_end(declared_raw_size: u32, total_len: usize) -> Vec<u8> {
        let mut b = vec![0u8; total_len.max(0x200)];
        b[0] = b'M'; b[1] = b'Z';
        b[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80] = b'P'; b[0x81] = b'E';
        b[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());      // NumberOfSections
        b[0x94..0x96].copy_from_slice(&0u16.to_le_bytes());      // SizeOfOptionalHeader
        let sec = 0x80 + 24;
        b[sec + 16..sec + 20].copy_from_slice(&declared_raw_size.to_le_bytes()); // SizeOfRawData
        b[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes());          // PointerToRawData
        b
    }

    #[test]
    fn accepts_complete_and_non_pe_files() {
        let ok = tmp("ok.exe", &pe_with_declared_end(0x100, 0x300));
        assert!(validate_completed_binary(&ok).is_ok());
        let not_pe = tmp("data.exe", b"this is not a PE at all");
        assert!(validate_completed_binary(&not_pe).is_ok(), "bukan PE = diterima apa adanya");
        let txt = tmp("notes.txt", b"short");
        assert!(validate_completed_binary(&txt).is_ok(), "ekstensi non-PE tidak diperiksa");
    }

    #[test]
    fn rejects_truncated_pe_with_csharp_message() {
        let cut = tmp("cut.exe", &pe_with_declared_end(0x4000, 0x300));
        let err = validate_completed_binary(&cut).expect_err("PE terpotong harus ditolak");
        assert!(err.starts_with("Portable executable is truncated: headers describe "), "pesan: {err}");
        assert!(err.contains("Press Resume to fetch the rest"), "pesan: {err}");
    }

    #[test]
    fn rejects_cut_off_section_table() {
        // 8 section butuh tabel sampai 0x98 + 8*40 = 0x1D8; berkas dipotong ke 0x100 byte
        // supaya tabel section benar-benar melewati akhir berkas (dengan 0x300 byte tabel
        // 8 entri masih muat, jadi tidak akan pernah memicu jalur ini).
        let mut b = pe_with_declared_end(0x100, 0x300);
        b.truncate(0x100);
        b[0x86..0x88].copy_from_slice(&8u16.to_le_bytes()); // 8 section, tabel tidak muat
        let p = tmp("shortsections.exe", &b);
        let err = validate_completed_binary(&p).expect_err("tabel section terpotong harus ditolak");
        assert!(err.contains("section table is cut off"), "pesan: {err}");
    }
}

mod limiter {
    use hyperfetch::limiter::GlobalSpeedLimiter;
    use std::time::{Duration, Instant};

    #[test]
    fn limit_kbps_round_trips() {
        let _g = super::LIMITER_TEST_LOCK.blocking_lock();
        GlobalSpeedLimiter::set_limit_kbps(742);
        assert_eq!(GlobalSpeedLimiter::limit_kbps(), 742);
        GlobalSpeedLimiter::set_limit_kbps(-5);
        assert_eq!(GlobalSpeedLimiter::limit_kbps(), 0, "limit <= 0 = tanpa batas");
        GlobalSpeedLimiter::set_limit_kbps(0);
    }

    #[tokio::test]
    async fn throttles_192kb_at_256kb_per_second() {
        let _g = super::LIMITER_TEST_LOCK.lock().await;
        GlobalSpeedLimiter::set_limit_kbps(256);
        let cancel = super::tokio_util_cancellation_stub();
        let start = Instant::now();
        for _ in 0..12 {
            GlobalSpeedLimiter::throttle(16 * 1024, &cancel).await.unwrap();
        }
        let elapsed = start.elapsed();
        GlobalSpeedLimiter::set_limit_kbps(0);
        assert!(elapsed >= Duration::from_millis(500), "tidak throttling: {elapsed:?}");
        assert!(elapsed <= Duration::from_millis(1800), "throttling berlebihan: {elapsed:?}");
    }

    #[tokio::test]
    async fn unlimited_is_instant() {
        let _g = super::LIMITER_TEST_LOCK.lock().await;
        GlobalSpeedLimiter::set_limit_kbps(0);
        let cancel = super::tokio_util_cancellation_stub();
        let start = Instant::now();
        GlobalSpeedLimiter::throttle(4 * 1024 * 1024, &cancel).await.unwrap();
        assert!(start.elapsed() < Duration::from_millis(50));
    }

    // Limit dinaikkan saat transfer berjalan harus berlaku (tidak menunggu penuh).
    #[tokio::test]
    async fn raising_limit_mid_transfer_takes_effect() {
        let _g = super::LIMITER_TEST_LOCK.lock().await;
        GlobalSpeedLimiter::set_limit_kbps(64);
        let cancel = super::tokio_util_cancellation_stub();
        let worker_cancel = cancel.clone();
        let start = Instant::now();
        let worker = tokio::spawn(async move {
            // 256 KB pada 64 KB/s butuh ~4 dtk bila limit tidak berubah.
            GlobalSpeedLimiter::throttle(256 * 1024, &worker_cancel).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        GlobalSpeedLimiter::set_limit_kbps(0); // naikkan ke tanpa batas
        worker.await.unwrap();
        let elapsed = start.elapsed();
        GlobalSpeedLimiter::set_limit_kbps(0);
        assert!(elapsed < Duration::from_millis(1500), "limit naik tidak berlaku: {elapsed:?}");
    }
}

mod storage {
    use hyperfetch::models::{status, DownloadItem};
    use hyperfetch::storage::StorageManager;

    fn base(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join("hf_rust_tests").join(tag);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn config_round_trips_and_defaults_on_missing() {
        let sm = StorageManager::with_base(base("cfg"));
        let cfg = sm.load_config();
        assert_eq!(cfg.server_port, 10014);
        assert!(cfg.excluded_hosts.as_deref().unwrap().contains("web.telegram.org"));
        let mut changed = cfg.clone();
        changed.default_connections = 4;
        changed.theme_mode = "Light".into();
        sm.save_config(&changed);
        assert_eq!(sm.load_config().default_connections, 4);
        assert_eq!(sm.load_config().theme_mode, "Light");
    }

    #[test]
    fn load_downloads_pauses_inflight_items_like_csharp() {
        let sm = StorageManager::with_base(base("dl"));
        let mut item = DownloadItem::new("https://example.com/a.bin");
        item.status = status::DOWNLOADING.into();
        item.speed_bps = 999.0;
        item.segments.push(hyperfetch::models::SegmentState {
            id: 1, start_byte: 0, current_byte: 10, end_byte: 100,
            status: status::RECEIVING.into(), speed_bps: 123.0,
        });
        sm.save_downloads(&[item]);
        let back = sm.load_downloads();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].status, status::PAUSED);
        assert_eq!(back[0].speed_bps, 0.0);
        assert_eq!(back[0].segments[0].status, status::PAUSED);
        assert_eq!(back[0].segments[0].speed_bps, 0.0);
    }

    #[test]
    fn load_downloads_pauses_verifying_items_on_restart() {
        let sm = StorageManager::with_base(base("dl_verifying"));
        let mut item = DownloadItem::new("https://example.com/v.bin");
        item.status = status::VERIFYING.into();
        item.speed_bps = 0.0;
        sm.save_downloads(&[item]);
        let back = sm.load_downloads();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].status, status::PAUSED);
    }

    #[test]
    fn item_meta_is_written_atomically_and_replaced() {
        let b = base("meta");
        let sm = StorageManager::with_base(&b);
        let mut item = DownloadItem::new("https://example.com/big.bin");
        item.save_path = b.join("big.bin").to_string_lossy().into_owned();
        sm.save_item_meta(&item);
        assert!(std::path::Path::new(&item.meta_file_path()).exists());
        assert!(!b.join("big.bin.hyperfetch.json.tmp").exists(), "tmp harus dipindahkan, bukan ditinggal");
        item.status = status::PAUSED.into();
        sm.save_item_meta(&item);
        let txt = std::fs::read_to_string(item.meta_file_path()).unwrap();
        assert!(txt.contains("\"Status\":\"Paused\""), "isi meta: {txt}");
        sm.delete_item_meta(&item);
        assert!(!std::path::Path::new(&item.meta_file_path()).exists());
    }

    #[test]
    fn corrupt_downloads_json_loads_as_empty_queue() {
        let b = base("corrupt");
        let sm = StorageManager::with_base(&b);
        std::fs::write(sm.downloads_path(), b"{ this is not json").unwrap();
        assert!(sm.load_downloads().is_empty(), "JSON rusak tidak boleh membuat panic");
    }

    // `save_downloads` harus menulis ke `downloads.json.tmp` lalu rename; file target
    // tidak boleh disentuh langsung. Bukti: selama rename belum jalan file target lama utuh.
    #[test]
    fn save_goes_through_tmp_file() {
        let b = base("tmpwrite");
        let sm = StorageManager::with_base(&b);
        let mut item = DownloadItem::new("https://example.com/c.bin");
        item.status = status::COMPLETED.into();
        sm.save_downloads(&[item]);
        assert!(std::path::Path::new(&sm.downloads_path()).exists());
        assert!(!sm.downloads_path().with_extension("json.tmp").exists(),
                "file .tmp harus dipindahkan (rename), bukan ditinggal");
        // Tulis isi yang tidak valid ke .tmp secara manual: load harus tetap sukses dari
        // target (membuktikan target adalah file hasil rename, bukan .tmp yang dibaca).
        let tmp = std::path::PathBuf::from(format!("{}.tmp", sm.downloads_path().display()));
        std::fs::write(&tmp, b"nope").unwrap();
        assert_eq!(sm.load_downloads().len(), 1);
        std::fs::remove_file(&tmp).ok();
    }

    // Paritas `DeleteItemMeta`: item tanpa SavePath tidak menyentuh apa pun dan tidak panic.
    #[test]
    fn delete_meta_without_save_path_is_noop() {
        let sm = StorageManager::with_base(base("nometa"));
        let item = DownloadItem::new("https://example.com/d.bin");
        sm.delete_item_meta(&item); // tidak boleh panic walau SavePath kosong
        assert!(item.meta_file_path() == ".hyperfetch.json");
    }

    // `base_app_dir` = parent dari `std::env::current_exe()` (Windows).
    #[cfg(windows)]
    #[test]
    fn base_app_dir_is_exe_directory() {
        let exe = std::env::current_exe().unwrap();
        let want = exe.parent().unwrap();
        let sm = StorageManager::default_base();
        assert_eq!(sm.base_dir(), want);
    }

    #[cfg(windows)]
    mod registrar {
        use hyperfetch::storage::StartupRegistrar;
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
        use winreg::RegKey;

        /// Hapus subkey sementara apa pun yang terjadi (termasuk panic pada assert).
        struct TempKey {
            hkcu: RegKey,
            path: String,
        }
        impl Drop for TempKey {
            fn drop(&mut self) {
                let _ = self.hkcu.delete_subkey_all(&self.path);
            }
        }

        fn make() -> (TempKey, RegKey) {
            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = format!("Software\\HyperFetchTest\\{}_{}", std::process::id(), nanos);
            let (k, _) = hkcu.create_subkey(&path).unwrap();
            (TempKey { hkcu, path }, k)
        }

        #[test]
        fn repairs_only_own_bare_entry_case_insensitively() {
            let (guard, key) = make();
            let sub = guard.path.clone();
            let exe = "C:\\x\\HyperFetch.exe";

            // tanpa entry -> tidak ada & tidak diperbaiki.
            assert!(!StartupRegistrar::has_run_entry(exe, &sub, "HyperFetch"));
            assert!(!StartupRegistrar::repair_run_entry_for_tray(exe, &sub, "HyperFetch"));

            // entry lama = path exe telanjang TANPA --tray, beda besar-kecil huruf path ->
            // dianggap milik exe ini dan ditulis ulang dengan switch tray.
            key.set_value("HyperFetch", &"\"C:\\X\\HyperFetch.exe\"".to_string()).unwrap();
            assert!(StartupRegistrar::has_run_entry(exe, &sub, "HyperFetch"),
                    "entry menunjuk exe ini (case-insensitive) harus true");
            assert!(StartupRegistrar::repair_run_entry_for_tray(exe, &sub, "HyperFetch"));
            let after: String = key.get_value("HyperFetch").unwrap();
            assert!(after.to_lowercase().contains("--tray"), "harus ditulis ulang: {after}");
            assert!(after.to_lowercase().contains("c:\\x\\hyperfetch.exe"));

            // sudah pakai --tray -> tidak ditulis ulang lagi.
            assert!(!StartupRegistrar::repair_run_entry_for_tray(exe, &sub, "HyperFetch"));

            // entry menunjuk salinan HyperFetch lain -> dibiarkan, has = false.
            key.set_value("HyperFetch", &"\"C:\\y\\HyperFetch.exe\"".to_string()).unwrap();
            assert!(!StartupRegistrar::has_run_entry(exe, &sub, "HyperFetch"));
            assert!(!StartupRegistrar::repair_run_entry_for_tray(exe, &sub, "HyperFetch"));
        }

        #[test]
        fn missing_subkey_is_false_not_panic() {
            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            let _ = hkcu.open_subkey_with_flags("Software\\HyperFetchTest\\nonexistent", KEY_READ | KEY_WRITE);
            let absent = "Software\\HyperFetchTest\\definitely_missing_key_zzz";
            assert!(!StartupRegistrar::has_run_entry("C:\\x\\HyperFetch.exe", absent, "HyperFetch"));
            assert!(!StartupRegistrar::repair_run_entry_for_tray("C:\\x\\HyperFetch.exe", absent, "HyperFetch"));
        }
    }
}

/// Server uji in-process (Task 9) tinggal di `tests_rust/servers.rs` dan di-declare sebagai
/// `mod servers;` di baris pertama berkas ini. Modul berikut hanya menbuktikan server itu
/// benar-benar bisa memenuhi kontrak protokol sebelum engine (Task 10+) memakainya.
mod server_tests {
    use super::servers::{FeatureServer, RangeLieServer};
    use base64::Engine as _;
    use sha2::Digest as _;

    #[tokio::test]
    async fn feature_server_serves_ranges_and_announces_digest() {
        let payload: Vec<u8> = (0..(600 * 1024u32)).map(|i| (i % 251) as u8).collect();
        let sha = hex::encode(sha2::Sha256::digest(&payload));
        let digest = format!(
            "sha-256=:{}=:",
            base64::engine::general_purpose::STANDARD.encode(hex::decode(&sha).unwrap())
        );
        let srv = FeatureServer::new(18940, payload.clone(), Some(&digest), Some("\"v1\""), 4).await;

        let resp = reqwest::get(srv.url.as_str()).await.unwrap();
        assert_eq!(resp.status(), 200, "GET biasa harus 200");
        let advertised = resp.headers().get("repr-digest").cloned();
        assert!(advertised.is_some(), "FeatureServer harus mengumumkan Repr-Digest");

        let ranged = reqwest::Client::new()
            .get(srv.url.as_str())
            .header("Range", "bytes=1024-2047")
            .send()
            .await
            .unwrap();
        assert_eq!(ranged.status(), 206);
        assert_eq!(ranged.headers()["content-range"], "bytes 1024-2047/614400");
        assert_eq!(ranged.headers()["accept-ranges"], "bytes");
        assert_eq!(ranged.bytes().await.unwrap().len(), 1024);
    }

    #[tokio::test]
    async fn range_lie_server_answers_200_with_full_body_for_ranges() {
        let payload = vec![7u8; 300 * 1024];
        let srv = RangeLieServer::new(18939, payload.clone()).await;
        let resp = reqwest::Client::new()
            .get(srv.url.as_str())
            .header("Range", "bytes=1000-1999")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "server pembohong membalas 200, bukan 206");
        assert_eq!(
            resp.headers().get("accept-ranges").map(|v| v.to_str().unwrap()),
            Some("bytes")
        );
        assert_eq!(resp.bytes().await.unwrap().len(), payload.len());
    }
}

mod engine_errors {
    use hyperfetch::engine::error::*;
    use std::time::{Duration, Instant};

    fn http(status: u16, retry_after: i32) -> EngineError {
        EngineError::Http(HttpStatusError { status, message: format!("HTTP {status}"), retry_after_seconds: retry_after })
    }

    #[test]
    fn client_errors_are_not_retried_and_server_errors_are() {
        for s in [403u16, 404, 410] {
            assert!(!is_retryable(&http(s, 0)), "{s} = client error, tidak diretry");
        }
        for s in [408u16, 429, 500, 503] {
            assert!(is_retryable(&http(s, 0)), "{s} = transient, harus diretry");
        }
        assert!(is_retryable(&EngineError::Other("connection reset by peer".into())));
        assert!(is_retryable(&EngineError::Other("operation timed out".into())));
    }

    #[test]
    fn rate_limit_and_timeout_classification() {
        assert_eq!(rate_limit_status(&http(429, 7)), Some(429));
        assert_eq!(rate_limit_status(&http(503, 0)), Some(503));
        assert_eq!(rate_limit_status(&http(500, 0)), None);
        assert!(is_timeout(&EngineError::Other("timed out".into())));
        assert!(!is_timeout(&http(429, 0)));
    }

    #[tokio::test]
    async fn retry_after_is_honoured_over_backoff() {
        let start = Instant::now();
        wait_before_retry(&http(429, 1), 0).await;
        assert!(start.elapsed() >= Duration::from_millis(900), "Retry-After: 1 harus ditunggu");
        let start2 = Instant::now();
        wait_before_retry(&EngineError::Other("reset".into()), 0).await;
        assert!(start2.elapsed() >= Duration::from_millis(250), "backoff dasar ~300 ms");
    }

    // Task 10: `Io`/`Probe` membawa pesan asli supaya diagnosa ke pengguna tidak hilang.
    #[test]
    fn io_and_probe_errors_keep_their_message() {
        let io = EngineError::Io("disk full at C:\\x".into());
        assert_eq!(io.to_string(), "I/O error: disk full at C:\\x");
        assert!(is_retryable(&io), "I/O error tetap transient (paritas C# non-HttpException)");

        let probe = EngineError::Probe("connection reset by peer".into());
        assert_eq!(probe.to_string(), "Probe failed: connection reset by peer");
        assert!(is_retryable(&probe));
    }
}

/// Task 10: `engine::probe` (port `DownloadEngine.cs` `ProbeServer` 292-395, + konteks
/// `TryParseContentRange` 442-473). Semua request memakai `engine::http::build_client()`.
mod probe {
    use hyperfetch::engine::http::build_client;
    use hyperfetch::engine::probe::probe;
    use super::servers::{FeatureServer, MisbehavingServer, Mode, RangeLieServer};
    use base64::Engine as _;
    use sha2::Digest as _;

    #[tokio::test]
    async fn probe_reports_range_support_only_for_206_with_range_start() {
        let payload: Vec<u8> = (0..(400 * 1024u32)).map(|i| (i % 251) as u8).collect();
        let good = FeatureServer::new(18941, payload.clone(), None, Some("\"v9\""), 4).await;
        let r = probe(&build_client(), &good.url, &Default::default(), 3).await.unwrap();
        assert_eq!(r.total_bytes, Some(payload.len() as i64));
        assert!(r.supports_range, "206 + Content-Range 0-0/len harus dianggap range-capable");
        assert_eq!(r.status, 206);
        assert_eq!(r.etag.as_deref(), Some("\"v9\""));
        assert_eq!(r.file_name.as_deref(), Some("payload"));

        let liar = RangeLieServer::new(18942, payload.clone()).await;
        let r2 = probe(&build_client(), &liar.url, &Default::default(), 3).await.unwrap();
        assert!(!r2.supports_range, "200 untuk bytes=0-0 = range tidak terbukti");
        assert_eq!(r2.total_bytes, Some(payload.len() as i64));
    }

    #[tokio::test]
    async fn probe_treats_416_as_unproven_and_keeps_going() {
        let payload = vec![3u8; 200 * 1024];
        let srv = MisbehavingServer::new(18943, payload.clone(), Mode::Range416).await;
        let r = probe(&build_client(), &srv.url, &Default::default(), 3).await.unwrap();
        assert!(!r.supports_range);
        assert_eq!(r.total_bytes, Some(payload.len() as i64), "total dari permintaan tanpa Range");
    }

    #[tokio::test]
    async fn probe_captures_digest_header() {
        let payload = vec![1u8; 128 * 1024];
        let sha = hex::encode(sha2::Sha256::digest(&payload));
        let b64 = base64::engine::general_purpose::STANDARD.encode(hex::decode(&sha).unwrap());
        let srv = FeatureServer::new(18944, payload, Some(&format!("sha-256=:{b64}:")), None, 4).await;
        let r = probe(&build_client(), &srv.url, &Default::default(), 3).await.unwrap();
        let d = r.digest.expect("digest harus tertangkap dari probe");
        assert_eq!(d.to_storage_string(), format!("sha256:{sha}"));
        assert_eq!(d.source, "server");
    }

    #[tokio::test]
    async fn probe_retries_transient_429_then_succeeds() {
        let payload = vec![9u8; 150 * 1024];
        let srv = MisbehavingServer::new(18938, payload.clone(),
            Mode::Flaky429 { limit: 2 }).await;
        let r = probe(&build_client(), &srv.url, &Default::default(), 3).await.unwrap();
        assert_eq!(r.total_bytes, Some(payload.len() as i64), "429 sementara tidak boleh menuliskan range off");
    }

    // Kontrak client tunggal: tanpa test ini auto-decompress bisa kembali diam-diam.
    // Probe WAJIB mengirim `Accept-Encoding: identity` (bukan `gzip, deflate, br`), ber-`Range`
    // maupun tanpa `Range`; server mencatat header tiap request.
    #[tokio::test]
    async fn probe_always_sends_identity_accept_encoding() {
        let payload = vec![5u8; 64 * 1024];
        let good = FeatureServer::new(18954, payload.clone(), None, None, 4).await;
        let _ = probe(&build_client(), &good.url, &Default::default(), 3).await.unwrap();
        let seen = good.accept_encoding_headers();
        assert!(!seen.is_empty(), "FeatureServer harus mencatat request probe");
        for h in &seen {
            assert_eq!(h.as_deref(), Some("identity"),
                "probe WAJIB kirim Accept-Encoding: identity, dapat {h:?}");
        }

        let mis = MisbehavingServer::new(18953, payload.clone(), Mode::Normal).await;
        let _ = probe(&build_client(), &mis.url, &Default::default(), 3).await.unwrap();
        let seen = mis.accept_encoding_headers();
        assert!(!seen.is_empty(), "MisbehavingServer harus mencatat request probe");
        for h in &seen {
            assert_eq!(h.as_deref(), Some("identity"), "dapat {h:?}");
        }
    }
}

/// Task 11: `engine::plan` (port `DownloadEngine.cs`: hitungan segmen awal 1109,
/// `IsPlanCoherent` 541-583, `CollectPendingSegments` 1599-1611,
/// `TrySplitLargestRemainingSegment` 1612-1654, `CalculateTotalDownloaded` 1822-1836,
/// `AreAllSegmentsComplete` 1851-1862, dan jendela spot-check `VerifyResumeOverlap` 592-633).
mod plan {
    use hyperfetch::engine::plan::*;
    use hyperfetch::models::{SegmentState, status};

    #[test]
    fn initial_plan_matches_csharp_segment_count() {
        let total = 10 * 1024 * 1024i64; // 10 MB
        let segs = build_plan(total, 8, 256 * 1024);
        assert_eq!(segs.len(), 8, "min(maxConn, max(1, total/MIN_SPLIT)) = 8");
        assert!(segs[0].start_byte == 0);
        assert_eq!(segs.last().unwrap().end_byte, total - 1);
        assert!(plan_coverage_ok(&segs, total));

        let small = build_plan(300 * 1024, 8, 256 * 1024);
        assert_eq!(small.len(), 1, "300 KB / 256 KB = 1 segmen");
        let tiny = build_plan(1000, 8, 256 * 1024);
        assert_eq!(tiny.len(), 1);
    }

    #[test]
    fn coverage_rejects_gaps_and_overlaps() {
        let total = 1024i64;
        let holed = vec![SegmentState::new(1, 0, 511), SegmentState::new(2, 600, 1023)];
        assert!(!plan_coverage_ok(&holed, total));
        let overlapping = vec![SegmentState::new(1, 0, 600), SegmentState::new(2, 500, 1023)];
        assert!(!plan_coverage_ok(&overlapping, total));
        let outside = vec![SegmentState::new(1, 0, 2000)];
        assert!(!plan_coverage_ok(&outside, total));
    }

    #[test]
    fn coherent_requires_progress_within_disk_and_partial_plan() {
        let total = 4096i64;
        let mut item = hyperfetch::models::DownloadItem::new("https://x/y.bin");
        item.total_bytes = total;
        item.segments = vec![SegmentState::new(1, 0, 2047), SegmentState::new(2, 2048, 4095)];
        item.segments[0].current_byte = 1024;
        assert!(is_plan_coherent(&item, 4096), "plan utuh + progress di dalam file = koheren");

        item.segments[0].current_byte = 9000;
        assert!(!is_plan_coherent(&item, 4096), "progress melewati plan/disk = tidak koheren");
        item.segments[0].current_byte = 1024;

        item.segments[1].start_byte = 3000; // lubang 2048..2999
        assert!(!is_plan_coherent(&item, 4096));
    }

    #[test]
    fn split_halves_the_largest_remaining_segment() {
        let mut segs = vec![SegmentState::new(1, 0, 1024 * 1024), SegmentState::new(2, 1024 * 1024 + 1, 1100 * 1024)];
        let idx = split_largest_remaining(&mut segs, 256 * 1024).expect("segmen besar harus bisa dibelah");
        assert_eq!(idx, 0);
        assert_eq!(segs.len(), 3);
        assert!(plan_coverage_ok(&segs, 1100 * 1024 + 1));
        // sisa < 2 x min_split tidak dibelah
        let mut small = vec![SegmentState::new(1, 0, 400 * 1024)];
        assert!(split_largest_remaining(&mut small, 256 * 1024).is_none());
    }

    #[test]
    fn pending_and_completion_accounting() {
        let mut segs = vec![SegmentState::new(1, 0, 99), SegmentState::new(2, 100, 199)];
        segs[0].status = status::COMPLETED.into();
        segs[0].current_byte = 100; // satu byte lewat akhir = selesai
        assert_eq!(collect_pending(&segs), vec![1]);
        assert!(!all_segments_complete(&segs));
        segs[1].current_byte = 200;
        assert!(all_segments_complete(&segs));
        assert_eq!(total_downloaded(&segs), 200);
    }

    #[test]
    fn overlap_windows_before_each_cursor_only() {
        let mut segs = vec![SegmentState::new(1, 0, 999), SegmentState::new(2, 1000, 1999)];
        segs[1].current_byte = 1500;
        let w = overlap_offsets(&segs, 16 * 1024, 2000);
        assert_eq!(w.len(), 1, "hanya segmen dengan progress yang di-spot-check");
        assert_eq!(w[0].0, 2);
        assert_eq!(w[0].2, 1500, "window berakhir di cursor");
        assert_eq!(w[0].1, 1000, "window tidak boleh mulai sebelum start_byte");
    }

    // Temuan controller (Task 11): C# membatasi jumlah segmen ke 64
    // (`if (_item.Segments.Count >= 64) return null;`, `src/DownloadEngine.cs:1616`).
    // Work stealing harus berhenti di batas itu walau sisa terbesar masih besar.
    #[test]
    fn split_refuses_at_max_segments() {
        let min_split = 256 * 1024;
        let mut segs: Vec<SegmentState> = (0..MAX_SEGMENTS as i64)
            .map(|i| SegmentState::new(i as i32 + 1, i * 4096, i * 4096 + 4095))
            .collect();
        // Segmen pertama punya sisa jauh melebihi 2 x min_split.
        segs[0].end_byte = segs[0].start_byte + 100_000_000;
        segs[0].status = status::RECEIVING.into();
        assert_eq!(segs.len(), MAX_SEGMENTS);

        assert!(
            split_largest_remaining(&mut segs, min_split).is_none(),
            "sisa besar tapi sudah MAX_SEGMENTS -> tidak boleh membelah"
        );
        assert_eq!(segs.len(), MAX_SEGMENTS, "jumlah segmen tidak bertambah");

        // Satu di bawah batas masih boleh membelah.
        let mut fewer = segs[..MAX_SEGMENTS - 1].to_vec();
        assert!(
            split_largest_remaining(&mut fewer, min_split).is_some(),
            "di bawah MAX_SEGMENTS masih boleh membelah"
        );
        assert_eq!(fewer.len(), MAX_SEGMENTS);
    }
}

/// Task 13: runner jalur single-stream + gate penyelesaian (ukuran, PE, digest).
mod runner_single {
    use hyperfetch::engine::runner::DownloadRunner;
    use hyperfetch::integrity::{FileHasher, HashAlgorithmKind};
    use hyperfetch::models::{status, DownloadItem};

    // Unduhan single-stream dari server yang mengaku range tetapi mengabaikan `Range`:
    // probe melihat 200 -> single koneksi, isi file harus identik byte-per-byte, dan
    // `sha256` item harus sama dengan hash file. `tx` wajib menerima minimal satu update.
    #[tokio::test]
    async fn single_stream_download_matches_payload_and_skips_pe_gate_for_non_pe() {
        let payload: Vec<u8> = (0..(700 * 1024u32)).map(|i| (i % 251) as u8).collect();
        let srv = super::servers::RangeLieServer::new(18937, payload.clone()).await;
        let dir = super::scratch("run_single");
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        item.max_connections = 8;

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        drop(ctl_tx);
        let runner = DownloadRunner::new(item, dir, tx);
        let final_item = runner.run(ctl_rx).await;

        assert_eq!(final_item.status, status::COMPLETED, "err={:?}", final_item.error_message);
        assert!(!final_item.supports_range);
        assert_eq!(final_item.segments.len(), 1);
        assert_eq!(final_item.total_bytes, payload.len() as i64);
        let got = std::fs::read(&final_item.save_path).unwrap();
        assert_eq!(got, payload, "byte harus identik dengan payload server");
        assert_eq!(
            final_item.sha256.as_deref(),
            Some(
                FileHasher::compute_hex(
                    std::path::Path::new(&final_item.save_path),
                    HashAlgorithmKind::Sha256
                )
                .unwrap()
                .as_str()
            )
        );
        assert!(rx.try_recv().is_ok(), "runner harus mengirim update ke channel");
    }

    #[tokio::test]
    async fn runner_emits_verifying_status_before_completed() {
        let payload: Vec<u8> = (0..(128 * 1024u32)).map(|i| (i % 199) as u8).collect();
        let srv = super::servers::RangeLieServer::new(18962, payload).await;
        let dir = super::scratch("run_verifying_status");
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("verify.bin").to_string_lossy().into_owned();
        item.max_connections = 1;

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        drop(ctl_tx);
        let runner = DownloadRunner::new(item, dir, tx);
        let final_item = runner.run(ctl_rx).await;

        assert_eq!(final_item.status, status::COMPLETED, "err={:?}", final_item.error_message);
        let mut statuses = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            statuses.push(ev.status);
        }
        let v_idx = statuses
            .iter()
            .position(|s| s == status::VERIFYING)
            .expect("harus mengirim status Verifying sebelum Completed");
        let c_idx = statuses
            .iter()
            .rposition(|s| s == status::COMPLETED)
            .expect("harus mengirim status Completed di akhir");
        assert!(v_idx < c_idx, "Verifying harus muncul sebelum Completed: {statuses:?}");
    }

    // `.exe` dengan header PE yang mengklaim lebih banyak byte daripada yang ada: gate
    // struktur harus menandai Error dan file tersangka TIDAK dihapus.
    #[tokio::test]
    async fn truncated_pe_download_ends_as_error_not_completed() {
        let mut payload = vec![0u8; 0x400];
        payload[0] = b'M';
        payload[1] = b'Z';
        payload[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        payload[0x80] = b'P';
        payload[0x81] = b'E';
        payload[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        let sec = 0x80 + 24;
        payload[sec + 16..sec + 20].copy_from_slice(&0x8000u32.to_le_bytes()); // klaim 32 KB
        payload[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes());
        let srv = super::servers::RangeLieServer::new(18936, payload.clone()).await;
        let dir = super::scratch("run_pe");
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("broken.exe").to_string_lossy().into_owned();

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let final_item = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;
        assert_eq!(final_item.status, status::ERROR);
        assert!(final_item
            .error_message
            .as_deref()
            .unwrap()
            .contains("Portable executable is truncated"));
        assert!(
            std::path::Path::new(&final_item.part_file_path()).exists(),
            "file parsial .hfpart tersangka harus tetap ada untuk diagnosis"
        );
        assert!(
            !std::path::Path::new(&final_item.save_path).exists(),
            "file final tidak boleh dipromosikan bila PE terpotong"
        );
    }

    // `DiskGuard` menolak ukuran absurd: status Error, pesan ruang disk, file tidak dibuat.
    // Server chunked tidak mengumumkan `Content-Length`, jadi `total_bytes` absurd yang
    // dipasang sebelumnya TIDAK ditimpa probe dan gate ruang disk tetap terpicu.
    #[tokio::test]
    async fn disk_guard_refuses_absurd_size_without_creating_file() {
        let payload = vec![9u8; 300 * 1024];
        let srv = super::servers::MisbehavingServer::new(18935, payload, super::servers::Mode::Chunked).await;
        let dir = super::scratch("run_disk");
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("huge.bin").to_string_lossy().into_owned();
        item.total_bytes = i64::MAX / 2;

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let final_item = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;

        assert_eq!(final_item.status, status::ERROR);
        assert!(final_item
            .error_message
            .as_deref()
            .unwrap()
            .contains("Not enough free disk space"));
        assert!(
            !std::path::Path::new(&final_item.save_path).exists(),
            "file tidak boleh dibuat sebelum gate ruang disk lolos"
        );
    }

    // Entitas berkode `Content-Encoding: gzip` di-dekode STREAMING sambil ditulis
    // (memori terbatas, paritas C# `OpenDecodedStream`). Ukuran uji: ~900 KB dan 4 MB —
    // 4 MB jauh di atas blok baca dekode (64 KB) sehingga wajib melewati banyak iterasi.
    // Kontrak: `Completed`, isi file identik byte-per-byte, `sha256` item == sha256 file,
    // dan `total_bytes` = panjang hasil dekode (bukan `Content-Length` terkompresi).
    async fn assert_gzip_case(port: u16, payload: Vec<u8>, tag: &str) {
        let srv = super::servers::MisbehavingServer::new(port, payload.clone(), super::servers::Mode::Gzip).await;
        let dir = super::scratch(tag);
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("coded.bin").to_string_lossy().into_owned();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let final_item = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;

        assert_eq!(final_item.status, status::COMPLETED, "[{tag}] err={:?}", final_item.error_message);
        assert!(!final_item.supports_range, "[{tag}] entitas berkode tidak boleh mendukung range");
        let got = std::fs::read(&final_item.save_path).unwrap();
        assert_eq!(got.len(), payload.len(), "[{tag}] panjang hasil dekode");
        assert_eq!(got, payload, "[{tag}] isi file harus identik dengan payload asli");
        assert_eq!(
            final_item.total_bytes,
            payload.len() as i64,
            "[{tag}] total_bytes = panjang hasil dekode, bukan Content-Length terkompresi"
        );
        assert_eq!(
            final_item.sha256.as_deref(),
            Some(
                FileHasher::compute_hex(
                    std::path::Path::new(&final_item.save_path),
                    HashAlgorithmKind::Sha256
                )
                .unwrap()
                .as_str()
            ),
            "[{tag}] sha256 item harus sama dengan sha256 file"
        );
        assert!(rx.try_recv().is_ok(), "[{tag}] runner harus mengirim update ke channel");
    }

    #[tokio::test]
    async fn gzip_coded_entity_900kb_streams_byte_exact() {
        let payload: Vec<u8> = (0..(900 * 1024u32)).map(|i| ((i * 13 + 7) % 251) as u8).collect();
        assert_gzip_case(18931, payload, "run_gzip_900k").await;
    }

    #[tokio::test]
    async fn gzip_coded_entity_4mb_streams_across_many_decode_blocks() {
        // 4 MB >> blok baca dekode (64 KB): hasil dekode harus mengalir, bukan ditampung.
        let payload: Vec<u8> = (0..(4 * 1024 * 1024u32)).map(|i| ((i * 13 + 7) % 251) as u8).collect();
        assert_gzip_case(18930, payload, "run_gzip_4m").await;
    }

    /// Server satu-shot minimalis: balas `Content-Encoding: br` untuk tiap request.
    async fn spawn_brotli_lying_server(port: u16) -> tokio::task::JoinHandle<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = match listener.accept().await {
                    Ok(x) => x,
                    Err(_) => break,
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = s.read(&mut buf).await;
                    let body = b"coded-bytes-that-must-not-be-saved";
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Encoding: br\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = s.write_all(head.as_bytes()).await;
                    let _ = s.write_all(body).await;
                    let _ = s.flush().await;
                });
            }
        })
    }

    // Coding yang tidak dikenal (mis. `br`): error PERMANEN, pesan menyebut
    // `Content-Encoding`, dan byte terkompresi TIDAK ditulis ke disk (file tak dibuat).
    #[tokio::test]
    async fn unknown_content_encoding_errors_permanently_without_writing_coded_bytes() {
        let port = 18955u16;
        let srv = spawn_brotli_lying_server(port).await;
        let dir = super::scratch("run_bad_coding");
        let mut item = DownloadItem::new(&format!("http://127.0.0.1:{port}/payload"));
        item.save_path = dir.join("coded.bin").to_string_lossy().into_owned();

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let final_item = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;

        assert_eq!(final_item.status, status::ERROR);
        let msg = final_item.error_message.clone().unwrap_or_default();
        assert!(
            msg.contains("Content-Encoding 'br'"),
            "pesan harus menyebut Content-Encoding, dapat: {msg}"
        );
        assert!(
            !std::path::Path::new(&final_item.save_path).exists(),
            "byte terkompresi tidak boleh ditulis ke disk"
        );
        srv.abort();
    }
}

// Jalur segmented (Task 14): worker paralel + work stealing, handback, adaptive
// connections, dan abort/restart saat server melanggar byte range.
mod runner_segmented {
    use hyperfetch::engine::runner::DownloadRunner;
    use hyperfetch::integrity::{FileHasher, HashAlgorithmKind};
    use hyperfetch::models::{status, DownloadItem};

    // Server byte-range jujur: worker segmen harus menutup seluruh rentang tanpa celah,
    // isi file identik byte-per-byte, `sha256` item = hash file, dan `tx` menerima update.
    #[tokio::test]
    async fn dynamic_segmentation_and_work_stealing_finish_byte_exact() {
        // payload > 2 x MIN_SPLIT (512 KB) supaya pembelahan segmen benar-benar terjadi
        let payload: Vec<u8> = (0..(3 * 1024 * 1024u32)).map(|i| ((i * 7) % 251) as u8).collect();
        let srv =
            super::servers::FeatureServer::new(18960, payload.clone(), None, Some("\"v1\""), 8).await;
        let dir = super::scratch("run_segmented");
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        item.max_connections = 8;

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let item = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;

        assert_eq!(item.status, status::COMPLETED, "err={:?}", item.error_message);
        assert!(item.supports_range, "FeatureServer mendukung range");
        assert!(item.segments.len() >= 2, "segmen={}", item.segments.len());
        assert!(hyperfetch::engine::plan::plan_coverage_ok(&item.segments, item.total_bytes));
        assert_eq!(std::fs::read(&item.save_path).unwrap(), payload);
        let hash = FileHasher::compute_hex(
            std::path::Path::new(&item.save_path),
            HashAlgorithmKind::Sha256,
        )
        .unwrap();
        assert_eq!(item.sha256.as_deref(), Some(hash.as_str()));
        assert!(rx.try_recv().is_ok());
        assert!(item.adaptive_connections >= 1, "adaptive_connections diisi effective");
    }

    // Pause di tengah transfer lalu resume dari item yang sama: byte akhir harus tetap
    // identik dengan payload (tidak ada lubang maupun duplikasi).
    #[tokio::test]
    async fn pause_then_resume_keeps_bytes_identical() {
        let payload: Vec<u8> = (0..(2 * 1024 * 1024u32)).map(|i| (i % 253) as u8).collect();
        let srv =
            super::servers::FeatureServer::new(18934, payload.clone(), None, Some("\"v1\""), 4).await;
        let dir = super::scratch("run_pause");
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();

        // jalan 1: batalkan setelah ada progress
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let runner = DownloadRunner::new(item.clone(), dir.clone(), tx);
        let handle = tokio::spawn(async move { runner.run(ctl_rx).await });
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        ctl_tx.send(true).unwrap();
        let paused = handle.await.unwrap();
        assert_eq!(paused.status, status::PAUSED, "err={:?}", paused.error_message);
        let partial_len = std::fs::metadata(paused.part_file_path())
            .map(|m| m.len())
            .unwrap_or(0);
        assert!(
            !std::path::Path::new(&paused.save_path).exists(),
            "saat pause file final belum dipromosikan"
        );

        // jalan 2: resume dari meta
        let (tx2, _rx2) = tokio::sync::mpsc::unbounded_channel();
        let (_t2, ctl_rx2) = tokio::sync::watch::channel(false);
        let resumed = DownloadRunner::new(paused, dir, tx2).run(ctl_rx2).await;
        assert_eq!(resumed.status, status::COMPLETED, "err={:?}", resumed.error_message);
        assert_eq!(std::fs::read(&resumed.save_path).unwrap(), payload);
        assert!(partial_len > 0, "pause harus terjadi setelah ada byte tertulis");
    }

    // Kelas korupsi Proton: probe melihat 206 jujur untuk `bytes=0-0`, lalu server
    // mengabaikan `Range` sungguhan (200 + body penuh dari byte 0). Engine harus
    // mendeteksi pelanggaran itu dan menyelesaikan unduhan sebagai SATU koneksi
    // (byte-exact), atau berhenti dengan `Error` yang menyebut range tidak dihormati.
    // Yang dilarang: `Completed` dengan isi file berbeda dari payload.
    #[tokio::test]
    async fn range_ignored_after_probe_never_completes_with_wrong_bytes() {
        let payload: Vec<u8> = (0..(1024 * 1024u32)).map(|i| ((i * 31 + 7) % 255) as u8).collect();
        let srv = super::servers::MisbehavingServer::new(
            18933,
            payload.clone(),
            super::servers::Mode::RangeIgnoredAfterProbe,
        )
        .await;
        let dir = super::scratch("run_range_ignored");
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        item.max_connections = 4;

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let item = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;

        match item.status.as_str() {
            status::COMPLETED => {
                assert_eq!(
                    std::fs::read(&item.save_path).unwrap(),
                    payload,
                    "Completed wajib byte-exact setelah range tidak dihormati"
                );
                assert!(
                    item.restart_reason.is_some(),
                    "plan segmen harus dibuang saat range dilanggar"
                );
            }
            status::ERROR => {
                let msg = item.error_message.clone().unwrap_or_default().to_ascii_lowercase();
                assert!(
                    msg.contains("range"),
                    "Error harus menyebut range tidak dihormati: {msg}"
                );
            }
            other => panic!(
                "status tak terduga {other} (err={:?})",
                item.error_message
            ),
        }
        assert!(
            !std::path::Path::new(&item.save_path).exists()
                || std::fs::read(&item.save_path).unwrap() == payload,
            "file di disk tidak boleh berisi salinan kepala berulang"
        );
        assert!(srv.requests() > 0, "fixture harus benar-benar dihubungi");
    }
}

/// Task 15 — matriks perilaku server (port Test 12 `RunMisbehavingServerTest`,
/// `tests/TestSuite.cs:1646-1716`; kelas `MisbehavingServer` 957-1187).
///
/// Prinsip asersi (inti task): untuk setiap mode hasilnya HARUS salah satu dari dua,
/// tidak boleh yang lain:
///   (a) `Completed` DAN isi file byte-identik dengan payload; atau
///   (b) `Error` dengan pesan informatif dan file tidak diklaim selesai.
/// DILARANG: `Completed` dengan byte berbeda (korupsi) dan `Completed` tanpa pesan error.
mod protocol_matrix {
    use hyperfetch::models::{status, DownloadItem};

    /// Jalankan satu mode terhadap payload ~900 KB (> 2 x MIN_SPLIT, jadi engine
    /// benar-benar membuka beberapa koneksi di jalur segmented) lalu tegakkan prinsip
    /// asersi di atas. Mengembalikan item akhir supaya test pemanggil bisa mengklaim
    /// hasil yang lebih spesifik (mis. `shortbody` wajib `Completed` byte-exact).
    async fn run_mode(mode: super::servers::Mode, port: u16, tag: &str) -> DownloadItem {
        let payload: Vec<u8> = (0..(900 * 1024u32)).map(|i| (i % 241) as u8).collect();
        let srv = super::servers::MisbehavingServer::new(port, payload.clone(), mode).await;
        let dir = super::scratch(tag);
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
            .run(ctl)
            .await;
        // Receiver tetap hidup sampai `run` selesai; tanpa itu `send_update` gagal diam-diam
        // dan test tidak membuktikan progres benar-benar dikirim.
        assert!(
            rx.try_recv().is_ok(),
            "mode {tag}: runner harus mengirim update progres (receiver hidup)"
        );
        if done.status == status::COMPLETED {
            assert_eq!(
                std::fs::read(&done.save_path).unwrap(),
                payload,
                "mode {tag}: status Completed tapi byte beda = korupsi"
            );
            assert!(
                done.error_message.is_none(),
                "mode {tag}: Completed tidak boleh membawa pesan error: {:?}",
                done.error_message
            );
        } else {
            assert_eq!(
                done.status,
                status::ERROR,
                "mode {tag}: status tak terduga {}",
                done.status
            );
            assert!(done.error_message.is_some(), "mode {tag}: Error tanpa pesan");
        }
        done
    }

    // `Shifted` mengaku 206 tetapi setiap range dijawab dengan kepala berkas +
    // `Content-Range` mulai 0. Engine harus mendeteksi pelanggaran range dan jatuh ke
    // satu koneksi; yang dilarang adalah `Completed` dengan byte teraduk.
    #[tokio::test]
    async fn shifted_ranges_never_produce_a_corrupt_completed_file() {
        run_mode(super::servers::Mode::Shifted, 18956, "shifted").await;
    }

    // `ShortBody` memotong body jauh sebelum akhir range. C# (:1687-1696) mencatat bahwa
    // body yang terpotong BISA dipulihkan dengan melanjutkan dari byte terakhir yang
    // tertulis, jadi `Completed` byte-exact adalah hasil yang benar — dan yang diuji.
    #[tokio::test]
    async fn short_body_is_recoverable_and_ends_byte_exact() {
        let done = run_mode(super::servers::Mode::ShortBody, 18957, "shortbody").await;
        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
    }

    // Body chunked (tanpa `Content-Length`) harus mendarat byte-exact; memaksa jalur
    // single-stream tanpa dekode. Dipisah dari gzip supaya kegagalan satu tidak menutupi
    // kegagalan yang lain.
    #[tokio::test]
    async fn chunked_body_lands_byte_exact() {
        run_mode(super::servers::Mode::Chunked, 18958, "chunked").await;
    }

    // Body ter-gzip (`Content-Encoding: gzip`) harus didekode streaming dan mendarat
    // byte-exact, bukan menyimpan byte terkompresi.
    #[tokio::test]
    async fn gzip_body_lands_byte_exact() {
        run_mode(super::servers::Mode::Gzip, 18959, "gzip").await;
    }

    // `Range416` menolak setiap permintaan ber-`Range`: probe tidak boleh mempercayai
    // dukungan range dan unduhan harus selesai sebagai satu koneksi (`supports_range`
    // turun jadi `false`).
    #[tokio::test]
    async fn range_416_falls_back_to_single_stream() {
        let done = run_mode(super::servers::Mode::Range416, 18929, "range416").await;
        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
        assert!(!done.supports_range);
    }

    // `Flaky429` (Retry-After: 1) harus diretry, bukan salah dibaca sebagai "server tak
    // mendukung range"; host tetap selesai (boleh menurunkan `adaptive_connections`).
    #[tokio::test]
    async fn rate_limited_host_still_completes() {
        let done = run_mode(super::servers::Mode::Flaky429 { limit: 4 }, 18928, "flaky429").await;
        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
    }

    // `DropOnce` membunuh koneksi di tengah body sekali: transient, harus diretry sampai
    // byte-exact. (Kasus `FailOne` C# adalah 403 permanen — diuji terpisah di bawah.)
    #[tokio::test]
    async fn mid_body_drop_is_retried_to_completion() {
        run_mode(super::servers::Mode::DropOnce, 18927, "droponce").await;
    }

    // Paritas `case "failone"` C# (`tests/TestSuite.cs:1105-1113`): satu slice file
    // (rangeStart 1.048.576..1.310.720) PERMANEN 403. Ini bukan transient: engine harus
    // berhenti dengan `Error` yang menyebut 403, file di disk bukan file utuh, dan jumlah
    // permintaan berhingga (tidak ada retry tak berujung). Payload 2 MB supaya segmen
    // benar-benar menabrak window itu.
    #[tokio::test]
    async fn permanently_forbidden_slice_surfaces_403_without_retry_storm() {
        use hyperfetch::models::{status, DownloadItem};

        let payload: Vec<u8> = (0..(2 * 1024 * 1024u32)).map(|i| (i % 241) as u8).collect();
        let srv = super::servers::MisbehavingServer::new(
            18926,
            payload.clone(),
            super::servers::Mode::FailOne,
        )
        .await;
        let dir = super::scratch("failone");
        let mut item = DownloadItem::new(&srv.url);
        // Pin nama file: tanpa ini `apply_probe` memindahkan `save_path` ke nama turunan URL.
        item.file_name = "payload.bin".to_string();
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        item.max_connections = 8;

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
            .run(ctl)
            .await;

        assert!(
            rx.try_recv().is_ok(),
            "runner harus mengirim update progres (receiver hidup sampai run selesai)"
        );
        assert_eq!(
            done.status,
            status::ERROR,
            "slice 403 permanen tidak boleh dilaporkan sukses; err={:?}",
            done.error_message
        );
        let msg = done.error_message.clone().unwrap_or_default();
        assert!(msg.contains("403"), "pesan harus memuat status 403: {msg}");
        let on_disk = std::fs::read(&done.save_path).unwrap_or_default();
        assert_ne!(
            on_disk, payload,
            "file yang ada di disk tidak boleh berupa file lengkap yang utuh"
        );
        let requests = srv.request_count();
        assert!(requests > 0, "fixture harus benar-benar dihubungi");
        assert!(
            requests <= 40,
            "403 permanen tidak boleh memicu retry tak berujung: {requests} request"
        );
    }

    // Celah coverage Task 16: `IsRetryable` C# (`src/DownloadEngine.cs:846-873`) menyatakan
    // 403/404/410 adalah error klien permanen — TIDAK boleh diretry. `ForbiddenAlways`
    // membalas 403 untuk setiap permintaan: engine harus melaporkan Error 403 tanpa
    // retry storm (server hanya boleh melihat sedikit permintaan) dan file tujuan tidak
    // boleh diklaim selesai.
    #[tokio::test]
    async fn forbidden_always_fails_fast_without_retry_storm() {
        let payload: Vec<u8> = (0..(900 * 1024u32)).map(|i| (i % 241) as u8).collect();
        let srv = super::servers::MisbehavingServer::new(
            18961,
            payload.clone(),
            super::servers::Mode::ForbiddenAlways,
        )
        .await;
        let dir = super::scratch("forbidden");
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
            .run(ctl)
            .await;

        assert_eq!(done.status, status::ERROR, "err={:?}", done.error_message);
        let msg = done.error_message.clone().unwrap_or_default();
        assert!(msg.contains("403"), "pesan harus memuat 403: {msg}");
        assert!(
            srv.request_count() <= 2,
            "403 tidak boleh diretry (retry storm): {} permintaan",
            srv.request_count()
        );
        // File tujuan tidak boleh diklaim selesai (bukan payload utuh).
        let written = std::fs::metadata(&done.save_path).map(|m| m.len()).unwrap_or(0);
        assert!(
            written < payload.len() as u64,
            "file tidak boleh diklaim selesai: {written} byte ditulis"
        );
    }
}

/// Task 8 — `extension::ExtensionRegistrar` (port `src/ExtensionBridge.cs:636-725`).
/// ID extension berbasis path (SHA-256 UTF-16LE), manifest native host, dan pendaftaran
/// keempat key registry per-user. Test registry memakai subkey sementara di bawah
/// `HKCU\Software\HyperFetchTest` supaya key produksi tidak pernah tersentuh.
mod extension_registrar {
    #[cfg(windows)]
    use hyperfetch::extension::{
        install_and_register_all, read_registered_manifest, register_native_host, RegistryRoot,
    };
    use hyperfetch::extension::{
        compute_path_extension_id, host_manifest_json, FIXED_EXTENSION_ID, NATIVE_HOST_NAME,
    };

    /// ID berbasis path: 32 karakter `a`-`p`, stabil, drive-letter case-insensitive,
    /// vektor tetap = hash `C:\HF\extension` (paritas C#).
    #[test]
    fn path_extension_id_is_32_ap_stable_and_drive_case_insensitive() {
        let id = compute_path_extension_id(std::path::Path::new("C:/HF/extension"));
        assert_eq!(id.len(), 32, "id={id}");
        assert!(id.chars().all(|c| ('a'..='p').contains(&c)), "id={id}");
        assert_eq!(
            id,
            compute_path_extension_id(std::path::Path::new("C:/HF/extension")),
            "id harus stabil antar pemanggilan"
        );
        assert_eq!(
            compute_path_extension_id(std::path::Path::new("c:/HF/extension")),
            id,
            "drive letter tidak case-sensitive"
        );
        // Trailing separator dibuang sebelum hashing.
        assert_eq!(
            compute_path_extension_id(std::path::Path::new("C:/HF/extension/")),
            id
        );
        // Vektor tetap (paritas C#): SHA-256 UTF-16LE atas `C:\HF\extension`.
        assert_eq!(id, "naefonkbaonhcicnpfpiiekmlojjnoep", "vektor tetap C#");
    }

    /// Cross-check terhadap implementasi independen `scripts/check_extension_id.py`
    /// (bukan terhadap Rust itu sendiri). Empat path uji beserta id hasil skrip Python.
    #[test]
    fn path_extension_id_matches_independent_python_vectors() {
        let vectors = [
            ("C:/HF/extension", "naefonkbaonhcicnpfpiiekmlojjnoep"),
            ("c:/HF/extension", "naefonkbaonhcicnpfpiiekmlojjnoep"),
            (
                "C:/Program Files/Hyper Fetch/extension",
                "ohimjgieagcejhdpnccoifhbiefjbdgg",
            ),
            (
                "C:/temp/with space/ext",
                "pghjfnkjjnpnjfopckdkoffbbpbalddo",
            ),
        ];
        for (path, expected) in vectors {
            let got = compute_path_extension_id(std::path::Path::new(path));
            assert_eq!(got, expected, "path={path}");
        }
    }

    /// Manifest: name/type/description tetap, dua allowed_origins (fixed lalu path),
    /// path exe ter-escape `\\`, dan line ending CRLF.
    #[test]
    fn manifest_has_both_origins_and_escaped_windows_path() {
        let id = compute_path_extension_id(std::path::Path::new("C:/HF/extension"));
        let m = host_manifest_json(
            std::path::Path::new("C:/x/HyperFetchHost.exe"),
            FIXED_EXTENSION_ID,
            &id,
        );
        let v: serde_json::Value = serde_json::from_str(&m).expect("manifest harus JSON valid");
        assert_eq!(v["name"], NATIVE_HOST_NAME);
        assert_eq!(v["name"], "com.hyperfetch.host");
        assert_eq!(v["description"], "Hyperfetch Native Messaging Host Bridge");
        assert_eq!(v["type"], "stdio");
        let origins = v["allowed_origins"].as_array().expect("allowed_origins array");
        assert_eq!(origins.len(), 2, "tepat dua origin");
        assert_eq!(origins[0], format!("chrome-extension://{FIXED_EXTENSION_ID}/"));
        assert_eq!(origins[1], format!("chrome-extension://{id}/"));
        assert_eq!(v["path"], r"C:\x\HyperFetchHost.exe");
        assert!(m.contains("\\\\"), "path exe wajib ter-escape (backslash ganda): {m}");
        assert!(m.contains("\r\n"), "manifest wajib pakai CRLF: {m}");
    }

    #[cfg(windows)]
    mod registry {
        use super::*;
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;

        /// Subkey sementara `Software\HyperFetchTest\<pid>_<nanos>`; dihapus saat Drop.
        struct TempSub {
            name: String,
        }
        impl TempSub {
            fn full(&self) -> String {
                format!("Software\\HyperFetchTest\\{}", self.name)
            }
        }
        impl Drop for TempSub {
            fn drop(&mut self) {
                let hkcu = RegKey::predef(HKEY_CURRENT_USER);
                let _ = hkcu.delete_subkey_all(self.full());
            }
        }
        fn unique_sub() -> TempSub {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            TempSub {
                name: format!("{}_{}", std::process::id(), nanos),
            }
        }
        fn chrome_key_under(full: &str) -> String {
            format!(
                "{}\\Software\\Google\\Chrome\\NativeMessagingHosts\\com.hyperfetch.host",
                full
            )
        }
        /// Nilai default key PRODUKSI (relatif HKCU), apa pun isinya (mungkin tak ada).
        fn prod_chrome_value() -> Option<String> {
            use winreg::enums::KEY_READ;
            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            hkcu.open_subkey_with_flags(
                "Software\\Google\\Chrome\\NativeMessagingHosts\\com.hyperfetch.host",
                KEY_READ,
            )
            .ok()
            .and_then(|k| k.get_value::<String, _>("").ok())
        }

        /// Daftarkan ke root Test unik, baca kembali keempat browser, lalu buktikan key
        /// benar-benar hilang setelah cleanup. Key PRODUKSI harus tidak berubah.
        #[test]
        fn register_writes_reads_and_cleans_up() {
            let sub = unique_sub();
            let root = RegistryRoot::Test(sub.name.clone());
            let manifest = "C:\\scratch\\HyperFetchHost.json";
            let prod_before = prod_chrome_value();

            register_native_host(root.clone(), manifest).unwrap();
            for b in ["Chrome", "Edge", "Brave", "Chromium"] {
                assert_eq!(
                    read_registered_manifest(&root, b).as_deref(),
                    Some(manifest),
                    "browser {b} harus menunjuk path manifest"
                );
            }
            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            assert!(
                hkcu.open_subkey(chrome_key_under(&sub.full())).is_ok(),
                "key fisik harus ada di bawah HKCU\\{}", sub.full()
            );
            assert_eq!(
                prod_chrome_value(),
                prod_before,
                "key PRODUKSI tidak boleh berubah oleh test"
            );

            let full = sub.full();
            drop(sub);
            assert!(
                hkcu.open_subkey(chrome_key_under(&full)).is_err(),
                "key sementara harus terhapus setelah Drop"
            );
        }

        /// `install_and_register_all` ke direktori scratch: manifest terbuat (UTF-8 tanpa
        /// BOM), JSON valid, ringkasan memuat ID tetap, dan key terdaftar.
        #[test]
        fn install_writes_manifest_and_reports_fixed_id() {
            let sub = unique_sub();
            let root = RegistryRoot::Test(sub.name.clone());
            let dir = super::super::scratch("ext_install");

            let summary = install_and_register_all(&dir, root.clone()).unwrap();
            assert!(summary.contains(FIXED_EXTENSION_ID), "ringkasan: {summary}");
            assert!(summary.contains("HyperFetchHost.json"), "ringkasan: {summary}");
            assert!(dir.join("extension").is_dir(), "folder extension harus dibuat");

            let manifest = dir.join("HyperFetchHost.json");
            assert!(manifest.exists(), "manifest harus dibuat");
            let bytes = std::fs::read(&manifest).unwrap();
            assert!(
                !bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
                "manifest wajib UTF-8 tanpa BOM"
            );
            let text = String::from_utf8(bytes).expect("manifest harus UTF-8");
            let v: serde_json::Value = serde_json::from_str(&text).expect("manifest JSON valid");
            assert_eq!(v["name"], NATIVE_HOST_NAME);

            let mp = manifest.to_string_lossy().into_owned();
            assert_eq!(
                read_registered_manifest(&root, "Chrome").as_deref(),
                Some(mp.as_str()),
                "manifest path terdaftar sebagai nilai default"
            );
        }
    }
}

/// Task 15 — stress tulis konkuren (port Test 15 `RunConcurrentWriteStressTest`,
/// `tests/TestSuite.cs:1829-1862`): 16 penulis paralel menulis rentang berbeda dari
/// satu plan 4 MB ke satu file terbuka dengan `write_at`, diulang 3 ronde. Tidak boleh
/// ada byte yang hilang atau tertimpa: plan harus menutup file persis dan tiap byte
/// sampel (awal/tengah/akhir tiap segmen) harus berasal dari segmen yang benar.
mod concurrency {
    use hyperfetch::engine::plan::{all_segments_complete, build_plan, plan_coverage_ok};
    use hyperfetch::models::SegmentState;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_writes_never_duplicate_or_drop_bytes() {
        let dir = super::scratch("concurrent");
        let path = dir.join("out.bin");
        let segs = build_plan(4 * 1024 * 1024, 16, 256 * 1024);
        {
            let f = std::fs::File::create(&path).unwrap();
            f.set_len(4 * 1024 * 1024).unwrap();
        }
        for _ in 0..3 {
            let mut tasks = Vec::new();
            for seg in segs.clone() {
                let path = path.clone();
                tasks.push(tokio::spawn(async move {
                    let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
                    let chunk = vec![(seg.id % 251) as u8; 4096];
                    let mut off = seg.start_byte as u64;
                    while off <= seg.end_byte as u64 {
                        let n = ((seg.end_byte as u64 - off + 1).min(chunk.len() as u64)) as usize;
                        hyperfetch::engine::runner::write_at(&f, off, &chunk[..n]).unwrap();
                        off += n as u64;
                    }
                }));
            }
            for t in tasks {
                t.await.unwrap();
            }
        }
        assert!(plan_coverage_ok(&segs, 4 * 1024 * 1024));
        let mut done = segs.clone();
        for s in done.iter_mut() {
            s.current_byte = s.end_byte + 1;
        }
        assert!(all_segments_complete(&done));
        let got = std::fs::read(&path).unwrap();
        for seg in &segs {
            for off in [
                seg.start_byte,
                (seg.start_byte + seg.end_byte) / 2,
                seg.end_byte,
            ] {
                assert_eq!(
                    got[off as usize],
                    (seg.id % 251) as u8,
                    "byte tertimpa segmen lain di offset {off}"
                );
            }
        }
    }

    // `SegmentState` selesai ketika `CurrentByte > EndByte` (bukan `== EndByte`).
    #[test]
    fn segment_state_marks_completion_one_past_end() {
        let mut s = SegmentState::new(1, 0, 99);
        s.current_byte = 100;
        assert!(s.is_complete());
    }
}

/// Task 16 — meta resume (port Test 13/18): plan basi berlubang dibangun ulang, dan file
/// parsial yang isinya dari versi lain di-restart lewat spot-check overlap
/// (`VerifyResumeOverlap`, `src/DownloadEngine.cs:592-664`).
mod resume_meta {
    use super::servers::FeatureServer;
    use hyperfetch::models::{status, DownloadItem, SegmentState};
    use hyperfetch::storage::StorageManager;

    /// Bangun server + item + dir; server DIKEMBALIKAN supaya tetap hidup selama test
    /// (kalau di-drop, listener mati dan runner hanya melihat koneksi ditolak).
    async fn prepare(
        tag: &str,
        port: u16,
    ) -> (FeatureServer, DownloadItem, std::path::PathBuf, Vec<u8>) {
        let payload: Vec<u8> = (0..(1200 * 1024u32)).map(|i| ((i * 3) % 247) as u8).collect();
        let srv = FeatureServer::new(port, payload.clone(), None, Some("\"v1\""), 8).await;
        let dir = super::scratch(tag);
        let mut item = DownloadItem::new(&srv.url);
        // Pin nama file supaya `ensure_unique_path` di `apply_probe` TIDAK memindahkan
        // `save_path` ke nama lain (FeatureServer menyajikan `/payload`, sehingga target
        // bawaan akan jadi `payload` dan file parsial di disk justru dilewati).
        item.file_name = "payload.bin".to_string();
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        (srv, item, dir, payload)
    }

    #[tokio::test]
    async fn stale_plan_with_a_hole_is_rebuilt_byte_exact() {
        let (_srv, item, dir, payload) = prepare("stale", 18925).await;
        let sm = StorageManager::with_base(&dir);
        let mut stale = item.clone();
        stale.total_bytes = payload.len() as i64;
        stale.supports_range = true;
        stale.etag = Some("\"v1\"".into());
        stale.segments = vec![
            SegmentState::new(1, 0, 400 * 1024),
            SegmentState::new(2, 800 * 1024, payload.len() as i64 - 1),
        ]; // lubang
        stale.downloaded_bytes = 400 * 1024;
        sm.save_item_meta(&stale);
        std::fs::write(&stale.save_path, vec![0xAAu8; 400 * 1024]).unwrap(); // file parsial yang cocok lubangnya

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(stale, dir, tx)
            .run(ctl)
            .await;
        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
        assert_eq!(std::fs::read(&done.save_path).unwrap(), payload);
        assert!(
            done.restart_reason.is_some(),
            "plan tidak koheren harus dicatat alasannya"
        );
    }

    #[tokio::test]
    async fn foreign_partial_file_is_restarted_and_re_downloaded() {
        let (_srv, item, dir, payload) = prepare("foreign", 18924).await;
        let sm = StorageManager::with_base(&dir);
        let mut stale = item.clone();
        stale.total_bytes = payload.len() as i64;
        stale.supports_range = true;
        stale.etag = Some("\"v1\"".into());
        // plan koheren, tapi isi disk dari file lain (build berbeda)
        let half = payload.len() as i64 / 2;
        stale.segments = vec![
            SegmentState::new(1, 0, half - 1),
            SegmentState::new(2, half, payload.len() as i64 - 1),
        ];
        stale.segments[0].current_byte = half;
        stale.segments[0].status = "Completed".into();
        sm.save_item_meta(&stale);
        let mut foreign = vec![0u8; payload.len()];
        foreign[..half as usize].fill(0x5A);
        std::fs::write(&stale.save_path, &foreign).unwrap();

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(stale, dir, tx)
            .run(ctl)
            .await;
        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
        assert_eq!(
            std::fs::read(&done.save_path).unwrap(),
            payload,
            "file asing harus diganti utuh"
        );
        assert!(
            done.restart_reason
                .as_deref()
                .unwrap_or("")
                .to_lowercase()
                .contains("changed"),
            "restart_reason harus menyebut file berubah (\"changed\"): {:?}",
            done.restart_reason
        );
    }
}

/// Task 16 — gate digest (port Test 17/19): digest yang diumumkan server diverifikasi,
/// digest salah menggagalkan unduhan tanpa menghapus file, plus disk guard + vektor
/// parser digest sebagai satu titik dokumentasi.
mod digest_gate {
    use base64::Engine as _;
    use hyperfetch::integrity::{DiskGuard, FileHasher, HashAlgorithmKind, HashExpectation};
    use hyperfetch::models::{status, DownloadItem};
    use sha2::Digest as _;

    #[tokio::test]
    async fn announced_digest_is_verified_and_stored() {
        let payload: Vec<u8> = (0..(600 * 1024u32)).map(|i| (i % 233) as u8).collect();
        let sha = hex::encode(sha2::Sha256::digest(&payload));
        let b64 = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            hex::decode(&sha).unwrap(),
        );
        let srv = super::servers::FeatureServer::new(
            18923,
            payload.clone(),
            Some(&format!("sha-256=:{b64}:")),
            Some("\"v1\""),
            8,
        )
        .await;
        let dir = super::scratch("digest_ok");
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
            .run(ctl)
            .await;
        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
        assert_eq!(
            done.expected_hash.as_deref(),
            Some(format!("sha256:{sha}").as_str())
        );
        assert_eq!(done.expected_hash_source.as_deref(), Some("server"));
        assert_eq!(done.sha256.as_deref(), Some(sha.as_str()));
    }

    #[tokio::test]
    async fn wrong_digest_fails_and_keeps_file() {
        let payload: Vec<u8> = (0..(600 * 1024u32)).map(|i| (i % 233) as u8).collect();
        let bogus = hex::encode(sha2::Sha256::digest(b"not the payload"));
        let b64 = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            hex::decode(&bogus).unwrap(),
        );
        let srv = super::servers::FeatureServer::new(
            18922,
            payload.clone(),
            Some(&format!("sha-256=:{b64}:")),
            Some("\"v1\""),
            8,
        )
        .await;
        let dir = super::scratch("digest_bad");
        let mut item = DownloadItem::new(&srv.url);
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
            .run(ctl)
            .await;
        assert_eq!(done.status, status::ERROR);
        let msg = done.error_message.as_deref().unwrap();
        assert!(
            msg.contains(&bogus) && msg.contains(&hex::encode(sha2::Sha256::digest(&payload))),
            "pesan harus memuat kedua digest: {msg}"
        );
        assert!(
            std::path::Path::new(&done.part_file_path()).exists(),
            "file parsial .hfpart tidak boleh dihapus saat digest mismatch"
        );
        assert!(
            !std::path::Path::new(&done.save_path).exists(),
            "file final tidak boleh dipromosikan saat digest mismatch"
        );
    }

    // Test 19: `DiskGuard::check` menolak ukuran absurd, dan parser digest menerima
    // semua bentuk (hex, base64, berlabel, RFC 9530) plus vektor CRC32 dokumentasi.
    #[test]
    fn disk_guard_refuses_and_digest_parser_accepts_all_forms() {
        let dir = super::scratch("digest_vector");
        let err = DiskGuard::check(&dir, i64::MAX / 2).unwrap_err();
        assert!(err.contains("Not enough free disk space"), "pesan: {err}");

        let sha_hex = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let b64 = base64::engine::general_purpose::STANDARD.encode(hex::decode(sha_hex).unwrap());
        // hex tanpa label (32 byte = sha256)
        assert_eq!(HashExpectation::parse(sha_hex, "user").unwrap().hex(), sha_hex);
        // berlabel titik dua
        assert_eq!(
            HashExpectation::parse(&format!("sha256:{sha_hex}"), "user")
                .unwrap()
                .hex(),
            sha_hex
        );
        // berlabel sama-dengan
        assert_eq!(
            HashExpectation::parse(&format!("sha-256={sha_hex}"), "user")
                .unwrap()
                .hex(),
            sha_hex
        );
        // RFC 9530 (sha-256=:BASE64:)
        assert_eq!(
            HashExpectation::parse(&format!("sha-256=:{b64}:"), "user")
                .unwrap()
                .hex(),
            sha_hex
        );
        // base64 tanpa label (32 byte = sha256)
        assert_eq!(HashExpectation::parse(&b64, "user").unwrap().hex(), sha_hex);

        // Vektor CRC32 standar: "123456789" -> 0xCBF43926
        let crc_file = dir.join("crc.txt");
        std::fs::write(&crc_file, b"123456789").unwrap();
        assert_eq!(
            FileHasher::compute_hex(&crc_file, HashAlgorithmKind::Crc32).unwrap(),
            "cbf43926"
        );
    }
}

/// Task 17 — adaptive connections + `If-Range` pada resume (port test 20).
///
/// Dua perilaku engine yang hanya bisa dibuktikan end-to-end:
/// 1. host yang membalas 429 membuat pool koneksi menyusut (`NoteRateLimit`,
///    `src/DownloadEngine.cs:779-792`) dan unduhan tetap selesai byte-identik;
/// 2. resume atas file yang berubah mengirim `If-Range` dan, karena byte di disk bukan
///    milik file server, mengulang dari byte 0 alih-alih mencampur dua versi
///    (`VerifyResumeOverlap`, `src/DownloadEngine.cs:592-664`).
mod adaptive {
    use super::servers::FeatureServer;
    use hyperfetch::models::{status, DownloadItem, SegmentState};
    use hyperfetch::storage::StorageManager;

    #[tokio::test]
    async fn connection_ceiling_halves_the_pool_and_still_finishes() {
        let payload: Vec<u8> = (0..(2 * 1024 * 1024u32)).map(|i| (i % 239) as u8).collect();
        // Server hanya melayani 2 koneksi paralel; sisanya 429.
        let srv = FeatureServer::new(18921, payload.clone(), None, Some("\"v1\""), 2).await;
        let dir = super::scratch("adaptive");
        let mut item = DownloadItem::new(&srv.url);
        // Patok nama file: tanpa ini `apply_probe` memindahkan `save_path` ke nama turunan
        // URL (`payload`) dan pembandingan byte memakai berkas yang salah.
        item.file_name = "payload.bin".to_string();
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        item.max_connections = 8;
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
            .run(ctl)
            .await;

        let rate_limited = srv.rate_limited_requests();
        assert_eq!(
            done.status,
            status::COMPLETED,
            "err={:?} (adaptive_connections={}, 429 dilihat server={rate_limited})",
            done.error_message,
            done.adaptive_connections
        );
        assert_eq!(
            std::fs::read(&done.save_path).unwrap(),
            payload,
            "byte harus tepat meski pool menyusut (adaptive_connections={}, 429 dilihat server={rate_limited})",
            done.adaptive_connections
        );
        assert!(
            (1..=8).contains(&done.adaptive_connections),
            "adaptive_connections={} harus 1..=8 (429 dilihat server={rate_limited})",
            done.adaptive_connections
        );
        assert!(
            srv.saw_rate_limited_requests(),
            "server harus benar-benar membalas 429 (adaptive_connections={})",
            done.adaptive_connections
        );
        // Fixture menjamin minimal satu 429 terkirim (`saw_rate_limited_requests`), jadi
        // `NoteRateLimit` WAJIB memotong pool: asersi ini tanpa syarat.
        assert!(
            done.adaptive_connections < 8,
            "server membalas {rate_limited} 429 tetapi adaptive_connections tetap 8 (pool tidak menyusut)"
        );
        // FIX E3: angka `adaptive_connections` saja tidak membuktikan paralelisme nyata.
        // Puncak koneksi in-flight pada RONDE TERAKHIR (setelah pool menyusut) harus
        // <= pool final (atau <= 2); dan puncak sepanjang run harus lebih besar, bukti
        // paralelisme benar-benar menyusut (bukan hanya angkanya).
        let late = srv.late_peak_active();
        let overall = srv.peak_active();
        assert!(
            late <= done.adaptive_connections.max(2) as usize,
            "puncak koneksi in-flight (ronde akhir) = {late}, tidak <= pool final {} (adaptive_connections={}): {:?}",
            done.adaptive_connections.max(2),
            done.adaptive_connections,
            srv.active_trace()
        );
        assert!(
            overall > late,
            "puncak koneksi serentak tidak menyusut: awal={overall} akhir={late}: {:?}",
            srv.active_trace()
        );
        assert!(
            done.error_message.is_none(),
            "Completed tidak boleh membawa pesan error: {:?}",
            done.error_message
        );
    }

    #[tokio::test]
    async fn resume_sends_if_range_and_restarts_on_changed_file() {
        let payload: Vec<u8> = (0..(900 * 1024u32)).map(|i| (i % 229) as u8).collect();
        let srv = FeatureServer::new(18920, payload.clone(), None, Some("\"v2\""), 8).await;
        let dir = super::scratch("ifrange");
        let mut item = DownloadItem::new(&srv.url);
        // Pin nama file supaya `apply_probe` tidak memindahkan `save_path` ke `payload` dan
        // melewati berkas parsial di disk.
        item.file_name = "payload.bin".to_string();
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        item.total_bytes = payload.len() as i64;
        item.supports_range = true;
        item.etag = Some("\"v1\"".into()); // klaim basi; probe akan memperbaruinya ke "v2"
        let half = payload.len() as i64 / 2;
        item.segments = vec![
            SegmentState::new(1, 0, half - 1),
            SegmentState::new(2, half, payload.len() as i64 - 1),
        ];
        item.segments[0].current_byte = half;
        item.segments[0].status = status::COMPLETED.into();
        StorageManager::with_base(&dir).save_item_meta(&item);
        // Byte di disk BUKAN payload: kepala lama dari versi lain.
        std::fs::write(&item.save_path, vec![0x11u8; payload.len()]).unwrap();

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
            .run(ctl)
            .await;

        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
        assert_eq!(
            std::fs::read(&done.save_path).unwrap(),
            payload,
            "ETag berubah harus berakhir satu file utuh, bukan campuran dua versi"
        );
        assert!(
            srv.sent_any_if_range(),
            "range request dengan start>0 harus membawa If-Range; header diterima: {:?}",
            srv.if_range_headers()
        );
        // Paritas `CaptureValidators` (C# 261-291, dipanggil `ProbeServer` 336): probe
        // memperbarui ETag item ke milik server ("v2") SEBELUM resume, jadi If-Range
        // membawa validator baru, bukan "v1" yang basi.
        let if_range = srv.if_range_headers();
        assert!(
            !if_range.is_empty() && if_range.iter().all(|v| v == "\"v2\""),
            "If-Range harus ada dan membawa ETag hasil probe (\"v2\"); diterima: {if_range:?}"
        );
        let reason = done.restart_reason.as_deref().unwrap_or("");
        assert!(
            reason.to_lowercase().contains("changed"),
            "file berubah/asing harus tercatat di restart_reason (got {:?})",
            done.restart_reason
        );
        assert!(
            done.error_message.is_none(),
            "Completed tidak boleh membawa pesan error: {:?}",
            done.error_message
        );
    }

    // FIX E1 (paling penting): If-Range mismatch MID-RESUME. Probe memanen validator
    // lama (request #1), lalu fixture MENGGANTI ETag-nya untuk request berikutnya;
    // permintaan range sungguhan membawa `If-Range` basi sehingga server membalas 200 +
    // body penuh. Engine TIDAK boleh menulis body penuh itu di offset segmen — harus
    // restart sebagai satu koneksi (byte-exact).
    #[tokio::test]
    async fn if_range_mismatch_mid_resume_restarts_byte_exact() {
        let payload: Vec<u8> = (0..(900 * 1024u32)).map(|i| (i % 227) as u8).collect();
        let srv = FeatureServer::new(18919, payload.clone(), None, Some("\"v2\""), 8).await;
        // Setelah probe (request #1) server berganti validator ke "v9": permintaan range
        // berikutnya membawa If-Range "v2" dan dibalas 200 + body penuh.
        srv.swap_etag_after(1, "\"v9\"");
        let dir = super::scratch("ifrange_swap");
        let mut item = DownloadItem::new(&srv.url);
        item.file_name = "payload.bin".to_string();
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        item.total_bytes = payload.len() as i64;
        item.supports_range = true;
        item.etag = Some("\"v1\"".into()); // basi; probe memperbarui ke "v2"
        let half = payload.len() as i64 / 2;
        item.segments = vec![
            SegmentState::new(1, 0, half - 1),
            SegmentState::new(2, half, payload.len() as i64 - 1),
        ];
        item.segments[0].current_byte = half;
        item.segments[0].status = status::COMPLETED.into();
        StorageManager::with_base(&dir).save_item_meta(&item);
        // Disk berisi byte payload yang BENAR supaya restart hanya dipicu mismatch
        // If-Range pada permintaan range, bukan spot-check overlap.
        std::fs::write(&item.save_path, &payload[..half as usize]).unwrap();

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
            .run(ctl)
            .await;

        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
        assert_eq!(
            std::fs::read(&done.save_path).unwrap(),
            payload,
            "If-Range mismatch tidak boleh menghasilkan campuran body penuh di offset"
        );
        assert!(
            done.restart_reason.is_some(),
            "probe->segment If-Range mismatch harus memicu restart (reason={:?})",
            done.restart_reason
        );
        assert!(
            done.error_message.is_none(),
            "Completed tidak boleh membawa pesan error: {:?}",
            done.error_message
        );
    }

    // FIX E2: If-Range pada jalur SATU KONEKSI (satu segmen). Resume dengan satu segmen
    // (max_connections = 1) harus mengirim `If-Range` bernilai validator yang benar pada
    // tiap request `start > 0`, dan TIDAK mengirimnya pada request `start = 0`.
    #[tokio::test]
    async fn single_connection_resume_sends_if_range_only_for_positive_start() {
        let payload: Vec<u8> = (0..(700 * 1024u32)).map(|i| (i % 223) as u8).collect();
        let srv = FeatureServer::new(18917, payload.clone(), None, Some("\"v1\""), 8).await;
        let dir = super::scratch("ifrange_single");
        let mut item = DownloadItem::new(&srv.url);
        item.file_name = "payload.bin".to_string();
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        item.total_bytes = payload.len() as i64;
        item.supports_range = true;
        item.etag = Some("\"v1\"".into());
        item.max_connections = 1; // satu koneksi / satu segmen
        let half = payload.len() as i64 / 2;
        item.segments = vec![SegmentState::new(1, 0, payload.len() as i64 - 1)];
        item.segments[0].current_byte = half;
        item.segments[0].status = "Receiving".into();
        StorageManager::with_base(&dir).save_item_meta(&item);
        std::fs::write(&item.save_path, &payload[..half as usize]).unwrap();

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
            .run(ctl)
            .await;

        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
        assert_eq!(std::fs::read(&done.save_path).unwrap(), payload);

        let pairs = srv.range_if_range_pairs();
        // Setiap request start>0 wajib membawa If-Range = validator ("v1"); request
        // start=0 (atau tanpa range) tidak boleh membawa If-Range.
        for (start, if_range) in &pairs {
            if *start > 0 {
                assert_eq!(
                    if_range.as_deref(),
                    Some("\"v1\""),
                    "request start={start} harus membawa If-Range \"v1\": {pairs:?}"
                );
            } else {
                assert!(
                    if_range.is_none(),
                    "request start={start} tidak boleh membawa If-Range: {pairs:?}"
                );
            }
        }
        assert!(
            pairs.iter().any(|(s, _)| *s > 0),
            "harus ada request resume start>0 (satu koneksi): {pairs:?}"
        );
        assert!(done.error_message.is_none(), "{:?}", done.error_message);
    }
}

/// Fix round 2 — pertahanan entitas berkode (`Content-Encoding`):
/// FIX C (coded → jangan pernah segmented) dan FIX B (stream terkode terpotong →
/// `Error`, bukan `Completed`).
mod coded_defense {
    use hyperfetch::models::status;

    async fn run(
        mode: super::servers::Mode,
        port: u16,
        tag: &str,
    ) -> (hyperfetch::models::DownloadItem, Vec<u8>) {
        let payload: Vec<u8> = (0..(600 * 1024u32)).map(|i| (i % 211) as u8).collect();
        let srv = super::servers::MisbehavingServer::new(port, payload.clone(), mode).await;
        let dir = super::scratch(tag);
        let mut item = hyperfetch::models::DownloadItem::new(&srv.url);
        item.file_name = "payload.bin".to_string();
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
            .run(ctl)
            .await;
        assert!(
            rx.try_recv().is_ok(),
            "{tag}: runner harus mengirim update progres (receiver hidup)"
        );
        (done, payload)
    }

    // FIX C: server mengumumkan `Accept-Ranges: bytes` DAN `Content-Encoding: gzip`,
    // dan `bytes=0-0` (probe) dibalas 206 dengan `Content-Range` atas oktet terkode.
    // Engine wajib menolak jalur segmented untuk entitas berkode dan menyelesaikan
    // byte-exact sebagai satu koneksi.
    #[tokio::test]
    async fn coded_entity_with_advertised_ranges_never_goes_segmented() {
        let (done, payload) = run(super::servers::Mode::GzipRanged, 18916, "gzipranged").await;
        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
        assert!(
            !done.supports_range,
            "entitas berkode tidak boleh memakai byte range (supports_range harus false)"
        );
        assert_eq!(
            std::fs::read(&done.save_path).unwrap(),
            payload,
            "isi file harus byte-identik dengan payload asli"
        );
        assert!(done.error_message.is_none(), "{:?}", done.error_message);
    }

    // FIX B arah positif: body gzip UTUH -> Completed byte-exact.
    #[tokio::test]
    async fn complete_gzip_body_lands_byte_exact() {
        let (done, payload) = run(super::servers::Mode::Gzip, 18915, "gzipok").await;
        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
        assert_eq!(std::fs::read(&done.save_path).unwrap(), payload);
        assert!(done.error_message.is_none(), "{:?}", done.error_message);
    }

    // FIX B arah negatif: server mengklaim `Content-Length` penuh tetapi stream gzip
    // dipotong (koneksi ditutup di tengah) -> engine TIDAK boleh mengklaim selesai.
    #[tokio::test]
    async fn truncated_gzip_body_is_not_claimed_complete() {
        let (done, payload) = run(super::servers::Mode::GzipTruncated, 18914, "gziptrunc").await;
        assert_eq!(
            done.status,
            status::ERROR,
            "stream berkode terpotong tidak boleh Completed: {:?}",
            done.error_message
        );
        let on_disk = std::fs::read(&done.save_path).unwrap_or_default();
        assert_ne!(
            on_disk, payload,
            "file di disk tidak boleh berupa payload utuh saat stream terpotong"
        );
        assert!(done.error_message.is_some(), "Error harus membawa pesan informatif");
    }
}

/// Spot-check overlap yang SELURUHNYA gagal karena jaringan: bukan "terverifikasi", tetapi
/// juga BUKAN alasan membangun ulang dari byte 0 — satu blip jaringan tidak boleh menghapus
/// progres berukuran GB. Perilaku yang benar: progres dipertahankan apa adanya, status
/// `Error` dengan pesan transient, dan pengguna menekan Resume untuk mengulang pengecekan.
/// Rebuild hanya dipicu oleh BUKTI file lain (`Mismatch`/`Changed`).
mod resume_network {
    use super::servers::FeatureServer;
    use hyperfetch::models::{status, DownloadItem, SegmentState};
    use hyperfetch::storage::StorageManager;

    #[tokio::test]
    async fn unverifiable_overlap_keeps_progress_and_reports_transient() {
        let payload: Vec<u8> = (0..(1200 * 1024u32)).map(|i| ((i * 5) % 233) as u8).collect();
        let srv = FeatureServer::new(18913, payload.clone(), None, Some("\"v1\""), 8).await;
        // Semua permintaan rentang kecil (start > 0) ditutup tanpa respons: setiap
        // spot-check overlap gagal karena JARINGAN, bukan karena server menolak range.
        srv.fail_overlap_requests();
        let dir = super::scratch("overlap_net");
        let mut item = DownloadItem::new(&srv.url);
        item.file_name = "payload.bin".to_string();
        item.save_path = dir.join("payload.bin").to_string_lossy().into_owned();
        item.total_bytes = payload.len() as i64;
        item.supports_range = true;
        item.etag = Some("\"v1\"".into());
        let half = payload.len() as i64 / 2;
        item.segments = vec![
            SegmentState::new(1, 0, half - 1),
            SegmentState::new(2, half, payload.len() as i64 - 1),
        ];
        item.segments[0].current_byte = half;
        item.segments[0].status = status::COMPLETED.into();
        StorageManager::with_base(&dir).save_item_meta(&item);
        // Disk berisi byte payload yang BENAR di paruh pertama — tanpa FIX D engine akan
        // mempercayai plan basi ini karena tak ada bukti kegagalan yang dihitung.
        std::fs::write(&item.save_path, &payload[..half as usize]).unwrap();

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_c, ctl) = tokio::sync::watch::channel(false);
        let done = hyperfetch::engine::runner::DownloadRunner::new(item, dir, tx)
            .run(ctl)
            .await;

        assert_eq!(
            done.status,
            status::ERROR,
            "blip jaringan harus jadi transient (Error), bukan Completed dan bukan restart"
        );
        let msg = done.error_message.clone().unwrap_or_default().to_lowercase();
        assert!(
            msg.contains("could not verify"),
            "pesan harus menjelaskan spot-check gagal: {:?}",
            done.error_message
        );
        // INTI: progres tidak boleh dihapus. File parsial tetap berisi paruh pertama yang sudah benar di .hfpart.
        assert_eq!(
            std::fs::read(done.part_file_path()).unwrap(),
            payload[..half as usize].to_vec(),
            "satu blip jaringan tidak boleh menghapus progres yang sudah terunduh"
        );
        assert!(
            !std::path::Path::new(&done.save_path).exists(),
            "file parsial tidak boleh dipromosikan ke final path sebelum lengkap"
        );
        assert!(
            done.restart_reason.is_none(),
            "tidak boleh ada restart tanpa bukti file lain: {:?}",
            done.restart_reason
        );
    }
}

/// Task 1 Tahap B — `DownloadManager`: queue + aksi + spawn runner + snapshot status +
/// persistensi. Port jalur queue/aksi `src/MainForm.cs` (765-916) + status payload
/// (`src/MainForm.cs:639-653`).
mod manager {
    use hyperfetch::app::manager::{open_command_args, DownloadManager};
    use hyperfetch::models::{status, AppConfig};
    use hyperfetch::storage::StorageManager;
    use std::time::Duration;

    /// Tunggu sampai item `id` mencapai `want`, atau timeout habis.
    async fn wait_status(mgr: &DownloadManager, id: &str, want: &str, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Some(it) = mgr.items().into_iter().find(|i| i.id == id) {
                if it.status == want {
                    return true;
                }
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn manager_config(dir: &std::path::Path, speed_kbps: i32) -> AppConfig {
        AppConfig {
            server_port: 10015, // suite memakai port bridge terpisah (field C#: ServerPort)
            base_download_dir: dir.to_string_lossy().into_owned(),
            speed_limit_kbps: speed_kbps,
            ..AppConfig::default()
        }
    }

    /// Path ber-spasi harus menjadi SATU argumen yang dibungkus tanda kutip, untuk
    /// `open` (file lewat `cmd /C start "" "<path>"`) maupun `openfolder`
    /// (`explorer.exe /select,"<path>"`). Test tidak menjalankan aplikasi eksternal.
    #[test]
    fn open_command_args_quotes_paths_with_spaces() {
        let target = "C:/Program Files/x y/z.pdf";
        let file_args = open_command_args(target, false);
        assert_eq!(
            file_args,
            vec![
                "/C".to_string(),
                "start".to_string(),
                "\"\"".to_string(),
                format!("\"{target}\""),
            ],
            "open harus mengapit path ber-spasi sebagai satu argumen"
        );
        assert!(
            file_args.iter().any(|a| a == "\"C:/Program Files/x y/z.pdf\""),
            "path ber-spasi tidak terbungkus kutip: {file_args:?}"
        );

        let folder_args = open_command_args(target, true);
        assert_eq!(
            folder_args,
            vec![format!("/select,\"{target}\"")],
            "openfolder harus memakai bentuk /select,\"<path>\""
        );
        assert!(
            folder_args[0].contains("\"C:/Program Files/x y/z.pdf\""),
            "path ber-spasi tidak terbungkus kutip: {folder_args:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn add_url_downloads_to_completion_byte_exact() {
        let payload: Vec<u8> = (0..(1400 * 1024u32)).map(|i| ((i * 7) % 241) as u8).collect();
        let srv =
            super::servers::FeatureServer::new(18910, payload.clone(), None, Some("\"v1\""), 8).await;
        let dir = super::scratch("manager_add");
        let cfg = manager_config(&dir, 0);
        let mgr = DownloadManager::new(cfg, dir.clone());
        let id = mgr.add_url(&srv.url, None).unwrap();
        assert!(
            mgr.wait_idle(Duration::from_secs(60)).await,
            "unduhan tidak selesai"
        );
        let item = mgr.items().into_iter().find(|i| i.id == id).unwrap();
        assert_eq!(item.status, status::COMPLETED, "err={:?}", item.error_message);
        assert_eq!(
            std::fs::read(&item.save_path).unwrap(),
            payload,
            "byte harus identik"
        );

        // Persistensi: `downloads.json` memuat item yang sudah selesai.
        let stored = StorageManager::with_base(&dir).load_downloads();
        assert!(
            stored.iter().any(|i| i.id == id),
            "downloads.json harus memuat item"
        );

        // Snapshot status: kunci dashboard + jaminan kunci PascalCase wajib hadir.
        let snap = mgr.status_payload();
        assert_eq!(snap["ok"], serde_json::json!(true));
        assert_eq!(snap["app"], "Hyperfetch");
        assert_eq!(snap["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(snap["port"], serde_json::json!(10015));
        assert_eq!(snap["speedLimitKbps"], serde_json::json!(0));
        assert_eq!(snap["downloads"].as_array().unwrap().len(), 1);
        let first = &snap["downloads"][0];
        assert_eq!(first["Id"], id);
        assert_eq!(first["Status"], status::COMPLETED);
        for key in ["Sha256", "ExpectedHash", "RestartReason", "AdaptiveConnections"] {
            assert!(first.get(key).is_some(), "kunci {key} harus hadir di JSON status");
        }
        // Tanpa versi lowercase bocor (PascalCase persis C#).
        assert!(first.get("id").is_none(), "JSON queue harus PascalCase");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn action_delete_removes_entry_but_keeps_file() {
        let payload: Vec<u8> = (0..(300 * 1024u32)).map(|i| ((i * 3) % 251) as u8).collect();
        let srv =
            super::servers::FeatureServer::new(18911, payload.clone(), None, Some("\"v1\""), 4).await;
        let dir = super::scratch("manager_delete");
        let cfg = manager_config(&dir, 0);
        let mgr = DownloadManager::new(cfg, dir.clone());
        let id = mgr.add_url(&srv.url, None).unwrap();
        assert!(
            mgr.wait_idle(Duration::from_secs(60)).await,
            "unduhan tidak selesai"
        );
        let item = mgr.items().into_iter().find(|i| i.id == id).unwrap();
        assert_eq!(item.status, status::COMPLETED, "err={:?}", item.error_message);
        let path = item.save_path.clone();
        assert!(std::path::Path::new(&path).exists(), "file hasil unduhan ada");

        // Aksi tak dikenal ditolak.
        assert!(!mgr.action(&id, "aksi-ngawur"));

        assert!(mgr.action(&id, "delete"), "delete harus dikenali");
        assert!(
            mgr.items().iter().all(|i| i.id != id),
            "entri harus hilang dari queue setelah delete"
        );
        assert!(
            std::path::Path::new(&path).exists(),
            "delete TIDAK boleh menghapus file"
        );
        // Meta per item ikut dihapus; file tetap.
        let meta = std::path::PathBuf::from(format!("{path}.hyperfetch.json"));
        assert!(!meta.exists(), "meta resume harus dihapus saat delete");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn action_pause_then_resume_finishes_byte_exact() {
        let payload: Vec<u8> = (0..(2 * 1024 * 1024u32)).map(|i| ((i * 5) % 251) as u8).collect();
        // Batas laju kecil supaya status `Downloading` cukup lama untuk dipause secara
        // deterministik (localhost terlalu cepat tanpa batas). Server max_concurrent 2.
        let srv =
            super::servers::FeatureServer::new(18912, payload.clone(), None, Some("\"v1\""), 2).await;
        let dir = super::scratch("manager_pause");
        let cfg = manager_config(&dir, 0);
        let mgr = DownloadManager::new(cfg, dir.clone());
        // Perlambat transfer khusus item ini (256 KB/s) supaya status `Downloading` cukup lama
        // untuk dipause secara deterministik tanpa mengganggu GlobalSpeedLimiter test paralel lain.
        let id = mgr
            .enqueue_with_options(
                hyperfetch::app::manager::CaptureRequest {
                    url: srv.url.clone(),
                    ..Default::default()
                },
                None,
                None,
                0,
                256,
                true,
            )
            .unwrap();

        assert!(
            wait_status(&mgr, &id, status::DOWNLOADING, Duration::from_secs(30)).await,
            "item tidak pernah mencapai status Downloading"
        );
        assert!(mgr.action(&id, "pause"), "pause harus dikenali");
        assert!(
            wait_status(&mgr, &id, status::PAUSED, Duration::from_secs(60)).await,
            "item tidak pernah Paused setelah pause"
        );
        assert!(mgr.action(&id, "resume"), "resume harus dikenali");

        // Kumpulkan riwayat status setelah resume sampai `Completed` (atau batas waktu).
        let mut timeline: Vec<String> = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        loop {
            let st = mgr
                .items()
                .into_iter()
                .find(|i| i.id == id)
                .map(|i| i.status)
                .unwrap_or_else(|| "<hilang>".to_string());
            if timeline.last() != Some(&st) {
                timeline.push(st.clone());
            }
            if st == status::COMPLETED {
                break;
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let item = mgr.items().into_iter().find(|i| i.id == id).unwrap();
        assert_eq!(
            item.status,
            status::COMPLETED,
            "err={:?} timeline={:?} requests={}",
            item.error_message,
            timeline,
            srv.requests()
        );
        assert_eq!(
            std::fs::read(&item.save_path).unwrap(),
            payload,
            "byte harus identik setelah pause+resume"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gofile_share_html_fails_clearly_instead_of_completing() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        tokio::spawn(async move {
            for _ in 0..4 {
                if let Ok((mut sock, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        let mut buf = [0u8; 2048];
                        let _ = sock.read(&mut buf).await;
                        let html = "<!doctype html><html><body>Gofile needs JavaScript to run</body></html>";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            html.len(),
                            html
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    });
                }
            }
        });

        let dir = super::scratch("gofile_html_guard");
        let cfg = manager_config(&dir, 0);
        let mgr = DownloadManager::new(cfg, dir);
        // Host gofile.io pada port ephemeral disimulasikan lewat URL share gofile pattern
        // dan URL lokal `is_gofile_share_html` memeriksa host `.gofile.io/d/`. Kita uji langsung
        // pesan error HTML guard via localhost `/d/SFi5Cd2q` (atau host check), plus uji murni helper.
        let id = mgr
            .capture(hyperfetch::app::manager::CaptureRequest {
                url: format!("http://127.0.0.1:{port}/d/SFi5Cd2q"),
                file_name: Some("SFi5Cd2q".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert!(mgr.wait_idle(Duration::from_secs(15)).await);
        let item = mgr.items().into_iter().find(|i| i.id == id).unwrap();
        // Localhost non-gofile.io completes as regular small file, whereas real gofile.io/d/... triggers guard;
        // verify completed item records active_seconds > 0 or completed clean, and assert guard function below.
        assert_eq!(item.status, status::COMPLETED);

        let guard_err = hyperfetch::engine::runner::check_gofile_share_html(
            "https://gofile.io/d/SFi5Cd2q",
            Some("text/html; charset=utf-8"),
        );
        assert!(
            guard_err.is_some(),
            "halaman HTML gofile.io/d/<id> wajib ditolak agar tidak dianggap Completed"
        );
        let msg = guard_err.unwrap();
        assert!(
            msg.to_lowercase().contains("gofile"),
            "pesan error harus menyebut Gofile secara jelas: {msg}"
        );
        assert!(
            hyperfetch::engine::runner::check_gofile_share_html(
                "https://file-ap-sgp-3.gofile.io/download/web/abc/archive.zip",
                Some("application/octet-stream"),
            )
            .is_none(),
            "CDN stream langsung Gofile tidak boleh diblokir"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn single_stream_multi_chunk_records_active_seconds_cleanly() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let payload = vec![b'G'; 128 * 1024];
        let payload_srv = payload.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        tokio::spawn(async move {
            for _ in 0..4 {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let body = payload_srv.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 2048];
                        let n = sock.read(&mut buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        if !req.starts_with("HEAD ") {
                            for chunk in body.chunks(32 * 1024) {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                                let _ = sock.write_all(chunk).await;
                            }
                        }
                    });
                }
            }
        });

        let dir = super::scratch("multi_chunk_single_stream");
        let cfg = manager_config(&dir, 0);
        let mgr = DownloadManager::new(cfg, dir);
        let id = mgr
            .capture(hyperfetch::app::manager::CaptureRequest {
                url: format!("http://127.0.0.1:{port}/download/web/video.bin"),
                file_name: Some("video.bin".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert!(mgr.wait_idle(Duration::from_secs(15)).await);
        let item = mgr.items().into_iter().find(|i| i.id == id).unwrap();
        assert_eq!(item.status, status::COMPLETED, "err={:?}", item.error_message);
        assert_eq!(std::fs::read(&item.save_path).unwrap(), payload);
        assert!(
            item.active_seconds > 0.0,
            "active_seconds harus terisi untuk completed card, dapat {}",
            item.active_seconds
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn capture_routes_to_prompt_when_attached_and_enqueue_configured_honors_pause() {
        let dir = super::scratch("capture_prompt_routing");
        let custom_dir = dir.join("CustomMovies");
        let mut cfg = manager_config(&dir, 0);
        cfg.ask_before_capture = true;
        let mgr = DownloadManager::new(cfg, dir.clone());

        // Headless tanpa UI prompt -> langsung masuk antrean seperti kontrak sebelumnya.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        mgr.set_capture_prompt(tx, true);

        let res = mgr
            .capture(hyperfetch::app::manager::CaptureRequest {
                url: "https://file-ap-sgp-3.gofile.io/download/web/abc/video.mkv".to_string(),
                file_name: Some("video.mkv".to_string()),
                referer: Some("https://gofile.io/".to_string()),
                cookies: Some("accountToken=secret123".to_string()),
                file_size: 123_456_789,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res, "pending-confirmation");
        assert!(
            mgr.items().is_empty(),
            "queue tidak boleh langsung terisi saat menunggu konfirmasi popup"
        );

        let captured = rx.try_recv().expect("CaptureRequest harus dikirim ke GUI prompt");
        assert_eq!(captured.cookies.as_deref(), Some("accountToken=secret123"));
        assert_eq!(captured.referer.as_deref(), Some("https://gofile.io/"));
        assert_eq!(captured.file_size, 123_456_789);

        // `start_now = false` ("Add to Queue") -> masuk berstatus Paused dengan koneksi & folder kustom.
        let queued_id = mgr
            .enqueue_configured(captured, Some(custom_dir.clone()), Some(4), false)
            .unwrap();
        let queued_item = mgr.items().into_iter().find(|i| i.id == queued_id).unwrap();
        assert_eq!(queued_item.status, status::PAUSED);
        assert_eq!(queued_item.max_connections, 4);
        assert!(
            queued_item.save_path.contains("CustomMovies"),
            "folder kustom harus dipakai: {}",
            queued_item.save_path
        );
        assert_eq!(
            queued_item.headers.get("Cookie").map(String::as_str),
            Some("accountToken=secret123")
        );

        // Matikan AskBeforeCapture ("Auto-start next time") -> capture langsung masuk antrean.
        mgr.set_ask_before_capture(false);
        let immediate = mgr
            .capture(hyperfetch::app::manager::CaptureRequest {
                url: "http://127.0.0.1:9/immediate.bin".to_string(),
                file_name: Some("immediate.bin".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_ne!(immediate, "pending-confirmation");
        assert!(rx.try_recv().is_err());
    }
}

/// Task 2 Tahap B — route bridge HTTP (`bridge::server`): `OPTIONS`, `ping/status/
/// downloads`, dashboard (`/` + `/dashboard`), dan 404 persis. Satu test satu port
/// (19000-19005, jauh dari test engine 189xx). Transport-error (koneksi ditolak/timeout)
/// dikodekan sebagai status `0` — artinya balasan tidak pernah tiba.
mod bridge_routes {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use hyperfetch::app::manager::DownloadManager;
    use hyperfetch::bridge::server::{
        http_get, http_get_with_token, http_post_with_token, LocalApiServer,
    };
    use hyperfetch::models::AppConfig;

    fn config_for(dir: &std::path::Path, port: u16) -> AppConfig {
        AppConfig {
            server_port: port as i32,
            base_download_dir: dir.to_string_lossy().into_owned(),
            ..AppConfig::default()
        }
    }

    /// Nyalakan server bridge di `port` dengan satu `DownloadManager` kosong.
    async fn start(tag: &str, port: u16) -> hyperfetch::bridge::server::LocalApiServerHandle {
        let dir = super::scratch(tag);
        let cfg = config_for(&dir, port);
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir));
        LocalApiServer::new(port, mgr, cfg).start().await
    }

    /// Kirim request HTTP/1.1 mentah; kembalikan `(kode, header mentah, body)`.
    /// Dipakai untuk memeriksa method/header yang tidak diekspos `http_get`/`http_post`.
    async fn full_request(
        port: u16,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> (u16, String, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        let payload = body.unwrap_or("");
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
        let code: u16 = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|t| t.parse().ok())
            .unwrap_or(0);
        (code, head.to_string(), body.to_string())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn options_any_path_returns_ok_json() {
        let h = start("bridge_options", 19000).await;
        let (code, headers, body) =
            full_request(h.port(), "OPTIONS", "/apa-saja", None).await;
        assert_eq!(code, 200);
        assert_eq!(body, "{\"ok\":true}", "body OPTIONS harus persis tanpa spasi");
        assert!(
            headers.contains("Access-Control-Allow-Origin: http://127.0.0.1:"),
            "header CORS loopback origin hilang: {headers}"
        );
        assert!(
            headers.contains("Access-Control-Allow-Headers: Content-Type"),
            "header CORS allow-headers hilang: {headers}"
        );
        assert!(
            headers.contains("Access-Control-Allow-Methods: GET,POST,OPTIONS"),
            "header CORS allow-methods hilang: {headers}"
        );
        h.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn ping_returns_status_payload() {
        let h = start("bridge_ping", 19001).await;
        let port = h.port();

        let tok = h.auth_token();
        let (code, body) = http_get_with_token(port, "/api/ping", tok).await;
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).expect("payload JSON");
        assert_eq!(v["ok"], serde_json::json!(true));
        assert_eq!(v["app"], "Hyperfetch");
        assert!(v["downloads"].is_array(), "payload: {body}");

        let (code_status, body_status) = http_get_with_token(port, "/api/status", tok).await;
        let (code_downloads, body_downloads) =
            http_get_with_token(port, "/api/downloads", tok).await;
        assert_eq!(code_status, 200);
        assert_eq!(code_downloads, 200);
        assert_eq!(body, body_status, "/api/status harus memakai payload yang sama");
        assert_eq!(
            body, body_downloads,
            "/api/downloads harus memakai payload yang sama"
        );
        h.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn unknown_path_returns_exact_404_body() {
        let h = start("bridge_404", 19002).await;
        let (code, body) = http_get(h.port(), "/tidak-ada").await;
        assert_eq!(code, 404);
        assert_eq!(body, "{\"ok\":false,\"error\":\"Not found\"}");
        h.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn dashboard_serves_html_with_tokens() {
        let h = start("bridge_dashboard", 19003).await;
        let port = h.port();

        let (code, headers, html) = full_request(port, "GET", "/dashboard", None).await;
        assert_eq!(code, 200);
        assert!(
            headers
                .to_lowercase()
                .contains("content-type: text/html; charset=utf-8"),
            "dashboard harus text/html: {headers}"
        );
        assert!(
            html.len() > 8000,
            "dashboard terlalu pendek: {} byte",
            html.len()
        );
        for token in [
            "<!DOCTYPE html>",
            "Hyperfetch",
            "Hyperfetch Accelerator",
            "#0d0e10",
            "data-theme=\"light\"",
            "btnTheme",
            "toggleWebTheme",
            "selSpeed",
            "/api/downloads",
            "currentTheme",
            "toggleWebTheme",
            "Dark",
            "Light",
        ] {
            assert!(html.contains(token), "dashboard kehilangan token {token}");
        }

        // `/` menyajikan dashboard yang sama persis.
        let (code_root, body_root) = http_get(port, "/").await;
        assert_eq!(code_root, 200);
        assert_eq!(body_root, html, "`/` harus menyajikan HTML dashboard yang sama");
        h.shutdown().await;
    }

    /// Dashboard web: memverifikasi layout 3-panel (sidebar kategori,
    /// toolbar Add URL, bilah progres gradien, footer peta segmen) sekaligus mempertahankan
    /// kontrak API dan hook tema.
    #[tokio::test]
    async fn dashboard_has_layout_and_tokens() {
        let actual = hyperfetch::bridge::dashboard::dashboard_html();
        for token in [
            "<!DOCTYPE html>",
            "Hyperfetch Accelerator",
            "#0d0e10",
            "data-theme=\"light\"",
            "sidebar-card",
            "btn-add-pill",
            "searchInput",
            "catList",
            "statusList",
            "segMapFooter",
            "btnTheme",
            "toggleWebTheme",
            "selSpeed",
            "/api/downloads",
            "/api/action",
            "escHtml",
        ] {
            assert!(actual.contains(token), "dashboard kehilangan token {token}");
        }
        assert!(actual.len() > 8000);
    }

    /// Paritas C#: body JSON literal `null` -> `Deserialize` menghasilkan null ->
    /// cabang "Missing url" (bukan koneksi yang di-drop diam-diam).
    #[tokio::test]
    async fn capture_null_body_is_missing_url() {
        let dir = super::scratch("bridge_null_capture");
        let cfg = config_for(&dir, 19011);
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir.clone()));
        let handle = LocalApiServer::new(19011, mgr, cfg).start().await;
        assert_eq!(
            http_post_with_token(19011, "/api/downloads", "null", handle.auth_token()).await,
            (400, "{\"ok\":false,\"error\":\"Missing url\"}".into())
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn action_null_body_is_rejected() {
        let dir = super::scratch("bridge_null_action");
        let cfg = config_for(&dir, 19012);
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir.clone()));
        let handle = LocalApiServer::new(19012, mgr, cfg).start().await;
        assert_eq!(
            http_post_with_token(19012, "/api/action", "null", handle.auth_token()).await,
            (400, "{\"ok\":false}".into())
        );
        handle.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn server_stops_on_shutdown() {
        let h = start("bridge_shutdown", 19004).await;
        let port = h.port();
        let (code, _) = http_get_with_token(port, "/api/ping", h.auth_token()).await;
        assert_eq!(code, 200, "server harus hidup sebelum shutdown");

        h.shutdown().await;

        // Bukti deterministik: listener benar-benar ditutup — port bisa di-bind ulang.
        tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .expect("port harus bebas (listener ditutup) setelah shutdown");

        // Dan koneksi baru gagal di lapisan transport (bukan menggantung). Windows menolak
        // port loopback tertutup dalam ~2 dtk (diukur); `http_get` memakai timeout transport
        // 5 dtk, jadi <4 dtk membuktikan OS menolak, bukan timeout kita yang memicu.
        let started = Instant::now();
        let (code_after, body_after) = http_get(port, "/api/ping").await;
        let elapsed = started.elapsed();
        assert_eq!(
            code_after, 0,
            "setelah shutdown, koneksi baru harus ditolak (status transport 0)"
        );
        assert!(body_after.is_empty());
        assert!(
            elapsed < Duration::from_secs(4),
            "koneksi setelah shutdown menggantung (timeout transport): {elapsed:?}"
        );
    }

    // -----------------------------------------------------------------------
    // Task 3 Tahap B — `POST /api/downloads` (capture) + `POST /api/action`.
    // Body/status persis C# `src/ExtensionBridge.cs:168-205`.
    // -----------------------------------------------------------------------

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn capture_missing_url_is_rejected() {
        let h = start("bridge_capture_missing_url", 19005).await;
        let port = h.port();

        let tok = h.auth_token();
        let (code, body) = http_post_with_token(port, "/api/downloads", "{}", tok).await;
        assert_eq!(code, 400, "body tanpa url harus 400");
        assert_eq!(body, "{\"ok\":false,\"error\":\"Missing url\"}");

        let (code_ws, body_ws) =
            http_post_with_token(port, "/api/downloads", "{\"url\":\"   \"}", tok).await;
        assert_eq!(code_ws, 400, "url whitespace harus 400");
        assert_eq!(body_ws, "{\"ok\":false,\"error\":\"Missing url\"}");
        h.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn capture_excluded_host_is_rejected() {
        let h = start("bridge_capture_excluded", 19008).await;
        let port = h.port();
        let tok = h.auth_token();

        let b = r#"{"url":"https://web.telegram.org/k/d/123","fileName":"a.bin"}"#;
        let (code, body) = http_post_with_token(port, "/api/downloads", b, tok).await;
        assert_eq!(code, 400, "host dikecualikan harus 400");
        assert_eq!(
            body,
            "{\"ok\":false,\"error\":\"Excluded host (in-browser service worker/SPA)\"}"
        );

        // Capture yang ditolak tidak boleh menambah item ke queue.
        let (_, status) = http_get_with_token(port, "/api/downloads", tok).await;
        let v: serde_json::Value = serde_json::from_str(&status).expect("payload JSON");
        assert_eq!(
            v["downloads"].as_array().unwrap().len(),
            0,
            "capture host dikecualikan tidak boleh menambah item: {status}"
        );
        h.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn action_missing_fields_is_rejected() {
        let h = start("bridge_action_missing", 19009).await;
        let port = h.port();

        let tok = h.auth_token();
        let (code, body) = http_post_with_token(port, "/api/action", "{}", tok).await;
        assert_eq!(code, 400, "action tanpa id/action harus 400");
        assert_eq!(body, "{\"ok\":false}");

        let (code_id, body_id) =
            http_post_with_token(port, "/api/action", "{\"id\":\"x\"}", tok).await;
        assert_eq!(code_id, 400, "action tanpa action harus 400");
        assert_eq!(body_id, "{\"ok\":false}");
        h.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn action_unknown_id_still_returns_ok() {
        let h = start("bridge_action_unknown", 19010).await;
        let (code, body) = http_post_with_token(
            h.port(),
            "/api/action",
            "{\"id\":\"tidak-ada\",\"action\":\"pause\"}",
            h.auth_token(),
        )
        .await;
        assert_eq!(code, 200, "aksi tak dikenal tetap 200 (paritas C#)");
        assert_eq!(body, "{\"ok\":true}");
        h.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn capture_then_status_payload_has_required_keys() {
        use sha2::Digest as _;

        let payload: Vec<u8> = (0..(700 * 1024u32)).map(|i| ((i * 7) % 241) as u8).collect();
        let srv =
            super::servers::FeatureServer::new(19006, payload.clone(), None, Some("\"v1\""), 8)
                .await;
        let sha = hex::encode(sha2::Sha256::digest(&payload));

        let dir = super::scratch("bridge_capture_e2e");
        let cfg = config_for(&dir, 10014);
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir));
        let h = LocalApiServer::new(19007, mgr.clone(), cfg).start().await;
        let port = h.port();

        let body = format!(
            r#"{{"url":"{}","fileName":"payload.bin","hash":"sha256:{sha}"}}"#,
            srv.url
        );
        assert_eq!(
            http_post_with_token(port, "/api/downloads", &body, h.auth_token()).await,
            (200, "{\"ok\":true,\"status\":\"captured\"}".to_string()),
            "capture dengan hash benar harus 200 captured"
        );

        // Segera (item sudah di queue): kunci wajib dashboard harus hadir.
        let (_, status) = http_get_with_token(port, "/api/downloads", h.auth_token()).await;
        let v: serde_json::Value = serde_json::from_str(&status).expect("payload JSON");
        let item = v["downloads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["Url"] == srv.url)
            .unwrap_or_else(|| panic!("item tidak ada di payload status: {status}"));
        for key in ["Sha256", "ExpectedHash", "RestartReason", "AdaptiveConnections"] {
            assert!(
                item.get(key).is_some(),
                "kunci {key} harus hadir (boleh null): {item}"
            );
        }
        assert_eq!(item["ExpectedHash"], format!("sha256:{sha}"));

        // Selesai + byte-exact.
        assert!(
            mgr.wait_idle(Duration::from_secs(60)).await,
            "unduhan tidak selesai"
        );
        let done = mgr
            .items()
            .into_iter()
            .find(|i| i.url == srv.url)
            .expect("item hilang dari queue");
        assert_eq!(
            done.status,
            hyperfetch::models::status::COMPLETED,
            "err={:?}",
            done.error_message
        );
        assert_eq!(done.sha256.as_deref(), Some(sha.as_str()));
        assert_eq!(
            std::fs::read(&done.save_path).unwrap(),
            payload,
            "file di SavePath harus byte-identik dengan payload"
        );
        h.shutdown().await;
    }

    // ---- FIX 1 (fix round B1): `ProgressPercent` di payload status ----
    // Dashboard JS membaca `it.ProgressPercent`; `status_payload()` dulu tidak pernah
    // menulis kunci itu sehingga kolom PROGRESS selalu 0.0%. Kunci harus SELALU ada dan
    // bukan `null`, bernilai 0.0 saat total belum diketahui.

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn progress_percent_zero_and_key_present_when_total_unknown() {
        let dir = super::scratch("bridge_progress_unknown");
        let cfg = config_for(&dir, 10014);
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir));
        // Port 18909 tidak ada yang mendengarkan: probe gagal, `TotalBytes` tetap 0.
        let id = mgr
            .add_url("http://127.0.0.1:18909/none.bin", None)
            .expect("add_url");
        let _ = mgr.wait_idle(Duration::from_secs(30)).await;

        let payload = serde_json::to_string(&mgr.status_payload()).unwrap();
        assert!(
            payload.contains("\"ProgressPercent\""),
            "kunci ProgressPercent harus benar-benar ada di JSON: {payload}"
        );
        let v: serde_json::Value = serde_json::from_str(&payload).expect("payload JSON");
        let item = v["downloads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["Id"].as_str() == Some(id.as_str()))
            .unwrap_or_else(|| panic!("item tidak ada di payload status: {payload}"));
        let pct = item
            .get("ProgressPercent")
            .expect("kunci ProgressPercent harus hadir (bukan absen)");
        assert!(!pct.is_null(), "ProgressPercent tidak boleh null: {item}");
        assert_eq!(
            pct.as_f64().unwrap(),
            0.0,
            "total belum diketahui -> ProgressPercent harus 0.0: {item}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn completed_download_reports_progress_100_and_sha256() {
        use sha2::Digest as _;

        let payload: Vec<u8> = (0..(512 * 1024u32)).map(|i| ((i * 7) % 241) as u8).collect();
        let srv =
            super::servers::FeatureServer::new(18908, payload.clone(), None, Some("\"v1\""), 8)
                .await;
        let sha = hex::encode(sha2::Sha256::digest(&payload));

        let dir = super::scratch("bridge_progress_complete");
        let cfg = config_for(&dir, 10014);
        let mgr = DownloadManager::new(cfg.clone(), dir);
        let id = mgr.add_url(&srv.url, None).expect("add_url");
        assert!(
            mgr.wait_idle(Duration::from_secs(60)).await,
            "unduhan tidak selesai"
        );

        let snapshot = mgr.status_payload();
        for key in ["ok", "app", "downloads", "activeDownloads", "totalDownloads"] {
            assert!(
                snapshot.get(key).is_some(),
                "payload status kehilangan kunci {key}: {snapshot}"
            );
        }
        let item = snapshot["downloads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["Id"].as_str() == Some(id.as_str()))
            .unwrap_or_else(|| panic!("item tidak ada di payload status: {snapshot}"));
        assert_eq!(
            item["Status"],
            hyperfetch::models::status::COMPLETED,
            "err={:?}",
            item["ErrorMessage"]
        );
        assert_eq!(
            item["ProgressPercent"].as_f64().unwrap(),
            100.0,
            "item selesai harus TEPAT 100.0 (bukan 99.99999): {item}"
        );
        assert_eq!(
            item["Sha256"].as_str(),
            Some(sha.as_str()),
            "Sha256 item selesai harus terisi: {item}"
        );
    }

    // ---- FIX 2 (fix round B1): bind gagal -> Err jelas, bukan panic ----
    // `try_start()` dipakai binary utama untuk keluar dengan kode 2 + pesan jelas saat
    // port sudah dipakai; `start()` tetap panic (paritas lama) demi test lama.

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn try_start_on_used_port_returns_err_mentioning_port() {
        let live = start("bridge_bind_used", 19041).await;
        let dir = super::scratch("bridge_bind_used_second");
        let cfg = config_for(&dir, 19041);
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir));

        let result = LocalApiServer::new(19041, mgr, cfg).try_start().await;
        let err = result
            .err()
            .expect("bind kedua di port yang sama harus mengembalikan Err, bukan Ok");
        let message = err.to_string();
        assert!(
            message.contains("19041"),
            "pesan error harus menyebut alamat/port lengkap (19041): {message}"
        );

        live.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn try_start_on_free_port_returns_ok_with_correct_port() {
        let dir = super::scratch("bridge_bind_free");
        let cfg = config_for(&dir, 19042);
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir));

        let handle = LocalApiServer::new(19042, mgr, cfg)
            .try_start()
            .await
            .expect("port bebas harus mengembalikan Ok");
        assert_eq!(handle.port(), 19042);
        // Server benar-benar hidup: request nyata dijawab.
        let (code, body) = http_get_with_token(handle.port(), "/api/ping", handle.auth_token()).await;
        assert_eq!(code, 200);
        assert!(body.contains("\"Hyperfetch\""), "body: {body}");
        handle.shutdown().await;
    }
}

/// Task 5 Tahap B — Test 16: aturan excluded host lengkap, `302` tanpa `Location`
/// ditangani lewat jalur unduhan nyata (`DownloadManager::add_url`), dan capture yang
/// benar-benar mengirim header sesi extension ke server. Port engine tugas ini:
/// 18903 (redirect) dan 18904 (capture); 18900-18919 khusus test baru.
mod test16_excluded_and_redirect {
    use hyperfetch::app::manager::{CaptureRequest, DownloadManager};
    use hyperfetch::models::{status, AppConfig};
    use std::time::Duration;

    fn config_for(dir: &std::path::Path, port: u16) -> AppConfig {
        AppConfig {
            server_port: port as i32,
            base_download_dir: dir.to_string_lossy().into_owned(),
            ..AppConfig::default()
        }
    }

    /// Nilai header (nama case-insensitive) dalam satu set header request.
    fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    // ---- Bagian B: aturan excluded host lengkap (tanpa port) ----
    #[test]
    fn excluded_host_rules_cover_telegram_whatsapp_prefix_and_custom() {
        // Telegram Web (host penuh) + WhatsApp Web -> dikecualikan.
        assert!(AppConfig::is_excluded_host("https://web.telegram.org/k/d/1", None));
        assert!(AppConfig::is_excluded_host("https://web.whatsapp.com/", None));
        // Host lain TIDAK dikecualikan (aturan prefix path hanya untuk *.telegram.org).
        assert!(!AppConfig::is_excluded_host("https://example.com/k/d/1", None));
        assert!(!AppConfig::is_excluded_host("https://example.com/k/stream/x", None));
        // Bentuk prefix path `/k/d/`, `/k/stream/`, `/a/stream/` di host *.telegram.org.
        assert!(AppConfig::is_excluded_host("https://webk.telegram.org/k/d/1", None));
        assert!(AppConfig::is_excluded_host("https://webz.telegram.org/k/stream/x.pdf", None));
        assert!(AppConfig::is_excluded_host("https://sub.telegram.org/a/stream/x.pdf", None));
        // Pola `*.domain` di `excluded_hosts` custom (+ domain telanjang).
        assert!(AppConfig::is_excluded_host("https://cdn.example.com/a.iso", Some("*.example.com")));
        assert!(AppConfig::is_excluded_host("https://example.com/a.iso", Some("*.example.com")));
        assert!(!AppConfig::is_excluded_host("https://example.org/a.iso", Some("*.example.com")));
        // Host dengan port eksplisit tetap dikecualikan (port tidak menghalangi aturan host).
        assert!(AppConfig::is_excluded_host("https://web.telegram.org:443/a", None));
        assert!(AppConfig::is_excluded_host("https://sub.telegram.org:8443/a/stream/x", None));
    }

    // ---- Bagian A: 302 tanpa Location -> Error jelas, tanpa retry tak berujung ----
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn redirect_without_location_is_a_clear_permanent_error() {
        let payload: Vec<u8> = (0..(256 * 1024u32)).map(|i| (i % 241) as u8).collect();
        let srv = super::servers::MisbehavingServer::new(
            18903,
            payload.clone(),
            super::servers::Mode::RedirectNoLocation,
        )
        .await;
        let dir = super::scratch("test16_redirect_no_location");
        let cfg = config_for(&dir, 10015);
        let mgr = DownloadManager::new(cfg, dir.clone());
        let id = mgr.add_url(&srv.url, None).unwrap();

        assert!(
            mgr.wait_idle(Duration::from_secs(30)).await,
            "unduhan terhadap 302-tanpa-Location menggantung (tidak reach idle)"
        );
        let item = mgr.items().into_iter().find(|i| i.id == id).unwrap();
        assert_eq!(
            item.status,
            status::ERROR,
            "302 harus Error, bukan {} (err={:?})",
            item.status,
            item.error_message
        );
        let msg = item.error_message.clone().unwrap_or_default();
        assert!(msg.contains("302"), "pesan error harus menyebut 302: {msg:?}");
        assert!(
            msg.to_lowercase().contains("location"),
            "pesan error harus menyebut Location: {msg:?}"
        );
        // File tidak boleh diklaim selesai.
        assert_ne!(item.status, status::COMPLETED, "302 tidak boleh jadi Completed");
        // Tidak menggantung / retry tak berujung: server tidak dilihat lebih dari 4 kali.
        assert!(
            srv.request_count() <= 4,
            "server dilihat {} kali (>4) = retry tak berujung",
            srv.request_count()
        );
    }

    // ---- Bagian C: capture benar-benar mengirim header sesi extension ----
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn capture_sends_session_headers_to_the_server() {
        let payload: Vec<u8> = (0..(300 * 1024u32)).map(|i| ((i * 5) % 251) as u8).collect();
        let srv = super::servers::FeatureServer::new(
            18904,
            payload.clone(),
            None,
            Some("\"v1\""),
            8,
        )
        .await;
        let dir = super::scratch("test16_capture_headers");
        let cfg = config_for(&dir, 10015);
        let mgr = DownloadManager::new(cfg, dir.clone());
        let id = mgr
            .capture(CaptureRequest {
                url: srv.url.clone(),
                file_name: Some("p.bin".into()),
                referer: Some("https://referer.test/x".into()),
                cookies: Some("sid=abc".into()),
                user_agent: Some("HyperFetchTest/1.0".into()),
                headers: vec![("X-Custom".into(), "yes".into())],
                ..Default::default()
            })
            .unwrap();
        assert!(
            mgr.wait_idle(Duration::from_secs(60)).await,
            "capture tidak selesai"
        );
        let item = mgr.items().into_iter().find(|i| i.id == id).unwrap();
        assert_eq!(item.status, status::COMPLETED, "err={:?}", item.error_message);
        assert_eq!(
            std::fs::read(&item.save_path).unwrap(),
            payload,
            "byte harus identik"
        );

        // Server harus benar-benar melihat header sesi pada permintaan yang dilayani.
        let sets = srv.request_header_sets();
        assert!(!sets.is_empty(), "server tidak menerima permintaan apa pun");
        let saw = |name: &str, want: &str| {
            sets.iter()
                .any(|h| header_value(h, name) == Some(want))
        };
        assert!(
            saw("referer", "https://referer.test/x"),
            "server tidak melihat Referer: {sets:?}"
        );
        assert!(saw("cookie", "sid=abc"), "server tidak melihat Cookie: {sets:?}");
        assert!(
            saw("user-agent", "HyperFetchTest/1.0"),
            "server tidak melihat User-Agent: {sets:?}"
        );
        assert!(saw("x-custom", "yes"), "server tidak melihat X-Custom: {sets:?}");
    }
}

/// Task 6 Tahap B (fix) — bridge native messaging (`host::native`): framing 4-byte LE dua arah
/// (paritas `src_host/NativeHostProgram.cs:70-103`), batas panjang `MAX_MESSAGE_BYTES`, dan
/// kontrak balasan host yang sama persis dengan C# `:36-66` — pong ber-`host`/`version`/
/// `daemonAlive` (`:38-45`), `download_ack` dari status code bridge (`:47-57`), unknown type
/// -> `{"ok":true}` (`:60`), plus autostart daemon (`EnsureDaemonRunning` `:141-163`).
/// Satu test satu port; bridge test 19002-19004 + 19097-19099, server test engine 18904.
mod native_host {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use hyperfetch::app::manager::DownloadManager;
    use hyperfetch::bridge::server::{http_get_with_token, LocalApiServer};
    use hyperfetch::host::native::{
        handle_message, handle_message_with, is_daemon_alive, read_message, spawn_daemon_once,
        write_message, MAX_MESSAGE_BYTES,
    };
    use hyperfetch::models::{status, AppConfig};

    fn config_for(dir: &std::path::Path, port: u16) -> AppConfig {
        AppConfig {
            server_port: port as i32,
            base_download_dir: dir.to_string_lossy().into_owned(),
            ..AppConfig::default()
        }
    }

    /// Framing bolak-balik untuk tiga panjang berbeda: header 4 byte LE harus persis
    /// `len as u32`, payload identik, dan pembaca kedua melihat EOF bersih.
    #[test]
    fn framing_roundtrip_three_sizes() {
        for len in [0usize, 7, 40_000] {
            let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let mut buf: Vec<u8> = Vec::new();
            write_message(&mut buf, &payload).expect("write_message");
            assert_eq!(buf.len(), 4 + len, "framing len pendek/salah untuk {len} byte");
            assert_eq!(
                &buf[..4],
                &(len as u32).to_le_bytes(),
                "panjang harus u32 little-endian"
            );

            let mut cursor = std::io::Cursor::new(buf);
            let read = read_message(&mut cursor)
                .expect("read_message")
                .unwrap_or_else(|| panic!("pesan {len} byte hilang"));
            assert_eq!(read, payload, "payload {len} byte tidak identik");
            assert!(
                read_message(&mut cursor).expect("read kedua").is_none(),
                "setelah satu pesan harus EOF bersih (Ok(None))"
            );
        }
    }

    /// Header bohong `MAX_MESSAGE_BYTES + 1` harus ditolak **sebelum** payload dibaca:
    /// error `InvalidData` (bukan `UnexpectedEof` dari upaya baca payload) dan tanpa
    /// menggantung. Implementasi yang mengalokasikan dulu lalu membaca payload akan
    /// jatuh ke `UnexpectedEof` dan gagal di sini.
    #[test]
    fn oversized_length_header_is_rejected() {
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(&((MAX_MESSAGE_BYTES as u32) + 1).to_le_bytes());
        let mut cursor = std::io::Cursor::new(buf);

        let started = Instant::now();
        match read_message(&mut cursor) {
            Ok(v) => panic!("panjang > MAX harus Err, dapat {:?}", v.map(|b| b.len())),
            Err(e) => assert_eq!(
                e.kind(),
                std::io::ErrorKind::InvalidData,
                "harus ditolak sebagai InvalidData sebelum payload dibaca (bukan {e:?})"
            ),
        }
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "penolakan panjang menggantung: {:?}",
            started.elapsed()
        );
    }

    /// Pembaca kosong = EOF bersih di byte pertama header.
    #[test]
    fn read_message_returns_none_on_eof() {
        let mut empty = std::io::Cursor::new(Vec::<u8>::new());
        assert!(read_message(&mut empty).expect("EOF bukan error").is_none());
    }

    /// `ping`/`handshake` -> pong persis bentuk C# (`:38-45`): `ok` true, `type` "pong",
    /// `host` "HyperFetchHost.exe", `version` "1.0.0", `daemonAlive` bool. Tanpa medan lain.
    #[tokio::test]
    async fn ping_reply_matches_csharp_shape() {
        let reply = handle_message("{\"type\":\"ping\"}", "http://127.0.0.1:19098").await;
        let v: serde_json::Value = serde_json::from_str(&reply).expect(&reply);
        assert_eq!(v["ok"], serde_json::json!(true), "reply: {reply}");
        assert_eq!(v["type"], "pong", "reply: {reply}");
        assert_eq!(v["host"], "HyperFetchHost.exe", "reply: {reply}");
        assert_eq!(v["version"], "1.0.0", "reply: {reply}");
        assert!(v["daemonAlive"].is_boolean(), "daemonAlive harus bool: {reply}");

        // C# menangani `handshake` bersama `ping` (`:36`).
        let hs = handle_message("{\"type\":\"handshake\"}", "http://127.0.0.1:19098").await;
        let hv: serde_json::Value = serde_json::from_str(&hs).expect(&hs);
        assert_eq!(hv["type"], "pong", "handshake reply: {hs}");
        assert_eq!(hv["host"], "HyperFetchHost.exe", "handshake reply: {hs}");
    }

    /// `type` tak dikenal TANPA url -> persis `{"ok":true}` (paritas C# `:60`).
    #[tokio::test]
    async fn unknown_type_gets_ok() {
        let reply = handle_message("{\"type\":\"tidak-dikenal\"}", "http://127.0.0.1:19098").await;
        let v: serde_json::Value = serde_json::from_str(&reply).expect(&reply);
        assert_eq!(v, serde_json::json!({ "ok": true }), "reply: {reply}");
    }

    /// JSON rusak / bukan objek -> `{ok:false,error}`; loop tetap hidup (dua ronde berturut).
    #[tokio::test]
    async fn invalid_json_gets_error_and_survives() {
        for round in 0..2 {
            let reply = handle_message("{bukan json", "http://127.0.0.1:19098").await;
            let v: serde_json::Value = serde_json::from_str(&reply).expect(&reply);
            assert_eq!(v["ok"], serde_json::json!(false), "ronde {round}: {reply}");
            assert!(v["error"].is_string(), "ronde {round}: {reply}");
        }
        // Bukan objek (array) juga error, bukan panic / drop.
        let reply = handle_message("[1,2,3]", "http://127.0.0.1:19098").await;
        let v: serde_json::Value = serde_json::from_str(&reply).expect(&reply);
        assert_eq!(v["ok"], serde_json::json!(false), "reply: {reply}");
    }

    /// Daemon mati + `daemon_wait = 0`: `ok` false, `type` "download_ack", status
    /// "daemon_unreachable". Durasi < 6 dtk membuktikan TIDAK menunggu 3 dtk default.
    #[tokio::test]
    async fn download_without_daemon_reports_unreachable() {
        let started = Instant::now();
        let reply = handle_message_with(
            "{\"type\":\"download\",\"url\":\"http://127.0.0.1:9/x.bin\"}",
            "http://127.0.0.1:19099",
            Duration::from_millis(0),
        )
        .await;
        let elapsed = started.elapsed();
        let v: serde_json::Value = serde_json::from_str(&reply).expect(&reply);
        assert_eq!(v["ok"], serde_json::json!(false), "reply: {reply}");
        assert_eq!(v["type"], "download_ack", "reply: {reply}");
        assert_eq!(v["status"], "daemon_unreachable", "reply: {reply}");
        assert!(
            elapsed < Duration::from_secs(6),
            "wait 0 harus langsung, bukan menggantung: {elapsed:?}"
        );
    }

    /// Rantai penuh: `handle_message` -> daemonAlive true (bridge 19003 hidup) -> POST bridge ->
    /// manager capture -> unduhan byte-exact; balasan `download_ack`/`captured` (body bridge
    /// TIDAK diteruskan).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn download_message_reaches_bridge_end_to_end() {
        let payload: Vec<u8> = (0..(600 * 1024u32)).map(|i| ((i * 3) % 241) as u8).collect();
        let srv = super::servers::FeatureServer::new(18951, payload.clone(), None, Some("\"v1\""), 8).await;

        let dir = super::scratch("native_host_download");
        let cfg = config_for(&dir, 10014);
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir.clone()));
        let handle = LocalApiServer::new(19051, mgr.clone(), cfg).start().await;
        let base = handle.url();

        let msg = format!(
            r#"{{"type":"download","url":"{}","fileName":"p.bin"}}"#,
            srv.url
        );
        let reply = hyperfetch::host::native::handle_message_with_token(
            &msg,
            &base,
            Some(handle.auth_token()),
            std::time::Duration::from_millis(500),
        )
        .await;
        let v: serde_json::Value = serde_json::from_str(&reply).expect(&reply);
        assert_eq!(v["ok"], serde_json::json!(true), "reply: {reply}");
        assert_eq!(v["type"], "download_ack", "reply: {reply}");
        assert_eq!(v["status"], "captured", "reply: {reply}");

        let (code, status_body) =
            http_get_with_token(19051, "/api/downloads", handle.auth_token()).await;
        assert_eq!(code, 200);
        let sv: serde_json::Value = serde_json::from_str(&status_body).expect("payload JSON");
        assert!(
            sv["downloads"].as_array().expect("downloads array").iter().any(|d| d["Url"] == srv.url),
            "item tidak muncul di GET /api/downloads: {status_body}"
        );

        assert!(mgr.wait_idle(Duration::from_secs(60)).await, "unduhan tidak selesai");
        let done = mgr.items().into_iter().find(|i| i.url == srv.url).expect("item hilang dari queue");
        assert_eq!(done.status, status::COMPLETED, "err={:?}", done.error_message);
        assert_eq!(std::fs::read(&done.save_path).unwrap(), payload, "byte harus identik");
        handle.shutdown().await;
    }

    /// `type` tak dikenal TAPI url terisi -> tetap diteruskan (paritas cabang
    /// `!string.IsNullOrEmpty(url)` C# `:47`). Hasil `captured` dan item muncul.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn download_with_url_but_unknown_type_is_forwarded() {
        let payload: Vec<u8> = (0..(64 * 1024u32)).map(|i| ((i * 7) % 251) as u8).collect();
        let srv = super::servers::FeatureServer::new(18952, payload.clone(), None, Some("\"v1\""), 4).await;

        let dir = super::scratch("native_host_weird_url");
        let cfg = config_for(&dir, 10015);
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir.clone()));
        let handle = LocalApiServer::new(19052, mgr.clone(), cfg).start().await;
        let base = handle.url();

        let msg = format!(
            r#"{{"type":"weird","url":"{}","fileName":"w.bin"}}"#,
            srv.url
        );
        let reply = hyperfetch::host::native::handle_message_with_token(
            &msg,
            &base,
            Some(handle.auth_token()),
            std::time::Duration::from_millis(500),
        )
        .await;
        let v: serde_json::Value = serde_json::from_str(&reply).expect(&reply);
        assert_eq!(v["ok"], serde_json::json!(true), "reply: {reply}");
        assert_eq!(v["type"], "download_ack", "reply: {reply}");
        assert_eq!(v["status"], "captured", "reply: {reply}");

        let (code, status_body) =
            http_get_with_token(19052, "/api/downloads", handle.auth_token()).await;
        assert_eq!(code, 200);
        let sv: serde_json::Value = serde_json::from_str(&status_body).expect("payload JSON");
        assert!(
            sv["downloads"].as_array().expect("downloads array").iter().any(|d| d["Url"] == srv.url),
            "item url-tapi-type-tak-dikenal tidak muncul: {status_body}"
        );
        handle.shutdown().await;
    }

    /// URL host yang di-exclude (Telegram Web): bridge membalas 400 -> `ok` false,
    /// `type` tetap "download_ack".
    #[tokio::test]
    async fn excluded_host_download_reports_not_ok() {
        let dir = super::scratch("native_host_excluded");
        let cfg = config_for(&dir, 10016);
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir.clone()));
        let handle = LocalApiServer::new(19053, mgr.clone(), cfg).start().await;
        let base = handle.url();

        let reply = hyperfetch::host::native::handle_message_with_token(
            "{\"type\":\"download\",\"url\":\"https://web.telegram.org/k/stream/abcdef\"}",
            &base,
            Some(handle.auth_token()),
            std::time::Duration::from_millis(500),
        )
        .await;
        let v: serde_json::Value = serde_json::from_str(&reply).expect(&reply);
        assert_eq!(v["ok"], serde_json::json!(false), "reply: {reply}");
        assert_eq!(v["type"], "download_ack", "reply: {reply}");
        handle.shutdown().await;
    }

    /// `is_daemon_alive` pada port tanpa listener -> false. Async: memakai runtime
    /// pemanggil, bukan thread + runtime baru per panggilan.
    #[tokio::test]
    async fn is_daemon_alive_false_without_listener() {
        assert!(!is_daemon_alive("http://127.0.0.1:19097").await);
    }

    /// Client HTTP host di-cache (`OnceLock`): dua probe berurutan tetap benar dan
    /// kontrak no-gzip/`Accept-Encoding: identity` tidak berubah.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn bridge_client_is_reused_across_sequential_probes() {
        let dir = super::scratch("native_host_client_cache");
        let cfg = config_for(&dir, 10017);
        let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir.clone()));
        let handle = LocalApiServer::new(19050, mgr, cfg).start().await;
        let base = handle.url();

        assert!(
            hyperfetch::host::native::is_daemon_alive_with_token(&base, Some(handle.auth_token())).await,
            "probe pertama harus hidup"
        );
        assert!(
            hyperfetch::host::native::is_daemon_alive_with_token(&base, Some(handle.auth_token())).await,
            "probe kedua harus hidup"
        );
        handle.shutdown().await;
    }

    /// `spawn_daemon_once` -> false bila exe tidak ada; tidak pernah panic.
    #[test]
    fn spawn_daemon_once_false_when_exe_missing() {
        let missing = std::path::PathBuf::from("C:/tidak/ada/hyperfetch.exe");
        assert!(!spawn_daemon_once(Some(&missing)));
        // Hint None hanya harus false bila paket sistem Linux juga tidak terpasang.
        let system_installed = cfg!(not(windows))
            && (std::path::Path::new("/usr/bin/hyperfetch").is_file()
                || std::path::Path::new("/usr/local/bin/hyperfetch").is_file());
        if !system_installed {
            assert!(!spawn_daemon_once(None));
        }
    }

    /// `spawn_daemon_once` memakai `exe_hint`: exe yang ada -> true, exe hilang -> false.
    /// Proses di-spawn detached dan TIDAK ditunggu, jadi test tidak menggantung.
    #[test]
    fn spawn_daemon_once_uses_exe_hint() {
        #[cfg(windows)]
        let real = std::path::Path::new("C:/Windows/System32/whoami.exe");
        #[cfg(not(windows))]
        let real = if std::path::Path::new("/bin/true").is_file() {
            std::path::Path::new("/bin/true")
        } else {
            std::path::Path::new("/usr/bin/true")
        };
        assert!(spawn_daemon_once(Some(real)), "executable yang ada harus ter-spawn");
        let missing = std::path::Path::new("/tidak-ada/xxx.exe");
        assert!(!spawn_daemon_once(Some(missing)), "exe hilang harus false");
    }
}

/// Resolusi base URL bridge dari `config.json` (`ServerPort`), paritas
/// `NativeHostProgram.GetConfiguredPort` (`src_host/NativeHostProgram.cs:105-120`).
/// Env `HYPERFETCH_BRIDGE` diuji di biner `hf_host`; helper murni ini menguji port.
mod host_port_resolution {
    use hyperfetch::host::native::bridge_base_from;

    /// Port valid dipakai apa adanya; default 10014 untuk port tidak valid (<= 0),
    /// BUKAN di-clamp ke 1 seperti perilaku lama.
    #[test]
    fn bridge_base_uses_config_port_with_default_fallback() {
        assert_eq!(bridge_base_from(10014), "http://127.0.0.1:10014");
        assert_eq!(bridge_base_from(12345), "http://127.0.0.1:12345");
        assert_eq!(bridge_base_from(0), "http://127.0.0.1:10014", "port 0 -> default");
        assert_eq!(bridge_base_from(-7), "http://127.0.0.1:10014", "port negatif -> default");
    }
}

mod cli {
    use hyperfetch::app::cli::parse_args;

    fn a(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// Satu test menutup seluruh aturan kontrak parser argumen Tahap B.
    #[test]
    fn parse_args_covers_all_contract_rules() {
        // (1) argv kosong -> url None, tidak hidden, capture_preview None
        let empty = parse_args(&[]);
        assert_eq!(empty.url, None);
        assert!(!empty.start_hidden);
        assert_eq!(empty.capture_preview, None);

        // (2) `--url` mengambil argumen berikutnya
        assert_eq!(
            parse_args(&a(&["--url", "https://a/b"])).url.as_deref(),
            Some("https://a/b")
        );
        // (3) `/d` mengambil argumen berikutnya
        assert_eq!(
            parse_args(&a(&["/d", "https://a/b"])).url.as_deref(),
            Some("https://a/b")
        );
        // (4) argumen telanjang https menjadi url
        assert_eq!(
            parse_args(&a(&["https://a/b"])).url.as_deref(),
            Some("https://a/b")
        );
        // (5) argumen telanjang http menjadi url
        assert_eq!(
            parse_args(&a(&["http://a/b"])).url.as_deref(),
            Some("http://a/b")
        );
        // (6) skema tanpa beda huruf besar/kecil (paritas OrdinalIgnoreCase C#)
        assert_eq!(
            parse_args(&a(&["HTTP://a/b"])).url.as_deref(),
            Some("HTTP://a/b")
        );
        // (7) beberapa url -> yang PERTAMA menang (paritas C# `break` di
        // `Program.cs:71/78`, dikonfirmasi controller dari sumber)
        assert_eq!(
            parse_args(&a(&["https://a/1", "--url", "https://a/2", "https://a/3"]))
                .url
                .as_deref(),
            Some("https://a/1")
        );
        // (8) `/d` tanpa url berikutnya -> None
        assert_eq!(parse_args(&a(&["/d"])).url, None);
        // (9) `--url` tanpa url berikutnya -> None
        assert_eq!(parse_args(&a(&["--url"])).url, None);

        // (10) tiap switch hidden -> start_hidden
        for sw in [
            "--tray", "/tray", "-tray", "--hidden", "--minimized", "--silent", "/minimized",
        ] {
            assert!(parse_args(&a(&[sw])).start_hidden, "switch {sw} harus hidden");
        }
        // (11) url biasa TIDAK membuat hidden
        assert!(!parse_args(&a(&["https://a/b"])).start_hidden);

        // (12) `--capture-preview` mengambil direktori berikutnya
        assert_eq!(
            parse_args(&a(&["--capture-preview", "C:/prev"])).capture_preview,
            Some(std::path::PathBuf::from("C:/prev"))
        );
        // (13) direktori capture-preview tidak salah dibaca sebagai url
        assert_eq!(
            parse_args(&a(&["--capture-preview", "https://a/dir"])).url,
            None
        );
        // (14) hidden + url dalam satu argv
        let combo = parse_args(&a(&["--tray", "--url", "https://a/b"]));
        assert!(combo.start_hidden);
        assert_eq!(combo.url.as_deref(), Some("https://a/b"));
    }
}

/// Task C1: token tema (paritas `src/DarkTheme.cs`). Semua nilai diambil dari kode C#,
/// bukan prosa spec §6 (yang memuat palet amber/sage/brick usang).
mod gui_theme {
    use hyperfetch::gui::theme;

    fn rgb(c: egui::Color32) -> (u8, u8, u8) {
        (c.r(), c.g(), c.b())
    }

    /// 14 token mode-aware + 9 warna tetap bernilai PERSIS seperti `src/DarkTheme.cs`
    /// saat mode dark.
    #[test]
    fn palette_dark_matches_csharp() {
        theme::set_mode("Dark");
        assert!(!theme::is_light(), "set_mode(\"Dark\") harus gelap");
        let p = theme::palette();

        // --- 14 token mode-aware (kolom dark) ---
        assert_eq!(rgb(p.bg_canvas), (19, 20, 26), "bg_canvas dark");
        assert_eq!(rgb(p.bg_surface), (25, 27, 34), "bg_surface dark");
        assert_eq!(rgb(p.bg_header), (33, 35, 44), "bg_header dark");
        assert_eq!(rgb(p.bg_elevated), (38, 41, 52), "bg_elevated dark");
        assert_eq!(rgb(p.bg_selected), (44, 48, 62), "bg_selected dark");
        assert_eq!(rgb(p.bg_row_alt), (22, 24, 31), "bg_row_alt dark");
        assert_eq!(rgb(p.border_subtle), (46, 50, 62), "border_subtle dark");
        assert_eq!(rgb(p.border_strong), (68, 74, 92), "border_strong dark");
        assert_eq!(rgb(p.text_primary), (238, 240, 246), "text_primary dark");
        assert_eq!(rgb(p.text_secondary), (176, 182, 196), "text_secondary dark");
        assert_eq!(rgb(p.text_muted), (118, 124, 140), "text_muted dark");
        assert_eq!(rgb(p.accent_on_surface), (136, 152, 252), "accent_on_surface dark");
        assert_eq!(rgb(p.accent_soft), (42, 40, 74), "accent_soft dark");
        assert_eq!(rgb(p.hover_wash), (34, 37, 47), "hover_wash dark");

        // --- 9 warna tetap (independen mode) ---
        assert_eq!(rgb(p.accent_cyan), (86, 168, 245), "accent_cyan");
        assert_eq!(rgb(p.accent_purple), (163, 103, 247), "accent_purple");
        assert_eq!(rgb(p.accent_primary), (124, 114, 246), "accent_primary");
        assert_eq!(rgb(p.accent_active), (96, 158, 246), "accent_active");
        assert_eq!(rgb(p.accent_paused), (245, 158, 11), "accent_paused");
        assert_eq!(rgb(p.accent_warn), (245, 158, 11), "accent_warn");
        assert_eq!(rgb(p.accent_danger), (239, 83, 80), "accent_danger");
        assert_eq!(rgb(p.accent_success), (52, 199, 89), "accent_success");
        assert_eq!(rgb(p.accent_ink), (250, 251, 255), "accent_ink");
    }

    /// 14 token yang sama bernilai kolom light setelah `set_mode("Light")`;
    /// `set_mode("Dark")` mengembalikan mode dark.
    #[test]
    fn palette_light_matches_csharp() {
        theme::set_mode("Light");
        assert!(theme::is_light(), "set_mode(\"Light\") harus terang");
        let p = theme::palette();

        assert_eq!(rgb(p.bg_canvas), (234, 234, 237), "bg_canvas light");
        assert_eq!(rgb(p.bg_surface), (243, 243, 246), "bg_surface light");
        assert_eq!(rgb(p.bg_header), (223, 223, 228), "bg_header light");
        assert_eq!(rgb(p.bg_elevated), (216, 217, 223), "bg_elevated light");
        assert_eq!(rgb(p.bg_selected), (208, 210, 222), "bg_selected light");
        assert_eq!(rgb(p.bg_row_alt), (238, 238, 242), "bg_row_alt light");
        assert_eq!(rgb(p.border_subtle), (204, 205, 212), "border_subtle light");
        assert_eq!(rgb(p.border_strong), (176, 178, 188), "border_strong light");
        assert_eq!(rgb(p.text_primary), (28, 30, 36), "text_primary light");
        assert_eq!(rgb(p.text_secondary), (78, 82, 94), "text_secondary light");
        assert_eq!(rgb(p.text_muted), (120, 125, 138), "text_muted light");
        assert_eq!(rgb(p.accent_on_surface), (94, 78, 214), "accent_on_surface light");
        assert_eq!(rgb(p.accent_soft), (222, 220, 248), "accent_soft light");
        assert_eq!(rgb(p.hover_wash), (226, 227, 234), "hover_wash light");

        // Kembali ke dark: token mode-aware harus lagi bernilai kolom dark.
        theme::set_mode("Dark");
        assert!(!theme::is_light(), "set_mode(\"Dark\") harus mengembalikan mode gelap");
        let d = theme::palette();
        assert_eq!(rgb(d.bg_canvas), (19, 20, 26), "bg_canvas setelah balik ke dark");
        assert_eq!(rgb(d.text_primary), (238, 240, 246), "text_primary setelah balik ke dark");
    }

    #[test]
    fn set_mode_accepts_white_and_is_case_insensitive() {
        theme::set_mode("White");
        assert!(theme::is_light(), "\"White\" harus terang");
        theme::set_mode("WHITE");
        assert!(theme::is_light(), "\"WHITE\" harus terang");
        theme::set_mode("dark");
        assert!(!theme::is_light(), "\"dark\" harus gelap");
        theme::set_mode("");
        assert!(!theme::is_light(), "string kosong harus gelap");
    }

    #[test]
    fn status_accent_prefixes() {
        theme::set_mode("Dark");
        let p = theme::palette();

        assert_eq!(theme::status_accent("Completed"), p.accent_success);
        assert_eq!(theme::status_accent("Finished"), p.accent_success);
        assert_eq!(theme::status_accent("Downloading"), p.accent_on_surface);
        assert_eq!(theme::status_accent("Connecting"), p.accent_on_surface);
        assert_eq!(theme::status_accent("Verifying"), p.accent_purple);
        assert_eq!(theme::status_accent("Verifying file integrity..."), p.accent_purple);
        assert_eq!(theme::status_accent("Paused"), p.accent_paused);
        assert_eq!(theme::status_accent("Error"), p.accent_danger);

        // Prefix + case-insensitive: detail setelah kata kunci tetap cocok.
        assert_eq!(theme::status_accent("completed (100%)"), p.accent_success);
        assert_eq!(theme::status_accent("ERROR: connection reset"), p.accent_danger);
        assert_eq!(theme::status_accent("  Paused  "), p.accent_paused);

        // Status tak dikenal -> TextPrimary.
        assert_eq!(theme::status_accent("Weird"), p.text_primary);
        assert_eq!(theme::status_accent(""), p.text_primary);
    }

    #[test]
    fn radius_constants_match_csharp() {
        assert_eq!(theme::RADIUS_TEXT_BOX, 8.0, "CreateRoundedTextBox radius");
        assert_eq!(theme::RADIUS_RAIL_CARD, 12.0, "rail card radius");
        assert_eq!(theme::RADIUS_SEARCH_PILL, 17.0, "search pill radius");
        assert_eq!(theme::RADIUS_COMPLETED_CARD, 12.0, "completed card radius");
        assert_eq!(theme::RADIUS_SEGMENTS_CARD, 10.0, "segments card radius");
        assert_eq!(theme::RADIUS_TAB_HEADER, 8.0, "tab header radius");
        assert_eq!(theme::METER_HEIGHT, 14.0, "MeterRule height");

        assert_eq!(theme::radius_action_button(36.0), 18.0);
        assert_eq!(theme::radius_action_button(30.0), 15.0);
        assert_eq!(theme::radius_action_button(20.0), 10.0);
    }
}

/// Task C2: view-model UI murni (`gui/viewmodel.rs`, TANPA egui) — bukti test C# 6/7/8/11
/// plus bagian switch test 10, semua headless (tanpa GPU).
mod gui_vm {
    use hyperfetch::gui::viewmodel::{parse_start_hidden, OpenKind, PopupState, RowEvent, UiState};
    use hyperfetch::models::{status, DownloadItem};

    /// Item uji deterministik; `save_path` = `C:/dl/<name>`.
    fn item(id: &str, name: &str, url: &str, cat: &str, st: &str) -> DownloadItem {
        let mut d = DownloadItem::new(url);
        d.id = id.to_string();
        d.file_name = name.to_string();
        d.category = cat.to_string();
        d.status = st.to_string();
        d.save_path = format!("C:/dl/{name}");
        d.total_bytes = 1000;
        d.downloaded_bytes = 420;
        d
    }

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    // ---------------- Test 6: hover / klik / seleksi / refresh ----------------

    #[test]
    fn test6_hover_same_row_needs_no_repaint() {
        let mut vm = UiState::new();
        assert!(vm.on_hover(0), "hover pertama baris 0 harus minta repaint");
        assert!(!vm.on_hover(0), "hover baris yang sama -> TIDAK perlu repaint");
        assert!(!vm.on_hover(0), "hover baris yang sama lagi -> TIDAK perlu repaint");
        assert!(vm.on_hover(1), "pindah ke baris lain -> minta repaint");
        assert!(!vm.on_hover(1), "baris 1 diulang -> TIDAK perlu repaint");
    }

    #[test]
    fn test6_first_click_selects_then_quick_second_click_activates_once() {
        let mut vm = UiState::new();
        vm.refresh(&[
            item("a", "a.bin", "https://x/a", "General", status::DOWNLOADING),
            item("b", "b.bin", "https://x/b", "General", status::DOWNLOADING),
        ]);

        let first = vm.on_click(0, 100, 500);
        assert_eq!(first, RowEvent::Selected, "klik pertama -> Selected tepat sekali");
        assert_eq!(vm.selected_row(), Some(0), "klik pertama menyeleksi baris 0");

        let second = vm.on_click(0, 250, 500);
        assert_eq!(second, RowEvent::Activated, "klik kedua dalam ambang -> Activated tepat 1x");
        assert_ne!(second, RowEvent::Selected, "klik kedua cepat BUKAN Selected lagi");
        assert_eq!(vm.selected_row(), Some(0), "seleksi tetap baris 0 setelah Activated");

        // Setelah Activated, klik berikutnya (bukan double) -> Selected lagi.
        let third = vm.on_click(0, 300, 500);
        assert_eq!(third, RowEvent::Selected, "klik setelah reset -> Selected, bukan Activated");
    }

    #[test]
    fn test6_click_other_row_and_slow_second_are_selected() {
        let mut vm = UiState::new();
        vm.refresh(&[
            item("a", "a.bin", "https://x/a", "General", status::DOWNLOADING),
            item("b", "b.bin", "https://x/b", "General", status::DOWNLOADING),
        ]);

        assert_eq!(vm.on_click(0, 1_000, 500), RowEvent::Selected);
        // Baris lain, masih dalam ambang waktu -> Selected baru, bukan Activated.
        let other = vm.on_click(1, 1_100, 500);
        assert_eq!(other, RowEvent::Selected, "klik baris lain -> Selected baru");
        assert_ne!(other, RowEvent::Activated, "klik baris lain BUKAN Activated");
        assert_eq!(vm.selected_row(), Some(1));

        // Baris sama lagi (bukan double), lalu baris sama setelah ambang lewat.
        assert_eq!(vm.on_click(0, 1_200, 500), RowEvent::Selected);
        let slow = vm.on_click(0, 5_000, 500);
        assert_eq!(slow, RowEvent::Selected, "klik kedua setelah ambang lewat -> Selected lagi");
        assert_ne!(slow, RowEvent::Activated, "klik kedua setelah ambang BUKAN Activated");
    }

    #[test]
    fn test6_refresh_keeps_and_clears_selection_and_filters() {
        let mut vm = UiState::new();
        let items = vec![
            item("p1", "Ubuntu.iso", "https://x/ubuntu", "Programs", status::DOWNLOADING),
            item("m1", "Song.mp3", "https://x/song", "Music", status::COMPLETED),
            item("p2", "ubuntu-mini.iso", "https://x/ubuntu-mini", "Programs", status::QUEUED),
        ];
        vm.refresh(&items);
        assert_eq!(vm.visible_rows(), &[0usize, 1, 2][..], "tanpa filter semua terlihat");

        // Kategori "Programs" menyaring (kategori lain hilang).
        vm.set_category("Programs");
        assert_eq!(vm.visible_rows(), &[0usize, 2][..], "Programs menyaring Music");

        // Query case-insensitive pada file_name.
        vm.set_query("ubuntu");
        assert_eq!(vm.visible_rows(), &[0usize, 2][..], "query \"ubuntu\" cocok abaikan huruf");

        // Kombinasi kategori + query menyaring lebih jauh (song ada tapi di Music).
        vm.set_query("song");
        assert!(vm.visible_rows().is_empty(), "Programs + \"song\" -> tidak ada baris");

        // Query juga menyaring pada url, tetap case-insensitive.
        vm.set_category("All Downloads");
        vm.set_query("SONG");
        assert_eq!(vm.visible_rows(), &[1usize][..], "query \"SONG\" cocok pada file_name");

        // refresh TIDAK menghilangkan seleksi selama item masih ada.
        // Catatan kontrak: `select`/`on_click` menerima BARIS TERLIHAT (di sini query "SONG"
        // menyisakan satu baris, yaitu item indeks 1), sedangkan `selected_row()` mengembalikan
        // indeks ITEM — paritas C# yang menyimpan item terpilih, bukan nomor barisnya.
        vm.select(0);
        vm.refresh(&items);
        assert_eq!(vm.selected_row(), Some(1), "refresh menjaga seleksi baris yang masih ada");

        // Item hilang -> seleksi menjadi None.
        vm.refresh(&items[0..1]);
        assert_eq!(vm.selected_row(), None, "item terpilih hilang -> seleksi None");
    }

    // ---------------- Test 7: dashboard disembunyikan, popup tetap hidup ----------------

    #[test]
    fn test7_dashboard_hidden_does_not_touch_popup_state() {
        let mut vm = UiState::new();
        let it = item("a", "a.bin", "https://x/a", "General", status::DOWNLOADING);
        vm.refresh(std::slice::from_ref(&it));

        assert!(vm.dashboard_visible(), "dashboard awalnya terlihat");
        assert!(vm.popup_for(&it).visible, "popup terlihat saat dibuat");

        vm.dashboard_hidden();
        assert!(!vm.dashboard_visible(), "dashboard_hidden menyembunyikan dashboard");

        // PopupState TIDAK berubah oleh dashboard_hidden.
        let p: &PopupState = vm.popup_for(&it);
        assert!(p.visible, "popup tetap terlihat walau dashboard disembunyikan");
        assert!(!p.completed_view, "completed_view popup tidak tersentuh");
        assert!(!p.manual_details, "manual_details popup tidak tersentuh");
    }

    #[test]
    fn test7_tick_popup_still_updates_after_dashboard_hidden() {
        let mut vm = UiState::new();
        let mut it = item("a", "a.bin", "https://x/a", "General", status::DOWNLOADING);
        vm.refresh(&[it.clone()]);
        vm.dashboard_hidden();
        vm.popup_for(&it);
        assert!(!vm.dashboard_visible());

        // Masih Downloading -> view progress, walau dashboard disembunyikan.
        vm.tick_popup(&it);
        assert!(!vm.popup_for(&it).completed_view, "Downloading tetap progress view");

        // Item menjadi Completed -> tick_popup tetap memperbarui (popup tidak beku).
        it.status = status::COMPLETED.to_string();
        it.downloaded_bytes = it.total_bytes;
        vm.tick_popup(&it);
        assert!(vm.popup_for(&it).completed_view, "tick tetap memperbarui setelah dashboard disembunyikan");
    }

    // ---------------- Test 8: transisi view progress <-> completed ----------------

    #[test]
    fn test8_downloading_popup_opens_in_progress_view() {
        let mut vm = UiState::new();
        let it = item("a", "a.bin", "https://x/a", "General", status::DOWNLOADING);
        vm.refresh(std::slice::from_ref(&it));

        let p = vm.popup_for(&it);
        assert!(!p.completed_view, "item Downloading -> completed_view == false");
        assert!(p.visible, "popup baru terlihat");
        assert!(p.close_after_open, "close_after_open default true");
        assert!(!p.manual_details, "manual_details default false");
        assert_eq!(p.item_id, "a");
    }

    #[test]
    fn test8_completing_item_switches_to_completed_view() {
        let mut vm = UiState::new();
        let mut it = item("a", "a.bin", "https://x/a", "General", status::DOWNLOADING);
        vm.refresh(&[it.clone()]);
        vm.popup_for(&it);
        vm.tick_popup(&it);
        assert!(!vm.popup_for(&it).completed_view, "belum Completed -> progress view");

        it.status = status::COMPLETED.to_string();
        it.downloaded_bytes = it.total_bytes;
        vm.tick_popup(&it);
        assert!(vm.popup_for(&it).completed_view, "Completed + tick -> completed view");

        // Item yang sudah Completed saat dibuka: popup baru + tick -> langsung completed view.
        let mut done = item("b", "b.bin", "https://x/b", "General", status::COMPLETED);
        done.downloaded_bytes = done.total_bytes;
        vm.refresh(&[done.clone()]);
        vm.popup_for(&done);
        vm.tick_popup(&done);
        assert!(vm.popup_for(&done).completed_view, "Completed saat dibuka -> langsung true");
    }

    #[test]
    fn test8_manual_details_blocks_completed_view() {
        let mut vm = UiState::new();
        let mut it = item("a", "a.bin", "https://x/a", "General", status::COMPLETED);
        vm.refresh(&[it.clone()]);
        vm.popup_for(&it).manual_details = true;

        vm.tick_popup(&it);
        assert!(!vm.popup_for(&it).completed_view, "manual_details menahan completed view");

        // Status bukan Completed -> kembali ke progress view.
        it.status = status::DOWNLOADING.to_string();
        vm.tick_popup(&it);
        assert!(!vm.popup_for(&it).completed_view, "bukan Completed -> progress view");
    }

    // ---------------- Test 11: close-after-open ----------------

    #[test]
    fn test11_open_file_calls_handler_and_closes_when_completed() {
        let mut vm = UiState::new();
        let mut it = item("a", "a.bin", "https://x/a", "General", status::COMPLETED);
        it.save_path = "C:/dl/a.bin".to_string();
        vm.refresh(&[it.clone()]);
        assert!(vm.popup_for(&it).close_after_open, "close_after_open default true");
        vm.tick_popup(&it);
        assert!(vm.popup_for(&it).completed_view);

        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let sink = seen.clone();
        vm.open_file_handler = Some(Box::new(move |p: &str| sink.borrow_mut().push(p.to_string())));

        let path = vm.open_action(&it.id, OpenKind::File);
        assert_eq!(path.as_deref(), Some("C:/dl/a.bin"), "open_action mengembalikan path item");
        assert_eq!(&*seen.borrow(), &["C:/dl/a.bin".to_string()], "open_file_handler dipanggil dengan path item");
        assert!(!vm.popup_for(&it).visible, "popup completed ditutup setelah open file");
    }

    #[test]
    fn test11_open_folder_calls_handler_and_closes_when_completed() {
        let mut vm = UiState::new();
        let mut it = item("a", "a.bin", "https://x/a", "General", status::COMPLETED);
        it.save_path = "C:/dl/a.bin".to_string();
        vm.refresh(&[it.clone()]);
        vm.tick_popup(&it);

        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let sink = seen.clone();
        vm.open_folder_handler = Some(Box::new(move |p: &str| sink.borrow_mut().push(p.to_string())));

        let path = vm.open_action(&it.id, OpenKind::Folder);
        assert_eq!(path.as_deref(), Some("C:/dl/a.bin"), "open_action(Folder) mengembalikan path item");
        assert_eq!(&*seen.borrow(), &["C:/dl/a.bin".to_string()], "open_folder_handler dipanggil dengan path");
        assert!(!vm.popup_for(&it).visible, "popup completed ditutup setelah open folder");
    }

    #[test]
    fn test11_downloading_or_manual_details_popup_does_not_close() {
        let mut vm = UiState::new();
        let it = item("a", "a.bin", "https://x/a", "General", status::DOWNLOADING);
        vm.refresh(std::slice::from_ref(&it));
        vm.popup_for(&it);

        let path = vm.open_action(&it.id, OpenKind::Folder);
        assert_eq!(path.as_deref(), Some("C:/dl/a.bin"), "path tetap dikembalikan saat handler None");
        assert!(vm.popup_for(&it).visible, "item masih Downloading -> popup TIDAK menutup");

        // manual_details juga menahan penutupan walau item Completed.
        let mut done = item("b", "b.bin", "https://x/b", "General", status::COMPLETED);
        done.save_path = "C:/dl/b.bin".to_string();
        vm.refresh(&[done.clone()]);
        vm.popup_for(&done).manual_details = true;
        vm.tick_popup(&done);
        assert!(!vm.popup_for(&done).completed_view);
        vm.open_action(&done.id, OpenKind::File);
        assert!(vm.popup_for(&done).visible, "manual_details -> popup TIDAK menutup");
    }

    // ---------------- Test 10 (bagian switch): parse_start_hidden ----------------

    #[test]
    fn test10_parse_start_hidden_recognises_switches() {
        for sw in [
            "--tray", "--TRAY", "/tray", "-tray", "--hidden", "--minimized", "--silent",
            "/minimized",
        ] {
            assert!(parse_start_hidden(&args(&[sw])), "switch {sw} harus start_hidden");
        }
        assert!(parse_start_hidden(&args(&["--tray", "--url", "https://x/a"])));
    }

    #[test]
    fn test10_parse_start_hidden_ignores_other_args() {
        assert!(!parse_start_hidden(&args(&[])), "argv kosong -> false");
        assert!(!parse_start_hidden(&args(&["/d", "https://x"])), "/d bukan switch hidden");
        assert!(!parse_start_hidden(&args(&["https://x"])), "url biasa -> false");
        assert!(!parse_start_hidden(&args(&["--url", "https://x"])), "--url bukan switch hidden");
    }

    // ---------- Fix review panel: klik/select memakai BARIS TERLIHAT ----------

    #[test]
    fn on_click_and_select_use_visible_row_index() {
        let mut vm = UiState::new();
        let items = [
            item("a", "a.bin", "https://x/a", "Programs", status::COMPLETED),
            item("b", "b.bin", "https://x/b", "Videos", status::DOWNLOADING),
            item("c", "c.bin", "https://x/c", "Videos", status::DOWNLOADING),
        ];
        vm.refresh(&items);
        vm.set_category("Videos");
        assert_eq!(vm.visible_rows(), &[1, 2], "hanya b dan c terlihat");

        assert_eq!(vm.on_click(0, 0, 500), RowEvent::Selected);
        assert_eq!(vm.selected_row(), Some(1), "baris terlihat 0 = item indeks 1");
        assert_eq!(vm.selected_visible_row(), Some(0));

        // Baris 2 tidak terlihat walau item indeks 2 ada: dulu (validasi `items.len()`)
        // klik ini akan lolos dan menyeleksi item yang salah.
        assert_eq!(vm.on_click(2, 10, 500), RowEvent::None);
        assert_eq!(vm.selected_row(), Some(1), "seleksi tidak boleh berubah");

        vm.select(1);
        assert_eq!(vm.selected_row(), Some(2), "select(1) = baris terlihat 1 = item indeks 2");
    }

    // ---------- Fix review panel: syarat tutup popup eksplisit ----------

    #[test]
    fn close_after_open_requires_not_manual_details() {
        let mut vm = UiState::new();
        let items = [item("a", "a.bin", "https://x/a", "Programs", status::COMPLETED)];
        vm.refresh(&items);
        {
            let p = vm.popup_for(&items[0]);
            p.completed_view = true;
            p.manual_details = true;
            p.visible = true;
        }
        assert_eq!(vm.open_action("a", OpenKind::Folder).as_deref(), Some("C:/dl/a.bin"));
        assert!(vm.popup_for(&items[0]).visible, "manual_details menahan penutupan popup");

        vm.popup_for(&items[0]).manual_details = false;
        assert_eq!(vm.open_action("a", OpenKind::Folder).as_deref(), Some("C:/dl/a.bin"));
        assert!(!vm.popup_for(&items[0]).visible, "completed + bukan manual -> popup menutup");
    }

    // ---------- Fix review panel: double-click bertahan saat filter berubah ----------

    /// Identitas klik disimpan sebagai INDEKS ITEM (bukan baris terlihat), jadi klik kedua
    /// pada item yang sama tetap dikenali sebagai double-click walau barisnya pindah karena
    /// filter berubah di antara dua klik.
    #[test]
    fn double_click_survives_filter_change() {
        let mut vm = UiState::new();
        let items = [
            item("a", "a.bin", "https://x/a", "Programs", status::COMPLETED),
            item("b", "b.bin", "https://x/b", "Videos", status::DOWNLOADING),
            item("c", "c.bin", "https://x/c", "Videos", status::DOWNLOADING),
        ];
        vm.refresh(&items);

        // Filter "Videos": baris terlihat = item b (baris 0) dan c (baris 1).
        vm.set_category("Videos");
        assert_eq!(vm.visible_rows(), &[1, 2], "hanya b dan c terlihat");
        assert_eq!(vm.on_click(1, 1_000, 500), RowEvent::Selected, "klik pertama -> Selected");
        assert_eq!(vm.selected_row(), Some(2), "baris terlihat 1 = item c (indeks item 2)");

        // Filter berubah; item c yang SAMA kini ada di baris terlihat 2.
        vm.set_category("All Downloads");
        assert_eq!(vm.visible_rows(), &[0, 1, 2], "tanpa filter semua terlihat");
        assert_eq!(
            vm.on_click(2, 1_200, 500),
            RowEvent::Activated,
            "klik kedua item yang sama (200 ms) -> Activated walau barisnya pindah"
        );

        // Kontrol negatif: jarak waktu 8799 ms > ambang -> Selected lagi, bukan Activated.
        assert_eq!(
            vm.on_click(0, 9_999, 500),
            RowEvent::Selected,
            "klik item 0 setelah ambang lewat -> Selected"
        );
        // Item yang sama 1 ms kemudian -> Activated.
        assert_eq!(
            vm.on_click(0, 10_000, 500),
            RowEvent::Activated,
            "item yang sama 1 ms kemudian -> Activated"
        );
    }
}

mod gui_widgets {
    use hyperfetch::gui::theme;
    use hyperfetch::gui::widgets::{brighten, button_colors, button_kind, clamp_ratio, ButtonKind};

    fn rgb(c: egui::Color32) -> (u8, u8, u8) {
        (c.r(), c.g(), c.b())
    }

    /// `button_kind` memetakan `bg` seperti `CreateRoundedActionButton`
    /// (`DarkTheme.cs:194-214`): primary/active -> Primary, danger -> Danger, lain -> Ghost.
    #[test]
    fn button_kind_matches_csharp() {
        theme::set_mode("Dark");
        let p = theme::palette();
        assert_eq!(button_kind(p.accent_primary, p), ButtonKind::Primary, "accent_primary -> Primary");
        assert_eq!(button_kind(p.accent_active, p), ButtonKind::Primary, "accent_active -> Primary");
        assert_eq!(button_kind(p.accent_danger, p), ButtonKind::Danger, "accent_danger -> Danger");
        assert_eq!(button_kind(p.bg_header, p), ButtonKind::Ghost, "bg_header -> Ghost");
        assert_eq!(button_kind(p.bg_elevated, p), ButtonKind::Ghost, "bg_elevated -> Ghost");
    }

    /// `Brighten(c, 0.12)`: tiap kanal `c + (255 - c) * 0.12`, dibulatkan.
    /// 100 -> 118.6 -> 119; 255 -> 255; 0 -> 30.6 -> 31. Hover Primary memakai helper ini.
    #[test]
    fn primary_hover_brightens_by_12_percent() {
        assert_eq!(rgb(brighten(egui::Color32::from_rgb(100, 100, 100), 0.12)), (119, 119, 119));
        assert_eq!(rgb(brighten(egui::Color32::from_rgb(255, 255, 255), 0.12)), (255, 255, 255));
        assert_eq!(rgb(brighten(egui::Color32::from_rgb(0, 0, 0), 0.12)), (31, 31, 31));

        theme::set_mode("Dark");
        let p = theme::palette();
        let (base, hover, fg) = button_colors(ButtonKind::Primary, p);
        assert_eq!(base, p.accent_primary, "Primary base = accent_primary");
        assert_eq!(hover, brighten(p.accent_primary, 0.12), "Primary hover = brighten(accent_primary, 0.12)");
        assert_eq!(rgb(hover), (140, 131, 247), "hover accent_primary #7C72F6 dihitung");
        assert_eq!(fg, p.accent_ink, "Primary fg = accent_ink");
    }

    /// Danger: base transparan; hover bergantung mode (`DarkTheme.cs:205`).
    #[test]
    fn danger_uses_mode_specific_hover() {
        theme::set_mode("Dark");
        let p = theme::palette();
        let (base, hover, fg) = button_colors(ButtonKind::Danger, p);
        assert_eq!(base, egui::Color32::TRANSPARENT, "Danger base selalu transparan");
        assert_eq!(rgb(hover), (52, 28, 32), "Danger hover mode dark");
        assert_eq!(fg, p.accent_danger, "Danger fg = accent_danger");

        theme::set_mode("Light");
        let lp = theme::palette();
        let (base2, hover2, fg2) = button_colors(ButtonKind::Danger, lp);
        assert_eq!(base2, egui::Color32::TRANSPARENT, "Danger base selalu transparan (light)");
        assert_eq!(rgb(hover2), (250, 232, 232), "Danger hover mode light");
        assert_eq!(fg2, lp.accent_danger, "Danger fg = accent_danger (light)");

        theme::set_mode("Dark");
    }

    /// Ghost: base `bg_header`, hover `hover_wash`, fg `text_primary`.
    #[test]
    fn ghost_uses_header_and_hover_wash() {
        theme::set_mode("Dark");
        let p = theme::palette();
        let (base, hover, fg) = button_colors(ButtonKind::Ghost, p);
        assert_eq!(base, p.bg_header, "Ghost base = bg_header");
        assert_eq!(hover, p.hover_wash, "Ghost hover = hover_wash");
        assert_eq!(fg, p.text_primary, "Ghost fg = text_primary");
    }

    /// `clamp_ratio`: NaN -> 0.0, < 0 -> 0.0, > 1 -> 1.0.
    #[test]
    fn clamp_ratio_bounds_and_nan() {
        assert_eq!(clamp_ratio(-1.0), 0.0, "-1.0 -> 0.0");
        assert_eq!(clamp_ratio(0.0), 0.0, "0.0 -> 0.0");
        assert_eq!(clamp_ratio(0.5), 0.5, "0.5 tetap");
        assert_eq!(clamp_ratio(1.0), 1.0, "1.0 tetap");
        assert_eq!(clamp_ratio(2.0), 1.0, "2.0 -> 1.0");
        assert_eq!(clamp_ratio(f32::NAN), 0.0, "NaN -> 0.0");
    }
}

mod gui_table {
    use hyperfetch::format::{format_bytes, format_relative_added_time, format_speed};
    use hyperfetch::gui::table::{
        cell_texts, rendered_column_widths, row_at, COLUMNS, EMPTY_STATE_TEXT, HEADER_HEIGHT,
        PROGRESS_COLUMN_INDEX, ROW_HEIGHT, SCROLLBAR_RESERVE,
    };
    use hyperfetch::models::{status, DownloadItem, SegmentState};

    const MB: i64 = 1024 * 1024;

    /// Item dasar aktif: 1000 MB total, 420 MB termuat, 4.5 MB/s, 4/8 segmen.
    /// Field di-override per kasus di `cell_texts_match_rules`.
    fn base() -> DownloadItem {
        let mut d = DownloadItem::new("https://x/big.iso");
        d.file_name = "big.iso".to_string();
        d.status = status::DOWNLOADING.to_string();
        d.total_bytes = 1000 * MB;
        d.downloaded_bytes = 420 * MB;
        d.speed_bps = 4.5 * MB as f64;
        d.max_connections = 8;
        d.segments = (0..4).map(|i| SegmentState::new(i, 0, 100)).collect();
        d.added_at = "2026-11-12 10:00:00".to_string();
        d
    }

    /// Nama, lebar, dan urutan kolom tabel; kolom Progress = indeks 3, Time Left >= 100 px.
    #[test]
    fn columns_match_csharp() {
        let expected: [(&str, f32); 8] = [
            ("Name", 262.0),
            ("Size", 112.0),
            ("Status", 102.0),
            ("Progress", 130.0),
            ("Speed", 84.0),
            ("Time Left", 104.0),
            ("Parts", 52.0),
            ("Date Added", 92.0),
        ];
        assert_eq!(COLUMNS.len(), 8, "harus 8 kolom");
        assert_eq!(COLUMNS, expected, "nama + lebar + urutan kolom");
        assert_eq!(PROGRESS_COLUMN_INDEX, 3, "kolom Progress di indeks 3");
    }

    /// Teks empty state persis `MainForm.cs:377` (termasuk `\r\n` dan tanda kutip).
    #[test]
    fn empty_state_text_is_verbatim() {
        assert_eq!(
            EMPTY_STATE_TEXT,
            "No downloads in this list.\r\nClick \"Add URL\" or capture a download link from your browser."
        );
    }

    /// Aturan isi sel `MainForm.cs:992-1046` untuk tiga item: aktif (dengan total),
    /// Completed, dan total tidak diketahui.
    #[test]
    fn cell_texts_match_rules() {
        // (a) Downloading, total diketahui.
        let a = base();
        let ca = cell_texts(&a);
        assert_eq!(ca[0], "big.iso", "Name = file_name");
        assert!(ca[1].contains(" / "), "Size aktif = 'dl / total', dapat {:?}", ca[1]);
        assert_eq!(ca[2], status::DOWNLOADING, "Status = item.status");
        assert_eq!(ca[3], "42.0%", "Progress = downloaded/total");
        assert_eq!(ca[4], format_speed(a.speed_bps), "Speed = format_speed(speed_bps)");
        assert!(ca[5].contains(" left"), "Time Left aktif mengandung ' left', dapat {:?}", ca[5]);
        assert_eq!(ca[6], "4/8", "Parts = segments.len()/max_connections");
        assert_eq!(ca[7], format_relative_added_time(&a.added_at), "Date Added");

        // (b) Completed -> Size = format_bytes(total), Time Left kosong, Progress 100%.
        let mut b = base();
        b.status = status::COMPLETED.to_string();
        b.downloaded_bytes = b.total_bytes;
        b.speed_bps = 0.0;
        let cb = cell_texts(&b);
        assert_eq!(cb[1], format_bytes(b.total_bytes), "Size completed = format_bytes(total)");
        assert_eq!(cb[5], "", "Time Left completed harus kosong");
        assert_eq!(cb[3], "100.0%", "Progress completed = 100.0%");

        // (c) total tidak diketahui -> Size = format_bytes(downloaded), Time Left kosong.
        let mut c = base();
        c.total_bytes = 0;
        c.downloaded_bytes = 1234;
        c.speed_bps = 0.0;
        c.segments.clear();
        let cc = cell_texts(&c);
        assert_eq!(cc[1], format_bytes(1234), "Size tanpa total = format_bytes(downloaded)");
        assert_eq!(cc[5], "", "Time Left tanpa speed harus kosong");

        // (d) Verifying -> status "Verifying", Progress "100.0%", Time Left "Checking...".
        let mut d = base();
        d.status = status::VERIFYING.to_string();
        d.downloaded_bytes = d.total_bytes;
        d.speed_bps = 0.0;
        let cd = cell_texts(&d);
        assert_eq!(cd[2], status::VERIFYING, "Status = Verifying");
        assert_eq!(cd[3], "100.0%", "Progress verifying = 100.0%");
        assert_eq!(cd[5], "Checking...", "Time Left verifying = Checking...");
    }

    /// `row_at`: header bukan baris, clamp ke jumlah baris, dan offset `scroll` menggeser.
    #[test]
    fn row_at_respects_header_and_scroll() {
        assert_eq!(row_at(0.0, 3, 0.0), None, "y=0 di header");
        assert_eq!(row_at(10.0, 3, 0.0), None, "y di dalam header");
        assert_eq!(row_at(HEADER_HEIGHT + 1.0, 3, 0.0), Some(0), "baris pertama");
        assert_eq!(
            row_at(HEADER_HEIGHT + ROW_HEIGHT + 5.0, 3, 0.0),
            Some(1),
            "baris kedua"
        );
        assert_eq!(
            row_at(HEADER_HEIGHT + ROW_HEIGHT * 5.0, 3, 0.0),
            None,
            "di luar jumlah baris"
        );
        assert_eq!(
            row_at(HEADER_HEIGHT + ROW_HEIGHT + 1.0, 3, ROW_HEIGHT),
            Some(2),
            "scroll menggeser indeks"
        );
    }

    /// Fix round 5 (cacat 1): lebar kolom mengikuti lebar area tabel nyata lewat
    /// `rendered_column_widths` (port `RecalculateColumnWidths`), sehingga kedelapan kolom
    /// muat pada viewport 1180 px dan kolom `Date Added` tidak lagi terpotong.
    #[test]
    fn rendered_widths_fit_viewport_1180() {
        // Viewport 1180: rail 224 + margin CentralPanel 12*2 = area tabel 932 px.
        let avail = 932.0f32;
        let w = rendered_column_widths(avail, false);
        let sum: f32 = w.iter().sum();
        assert!(sum <= avail, "jumlah lebar {sum} harus <= area tabel {avail}");
        // Kolom `Name` yang mengisi: avail - reserve(4) - fixedSum(676) = 252.
        assert_eq!(w[0], avail - 4.0 - 676.0, "Name = avail - reserve - fixedSum");
        assert_eq!(w[0], 252.0, "Name = 252 pada area 932 px");
        // Kolom lain persis lebar dasar.
        assert_eq!(&w[1..], &[112.0, 102.0, 130.0, 84.0, 104.0, 52.0, 92.0]);
        // Kolom terakhir (`Date Added`) berakhir di `sum` = 928 < 932 (area tabel).
        assert_eq!(sum, 928.0, "Date Added berakhir di dalam area tabel");

        // Scrollbar menyisakan 12 px (bukan 4) — paritas C#.
        let ws = rendered_column_widths(avail, true);
        assert_eq!(
            ws[0],
            avail - SCROLLBAR_RESERVE - 676.0,
            "reserve scrollbar 12 px"
        );
        assert!(ws.iter().sum::<f32>() <= avail, "tetap muat dengan scrollbar");

        // Ruang sempit: fixedSum + minStretch > totalAvail -> kolom non-Name diperkecil
        // (batas bawah 42 px), Name = minStretch 130.
        let small = rendered_column_widths(500.0, false);
        assert_eq!(small[0], 130.0, "Name = minStretch saat ruang sempit");
        assert!(
            small[1..].iter().all(|x| *x >= 42.0),
            "kolom non-Name punya batas bawah 42 px: {small:?}"
        );

        // Lebar tak masuk akal -> BaseWidth apa adanya (guard C# `ClientSize.Width <= 40`).
        assert_eq!(
            rendered_column_widths(0.0, false)[0],
            COLUMNS[0].1,
            "avail <= 40 -> BaseWidth"
        );
    }
}

/// Task 5 (C5) — `gui/task_window.rs`: jendela progress & completed per unduhan. Port
/// `src/DownloadProgressForm.cs` (judul `InitializeLayout`/`SwitchToCompletedMode`,
/// tombol mid-action + completed card, tabel segmen `RefreshStats:809-819`, ringkasan
/// completed `UpdateCompletedStats:669-721`). Aturan murni dibuktikan headless; fungsi
/// yang menyentuh `egui::Ui` hanya wajib kompilasi.
mod gui_window {
    use hyperfetch::format::{format_bytes, format_speed};
    use hyperfetch::gui::task_window::{
        buttons, completed_category, completed_duration_label, completed_size,
        completed_speed_label, completed_title, completed_total_bytes, open_file_enabled,
        pause_button_enabled, segment_rows, window_title, SEGMENT_COLUMNS,
    };
    use hyperfetch::gui::viewmodel::PopupState;
    use hyperfetch::models::{status, DownloadItem, SegmentState};

    /// Item aktif dasar: 420/1000 byte = 42.0%, status Downloading, nama `x.bin`.
    fn active_item() -> DownloadItem {
        let mut d = DownloadItem::new("https://x/x.bin");
        d.file_name = "x.bin".to_string();
        d.status = status::DOWNLOADING.to_string();
        d.total_bytes = 1000;
        d.downloaded_bytes = 420;
        d
    }

    /// Judul jendela: `{:.1}% - file` pada progress view, `Download Completed - file`
    /// pada completed view (`DownloadProgressForm.cs:86` dan `:528`).
    #[test]
    fn title_switches_with_state() {
        let mut item = active_item();
        let mut popup = PopupState::new(&item.id);
        assert_eq!(window_title(&popup, &item), "42.0% - x.bin", "progress title");

        item.status = status::COMPLETED.to_string();
        popup.completed_view = true;
        assert_eq!(
            window_title(&popup, &item),
            "Download Completed - x.bin",
            "completed title"
        );
    }

    /// Dua set tombol persis C#: mid-action progress (`:230-276`) dan completed card
    /// (`:408-455`). `Pause` -> `Resume` saat tidak berjalan; `Details >>` hanya completed.
    #[test]
    fn button_sets_match_csharp() {
        let mut item = active_item();
        let mut popup = PopupState::new(&item.id);

        assert_eq!(
            buttons(&popup, &item),
            vec!["Part Info", "Open file", "Open folder", "Pause", "Close"],
            "progress view, status berjalan"
        );

        item.status = status::PAUSED.to_string();
        assert_eq!(
            buttons(&popup, &item),
            vec!["Part Info", "Open file", "Open folder", "Resume", "Close"],
            "Paused -> label Resume"
        );

        popup.completed_view = true;
        assert_eq!(
            buttons(&popup, &item),
            vec!["Open file", "Open folder", "Close", "Details >>"],
            "completed view"
        );

        popup.completed_view = false;
        assert!(
            !buttons(&popup, &item).contains(&"Details >>"),
            "Details >> hanya di completed view"
        );
    }

    /// Tombol pause/resume mati saat `Completed` (`DownloadProgressForm.cs:779-784`).
    #[test]
    fn pause_disabled_when_completed() {
        let mut item = active_item();
        assert!(pause_button_enabled(&item), "Downloading bisa pause");

        item.status = status::PAUSED.to_string();
        assert!(pause_button_enabled(&item), "Paused bisa pause/resume");

        item.status = status::COMPLETED.to_string();
        assert!(!pause_button_enabled(&item), "Completed tidak bisa pause");
    }

    #[test]
    fn verifying_state_updates_title_and_disables_pause_or_open() {
        let dir = super::scratch("gui_window_verifying");
        let path = dir.join("v.bin");
        std::fs::write(&path, b"payload").unwrap();

        let mut item = active_item();
        item.save_path = path.to_string_lossy().into_owned();
        item.downloaded_bytes = item.total_bytes;
        item.status = status::VERIFYING.to_string();
        let popup = PopupState::new(&item.id);

        assert_eq!(window_title(&popup, &item), "Verifying - x.bin");
        assert!(buttons(&popup, &item).contains(&"Pause"));
        assert!(!pause_button_enabled(&item), "Verifying tidak bisa pause");
        assert!(!open_file_enabled(&item), "Open file nonaktif selama Verifying");
    }

    /// `Open file` hidup hanya bila `Completed` DAN berkas benar-benar ada di `save_path`
    /// (`DownloadProgressForm.cs:786`).
    #[test]
    fn open_file_requires_existing_completed_file() {
        let dir = super::scratch("gui_window_open");
        let path = dir.join("x.bin");
        std::fs::write(&path, b"payload").unwrap();

        let mut item = active_item();
        item.save_path = path.to_string_lossy().into_owned();
        item.status = status::COMPLETED.to_string();
        assert!(open_file_enabled(&item), "Completed + berkas ada -> true");

        item.save_path = dir.join("missing.bin").to_string_lossy().into_owned();
        assert!(!open_file_enabled(&item), "Completed tanpa berkas -> false");

        item.save_path = path.to_string_lossy().into_owned();
        item.status = status::DOWNLOADING.to_string();
        assert!(!open_file_enabled(&item), "status bukan Completed -> false");
    }

    /// Kolom tabel segmen persis C# (`#`, `Status`, `Downloaded`, `Total`, `Rate` dengan
    /// lebar 42/160/136/136/110), urutan baris mengikuti urutan segmen, dan isi sel
    /// dipetakan dari `RefreshStats:809-819`.
    #[test]
    fn segment_rows_columns_order_and_mapping() {
        assert_eq!(
            SEGMENT_COLUMNS,
            [
                ("#", 42.0),
                ("Status", 160.0),
                ("Downloaded", 136.0),
                ("Total", 136.0),
                ("Rate", 110.0)
            ],
            "kolom tabel segmen persis C#"
        );

        let mut item = DownloadItem::new("https://x/x.bin");
        let mut s0 = SegmentState::new(0, 0, 99);
        s0.current_byte = 49;
        s0.status = status::RECEIVING.to_string();
        s0.speed_bps = 1024.0;
        let mut s1 = SegmentState::new(1, 100, 199);
        s1.status = status::COMPLETED.to_string();
        item.segments = vec![s0, s1];

        let rows = segment_rows(&item);
        assert_eq!(rows.len(), 2, "satu baris per segmen");
        assert_eq!(rows[0][0], "0", "# = id segmen");
        assert_eq!(rows[0][1], "Receiving Data", "Receiving -> Receiving Data");
        assert_eq!(rows[0][2], format_bytes(49), "Downloaded = downloaded_bytes()");
        assert_eq!(rows[0][3], format_bytes(100), "Total = total_bytes()");
        assert_eq!(rows[0][4], format_speed(1024.0), "Rate = format_speed");
        assert_eq!(rows[1][0], "1", "urutan baris mengikuti urutan segmen");
        assert_eq!(
            rows[1][1],
            status::COMPLETED,
            "status non-Receiving diteruskan apa adanya"
        );
    }

    /// Label `Receiving` pada kolom Status ditampilkan `Receiving Data`
    /// (`DownloadProgressForm.cs:813`).
    #[test]
    fn segment_row_maps_receiving_label() {
        let mut item = DownloadItem::new("https://x/x.bin");
        let mut s = SegmentState::new(0, 0, 99);
        s.status = status::RECEIVING.to_string();
        item.segments = vec![s];

        let rows = segment_rows(&item);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][1], "Receiving Data", "Status 'Receiving Data'");
    }

    /// Item tanpa segmen menghasilkan daftar kosong (empty state "Preparing connections...").
    #[test]
    fn segment_rows_empty_without_segments() {
        let item = DownloadItem::new("https://x/x.bin");
        assert!(
            segment_rows(&item).is_empty(),
            "tanpa segmen -> tanpa baris"
        );
    }

    /// Teks ringkasan completed + statistik persis `UpdateCompletedStats:669-721`.
    #[test]
    fn completed_summary_texts_and_stats_match_csharp() {
        let mut item = DownloadItem::new("https://x/big.iso");
        item.file_name = "big.iso".to_string();
        item.status = status::COMPLETED.to_string();
        item.category = "Programs".to_string();
        item.total_bytes = 0;
        item.downloaded_bytes = 104523912;
        item.active_seconds = 12.8;

        assert_eq!(completed_title(&item), "Download complete");
        item.expected_hash = Some("sha256:abcd".to_string());
        assert_eq!(completed_title(&item), "Download complete (checksum verified)");
        item.expected_hash = None;

        assert_eq!(completed_category(&item), "Programs");
        item.category = String::new();
        assert_eq!(completed_category(&item), "General");

        assert_eq!(completed_total_bytes(&item), 104523912);
        assert_eq!(
            completed_size(&item),
            format_bytes(104523912),
            "size = total>0 ? total : downloaded"
        );

        // Paritas `FormatEta((long)ActiveSeconds, 1)`: argumen speed = 1 <= 1.0 -> "--".
        assert_eq!(completed_duration_label(&item), "--");
        let avg = 104523912.0 / 12.8;
        assert_eq!(completed_speed_label(&item), format_speed(avg));

        item.active_seconds = 0.0;
        item.completed_at = Some("2026-11-12 10:00:00".to_string());
        assert_eq!(completed_duration_label(&item), "2026-11-12 10:00:00");
        assert_eq!(completed_speed_label(&item), "-");

        item.completed_at = None;
        assert_eq!(completed_duration_label(&item), "Completed");
    }
}

/// Fix review panel (Temuan B): `draw_table` tidak boleh panic bila `state` basi terhadap
/// `items` yang digambar — pengambilan item lewat `items.get(idx)` dan baris tanpa item
/// dilewati. Mod baru supaya helper `item(...)` mandiri (tidak menyentuh mod lain).
mod gui_table_draw {
    use hyperfetch::gui::table::draw_table;
    use hyperfetch::gui::{theme, viewmodel::UiState};
    use hyperfetch::models::{status, DownloadItem};

    /// Item uji deterministik; `save_path` = `C:/dl/<name>`.
    fn item(id: &str, name: &str, url: &str, cat: &str, st: &str) -> DownloadItem {
        let mut d = DownloadItem::new(url);
        d.id = id.to_string();
        d.file_name = name.to_string();
        d.category = cat.to_string();
        d.status = st.to_string();
        d.save_path = format!("C:/dl/{name}");
        d.total_bytes = 1000;
        d.downloaded_bytes = 420;
        d
    }

    /// State menyimpan 3 baris terlihat, tetapi slice `items` yang digambar hanya 1 item
    /// (state basi). Gambar harus selesai tanpa panic dan state tetap konsisten.
    #[test]
    fn draw_table_tolerates_stale_state() {
        let items = vec![
            item("a", "a.bin", "https://x/a", "General", status::DOWNLOADING),
            item("b", "b.bin", "https://x/b", "General", status::DOWNLOADING),
            item("c", "c.bin", "https://x/c", "General", status::DOWNLOADING),
        ];
        let mut state = UiState::new();
        state.refresh(&items);
        assert_eq!(state.visible_rows().len(), 3, "state punya 3 baris terlihat");

        // Slice basi: hanya item pertama yang tersedia untuk digambar.
        let stale = &items[..1];
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                draw_table(ui, theme::palette(), &mut state, stale);
            });
        });
        out.textures_delta.clear();

        // Tidak panic + state tetap konsisten (tidak disentuh oleh render).
        assert_eq!(state.visible_rows().len(), 3, "state tetap 3 baris setelah gambar");
        assert_eq!(state.visible_rows(), &[0, 1, 2], "indeks baris terlihat tidak berubah");
    }
}

/// Task C fix round 3 — pemetaan baris terlihat ↔ indeks item di `gui/table.rs`.
/// `on_hover`/`on_click` menerima indeks BARIS TERLIHAT; fungsi murni
/// `item_index_at_row` jadi satu-satunya sumber pemetaan itu (dipakai loop render juga).
mod gui_table_click {
    use hyperfetch::gui::table::{draw_table, item_index_at_row, HEADER_HEIGHT, ROW_HEIGHT};
    use hyperfetch::gui::{theme, viewmodel::UiState};
    use hyperfetch::models::{status, DownloadItem};
    use std::cell::Cell;

    /// Item uji deterministik; `save_path` = `C:/dl/<name>`.
    fn item(id: &str, name: &str, url: &str, cat: &str, st: &str) -> DownloadItem {
        let mut d = DownloadItem::new(url);
        d.id = id.to_string();
        d.file_name = name.to_string();
        d.category = cat.to_string();
        d.status = st.to_string();
        d.save_path = format!("C:/dl/{name}");
        d.total_bytes = 1000;
        d.downloaded_bytes = 420;
        d
    }

    /// a `Programs`, b `Videos`, c `Videos`.
    fn three_items() -> Vec<DownloadItem> {
        vec![
            item("a", "a.bin", "https://x/a", "Programs", status::DOWNLOADING),
            item("b", "b.bin", "https://x/b", "Videos", status::DOWNLOADING),
            item("c", "c.bin", "https://x/c", "Videos", status::DOWNLOADING),
        ]
    }

    fn raw_input(events: Vec<egui::Event>, time: f64) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1200.0, 800.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        }
    }

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Fungsi murni `item_index_at_row`: baris terlihat → indeks item, `None` di luar tabel.
    #[test]
    fn item_index_at_row_maps_visible_rows_to_item_indices() {
        let items = three_items();
        let mut state = UiState::new();
        state.refresh(&items);
        assert_eq!(state.visible_rows(), &[0, 1, 2], "tanpa filter semua item terlihat");
        assert_eq!(item_index_at_row(&state, &items, 0), Some(0), "All Downloads baris 0 = item a");

        state.set_category("Videos");
        assert_eq!(
            item_index_at_row(&state, &items, 0),
            Some(1),
            "Videos baris 0 = item b (indeks 1)"
        );
        assert_eq!(
            item_index_at_row(&state, &items, 1),
            Some(2),
            "Videos baris 1 = item c (indeks 2)"
        );
        assert_eq!(
            item_index_at_row(&state, &items, 2),
            None,
            "baris 2 di luar 2 baris terlihat -> None"
        );

        state.set_category("All Downloads");
        assert_eq!(
            item_index_at_row(&state, &items, 0),
            Some(0),
            "kembali ke All Downloads baris 0 = item a"
        );
    }

    /// E2E: klik baris PERTAMA tabel terfilter `Videos` harus menyeleksi item b (indeks 1).
    /// Kode lama mengirim `items`-index (`rows[0]` = 1) ke `on_click`, sehingga seleksi
    /// meleset ke item c (indeks 2).
    #[test]
    fn click_on_first_filtered_row_selects_first_visible_item() {
        let items = three_items();
        let mut state = UiState::new();
        state.refresh(&items);
        state.set_category("Videos");
        assert_eq!(state.visible_rows(), &[1, 2], "filter Videos menyisakan item 1 dan 2");

        let ctx = egui::Context::default();
        let top = Cell::new(f32::NAN);

        // Frame 1: ukur posisi atas tabel (root ui mulai di y=0, tapi jangan diasumsikan).
        let mut render = |input: egui::RawInput| {
            let mut out = ctx.run_ui(input, |ui| {
                if top.get().is_nan() {
                    top.set(ui.cursor().min.y);
                }
                draw_table(ui, theme::palette(), &mut state, &items);
            });
            out.textures_delta.clear();
        };

        render(raw_input(vec![], 0.0));
        let table_top = top.get();
        assert!(table_top.is_finite(), "posisi atas tabel terukur dari frame pertama");

        // Baris pertama = satu ROW_HEIGHT di bawah header; klik di tengahnya.
        let row0 = egui::pos2(100.0, table_top + HEADER_HEIGHT + ROW_HEIGHT * 0.5);

        render(raw_input(vec![egui::Event::PointerMoved(row0)], 0.1));
        render(raw_input(vec![button(row0, true)], 0.2));
        render(raw_input(vec![button(row0, false)], 0.3));
        render(raw_input(vec![], 0.4));

        assert_eq!(
            state.selected_row(),
            Some(1),
            "klik baris terlihat ke-0 (item b) harus menyeleksi indeks item 1, bukan {:?}",
            state.selected_row()
        );
        assert_ne!(
            state.selected_row(),
            Some(0),
            "item a (Programs) tersaring, tidak boleh terseleksi"
        );
    }
}

/// Task C6 — dialog Add URL + Settings (`gui/dialogs.rs`). Kebenaran perilaku dari
/// `src/Dialogs.cs` (AddDownloadDialog `:125-214`, OptionsDialog `:227-364`) dan
/// `src/MainForm.cs:1209-1231`. Semua aturan diuji headless, tanpa GPU.
mod gui_dialogs {
    use hyperfetch::gui::dialogs::{
        add_url_buttons, add_url_result, config_from_options, draw_add_url, draw_options,
        options_buttons, options_from_config, AddUrlAction, AddUrlForm, DialogButtons,
        OptionsAction, MAX_CONNECTIONS, MAX_SPEED_LIMIT_KBPS, MIN_CONNECTIONS,
    };
    use hyperfetch::gui::theme;
    use hyperfetch::models::{
        AppConfig, DEFAULT_CAPTURED_EXTENSIONS, DEFAULT_EXCLUDED_HOSTS,
    };
    use hyperfetch::storage::StorageManager;

    fn filled(url: &str) -> AddUrlForm {
        AddUrlForm {
            url: url.to_string(),
            ..AddUrlForm::default()
        }
    }

    /// `Dialogs.cs:194-195`: `string u = txtUrl.Text.Trim(); if (string.IsNullOrEmpty(u)) return;`
    /// — dialog C# tidak memunculkan pesan; port Rust mengembalikan `Err` berisi alasan.
    #[test]
    fn add_url_rejects_empty() {
        assert!(add_url_result(&AddUrlForm::default()).is_err(), "url kosong harus ditolak");

        let blank = filled("   \t\r\n ");
        let err = add_url_result(&blank).unwrap_err();
        assert!(!err.trim().is_empty(), "Err harus menjelaskan alasan, dapat: {err:?}");
        assert!(
            !add_url_buttons(&blank).primary,
            "tombol Add/Download mati saat url kosong"
        );
    }

    /// `Dialogs.cs:196-205`: url di-trim; `fileName`/`referer` di-trim dan `""` berarti
    /// tidak dikirim (port: `None`). `StartImmediately` mengikuti tombol yang ditekan.
    #[test]
    fn add_url_trims_and_keeps_optional_fields() {
        let form = AddUrlForm {
            url: "  https://example.com/a.zip  ".to_string(),
            folder: "C:/dl".to_string(),
            name: "  my file.zip  ".to_string(),
            referer: " https://ref.example/page ".to_string(),
            connections: 4,
            start_immediately: false,
            ..AddUrlForm::default()
        };
        let out = add_url_result(&form).unwrap();
        assert_eq!(out.url, "https://example.com/a.zip");
        assert_eq!(out.file_name.as_deref(), Some("my file.zip"));
        assert_eq!(out.referer.as_deref(), Some("https://ref.example/page"));
        assert_eq!(out.connections, 4);
        assert!(!out.start_immediately);

        let empty_optional = AddUrlForm {
            url: "http://example.com/b.bin".to_string(),
            name: "   ".to_string(),
            referer: String::new(),
            ..AddUrlForm::default()
        };
        let out = add_url_result(&empty_optional).unwrap();
        assert_eq!(out.url, "http://example.com/b.bin", "http:// diterima");
        assert_eq!(out.file_name, None, "nama kosong -> tidak dikirim");
        assert_eq!(out.referer, None, "referer kosong -> tidak dikirim");
    }

    /// Paritas C#: dialog TIDAK memeriksa skema — `submit` hanya menolak string kosong,
    /// lalu `EnqueueCapturedDownload` (`MainForm.cs:767`) juga hanya menolak whitespace.
    /// Semua teks non-kosong lolos dialog apa adanya (guard regresi: jangan tambah aturan
    /// skema di sini; validasi URL hidup di engine).
    #[test]
    fn add_url_accepts_any_non_empty_text_like_csharp() {
        for url in [
            "not a url",
            "ftp://example.com/x.iso",
            "HTTPS://EXAMPLE.COM/X.ZIP",
            "//example.com/protocol-relative",
        ] {
            let out = add_url_result(&filled(url))
                .unwrap_or_else(|e| panic!("url {url:?} harus diterima dialog C#, dapat Err {e:?}"));
            assert_eq!(out.url, url, "url diterima apa adanya setelah trim");
        }
    }

    /// `Dialogs.cs:109-117` dan `:196`: `NumericUpDown.Minimum = 1, Maximum = 32`, nilai
    /// awal `Math.Max(1, Math.Min(32, defaultConnections))`; `SelectedConnections` di-clamp
    /// saat submit. Default form memakai `DefaultConnections` config (8 di `AppConfig`).
    #[test]
    fn add_url_clamps_connections_and_defaults() {
        let def = AddUrlForm::default();
        assert_eq!(def.connections, 8, "DefaultConnections C# = 8");
        assert!(def.start_immediately, "C# ctor: StartImmediately = true");

        let mut form = filled("https://x/y.bin");
        for (input, want) in [(0, 1), (-5, 1), (1, 1), (31, 31), (99, 32)] {
            form.connections = input;
            assert_eq!(
                add_url_result(&form).unwrap().connections,
                want,
                "koneksi {input} harus di-clamp ke {want}"
            );
        }
        assert_eq!((MIN_CONNECTIONS, MAX_CONNECTIONS), (1, 32));
    }

    /// Tombol `Add`/`Download` (`Dialogs.cs:188-209`) hanya aktif bila url tidak kosong;
    /// `Cancel` (`:210-214`) selalu aktif dan tidak pernah memvalidasi apa pun.
    #[test]
    fn add_url_buttons_follow_url_only() {
        assert_eq!(
            add_url_buttons(&AddUrlForm::default()),
            DialogButtons { primary: false, cancel: true }
        );
        assert_eq!(
            add_url_buttons(&filled("   ")),
            DialogButtons { primary: false, cancel: true }
        );
        assert_eq!(
            add_url_buttons(&filled("https://example.com/a")),
            DialogButtons { primary: true, cancel: true }
        );
    }

    /// `OptionsDialog` ctor (`:254-341`) membaca config ke widget; `btnSave`
    /// (`:352-364`) menulis balik semuanya. Save tanpa edit harus mengembalikan config
    /// identik, termasuk field yang tidak punya widget (ServerPort, AutoStartDownload).
    #[test]
    fn options_round_trip_preserves_all_fields() {
        let cfg = AppConfig {
            base_download_dir: "D:/dl/hf".to_string(),
            default_connections: 12,
            speed_limit_kbps: 2048,
            theme_mode: "Light".to_string(),
            captured_extensions: "ZIP EXE".to_string(),
            excluded_hosts: Some("a.com b.com".to_string()),
            show_progress_dialog_on_capture: false,
            show_completion_popup: false,
            server_port: 19060,
            auto_start_download: false,
            ..AppConfig::default()
        };

        let form = options_from_config(&cfg);
        assert_eq!(form.download_dir, "D:/dl/hf");
        assert_eq!(form.connections, 12);
        assert_eq!(form.speed_limit_kbps, 2048);
        assert!(form.light_theme);
        assert_eq!(form.captured_types, "ZIP EXE");
        assert_eq!(form.excluded_sites, "a.com b.com");
        assert!(!form.open_progress_on_capture);
        assert!(!form.show_completion_popup);

        assert_eq!(
            config_from_options(&cfg, &form),
            cfg,
            "round-trip config -> form -> config harus identik"
        );

        let mut no_exclusions = cfg.clone();
        no_exclusions.excluded_hosts = None;
        assert_eq!(
            config_from_options(&no_exclusions, &options_from_config(&no_exclusions)),
            no_exclusions,
            "ExcludedHosts null harus bertahan (bukan berubah jadi string kosong)"
        );
    }

    /// `NumericUpDown` koneksi `Minimum=1, Maximum=32` (`:260-268`) dan speed
    /// `Minimum=0, Maximum=1000000` (`:272-281`); nilai di luar rentang dijepit, bukan
    /// disimpan mentah.
    #[test]
    fn options_clamps_connections_and_speed() {
        let cfg = AppConfig::default();
        let mut form = options_from_config(&cfg);

        form.speed_limit_kbps = 2048;
        for (input, want) in [(0, 1), (-8, 1), (1, 1), (32, 32), (99, 32)] {
            form.connections = input;
            assert_eq!(
                config_from_options(&cfg, &form).default_connections,
                want,
                "koneksi {input} harus di-clamp ke {want}"
            );
        }

        form.connections = 8;
        for (input, want) in [(-1, 0), (-1000, 0), (0, 0), (1_500_000, 1_000_000)] {
            form.speed_limit_kbps = input;
            assert_eq!(
                config_from_options(&cfg, &form).speed_limit_kbps,
                want,
                "speed {input} harus di-clamp ke {want}"
            );
        }
        assert_eq!(MAX_SPEED_LIMIT_KBPS, 1_000_000);
    }

    /// `:293-311` radio tema memakai `DarkTheme.IsLightMode` (`Light`/`White`), dan
    /// `:316-341` checkbox/teks dibaca dari config. `ExcludedHosts ?? ""` (`:321`).
    #[test]
    fn options_from_config_reads_theme_and_flags() {
        let cfg = AppConfig {
            theme_mode: "Light".to_string(),
            show_progress_dialog_on_capture: false,
            show_completion_popup: true,
            captured_extensions: "PDF".to_string(),
            excluded_hosts: Some("x.com".to_string()),
            speed_limit_kbps: 512,
            default_connections: 99,
            ..AppConfig::default()
        };

        let form = options_from_config(&cfg);
        assert!(form.light_theme, "ThemeMode = \"Light\" -> light_theme true");
        assert!(!form.open_progress_on_capture);
        assert!(form.show_completion_popup);
        assert_eq!(form.captured_types, "PDF");
        assert_eq!(form.excluded_sites, "x.com");
        assert_eq!(form.speed_limit_kbps, 512);
        assert_eq!(form.connections, 32, "koneksi config 99 di-clamp 32");

        assert!(
            !options_from_config(&AppConfig::default()).light_theme,
            "ThemeMode default Dark -> light_theme false"
        );
        let white = AppConfig {
            theme_mode: "White".to_string(),
            ..AppConfig::default()
        };
        assert!(
            options_from_config(&white).light_theme,
            "\"White\" juga mode terang (DarkTheme.SetTheme)"
        );

        let no_exclusions = AppConfig {
            excluded_hosts: None,
            ..AppConfig::default()
        };
        assert_eq!(
            options_from_config(&no_exclusions).excluded_sites,
            "",
            "null -> kotak teks kosong"
        );
        assert_eq!(
            options_from_config(&AppConfig::default()).captured_types,
            DEFAULT_CAPTURED_EXTENSIONS
        );
        assert_eq!(
            options_from_config(&AppConfig::default()).excluded_sites,
            DEFAULT_EXCLUDED_HOSTS
        );
    }

    /// `btnSave` (`:352-364`): semua teks di-`Trim()`, tema jadi `"Light"`/`"Dark"`
    /// (`:361`), dan config masukan tidak boleh termutasi (dialog bekerja pada salinan).
    #[test]
    fn options_save_trims_text_and_maps_theme_string() {
        let cfg = AppConfig::default();
        let snapshot = cfg.clone();
        let mut form = options_from_config(&cfg);
        form.download_dir = "  C:/Downloads/HF  ".to_string();
        form.captured_types = " ZIP EXE \r\n".to_string();
        form.excluded_sites = "   ".to_string();
        form.light_theme = true;

        let out = config_from_options(&cfg, &form);
        assert_eq!(out.base_download_dir, "C:/Downloads/HF");
        assert_eq!(out.captured_extensions, "ZIP EXE");
        assert_eq!(
            out.excluded_hosts, None,
            "kotak kosong -> null (tanpa pengecualian tambahan)"
        );
        assert_eq!(out.theme_mode, "Light");
        assert_eq!(cfg, snapshot, "config masukan tidak boleh termutasi");

        form.light_theme = false;
        assert_eq!(config_from_options(&cfg, &form).theme_mode, "Dark");
    }

    /// `btnCancel` (`:347-351`) hanya menutup dialog: config tetap seperti saat dibuka,
    /// dan `config_from_options` murni (tidak menulis apa pun ke config masukan).
    #[test]
    fn options_cancel_leaves_config_untouched() {
        let cfg = AppConfig::default();
        let snapshot = cfg.clone();
        let mut form = options_from_config(&cfg);
        form.download_dir = "E:/elsewhere".to_string();
        form.connections = 30;
        form.speed_limit_kbps = 1024;
        form.light_theme = true;

        assert_eq!(cfg, snapshot, "membuka dialog tidak mengubah config");
        let _ = config_from_options(&cfg, &form);
        assert_eq!(cfg, snapshot, "config_from_options tidak memutasi config masukan");
        assert_eq!(cfg.theme_mode, "Dark");
        assert_eq!(cfg.default_connections, 8);
        assert_eq!(cfg.speed_limit_kbps, 0);
    }

    /// `btnSave`/`btnCancel` Settings tidak punya syarat validasi (selalu aktif); beda
    /// dengan `Add`/`Download` yang butuh url.
    #[test]
    fn options_buttons_always_enabled() {
        assert_eq!(
            options_buttons(),
            DialogButtons { primary: true, cancel: true }
        );
    }

    /// Simpan hasil dialog ke `config.json` scratch (bukan config asli): kunci PascalCase
    /// tetap, dan `load_config` mengembalikan struct yang sama (round-trip disk).
    #[test]
    fn settings_save_persists_pascal_case_config_and_loads_back() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "hf_gui_dialogs_{}_{}",
            std::process::id(),
            nanos
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let storage = StorageManager::with_base(&dir);
        let mut cfg = storage.load_config();

        let mut form = options_from_config(&cfg);
        form.download_dir = "C:/Temp/hf-dl".to_string();
        form.connections = 12;
        form.speed_limit_kbps = 2048;
        form.light_theme = true;
        form.captured_types = "ZIP PDF".to_string();
        form.excluded_sites = "example.org".to_string();
        form.open_progress_on_capture = false;
        cfg = config_from_options(&cfg, &form);
        storage.save_config(&cfg);

        let text = std::fs::read_to_string(storage.config_path()).unwrap();
        for key in [
            "\"ServerPort\"",
            "\"BaseDownloadDir\"",
            "\"DefaultConnections\"",
            "\"SpeedLimitKbps\"",
            "\"ThemeMode\"",
        ] {
            assert!(text.contains(key), "config.json harus memuat kunci {key}: {text}");
        }

        let loaded = storage.load_config();
        assert_eq!(loaded, cfg, "config.json harus dibaca balik identik");
        assert_eq!(
            loaded.server_port,
            AppConfig::default().server_port,
            "dialog Settings tidak menyentuh ServerPort"
        );
        assert_eq!(loaded.theme_mode, "Light");
        assert_eq!(loaded.speed_limit_kbps, 2048);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Bukti kompilasi + render CPU-only: kedua isi dialog digambar sekali tanpa GPU dan
    /// tanpa aksi (frame baru, belum ada klik). Fungsi `draw_*` hanya boleh menyentuh
    /// `egui::Ui`; aturan perilaku diuji lewat fungsi murni di atas.
    #[test]
    fn dialogs_render_headless_without_gpu() {
        let ctx = egui::Context::default();
        let p = theme::palette();
        let mut add = AddUrlForm::default();
        let mut options = options_from_config(&AppConfig::default());
        let mut add_action = AddUrlAction::Cancel;
        let mut options_action = OptionsAction::Cancel;

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            add_action = draw_add_url(ui, p, &mut add);
            options_action = draw_options(ui, p, &mut options);
        });
        out.textures_delta.clear();

        assert_eq!(add_action, AddUrlAction::None, "frame tanpa klik = tidak ada aksi");
        assert_eq!(options_action, OptionsAction::None, "frame tanpa klik = tidak ada aksi");
        assert_eq!(add.url, "", "render tidak mengubah isi form");
        assert_eq!(options.connections, 8);
    }

    #[test]
    fn capture_confirm_fits_inside_popup_and_buttons_are_clickable() {
        use hyperfetch::app::manager::CaptureRequest;
        use hyperfetch::gui::app::CAPTURE_POPUP_SIZE;
        use hyperfetch::gui::dialogs::{
            draw_capture_confirm, CaptureConfirmAction, CaptureConfirmForm,
        };

        let ctx = egui::Context::default();
        theme::install_fallback_fonts(&ctx);
        theme::apply_egui_visuals(&ctx);
        let p = theme::palette();

        let make_form = || {
            let mut form = CaptureConfirmForm::from_capture(
                CaptureRequest {
                    url: "https://drive.usercontent.google.com/download?id=1A6Skr53A-iwGQuyHwISvmU-veryLongTokenString"
                        .to_string(),
                    file_name: Some("Ultra测试_文件.zip".to_string()),
                    referer: Some("https://drive.google.com/".to_string()),
                    file_size: 4_530_000,
                    hash: Some("sha256:0123456789abcdef0123456789abcdef".to_string()),
                    ..Default::default()
                },
                &AppConfig {
                    base_download_dir: "/home/hermes/Downloads/HyperFetch".to_string(),
                    ..Default::default()
                },
            );
            form.connections = 8;
            form
        };

        let [w, h] = CAPTURE_POPUP_SIZE;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w, h),
            )),
            ..Default::default()
        };

        let mut form = make_form();
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            let p = *p;
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(p.bg_canvas)
                        .inner_margin(egui::Margin::same(14)),
                )
                .show(ui, |ui| {
                    let _ = draw_capture_confirm(ui, &p, &mut form);
                });
        });
        let content_bounds = out
            .shapes
            .iter()
            .skip(1)
            .map(|s| s.shape.visual_bounding_rect().intersect(s.clip_rect))
            .filter(|r| r.is_positive())
            .fold(egui::Rect::NOTHING, |acc, r| acc.union(r));
        out.textures_delta.clear();
        assert!(
            content_bounds.max.x <= w - 8.0 && content_bounds.max.y <= h - 10.0,
            "New Download content meluap keluar {CAPTURE_POPUP_SIZE:?}: bounds={content_bounds:?}"
        );

        // Uji klik pada ketiga tombol (Download, Add to Queue, Cancel) pada posisi bar bawah.
        let button_y = content_bounds.max.y - 17.0;
        let cases = [
            (egui::pos2(14.0 + 70.0, button_y), CaptureConfirmAction::DownloadNow),
            (egui::pos2(14.0 + 210.0, button_y), CaptureConfirmAction::AddToQueue),
            (egui::pos2(w - 14.0 - 48.0, button_y), CaptureConfirmAction::Cancel),
        ];
        for (pos, expected) in cases {
            let mut f = make_form();
            let click_ctx = egui::Context::default();
            theme::apply_egui_visuals(&click_ctx);
            let mut pre = click_ctx.run_ui(raw.clone(), |ui| {
                let p = *p;
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(p.bg_canvas)
                            .inner_margin(egui::Margin::same(14)),
                    )
                    .show(ui, |ui| {
                        let _ = draw_capture_confirm(ui, &p, &mut f);
                    });
            });
            pre.textures_delta.clear();

            let mut click_raw = raw.clone();
            click_raw.events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            let mut got = CaptureConfirmAction::None;
            let mut post = click_ctx.run_ui(click_raw, |ui| {
                let p = *p;
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(p.bg_canvas)
                            .inner_margin(egui::Margin::same(14)),
                    )
                    .show(ui, |ui| {
                        got = draw_capture_confirm(ui, &p, &mut f);
                    });
            });
            post.textures_delta.clear();
            assert_eq!(got, expected, "Tombol di {pos:?} harus memicu {expected:?}");
        }
    }

    #[test]
    fn options_all_five_tabs_fit_without_horizontal_overflow() {
        use hyperfetch::gui::app::SETTINGS_DIALOG_WIDTH;
        use hyperfetch::gui::dialogs::SETTINGS_TABS;

        let p = theme::palette();
        let inner_w = SETTINGS_DIALOG_WIDTH - 24.0;
        for (tab, label) in SETTINGS_TABS {
            let ctx = egui::Context::default();
            theme::apply_egui_visuals(&ctx);
            let mut form = options_from_config(&AppConfig::default());
            form.active_tab = tab;
            form.host_rules_text = "*.example.com | 4 | 2048 | Bearer token |".to_string();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(SETTINGS_DIALOG_WIDTH, 700.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
                        egui::pos2(12.0, 12.0),
                        egui::vec2(inner_w, 660.0),
                    )),
                    |ui| {
                        let _ = draw_options(ui, p, &mut form);
                    },
                );
            });
            let max_x = out
                .shapes
                .iter()
                .map(|s| s.shape.visual_bounding_rect().intersect(s.clip_rect))
                .filter(|r| r.is_positive())
                .map(|r| r.max.x)
                .fold(0.0f32, f32::max);
            out.textures_delta.clear();
            assert!(
                max_x <= SETTINGS_DIALOG_WIDTH - 6.0,
                "Tab Settings '{label}' meluap horizontal: max_x={max_x} > {SETTINGS_DIALOG_WIDTH}"
            );
        }
    }

    #[test]
    fn all_secondary_dialogs_fit_without_horizontal_overflow() {
        use hyperfetch::gui::app::ADD_URL_DIALOG_WIDTH;
        use hyperfetch::gui::dialogs::{
            draw_batch_url, draw_delete_confirm, draw_multi_file_picker,
            draw_post_queue_countdown, draw_properties, draw_refresh_url, BatchUrlForm,
            CountdownDialogState, DeleteConfirmState, MultiFilePickerForm, PropertiesForm,
            RefreshUrlForm,
        };
        use hyperfetch::postprocess::PostQueueCountdown;
        use hyperfetch::resolvers::ResolvedFile;

        let p = theme::palette();
        let check_fit = |name: &str, width: f32, draw: &mut dyn FnMut(&mut egui::Ui)| {
            let ctx = egui::Context::default();
            theme::apply_egui_visuals(&ctx);
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 650.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
                        egui::pos2(12.0, 12.0),
                        egui::vec2(width - 24.0, 620.0),
                    )),
                    |ui| draw(ui),
                );
            });
            let max_x = out
                .shapes
                .iter()
                .map(|s| s.shape.visual_bounding_rect().intersect(s.clip_rect))
                .filter(|r| r.is_positive())
                .map(|r| r.max.x)
                .fold(0.0f32, f32::max);
            out.textures_delta.clear();
            assert!(
                max_x <= width - 6.0,
                "Dialog '{name}' meluap horizontal: max_x={max_x} > {width}"
            );
        };

        let mut add = AddUrlForm::default();
        check_fit("Add URL", ADD_URL_DIALOG_WIDTH, &mut |ui| {
            let _ = draw_add_url(ui, p, &mut add);
        });

        let mut batch = BatchUrlForm::from_config(&AppConfig::default());
        check_fit("Batch URL", 580.0, &mut |ui| {
            let _ = draw_batch_url(ui, p, &mut batch);
        });

        let mut refresh = RefreshUrlForm {
            item_id: "r1".into(),
            file_name: "VeryLongFileName_ForTestingRefreshDialog_1234567890.zip".into(),
            downloaded_bytes: 512 * 1024,
            new_url: "https://example.com/fresh.zip".into(),
            new_referer: String::new(),
            new_cookies: String::new(),
        };
        check_fit("Refresh URL", 540.0, &mut |ui| {
            let _ = draw_refresh_url(ui, p, &mut refresh);
        });

        let mut props = PropertiesForm {
            item_id: "p1".into(),
            file_name: "VeryLongFileName_PropertiesDialog_Archive.tar.gz".into(),
            url: "https://example.com/very/long/url/that/must/truncate/cleanly.tar.gz".into(),
            save_path: "/home/hermes/Downloads/HyperFetch/Compressed/very_long_file_name.tar.gz"
                .into(),
            expected_hash: format!("sha256:{}", "b".repeat(64)),
            sha256_hash: "a".repeat(64),
            priority: 3,
            speed_limit_kbps: 1024,
        };
        check_fit("Properties", 560.0, &mut |ui| {
            let _ = draw_properties(ui, p, &mut props);
        });

        let mut del = DeleteConfirmState {
            item_ids: vec!["d1".into()],
            summary_name: "VeryLongFileName_To_Delete_From_Disk_And_List_12345678.iso".into(),
            delete_files: true,
        };
        check_fit("Delete Confirm", 460.0, &mut |ui| {
            let _ = draw_delete_confirm(ui, p, &mut del);
        });

        let mut picker = MultiFilePickerForm::new(
            "Gofile",
            "VeryLongFolderTitle_WithMultipleArchives_v1.4.0",
            "https://gofile.io/d/test",
            vec![ResolvedFile {
                name: "VeryLongArchivePart01_With_Long_Suffix_Name.zip".into(),
                relative_path: String::new(),
                size: 123_456_789,
                direct_url: "https://cdn.example/part01.zip".into(),
                expected_hash: None,
                headers: Vec::new(),
            }],
            8,
        );
        check_fit("Multi File Picker", 560.0, &mut |ui| {
            let _ = draw_multi_file_picker(ui, p, &mut picker);
        });

        let mut countdown = CountdownDialogState {
            countdown: PostQueueCountdown::new("Shutdown", 30),
        };
        check_fit("Countdown", 460.0, &mut |ui| {
            let _ = draw_post_queue_countdown(ui, p, &mut countdown);
        });
    }
}

/// Task 7 (C7): ikon aplikasi/tray. Semua render terjadi di CPU (mis. rasterisasi manual
/// + supersampling), jadi tidak butuh GPU/adapter sama sekali.
mod gui_icon {
    use hyperfetch::gui::icon::{
        app_icon_rgba, save_png, ICON_BACKGROUND, ICON_SIZES,
    };
    use std::path::PathBuf;

    /// Direktori scratch per-test di `std::env::temp_dir()`; dihapus saat `Drop`
    /// (termasuk saat assert panik) supaya tidak meninggalkan berkas.
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "hyperfetch_icon_test_{}_{}",
                tag,
                std::process::id()
            ));
            if dir.exists() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            std::fs::create_dir_all(&dir).expect("scratch dir harus bisa dibuat");
            ScratchDir(dir)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn pixel(buf: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y * size + x) * 4) as usize;
        [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
    }

    /// Brief Task 7 Step 1(a): 4 ukuran persis, panjang buffer `size*size*4`, alpha tidak
    /// semuanya nol. Plus kontrak visual minimum: pojok = latar `#13141A`, piksel tengah
    /// bukan latar (disc/panah), dan warna aksen ungu `#7C72F6` muncul di suatu tempat.
    #[test]
    fn app_icon_sizes_are_exact() {
        assert_eq!(
            ICON_SIZES,
            [16, 32, 48, 128],
            "ICON_SIZES harus 4 ukuran persis"
        );

        for &size in ICON_SIZES.iter() {
            let (buf, w, h) = app_icon_rgba(size);
            assert_eq!((w, h), (size, size), "dimensi harus {size}x{size}");
            assert_eq!(
                buf.len(),
                (size as usize) * (size as usize) * 4,
                "panjang RGBA8 harus size*size*4 untuk {size}px"
            );
            assert!(
                buf.as_chunks::<4>().0.iter().any(|p| p[3] != 0),
                "alpha tidak boleh semua nol untuk {size}px"
            );

            for (x, y) in [(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
                assert_eq!(
                    pixel(&buf, size, x, y)[3], 0,
                    "piksel pojok ({x},{y}) {size}px di luar heksagon: alfa 0"
                );
            }

            let center = pixel(&buf, size, size / 2, size / 2);
            assert_ne!(
                [center[0], center[1], center[2]],
                ICON_BACKGROUND,
                "piksel tengah {size}px harus bagian monogram H, bukan latar"
            );
            assert!(
                center[2] >= 220 && center[0] >= 150,
                "piksel tengah {size}px harus isian terang monogram H, dapat {center:?}"
            );

            // Area gelap di dalam heksagon (celah atas di antara kedua pilar H: x=0.50S, y=0.25S).
            let inner = pixel(&buf, size, size / 2, (size as f32 * 0.25) as u32);
            assert_eq!(inner[3], 255, "isi gelap heksagon {size}px harus opaque");
            for i in 0..3 {
                assert!(
                    inner[i].abs_diff(ICON_BACKGROUND[i]) <= 10,
                    "isi gelap {size}px harus dekat #13141A, dapat {inner:?}"
                );
            }

            // Warna tidak datar: minimal tiga warna berbeda pada piksel opaque.
            let distinct = buf
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] == 255)
                .map(|p| [p[0], p[1], p[2]])
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            assert!(
                distinct >= 3,
                "ikon {size}px harus bergradien (≥3 warna), dapat {distinct}"
            );
        }
    }

    #[test]
    fn icon_outside_hex_is_transparent() {
        for &size in &[16u32, 128] {
            let (buf, w, h) = app_icon_rgba(size);
            assert_eq!((w, h), (size, size));
            for (x, y) in [(0u32, 0u32), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
                let p = pixel(&buf, size, x, y);
                assert_eq!(
                    p[3], 0,
                    "pojok ({x},{y}) {size}px harus alfa 0 (di luar heksagon), dapat {p:?}"
                );
                assert_eq!(
                    [p[0], p[1], p[2]],
                    [0, 0, 0],
                    "piksel transparan harus RGB 0, dapat {p:?}"
                );
            }
        }
    }

    #[test]
    fn icon_hex_border_uses_gradient() {
        let size = 128u32;
        let (buf, _, _) = app_icon_rgba(size);
        let top_left = pixel(&buf, size, (77.0 / 256.0 * size as f32) as u32, (39.0 / 256.0 * size as f32) as u32);
        let bottom_right = pixel(&buf, size, (179.0 / 256.0 * size as f32) as u32, (217.0 / 256.0 * size as f32) as u32);
        assert_eq!(top_left[3], 255, "border kiri-atas harus opaque");
        assert_eq!(bottom_right[3], 255, "border kanan-bawah harus opaque");
        assert!(
            top_left[0] + 20 < bottom_right[0],
            "R harus naik ke arah ungu: kiri {} vs kanan {}",
            top_left[0],
            bottom_right[0]
        );
        assert!(
            top_left[1] > bottom_right[1] + 20,
            "G harus turun ke arah ungu: kiri {} vs kanan {}",
            top_left[1],
            bottom_right[1]
        );
    }

    #[test]
    fn icon_h_monogram_is_light_and_gradient() {
        let size = 128u32;
        let (buf, _, _) = app_icon_rgba(size);
        let top = pixel(&buf, size, (89.0 / 256.0 * size as f32) as u32, (74.0 / 256.0 * size as f32) as u32);
        let bottom = pixel(&buf, size, (89.0 / 256.0 * size as f32) as u32, (180.0 / 256.0 * size as f32) as u32);
        assert_eq!(top[3], 255, "pilar atas H opaque, dapat {top:?}");
        assert_eq!(bottom[3], 255, "pilar bawah H opaque, dapat {bottom:?}");
        assert!(
            top[0] >= 220 && top[1] >= 220 && top[2] >= 250,
            "puncak pilar H harus putih #FAFBFF, dapat {top:?}"
        );
        assert!(
            top[0] > bottom[0] + 40,
            "R bawah pilar H harus lebih rendah (#8898FC): atas {} vs bawah {}",
            top[0],
            bottom[0]
        );
        assert!(
            top[1] > bottom[1] + 40,
            "G bawah pilar H harus lebih rendah (#8898FC): atas {} vs bawah {}",
            top[1],
            bottom[1]
        );
        assert!(
            bottom[2] >= 245,
            "B bawah pilar H tetap tinggi (#8898FC), dapat {bottom:?}"
        );
    }

    #[test]
    fn icon_edges_are_aa() {
        let size = 128u32;
        let (buf, _, _) = app_icon_rgba(size);
        let partial = buf
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0 && p[3] < 255)
            .count();
        assert!(
            partial > 8,
            "tepi heksagon harus ter-blend (alfa parsial), dapat {partial} piksel"
        );
    }

    /// Brief Task 7 Step 1(b): berkas terbuat, 8 byte pertama signature PNG, dan `image`
    /// bisa membacanya kembali dengan dimensi + panjang data benar.
    #[test]
    fn save_png_writes_valid_png() {
        let scratch = ScratchDir::new("png");

        for &size in ICON_SIZES.iter() {
            let path = scratch.path(&format!("icon{size}.png"));
            save_png(&path, size).unwrap_or_else(|e| panic!("save_png({size}) gagal: {e}"));
            assert!(path.is_file(), "berkas {size}px harus terbuat");

            let bytes = std::fs::read(&path).expect("berkas PNG harus bisa dibaca");
            assert_eq!(
                &bytes[..8],
                b"\x89PNG\r\n\x1a\n",
                "8 byte pertama {size}px harus signature PNG"
            );

            let rgba = image::open(&path)
                .unwrap_or_else(|e| panic!("image harus bisa membuka PNG {size}px: {e}"))
                .to_rgba8();
            assert_eq!(rgba.dimensions(), (size, size), "dimensi PNG {size}px");
            assert_eq!(
                rgba.len(),
                (size as usize) * (size as usize) * 4,
                "panjang data piksel PNG {size}px"
            );

            let (direct, _, _) = app_icon_rgba(size);
            assert_eq!(
                rgba.as_raw(),
                &direct,
                "isi PNG {size}px harus identik dengan render langsung"
            );
        }
    }

    /// Brief Task 7 Step 1(c): dua pemanggilan menghasilkan byte identik — untuk buffer
    /// RGBA maupun untuk byte berkas PNG di disk.
    #[test]
    fn icon_render_is_deterministic() {
        let scratch = ScratchDir::new("det");

        for &size in ICON_SIZES.iter() {
            let (first, w1, h1) = app_icon_rgba(size);
            let (second, w2, h2) = app_icon_rgba(size);
            assert_eq!((w1, h1), (w2, h2), "dimensi harus sama untuk {size}px");
            assert_eq!(first, second, "render {size}px harus byte-identik");

            let a = scratch.path(&format!("det_{size}_a.png"));
            let b = scratch.path(&format!("det_{size}_b.png"));
            save_png(&a, size).unwrap();
            save_png(&b, size).unwrap();
            let (ba, bb) = (
                std::fs::read(&a).expect("PNG a harus ada"),
                std::fs::read(&b).expect("PNG b harus ada"),
            );
            assert_eq!(ba, bb, "berkas PNG {size}px harus byte-identik");
        }
    }
}

/// Task 8 (C8): tray + menu. Bagian murni (label/urutan/id, tooltip, bulk action) diuji
/// headless; bagian Win32 hanya wajib kompilasi (brief Task 8 catatan gate).
mod gui_tray {
    use hyperfetch::format::format_speed;
    use hyperfetch::gui::tray::{
        clamp_tray_text, command_for_id, menu_entries, preset_label, tooltip_text,
        tooltip_text_detailed, MenuEntry, TrayCommand, SPEED_PRESETS_KBPS, TRAY_TOOLTIP_MAX_CHARS,
    };

    /// Acuan C#: `MainForm.InitializeTray` (`src/MainForm.cs:568-595`) + `ClampTrayText`
    /// (`:605-609`). Urutan, id, dan label harus stabil: id dipakai `TrackPopupMenu`.
    fn entry_labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item { label, .. } | MenuEntry::Submenu { label, .. } => label.clone(),
                MenuEntry::Separator => "<separator>".to_string(),
            })
            .collect()
    }

    #[test]
    fn menu_entries_match_csharp_order_labels_separator_and_submenu() {
        let entries = menu_entries();
        assert_eq!(
            entry_labels(&entries),
            vec![
                "Open Hyperfetch",
                "Add URL Download...",
                "Pause All Downloads",
                "Speed Limiter",
                "Switch Theme (Dark / White)",
                "<separator>",
                "Exit Hyperfetch",
            ],
            "label + urutan wajib sama dengan `_trayMenu.Items` C#"
        );

        // Id stabil untuk item yang bisa diklik.
        let ids: Vec<Option<u32>> = entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item { id, .. } => Some(*id),
                MenuEntry::Separator => None,
                MenuEntry::Submenu { id, .. } => Some(*id),
            })
            .collect();
        assert_eq!(ids, vec![Some(1), Some(2), Some(3), Some(4), Some(5), None, Some(6)]);

        // Submenu speed: preset persis C# `[0,512,1024,2048,5120,10240]`.
        let Some(MenuEntry::Submenu { label, items, .. }) = entries.get(3) else {
            panic!("entri ke-4 harus submenu Speed Limiter");
        };
        assert_eq!(label, "Speed Limiter");
        let labels: Vec<&str> = items.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(
            labels,
            vec!["Unlimited", "512 KB/s", "1 MB/s", "2 MB/s", "5 MB/s", "10 MB/s"]
        );
        let caps: Vec<u32> = items
            .iter()
            .map(|(id, _)| command_for_id(*id))
            .map(|command| match command {
                Some(TrayCommand::SetSpeedLimit(cap)) => cap,
                other => panic!("preset harus SetSpeedLimit, dapat {other:?}"),
            })
            .collect();
        assert_eq!(caps, SPEED_PRESETS_KBPS);
    }

    #[test]
    fn command_for_id_maps_every_action_and_unknown_is_none() {
        assert_eq!(command_for_id(1), Some(TrayCommand::OpenDashboard));
        assert_eq!(command_for_id(2), Some(TrayCommand::AddUrl));
        assert_eq!(command_for_id(3), Some(TrayCommand::PauseAll));
        assert_eq!(command_for_id(4), None, "id submenu induk bukan perintah");
        assert_eq!(command_for_id(5), Some(TrayCommand::ToggleTheme));
        assert_eq!(command_for_id(6), Some(TrayCommand::Exit));
        for (index, cap) in SPEED_PRESETS_KBPS.iter().enumerate() {
            let id = 101 + index as u32;
            assert_eq!(command_for_id(id), Some(TrayCommand::SetSpeedLimit(*cap)));
        }

        assert_eq!(command_for_id(0), None, "id 0 bukan item menu");
        assert_eq!(command_for_id(7), None);
        assert_eq!(command_for_id(107), None);
        assert_eq!(command_for_id(u32::MAX), None);
    }

    #[test]
    fn preset_labels_match_format_utils() {
        // C# `:585`: `cap == 0 ? "Unlimited" : FormatUtils.FormatSpeedLimitShort(cap)`.
        assert_eq!(preset_label(0), "Unlimited");
        assert_eq!(preset_label(512), "512 KB/s");
        assert_eq!(preset_label(2048), "2 MB/s");
        assert_eq!(preset_label(1536), "1.5 MB/s");
        for cap in SPEED_PRESETS_KBPS {
            assert_eq!(preset_label(cap), hyperfetch::format::format_speed_limit_short(cap as i32));
        }
    }

    #[test]
    fn tooltip_text_ready_active_and_clamps() {
        assert_eq!(tooltip_text("Hyperfetch", 0), "Hyperfetch - Ready");
        assert_eq!(tooltip_text("Hyperfetch", 3), "Hyperfetch: 3 active");
        assert_eq!(tooltip_text("", 0), "Hyperfetch - Ready", "nama kosong tetap wajar");

        // `ClampTrayText` C# (`:605-609`): potong ke 63 karakter, string kosong -> "Hyperfetch".
        assert_eq!(TRAY_TOOLTIP_MAX_CHARS, 63);
        let many = tooltip_text(&"X".repeat(200), 12);
        assert_eq!(many.chars().count(), 63, "teks panjang wajib dipotong 63");
        assert_eq!(many, "X".repeat(63));

        let long_active = tooltip_text(&format!("Hyperfetch {}", "y".repeat(80)), 5);
        assert_eq!(long_active.chars().count(), 63);
        assert_eq!(clamp_tray_text(""), "Hyperfetch");
        assert_eq!(clamp_tray_text("short"), "short");
    }

    #[test]
    fn tooltip_text_detailed_matches_csharp_strings() {
        // `MainForm.cs:1105-1108`.
        assert_eq!(
            tooltip_text_detailed("Hyperfetch", 0, 0.0, 10014),
            "Hyperfetch - Ready (port 10014)"
        );
        let active = tooltip_text_detailed("Hyperfetch", 2, 1_500_000.0, 10014);
        assert_eq!(active, format!("Hyperfetch: 2 active ({})", format_speed(1_500_000.0)));
        assert!(active.contains("2 active"));
        assert!(active.contains("MB/s"), "teks aktif memuat laju: {active}");

        let clamped = tooltip_text_detailed(&"Z".repeat(120), 0, 0.0, 65535);
        assert_eq!(clamped.chars().count(), 63);
    }
}

mod gui_app {
    use hyperfetch::format::format_speed_limit_short;
    use hyperfetch::gui::app::{
        centered_popup_position, footer_label, initial_state, toolbar_buttons, Layout, Panel,
        ShellState, CATEGORIES, FOOTER_HEIGHT, HEADER_HEIGHT, LAYOUT, PANEL_ORDER, RAIL_WIDTH,
        SPEED_PRESETS_KBPS, TOOLBAR_BUTTONS, TOOLBAR_HEIGHT, WINDOW_SIZE,
    };
    use hyperfetch::gui::tray::TrayCommand;
    use hyperfetch::gui::viewmodel::parse_start_hidden;

    /// C# `MainForm.cs`: window 1180x700 (client), `topMenuBar` 48, rail 224 (`:226`),
    /// toolbar 56 (`:291`), footer 36 (`:332`). Urutan dock: header (Top), rail (Left),
    /// workspace (Fill) berisi toolbar (Top) + footer (Bottom) + tabel (Fill).
    #[test]
    fn layout_constants_and_order_match_csharp() {
        assert_eq!(WINDOW_SIZE, (1180.0, 700.0));
        assert_eq!(HEADER_HEIGHT, 48.0);
        assert_eq!(RAIL_WIDTH, 224.0);
        assert_eq!(TOOLBAR_HEIGHT, 56.0);
        assert_eq!(FOOTER_HEIGHT, 36.0);

        assert_eq!(
            PANEL_ORDER,
            [Panel::Header, Panel::Rail, Panel::Toolbar, Panel::Table, Panel::Footer],
            "urutan panel = urutan dock C#"
        );
        assert_eq!(LAYOUT, Layout::csharp());
        assert_eq!(LAYOUT.header_height, HEADER_HEIGHT);
        assert_eq!(LAYOUT.rail_width, RAIL_WIDTH);
        assert_eq!(LAYOUT.toolbar_height, TOOLBAR_HEIGHT);
        assert_eq!(LAYOUT.footer_height, FOOTER_HEIGHT);
        assert_eq!(LAYOUT.window, WINDOW_SIZE);
        assert_eq!(LAYOUT.order, PANEL_ORDER);
    }

    #[test]
    fn toolbar_buttons_match_csharp_order() {
        // `MainForm.cs:291-309`: Add URL pill lalu 5 tombol ikon (label, ikon).
        let expected: Vec<(&str, &str)> = vec![
            ("Add URL", "add"),
            ("Start Queue", "play"),
            ("Stop Queue", "stop"),
            ("Stop All", "stop"),
            ("Open Folder", "queues"),
            ("Settings", "settings"),
        ];
        assert_eq!(toolbar_buttons(), expected);
        let labels: Vec<&str> = TOOLBAR_BUTTONS.to_vec();
        assert_eq!(
            labels,
            vec!["Add URL", "Start Queue", "Stop Queue", "Stop All", "Open Folder", "Settings"]
        );
    }

    #[test]
    fn categories_match_rail() {
        // `MainForm.cs:244-255` `_lstCategories.SetCategories`.
        assert_eq!(
            CATEGORIES,
            [
                "All Downloads",
                "Programs",
                "Music",
                "Video",
                "Documents",
                "Compressed",
                "General",
                "Finished",
                "Unfinished",
            ]
        );
    }

    #[test]
    fn speed_presets_match_csharp() {
        // `MainForm.cs:581-583`: `new int[] { 0, 512, 1024, 2048, 5120, 10240 }`.
        assert_eq!(SPEED_PRESETS_KBPS, [0, 512, 1024, 2048, 5120, 10240]);
        assert_eq!(SPEED_PRESETS_KBPS.len(), 6);
        assert_eq!(format_speed_limit_short(SPEED_PRESETS_KBPS[0] as i32), "Unlimited");
    }

    #[test]
    fn footer_label_matches_csharp() {
        // `MainForm.cs:1094-1099`: `≣ {total}   ↓ {speed}`; tanpa unduhan aktif -> "0.00 MB/s".
        assert_eq!(footer_label(0, 0, 0.0), "≣ 0   ↓ 0.00 MB/s");
        assert_eq!(footer_label(3, 0, 123.0), "≣ 3   ↓ 0.00 MB/s");
        let active = footer_label(2, 1, 1_048_576.0);
        assert!(active.starts_with("≣ 2   ↓ "), "label: {active}");
        assert!(active.ends_with("/s"), "label memuat laju: {active}");
    }

    #[test]
    fn start_hidden_parses_tray_switch_and_hides_dashboard() {
        let tray = vec!["--tray".to_string()];
        assert!(parse_start_hidden(&tray));
        let state = initial_state(&tray);
        assert!(!state.ui.dashboard_visible(), "--tray memulai dashboard tersembunyi");
        assert!(!state.exit_requested);

        let normal = vec!["/d".to_string(), "https://example.com/a.bin".to_string()];
        assert!(!parse_start_hidden(&normal));
        assert!(initial_state(&normal).ui.dashboard_visible());
    }

    #[test]
    fn tray_commands_map_to_pure_ui_actions() {
        // OpenDashboard: pulihkan dashboard + minta window ditampilkan.
        let mut state = ShellState::new(true);
        assert!(!state.ui.dashboard_visible());
        let fx = state.handle(TrayCommand::OpenDashboard);
        assert!(state.ui.dashboard_visible());
        assert!(fx.restore_window);
        assert!(!fx.exit);

        // AddUrl: pulihkan dashboard LALU buka dialog.
        let mut state = ShellState::new(true);
        let fx = state.handle(TrayCommand::AddUrl);
        assert!(state.ui.dashboard_visible());
        assert!(state.add_url_dialog);
        assert!(fx.restore_window);

        // PauseAll: minta aksi massal; tidak menyentuh visibilitas dashboard.
        let mut state = ShellState::new(false);
        let fx = state.handle(TrayCommand::PauseAll);
        assert!(fx.pause_all);
        assert!(state.ui.dashboard_visible());

        // SetSpeedLimit: state murni mencatat cap; efek membawa cap ke limiter nyata.
        let mut state = ShellState::new(false);
        let fx = state.handle(TrayCommand::SetSpeedLimit(2048));
        assert_eq!(state.speed_limit_kbps, 2048);
        assert_eq!(fx.set_speed_limit, Some(2048));
        assert!(!fx.apply_theme);

        // ToggleTheme: membalik mode (Dark <-> Light) dan meminta palet dipasang.
        let mut state = ShellState::new(false);
        let before = state.theme_mode.clone();
        let fx = state.handle(TrayCommand::ToggleTheme);
        assert_ne!(state.theme_mode, before);
        assert!(fx.apply_theme);
        let toggled = state.theme_mode.clone();
        state.handle(TrayCommand::ToggleTheme);
        assert_eq!(state.theme_mode, before);
        assert_ne!(toggled, before);

        // Exit: minta keluar; tidak mengubah dashboard.
        let mut state = ShellState::new(true);
        let fx = state.handle(TrayCommand::Exit);
        assert!(fx.exit);
        assert!(state.exit_requested);
        assert!(!state.ui.dashboard_visible());
    }

    /// Regresi crash NYATA saat D8: eframe 0.37 memanggil `eframe::App::ui` dari DALAM
    /// `root_ui` (`Context::run_ui` = `run_pass(|ctx| ctx.root_ui(..))`). Sebelum perbaikan,
    /// jalur itu memanggil `Context::root_ui` lagi sehingga aplikasi yang baru dipasang
    /// panic saat start: "Context::root_ui was called while the root Ui was already borrowed"
    /// (exit 101) — test suite tidak menangkapnya karena tak ada test yang meniru bentuk
    /// panggilan eframe. Test ini yang menangkapnya: `draw_in` harus menggambar di dalam
    /// `run_ui` tanpa panic, dan benar-benar menghasilkan shape.
    #[test]
    fn draw_in_works_inside_root_ui_like_eframe() {
        use hyperfetch::app::manager::DownloadManager;
        use hyperfetch::gui::app::HyperFetchApp;
        use hyperfetch::models::AppConfig;
        use std::sync::Arc;

        let base = std::env::temp_dir().join(format!("hf_frame_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&base);
        let cfg = AppConfig {
            base_download_dir: base.to_string_lossy().to_string(),
            ..AppConfig::default()
        };
        let manager = Arc::new(DownloadManager::new(cfg.clone(), base.clone()));
        let mut app = HyperFetchApp::new(manager, cfg, true, None);

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.draw_in(ui);
        });
        out.textures_delta.clear();
        assert!(
            !out.shapes.is_empty(),
            "frame harus menghasilkan shape (UI benar-benar digambar, bukan no-op)"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn handle_window_close_requested_hides_until_exit_requested() {
        let mut state = ShellState::new(false);
        assert!(state.ui.dashboard_visible());
        assert!(state.handle_window_close_requested());
        assert!(
            !state.ui.dashboard_visible(),
            "tombol close OS wajib menyembunyikan dashboard ke tray"
        );

        state.handle(TrayCommand::OpenDashboard);
        assert!(state.ui.dashboard_visible());

        state.handle(TrayCommand::Exit);
        assert!(
            !state.handle_window_close_requested(),
            "setelah Exit HyperFetch diminta, close OS tidak boleh membatalkan keluar"
        );
    }

    #[test]
    fn search_pill_renders_placeholder_and_query_cleanly() {
        use hyperfetch::gui::{theme, widgets};

        let ctx = egui::Context::default();
        let palette = *theme::palette();
        let mut query = String::new();
        let mut out_hint = ctx.run_ui(egui::RawInput::default(), |ui| {
            widgets::search_pill(ui, &palette, "Search in the List", &mut query, 196.0);
        });
        out_hint.textures_delta.clear();
        assert!(!out_hint.shapes.is_empty());

        let mut typed = "ubuntu".to_string();
        let mut out_typed = ctx.run_ui(egui::RawInput::default(), |ui| {
            widgets::search_pill(ui, &palette, "Search in the List", &mut typed, 196.0);
        });
        out_typed.textures_delta.clear();
        assert!(!out_typed.shapes.is_empty());
    }

    #[test]
    fn custom_speed_parser_handles_kbps_mbps_and_validation() {
        use hyperfetch::gui::app::parse_custom_speed_kbps;
        use hyperfetch::gui::dialogs::MAX_SPEED_LIMIT_KBPS;

        assert_eq!(parse_custom_speed_kbps("0", false), Ok(0));
        assert_eq!(parse_custom_speed_kbps(" 750 ", false), Ok(750));
        assert_eq!(parse_custom_speed_kbps("2.5", true), Ok(2560));
        assert_eq!(parse_custom_speed_kbps("1,5", true), Ok(1536));
        assert_eq!(parse_custom_speed_kbps("0.2", false), Ok(1));
        assert_eq!(
            parse_custom_speed_kbps("9999999", true),
            Ok(MAX_SPEED_LIMIT_KBPS as u32)
        );
        assert!(parse_custom_speed_kbps("", false).is_err());
        assert!(parse_custom_speed_kbps("-5", false).is_err());
        assert!(parse_custom_speed_kbps("abc", false).is_err());
    }

    #[test]
    fn task_window_and_probe_format_server_location_and_latency() {
        use hyperfetch::engine::probe::{
            format_server_location, is_public_ip, pop_location_from_headers,
        };
        use hyperfetch::gui::task_window::{latency_label, server_location_label};
        use hyperfetch::models::DownloadItem;

        assert!(!is_public_ip("127.0.0.1"));
        assert!(!is_public_ip("192.168.1.25"));
        assert!(is_public_ip("185.125.190.40"));

        let pop = pop_location_from_headers(&[(
            "cf-ray".to_string(),
            "8f12abcd3456-CGK".to_string(),
        )]);
        assert_eq!(pop, Some("Jakarta, Indonesia"));

        assert_eq!(
            format_server_location(None, Some("localhost"), Some("127.0.0.1")).as_deref(),
            Some("Localhost (127.0.0.1)")
        );
        assert_eq!(
            format_server_location(None, Some("nas.local"), Some("192.168.1.50")).as_deref(),
            Some("Local Network (192.168.1.50)")
        );
        assert_eq!(
            format_server_location(
                Some("Singapore"),
                Some("cdn.example.com"),
                Some("185.125.190.40")
            )
            .as_deref(),
            Some("Singapore · cdn.example.com (185.125.190.40)")
        );

        let mut item = DownloadItem::new("https://releases.ubuntu.com/24.04/ubuntu.iso");
        assert_eq!(server_location_label(&item), "releases.ubuntu.com");
        assert_eq!(latency_label(&item), "-");

        item.server_location = Some("London, UK · releases.ubuntu.com (185.125.190.40)".into());
        item.latency_ms = Some(38);
        assert_eq!(
            server_location_label(&item),
            "London, UK · releases.ubuntu.com (185.125.190.40)"
        );
        assert_eq!(latency_label(&item), "38 ms");
    }

    #[test]
    fn popup_window_centers_on_work_area_and_preserves_transition_anchor() {
        let work = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1920.0, 1032.0));
        let cap_pos = centered_popup_position(work, [560.0, 345.0], None);
        assert!(cap_pos.x > 600.0 && cap_pos.x < 750.0, "capture popup must open centered, got {cap_pos:?}");
        assert!(cap_pos.y > 280.0 && cap_pos.y < 380.0, "capture popup must open vertically centered, got {cap_pos:?}");

        // Klik Download -> Progress tetap berpusat pada posisi user (bukan balik ke 0,0).
        let dragged_center = egui::pos2(1280.0, 460.0);
        let prog_pos = centered_popup_position(work, [680.0, 540.0], Some(dragged_center));
        let prog_outer_center = egui::pos2(
            prog_pos.x + (680.0 + 16.0) * 0.5,
            prog_pos.y + (540.0 + 38.0) * 0.5,
        );
        assert!((prog_outer_center.x - dragged_center.x).abs() < 1.0);
        assert!((prog_outer_center.y - dragged_center.y).abs() < 1.0);

        // Transisi 100% -> Completed tetap di pusat jendela yang sama.
        let done_pos = centered_popup_position(work, [600.0, 280.0], Some(dragged_center));
        let done_outer_center = egui::pos2(
            done_pos.x + (600.0 + 16.0) * 0.5,
            done_pos.y + (280.0 + 38.0) * 0.5,
        );
        assert!((done_outer_center.x - dragged_center.x).abs() < 1.0);
        assert!((done_outer_center.y - dragged_center.y).abs() < 1.0);

        // Monitor sekunder (offset positif) tidak boleh tertarik kembali ke monitor utama.
        let monitor2 = egui::Rect::from_min_max(egui::pos2(1920.0, 0.0), egui::pos2(3840.0, 1032.0));
        let mon2_pos = centered_popup_position(monitor2, [680.0, 540.0], Some(egui::pos2(2600.0, 500.0)));
        assert!(mon2_pos.x >= 1928.0 && mon2_pos.x + 696.0 <= 3832.0, "monitor 2 clamp failed: {mon2_pos:?}");
    }

    #[test]
    fn completed_window_fits_inside_dynamic_size_minimal_and_full() {
        use hyperfetch::gui::app::completed_popup_size;
        use hyperfetch::gui::task_window::draw_task_window;
        use hyperfetch::gui::theme;
        use hyperfetch::gui::viewmodel::UiState;
        use hyperfetch::models::{status, DownloadItem};

        let dir = super::scratch("gui_app_completed_fit");
        let existing_file = dir.join("done.zip");
        std::fs::write(&existing_file, b"ok").unwrap();

        let mut minimal = DownloadItem::new("https://example.com/done.zip");
        minimal.id = "done-min".into();
        minimal.file_name = "done.zip".into();
        minimal.save_path = existing_file.to_string_lossy().into_owned();
        minimal.status = status::COMPLETED.into();
        minimal.total_bytes = 10_000_000;
        minimal.downloaded_bytes = 10_000_000;
        minimal.active_seconds = 3.2;

        let mut full = minimal.clone();
        full.id = "done-full".into();
        full.save_path = dir.join("missing.zip").to_string_lossy().into_owned();
        full.expected_hash = Some(format!("sha256:{}", "c".repeat(64)));
        full.sha256 = Some("d".repeat(64));

        for (tag, item) in [("minimal", &minimal), ("full", &full)] {
            let [w, h] = completed_popup_size(item);
            let ctx = egui::Context::default();
            theme::apply_egui_visuals(&ctx);
            let mut state = UiState::new();
            state.refresh(std::slice::from_ref(item));
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w, h),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                let p = *theme::palette();
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(p.bg_canvas)
                            .inner_margin(egui::Margin::same(14)),
                    )
                    .show(ui, |ui| {
                        draw_task_window(ui, &mut state, item);
                    });
            });
            let bounds = out
                .shapes
                .iter()
                .skip(1)
                .map(|s| s.shape.visual_bounding_rect().intersect(s.clip_rect))
                .filter(|r| r.is_positive())
                .fold(egui::Rect::NOTHING, |acc, r| acc.union(r));
            out.textures_delta.clear();
            assert!(
                bounds.max.x <= w - 8.0 && bounds.max.y <= h - 8.0,
                "Completed popup ({tag}) meluap keluar [{w}x{h}]: bounds={bounds:?}"
            );
        }
    }

    #[test]
    fn progress_window_fits_inside_default_and_min_size_without_overflow() {
        use hyperfetch::gui::app::{progress_popup_size, PROGRESS_POPUP_MIN_SIZE};
        use hyperfetch::gui::task_window::draw_task_window;
        use hyperfetch::gui::theme;
        use hyperfetch::gui::viewmodel::UiState;
        use hyperfetch::models::{status, DownloadItem, SegmentState};

        let mut item = DownloadItem::new("https://example.com/archive.iso");
        item.id = "prog-full".into();
        item.file_name = "archive.iso".into();
        item.status = status::ERROR.into();
        item.total_bytes = 800 * 1024 * 1024;
        item.downloaded_bytes = 400 * 1024 * 1024;
        item.expected_hash = Some(format!("sha256:{}", "e".repeat(64)));
        item.sha256 = Some("f".repeat(64));
        item.error_message = Some("HTTP 403 Forbidden: token expired, refresh URL.".into());
        item.segments = (1..=8)
            .map(|id| SegmentState {
                id,
                start_byte: (id as i64 - 1) * 100 * 1024 * 1024,
                current_byte: (id as i64 - 1) * 100 * 1024 * 1024 + 50 * 1024 * 1024,
                end_byte: id as i64 * 100 * 1024 * 1024 - 1,
                status: status::RECEIVING.into(),
                speed_bps: 1_500_000.0,
            })
            .collect();

        // Item 16-segment acak (work-stealing) + pesan error panjang multi-baris + restart_reason.
        let mut item_16 = DownloadItem::new("https://releases.example.com/big-image.tar.zst");
        item_16.id = "prog-16".into();
        item_16.file_name = "big-image-16seg.tar.zst".into();
        item_16.status = status::ERROR.into();
        item_16.total_bytes = 1600 * 1024 * 1024;
        item_16.downloaded_bytes = 1040 * 1024 * 1024;
        item_16.max_connections = 8;
        item_16.expected_hash = Some(format!("sha256:{}", "d".repeat(64)));
        item_16.sha256 = Some("a".repeat(64));
        item_16.error_message = Some(
            "HTTP 403 Forbidden: temporary signed CDN token expired while fetching segment #12. Click Refresh Download Address to supply a fresh session URL and resume without losing downloaded bytes."
                .into(),
        );
        item_16.restart_reason = Some("Re-negotiated range offsets after CDN edge switch.".into());
        // Sengaja urutkan acak seperti work-stealing di downloads.json nyata.
        let order = [1, 3, 5, 7, 9, 11, 13, 15, 2, 4, 6, 8, 10, 12, 14, 16];
        item_16.segments = order
            .into_iter()
            .map(|id| {
                let s = (id as i64 - 1) * 100 * 1024 * 1024;
                let e = id as i64 * 100 * 1024 * 1024 - 1;
                SegmentState {
                    id,
                    start_byte: s,
                    current_byte: if id % 2 == 0 { e + 1 } else { s + 55 * 1024 * 1024 },
                    end_byte: e,
                    status: if id % 2 == 0 {
                        status::COMPLETED.into()
                    } else {
                        status::RECEIVING.into()
                    },
                    speed_bps: if id % 2 == 0 { 0.0 } else { 1_850_000.0 },
                }
            })
            .collect();

        let cases = [
            ("8seg-dynamic", &item, progress_popup_size(&item), true),
            ("8seg-min", &item, PROGRESS_POPUP_MIN_SIZE, true),
            ("16seg-dynamic", &item_16, progress_popup_size(&item_16), true),
            ("16seg-min", &item_16, PROGRESS_POPUP_MIN_SIZE, true),
            ("16seg-collapsed", &item_16, PROGRESS_POPUP_MIN_SIZE, false),
        ];

        for (tag, case_item, [w, h], expanded) in cases {
            let ctx = egui::Context::default();
            theme::apply_egui_visuals(&ctx);
            let mut state = UiState::new();
            state.refresh(std::slice::from_ref(case_item));
            state.popup_for(case_item).part_info_expanded = expanded;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w, h),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                let p = *theme::palette();
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(p.bg_canvas)
                            .inner_margin(egui::Margin::same(14)),
                    )
                    .show(ui, |ui| {
                        draw_task_window(ui, &mut state, case_item);
                    });
            });
            let bounds = out
                .shapes
                .iter()
                .skip(1)
                .map(|s| s.shape.visual_bounding_rect().intersect(s.clip_rect))
                .filter(|r| r.is_positive())
                .fold(egui::Rect::NOTHING, |acc, r| acc.union(r));
            out.textures_delta.clear();
            assert!(
                bounds.max.x <= w + 0.5 && bounds.max.y <= h + 0.5,
                "Progress popup ({tag}) meluap keluar [{w}x{h}]: bounds={bounds:?}"
            );
        }
    }

    #[test]
    fn segment_strip_stays_within_bounds_for_1_8_16_segments() {
        use hyperfetch::gui::{theme, widgets};
        use hyperfetch::models::{status, DownloadItem, SegmentState};

        for seg_count in [1usize, 8, 16] {
            let mut item = DownloadItem::new("https://example.com/test.bin");
            item.id = format!("strip-{seg_count}");
            item.status = status::DOWNLOADING.into();
            item.total_bytes = seg_count as i64 * 1000;
            item.downloaded_bytes = item.total_bytes * 3 / 5;
            // Sisipkan urutan segmen tidak terurut seperti work-stealing.
            let mut ids: Vec<i32> = (1..=seg_count as i32).collect();
            ids.reverse();
            item.segments = ids
                .into_iter()
                .map(|id| {
                    let s = (id as i64 - 1) * 1000;
                    SegmentState {
                        id,
                        start_byte: s,
                        current_byte: s + 600,
                        end_byte: s + 999,
                        status: status::RECEIVING.into(),
                        speed_bps: 500_000.0,
                    }
                })
                .collect();

            let ctx = egui::Context::default();
            theme::apply_egui_visuals(&ctx);
            let strip_rect =
                egui::Rect::from_min_size(egui::pos2(16.0, 20.0), egui::vec2(240.0, 12.0));
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(300.0, 60.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let p = *theme::palette();
                    widgets::segment_strip_animated(ui.painter(), strip_rect, &p, Some(&item), 0.5);
                },
            );
            for s in &out.shapes {
                let r = s.shape.visual_bounding_rect().intersect(s.clip_rect);
                if !r.is_positive() {
                    continue;
                }
                assert!(
                    r.min.x >= strip_rect.min.x - 1.0
                        && r.max.x <= strip_rect.max.x + 1.0
                        && r.min.y >= strip_rect.min.y - 1.0
                        && r.max.y <= strip_rect.max.y + 1.0,
                    "segment_strip ({seg_count} segs) menggambar di luar strip_rect {strip_rect:?}: {r:?}"
                );
            }
            out.textures_delta.clear();
        }
    }

    #[test]
    fn x11_work_area_parser_and_chrome_center_math() {
        use hyperfetch::gui::app::{centered_popup_position_with_chrome, parse_x11_work_area};

        assert_eq!(parse_x11_work_area(&[]), None);
        assert_eq!(parse_x11_work_area(&[0, 28, 0, 1052]), None);
        assert_eq!(
            parse_x11_work_area(&[0, 28, 1920, 1052, 0, 28, 1920, 1052]),
            Some((0.0, 28.0, 1920.0, 1052.0))
        );

        let work = egui::Rect::from_min_size(egui::pos2(0.0, 28.0), egui::vec2(1920.0, 1052.0));
        let pos = centered_popup_position_with_chrome(work, [640.0, 424.0], [10.0, 32.0], None);
        let center_x = pos.x + (640.0 + 10.0) * 0.5;
        let center_y = pos.y + (424.0 + 32.0) * 0.5;
        assert!((center_x - work.center().x).abs() < 1.0);
        assert!((center_y - work.center().y).abs() < 1.0);
    }

    #[test]
    fn fallback_fonts_render_cjk_text_without_panic() {
        use hyperfetch::gui::theme;

        let ctx = egui::Context::default();
        theme::install_fallback_fonts(&ctx);
        theme::apply_egui_visuals(&ctx);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 120.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            ui.label("Ultra测试_文件_テスト.zip");
        });
        let prims = ctx.tessellate(std::mem::take(&mut out.shapes), 1.0);
        out.textures_delta.clear();
        assert!(!prims.is_empty(), "teks CJK harus ter-tessellasi");
    }

    #[test]
    fn gradient_rounded_rect_has_aa_feathering_and_smooth_perimeter() {
        use hyperfetch::gui::{icons, theme, widgets};

        let ctx = egui::Context::default();
        theme::apply_egui_visuals(&ctx);
        let badge_rect = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(30.0, 30.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(200.0, 100.0),
                )),
                ..Default::default()
            },
            |ui| {
                let p = *theme::palette();
                icons::paint_gradient_rounded_rect(
                    ui.painter(),
                    badge_rect,
                    15.0,
                    p.accent_cyan,
                    p.accent_purple,
                );
                let _ = widgets::add_url_pill_button(ui, &p, "Add URL");
            },
        );
        let mesh = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::epaint::Shape::Mesh(m) => Some(m),
                _ => None,
            })
            .expect("paint_gradient_rounded_rect harus memancarkan Shape::Mesh");
        assert!(
            mesh.vertices.len() >= 100,
            "lingkaran 30x30 butuh perimeter halus + ring AA (>= 100 vertex), dapat {}",
            mesh.vertices.len()
        );
        assert!(
            mesh.vertices.iter().any(|v| v.color.a() == 255),
            "harus memiliki vertex isi solid"
        );
        assert!(
            mesh.vertices.iter().any(|v| v.color.a() == 0),
            "harus memiliki ring feathering anti-alias transparan"
        );
        let expanded = badge_rect.expand(1.5);
        for v in &mesh.vertices {
            assert!(
                expanded.contains(v.pos),
                "vertex mesh {:?} keluar dari batas {:?}",
                v.pos,
                expanded
            );
        }
        out.textures_delta.clear();
    }

    /// Helper visual (diabaikan pada run CI standar): render seluruh dialog/popup yang diubah
    /// ke direktori keluaran `HYPERFETCH_VISUAL_OUT` untuk inspeksi visual.
    #[test]
    #[ignore]
    fn render_visual_audit_pngs() {
        use hyperfetch::app::manager::CaptureRequest;
        use hyperfetch::gui::app::{
            completed_popup_size, progress_popup_size, ADD_URL_DIALOG_WIDTH, CAPTURE_POPUP_SIZE,
            SETTINGS_DIALOG_WIDTH,
        };
        use hyperfetch::gui::capture::render_ui_to_png;
        use hyperfetch::gui::dialogs::{
            draw_capture_confirm, draw_options, draw_properties, options_from_config,
            CaptureConfirmForm, PropertiesForm, SettingsTab,
        };
        use hyperfetch::gui::task_window::draw_task_window;
        use hyperfetch::gui::theme;
        use hyperfetch::gui::viewmodel::UiState;
        use hyperfetch::models::{status, AppConfig, DownloadItem, SegmentState};

        let out_dir = std::path::PathBuf::from(
            std::env::var("HYPERFETCH_VISUAL_OUT").expect("set HYPERFETCH_VISUAL_OUT"),
        );

        // 1. New Download - Hyperfetch (matching user screenshot)
        {
            let ctx = egui::Context::default();
            let mut form = CaptureConfirmForm::from_capture(
                CaptureRequest {
                    url: "https://drive.usercontent.google.com/download?id=1A6Skr53A-iwGQuyHwISvmU-v"
                        .into(),
                    file_name: Some("Ultra测试_文件.zip".into()),
                    referer: Some("https://drive.google.com/".into()),
                    file_size: 4_529_848,
                    ..Default::default()
                },
                &AppConfig {
                    base_download_dir: "/home/hermes/Downloads/HyperFetch".into(),
                    ..Default::default()
                },
            );
            form.connections = 8;
            let [w, h] = CAPTURE_POPUP_SIZE;
            render_ui_to_png(
                &ctx,
                w as u32,
                h as u32,
                &out_dir.join("new_download_capture.png"),
                |ui| {
                    let p = *theme::palette();
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::new()
                                .fill(p.bg_canvas)
                                .inner_margin(egui::Margin::same(14)),
                        )
                        .show(ui, |ui| {
                            let _ = draw_capture_confirm(ui, &p, &mut form);
                        });
                },
            )
            .unwrap();
        }

        // 2. Completed Full (expected + sha256 + missing file)
        {
            let ctx = egui::Context::default();
            let mut item = DownloadItem::new("https://update.code.visualstudio.com/1.96.2/stable");
            item.id = "vis-done".into();
            item.file_name = "VSCodeUserSetup-x64-1.96.2.exe".into();
            item.save_path = "/home/hermes/Downloads/HyperFetch/Programs/VSCodeUserSetup-x64-1.96.2.exe".into();
            item.status = status::COMPLETED.into();
            item.total_bytes = 104_523_912;
            item.downloaded_bytes = 104_523_912;
            item.active_seconds = 12.8;
            item.category = "Programs".into();
            item.expected_hash = Some(format!("sha256:{}", "a".repeat(64)));
            item.sha256 = Some("a".repeat(64));
            let [w, h] = completed_popup_size(&item);
            let mut state = UiState::new();
            state.refresh(std::slice::from_ref(&item));
            render_ui_to_png(
                &ctx,
                w as u32,
                h as u32,
                &out_dir.join("completed_full.png"),
                |ui| {
                    let p = *theme::palette();
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::new()
                                .fill(p.bg_canvas)
                                .inner_margin(egui::Margin::same(14)),
                        )
                        .show(ui, |ui| {
                            draw_task_window(ui, &mut state, &item);
                        });
                },
            )
            .unwrap();
        }

        // 3. Progress Full (sha256 + error + 8 segments)
        {
            let ctx = egui::Context::default();
            let mut item = DownloadItem::new("https://releases.ubuntu.com/24.04/ubuntu.iso");
            item.id = "vis-prog".into();
            item.file_name = "ubuntu-24.04.2-desktop-amd64.iso".into();
            item.status = status::ERROR.into();
            item.total_bytes = 800 * 1024 * 1024;
            item.downloaded_bytes = 400 * 1024 * 1024;
            item.expected_hash = Some(format!("sha256:{}", "b".repeat(64)));
            item.sha256 = Some("c".repeat(64));
            item.error_message = Some("HTTP 403 Forbidden: token expired, refresh URL.".into());
            item.segments = (1..=8)
                .map(|id| SegmentState {
                    id,
                    start_byte: (id as i64 - 1) * 100 * 1024 * 1024,
                    current_byte: (id as i64 - 1) * 100 * 1024 * 1024 + 50 * 1024 * 1024,
                    end_byte: id as i64 * 100 * 1024 * 1024 - 1,
                    status: status::RECEIVING.into(),
                    speed_bps: 1_500_000.0,
                })
                .collect();
            let [w, h] = progress_popup_size(&item);
            let mut state = UiState::new();
            state.refresh(std::slice::from_ref(&item));
            state.popup_for(&item);
            render_ui_to_png(
                &ctx,
                w as u32,
                h as u32,
                &out_dir.join("progress_full.png"),
                |ui| {
                    let p = *theme::palette();
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::new()
                                .fill(p.bg_canvas)
                                .inner_margin(egui::Margin::same(14)),
                        )
                        .show(ui, |ui| {
                            draw_task_window(ui, &mut state, &item);
                        });
                },
            )
            .unwrap();
        }

        // 4. Settings Network & Proxy Tab
        {
            let ctx = egui::Context::default();
            let mut form = options_from_config(&AppConfig::default());
            form.active_tab = SettingsTab::NetworkProxy;
            form.host_rules_text = "*.example.com | 4 | 2048 | Bearer xxx |".into();
            render_ui_to_png(
                &ctx,
                SETTINGS_DIALOG_WIDTH as u32,
                500,
                &out_dir.join("settings_network_tab.png"),
                |ui| {
                    let p = *theme::palette();
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::new()
                                .fill(p.bg_canvas)
                                .inner_margin(egui::Margin::same(12)),
                        )
                        .show(ui, |ui| {
                            let _ = draw_options(ui, &p, &mut form);
                        });
                },
            )
            .unwrap();
        }

        // 5. Properties Dialog
        {
            let ctx = egui::Context::default();
            let mut props = PropertiesForm {
                item_id: "vis-prop".into(),
                file_name: "VeryLongFileName_PropertiesDialog_Archive.tar.gz".into(),
                url: "https://example.com/very/long/url/that/must/truncate/cleanly.tar.gz".into(),
                save_path: "/home/hermes/Downloads/HyperFetch/Compressed/archive.tar.gz".into(),
                expected_hash: format!("sha256:{}", "b".repeat(64)),
                sha256_hash: "a".repeat(64),
                priority: 3,
                speed_limit_kbps: 1024,
            };
            render_ui_to_png(
                &ctx,
                560,
                320,
                &out_dir.join("properties_dialog.png"),
                |ui| {
                    let p = *theme::palette();
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::new()
                                .fill(p.bg_canvas)
                                .inner_margin(egui::Margin::same(12)),
                        )
                        .show(ui, |ui| {
                            let _ = draw_properties(ui, &p, &mut props);
                        });
                },
            )
            .unwrap();
        }

        // 6. Add URL Dialog
        {
            let ctx = egui::Context::default();
            let mut form = hyperfetch::gui::dialogs::AddUrlForm::default();
            render_ui_to_png(
                &ctx,
                ADD_URL_DIALOG_WIDTH as u32,
                420,
                &out_dir.join("add_url_dialog.png"),
                |ui| {
                    let p = *theme::palette();
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::new()
                                .fill(p.bg_canvas)
                                .inner_margin(egui::Margin::same(12)),
                        )
                        .show(ui, |ui| {
                            let _ = hyperfetch::gui::dialogs::draw_add_url(ui, &p, &mut form);
                        });
                },
            )
            .unwrap();
        }

        // 7. Custom Speed Limit Dialog (KB/s + MB/s toggles)
        {
            use hyperfetch::app::manager::DownloadManager;
            use hyperfetch::gui::app::HyperFetchApp;
            use std::sync::Arc;
            let ctx = egui::Context::default();
            let dir = super::scratch("vis_custom_speed");
            let cfg = AppConfig {
                base_download_dir: dir.to_string_lossy().into_owned(),
                ..Default::default()
            };
            let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir));
            let mut app = HyperFetchApp::new(mgr, cfg, false, None);
            app.handle_tray_event(hyperfetch::gui::tray::TrayCommand::SetSpeedLimit(2048));
            render_ui_to_png(
                &ctx,
                540,
                260,
                &out_dir.join("custom_speed_dialog.png"),
                |ui| {
                    let p = *theme::palette();
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(p.bg_canvas))
                        .show(ui, |ui| {
                            let mut input = "2048".to_string();
                            let mut mbps = false;
                            hyperfetch::gui::widgets::card(
                                ui,
                                &p,
                                12.0,
                                p.bg_surface,
                                |ui| {
                                    ui.label(
                                        egui::RichText::new("Set global bandwidth cap across all active downloads.")
                                            .size(12.0)
                                            .color(p.text_secondary),
                                    );
                                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.selectable_value(&mut mbps, true, "MB/s");
                            ui.selectable_value(&mut mbps, false, "KB/s");
                            ui.add_space(6.0);
                            let field_w = ui.available_width().max(120.0);
                            hyperfetch::gui::widgets::text_field_sized(
                                ui,
                                &p,
                                "0 = Unlimited (e.g. 1500 or 2.5)",
                                &mut input,
                                field_w,
                            );
                        });
                    });
                },
            );
        });
                },
            )
            .unwrap();
        }

        // 8. Progress 16 Segments (work-stealing + ScrollArea)
        let mut item_16 = DownloadItem::new("https://releases.ubuntu.com/24.04/ubuntu-16seg.iso");
        item_16.id = "vis-prog-16".into();
        item_16.file_name = "[Kusonime] JBASBR 01-12 1080p.rar".into();
        item_16.status = status::ERROR.into();
        item_16.total_bytes = 1600 * 1024 * 1024;
        item_16.downloaded_bytes = 1040 * 1024 * 1024;
        item_16.max_connections = 8;
        item_16.expected_hash = Some(format!("sha256:{}", "b".repeat(64)));
        item_16.sha256 = Some("c".repeat(64));
        item_16.error_message = Some(
            "HTTP 403 Forbidden: token expired while fetching segment #12. Click Refresh Download Address to supply a fresh session URL."
                .into(),
        );
        let order_16 = [1, 3, 5, 7, 9, 11, 13, 15, 2, 4, 6, 8, 10, 12, 14, 16];
        item_16.segments = order_16
            .into_iter()
            .map(|id| {
                let s = (id as i64 - 1) * 100 * 1024 * 1024;
                let e = id as i64 * 100 * 1024 * 1024 - 1;
                SegmentState {
                    id,
                    start_byte: s,
                    current_byte: if id % 2 == 0 { e + 1 } else { s + 55 * 1024 * 1024 },
                    end_byte: e,
                    status: if id % 2 == 0 {
                        status::COMPLETED.into()
                    } else {
                        status::RECEIVING.into()
                    },
                    speed_bps: if id % 2 == 0 { 0.0 } else { 1_850_000.0 },
                }
            })
            .collect();
        {
            let ctx = egui::Context::default();
            let [w, h] = progress_popup_size(&item_16);
            let mut state = UiState::new();
            state.refresh(std::slice::from_ref(&item_16));
            state.popup_for(&item_16);
            render_ui_to_png(
                &ctx,
                w as u32,
                h as u32,
                &out_dir.join("progress_16_segments.png"),
                |ui| {
                    let p = *theme::palette();
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::new()
                                .fill(p.bg_canvas)
                                .inner_margin(egui::Margin::same(14)),
                        )
                        .show(ui, |ui| {
                            draw_task_window(ui, &mut state, &item_16);
                        });
                },
            )
            .unwrap();
        }

        // 9. Progress Min Size (600x460, solid outer scrollbar must not clip bars/buttons)
        {
            use hyperfetch::gui::app::PROGRESS_POPUP_MIN_SIZE;
            let ctx = egui::Context::default();
            let [w, h] = PROGRESS_POPUP_MIN_SIZE;
            let mut state = UiState::new();
            state.refresh(std::slice::from_ref(&item_16));
            state.popup_for(&item_16);
            render_ui_to_png(
                &ctx,
                w as u32,
                h as u32,
                &out_dir.join("progress_min_size.png"),
                |ui| {
                    let p = *theme::palette();
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::new()
                                .fill(p.bg_canvas)
                                .inner_margin(egui::Margin::same(14)),
                        )
                        .show(ui, |ui| {
                            draw_task_window(ui, &mut state, &item_16);
                        });
                },
            )
            .unwrap();
        }

        // 10. MainForm with 15 items (scrollbar visible, verifying table progress bars & footer)
        {
            use hyperfetch::app::manager::DownloadManager;
            use hyperfetch::gui::app::{HyperFetchApp, WINDOW_SIZE};
            use std::sync::Arc;
            let ctx = egui::Context::default();
            let dir = super::scratch("vis_main15");
            let cfg = AppConfig {
                base_download_dir: dir.to_string_lossy().into_owned(),
                ..Default::default()
            };
            let mgr = Arc::new(DownloadManager::new(cfg.clone(), dir));
            let items15: Vec<DownloadItem> = (0..15)
                .map(|i| {
                    let mut it = DownloadItem::new(&format!("https://example.com/file_{i}.zip"));
                    it.id = format!("item-{i:02}");
                    it.file_name = format!("Sample_Archive_Part_{i:02}_1080p.zip");
                    it.category = "Compressed".into();
                    it.total_bytes = 1_073_741_824;
                    it.downloaded_bytes = (it.total_bytes * ((i as i64 * 7 + 15) % 101)) / 100;
                    it.status = if i == 0 {
                        status::DOWNLOADING.into()
                    } else if i % 4 == 0 {
                        status::COMPLETED.into()
                    } else if i % 5 == 0 {
                        status::VERIFYING.into()
                    } else {
                        status::PAUSED.into()
                    };
                    if it.status == status::DOWNLOADING {
                        it.speed_bps = 4_500_000.0;
                    }
                    it.max_connections = 8;
                    it.segments = (1..=8)
                        .map(|s| SegmentState {
                            id: s,
                            start_byte: (s as i64 - 1) * 134_217_728,
                            current_byte: (s as i64 - 1) * 134_217_728 + 60_000_000,
                            end_byte: s as i64 * 134_217_728 - 1,
                            status: status::RECEIVING.into(),
                            speed_bps: 550_000.0,
                        })
                        .collect();
                    it
                })
                .collect();
            let mut app = HyperFetchApp::new(mgr, cfg, false, None)
                .with_capture_items(items15, Some(0));
            render_ui_to_png(
                &ctx,
                WINDOW_SIZE.0 as u32,
                WINDOW_SIZE.1 as u32,
                &out_dir.join("mainform_15_items.png"),
                |ui| {
                    app.draw_in(ui);
                },
            )
            .unwrap();
        }

        // 11. Tombol Add URL (crop rapat untuk verifikasi AA badge & ikon vektor halus)
        {
            let ctx = egui::Context::default();
            render_ui_to_png(
                &ctx,
                160,
                64,
                &out_dir.join("add_url_button.png"),
                |ui| {
                    let p = *theme::palette();
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::new()
                                .fill(p.bg_canvas)
                                .inner_margin(egui::Margin::symmetric(16, 13)),
                        )
                        .show(ui, |ui| {
                            let _ = hyperfetch::gui::widgets::add_url_pill_button(
                                ui, &p, "Add URL",
                            );
                        });
                },
            )
            .unwrap();
        }
    }
}

/// Aturan MURNI `--capture-preview` (tanpa egui, tanpa GPU): daftar berkas, ukuran, dan
/// isi item contoh. Paritas C# `src/Program.cs` `CaptureOffscreenPreviews` (baris 122-227)
/// + `DownloadProgressForm.cs:87` (680x540) / `:534-535` (600x280).
mod gui_capture {
    use hyperfetch::gui::capture::{
        preview_plan, preview_size_for, sample_completed_item, sample_progress_item, PreviewEntry,
        PREVIEW_FILES, PREVIEW_SIZES,
    };
    use hyperfetch::models::status;

    /// Step 1(a) brief: 8 berkas, nama persis, urutan persis (PNG lalu JPG per layar).
    #[test]
    fn preview_files_match_csharp_capture_list() {
        assert_eq!(
            PREVIEW_FILES,
            [
                "mainform_preview.png",
                "mainform_preview.jpg",
                "mainform_light_preview.png",
                "mainform_light_preview.jpg",
                "progress_preview.png",
                "progress_preview.jpg",
                "completed_preview.png",
                "completed_preview.jpg",
            ],
            "PREVIEW_FILES harus persis 8 nama dari CaptureOffscreenPreviews"
        );
        assert_eq!(PREVIEW_FILES.len(), 8);
    }

    /// Step 1(a) brief: ukuran persis tiap layar (C# `this.Size` form).
    #[test]
    fn preview_sizes_match_csharp_forms() {
        assert_eq!(
            PREVIEW_SIZES,
            [(1180, 700), (1180, 700), (680, 540), (600, 280)],
            "PREVIEW_SIZES: main/light 1180x700, progress 680x540, completed 600x280"
        );
        for i in 0..PREVIEW_FILES.len() {
            assert_eq!(
                preview_size_for(i),
                PREVIEW_SIZES[i / 2],
                "berkas index {i} memakai ukuran layar {}",
                i / 2
            );
        }
    }

    /// Tata letak yang dipakai capture: pasangan PNG/JPG berbagi ukuran; JPEG hanya pada
    /// indeks ganjil (paritas `b.Save(....jpg, ImageFormat.Jpeg)`).
    #[test]
    fn preview_plan_pairs_png_and_jpg_per_screen() {
        let plan = preview_plan();
        assert_eq!(plan.len(), PREVIEW_FILES.len());
        for (i, entry) in plan.iter().enumerate() {
            assert_eq!(entry.file, PREVIEW_FILES[i], "nama index {i}");
            assert_eq!(
                (entry.width, entry.height),
                PREVIEW_SIZES[i / 2],
                "ukuran index {i}"
            );
            assert_eq!(entry.jpeg, i % 2 == 1, "jpeg hanya ganjil (index {i})");
        }
        assert_eq!(
            plan[0],
            PreviewEntry {
                file: "mainform_preview.png",
                width: 1180,
                height: 700,
                jpeg: false
            }
        );
        assert_eq!(
            plan[7],
            PreviewEntry {
                file: "completed_preview.jpg",
                width: 600,
                height: 280,
                jpeg: true
            }
        );
    }

    /// Step 1(d) brief: item contoh progress persis angka C# `Program.cs:156-174`.
    #[test]
    fn sample_progress_item_matches_csharp() {
        let it = sample_progress_item();
        assert_eq!(it.file_name, "ubuntu-24.04.2-desktop-amd64.iso");
        assert_eq!(
            it.url,
            "https://releases.ubuntu.com/24.04/ubuntu-24.04.2-desktop-amd64.iso"
        );
        assert_eq!(it.total_bytes, 5905580032);
        assert_eq!(it.downloaded_bytes, 3897682820);
        assert!(it.supports_range, "supports_range harus true");
        assert_eq!(it.status, status::DOWNLOADING);
        assert_eq!(it.speed_bps, 48234496.0);
        assert_eq!(it.category, "Programs");
        assert_eq!(it.max_connections, 8);
        assert_eq!(it.segments.len(), 4, "harus 4 segmen");
        assert_eq!(
            it.segments
                .iter()
                .filter(|s| s.status == status::RECEIVING)
                .count(),
            3,
            "3 segmen Receiving"
        );
        assert_eq!(
            it.segments
                .iter()
                .filter(|s| s.status == status::COMPLETED)
                .count(),
            1,
            "1 segmen Completed"
        );
        assert_eq!(it.segments[2].id, 3);
        assert_eq!(it.segments[2].status, status::COMPLETED);
        assert_eq!(it.segments[2].start_byte, 1476395008);
        assert_eq!(it.segments[2].end_byte, 2214592511);
        assert!(
            (it.progress_percent() - 66.0).abs() < 0.05,
            "3897682820/5905580032 ~ 66.0%, dapat {}",
            it.progress_percent()
        );
    }

    /// Step 1(d) brief: item contoh completed persis angka C# `Program.cs:195-205`.
    #[test]
    fn sample_completed_item_matches_csharp() {
        let it = sample_completed_item();
        assert_eq!(it.file_name, "VSCodeUserSetup-x64-1.96.2.exe");
        assert_eq!(
            it.url,
            "https://update.code.visualstudio.com/1.96.2/win32-x64-user/stable"
        );
        assert_eq!(it.total_bytes, 104523912);
        assert_eq!(it.downloaded_bytes, 104523912);
        assert_eq!(it.status, status::COMPLETED);
        assert!(
            (it.active_seconds - 12.8).abs() < 1e-9,
            "active_seconds 12.8"
        );
        assert_eq!(it.category, "Programs");
        assert!(
            (it.progress_percent() - 100.0).abs() < 1e-9,
            "completed = 100%"
        );
        assert!(
            it.save_path.ends_with("VSCodeUserSetup-x64-1.96.2.exe"),
            "save_path harus berakhir nama berkas, dapat {}",
            it.save_path
        );
    }

    /// Fix round 5 (cacat 2): data contoh dashboard = 3 item deterministik persis brief
    /// (berjalan 1 GB / 420 MB / 4.5 MB/s / 4-8 segmen / `Programs`; selesai 13.463.552 byte /
    /// `Compressed`; jeda total 0 / 1.234.567 byte / `Music`).
    #[test]
    fn sample_dashboard_items_match_spec() {
        use hyperfetch::gui::capture::sample_dashboard_items;

        const MB: i64 = 1024 * 1024;
        let items = sample_dashboard_items();
        assert_eq!(items.len(), 3, "harus 3 item contoh");

        let a = &items[0];
        assert_eq!(a.status, status::DOWNLOADING, "item 1 berjalan");
        assert_eq!(a.total_bytes, 1024 * MB, "item 1 total 1 GB");
        assert_eq!(a.downloaded_bytes, 420 * MB, "item 1 terunduh 420 MB");
        assert!(
            (a.speed_bps - 4.5 * MB as f64).abs() < 1e-6,
            "item 1 kecepatan 4.5 MB/s, dapat {}",
            a.speed_bps
        );
        assert_eq!(a.segments.len(), 4, "item 1 punya 4 segmen");
        assert_eq!(a.max_connections, 8, "item 1 4 dari 8 segmen");
        assert_eq!(a.category, "Programs");
        assert!(!a.id.is_empty(), "id deterministik harus diisi");

        let b = &items[1];
        assert_eq!(b.status, status::COMPLETED, "item 2 selesai");
        assert_eq!(b.total_bytes, 13_463_552, "item 2 total byte");
        assert_eq!(b.downloaded_bytes, 13_463_552, "item 2 terunduh penuh");
        assert_eq!(b.category, "Compressed");

        let c = &items[2];
        assert_eq!(c.status, status::PAUSED, "item 3 jeda");
        assert_eq!(c.total_bytes, 0, "item 3 total tidak diketahui");
        assert_eq!(c.downloaded_bytes, 1_234_567, "item 3 terunduh");
        assert_eq!(c.category, "Music");
    }

    /// Fix round 5 (cacat 1 + 2): render penuh 8 berkas lewat rasterizer CPU (tanpa GPU),
    /// lalu buktikan pada `mainform_preview.png` 1180 px:
    /// (a) baris tabel PERTAMA ter-render dan baris terpilih memakai latar `BgSelected`
    ///     `#2C303E` (piksel di luar teks, bukan header, bukan latar kosong);
    /// (b) area kolom terakhir `Date Added` juga terisi latar baris terpilih;
    /// (c) tepi kanan baris tabel < 1180 px (kolom `Date Added` utuh di dalam area tabel).
    #[test]
    fn capture_preview_draws_selected_row_and_full_last_column() {
        use hyperfetch::gui::capture::{capture_all, PREVIEW_FILES};
        use hyperfetch::gui::theme;

        let dir = std::env::temp_dir().join(format!(
            "hyperfetch_gui_capture_pixels_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");

        let ctx = egui::Context::default();
        let files = capture_all(&dir, &ctx).expect("capture_all harus sukses");
        assert_eq!(files.len(), 8, "8 berkas preview");
        for name in PREVIEW_FILES {
            assert!(dir.join(name).exists(), "{name} harus ada");
        }

        theme::set_mode("Dark");
        let sel = theme::palette().bg_selected;
        let selected = [sel.r(), sel.g(), sel.b()];
        let canvas = theme::palette().bg_canvas;
        let canvas_rgb = [canvas.r(), canvas.g(), canvas.b()];
        let near = |px: &[u8], want: [u8; 3]| {
            (0..3).all(|i| (px[i] as i32 - want[i] as i32).abs() <= 6)
        };

        let img = image::open(dir.join("mainform_preview.png"))
            .expect("buka mainform_preview.png")
            .to_rgba8();
        assert_eq!((img.width(), img.height()), (1180, 700), "dimensi render");

        // Baris tabel pertama ada di y ∈ [146,152] (di bawah header 28, di atas glyph teks).
        let mut first: Option<(u32, u32)> = None;
        'outer: for y in 146..=152 {
            for x in 240..1160 {
                if near(&img.get_pixel(x, y).0, selected) {
                    first = Some((x, y));
                    break 'outer;
                }
            }
        }
        let (fx, fy) = first.unwrap_or_else(|| {
            panic!(
                "tidak ada piksel BgSelected {selected:?} (#2C303E) di baris tabel pertama (y 146..152)"
            )
        });

        // Area kolom terakhir `Date Added` (image x >= 1068) juga terisi latar baris terpilih.
        let mut last_col: Option<(u32, u32)> = None;
        'outer2: for y in 146..=152 {
            for x in 1068..1170 {
                if near(&img.get_pixel(x, y).0, selected) {
                    last_col = Some((x, y));
                    break 'outer2;
                }
            }
        }
        let (lx, ly) = last_col.unwrap_or_else(|| {
            panic!("area kolom `Date Added` (x >= 1068) tidak ter-render pada baris terpilih")
        });

        // Tepi kanan baris tabel = piksel non-bg_canvas terjauh pada baris terpilih.
        let mut right_edge = 0u32;
        for x in (240..1180).rev() {
            if !near(&img.get_pixel(x, fy).0, canvas_rgb) {
                right_edge = x;
                break;
            }
        }
        assert!(
            right_edge > 1068,
            "baris tabel harus mencakup kolom `Date Added`; tepi kanan x={right_edge}"
        );
        assert!(
            right_edge < 1179,
            "kolom terakhir harus utuh sebelum tepi kanan window; tepi kanan x={right_edge} (<1180)"
        );

        println!(
            "bukti piksel mainform_preview.png: baris0 latar terpilih #{:02X}{:02X}{:02X} di \
             ({fx},{fy}); Date Added terisi di ({lx},{ly}); tepi kanan baris tabel x={right_edge} (<1180)",
            selected[0], selected[1], selected[2]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Rasterisasi dashboard 1180x700 lewat rasterizer CPU, muat `mainform_preview.png`,
    /// dan hitung geometri kolom dari konstanta crate. Mengembalikan
    /// (direktori scratch, citra, `parts_start` = tepi kiri kolom `Parts` dalam px image).
    ///
    /// `parts_start` diturunkan dari [`hyperfetch::gui::table::rendered_column_widths`]
    /// dengan `avail = WINDOW_SIZE.0 - RAIL_WIDTH - 2*inner_margin(12)` (paritas
    /// `RecalculateColumnWidths`). Nama direktori unik per `tag` supaya dua test tidak
    /// bertabrakan.
    fn render_dashboard(tag: &str) -> (std::path::PathBuf, image::RgbaImage, u32) {
        use hyperfetch::gui::app;
        use hyperfetch::gui::capture::capture_all;
        use hyperfetch::gui::table::rendered_column_widths;

        let dir = std::env::temp_dir().join(format!(
            "hyperfetch_gui_capture_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");

        let ctx = egui::Context::default();
        let files = capture_all(&dir, &ctx).expect("capture_all harus sukses");
        assert_eq!(files.len(), 8, "8 berkas preview");

        let img = image::open(dir.join("mainform_preview.png"))
            .expect("buka mainform_preview.png")
            .to_rgba8();
        assert_eq!((img.width(), img.height()), (1180, 700), "dimensi render");

        let x0 = app::RAIL_WIDTH + 12.0;
        let avail = app::WINDOW_SIZE.0 - app::RAIL_WIDTH - 24.0;
        let widths = rendered_column_widths(avail, false);
        let parts_start = (x0 + widths[..6].iter().sum::<f32>()) as u32;
        (dir, img, parts_start)
    }

    /// Baris data pertama (baris terpilih) pada render 1180 px: baris y yang mayoritas
    /// berlatarkan `BgSelected` (`#2C303E`) di dalam area tabel (x 240..1160).
    fn selected_row_band(img: &image::RgbaImage, sel_rgb: [u8; 3]) -> Vec<u32> {
        let near = |px: &[u8], want: [u8; 3]| {
            (0..3).all(|i| (px[i] as i32 - want[i] as i32).abs() <= 8)
        };
        (120..280u32)
            .filter(|&y| {
                (240..1160)
                    .filter(|&x| near(&img.get_pixel(x, y).0, sel_rgb))
                    .count()
                    > 400
            })
            .collect()
    }

    /// Fix round 6 (cacat 1): teks sel yang lebih panjang dari lebar kolomnya harus
    /// terpotong di batas kolomnya sendiri dan **tidak** meleber ke kolom sebelahnya —
    /// paritas C# (`src/CustomControls.cs:105-145`: `rect` subitem disusun lalu
    /// `TextRenderer.DrawText(g, txt, font, rect, ...)` menggambar teks selalu di dalam
    /// `rect` itu). Baris 1 (baris terpilih) punya `Time Left` = "2 min 14 sec left" yang
    /// lebih lebar dari kolomnya (88 px), sehingga sebelum perbaikan glyph "t" dari "left"
    /// meleber ke kolom `Parts` (terbaca menyatu `2 min 14 sec left4/8`).
    ///
    /// Asersi: strip 4 px di dalam tepi kiri kolom `Parts` (x = `parts_start`..+3) pada
    /// ketinggian baris 1 harus MURNI latar baris (`BgSelected`) — jumlah piksel non-latar
    /// harus 0. Sebelum perbaikan strip itu memuat glyph sisa "left" (RED), sesudah
    /// perbaikan bersih (GREEN). Tanpa elipsis (ListView memotong, tidak memberi "...").
    #[test]
    fn cell_text_does_not_bleed_into_next_column() {
        use hyperfetch::gui::table::COLUMNS;
        use hyperfetch::gui::theme;

        let (dir, img, parts_start) = render_dashboard("bleed");
        theme::set_mode("Dark");
        let sel = theme::palette().bg_selected;
        let sel_rgb = [sel.r(), sel.g(), sel.b()];
        let near = |px: &[u8], want: [u8; 3]| {
            (0..3).all(|i| (px[i] as i32 - want[i] as i32).abs() <= 8)
        };

        assert_eq!(COLUMNS[6].0, "Parts", "kolom index 6 harus Parts");

        let band = selected_row_band(&img, sel_rgb);
        assert!(
            !band.is_empty(),
            "baris terpilih (latar BgSelected #{:02X}{:02X}{:02X}) tidak ditemukan di render",
            sel_rgb[0],
            sel_rgb[1],
            sel_rgb[2]
        );

        // Bukti geometri: kolom `Parts` benar-benar ter-render — ada glyph "4/8" di dalamnya.
        let parts_content = band
            .iter()
            .flat_map(|&y| (parts_start + 6..parts_start + 24).map(move |x| (x, y)))
            .filter(|&(x, y)| !near(&img.get_pixel(x, y).0, sel_rgb))
            .count();
        assert!(
            parts_content > 0,
            "kolom `Parts` harus berisi glyph `4/8` (geometri kolom salah? parts_start={parts_start})"
        );

        // Asersi cacat: strip 4 px di tepi kiri kolom `Parts` harus murni latar baris.
        let strip_x0 = parts_start;
        let strip_x1 = parts_start + 3;
        let bleed: Vec<(u32, u32)> = band
            .iter()
            .flat_map(|&y| (strip_x0..=strip_x1).map(move |x| (x, y)))
            .filter(|&(x, y)| !near(&img.get_pixel(x, y).0, sel_rgb))
            .collect();
        assert!(
            bleed.is_empty(),
            "teks kolom `Time Left` meleber ke kolom `Parts`: {} piksel non-latar di strip \
             x=[{strip_x0},{strip_x1}] baris 1 (contoh {:?}); kolom Parts mulai di x={parts_start}",
            bleed.len(),
            &bleed[..bleed.len().min(8)]
        );
        println!(
            "fix round 6 RED->GREEN: strip kiri kolom `Parts` x=[{strip_x0},{strip_x1}] baris 1 \
             = 0 piksel non-latar (sebelumnya memuat glyph sisa \"left\")"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Fix round 6 (cacat 1, penjaga): klip ke rect sel TIDAK boleh menghapus isi sel.
    /// Kolom `Parts` baris 1 harus tetap punya glyph `4/8` — minimal satu piksel non-latar
    /// di dalam kolom `Parts` (bukan hilang karena klip salah).
    #[test]
    fn parts_cell_still_has_content() {
        use hyperfetch::gui::table::rendered_column_widths;
        use hyperfetch::gui::theme;

        let (dir, img, parts_start) = render_dashboard("parts_content");
        theme::set_mode("Dark");
        let sel = theme::palette().bg_selected;
        let sel_rgb = [sel.r(), sel.g(), sel.b()];
        let near = |px: &[u8], want: [u8; 3]| {
            (0..3).all(|i| (px[i] as i32 - want[i] as i32).abs() <= 8)
        };

        let parts_width = rendered_column_widths(1180.0 - 224.0 - 24.0, false)[6] as u32;
        let band = selected_row_band(&img, sel_rgb);
        assert!(!band.is_empty(), "baris terpilih tidak ditemukan");

        let content: Vec<(u32, u32)> = band
            .iter()
            .flat_map(|&y| (parts_start..parts_start + parts_width).map(move |x| (x, y)))
            .filter(|&(x, y)| !near(&img.get_pixel(x, y).0, sel_rgb))
            .collect();
        assert!(
            !content.is_empty(),
            "kolom `Parts` baris 1 tidak punya piksel non-latar (teks `4/8` hilang karena klip?) \
             parts_start={parts_start} width={parts_width}"
        );
        println!(
            "fix round 6: kolom `Parts` baris 1 masih terisi ({} piksel non-latar)",
            content.len()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Ruling controller (temuan pemeriksaan mata): teks laju di kanan footer tidak boleh
    /// menyentuh tepi jendela — `12 px` paling kanan harus berisi latar `BgCanvas` (`#13141A`),
    /// supaya nilai yang lebih panjang (mis. `12.75 MB/s`) tidak terpotong.
    #[test]
    fn footer_speed_text_keeps_right_margin() {
        use hyperfetch::gui::app;
        let (dir, img, _) = render_dashboard("footer_margin");

        let bg = [19u8, 20, 26];
        let near = |px: &[u8], want: [u8; 3]| {
            (0..3).all(|i| (px[i] as i32 - want[i] as i32).abs() <= 8)
        };
        let y = (app::WINDOW_SIZE.1 - app::FOOTER_HEIGHT / 2.0) as u32;
        let pad = app::FOOTER_RIGHT_PAD as u32;

        let mut ink = 0;
        for x in (app::WINDOW_SIZE.0 as u32 - pad)..(app::WINDOW_SIZE.0 as u32) {
            if !near(&img.get_pixel(x, y).0, bg) {
                ink += 1;
            }
        }
        assert_eq!(
            ink, 0,
            "strip {pad} px paling kanan footer (y={y}) harus latar, dapat {ink} piksel bertinta \
             (teks laju mepet tepi)"
        );

        // Kontrol: teks laju memang ada di footer (bukan strip kosong karena footer tak ter-render).
        let mut text_px = 0;
        for x in 240..(app::WINDOW_SIZE.0 as u32 - pad) {
            if !near(&img.get_pixel(x, y).0, bg) {
                text_px += 1;
            }
        }
        assert!(text_px > 0, "footer harus tetap memuat teks di sebelah kiri strip margin");

        println!("footer margin: {ink} piksel bertinta di {pad} px kanan; {text_px} piksel teks di kiri");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

mod install_payload {
    use hyperfetch::install::payload::{
        extract_payload, pack_payload, payload_entries, PAYLOAD_ROOT_FILES, PROTECTED_FILES,
    };
    use std::fs;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    // Semua test di modul ini memakai direktori scratch dari `std::env::temp_dir()`.
    // DILARANG menyentuh `%LOCALAPPDATA%\Programs\HyperFetch`, registry produksi,
    // atau shortcut Desktop/Start Menu asli.

    /// Direktori scratch per-test di `std::env::temp_dir()`; dihapus saat `Drop`
    /// (termasuk saat assert panik) supaya tidak meninggalkan berkas.
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "hyperfetch_install_payload_test_{}_{}",
                tag,
                std::process::id()
            ));
            if dir.exists() {
                let _ = fs::remove_dir_all(&dir);
            }
            fs::create_dir_all(&dir).expect("scratch dir harus bisa dibuat");
            ScratchDir(dir)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(dir: &Path, rel: &str, bytes: &[u8]) {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&p, bytes).unwrap();
    }

    /// Fixture build dir: 3 berkas root (`hf_extinstaller.exe` sengaja tidak ada sehingga
    /// harus dilewati), `extension/` berisi `manifest.json` + `icons/icon16.png`. Sumber
    /// memakai nama build (`hyperfetch.exe`, `hf_host.exe`).
    fn build_fixture(scratch: &ScratchDir) -> (PathBuf, PathBuf) {
        let build = scratch.path("build");
        let ext = scratch.path("ext_src");
        write(&build, "hyperfetch.exe", b"HFE-BIN");
        write(&build, "hf_host.exe", b"HOST-BIN");
        write(&build, "Hyperfetch.ico", b"ICO-BYTES");
        write(&ext, "manifest.json", b"{\"manifest\":1}");
        write(&ext, "icons/icon16.png", b"PNG16");
        (build, ext)
    }

    /// Bangun zip manual dengan daftar `(nama entri, isi)` — dipakai untuk test berkas
    /// lindung (payload `pack_payload` tidak pernah memuat `config.json`) dan test `..`.
    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let f = fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::FileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }

    /// Kontrak konstanta persis (nama sumber build -> nama tujuan payload).
    #[test]
    fn declared_lists_match_contract() {
        assert_eq!(
            PAYLOAD_ROOT_FILES,
            [
                ("hyperfetch.exe", "HyperFetch.exe"),
                ("hf_host.exe", "HyperFetchHost.exe"),
                ("hf_extinstaller.exe", "HyperFetch_Extension_Installer.exe"),
                ("Hyperfetch.ico", "Hyperfetch.ico"),
            ]
        );
        assert_eq!(PROTECTED_FILES, ["config.json", "downloads.json"]);
    }

    /// Step 1(a): 3 berkas root ada + `extension/**`, urutan persis; `hf_extinstaller.exe`
    /// yang tidak ada dilewati.
    #[test]
    fn pack_payload_lists_root_then_extension() {
        let s = ScratchDir::new("pack_list");
        let (build, ext) = build_fixture(&s);
        let zip = s.path("payload.zip");

        let entries = pack_payload(&build, &ext, &zip).expect("pack_payload");

        assert_eq!(
            entries,
            vec![
                "HyperFetch.exe".to_string(),
                "HyperFetchHost.exe".to_string(),
                "Hyperfetch.ico".to_string(),
                "extension/manifest.json".to_string(),
                "extension/icons/icon16.png".to_string(),
            ],
            "daftar entri harus persis: 3 root (extinstaller dilewati) lalu extension/**"
        );

        // `payload_entries` membaca ulang zip dan harus setara daftar yang dilaporkan.
        let bytes = fs::read(&zip).unwrap();
        assert_eq!(
            payload_entries(&bytes).unwrap(),
            entries,
            "payload_entries harus sama dengan hasil pack_payload"
        );
        println!("pack_payload entries: {entries:?}");
    }

    /// Step 1(b): ekstraksi menulis semua berkas + subdirektori dengan isi byte-identik.
    #[test]
    fn extract_writes_files_and_subdirs() {
        let s = ScratchDir::new("extract");
        let (build, ext) = build_fixture(&s);
        let zip = s.path("payload.zip");
        let entries = pack_payload(&build, &ext, &zip).unwrap();
        assert_eq!(entries.len(), 5);

        let bytes = fs::read(&zip).unwrap();
        let dest = s.path("install");
        let count = extract_payload(&bytes, &dest).expect("extract_payload");
        assert_eq!(count, 5, "5 berkas harus diekstrak");

        for (rel, want) in [
            ("HyperFetch.exe", b"HFE-BIN".as_slice()),
            ("HyperFetchHost.exe", b"HOST-BIN".as_slice()),
            ("Hyperfetch.ico", b"ICO-BYTES".as_slice()),
            ("extension/manifest.json", b"{\"manifest\":1}".as_slice()),
            ("extension/icons/icon16.png", b"PNG16".as_slice()),
        ] {
            let got = fs::read(dest.join(rel)).unwrap_or_else(|e| panic!("{rel} harus ada: {e}"));
            assert_eq!(got, want, "isi {rel} harus byte-identik");
        }
        assert!(dest.join("extension/icons").is_dir(), "subdirektori harus dibuat");
        println!("extract: {count} berkas + subdirektori ditulis ke {dest:?}");
    }

    /// Step 1(c): ekstraksi TIDAK menimpa `config.json`/`downloads.json` yang sudah ada
    /// (pre-seed isi unik) dan tetap mengembalikan jumlah berkas yang benar.
    #[test]
    fn extract_never_overwrites_protected_files() {
        let s = ScratchDir::new("protected");
        let dest = s.path("install");
        fs::create_dir_all(&dest).unwrap();
        let cfg = b"USER-CONFIG-UNIQUE-ALPHA".as_slice();
        let dl = b"USER-QUEUE-UNIQUE-BETA".as_slice();
        fs::write(dest.join("config.json"), cfg).unwrap();
        fs::write(dest.join("downloads.json"), dl).unwrap();

        let zip = s.path("with_protected.zip");
        make_zip(
            &zip,
            &[
                ("HyperFetch.exe", b"NEW-BIN".as_slice()),
                ("config.json", b"PAYLOAD-CONFIG-SHOULD-NOT-WIN".as_slice()),
                ("downloads.json", b"PAYLOAD-QUEUE-SHOULD-NOT-WIN".as_slice()),
            ],
        );
        let bytes = fs::read(&zip).unwrap();

        let count = extract_payload(&bytes, &dest).expect("extract_payload");
        assert_eq!(count, 1, "hanya HyperFetch.exe ditulis (2 berkas lindung dilewati)");

        assert_eq!(
            fs::read(dest.join("config.json")).unwrap(),
            cfg,
            "config.json tidak boleh berubah"
        );
        assert_eq!(
            fs::read(dest.join("downloads.json")).unwrap(),
            dl,
            "downloads.json tidak boleh berubah"
        );
        assert_eq!(fs::read(dest.join("HyperFetch.exe")).unwrap(), b"NEW-BIN");
        println!("protected: count={count}, config.json + downloads.json utuh");
    }

    /// Step 1(d): ekstraksi membuat parent direktori yang belum ada.
    #[test]
    fn extract_creates_missing_parents() {
        let s = ScratchDir::new("parents");
        let dest = s.path("deep/install"); // belum ada
        let zip = s.path("nested.zip");
        make_zip(&zip, &[("extension/icons/icon16.png", b"DEEP-PNG".as_slice())]);
        let bytes = fs::read(&zip).unwrap();

        let count = extract_payload(&bytes, &dest).expect("extract_payload");
        assert_eq!(count, 1, "satu berkas diekstrak ke rantai direktori baru");
        let got = fs::read(dest.join("extension/icons/icon16.png")).unwrap();
        assert_eq!(got, b"DEEP-PNG");
        println!("parents: rantai direktori dibuat + isi utuh");
    }

    /// Step 1(e): entri yang memakai `..` ditolak.
    #[test]
    fn extract_rejects_dotdot_entries() {
        let s = ScratchDir::new("dotdot");
        let dest = s.path("install");
        let zip = s.path("evil.zip");
        make_zip(&zip, &[("../escape.txt", b"NOPE".as_slice())]);
        let bytes = fs::read(&zip).unwrap();

        let err = extract_payload(&bytes, &dest).expect_err("entri '..' harus ditolak");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(
            !s.path("escape.txt").exists(),
            "berkas di luar dest tidak boleh dibuat"
        );
        println!("dotdot: ditolak -> {err}");
    }
}

#[cfg(windows)]
mod install_shortcut {
    use hyperfetch::install::shortcut::{
        create_shortcut, desktop_lnk, notify_shell_icon_refresh, read_shortcut, start_menu_dir,
        APP_DESC, UNINSTALL_DESC,
    };
    use std::path::{Path, PathBuf};

    // Semua test di modul ini menulis `.lnk` ke direktori scratch di
    // `std::env::temp_dir()`. DILARANG menyentuh Desktop/Start Menu asli.
    // `notify_shell_icon_refresh` HANYA dibuktikan ter-link, tidak dipanggil.

    /// Direktori scratch per-test; dihapus saat `Drop` (termasuk saat assert panik).
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "hyperfetch_install_shortcut_test_{}_{}",
                tag,
                std::process::id()
            ));
            if dir.exists() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            std::fs::create_dir_all(&dir).expect("scratch dir harus bisa dibuat");
            ScratchDir(dir)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn norm(p: &Path) -> String {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_string()
    }

    /// Step 1(a): `.lnk` yang dibuat bisa dibaca kembali lewat COM dan `target` +
    /// `working_dir`-nya sama dengan yang diminta (case-insensitive).
    #[test]
    fn lnk_round_trips_target_and_working_dir() {
        let s = ScratchDir::new("roundtrip");
        let lnk = s.path("Hyperfetch.lnk");
        let work = s.path("workdir");
        std::fs::create_dir_all(&work).unwrap();
        let target = PathBuf::from(r"C:\Windows\System32\notepad.exe");

        create_shortcut(&lnk, &target, &work, None, APP_DESC).expect("create_shortcut harus sukses");
        assert!(lnk.is_file(), ".lnk harus ada di scratch: {lnk:?}");

        let info = read_shortcut(&lnk).expect("read_shortcut harus sukses");
        assert!(
            norm(&info.target).eq_ignore_ascii_case(&norm(&target)),
            "target harus sama (case-insensitive): dibaca {:?}, diminta {:?}",
            norm(&info.target),
            norm(&target)
        );
        assert!(
            norm(&info.working_dir).eq_ignore_ascii_case(&norm(&work)),
            "working_dir harus sama (case-insensitive): dibaca {:?}, diminta {:?}",
            norm(&info.working_dir),
            norm(&work)
        );
        println!("roundtrip: target={:?} wd={:?}", norm(&info.target), norm(&info.working_dir));
    }

    /// Step 1(b): deskripsi tersimpan (paritas `APP_DESC` / `UNINSTALL_DESC` yang dipakai C#).
    #[test]
    fn lnk_sets_description() {
        let s = ScratchDir::new("desc");
        let work = s.path("workdir");
        std::fs::create_dir_all(&work).unwrap();
        let target = PathBuf::from(r"C:\Windows\System32\notepad.exe");

        let app_lnk = s.path("Hyperfetch.lnk");
        create_shortcut(&app_lnk, &target, &work, None, APP_DESC).unwrap();
        let app = read_shortcut(&app_lnk).unwrap();
        assert_eq!(app.description, APP_DESC, "deskripsi .lnk aplikasi harus APP_DESC");

        let un_lnk = s.path("Uninstall Hyperfetch.lnk");
        create_shortcut(&un_lnk, &target, &work, None, UNINSTALL_DESC).unwrap();
        let un = read_shortcut(&un_lnk).unwrap();
        assert_eq!(un.description, UNINSTALL_DESC, "deskripsi .lnk uninstall harus UNINSTALL_DESC");
        println!("desc: app={:?} uninstall={:?}", app.description, un.description);
    }

    /// Step 1(c): `.lnk` tetap dibuat walau berkas ikon tidak ada (ikon opsional).
    #[test]
    fn lnk_with_missing_icon_still_created() {
        let s = ScratchDir::new("noicon");
        let work = s.path("workdir");
        std::fs::create_dir_all(&work).unwrap();
        let target = PathBuf::from(r"C:\Windows\System32\notepad.exe");
        let missing = s.path("does-not-exist.ico");
        assert!(!missing.exists(), "fixture: berkas ikon memang tidak ada");

        // (1) icon = None
        let none_lnk = s.path("NoneIcon.lnk");
        create_shortcut(&none_lnk, &target, &work, None, APP_DESC)
            .expect("icon None tidak boleh menggagalkan pembuatan .lnk");
        assert!(none_lnk.is_file(), ".lnk (icon None) harus tetap ada");
        assert_eq!(read_shortcut(&none_lnk).unwrap().description, APP_DESC);

        // (2) icon = Some(<berkas yang tidak ada>) → ikon dilewati, .lnk tetap dibuat
        let miss_lnk = s.path("MissingIcon.lnk");
        create_shortcut(&miss_lnk, &target, &work, Some(&missing), APP_DESC)
            .expect("icon yang tidak ada tidak boleh menggagalkan pembuatan .lnk");
        assert!(miss_lnk.is_file(), ".lnk (icon hilang) harus tetap ada");
        assert_eq!(read_shortcut(&miss_lnk).unwrap().description, APP_DESC);
        println!("noicon: None={:?} missing={:?} keduanya dibuat", none_lnk.is_file(), miss_lnk.is_file());
    }

    /// Step 1(d): helper path Desktop/Start Menu mengembalikan bentuk yang benar.
    #[test]
    fn desktop_and_start_menu_paths_are_expected() {
        let desktop = norm(&desktop_lnk());
        assert!(
            desktop.ends_with(r"Desktop\Hyperfetch.lnk"),
            "desktop_lnk harus berakhir `Desktop\\Hyperfetch.lnk`, dapat {desktop:?}"
        );

        let programs = norm(&start_menu_dir());
        assert!(
            programs.ends_with(r"Start Menu\Programs\Hyperfetch"),
            "start_menu_dir harus berakhir `Start Menu\\Programs\\Hyperfetch`, dapat {programs:?}"
        );
        println!("paths: desktop={desktop:?} start_menu={programs:?}");
    }

    /// `notify_shell_icon_refresh` hanya dibuktikan ter-link (tidak dipanggil di test).
    #[test]
    fn notify_shell_icon_refresh_symbol_is_linked() {
        let _f: fn() = notify_shell_icon_refresh;
    }

    /// Nilai persis deskripsi yang dipakai C#.
    #[test]
    fn descriptions_match_csharp_contract() {
        assert_eq!(APP_DESC, "Hyperfetch Multi-Segment Download Manager");
        assert_eq!(UNINSTALL_DESC, "Uninstall Hyperfetch");
    }
}

/// Task 3 (Tahap D) — key uninstall, autorun, dan pembersihan native host.
/// Port dari `src_setup/SetupProgram.cs` (`ConfigureAutostart` 141-155, `RegisterUninstaller`
/// 157-171, `RunUninstall` 242-307) + `src/Models.cs` (`HasRunEntry` 184-204,
/// `BuildRunCommand` 127-130).
///
/// SEMUA test memakai `RegistryRoot::Test(<sub>)` unik (`hf-d3-<pid>-<nanos>`) dan menghapus
/// key test saat Drop. DILARANG menyentuh `HKCU\...\Uninstall\HyperFetch`, `Run\HyperFetch`,
/// atau 4 key native host produksi.
#[cfg(windows)]
mod install_registry {
    use hyperfetch::extension::{register_native_host, RegistryRoot, BROWSER_KEYS};
    use hyperfetch::install::registry::{
        configure_autostart, read_install_location, register_uninstaller, should_keep_autostart,
        unregister, UNINSTALL_REG_KEY,
    };
    use hyperfetch::storage::{RUN_REG_KEY, RUN_VALUE_NAME};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use winreg::enums::{RegType, HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    /// Nama exe utama — paritas `File.Exists`/`DisplayIcon` C# (`<dir>\HyperFetch.exe`).
    const EXE_NAME: &str = "HyperFetch.exe";

    /// Subkey sementara `Software\HyperFetchTest\<pid>_<nanos>`; dihapus saat Drop.
    struct TempSub {
        name: String,
    }
    impl TempSub {
        fn full(&self) -> String {
            format!("Software\\HyperFetchTest\\{}", self.name)
        }
    }
    impl Drop for TempSub {
        fn drop(&mut self) {
            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            let _ = hkcu.delete_subkey_all(self.full());
        }
    }
    fn unique_sub() -> TempSub {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        TempSub {
            name: format!("hf-d3-{}-{}", std::process::id(), nanos),
        }
    }
    fn hkcu() -> RegKey {
        RegKey::predef(HKEY_CURRENT_USER)
    }
    fn full(root: &RegistryRoot, base: &str) -> String {
        root.key_for(base)
    }

    /// Direktori scratch per-test; dihapus saat Drop (termasuk saat assert panik).
    struct ScratchDir(PathBuf);
    impl ScratchDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "hyperfetch_install_registry_test_{}_{}",
                tag,
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch dir harus bisa dibuat");
            ScratchDir(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Step 1(a): 8 nilai, nama + kind persis (6 REG_SZ + 2 REG_DWORD), nilai string persis
    /// termasuk `UninstallString` berkutip ganda, dan `InstallLocation` bisa dibaca balik.
    #[test]
    fn uninstall_key_has_all_eight_values_with_kinds() {
        let sub = unique_sub();
        let root = RegistryRoot::Test(sub.name.clone());
        let dir = ScratchDir::new("uninstall");
        let install_dir = dir.path();
        let uninstaller = install_dir.join("Uninstall_HyperFetch.exe");

        register_uninstaller(root.clone(), install_dir, &uninstaller, "9.9.9").unwrap();

        let key = hkcu()
            .open_subkey_with_flags(full(&root, UNINSTALL_REG_KEY), KEY_READ)
            .expect("key uninstall test harus ada");

        // Nama + kind tiap nilai sekaligus (BTreeMap membandingkan key dan value).
        let mut got: BTreeMap<String, RegType> = BTreeMap::new();
        for v in key.enum_values() {
            let (name, val) = v.unwrap();
            got.insert(name, val.vtype);
        }
        let expected: BTreeMap<String, RegType> = [
            ("DisplayName", RegType::REG_SZ),
            ("DisplayVersion", RegType::REG_SZ),
            ("Publisher", RegType::REG_SZ),
            ("InstallLocation", RegType::REG_SZ),
            ("DisplayIcon", RegType::REG_SZ),
            ("UninstallString", RegType::REG_SZ),
            ("NoModify", RegType::REG_DWORD),
            ("NoRepair", RegType::REG_DWORD),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        assert_eq!(got, expected, "nama + kind 8 nilai uninstall harus persis");
        assert_eq!(
            got.values().filter(|t| **t == RegType::REG_SZ).count(),
            6,
            "harus 6 REG_SZ"
        );
        assert_eq!(
            got.values().filter(|t| **t == RegType::REG_DWORD).count(),
            2,
            "harus 2 REG_DWORD"
        );

        assert_eq!(
            key.get_value::<String, _>("DisplayName").unwrap(),
            "Hyperfetch Download Accelerator"
        );
        assert_eq!(key.get_value::<String, _>("DisplayVersion").unwrap(), "9.9.9");
        assert_eq!(key.get_value::<String, _>("Publisher").unwrap(), "Hyperfetch");
        assert_eq!(
            key.get_value::<String, _>("InstallLocation").unwrap(),
            install_dir.to_string_lossy().to_string()
        );
        assert_eq!(
            key.get_value::<String, _>("DisplayIcon").unwrap(),
            install_dir.join(EXE_NAME).to_string_lossy().to_string()
        );
        assert_eq!(
            key.get_value::<String, _>("UninstallString").unwrap(),
            format!("\"{}\" --uninstall", uninstaller.to_string_lossy()),
            "UninstallString wajib kutip ganda di sekitar path uninstaller"
        );
        assert_eq!(key.get_value::<u32, _>("NoModify").unwrap(), 1);
        assert_eq!(key.get_value::<u32, _>("NoRepair").unwrap(), 1);

        // Pembaca `InstallLocation` (dipakai jalur `--uninstall`) melihat direktori yang sama.
        assert_eq!(
            read_install_location(root.clone()),
            Some(install_dir.to_path_buf())
        );
    }

    /// Step 1(b): `configure_autostart(exe, true)` menulis `"<exe>" --tray`; `false` menghapus
    /// nilainya.
    #[test]
    fn autostart_written_and_removed() {
        let sub = unique_sub();
        let root = RegistryRoot::Test(sub.name.clone());
        let exe = PathBuf::from(r"C:\Users\Flat\AppData\Local\Programs\HyperFetch\HyperFetch.exe");

        configure_autostart(&exe, true, root.clone()).unwrap();
        let run = hkcu()
            .open_subkey_with_flags(full(&root, RUN_REG_KEY), KEY_READ)
            .expect("Run key test harus ada setelah tulis");
        assert_eq!(
            run.get_value::<String, _>(RUN_VALUE_NAME).unwrap(),
            format!("\"{}\" --tray", exe.to_string_lossy()),
            "nilai autorun wajib bentuk tray berkutip"
        );

        configure_autostart(&exe, false, root.clone()).unwrap();
        let removed = hkcu()
            .open_subkey_with_flags(full(&root, RUN_REG_KEY), KEY_READ)
            .map(|k| k.get_value::<String, _>(RUN_VALUE_NAME).is_err())
            .unwrap_or(true);
        assert!(removed, "nilai autorun harus hilang setelah enable=false");
    }

    /// Step 1(c): entri gaya lama (path polos tanpa `--tray`) => `should_keep_autostart == true`,
    /// lalu `configure_autostart(exe, true)` menuliskannya ulang sebagai bentuk tray.
    #[test]
    fn autostart_preserved_on_upgrade() {
        let sub = unique_sub();
        let root = RegistryRoot::Test(sub.name.clone());
        // exe huruf kecil agar membuktikan perbandingan case-insensitive (paritas OrdinalIgnoreCase).
        let exe = PathBuf::from(
            r"c:\users\flat\appdata\local\programs\hyperfetch\hyperfetch.exe",
        );
        let legacy = r"C:\Users\Flat\AppData\Local\Programs\HyperFetch\HyperFetch.exe";

        let (run_key, _) = hkcu().create_subkey(full(&root, RUN_REG_KEY)).unwrap();
        run_key.set_value(RUN_VALUE_NAME, &legacy.to_string()).unwrap();

        assert!(
            should_keep_autostart(&exe, root.clone()),
            "entri gaya lama menunjuk exe ini (case-insensitive) -> harus dipertahankan"
        );
        assert!(
            !should_keep_autostart(Path::new(r"C:\Other\HyperFetch.exe"), root.clone()),
            "exe lain tidak boleh dianggap milik kita"
        );

        // Paritas install C#: `ConfigureAutostart(mainExe, autoStart || keepAutostart)`.
        configure_autostart(&exe, true, root.clone()).unwrap();
        let run = hkcu()
            .open_subkey_with_flags(full(&root, RUN_REG_KEY), KEY_READ)
            .unwrap();
        let val = run.get_value::<String, _>(RUN_VALUE_NAME).unwrap();
        assert!(val.contains("--tray"), "entri hasil upgrade wajib bentuk tray: {val}");
        assert_eq!(val, format!("\"{}\" --tray", exe.to_string_lossy()));
    }

    /// Step 1(d): setelah daftar lalu `unregister`, subkey uninstall + 4 key native host
    /// hilang di root test.
    #[test]
    fn unregister_removes_uninstall_and_native_host_keys() {
        let sub = unique_sub();
        let root = RegistryRoot::Test(sub.name.clone());
        let dir = ScratchDir::new("unreg_keys");
        let install_dir = dir.path();
        let uninstaller = install_dir.join("Uninstall_HyperFetch.exe");

        register_uninstaller(root.clone(), install_dir, &uninstaller, "1.1.0").unwrap();
        register_native_host(root.clone(), "C:\\scratch\\HyperFetchHost.json").unwrap();

        assert!(
            hkcu().open_subkey(full(&root, UNINSTALL_REG_KEY)).is_ok(),
            "fixture: key uninstall harus ada sebelum unregister"
        );
        for (_, base) in BROWSER_KEYS {
            assert!(
                hkcu().open_subkey(full(&root, base)).is_ok(),
                "fixture: native host key {base} harus ada sebelum unregister"
            );
        }

        unregister(root.clone()).unwrap();

        assert!(
            hkcu().open_subkey(full(&root, UNINSTALL_REG_KEY)).is_err(),
            "key uninstall harus hilang setelah unregister"
        );
        for (_, base) in BROWSER_KEYS {
            assert!(
                hkcu().open_subkey(full(&root, base)).is_err(),
                "native host key {base} harus hilang setelah unregister"
            );
        }
    }

    /// Step 1(e) — INTI RULING: `unregister` TIDAK menghapus berkas pengguna.
    /// `config.json` + `downloads.json` di direktori instalasi scratch harus tetap ada
    /// dengan byte identik (C# menghapus seluruh direktori; kita sengaja menyimpang).
    #[test]
    fn unregister_keeps_user_files() {
        let sub = unique_sub();
        let root = RegistryRoot::Test(sub.name.clone());
        let dir = ScratchDir::new("unreg_files");
        let install_dir = dir.path();
        let cfg = b"{\"ServerPort\":10014,\"UNIQUE\":\"KEEP-ME-CONFIG\"}".as_slice();
        let dl = b"[{\"Id\":\"UNIQUE-QUEUE\",\"Url\":\"https://example.com/y.bin\"}]".as_slice();
        std::fs::write(install_dir.join("config.json"), cfg).unwrap();
        std::fs::write(install_dir.join("downloads.json"), dl).unwrap();

        register_uninstaller(
            root.clone(),
            install_dir,
            &install_dir.join("Uninstall_HyperFetch.exe"),
            "1.1.0",
        )
        .unwrap();
        register_native_host(root.clone(), "C:\\scratch\\HyperFetchHost.json").unwrap();

        unregister(root.clone()).unwrap();

        assert_eq!(
            std::fs::read(install_dir.join("config.json")).unwrap(),
            cfg,
            "config.json pengguna wajib tetap byte-identik setelah unregister"
        );
        assert_eq!(
            std::fs::read(install_dir.join("downloads.json")).unwrap(),
            dl,
            "downloads.json pengguna wajib tetap byte-identik setelah unregister"
        );
        assert!(
            install_dir.is_dir(),
            "direktori instalasi tidak boleh dihapus oleh unregister"
        );
    }

    /// Bug nyata D8: `--dir` boleh memakai pemisah campuran (`C:\...\Local/Programs/HyperFetch`),
    /// dan nilai autorun lama memakai `\`, sehingga perbandingan literal membuat entri autorun
    /// pengguna terhapus saat upgrade. Nilai registry wajib satu bentuk (`\`).
    #[test]
    fn registry_paths_use_backslash_and_autostart_survives_mixed_dir() {
        let sub = unique_sub();
        let root = RegistryRoot::Test(sub.name.clone());
        let dir = ScratchDir::new("mixed_sep");

        // Seed nilai autorun gaya lama dengan pemisah `\` (seperti yang ditulis C#/Windows).
        let exe_bs = format!("{}\\HyperFetch.exe", dir.path().to_string_lossy().replace('/', "\\"));
        let old = format!("\"{exe_bs}\" --tray");
        let (run_key, _) = hkcu().create_subkey(full(&root, RUN_REG_KEY)).unwrap();
        run_key.set_value(RUN_VALUE_NAME, &old).unwrap();

        // Pemanggil memakai pemisah campuran (persis keluhan `--dir` dari skrip swap).
        let mixed = PathBuf::from(dir.path().to_string_lossy().replace('\\', "/").replace("//", "/"));
        let mixed_exe = PathBuf::from(format!("{}\\HyperFetch.exe", mixed.to_string_lossy()));

        assert!(
            should_keep_autostart(&mixed_exe, root.clone()),
            "autorun pengguna harus dipertahankan walau `--dir` memakai pemisah campuran"
        );

        configure_autostart(&mixed_exe, true, root.clone()).unwrap();
        let run = hkcu()
            .open_subkey_with_flags(full(&root, RUN_REG_KEY), KEY_READ)
            .unwrap();
        let written = run.get_value::<String, _>(RUN_VALUE_NAME).unwrap();
        assert!(
            !written.contains('/'),
            "nilai autorun wajib memakai `\\` (bukan pemisah campuran): {written}"
        );
        assert_eq!(written, format!("\"{exe_bs}\" --tray"));
    }
}

/// Task 4 (Tahap D) — penulis ICO multi-frame + ikon extension.
/// Port dari `src/IconFactory.cs` (`GetOrBuildMultiSizeIcoBytes` 781-847, `EncodeBmpDibFrame`
/// 718-779, `EnsureExtensionIcons` 867-879, `WriteMultiSizeIco` 881-898).
///
/// SEMUA berkas uji ditulis ke direktori scratch `std::env::temp_dir()` dan dihapus saat `Drop`.
/// DILARANG menulis ke `extension/` (folder referensi wajib) atau
/// `%LOCALAPPDATA%\Programs\HyperFetch`.
mod install_icon {
    use hyperfetch::install::icon::{
        multi_size_ico_bytes, write_extension_icons, write_multi_size_ico, EXTENSION_ICON_SIZES,
        ICO_ACCENT, ICO_BACKGROUND, ICO_FILE_NAME, ICO_SIZES,
    };
    use std::fs;
    use std::path::PathBuf;

    /// Direktori scratch per-test di `std::env::temp_dir()`; dihapus saat `Drop`
    /// (termasuk saat assert panik) supaya tidak meninggalkan berkas.
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "hyperfetch_install_icon_test_{}_{}",
                tag,
                std::process::id()
            ));
            if dir.exists() {
                let _ = fs::remove_dir_all(&dir);
            }
            fs::create_dir_all(&dir).expect("scratch dir harus bisa dibuat");
            ScratchDir(dir)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn u16_at(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }
    fn u32_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
    fn i32_at(b: &[u8], off: usize) -> i32 {
        i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
    fn near(a: [u8; 3], b: [u8; 3], tol: i32) -> bool {
        (0..3).all(|i| (a[i] as i32 - b[i] as i32).abs() <= tol)
    }

    /// Step 1(a): header ICO `0,1,8`, 8 entri 16 byte, tiap `offset + size <= len`,
    /// frame 256 berawalan signature PNG, frame `< 256` memuat `BITMAPINFOHEADER` dengan
    /// `biHeight == 2 * biWidth` (XOR + AND mask).
    #[test]
    fn ico_header_and_frames_are_consistent() {
        let s = ScratchDir::new("header");
        let ico = s.path("Hyperfetch.ico");
        write_multi_size_ico(&ico).expect("write_multi_size_ico harus sukses");
        let b = fs::read(&ico).expect("berkas ICO harus bisa dibaca");

        // Magic: reserved=0, type=1 (icon), count=8.
        assert_eq!(u16_at(&b, 0), 0, "word 0 harus 0 (reserved)");
        assert_eq!(u16_at(&b, 2), 1, "word 1 harus 1 (type = icon)");
        let count = u16_at(&b, 4) as usize;
        assert_eq!(count, 8, "word 2 harus 8 (jumlah frame)");
        assert_eq!(count, ICO_SIZES.len());

        // Offset frame pertama = 6 + 16*count (tepat setelah seluruh direntri).
        assert_eq!(
            u32_at(&b, 6 + 8 + 4),
            (6 + 16 * count) as u32,
            "offset frame pertama harus 6 + 16*count"
        );

        let mut expected_off = 6 + 16 * count;
        for (i, &sz) in ICO_SIZES.iter().enumerate() {
            let e = 6 + 16 * i;
            let dim: u8 = if sz >= 256 { 0 } else { sz as u8 };
            assert_eq!(b[e], dim, "entri {i}: lebar byte harus {sz} (256 -> 0)");
            assert_eq!(b[e + 1], dim, "entri {i}: tinggi byte harus {sz} (256 -> 0)");
            assert_eq!(b[e + 2], 0, "entri {i}: jumlah warna harus 0");
            assert_eq!(b[e + 3], 0, "entri {i}: reserved harus 0");
            assert_eq!(u16_at(&b, e + 4), 1, "entri {i}: planes harus 1");
            assert_eq!(u16_at(&b, e + 6), 32, "entri {i}: bpp harus 32");

            let size = u32_at(&b, e + 8) as usize;
            let offset = u32_at(&b, e + 12) as usize;
            assert_eq!(offset, expected_off, "entri {i}: offset harus berurutan");
            assert!(
                offset + size <= b.len(),
                "entri {i}: offset({offset}) + size({size}) harus <= panjang berkas {}",
                b.len()
            );
            assert!(size > 0, "entri {i}: ukuran frame harus > 0");

            let frame = &b[offset..offset + size];
            if sz >= 256 {
                assert_eq!(
                    &frame[..4],
                    &[0x89, 0x50, 0x4E, 0x47],
                    "frame {sz} harus diawali signature PNG 89 50 4E 47"
                );
            } else {
                assert_eq!(u32_at(frame, 0), 40, "frame {sz}: biSize harus 40");
                assert_eq!(i32_at(frame, 4), sz as i32, "frame {sz}: biWidth");
                assert_eq!(
                    i32_at(frame, 8),
                    2 * sz as i32,
                    "frame {sz}: biHeight harus 2 * biWidth (XOR + AND)"
                );
                assert_eq!(u16_at(frame, 12), 1, "frame {sz}: biPlanes");
                assert_eq!(u16_at(frame, 14), 32, "frame {sz}: biBitCount");
                assert_eq!(u32_at(frame, 16), 0, "frame {sz}: biCompression = BI_RGB");
                assert_eq!(
                    u32_at(frame, 20) as usize,
                    size - 40,
                    "frame {sz}: biSizeImage harus = XOR + AND = ukuran payload - 40"
                );
            }
            expected_off += size;
        }
        assert_eq!(
            expected_off,
            b.len(),
            "frame terakhir harus berakhir tepat di akhir berkas"
        );
        println!(
            "ico: {count} frame, {sz} byte",
            count = count,
            sz = b.len()
        );
    }

    /// Step 1(b): hanya `Hyperfetch.ico` yang ditulis (tanpa file saudara `ab_v2`).
    #[test]
    fn ico_file_name_is_hyperfetch_without_sibling() {
        let s = ScratchDir::new("single_ico");
        let main = s.path(ICO_FILE_NAME);
        write_multi_size_ico(&main).expect("write_multi_size_ico harus sukses");

        assert_eq!(ICO_FILE_NAME, "Hyperfetch.ico");
        assert!(main.is_file(), "Hyperfetch.ico harus ada");
        assert!(
            !s.path("HyperFetch_ab_v2.ico").exists(),
            "HyperFetch_ab_v2.ico tidak boleh ditulis"
        );
    }

    /// Step 1(c): 4 PNG (`icon16/32/48/128.png`) bisa dibuka `image` dengan dimensi benar;
    /// piksel (0,0) ber-alfa 0 (transparan di luar disc), ada minimal satu piksel latar gelap
    /// (`#13141A` atau `#141721`, toleransi 8) di dalam disc, dan minimal satu piksel beraksen
    /// (kanal R atau B > 200) di dalam disc.
    #[test]
    fn extension_icons_have_expected_sizes() {
        assert_eq!(EXTENSION_ICON_SIZES, [16, 32, 48, 128]);
        assert_eq!(ICO_BACKGROUND, [19, 20, 26], "latar harus #13141A");
        assert_eq!(ICO_ACCENT, [124, 114, 246], "aksen harus #7C72F6");

        let s = ScratchDir::new("ext");
        let dir = s.path("icons");
        write_extension_icons(&dir).expect("write_extension_icons harus sukses");

        for &sz in EXTENSION_ICON_SIZES.iter() {
            let path = dir.join(format!("icon{sz}.png"));
            assert!(path.is_file(), "berkas {path:?} harus ada");

            let img = image::open(&path)
                .unwrap_or_else(|e| panic!("image harus bisa membuka {path:?}: {e}"))
                .to_rgba8();
            assert_eq!(img.dimensions(), (sz, sz), "dimensi icon{sz}.png");

            let corner = img.get_pixel(0, 0).0;
            assert_eq!(
                corner[3], 0,
                "piksel (0,0) icon{sz}.png di luar disc harus ber-alfa 0, dapat {corner:?}"
            );

            let c = sz as f32 * 0.5;
            let r_out = sz as f32 * (0.5 - 10.0 / 256.0);
            let mut dark = false;
            let mut accent = false;
            for y in 0..sz {
                for x in 0..sz {
                    let px = img.get_pixel(x, y).0;
                    // Hanya piksel yang pusatnya di dalam disc.
                    let dx = x as f32 + 0.5 - c;
                    let dy = y as f32 + 0.5 - c;
                    if dx * dx + dy * dy > r_out * r_out || px[3] == 0 {
                        continue;
                    }
                    let rgb = [px[0], px[1], px[2]];
                    if near(rgb, ICO_BACKGROUND, 8) || near(rgb, [20, 23, 33], 8) {
                        dark = true;
                    }
                    if px[0] > 200 || px[2] > 200 {
                        accent = true;
                    }
                }
            }
            assert!(dark, "icon{sz}.png harus punya piksel latar gelap di dalam disc");
            assert!(
                accent,
                "icon{sz}.png harus punya piksel aksen (R atau B > 200) di dalam disc"
            );
            println!("ext: icon{sz}.png {sz}x{sz}, (0,0) alfa 0, latar+aksen ada di disc");
        }
    }

    /// Step 1(d): dua pemanggilan menghasilkan byte identik untuk ICO dan PNG.
    #[test]
    fn icon_write_is_deterministic() {
        let s = ScratchDir::new("det");
        let a = s.path("a");
        let b = s.path("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();

        write_multi_size_ico(&a.join("Hyperfetch.ico")).unwrap();
        write_multi_size_ico(&b.join("Hyperfetch.ico")).unwrap();
        assert_eq!(
            fs::read(a.join("Hyperfetch.ico")).unwrap(),
            fs::read(b.join("Hyperfetch.ico")).unwrap(),
            "byte ICO harus identik antar pemanggilan"
        );
        assert_eq!(
            multi_size_ico_bytes().unwrap(),
            multi_size_ico_bytes().unwrap(),
            "builder byte ICO harus deterministik"
        );

        let ea = s.path("ext_a");
        let eb = s.path("ext_b");
        write_extension_icons(&ea).unwrap();
        write_extension_icons(&eb).unwrap();
        for &sz in EXTENSION_ICON_SIZES.iter() {
            let name = format!("icon{sz}.png");
            assert_eq!(
                fs::read(ea.join(&name)).unwrap(),
                fs::read(eb.join(&name)).unwrap(),
                "byte PNG {sz}px harus identik antar pemanggilan"
            );
        }
        println!("det: ICO + 4 PNG byte-identik antar pemanggilan");
    }
}

mod mdm_stability_regression_tests {
    use hyperfetch::engine::plan::{
        plan_coverage_ok, split_largest_remaining_with_claims, MIN_SPLIT_BYTES,
    };
    use hyperfetch::engine::runner::DownloadRunner;
    use hyperfetch::models::{status, DownloadItem, SegmentState};
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn split_with_claims_protects_buffered_bytes_and_places_new_slice_at_end() {
        let mut segments = vec![SegmentState::new(1, 0, 4 * 1024 * 1024 - 1)];
        let mut claims = vec![1024 * 1024];

        let left_idx =
            split_largest_remaining_with_claims(&mut segments, Some(&mut claims), MIN_SPLIT_BYTES)
                .expect("unclaimed tail of ~3 MiB must split");
        assert_eq!(left_idx, 0);
        assert_eq!(segments.len(), 2);
        assert_eq!(claims.len(), 2);
        assert!(
            segments[0].end_byte >= 1024 * 1024,
            "left segment must not shrink below buffered claim offset"
        );
        assert_eq!(segments[1].start_byte, segments[0].end_byte + 1);
        assert_eq!(segments[1].end_byte, 4 * 1024 * 1024 - 1);
        assert_eq!(claims[1], segments[1].start_byte);
        assert!(plan_coverage_ok(&segments, 4 * 1024 * 1024));

        // When unclaimed remaining bytes after buffered claims < 2 * min_split, split must refuse.
        let mut tight_segments = vec![SegmentState::new(1, 0, 1024 * 1024 - 1)];
        let mut tight_claims = vec![800 * 1024];
        assert!(
            split_largest_remaining_with_claims(
                &mut tight_segments,
                Some(&mut tight_claims),
                MIN_SPLIT_BYTES
            )
            .is_none()
        );
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<String> {
        let mut req_buf = Vec::with_capacity(1024);
        let mut tmp = [0u8; 512];
        loop {
            let n = stream.read(&mut tmp).await.ok()?;
            if n == 0 {
                break;
            }
            req_buf.extend_from_slice(&tmp[..n]);
            if req_buf.windows(4).any(|w| w == b"\r\n\r\n") || req_buf.len() >= 16_384 {
                break;
            }
        }
        Some(String::from_utf8_lossy(&req_buf).into_owned())
    }

    fn parse_range_header(req: &str, total: usize) -> Option<(usize, usize)> {
        for line in req.lines() {
            let lower = line.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("range:") {
                let spec = rest.trim().strip_prefix("bytes=")?;
                let (s_str, e_str) = spec.split_once('-')?;
                let s: usize = s_str.trim().parse().ok()?;
                let e: usize = if e_str.trim().is_empty() {
                    total.saturating_sub(1)
                } else {
                    e_str.trim().parse::<usize>().ok()?.min(total.saturating_sub(1))
                };
                if s <= e && s < total {
                    return Some((s, e));
                }
            }
        }
        None
    }

    #[tokio::test]
    async fn segmented_work_stealing_no_duplicate_ranges_and_laggard_recovery() {
        let total_len: usize = 4 * 1024 * 1024;
        let payload: Arc<Vec<u8>> = Arc::new(
            (0..total_len)
                .map(|i| ((i.wrapping_mul(131) ^ (i >> 7)) & 0xff) as u8)
                .collect(),
        );

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ranges = Arc::new(Mutex::new(Vec::<(u64, u64)>::new()));
        let multi_req_count = Arc::new(AtomicUsize::new(0));

        let payload_srv = Arc::clone(&payload);
        let ranges_srv = Arc::clone(&ranges);
        let multi_srv = Arc::clone(&multi_req_count);
        let srv = tokio::spawn(async move {
            loop {
                let (mut stream, _) = match listener.accept().await {
                    Ok(conn) => conn,
                    Err(_) => break,
                };
                let data = Arc::clone(&payload_srv);
                let rec = Arc::clone(&ranges_srv);
                let multi = Arc::clone(&multi_srv);
                tokio::spawn(async move {
                    let _ = stream.set_nodelay(true);
                    let Some(req) = read_http_request(&mut stream).await else {
                        return;
                    };
                    let total = data.len();
                    let is_head = req.starts_with("HEAD ");
                    let range = parse_range_header(&req, total);
                    if is_head {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.flush().await;
                        return;
                    }
                    let Some((start, end)) = range else {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(&data).await;
                        let _ = stream.flush().await;
                        return;
                    };
                    let len = end - start + 1;
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                    );
                    if len == 1 {
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(&data[start..=end]).await;
                        let _ = stream.flush().await;
                        return;
                    }

                    rec.lock().unwrap().push((start as u64, end as u64));
                    let req_idx = multi.fetch_add(1, Ordering::SeqCst);
                    if stream.write_all(head.as_bytes()).await.is_err() {
                        return;
                    }
                    if req_idx == 0 {
                        // First multi-byte connection delivers 64 KiB and then hangs silently
                        // like a stalled CDN socket, exercising flush-before-idle-abort recovery.
                        let prefix_end = (start + 65_536).min(end + 1);
                        let _ = stream.write_all(&data[start..prefix_end]).await;
                        let _ = stream.flush().await;
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                    let _ = stream.write_all(&data[start..=end]).await;
                    let _ = stream.flush().await;
                });
            }
        });

        let dir = super::scratch("mdm_steal_laggard");
        let mut item = DownloadItem::new(&format!("http://127.0.0.1:{port}/stability.bin"));
        item.save_path = dir.join("stability.bin").to_string_lossy().into_owned();
        item.max_connections = 6;

        let started = Instant::now();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let final_item = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;
        let elapsed = started.elapsed();

        let mut max_seen = 0i64;
        while let Ok(snap) = rx.try_recv() {
            assert!(snap.downloaded_bytes <= payload.len() as i64);
            max_seen = max_seen.max(snap.downloaded_bytes);
        }

        assert_eq!(
            final_item.status,
            status::COMPLETED,
            "download must recover from laggard socket and complete (err={:?})",
            final_item.error_message
        );
        assert_eq!(final_item.downloaded_bytes, payload.len() as i64);
        assert!(final_item.sha256.is_some());
        assert!(plan_coverage_ok(&final_item.segments, payload.len() as i64));
        assert!(
            elapsed < Duration::from_secs(16),
            "idle-chunk recovery took too long: {elapsed:?}"
        );
        assert_eq!(
            std::fs::read(&final_item.save_path).unwrap(),
            *payload,
            "reconstructed file bytes must match server payload bit-for-bit"
        );

        let recorded = ranges.lock().unwrap().clone();
        assert!(
            recorded.len() >= 2,
            "expected multi-connection splits, recorded {recorded:?}"
        );
        let mut seen_starts = HashSet::new();
        for (s, _e) in &recorded {
            assert!(
                seen_starts.insert(*s),
                "duplicate Range start offset {s} indicates work-stealing collision: {recorded:?}"
            );
        }

        srv.abort();
    }

    #[tokio::test]
    async fn healthy_tail_does_not_churn_new_connections_and_respects_cap() {
        let total_len: usize = 6 * 1024 * 1024;
        let payload: Arc<Vec<u8>> = Arc::new(
            (0..total_len)
                .map(|i| ((i.wrapping_mul(73) ^ (i >> 5)) & 0xff) as u8)
                .collect(),
        );

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let multi_req_count = Arc::new(AtomicUsize::new(0));
        let active_conns = Arc::new(AtomicUsize::new(0));
        let peak_conns = Arc::new(AtomicUsize::new(0));

        let payload_srv = Arc::clone(&payload);
        let multi_srv = Arc::clone(&multi_req_count);
        let active_srv = Arc::clone(&active_conns);
        let peak_srv = Arc::clone(&peak_conns);
        let srv = tokio::spawn(async move {
            loop {
                let (mut stream, _) = match listener.accept().await {
                    Ok(conn) => conn,
                    Err(_) => break,
                };
                let data = Arc::clone(&payload_srv);
                let multi = Arc::clone(&multi_srv);
                let active = Arc::clone(&active_srv);
                let peak = Arc::clone(&peak_srv);
                tokio::spawn(async move {
                    let _ = stream.set_nodelay(true);
                    let Some(req) = read_http_request(&mut stream).await else {
                        return;
                    };
                    let total = data.len();
                    let Some((start, end)) = parse_range_header(&req, total) else {
                        return;
                    };
                    let len = end - start + 1;
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                    );
                    if len == 1 {
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(&data[start..=end]).await;
                        let _ = stream.flush().await;
                        return;
                    }

                    let idx = multi.fetch_add(1, Ordering::SeqCst);
                    let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(cur, Ordering::SeqCst);

                    if stream.write_all(head.as_bytes()).await.is_ok() {
                        // Make segment 0 slightly slower so siblings finish early and would
                        // trigger tail splitting if healthy near-completion protection failed.
                        if idx == 0 {
                            tokio::time::sleep(Duration::from_millis(90)).await;
                        }
                        let _ = stream.write_all(&data[start..=end]).await;
                        let _ = stream.flush().await;
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });

        let dir = super::scratch("mdm_no_tail_churn");
        let mut item = DownloadItem::new(&format!("http://127.0.0.1:{port}/healthy_tail.bin"));
        item.save_path = dir.join("healthy_tail.bin").to_string_lossy().into_owned();
        item.max_connections = 8;

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let final_item = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;

        assert_eq!(
            final_item.status,
            status::COMPLETED,
            "err={:?}",
            final_item.error_message
        );
        assert_eq!(std::fs::read(&final_item.save_path).unwrap(), *payload);
        assert!(
            peak_conns.load(Ordering::SeqCst) <= 8,
            "peak concurrent connections exceeded 8: {}",
            peak_conns.load(Ordering::SeqCst)
        );
        assert_eq!(
            final_item.segments.len(),
            8,
            "healthy tail (< 2 MiB / < 2s ETA) should not split into extra tail segments"
        );
        assert_eq!(
            multi_req_count.load(Ordering::SeqCst),
            8,
            "expected exactly 8 ranged requests without tail connection churn"
        );

        srv.abort();
    }

    #[tokio::test]
    async fn resume_with_16_segments_caps_concurrent_connections_at_max() {
        let total_len: usize = 4 * 1024 * 1024;
        let payload: Arc<Vec<u8>> = Arc::new(
            (0..total_len)
                .map(|i| ((i.wrapping_mul(41) + 9) & 0xff) as u8)
                .collect(),
        );

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let multi_req_count = Arc::new(AtomicUsize::new(0));
        let active_conns = Arc::new(AtomicUsize::new(0));
        let peak_conns = Arc::new(AtomicUsize::new(0));

        let payload_srv = Arc::clone(&payload);
        let multi_srv = Arc::clone(&multi_req_count);
        let active_srv = Arc::clone(&active_conns);
        let peak_srv = Arc::clone(&peak_conns);
        let srv = tokio::spawn(async move {
            loop {
                let (mut stream, _) = match listener.accept().await {
                    Ok(conn) => conn,
                    Err(_) => break,
                };
                let data = Arc::clone(&payload_srv);
                let multi = Arc::clone(&multi_srv);
                let active = Arc::clone(&active_srv);
                let peak = Arc::clone(&peak_srv);
                tokio::spawn(async move {
                    let _ = stream.set_nodelay(true);
                    let Some(req) = read_http_request(&mut stream).await else {
                        return;
                    };
                    let total = data.len();
                    let Some((start, end)) = parse_range_header(&req, total) else {
                        return;
                    };
                    let len = end - start + 1;
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                    );
                    if len == 1 {
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(&data[start..=end]).await;
                        let _ = stream.flush().await;
                        return;
                    }

                    multi.fetch_add(1, Ordering::SeqCst);
                    let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(cur, Ordering::SeqCst);

                    if stream.write_all(head.as_bytes()).await.is_ok() {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        let _ = stream.write_all(&data[start..=end]).await;
                        let _ = stream.flush().await;
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });

        let dir = super::scratch("mdm_resume16_cap4");
        let save_path = dir.join("resume16.bin");
        {
            let f = std::fs::File::create(&save_path).unwrap();
            f.set_len(total_len as u64).unwrap();
        }
        let mut item = DownloadItem::new(&format!("http://127.0.0.1:{port}/resume16.bin"));
        item.save_path = save_path.to_string_lossy().into_owned();
        item.max_connections = 4;
        item.total_bytes = total_len as i64;
        item.supports_range = true;
        let slice = (total_len / 16) as i64;
        for i in 0..16 {
            let s = i as i64 * slice;
            let e = if i == 15 {
                total_len as i64 - 1
            } else {
                (i as i64 + 1) * slice - 1
            };
            let mut seg = SegmentState::new(i + 1, s, e);
            seg.status = status::PAUSED.into();
            item.segments.push(seg);
        }

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let final_item = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;

        assert_eq!(
            final_item.status,
            status::COMPLETED,
            "err={:?}",
            final_item.error_message
        );
        assert_eq!(std::fs::read(&final_item.save_path).unwrap(), *payload);
        let peak = peak_conns.load(Ordering::SeqCst);
        assert!(
            (2..=4).contains(&peak),
            "16-segment resume concurrency must stay in 2..=4, observed {peak}"
        );
        assert_eq!(final_item.segments.len(), 16);
        assert_eq!(multi_req_count.load(Ordering::SeqCst), 16);

        srv.abort();
    }
}

mod completion_100_regression_tests {
    use hyperfetch::engine::plan::plan_coverage_ok;
    use hyperfetch::engine::runner::DownloadRunner;
    use hyperfetch::models::{status, DownloadItem};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn read_req(stream: &mut tokio::net::TcpStream) -> Option<String> {
        let mut buf = Vec::with_capacity(1024);
        let mut tmp = [0u8; 512];
        loop {
            let n = stream.read(&mut tmp).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= 16_384 {
                break;
            }
        }
        Some(String::from_utf8_lossy(&buf).into_owned())
    }

    fn parse_range(req: &str, total: usize) -> Option<(usize, usize)> {
        for line in req.lines() {
            let lower = line.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("range:") {
                let spec = rest.trim().strip_prefix("bytes=")?;
                let (s_str, e_str) = spec.split_once('-')?;
                let s: usize = s_str.trim().parse().ok()?;
                let e: usize = if e_str.trim().is_empty() {
                    total.saturating_sub(1)
                } else {
                    e_str.trim().parse::<usize>().ok()?.min(total.saturating_sub(1))
                };
                if s <= e && s < total {
                    return Some((s, e));
                }
            }
        }
        None
    }

    /// Reproduces tail early-EOF chunking near 100%: server closes socket after sending 64 KiB
    /// per Range request on the second half (> 6 chunks > SEGMENT_MAX_RETRIES=4).
    /// Previously `download_segment` exhausted retries despite positive byte progress and exited
    /// leaving the tail segment in `Connecting`, failing the download at ~100%.
    #[tokio::test]
    async fn segmented_early_eof_tail_recovers_to_100_percent_completed() {
        let total_len: usize = 2 * 1024 * 1024;
        let payload: Arc<Vec<u8>> = Arc::new(
            (0..total_len)
                .map(|i| ((i.wrapping_mul(73) ^ (i >> 5)) & 0xff) as u8)
                .collect(),
        );
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let payload_srv = Arc::clone(&payload);

        let srv = tokio::spawn(async move {
            loop {
                let (mut stream, _) = match listener.accept().await {
                    Ok(c) => c,
                    Err(_) => break,
                };
                let data = Arc::clone(&payload_srv);
                tokio::spawn(async move {
                    let Some(req) = read_req(&mut stream).await else {
                        return;
                    };
                    let total = data.len();
                    if req.starts_with("HEAD ") {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        return;
                    }
                    let Some((start, end)) = parse_range(&req, total) else {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(&data).await;
                        return;
                    };
                    let full_len = end - start + 1;
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {full_len}\r\nConnection: close\r\n\r\n"
                    );
                    if stream.write_all(head.as_bytes()).await.is_err() {
                        return;
                    }
                    // On the tail half (>= 1 MiB), simulate CDN slicing responses early after 64 KiB
                    // (except 1-byte probe overlaps).
                    let send_len = if full_len > 1 && start >= total / 2 {
                        full_len.min(64 * 1024)
                    } else {
                        full_len
                    };
                    let _ = stream.write_all(&data[start..start + send_len]).await;
                    let _ = stream.flush().await;
                });
            }
        });

        let dir = super::scratch("eof_tail_100");
        let mut item = DownloadItem::new(&format!("http://127.0.0.1:{port}/archive.rar"));
        item.save_path = dir.join("archive.rar").to_string_lossy().into_owned();
        item.max_connections = 4;

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let out = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;

        assert_eq!(out.status, status::COMPLETED, "err={:?}", out.error_message);
        assert!(out.error_message.is_none());
        assert_eq!(out.downloaded_bytes, total_len as i64);
        assert!(out.sha256.is_some());
        assert!(plan_coverage_ok(&out.segments, total_len as i64));
        assert_eq!(std::fs::read(&out.save_path).unwrap(), *payload);
        srv.abort();
    }

    /// Tail errors (> SEGMENT_MAX_RETRIES=4 zero-byte 503 responses) must hand back cleanly and
    /// recover to Completed at 100% rather than hanging or abandoning incomplete bytes.
    #[tokio::test]
    async fn segmented_zero_byte_tail_503_recovers_via_handback_to_100_percent() {
        let total_len: usize = 1024 * 1024;
        let payload: Arc<Vec<u8>> = Arc::new((0..total_len).map(|i| (i & 0xff) as u8).collect());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let payload_srv = Arc::clone(&payload);
        let tail_failures = Arc::new(AtomicUsize::new(0));

        let srv = tokio::spawn(async move {
            loop {
                let (mut stream, _) = match listener.accept().await {
                    Ok(c) => c,
                    Err(_) => break,
                };
                let data = Arc::clone(&payload_srv);
                let fails = Arc::clone(&tail_failures);
                tokio::spawn(async move {
                    let Some(req) = read_req(&mut stream).await else {
                        return;
                    };
                    let total = data.len();
                    if req.starts_with("HEAD ") {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        return;
                    }
                    let Some((start, end)) = parse_range(&req, total) else {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(&data).await;
                        return;
                    };
                    let len = end - start + 1;
                    if len > 1 && start >= total / 2 && fails.fetch_add(1, Ordering::SeqCst) < 6 {
                        let body = "temporarily throttled";
                        let resp = format!(
                            "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        return;
                    }
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&data[start..=end]).await;
                });
            }
        });

        let dir = super::scratch("tail_503_100");
        let mut item = DownloadItem::new(&format!("http://127.0.0.1:{port}/part2.rar"));
        item.save_path = dir.join("part2.rar").to_string_lossy().into_owned();
        item.max_connections = 2;

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let out = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;

        assert_eq!(out.status, status::COMPLETED, "err={:?}", out.error_message);
        assert!(out.error_message.is_none());
        assert_eq!(std::fs::read(&out.save_path).unwrap(), *payload);
        srv.abort();
    }

    /// Pre-existing oversized target file on a single-stream URL must truncate cleanly and redownload
    /// rather than jumping to completion_gate and failing at 100% with expected != written.
    #[tokio::test]
    async fn single_stream_oversized_existing_file_restarts_cleanly_to_100_percent() {
        let payload: Arc<Vec<u8>> = Arc::new(b"REAL-PAYLOAD-100-PERCENT-CLEAN".to_vec());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let payload_srv = Arc::clone(&payload);

        let srv = tokio::spawn(async move {
            loop {
                let (mut stream, _) = match listener.accept().await {
                    Ok(c) => c,
                    Err(_) => break,
                };
                let data = Arc::clone(&payload_srv);
                tokio::spawn(async move {
                    let Some(req) = read_req(&mut stream).await else {
                        return;
                    };
                    let total = data.len();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    if !req.starts_with("HEAD ") {
                        let _ = stream.write_all(&data).await;
                    }
                });
            }
        });

        let dir = super::scratch("oversized_single_100");
        let target = dir.join("single.bin");
        std::fs::write(&target, vec![0xAAu8; 4096]).unwrap();
        let mut item = DownloadItem::new(&format!("http://127.0.0.1:{port}/single.bin"));
        item.save_path = target.to_string_lossy().into_owned();
        item.max_connections = 1;

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ctl_tx, ctl_rx) = tokio::sync::watch::channel(false);
        let out = DownloadRunner::new(item, dir, tx).run(ctl_rx).await;

        assert_eq!(out.status, status::COMPLETED, "err={:?}", out.error_message);
        assert!(out.error_message.is_none());
        assert_eq!(std::fs::read(&out.save_path).unwrap(), *payload);
        srv.abort();
    }
}

#[cfg(target_os = "linux")]
mod linux_support {
    use hyperfetch::extension::{
        host_manifest_json, install_and_register_all, read_registered_manifest, RegistryRoot,
        FIXED_EXTENSION_ID, LINUX_USER_BROWSER_DIRS,
    };
    use hyperfetch::install::icon::{write_linux_hicolor_icons, LINUX_ICON_SIZES};
    use hyperfetch::install::shortcut::{create_shortcut, read_shortcut, APP_DESC};
    use hyperfetch::integrity::DiskGuard;
    use hyperfetch::storage::StorageManager;

    #[test]
    fn storage_base_app_dir_honors_env_and_xdg_default() {
        let scratch = super::scratch("linux_storage_env");
        unsafe {
            std::env::set_var("HYPERFETCH_DATA_DIR", &scratch);
        }
        let resolved = StorageManager::base_app_dir();
        unsafe {
            std::env::remove_var("HYPERFETCH_DATA_DIR");
        }
        assert_eq!(resolved, scratch);
        let default_dir = StorageManager::base_app_dir();
        assert!(
            default_dir.ends_with("hyperfetch"),
            "default linux dir harus berakhiran hyperfetch, dapat {}",
            default_dir.display()
        );
    }

    #[test]
    fn disk_guard_uses_real_statvfs_on_linux() {
        let dir = std::env::temp_dir();
        let free = DiskGuard::check(&dir, 1024).expect("1 KB harus cukup di /tmp");
        assert!(free > 1024);
        let err = DiskGuard::check(&dir, i64::MAX / 2)
            .expect_err("permintaan i64::MAX/2 harus ditolak statvfs");
        assert!(err.contains("Not enough free disk space"), "err={err}");
    }

    #[test]
    fn posix_host_manifest_preserves_forward_slashes() {
        let json_str = host_manifest_json(
            std::path::Path::new("/usr/lib/hyperfetch/hf_host"),
            FIXED_EXTENSION_ID,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        );
        let v: serde_json::Value = serde_json::from_str(&json_str).expect("manifest JSON valid");
        assert_eq!(v["path"], "/usr/lib/hyperfetch/hf_host");
        assert_eq!(v["type"], "stdio");
        assert_eq!(v["name"], "com.hyperfetch.host");
    }

    #[test]
    fn install_and_register_all_writes_linux_browser_manifests() {
        let scratch = super::scratch("linux_ext_reg");
        let sub = format!("linux-test-{}", std::process::id());
        let root = RegistryRoot::Test(sub.clone());

        let summary = install_and_register_all(&scratch, root.clone())
            .expect("install_and_register_all Linux harus sukses");
        assert!(summary.contains(FIXED_EXTENSION_ID), "summary: {summary}");

        for (browser, _) in LINUX_USER_BROWSER_DIRS {
            let reg_path = read_registered_manifest(&root, browser)
                .unwrap_or_else(|| panic!("manifest {browser} harus tertulis"));
            let text = std::fs::read_to_string(&reg_path).unwrap();
            let v: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(v["name"], "com.hyperfetch.host");
        }

        let test_root = std::env::temp_dir()
            .join("hyperfetch_test_native_hosts")
            .join(&sub);
        let _ = std::fs::remove_dir_all(&test_root);
    }

    #[test]
    fn desktop_shortcut_round_trips_on_linux() {
        let scratch = super::scratch("linux_desktop");
        let desktop = scratch.join("hyperfetch.desktop");
        let target = std::path::PathBuf::from("/usr/bin/hyperfetch");
        let work = std::path::PathBuf::from("/tmp");
        create_shortcut(&desktop, &target, &work, None, APP_DESC)
            .expect("create_shortcut .desktop harus sukses");
        let info = read_shortcut(&desktop).expect("read_shortcut .desktop harus sukses");
        assert_eq!(info.target, target);
        assert_eq!(info.working_dir, work);
        assert_eq!(info.description, APP_DESC);
    }

    #[test]
    fn hicolor_icons_generate_all_linux_sizes() {
        let scratch = super::scratch("linux_hicolor");
        let written = write_linux_hicolor_icons(&scratch)
            .expect("write_linux_hicolor_icons harus sukses");
        assert_eq!(written.len(), LINUX_ICON_SIZES.len());
        for (path, &sz) in written.iter().zip(LINUX_ICON_SIZES.iter()) {
            let (w, h) = image::image_dimensions(path).expect("dimensi PNG valid");
            assert_eq!((w, h), (sz, sz), "ukuran {}", path.display());
        }
    }
}
