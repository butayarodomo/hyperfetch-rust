# Hyperfetch (Rust Edition — Linux Only)

**Hyperfetch** (`v1.3.3`) is a multi-segment HTTP/HTTPS download accelerator and manager for **Linux** written in Rust.

> **Platform Support:** This Rust edition is **Linux only** (`amd64` / `arm64`, X11 & Wayland). For Windows, use [hyperfetch-csharp](https://github.com/butayarodomo/hyperfetch-csharp).

It preserves full JSON schema compatibility (`config.json`, `downloads.json`, and `*.hyperfetch.json`) while running natively via Tokio, `reqwest`, `rustls`, and `egui`/`eframe` (`wgpu`).

---

## Features

- **Multi-Segment Accelerated Engine (`engine`)**
  - Dynamic byte-range probing (`Range: bytes=0-0` + `Content-Range` verification) with automatic single-stream fallback for servers that ignore `Range` or serve `Content-Encoding: gzip` / `deflate` entities.
  - Adaptive concurrency and retry/backoff handling (`429`, `503`, `403`, timeouts, premature EOF, `Retry-After` support) plus `If-Range` validator checks (`ETag` / `Last-Modified`) and overlap verification on resume.
  - Global token-bucket bandwidth throttling (`GlobalSpeedLimiter`).
- **Integrity & Disk Safety (`integrity`)**
  - Whole-file checksum verification (`SHA-512`, `SHA-256`, `SHA-1`, `MD5`, `CRC32`) parsed from user input or HTTP response headers (`Repr-Digest`, `Content-Digest`, `Digest`, `x-goog-hash`, `Content-MD5`, `Content-SHA256`).
  - Pre-allocation free-space guard (`DiskGuard`, 32 MiB reserve) and atomic metadata persistence (`*.hyperfetch.json.tmp` flush + rename).
- **Native Desktop GUI & System Tray (`gui`)**
  - Dark and Light themed desktop dashboard built with `egui` / `eframe` (`wgpu` renderer), category sidebar, search/filter, custom speed limit dialog, per-download progress popup with scrollable segment table, and StatusNotifierItem system tray integration (`--tray`).
  - Offscreen UI preview rendering via `--capture-preview <dir>`.
- **Browser Extension Bridge & Native Messaging (`bridge`, `host`, `extension`)**
  - Local HTTP bridge (`127.0.0.1:10014` by default) with a responsive Dark/Light web dashboard (`/`, `/dashboard`) and JSON API (`/api/downloads`, `/api/action`, `/api/status`, `/api/ping`).
  - Chrome/Chromium/Edge/Brave Native Messaging host (`hf_host`) using 4-byte little-endian length-prefixed stdio framing.

---

## Package Structure & Binaries

Defined in [`Cargo.toml`](Cargo.toml):

| Binary (`[[bin]]`) | Installed Path (`.deb`) | Source | Purpose |
| :--- | :--- | :--- | :--- |
| `hyperfetch` | `/usr/bin/hyperfetch` | `src_rust/bin/hyperfetch.rs` | Main desktop GUI, tray icon, download manager, and local API server |
| `hf_host` | `/usr/lib/hyperfetch/hf_host` | `src_rust/bin/hf_host.rs` | Browser native messaging host (stdio ↔ local HTTP bridge) |
| `hf_extinstaller` | *(build helper)* | `src_rust/bin/hf_extinstaller.rs` | Generates Freedesktop hicolor icons (`16`–`512px`) during packaging |

Library crate: `hyperfetch` (`src_rust/lib.rs`) exposing modules `app`, `bridge`, `engine`, `extension`, `format`, `gui`, `host`, `install`, `integrity`, `limiter`, `models`, `pe`, and `storage`.

---

## Build & Install (Linux)

### Prerequisites
- **Rust** (`edition = 2021`) and `cargo`
- `dpkg-deb` (for `.deb` packaging)
- Runtime libraries: `libx11-6`, `libxkbcommon0`, `libwayland-client0`, `libegl1` / `libvulkan1`, `xdg-utils`

### Build with `cargo`

```bash
cargo build --release --bin hyperfetch --bin hf_host
```

### Debian/Ubuntu `.deb` Packaging (`scripts/build-deb.sh`)

On Debian / Ubuntu (`amd64` / `arm64`, Wayland & X11):

```bash
bash scripts/build-deb.sh
```

This compiles `hyperfetch`, `hf_host`, and `hf_extinstaller` in release mode, generates Freedesktop hicolor PNG icons (`16`–`512px`), stages `/usr/bin/hyperfetch`, `/usr/lib/hyperfetch/hf_host`, `/usr/share/hyperfetch/extension/`, `.desktop` entry, and system-wide Chromium/Chrome/Edge/Brave Native Messaging Host manifests (`/etc/*/native-messaging-hosts/com.hyperfetch.host.json`), and outputs `dist-linux/hyperfetch_1.3.3_<arch>.deb`.

Install the `.deb`:

```bash
sudo dpkg -i dist-linux/hyperfetch_1.3.3_amd64.deb
```

User configuration and download history on Linux are stored in `~/.config/hyperfetch/` (override with `HYPERFETCH_DATA_DIR`).

When `DISPLAY` is available (X11 or XWayland), Hyperfetch prefers the X11 backend so close-to-tray (`--tray` and hiding the window on close) works in the background without blanking; set `HYPERFETCH_WAYLAND=1` to force pure Wayland. The `.deb` package also registers background autostart (`--tray`) via `/etc/xdg/autostart/hyperfetch.desktop` and `/usr/lib/systemd/user/hyperfetch.service`.

---

## CLI Usage

```bash
hyperfetch [url | --url <url>] [--tray | --hidden | --minimized | --silent]
hyperfetch --capture-preview <output-dir>
```

---

## Test Suites

`Cargo.toml` defines integration test targets under `tests_rust/`:

| Target | Command | Description |
| :--- | :--- | :--- |
| `suite` | `cargo test --test suite` | Core unit & integration suite (JSON compatibility, speed limiter, probe, integrity, segmented runner, CLI, GUI viewmodels/layout) |
| `bridge` | `cargo test --test bridge` | End-to-end native messaging framing (`hf_host` → `LocalApiServer`), dashboard HTML, and excluded host handling |
| `gui` | `cargo test --test gui` | Offscreen `--capture-preview` rendering (8 preview images, exact pixel/dimension verification, zero visible windows) |
| `real_world` | `cargo test --release --test real_world -- --ignored --nocapture` | Live HTTPS download verification against an external `HF_REAL_SHA256` reference (`#[ignore]` by default) |

Run all non-ignored tests:

```bash
cargo test
```
