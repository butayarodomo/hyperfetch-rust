#!/usr/bin/env bash
# Build native Linux binaries of Hyperfetch (Rust edition) and package them as a
# Debian (.deb) installer under dist-linux/.
#
# Usage: bash scripts/build-deb.sh [output-dir]   (default: dist-linux)
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO"
export PATH="$HOME/.cargo/bin:$PATH"

OUT_DIR="${1:-dist-linux}"
OUT="$REPO/$OUT_DIR"
REL="$REPO/target/release"
PKG_NAME="hyperfetch"
FIXED_EXT_ID="ehccogpojikjgjnghicfgamaikkcnkpo"

say() { printf '[build-deb] %s\n' "$*"; }

VERSION="$(awk -F'"' '/^version[[:space:]]*=/{print $2; exit}' "$REPO/Cargo.toml")"
[ -n "$VERSION" ] || { say "GAGAL: gagal membaca version dari Cargo.toml"; exit 1; }

if command -v dpkg >/dev/null 2>&1; then
    ARCH="$(dpkg --print-architecture)"
else
    case "$(uname -m)" in
        x86_64) ARCH="amd64" ;;
        aarch64) ARCH="arm64" ;;
        *) ARCH="$(uname -m)" ;;
    esac
fi

command -v cargo >/dev/null 2>&1 || { say "GAGAL: cargo tidak ditemukan di PATH"; exit 1; }
command -v dpkg-deb >/dev/null 2>&1 || { say "GAGAL: dpkg-deb tidak ditemukan"; exit 1; }

# --- 1/5 Build release binaries -----------------------------------------------------------------
say "1/5 cargo build --release (hyperfetch, hf_host, hf_extinstaller) v${VERSION} (${ARCH})"
cargo build --release --bin hyperfetch --bin hf_host --bin hf_extinstaller

for bin in hyperfetch hf_host hf_extinstaller; do
    [ -f "$REL/$bin" ] || { say "GAGAL: $REL/$bin tidak ditemukan"; exit 1; }
done

# --- 2/5 Prepare clean staging directory --------------------------------------------------------
STAGING="$(mktemp -d)"
chmod 0755 "$STAGING"
trap 'rm -rf "$STAGING"' EXIT

say "2/5 staging rootfs di $STAGING"
install -d -m 0755 \
    "$STAGING/DEBIAN" \
    "$STAGING/usr/bin" \
    "$STAGING/usr/lib/hyperfetch" \
    "$STAGING/usr/share/hyperfetch/extension" \
    "$STAGING/usr/share/applications" \
    "$STAGING/usr/share/icons/hicolor" \
    "$STAGING/usr/share/pixmaps" \
    "$STAGING/usr/share/doc/hyperfetch" \
    "$STAGING/usr/lib/systemd/user" \
    "$STAGING/etc/xdg/autostart" \
    "$STAGING/etc/systemd/user/default.target.wants" \
    "$STAGING/etc/opt/chrome/native-messaging-hosts" \
    "$STAGING/etc/chromium/native-messaging-hosts" \
    "$STAGING/etc/opt/edge/native-messaging-hosts" \
    "$STAGING/etc/brave/native-messaging-hosts" \
    "$STAGING/usr/lib/mozilla/native-messaging-hosts"

install -m 0755 "$REL/hyperfetch" "$STAGING/usr/bin/hyperfetch"
install -m 0755 "$REL/hf_host" "$STAGING/usr/lib/hyperfetch/hf_host"
if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$STAGING/usr/bin/hyperfetch" "$STAGING/usr/lib/hyperfetch/hf_host" || true
fi
ln -s /usr/lib/hyperfetch/hf_host "$STAGING/usr/bin/hf_host"

# --- 3/5 Browser extension, icons, desktop entry, docs ------------------------------------------
say "3/5 salin ekstensi + generate ikon PNG hicolor (16..512px)"
EXT_SRC=""
if [ -d "$REPO/../csharp/extension" ]; then
    EXT_SRC="$REPO/../csharp/extension"
elif [ -d "$REPO/extension" ]; then
    EXT_SRC="$REPO/extension"
elif [ -d "$REPO/dist-rust/extension" ]; then
    EXT_SRC="$REPO/dist-rust/extension"
else
    say "GAGAL: folder ekstensi tidak ditemukan (../csharp/extension, extension/, atau dist-rust/extension)"
    exit 1
fi
cp -r "$EXT_SRC/." "$STAGING/usr/share/hyperfetch/extension/"
find "$STAGING/usr/share/hyperfetch/extension" -type d -exec chmod 0755 {} +
find "$STAGING/usr/share/hyperfetch/extension" -type f -exec chmod 0644 {} +

# Generate deterministic hicolor icons & refresh extension icons using hf_extinstaller
"$REL/hf_extinstaller" --gen-linux-icons "$STAGING/usr/share/icons/hicolor" >/dev/null
for sz in 16 32 48 128; do
    install -d -m 0755 "$STAGING/usr/share/hyperfetch/extension/icons"
    cp "$STAGING/usr/share/icons/hicolor/${sz}x${sz}/apps/hyperfetch.png" \
       "$STAGING/usr/share/hyperfetch/extension/icons/icon${sz}.png"
