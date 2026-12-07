#!/usr/bin/env python3
"""Hitung ulang extension id HyperFetch secara INDEPENDEN dari Rust.

Aturan (paritas `ExtensionRegistrar.ComputePathExtensionId`, `src/ExtensionBridge.cs:641-660`):
  1. path dibuat absolut (Path.GetFullPath),
  2. separator dinormalkan ke `\\`, trailing separator dibuang,
  3. drive letter di-uppercase,
  4. SHA-256 atas encoding UTF-16 LE (Encoding.Unicode),
  5. 16 byte pertama -> 32 karakter, tiap nibble tinggi lalu rendah dipetakan ke 'a'..'p'.

Skrip ini sengaja tidak memakai kode Rust mana pun: hasilnya dipakai sebagai vektor uji
independen di `tests_rust/suite.rs` (`mod extension_registrar`).

Jalankan:  python scripts/check_extension_id.py
"""

import hashlib
import os
import sys

EXTENSION_ID_LEN = 32
BYTES_USED = 16


def compute_path_extension_id(unpacked_dir: str) -> str:
    full = unpacked_dir
    # 1. Absolut. Path ber-drive dianggap sudah absolut (semua vektor uji begitu).
    if not (len(full) >= 2 and full[1] == ":"):
        full = os.path.abspath(full)
    # 2/3. Normalisasi separator, buang trailing separator, uppercase drive.
    full = full.replace("/", "\\").rstrip("\\/")
    if len(full) >= 2 and full[1] == ":":
        full = full[0].upper() + full[1:]
    # 4. SHA-256 atas UTF-16 LE.
    digest = hashlib.sha256(full.encode("utf-16-le")).digest()
    # 5. 16 byte -> 32 huruf a-p.
    chars = []
    for byte in digest[:BYTES_USED]:
        chars.append(chr(ord("a") + ((byte >> 4) & 0x0F)))
        chars.append(chr(ord("a") + (byte & 0x0F)))
    result = "".join(chars)
    assert len(result) == EXTENSION_ID_LEN
    return result


def normalized(unpacked_dir: str) -> str:
    full = unpacked_dir
    if not (len(full) >= 2 and full[1] == ":"):
        full = os.path.abspath(full)
    full = full.replace("/", "\\").rstrip("\\/")
    if len(full) >= 2 and full[1] == ":":
        full = full[0].upper() + full[1:]
    return full


VECTORS = [
    "C:/HF/extension",
    "c:/HF/extension",
    "C:/Program Files/Hyper Fetch/extension",
    "C:/temp/with space/ext",
]


def main() -> int:
    for path in VECTORS:
        print(f"{normalized(path)}\t{compute_path_extension_id(path)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())