#!/usr/bin/env bash
# rust-env.sh — siapkan environment build Rust HyperFetch (toolchain target gnu).
#
# Pakai (source, BUKAN dijalankan):
#     source scripts/rust-env.sh
#
# Idempoten: aman di-source berulang kali; hanya prepend PATH kalau belum ada.
#
# Yang dilakukan:
#   1. Tambah $HOME/.cargo/bin ke PATH (cargo/rustc dari rustup).
#   2. Tambah bin MinGW-w64 ke PATH (gcc, as, dlltool, ar, ld).
#   3. Set CC/CXX/AR ke path NATIVE WINDOWS (C:/...) — WAJIB bentuk ini.
#      Alasan: program native (rustc/cc-rs) tidak paham bentuk MSYS (/c/...);
#      CC=/c/... gagal dengan `os error 3 (The system cannot find the path specified)`.

# --- 1. rustup / cargo ------------------------------------------------------
# Hanya prepend kalau belum ada, supaya PATH tidak tumbuh tiap kali di-source.
case ":$PATH:" in
  *":$HOME/.cargo/bin:"*) : ;;
  *) export PATH="$HOME/.cargo/bin:$PATH" ;;
esac

# --- 2. MinGW-w64 (winlibs) -------------------------------------------------
# Lokasi permanen toolchain C. Bisa dioverride: MINGW_DIR=... source scripts/rust-env.sh
MINGW_DIR="${MINGW_DIR:-C:/Users/Flat/tools/mingw64}"
MINGW_BIN_WIN="$MINGW_DIR/bin"          # bentuk native Windows (untuk CC/CXX/AR)

# Bentuk MSYS (/c/...) untuk dimasukkan ke PATH shell ini.
if command -v cygpath >/dev/null 2>&1; then
  MINGW_BIN_UNIX="$(cygpath -u "$MINGW_BIN_WIN")"
else
  MINGW_BIN_UNIX="$MINGW_BIN_WIN"
fi

case ":$PATH:" in
  *":$MINGW_BIN_UNIX:"*) : ;;
  *) export PATH="$MINGW_BIN_UNIX:$PATH" ;;
esac

# --- 3. Compiler/archiver untuk cc-rs & rustc -------------------------------
# `ring` (transitif reqwest->rustls) butuh C compiler asli; target gnu butuh
# `as`/`dlltool` (binutils) untuk link/raw-dylib. Semua dari MinGW-w64 di atas.
export CC="$MINGW_BIN_WIN/gcc.exe"
export CXX="$MINGW_BIN_WIN/g++.exe"
export AR="$MINGW_BIN_WIN/ar.exe"

# Ringkas: beri tahu toolchain mana yang aktif (bantu debug, jangan error kalau tak ada).
if command -v cargo >/dev/null 2>&1; then
  echo "rust-env: cargo=$(command -v cargo)"
fi
echo "rust-env: mingw64=$MINGW_BIN_WIN cc=$CC"
