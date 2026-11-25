//! Test integrasi Tahap C (Task 10): jalur biner `--capture-preview`.
//!
//! Menyalakan `target/release/hyperfetch.exe --capture-preview <dir>` (atau path
//! `CARGO_BIN_EXE_hyperfetch`) dan membuktikan:
//! (a) 8 berkas ADA dengan nama persis + dimensi persis (dibaca ulang lewat `image`);
//! (b) jalur ini tidak pernah membuka window **terlihat** (enumerasi Win32 per PID);
//! (c) piksel kanvas (5,5) sama dengan `bg_canvas` untuk mode gelap dan terang.
//!
//! Jalur `--capture-preview` keluar **sebelum** mutex/port, jadi tidak bentrok dengan
//! aplikasi C# yang berjalan di port 10014. Tetap dipasang `HYPERFETCH_MUTEX_NAME` unik
//! supaya jelas tidak menyentuh instance lain.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use hyperfetch::gui::capture::{
    read_image_size, read_pixel, visible_window_count_for_pid, PREVIEW_FILES, PREVIEW_SIZES,
};

/// Nama mutex uji supaya tidak pernah bertabrakan dengan aplikasi C#/instance lain.
const TEST_MUTEX: &str = r"Local\HyperFetch_RustPreviewTest";

/// Direktori scratch unik per test; dihapus saat `Drop` (termasuk saat assert panik).
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "hyperfetch_gui_capture_{}_{}",
            tag,
            std::process::id()
        ));
        if dir.exists() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        std::fs::create_dir_all(&dir).expect("scratch dir harus bisa dibuat");
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_hyperfetch")
}

fn run_capture(dir: &Path) -> Output {
    Command::new(bin())
        .arg("--capture-preview")
        .arg(dir)
        .env("HYPERFETCH_MUTEX_NAME", TEST_MUTEX)
        .output()
        .expect("biner hyperfetch harus bisa dijalankan")
}

/// Step 1(a): 8 berkas, nama persis `PREVIEW_FILES`, dan tiap PNG/JPG punya dimensi
/// sesuai `PREVIEW_SIZES` (dibaca ulang lewat crate `image`).
#[test]
fn capture_preview_writes_eight_files() {
    let dir = Scratch::new("files");
    let out = run_capture(&dir.0);
    assert!(
        out.status.success(),
        "biner harus keluar 0, dapat {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let mut names: Vec<String> = std::fs::read_dir(&dir.0)
        .expect("baca dir")
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    let mut expected: Vec<String> = PREVIEW_FILES.iter().map(|s| s.to_string()).collect();
    expected.sort();
    assert_eq!(names, expected, "harus persis 8 nama dari PREVIEW_FILES");

    for (i, name) in PREVIEW_FILES.iter().enumerate() {
        let path = dir.0.join(name);
        let (w, h) = read_image_size(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((w, h), PREVIEW_SIZES[i / 2], "dimensi {name}");
    }
}

/// Step 1(b): selama proses berjalan, 0 window top-level terlihat milik PID-nya.
#[test]
fn capture_preview_leaves_no_window() {
    let dir = Scratch::new("nowindow");
    let mut child = Command::new(bin())
        .arg("--capture-preview")
        .arg(&dir.0)
        .env("HYPERFETCH_MUTEX_NAME", TEST_MUTEX)
        .spawn()
        .expect("spawn biner");
    let pid = child.id();

    let mut polls = 0usize;
    let mut visible_seen = 0usize;
    loop {
        visible_seen += visible_window_count_for_pid(pid);
        polls += 1;
        match child.try_wait().expect("try_wait") {
            Some(status) => {
                assert!(status.success(), "biner harus keluar 0, dapat {status:?}");
                break;
            }
            None => std::thread::sleep(std::time::Duration::from_millis(4)),
        }
    }

    assert!(polls > 0, "harus ada minimal satu polling window");
    assert_eq!(
        visible_seen, 0,
        "tidak boleh ada window terlihat selama --capture-preview (polling {polls}x)"
    );
}

/// Step 1(c): piksel (5,5) `mainform_preview.png` ~ `bg_canvas` gelap (19,20,26) dan
/// `mainform_light_preview.png` ~ terang (234,234,237), toleransi <= 6/kanal. Ditambah
/// minimal satu piksel non-latar di area konten (tabel kosong memakai `bg_canvas`, jadi
/// probe di border rail/header tabel yang berwarna berbeda).
#[test]
fn capture_preview_pixels_match_canvas() {
    let dir = Scratch::new("pixels");
    let out = run_capture(&dir.0);
    assert!(out.status.success(), "biner harus keluar 0");

    let near = |got: [u8; 4], want: [u8; 3], tol: i32| {
        (0..3).all(|i| (got[i] as i32 - want[i] as i32).abs() <= tol)
    };

    let dark = read_pixel(&dir.0.join("mainform_preview.png"), 5, 5).unwrap();
    assert_eq!(dark[3], 255, "kanvas gelap harus opaque, dapat {dark:?}");
    assert!(
        near(dark, [19, 20, 26], 6),
        "piksel (5,5) gelap harus bg_canvas #13141A, dapat {dark:?}"
    );

    let light = read_pixel(&dir.0.join("mainform_light_preview.png"), 5, 5).unwrap();
    assert_eq!(light[3], 255, "kanvas terang harus opaque, dapat {light:?}");
    assert!(
        near(light, [234, 234, 237], 6),
        "piksel (5,5) terang harus bg_canvas #EAEAED, dapat {light:?}"
    );

    // Area konten non-latar: kartu rail (bg_surface #191B22) mulai x=12, y=60 (di bawah
    // header 48 + margin rail). Probe di dalam kartu kategori harus BUKAN bg_canvas.
    let card = read_pixel(&dir.0.join("mainform_preview.png"), 40, 90).unwrap();
    assert_eq!(card[3], 255, "kartu rail harus opaque, dapat {card:?}");
    assert_ne!(
        [card[0], card[1], card[2]],
        [19, 20, 26],
        "piksel area konten (40,90) harus bukan bg_canvas, dapat {card:?}"
    );

    // Berkas JPG pasangannya juga harus punya dimensi benar dan tidak kosong.
    let (jw, jh) = read_image_size(&dir.0.join("mainform_preview.jpg")).unwrap();
    assert_eq!((jw, jh), (1180, 700));
    let (pw, ph) = read_image_size(&dir.0.join("progress_preview.png")).unwrap();
    assert_eq!((pw, ph), (680, 540));
    let (cw, ch) = read_image_size(&dir.0.join("completed_preview.png")).unwrap();
    assert_eq!((cw, ch), (600, 280));
}
