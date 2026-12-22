#!/usr/bin/env bash
# Nautilus/Nemo script: compress the selected PDFs with the maximum preset.
# Nautilus/Nemo 脚本：以最大化预设压缩选中的 PDF。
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

"$CLI" quick --preset maximum "${ARGS[@]}"
