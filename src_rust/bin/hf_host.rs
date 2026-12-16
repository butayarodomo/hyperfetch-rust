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
use std::time::Duration;

use hyperfetch::host::native::{
    bridge_base_from, handle_message_with_token, read_message, write_message,
};
use hyperfetch::storage::StorageManager;

/// Base URL bridge dan token autentikasi dari env / `config.json`.
fn bridge_config() -> (String, Option<String>) {
    let config = StorageManager::with_base(StorageManager::base_app_dir()).load_config();
    let base = std::env::var("HYPERFETCH_BRIDGE")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| bridge_base_from(config.server_port));
    let token = std::env::var("HYPERFETCH_TOKEN")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            if config.bridge_auth_token.trim().is_empty() {
                None
            } else {
                Some(config.bridge_auth_token)
            }
        });
    (base, token)
}

/// Frame error JSON untuk frame native messaging yang rusak.
fn error_frame(message: &str) -> String {
    serde_json::json!({ "ok": false, "error": message }).to_string()
}

fn main() {
    for arg in std::env::args().skip(1) {
        if arg == "--version" || arg == "-V" {
            println!("hf_host {}", hyperfetch::VERSION);
            std::process::exit(0);
        } else if arg == "--help" || arg == "-h" {
            println!(
                "hf_host {} - Hyperfetch Native Messaging Host\nUsage: hf_host [--version | --help]",
                hyperfetch::VERSION
            );
            std::process::exit(0);
        }
    }

    let (base, token) = bridge_config();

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
                let reply = runtime.block_on(handle_message_with_token(
                    &text,
                    &base,
                    token.as_deref(),
                    Duration::from_millis(3000),
                ));
                if write_message(&mut writer, reply.as_bytes()).is_err() {
                    break;
                }
            }
            Err(e) => {
                // Frame rusak: balas satu frame error JSON. Bila framing stream tidak lagi sinkron
                // (ukuran melebihi batas MAX_MESSAGE_BYTES atau EOF parsial), keluar bersih supaya
                // sisa byte payload tidak salah dibaca sebagai header panjang 4-byte berikutnya.
                let unrecoverable = matches!(
                    e.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                );
                let reply = error_frame(&format!("Malformed native message: {e}"));
                if write_message(&mut writer, reply.as_bytes()).is_err() || unrecoverable {
                    break;
                }
            }
        }
    }

    std::process::exit(0);
}
