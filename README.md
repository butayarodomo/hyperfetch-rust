# Hyperfetch (Rust Edition)

**Hyperfetch** (`v1.3.0`) is a multi-segment HTTP download accelerator and manager for Windows written in Rust. It is a byte-compatible port of the original C#/.NET Framework Hyperfetch architecture, preserving full JSON schema compatibility (`config.json`, `downloads.json`, and `*.hyperfetch.json`) while running natively via Tokio, `reqwest`, `rustls`, and `egui`/`eframe` (`wgpu`).

---

## Features

- **Multi-Segment Accelerated Engine (`engine`)**
  - Dynamic byte-range probing (`Range: bytes=0-0` + `Content-Range` verification) with automatic single-stream fallback for servers that ignore `Range` or serve `Content-Encoding: gzip` / `deflate` entities.
  - Adaptive concurrency and retry/backoff handling (`429`, `503`, `403`, timeouts, premature EOF, `Retry-After` support) plus `If-Range` validator checks (`ETag` / `Last-Modified`) and overlap verification on resume.
  - Global token-bucket bandwidth throttling (`GlobalSpeedLimiter`).
- **Integrity, Durability & Disk Safety (`integrity`, `pe`)**
  - Whole-file checksum verification (`SHA-512`, `SHA-256`, `SHA-1`, `MD5`, `CRC32`) parsed from user input or HTTP response headers (`Repr-Digest`, `Content-Digest`, `Digest`, `x-goog-hash`, `Content-MD5`, `Content-SHA256`).
  - Portable Executable (`.exe`, `.dll`, `.sys`, `.ocx`, `.cpl`, `.scr`, `.efi`) section-table truncation validation (`pe::validate_completed_binary`).
  - Pre-allocation free-space guard (`DiskGuard`, 32 MiB reserve) and atomic metadata persistence (`*.hyperfetch.json.tmp` flush + rename).
- **Native Desktop GUI & Tray (`gui`)**
  - Dark and Light themed desktop dashboard built with `egui` / `eframe` (`wgpu` renderer), category sidebar, search/filter, custom speed limit dialog, per-download progress popup, and Windows system tray integration (`--tray`).
  - Offscreen UI preview rendering via `--capture-preview <dir>`.
- **Browser Extension Bridge & Native Messaging (`bridge`, `host`, `extension`)**
  - Local HTTP bridge (`127.0.0.1:10014` by default) with a responsive Dark/Light web dashboard (`/`, `/dashboard`) and JSON API (`/api/downloads`, `/api/action`, `/api/status`, `/api/ping`).
  - Chrome/Edge Native Messaging host (`hf_host`) using 4-byte little-endian length-prefixed stdio framing.
- **Single-File Windows Installer (`install`, `setup`)**
  - GUI Setup Wizard (`eframe`) plus headless CLI flags (`--silent`, `/S`, `--dir=<path>`, `--autostart`, `--uninstall`, `--pack-payload <zip>`, `--gen-icon`, `--capture-preview <file.jpeg>`).
  - Embedded `payload.zip` support via `build.rs` and Option 4 (Hex Core) `Hyperfetch.ico` PE resource embedding via MinGW `windres`.

---

## Package Structure & Binaries

Defined in [`Cargo.toml`](Cargo.toml):

| Binary (`[[bin]]`) | Output Artifact (`dist-rust/`) | Source | Purpose |
| :--- | :--- | :--- | :--- |
| `hyperfetch` | `HyperFetch.exe` | `src_rust/bin/hyperfetch.rs` | Main desktop GUI, tray icon, download manager, and local API server |
| `setup` | `HyperFetch_Setup.exe` | `src_rust/bin/setup.rs` | Self-contained installer/uninstaller (embeds `payload.zip` via `build.rs`) |
| `hf_host` | `HyperFetchHost.exe` | `src_rust/bin/hf_host.rs` | Browser native messaging host (stdio ↔ local HTTP bridge) |
| `hf_extinstaller` | `HyperFetch_Extension_Installer.exe` | `src_rust/bin/hf_extinstaller.rs` | Payload-free extension/CLI helper bundled inside `payload.zip` |

Library crate: `hyperfetch` (`src_rust/lib.rs`) exposing modules `app`, `bridge`, `engine`, `extension`, `format`, `gui`, `host`, `install`, `integrity`, `limiter`, `models`, `pe`, and `storage`.

---

## Prerequisites & Build

