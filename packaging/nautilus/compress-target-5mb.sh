#!/usr/bin/env bash
# Nautilus/Nemo script: compress the selected PDFs under 5 MB (the engine
# searches quality/edge parameters until the budget is met).
# Nautilus/Nemo 脚本：将选中的 PDF 压缩到 5MB 以内（自动搜索参数）。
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

"$CLI" quick --target-size 5MB "${ARGS[@]}"
