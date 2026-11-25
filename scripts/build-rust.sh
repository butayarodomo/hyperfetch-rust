#!/usr/bin/env bash
# Build Rust HyperFetch dan taruh artefaknya di direktori TERPISAH `dist-rust/`.
#
# Struktur repo:  csharp/ = versi C# (referensi, `build.bat`)   |   rust/ = versi Rust (paket ini)
# Root repo TIDAK dipakai untuk artefak Rust; aset extension dibaca dari `../csharp/extension`.
#
# Isi dist-rust/ (set yang sama dengan keluaran build.bat, hanya direktorinya berbeda):
#   HyperFetch.exe  HyperFetchHost.exe  HyperFetch_Extension_Installer.exe  HyperFetch_Setup.exe
#   HyperFetch.ico  HyperFetch_ab_v2.ico  HyperFetchExt.zip  HyperFetchHost.json  extension/
#
# PENTING (ikon exe): `build.rs` membaca `<root paket>/HyperFetch.ico` saat compile. Skrip ini
# menjalankan `--gen-icon`, menyalin ICO ke root paket (`rust/`), lalu membangun ULANG supaya windres
# menanamkan `.rsrc`. Tanpa langkah itu biner keluar TANPA ikon (`.rsrc` cuma 0x1e0 bawaan MinGW) —
# itu kesalahan nyata yang pernah terjadi, jadi sekarang diperiksa keras di sini.
#
# Pemakaian:  bash scripts/build-rust.sh [nama-direktori-keluaran]   (default: dist-rust)
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"   # = <repo>/rust
cd "$REPO"
export PATH="$HOME/.cargo/bin:$PATH"
[ -f scripts/rust-env.sh ] && source scripts/rust-env.sh >/dev/null

REL="target/release"
OUT_DIR="${1:-dist-rust}"
OUT="$REPO/$OUT_DIR"
EXT_SRC="$REPO/../csharp/extension"   # aset extension milik versi C# (dipakai ulang apa adanya)
OBJDUMP="$HOME/tools/mingw64/bin/objdump.exe"

say() { printf '[build-rust] %s\n' "$*"; }

# Biner ext-installer dicari lewat pola supaya nama berkasnya tidak perlu ditulis ulang di sini.
EXT_BIN="$(ls "$REL"/*.exe 2>/dev/null | xargs -n1 basename | grep -Ev '^(hyperfetch|hf_host|setup)\.exe$' | head -1 || true)"

# --- 1/7 pass pertama: pastikan biner ada (setup.exe dibutuhkan untuk --gen-icon) ---------------
say "1/7 build pass 1 (locked)"
cargo build --release --locked

[ -f "$REL/hyperfetch.exe" ] || { say "GAGAL: $REL/hyperfetch.exe tidak ada"; exit 1; }
[ -f "$REL/hf_host.exe" ] || { say "GAGAL: $REL/hf_host.exe tidak ada"; exit 1; }
[ -f "$REL/setup.exe" ] || { say "GAGAL: $REL/setup.exe tidak ada"; exit 1; }
[ -d "$EXT_SRC" ] || { say "GAGAL: $EXT_SRC tidak ada (aset extension versi C#)"; exit 1; }
[ -z "$EXT_BIN" ] && { say "GAGAL: biner extension-installer tidak ditemukan di $REL"; exit 1; }

# --- 2/7 ikon: gen-icon -> tanam di root paket -> bangun ULANG (windres menanamkan .rsrc) ---------
say "2/7 ikon: --gen-icon + tanam di root paket + build pass 2"
"$REL/setup.exe" --gen-icon >/dev/null
[ -f "$REL/HyperFetch.ico" ] || { say "GAGAL: --gen-icon tidak menghasilkan HyperFetch.ico"; exit 1; }
cp "$REL/HyperFetch.ico" "$REPO/HyperFetch.ico"
cp "$REL/HyperFetch_ab_v2.ico" "$REPO/HyperFetch_ab_v2.ico"
touch build.rs
cargo build --release --locked