done
cp "$STAGING/usr/share/icons/hicolor/256x256/apps/hyperfetch.png" \
   "$STAGING/usr/share/pixmaps/hyperfetch.png"
chmod 0644 "$STAGING/usr/share/pixmaps/hyperfetch.png"

# Zip browser extension for offline distribution
python3 - "$STAGING/usr/share/hyperfetch/extension" "$STAGING/usr/share/hyperfetch/HyperFetchExt.zip" <<'PY'
import os, sys, zipfile
src, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(out, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
    for root, _, files in os.walk(src):
        for fn in sorted(files):
            full = os.path.join(root, fn)
            rel = os.path.relpath(full, src).replace(os.sep, "/")
            zf.write(full, rel)
PY
chmod 0644 "$STAGING/usr/share/hyperfetch/HyperFetchExt.zip"

EXT_VERSION="$(python3 -c "import json; print(json.load(open('$STAGING/usr/share/hyperfetch/extension/manifest.json'))['version'])")"
GECKO_EXT_ID="$(python3 -c "import json; print(json.load(open('$STAGING/usr/share/hyperfetch/extension/manifest.json')).get('browser_specific_settings',{}).get('gecko',{}).get('id','hyperfetch@hyperfetch.app'))")"

# Optional CRX packaging for Brave/Chromium external extension auto-install/upgrade
CRX_EXT_ID=""
CRX_PACKER=""
for cand in chromium chromium-browser google-chrome brave-browser; do
    if command -v "$cand" >/dev/null 2>&1; then
        CRX_PACKER="$cand"
        break
    fi
done
if [ "${HYPERFETCH_SKIP_CRX:-0}" != "1" ] && [ -n "$CRX_PACKER" ] && command -v openssl >/dev/null 2>&1; then
    CRX_PEM="${HYPERFETCH_CRX_PEM:-$HOME/.config/hyperfetch/crx-signing.pem}"
    CRX_WORK="$(mktemp -d)"
    cp -r "$STAGING/usr/share/hyperfetch/extension" "$CRX_WORK/ext"
    python3 - "$CRX_WORK/ext/manifest.json" <<'PY'
import json, sys
p = sys.argv[1]
m = json.load(open(p, "r", encoding="utf-8"))
m.pop("key", None)
m.pop("browser_specific_settings", None)
with open(p, "w", encoding="utf-8") as f:
    json.dump(m, f, indent=2)
    f.write("\n")
PY
    if [ -f "$CRX_PEM" ]; then
        "$CRX_PACKER" --no-sandbox --user-data-dir="$CRX_WORK/ud" \
            --pack-extension="$CRX_WORK/ext" --pack-extension-key="$CRX_PEM" >/dev/null 2>&1 || true
    else
        "$CRX_PACKER" --no-sandbox --user-data-dir="$CRX_WORK/ud" \
            --pack-extension="$CRX_WORK/ext" >/dev/null 2>&1 || true
        if [ -f "$CRX_WORK/ext.pem" ]; then
            mkdir -p "$(dirname "$CRX_PEM")"
            install -m 0600 "$CRX_WORK/ext.pem" "$CRX_PEM"
        fi
    fi
    if [ -f "$CRX_WORK/ext.crx" ] && [ -f "$CRX_PEM" ]; then
        CRX_EXT_ID="$(python3 - "$CRX_PEM" <<'PY'
import hashlib, subprocess, sys
der = subprocess.check_output(["openssl", "rsa", "-in", sys.argv[1], "-pubout", "-outform", "DER"], stderr=subprocess.DEVNULL)
dig = hashlib.sha256(der).digest()[:16]
print("".join(chr(ord("a") + ((b >> 4) & 0xf)) + chr(ord("a") + (b & 0xf)) for b in dig))
PY
)"
        install -m 0644 "$CRX_WORK/ext.crx" "$STAGING/usr/share/hyperfetch/HyperFetchExt.crx"
        printf '%s\n' "$CRX_EXT_ID" > "$STAGING/usr/share/hyperfetch/crx-extension-id.txt"
        chmod 0644 "$STAGING/usr/share/hyperfetch/crx-extension-id.txt"
        install -d -m 0755 "$STAGING/opt/brave.com/brave/extensions"
        cat > "$STAGING/opt/brave.com/brave/extensions/${CRX_EXT_ID}.json" <<EOF
{
  "external_crx": "/usr/share/hyperfetch/HyperFetchExt.crx",
  "external_version": "${EXT_VERSION}"
}
EOF
        chmod 0644 "$STAGING/opt/brave.com/brave/extensions/${CRX_EXT_ID}.json"
        say "   CRX v${EXT_VERSION} dikemas (ID: ${CRX_EXT_ID})"
    fi
    rm -rf "$CRX_WORK"
fi

