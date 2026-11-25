//! Native messaging host HyperFetch (`hf_host`) — Tahap B.
//!
//! Loop: baca satu pesan native messaging dari stdin (`host::native::read_message`), teruskan
//! isinya ke `host::native::handle_message` (base URL bridge dari env `HYPERFETCH_BRIDGE`;
//! bila tidak ada, `ServerPort` dari `config.json` di direktori exe, paritas
//! `GetConfiguredPort` C#), tulis balasan dengan `write_message` ke stdout, lanjut.
//!
//! - `read_message` -> `Ok(None)` = EOF bersih: keluar dengan kode 0.
//! - frame rusak (`Err`) -> balas satu frame error JSON, lalu loop lanjut (tidak keluar).
//! - `handle_message` sendiri tidak pernah panic (JSON rusak dibalas frame error).
//! - program tidak pernah panic: semua kegagalan I/O mengakhiri loop dengan kode 0.

use std::io;

use hyperfetch::host::native::{bridge_base_from, handle_message, read_message, write_message};
use hyperfetch::storage::StorageManager;

/// Base URL bridge: `HYPERFETCH_BRIDGE` bila ada dan tidak kosong (env menang), kalau
/// tidak `ServerPort` dari `config.json` di direktori exe (paritas `GetConfiguredPort`),
/// dengan fallback 10014 untuk port tidak valid.
fn bridge_base() -> String {
    if let Some(value) = std::env::var("HYPERFETCH_BRIDGE")
        .ok()
        .filter(|value| !value.trim().is_empty())
    {
        return value;
    }
    let config = StorageManager::with_base(StorageManager::base_app_dir()).load_config();
    bridge_base_from(config.server_port)
}

/// Frame error JSON untuk frame native messaging yang rusak.
fn error_frame(message: &str) -> String {
    serde_json::json!({ "ok": false, "error": message }).to_string()
}

fn main() {
    let base = bridge_base();

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("hf_host: gagal membuat runtime tokio: {e}");
            std::process::exit(1);
        }
    };

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();

    loop {
        match read_message(&mut reader) {
            // EOF bersih.
            Ok(None) => break,
            Ok(Some(payload)) => {
                // UTF-8 tidak valid tidak boleh panic: lossy.
                let text = String::from_utf8_lossy(&payload);
                let reply = runtime.block_on(handle_message(&text, &base));
                if write_message(&mut writer, reply.as_bytes()).is_err() {
                    break;
                }
            }
            Err(e) => {
                // Frame rusak: balas satu frame error JSON lalu lanjut (jangan keluar).
                let reply = error_frame(&format!("Malformed native message: {e}"));
                if write_message(&mut writer, reply.as_bytes()).is_err() {
                    break;
                }
            }
        }
    }

    std::process::exit(0);
}