for exe in hyperfetch hf_host setup "$(basename "$EXT_BIN" .exe)"; do
  sec="$("$OBJDUMP" -h "$(cygpath -w "$REL/$exe.exe")" 2>/dev/null | grep -i rsrc || true)"
  case "$sec" in
    *11cf8*) : ;;
    *) say "GAGAL: $exe.exe tidak memuat ikon (.rsrc: ${sec:-<kosong>})"; exit 1 ;;
  esac
done
say "   ikon tertanam di 4 biner (.rsrc 0x11cf8)"

# --- 3/7 salin biner dengan nama C# --------------------------------------------------------------
say "3/7 siapkan $OUT_DIR/ + salin biner"
mkdir -p "$OUT"
cp "$REL/hyperfetch.exe" "$OUT/HyperFetch.exe"
cp "$REL/hf_host.exe"    "$OUT/HyperFetchHost.exe"
cp "$REL/setup.exe"      "$OUT/HyperFetch_Setup.exe"
cp "$REL/$EXT_BIN"       "$OUT/HyperFetch_Extension_Installer.exe"

# --- 4/7 ikon + ekstensi -------------------------------------------------------------------------
say "4/7 ikon + extension/"
mkdir -p "$REL/extension"
cp -r "$EXT_SRC/." "$REL/extension/"
cp "$REPO/HyperFetch.ico" "$OUT/HyperFetch.ico"
cp "$REPO/HyperFetch_ab_v2.ico" "$OUT/HyperFetch_ab_v2.ico"
mkdir -p "$OUT/extension"
cp -r "$REL/extension/." "$OUT/extension/"

# --- 5/7 HyperFetchHost.json + HyperFetchExt.zip (install ke direktori scratch) -------------------
say "5/7 HyperFetchHost.json + HyperFetchExt.zip"
SCRATCH="C:/Users/Flat/AppData/Local/hermes/cache/scratch/rust-build-scratch"
SHORTCUTS="C:/Users/Flat/AppData/Local/hermes/cache/scratch/rust-build-shortcuts"
rm -rf "$SCRATCH" "$SHORTCUTS"; mkdir -p "$SCRATCH" "$SHORTCUTS"
HYPERFETCH_REGISTRY_ROOT="rust-build-$$" HYPERFETCH_SHORTCUT_ROOT="$SHORTCUTS" \
  "$REL/setup.exe" --silent "--dir=$SCRATCH" >/dev/null
for f in HyperFetchHost.json HyperFetchExt.zip; do
  [ -f "$SCRATCH/$f" ] || { say "GAGAL: $f tidak dihasilkan installer"; exit 1; }
  cp "$SCRATCH/$f" "$OUT/$f"
done
rm -rf "$SCRATCH" "$SHORTCUTS"

# --- 6/7 verifikasi -------------------------------------------------------------------------------
say "6/7 verifikasi"
for f in HyperFetch.exe HyperFetchHost.exe HyperFetch_Extension_Installer.exe HyperFetch_Setup.exe; do
  printf '   %-38s %10s byte  sha256 %s  .rsrc %s\n' "$f" "$(stat -c%s "$OUT/$f")" \
    "$(sha256sum "$OUT/$f" | cut -c1-16)" \
    "$("$OBJDUMP" -h "$(cygpath -w "$OUT/$f")" 2>/dev/null | grep -i rsrc | awk '{print $3}' | head -1)"
done
for f in HyperFetch.ico HyperFetch_ab_v2.ico HyperFetchExt.zip HyperFetchHost.json; do
  printf '   %-38s %10s byte\n' "$f" "$(stat -c%s "$OUT/$f")"
done
printf '   %-38s %s berkas\n' "extension/" "$(find "$OUT/extension" -type f | wc -l)"

# --- 7/7 selesai ----------------------------------------------------------------------------------
say "7/7 selesai — artefak Rust di $OUT_DIR/ (terpisah dari csharp/)"
say "   root repo tidak disentuh; artefak build.bat C# tetap di csharp/"
