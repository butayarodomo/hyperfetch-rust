# Hyperfetch (Rust Edition)

**Hyperfetch** (`v1.4.1`) is a multi-segment HTTP/HTTPS download accelerator and manager written in Rust (primary target: **Linux** `amd64` / `arm64`, X11 & Wayland). For the C# reference implementation, see [hyperfetch-csharp](https://github.com/butayarodomo/hyperfetch-csharp).

It preserves full JSON schema compatibility (`config.json`, `downloads.json`, and `*.hyperfetch.json`) while running natively via Tokio, `reqwest`, `rustls`, and `egui`/`eframe` (`wgpu`).

---

## Features

- **Multi-Segment Accelerated Engine (`engine`)**
  - Dynamic byte-range probing (`Range: bytes=0-0` + `Content-Range` verification) with automatic single-stream fallback for servers that ignore `Range` or serve `Content-Encoding: gzip` / `deflate` entities.
  - Adaptive concurrency and retry/backoff handling (`429`, `503`, `403`, timeouts, premature EOF, `Retry-After` support) plus `If-Range` validator checks (`ETag` / `Last-Modified`) and overlap verification on resume.
  - Queue concurrency manager (`max_concurrent_downloads`, priority scheduling, Pause/Resume/Start Queue) and safe `.hfpart` temporary downloads (`use_temp_part_file`) promoted atomically only after transfer and checksum/digest verification pass.
  - Refresh expired download links (URL/Referer/Cookies) without losing downloaded bytes/segments, plus automatic Gofile direct-link refresh on HTTP `401`/`403`/`404`/`410`.
  - Per-item and per-host token-bucket bandwidth throttling (`GlobalSpeedLimiter` + `ItemLimiter`), wildcard host rules (`*.example.com`), HTTP/HTTPS/SOCKS5 proxy support, network connectivity watcher, and midnight-wrap scheduler.
- **Share Resolvers, Streaming & Batch (`resolvers`, `streaming`, `batch`)**
  - Unified `ShareResolver` registry for Gofile (multi-file picker), Google Drive, Pixeldrain (file & `/l/` album), MediaFire, GitHub Releases, and Hugging Face.
  - Native HLS (`.m3u8`) playlist parser + sequential AES-128 segment downloader, optional `yt-dlp` fallback, and range-pattern batch expansion (`[01-10]`, `[a-z]`, `.txt`/`.ef2` import).
- **Integrity, Post-Download Automation & Zero-Leak Safety (`integrity`, `postprocess`)**
  - Whole-file checksum verification (`SHA-512`, `SHA-256`, `SHA-1`, `MD5`, `CRC32`) from user `expected_hash` or HTTP response headers (`Repr-Digest`, `Content-Digest`, `Digest`, `x-goog-hash`, `Content-MD5`, `Content-SHA256`), plus SHA-256 display & copy in the UI.
  - Zip-Slip-safe archive auto-extraction (`.zip`, plus `.7z`/`.rar` via CLI), optional Windows Defender scan (`MpCmdRun.exe`), and cancellable queue-completion power actions.
  - CancellationToken-coordinated worker shutdown, `Weak` back-references, bounded channels/caches, and RAII cleanup verified with leak regression tests.
- **Native Desktop GUI & System Tray (`gui`, `taskbar`, `clipboard`, `updater`)**
  - Dark and Light themed desktop dashboard built with `egui` / `eframe` (`wgpu` renderer), multi-select & column sorting, tabbed Settings (5 tabs), clipboard monitor, GitHub latest release check, Windows Taskbar progress (`ITaskbarList3`), single-control "Part Info" progress view, and StatusNotifierItem system tray integration (`--tray`).
  - Offscreen UI preview rendering via `--capture-preview <dir>`.
- **Hardened Local API, SSE & Browser Extension v1.1.0 (`bridge`, `host`, `extension`)**
  - Local HTTP bridge (`127.0.0.1:10014` by default) hardened with foreign-`Origin` rejection (`403 Forbidden`), CSPRNG `bridge_auth_token` enforcement (`X-Hyperfetch-Token` / `?token=`, `401 Unauthorized`), live SSE status stream (`/api/events`), batch endpoint (`/api/batch`), and searchable/filterable web dashboard (`/`, `/dashboard`).
  - Chrome/Chromium/Edge/Brave + Firefox Native Messaging host (`hf_host`) forwarding `bridge_auth_token` and `/api/batch`, paired with bundled Browser Extension `v1.1.0` (`extension/`: `gecko` Firefox support, `Alt+Click` bypass, per-tab media sniffer with badge cleanup, popup live queue mini-panel, and batch link grabber).

