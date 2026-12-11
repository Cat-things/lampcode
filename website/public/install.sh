#!/bin/sh
# LampCode installer for Linux.
#
# What it does, in order:
#   1. Asks the GitHub API for the latest LampCode release.
#   2. Downloads the x86_64 AppImage and the release's SHA256SUMS file.
#   3. Refuses to continue unless the AppImage's SHA-256 matches.
#   4. Installs it to ~/.local/bin/lampcode and adds a desktop entry.
#
# It never uses sudo and only writes inside ~/.local.
# Source: https://github.com/Cat-things/lampcode (website/public/install.sh)

set -eu

REPO="Cat-things/lampcode"
BIN_DIR="${HOME}/.local/bin"
APP_DIR="${HOME}/.local/share/lampcode"
DESKTOP_DIR="${HOME}/.local/share/applications"

say() { printf '%s\n' "lampcode-install: $*"; }
die() { printf '%s\n' "lampcode-install: error: $*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || die "'$1' is required but not installed"; }

[ "$(uname -s)" = "Linux" ] || die "this installer is for Linux; Windows users can download the installer from https://github.com/${REPO}/releases"
case "$(uname -m)" in
  x86_64|amd64) ;;
  *) die "only x86_64 builds are published right now (this machine is $(uname -m))" ;;
esac

need curl
if command -v sha256sum >/dev/null 2>&1; then
  sha() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then
  sha() { shasum -a 256 "$1" | cut -d' ' -f1; }
else
  die "need sha256sum or shasum to verify the download"
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT INT TERM

say "looking up the latest release"
curl -fsSL -H "Accept: application/vnd.github+json" \
  "https://api.github.com/repos/${REPO}/releases/latest" -o "$TMP/release.json" \
  || die "could not reach the GitHub API (no release published yet, or offline)"

# Pull asset download URLs out of the JSON without needing jq.
urls="$(grep -o '"browser_download_url": *"[^"]*"' "$TMP/release.json" | sed 's/.*"\(https[^"]*\)"$/\1/')"
appimage_url="$(printf '%s\n' "$urls" | grep -i 'x86_64\.AppImage$\|amd64\.AppImage$' | head -n 1 || true)"
[ -n "$appimage_url" ] || appimage_url="$(printf '%s\n' "$urls" | grep '\.AppImage$' | head -n 1 || true)"
sums_url="$(printf '%s\n' "$urls" | grep -i 'SHA256SUMS\(\.txt\)\?$\|checksums\(\.txt\)\?$' | head -n 1 || true)"

[ -n "$appimage_url" ] || die "the latest release has no AppImage"
[ -n "$sums_url" ] || die "the latest release has no SHA256SUMS file, refusing to install an unverified download"

case "$appimage_url" in
  "https://github.com/${REPO}/releases/download/"*) ;;
  *) die "unexpected download location: $appimage_url" ;;
esac

name="$(basename "$appimage_url")"
say "downloading $name"
curl -fL --progress-bar "$appimage_url" -o "$TMP/$name"
curl -fsSL "$sums_url" -o "$TMP/SHA256SUMS"

expected="$(grep " \*\?${name}\$" "$TMP/SHA256SUMS" | cut -d' ' -f1 | head -n 1 || true)"
[ -n "$expected" ] || die "SHA256SUMS has no entry for $name"
actual="$(sha "$TMP/$name")"
[ "$expected" = "$actual" ] || die "checksum mismatch for $name (expected $expected, got $actual). Nothing was installed."
say "checksum verified"

mkdir -p "$BIN_DIR" "$APP_DIR" "$DESKTOP_DIR"
install -m 0755 "$TMP/$name" "$APP_DIR/LampCode.AppImage"
ln -sf "$APP_DIR/LampCode.AppImage" "$BIN_DIR/lampcode"

cat > "$DESKTOP_DIR/lampcode.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=LampCode
Comment=Desktop AI coding agent
Exec=$APP_DIR/LampCode.AppImage %U
Terminal=false
Categories=Development;IDE;
EOF

say "installed to $APP_DIR/LampCode.AppImage"
case ":$PATH:" in
  *":$BIN_DIR:"*) say "run it with: lampcode" ;;
  *) say "add $BIN_DIR to your PATH, then run: lampcode" ;;
esac
say "to uninstall: rm -rf $APP_DIR $BIN_DIR/lampcode $DESKTOP_DIR/lampcode.desktop"
