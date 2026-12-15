#!/usr/bin/env bash
# Download the pinned llama.cpp release (llama-server and its libraries) for this
# machine into vendor/llama/<platform>/. Installers bundle the same files.
#
# Usage: scripts/fetch-llama.sh [mac-arm64|mac-x64|win-x64]
set -euo pipefail

TAG="b13171"

spec_for() { # prints "<asset> <sha256>"
  case "$1" in
    mac-arm64) echo "llama-$TAG-bin-macos-arm64.tar.gz 2aabc6be47f7287c30c734c6af2118a765b8e1db17bde84af3a34c134561d84b" ;;
    mac-x64) echo "llama-$TAG-bin-macos-x64.tar.gz bae9cd399cb4d676a85c736edbc7c0ef4e186a5be615efd0b8d17bdaaff04b86" ;;
    # Vulkan runs on any GPU vendor and falls back to the CPU backend.
    win-x64) echo "llama-$TAG-bin-win-vulkan-x64.zip 71436f810fce3195ce5f90603184cc14da31f5401c60d1624ef8c723ff74a0cd" ;;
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
read -r ASSET EXPECTED <<<"$(spec_for "$PLATFORM")"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/vendor/llama/$PLATFORM"

if [[ -f "$DEST/.sha256" && "$(cat "$DEST/.sha256")" == "$EXPECTED" ]]; then
  echo "llama.cpp $TAG ($PLATFORM) already present in $DEST"
  exit 0
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
URL="https://github.com/ggml-org/llama.cpp/releases/download/$TAG/$ASSET"
echo "Downloading $URL"
curl -fsSL --retry 3 -o "$TMP/$ASSET" "$URL"

if command -v sha256sum >/dev/null; then
  ACTUAL="$(sha256sum "$TMP/$ASSET" | cut -d' ' -f1)"
else
  ACTUAL="$(shasum -a 256 "$TMP/$ASSET" | cut -d' ' -f1)"
fi
if [[ "$ACTUAL" != "$EXPECTED" ]]; then
  echo "checksum mismatch for $ASSET: expected $EXPECTED, got $ACTUAL" >&2
  exit 1
fi

rm -rf "$DEST"
mkdir -p "$DEST/bin"
case "$ASSET" in
  *.zip)
    if command -v unzip >/dev/null; then
      unzip -q -o "$TMP/$ASSET" -d "$DEST/bin"
    else
      7z x -y -o"$DEST/bin" "$TMP/$ASSET" >/dev/null
    fi
    ;;
  *) tar -xzf "$TMP/$ASSET" -C "$TMP" && cp -R "$TMP"/llama-*/. "$DEST/bin/" ;;
esac
echo "$EXPECTED" > "$DEST/.sha256"
echo "llama.cpp $TAG ($PLATFORM) installed in $DEST/bin"
