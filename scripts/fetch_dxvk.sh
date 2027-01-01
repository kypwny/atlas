#!/usr/bin/env bash
# Stages official zlib-licensed DXVK x64 Direct3D 9 + Direct3D 11 -> Vulkan translation
# libraries into vendor/dxvk/ (for cargo run/test) and optionally a release dist/<bundle>/dxvk/.
set -euo pipefail

DXVK_VERSION="${DXVK_VERSION:-2.5.3}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-$ROOT_DIR/vendor/dxvk}"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

ARCHIVE="dxvk-${DXVK_VERSION}.tar.gz"
URL="https://github.com/doitsujin/dxvk/releases/download/v${DXVK_VERSION}/${ARCHIVE}"

echo "Fetching DXVK v${DXVK_VERSION} from ${URL} ..."
curl -fsSL "$URL" -o "$TMP_DIR/$ARCHIVE"
tar -xzf "$TMP_DIR/$ARCHIVE" -C "$TMP_DIR"

mkdir -p "$OUT_DIR"
cp "$TMP_DIR/dxvk-${DXVK_VERSION}/x64/d3d9.dll" "$OUT_DIR/d3d9.dll"
cp "$TMP_DIR/dxvk-${DXVK_VERSION}/x64/d3d11.dll" "$OUT_DIR/d3d11.dll"
cp "$TMP_DIR/dxvk-${DXVK_VERSION}/x64/dxgi.dll" "$OUT_DIR/dxgi.dll"

cat > "$OUT_DIR/LICENSE" <<EOF
DXVK v${DXVK_VERSION} (https://github.com/doitsujin/dxvk)
Copyright (c) Philip Rebohle, Joshua Ashton, and contributors.
Distributed under the zlib/libpng license.
EOF

echo "Staged DXVK v${DXVK_VERSION} (d3d9.dll, d3d11.dll, dxgi.dll, LICENSE) -> ${OUT_DIR}"
