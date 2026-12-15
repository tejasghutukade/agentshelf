#!/usr/bin/env bash
# Stage everything the packaged app needs beside the Tauri binary:
#   resources/libpdfium.dylib | pdfium.dll   PDF parsing
#   resources/llama/                         llama-server and the libraries it loads
#   binaries/agentshelf-mcp-<triple>         the stdio MCP server agents launch
# Then `npm run tauri build -- --config src-tauri/tauri.bundle.json` (macOS) or
# `... tauri.bundle.windows.json` (Windows) packs them.
#
# Usage: scripts/stage-bundle.sh [mac-arm64|mac-x64|win-x64]
set -euo pipefail

detect() {
  case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) echo mac-arm64 ;;
    Darwin-x86_64) echo mac-x64 ;;
    MINGW*-x86_64|MSYS*-x86_64|CYGWIN*-x86_64) echo win-x64 ;;
    *) echo "unsupported platform: $(uname -s)-$(uname -m)" >&2; exit 1 ;;
  esac
}
PLATFORM="${1:-$(detect)}"
case "$PLATFORM" in
  mac-arm64) TRIPLE=aarch64-apple-darwin ;;
  mac-x64) TRIPLE=x86_64-apple-darwin ;;
  win-x64) TRIPLE=x86_64-pc-windows-msvc ;;
  *) echo "unsupported platform: $PLATFORM" >&2; exit 1 ;;
esac

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TAURI="$ROOT/apps/desktop/src-tauri"
OUT="$TAURI/resources"
"$ROOT/scripts/fetch-pdfium.sh" "$PLATFORM"
"$ROOT/scripts/fetch-llama.sh" "$PLATFORM"

rm -rf "$OUT" "$TAURI/binaries"
mkdir -p "$OUT/llama" "$TAURI/binaries"

cp "$ROOT/vendor/pdfium/$PLATFORM/LICENSE" "$OUT/PDFIUM-LICENSE"
LLAMA="$ROOT/vendor/llama/$PLATFORM/bin"

if [[ "$PLATFORM" == win-* ]]; then
  cp "$ROOT/vendor/pdfium/$PLATFORM/pdfium.dll" "$OUT/"
  # Windows loads DLLs from the executable's folder: take llama-server.exe and
  # every DLL beside it (the CPU and Vulkan backends load at run time).
  cp "$LLAMA/llama-server.exe" "$LLAMA"/*.dll "$OUT/llama/"
  [[ -f "$LLAMA/LICENSE" ]] && cp "$LLAMA/LICENSE" "$OUT/llama/LICENSE"
  (cd "$ROOT" && cargo build --release --locked -p agentshelf-mcp --target "$TRIPLE")
  cp "$ROOT/target/$TRIPLE/release/agentshelf-mcp.exe" "$TAURI/binaries/agentshelf-mcp-$TRIPLE.exe"
  echo "staged for $PLATFORM:"
  du -sh "$OUT" "$TAURI/binaries"
  exit 0
fi

cp "$ROOT/vendor/pdfium/$PLATFORM/libpdfium.dylib" "$OUT/"

# llama-server plus every @rpath library it needs, found by following otool -L.
cp "$LLAMA/llama-server" "$OUT/llama/"
[[ -f "$LLAMA/LICENSE" ]] && cp "$LLAMA/LICENSE" "$OUT/llama/LICENSE"
queue=("$LLAMA/llama-server")
while ((${#queue[@]})); do
  file="${queue[0]}"
  queue=("${queue[@]:1}")
  for lib in $(otool -L "$file" | awk '/@rpath\//{print $1}' | sed 's|@rpath/||'); do
    if [[ ! -f "$OUT/llama/$lib" ]]; then
      cp -L "$LLAMA/$lib" "$OUT/llama/$lib"
      queue+=("$LLAMA/$lib")
    fi
  done
done
# Backends are loaded at runtime rather than linked: take them all.
for lib in "$LLAMA"/libggml-*.dylib; do
  name="$(basename "$lib")"
  [[ -f "$OUT/llama/$name" ]] || cp -L "$lib" "$OUT/llama/$name"
done

# The app runs with the hardened runtime, which only loads signed code:
# sign the libraries and llama-server (ad hoc unless SIGN_IDENTITY is set).
for f in "$OUT/libpdfium.dylib" "$OUT"/llama/*.dylib "$OUT/llama/llama-server"; do
  codesign --force --timestamp=none --sign "${SIGN_IDENTITY:--}" "$f"
done

(cd "$ROOT" && cargo build --release --locked -p agentshelf-mcp --target "$TRIPLE")
cp "$ROOT/target/$TRIPLE/release/agentshelf-mcp" "$TAURI/binaries/agentshelf-mcp-$TRIPLE"

echo "staged for $PLATFORM:"
du -sh "$OUT" "$TAURI/binaries"
