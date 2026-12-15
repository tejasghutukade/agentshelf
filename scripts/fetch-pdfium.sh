#!/usr/bin/env bash
# Download the pinned PDFium shared library for this machine into vendor/pdfium/<platform>/.
# The engine finds it there in development; installers bundle it next to the app binary.
#
# Pinned to chromium/8179, the PDFium API version pdfium-render 0.9.7 targets.
# Usage: scripts/fetch-pdfium.sh [mac-arm64|mac-x64|win-x64]
set -euo pipefail

TAG="chromium/8179"
# Works with macOS's bash 3.2 (no associative arrays).
sha256_for() {
  case "$1" in
    mac-arm64) echo 44b7c6f55dd33454d0909728bd0adf6c86a8e141b36f07a6b6f50e228e1dfb46 ;;
    mac-x64) echo b29bbfe37efcad5b443fa3556c0485ec96fc1992d5b19d84df49d48fbed1d0d2 ;;
    win-x64) echo 836a77c9053f624839c66010cddea7b675628a36b8831d2330178bb169d241b6 ;;
    *) echo "unknown platform: $1" >&2; exit 1 ;;
  esac
}

detect() {
  case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) echo mac-arm64 ;;
    Darwin-x86_64) echo mac-x64 ;;
    MINGW*-x86_64|MSYS*-x86_64|CYGWIN*-x86_64) echo win-x64 ;;
    *) echo "unsupported platform: $(uname -s)-$(uname -m)" >&2; exit 1 ;;
  esac
}

PLATFORM="${1:-$(detect)}"
EXPECTED="$(sha256_for "$PLATFORM")"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/vendor/pdfium/$PLATFORM"

if [[ -f "$DEST/.sha256" && "$(cat "$DEST/.sha256")" == "$EXPECTED" ]]; then
  echo "PDFium $TAG ($PLATFORM) already present in $DEST"
  exit 0
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
URL="https://github.com/bblanchon/pdfium-binaries/releases/download/$TAG/pdfium-$PLATFORM.tgz"
echo "Downloading $URL"
curl -fsSL --retry 3 -o "$TMP/pdfium.tgz" "$URL"

if command -v sha256sum >/dev/null; then
  ACTUAL="$(sha256sum "$TMP/pdfium.tgz" | cut -d' ' -f1)"
else
  ACTUAL="$(shasum -a 256 "$TMP/pdfium.tgz" | cut -d' ' -f1)"
fi
if [[ "$ACTUAL" != "$EXPECTED" ]]; then
  echo "checksum mismatch for pdfium-$PLATFORM.tgz: expected $EXPECTED, got $ACTUAL" >&2
  exit 1
fi

rm -rf "$DEST"
mkdir -p "$DEST"
tar -xzf "$TMP/pdfium.tgz" -C "$TMP"
case "$PLATFORM" in
  win-*) cp "$TMP/bin/pdfium.dll" "$DEST/" ;;
  *) cp "$TMP/lib/libpdfium.dylib" "$DEST/" ;;
esac
cp "$TMP/LICENSE" "$DEST/LICENSE" 2>/dev/null || true
echo "$EXPECTED" > "$DEST/.sha256"
echo "PDFium $TAG ($PLATFORM) installed in $DEST"
