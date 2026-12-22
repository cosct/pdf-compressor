#!/usr/bin/env bash
# Nautilus/Nemo script: compress the selected scanned PDFs as lossless
# CCITT Group 4 (best for black-and-white text scans).
# Nautilus/Nemo 脚本：以无损 CCITT G4 压缩选中的黑白文字扫描件。
set -euo pipefail

CLI="${PDF_COMPRESSOR_CLI:-pdf-compressor-cli}"
[ -x "$(command -v "$CLI" 2>/dev/null || true)" ] || {
  notify-send -a "PDF Compressor" -u critical "PDF compression failed" \
    "pdf-compressor-cli is not installed or not on PATH" 2>/dev/null || true
  exit 1
}

ARGS=()
if [ "$#" -gt 0 ]; then
  ARGS=("$@")
else
  mapfile -t FILES <<<"${NAUTILUS_SCRIPT_SELECTED_FILE_PATHS:-${NEMO_SCRIPT_SELECTED_FILE_PATHS:-}}"
  for file in "${FILES[@]}"; do
    [ -n "$file" ] && ARGS+=("$file")
  done
fi
[ "${#ARGS[@]}" -gt 0 ] || exit 0

"$CLI" quick --bilevel g4 "${ARGS[@]}"