---

## Package Structure & Binaries

Defined in [`Cargo.toml`](Cargo.toml):

| Binary (`[[bin]]`) | Installed Path (`.deb`) | Source | Purpose |
| :--- | :--- | :--- | :--- |
| `hyperfetch` | `/usr/bin/hyperfetch` | `src_rust/bin/hyperfetch.rs` | Main desktop GUI, tray icon, download manager, and local API server |
| `hf_host` | `/usr/lib/hyperfetch/hf_host` | `src_rust/bin/hf_host.rs` | Browser native messaging host (stdio ↔ local HTTP bridge) |
| `hf_extinstaller` | *(build helper)* | `src_rust/bin/hf_extinstaller.rs` | Generates Freedesktop hicolor icons (`16`–`512px`) during packaging |

Library crate: `hyperfetch` (`src_rust/lib.rs`) exposing modules `app`, `batch`, `bridge`, `clipboard`, `diagnostics`, `engine`, `extension`, `format`, `gui`, `host`, `host_rules`, `install`, `integrity`, `limiter`, `models`, `network`, `pe`, `postprocess`, `proxy`, `resolvers`, `scheduler`, `storage`, `streaming`, `taskbar`, and `updater`.

Browser extension (`v1.1.0`) source is included in [`extension/`](extension/).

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

This compiles `hyperfetch`, `hf_host`, and `hf_extinstaller` in release mode, generates Freedesktop hicolor PNG icons (`16`–`512px`), stages `/usr/bin/hyperfetch`, `/usr/lib/hyperfetch/hf_host`, `/usr/share/hyperfetch/extension/` (plus `HyperFetchExt.zip` and optional CRX packaging), `.desktop` entry, and system-wide Chromium/Chrome/Edge/Brave (`/etc/*/native-messaging-hosts/com.hyperfetch.host.json`) + Firefox (`/usr/lib/mozilla/native-messaging-hosts/com.hyperfetch.host.json`) Native Messaging Host manifests, and outputs `dist-linux/hyperfetch_1.4.1_<arch>.deb`.

Install the `.deb`:

```bash
sudo dpkg -i dist-linux/hyperfetch_1.4.1_amd64.deb
```

User configuration and download history on Linux are stored in `~/.config/hyperfetch/` (override with `HYPERFETCH_DATA_DIR`).

When `DISPLAY` is available (X11 or XWayland), Hyperfetch prefers the X11 backend so close-to-tray (`--tray` and hiding the window on close) works in the background without blanking; set `HYPERFETCH_WAYLAND=1` to force pure Wayland. The `.deb` package also registers background autostart (`--tray`) via `/etc/xdg/autostart/hyperfetch.desktop` and `/usr/lib/systemd/user/hyperfetch.service`.

---

## CLI Usage

```bash
hyperfetch [url | --url <url>] [--tray | --hidden | --minimized | --silent]
hyperfetch --capture-preview <output-dir>
hyperfetch --version
```

---

## Test Suites

`Cargo.toml` defines integration test targets under `tests_rust/`:

| Target | Command | Description |
| :--- | :--- | :--- |
| `suite` | `cargo test --test suite` | Core unit & integration suite (JSON compatibility, speed limiter, probe, integrity, segmented runner, CLI, GUI viewmodels/layout) |
| `bridge` | `cargo test --test bridge` | End-to-end native messaging framing (`hf_host` → `LocalApiServer`), dashboard HTML, and excluded host handling |
| `gui` | `cargo test --test gui` | Offscreen `--capture-preview` rendering (8 preview images, exact pixel/dimension verification, zero visible windows) |
| `v140_features` | `cargo test --test v140_features` | Queue concurrency/priority, `.hfpart`, URL refresh, API hardening/SSE/batch, resolvers/HLS, limiter/host rules/scheduler/SOCKS5/Zip-Slip, and zero-leak regression suite |
| `real_world` | `cargo test --release --test real_world -- --ignored --nocapture` | Live HTTPS download verification against an external `HF_REAL_SHA256` reference (`#[ignore]` by default) |

Run all non-ignored tests:

```bash
cargo test
```