install -m 0644 "$REPO/packaging/debian/hyperfetch.desktop" "$STAGING/usr/share/applications/hyperfetch.desktop"
install -m 0644 "$REPO/packaging/debian/hyperfetch-autostart.desktop" "$STAGING/etc/xdg/autostart/hyperfetch.desktop"
install -m 0644 "$REPO/packaging/debian/hyperfetch.service" "$STAGING/usr/lib/systemd/user/hyperfetch.service"
ln -s /usr/lib/systemd/user/hyperfetch.service "$STAGING/etc/systemd/user/default.target.wants/hyperfetch.service"
install -m 0644 "$REPO/packaging/debian/copyright" "$STAGING/usr/share/doc/hyperfetch/copyright"
install -m 0644 "$REPO/README.md" "$STAGING/usr/share/doc/hyperfetch/README.md"

# Native messaging host manifest for Chrome/Chromium/Edge/Brave
if [ -n "$CRX_EXT_ID" ]; then
    ALLOWED_ORIGINS=$(cat <<EOF
    "chrome-extension://${FIXED_EXT_ID}/",
    "chrome-extension://${CRX_EXT_ID}/"
EOF
)
else
    ALLOWED_ORIGINS="    \"chrome-extension://${FIXED_EXT_ID}/\""
fi
HOST_JSON_CONTENT=$(cat <<EOF
{
  "name": "com.hyperfetch.host",
  "description": "Hyperfetch Native Messaging Host Bridge",
  "path": "/usr/lib/hyperfetch/hf_host",
  "type": "stdio",
  "allowed_origins": [
${ALLOWED_ORIGINS}
  ]
}
EOF
)
for target_dir in \
    "$STAGING/etc/opt/chrome/native-messaging-hosts" \
    "$STAGING/etc/chromium/native-messaging-hosts" \
    "$STAGING/etc/opt/edge/native-messaging-hosts" \
    "$STAGING/etc/brave/native-messaging-hosts"
do
    printf '%s\n' "$HOST_JSON_CONTENT" > "$target_dir/com.hyperfetch.host.json"
    chmod 0644 "$target_dir/com.hyperfetch.host.json"
done

# Native messaging host manifest for Firefox (/usr/lib/mozilla/native-messaging-hosts)
FIREFOX_HOST_JSON_CONTENT=$(cat <<EOF
{
  "name": "com.hyperfetch.host",
  "description": "Hyperfetch Native Messaging Host Bridge",
  "path": "/usr/lib/hyperfetch/hf_host",
  "type": "stdio",
  "allowed_extensions": [
    "${GECKO_EXT_ID}"
  ]
}
EOF
)
printf '%s\n' "$FIREFOX_HOST_JSON_CONTENT" > "$STAGING/usr/lib/mozilla/native-messaging-hosts/com.hyperfetch.host.json"
chmod 0644 "$STAGING/usr/lib/mozilla/native-messaging-hosts/com.hyperfetch.host.json"

# --- 4/5 DEBIAN control & maintainer scripts ----------------------------------------------------
say "4/5 tulis DEBIAN/control + postinst/postrm"
INSTALLED_SIZE="$(du -sk "$STAGING" | awk '{print $1}')"
cat > "$STAGING/DEBIAN/control" <<EOF
Package: ${PKG_NAME}
Version: ${VERSION}
Section: net
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: Hyperfetch Contributors <hyperfetch@users.noreply.github.com>
Depends: libc6, libgcc-s1, libx11-6, libxkbcommon0, libwayland-client0, libegl1 | libvulkan1, xdg-utils
Recommends: libvulkan1, mesa-vulkan-drivers | libgl1-mesa-dri
Description: Hyperfetch Multi-Segment Download Accelerator
 Multi-segment HTTP/HTTPS download accelerator and manager written in Rust
 with egui/wgpu desktop UI, StatusNotifierItem system tray integration,
 local HTTP bridge, and Chromium/Chrome/Brave/Edge + Firefox native messaging support.
EOF
chmod 0644 "$STAGING/DEBIAN/control"
install -m 0755 "$REPO/packaging/debian/postinst" "$STAGING/DEBIAN/postinst"
install -m 0755 "$REPO/packaging/debian/postrm" "$STAGING/DEBIAN/postrm"

# --- 5/5 Build .deb & export standalone Linux artifacts ------------------------------------------
mkdir -p "$OUT"
DEB_FILE="${OUT}/${PKG_NAME}_${VERSION}_${ARCH}.deb"
say "5/5 dpkg-deb --build -> $DEB_FILE"
dpkg-deb --root-owner-group --build "$STAGING" "$DEB_FILE" >/dev/null

cp "$STAGING/usr/bin/hyperfetch" "$OUT/hyperfetch"
cp "$STAGING/usr/lib/hyperfetch/hf_host" "$OUT/hf_host"
printf '%s\n' "$HOST_JSON_CONTENT" > "$OUT/com.hyperfetch.host.json"

say "Info paket:"
dpkg-deb --info "$DEB_FILE"
say "Isi paket:"
dpkg-deb --contents "$DEB_FILE"
say "SHA-256:"
sha256sum "$DEB_FILE"
say "Selesai: $DEB_FILE"