### Toolchain
- **Rust** (`edition = 2021`) targeting Windows GNU (`x86_64-pc-windows-gnu`)
- **MinGW-w64** (`gcc.exe`, `g++.exe`, `ar.exe`, `windres.exe`, `objdump.exe`) — configured in `scripts/rust-env.sh` (defaults to `C:/Users/Flat/tools/mingw64`, override with `MINGW_DIR=...`)
- **Git Bash / MSYS2** for `scripts/build-rust.sh`

> **Note:** `scripts/build-rust.sh` expects the shared Chrome/Edge extension assets at `../csharp/extension` when assembling `dist-rust/`.

### Build with `cargo`

In Git Bash:

```bash
source scripts/rust-env.sh
cargo build --release --locked
```

### Full Packaging Build — Windows (`scripts/build-rust.sh`)

```bash
bash scripts/build-rust.sh
```

This runs a two-pass release build (generating `Hyperfetch.ico` with `--gen-icon`, embedding `.rsrc` icons via `build.rs`, verifying icon resources with `objdump`, staging `dist-rust/` binaries, `extension/`, `HyperFetchHost.json`, and `HyperFetchExt.zip`).

To embed a fresh `payload.zip` into `setup` (`HyperFetch_Setup.exe`), pack the staged directory first and rebuild `setup`:

```bash
./target/release/setup.exe --pack-payload payload.zip
cargo build --release --locked --bin setup
```

### Linux Native Build & `.deb` Installer (`scripts/build-deb.sh`)

On Debian / Ubuntu (`amd64` / `arm64`, Wayland & X11):

```bash
bash scripts/build-deb.sh
```

This compiles `hyperfetch`, `hf_host`, and `hf_extinstaller` in release mode, generates Freedesktop hicolor PNG icons (`16`–`512px`), stages `/usr/bin/hyperfetch`, `/usr/lib/hyperfetch/hf_host`, `/usr/share/hyperfetch/extension/`, `.desktop` entry, and system-wide Chromium/Chrome/Edge/Brave Native Messaging Host manifests (`/etc/*/native-messaging-hosts/com.hyperfetch.host.json`), and outputs `dist-linux/hyperfetch_<version>_<arch>.deb`.

Install the `.deb`:

```bash
sudo dpkg -i dist-linux/hyperfetch_1.3.0_amd64.deb
```

User configuration and download history on Linux are stored in `~/.config/hyperfetch/` (override with `HYPERFETCH_DATA_DIR`).

When `DISPLAY` is available (X11 or XWayland), Hyperfetch prefers the X11 backend so close-to-tray (`--tray` and hiding the window on close) works in the background without blanking; set `HYPERFETCH_WAYLAND=1` to force pure Wayland. The `.deb` package also registers background autostart (`--tray`) via `/etc/xdg/autostart/hyperfetch.desktop` and `/usr/lib/systemd/user/hyperfetch.service`.

---

## CLI Usage

### `hyperfetch`
```text
hyperfetch.exe [url | /d <url> | --url <url>] [--tray | /tray | --hidden | --minimized | --silent]
hyperfetch.exe --capture-preview <output-dir>
```

### `setup`
```text
setup.exe --silent [--dir=<path>] [--autostart]
setup.exe /S [--dir=<path>] [--autostart]
setup.exe --uninstall [--silent] [--dir=<path>]
setup.exe --pack-payload <out.zip>
setup.exe --gen-icon
setup.exe --capture-preview <preview.jpeg>
```

Install directory defaults to `%LOCALAPPDATA%\Programs\HyperFetch`. Uninstall preserves `config.json` and `downloads.json`.

---

## Test Suites

`Cargo.toml` defines five integration test targets under `tests_rust/`:

| Target | Command | Description |
| :--- | :--- | :--- |
| `suite` | `cargo test --test suite --locked` | Core unit & integration suite (C# JSON compatibility, speed limiter, probe, integrity, PE validation, segmented runner, CLI, GUI viewmodels/layout) |
| `bridge` | `cargo test --test bridge --locked` | End-to-end native messaging framing (`hf_host` → `LocalApiServer`), dashboard HTML, and excluded host handling |
| `gui` | `cargo test --test gui --locked` | Offscreen `--capture-preview` rendering (8 preview images, exact pixel/dimension verification, zero visible windows) |
| `setup` | `cargo test --test setup --locked` | Isolated `--silent`, `--uninstall`, `--pack-payload`, and `--gen-icon` verification using `HYPERFETCH_REGISTRY_ROOT` & `HYPERFETCH_SHORTCUT_ROOT` |
| `real_world` | `cargo test --release --test real_world -- --ignored --nocapture` | Live HTTPS download verification against an external `HF_REAL_SHA256` reference (`#[ignore]` by default) |

Run all non-ignored tests:

```bash
source scripts/rust-env.sh
cargo test --locked
```
