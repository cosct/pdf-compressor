#!/usr/bin/env bash
# Offline integration tests. All installs and fake-CLI invocations are confined
# to one fresh temporary directory; no real user configuration or PDF is used.
set -euo pipefail
here=$(CDPATH= cd -P -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
scratch=$(mktemp -d "${TMPDIR:-/tmp}/pdf-compressor-nautilus-test.XXXXXX")
trap 'rm -rf -- "${scratch:?}"' EXIT
export HOME="$scratch/home" XDG_DATA_HOME="$scratch/data"
mkdir -p "$HOME" "$XDG_DATA_HOME"
scripts="$scratch/scripts with 'quotes'"
target="$scripts/PDF Compressor"
names=(compress-settings compress-maximum compress-scanned-grayscale compress-scanned-g4 compress-target-5mb)

sh "$here/install.sh" --scripts-dir "$scripts" --dry-run >/dev/null
[[ ! -e "$scripts" ]]
sh "$here/install.sh" --scripts-dir "$scripts" >/dev/null
for name in "${names[@]}"; do [[ -x "$target/$name" ]]; done
printf '%s\n' 'user-owned file' >"$target/keep.txt"
sh "$here/install.sh" --scripts-dir "$scripts" --uninstall >/dev/null
[[ -f "$target/keep.txt" && ! -e "$target/.pdf-compressor-scripts" ]]
for name in "${names[@]}"; do [[ ! -e "$target/$name" ]]; done

printf '%s\n' 'user-owned script' >"$target/compress-settings"
if sh "$here/install.sh" --scripts-dir "$scripts" >"$scratch/refusal.log" 2>&1; then
  printf '%s\n' 'error: overwrote an unowned script' >&2; exit 1
fi
[[ $(<"$target/compress-settings") == 'user-owned script' ]]
mkdir "$scratch/links" "$scratch/other"
ln -s "$scratch/other" "$scratch/links/PDF Compressor"
if sh "$here/install.sh" --scripts-dir "$scratch/links" >"$scratch/refusal.log" 2>&1; then
  printf '%s\n' 'error: followed a symlink menu directory' >&2; exit 1
fi
mkdir -p "$scratch/marker/PDF Compressor"
ln -s "$scratch/outside-marker" "$scratch/marker/PDF Compressor/.pdf-compressor-scripts"
if sh "$here/install.sh" --scripts-dir "$scratch/marker" >"$scratch/refusal.log" 2>&1; then
  printf '%s\n' 'error: followed a symlink ownership marker' >&2; exit 1
fi
[[ ! -e "$scratch/outside-marker" ]]

cli="$scratch/cli with 'quotes'"
printf '%s\n' '#!/usr/bin/env bash' 'printf "%s\0" "$@" >"${ARGS_LOG:?}"' >"$cli"
chmod 755 "$cli"
export PDF_COMPRESSOR_CLI="$cli" ARGS_LOG="$scratch/args"
export NAUTILUS_SCRIPT_SELECTED_FILE_PATHS=$'/test/My PDF.pdf\n/test/中文 & quoted.pdf\n'
for name in "${names[@]}"; do
  bash "$here/$name.sh"
  expected=(quick)
  case "$name" in
    compress-maximum) expected+=(--preset maximum) ;;
    compress-scanned-grayscale) expected+=(--grayscale) ;;
    compress-scanned-g4) expected+=(--bilevel g4) ;;
    compress-target-5mb) expected+=(--target-size 5MB) ;;
  esac
  expected+=('/test/My PDF.pdf' '/test/中文 & quoted.pdf')
  printf '%s\0' "${expected[@]}" >"$scratch/expected"
  cmp "$scratch/expected" "$ARGS_LOG"
done

# Prefer raw argv when supplied — legal Unix filenames containing newlines stay intact.
newline_file=$'/test/line1\nline2.pdf'
for name in "${names[@]}"; do
  rm -f "$ARGS_LOG"
  NAUTILUS_SCRIPT_SELECTED_FILE_PATHS=$'/ignored/env.pdf\n' \
    bash "$here/$name.sh" "$newline_file" '/test/second.pdf'
  expected=(quick)
  case "$name" in
    compress-maximum) expected+=(--preset maximum) ;;
    compress-scanned-grayscale) expected+=(--grayscale) ;;
    compress-scanned-g4) expected+=(--bilevel g4) ;;
    compress-target-5mb) expected+=(--target-size 5MB) ;;
  esac
  expected+=("$newline_file" '/test/second.pdf')
  printf '%s\0' "${expected[@]}" >"$scratch/expected"
  cmp "$scratch/expected" "$ARGS_LOG"
done

rm -f "$ARGS_LOG"
NAUTILUS_SCRIPT_SELECTED_FILE_PATHS='' bash "$here/compress-settings.sh"
[[ ! -e "$ARGS_LOG" ]]

# Unset environment variables must exit 0 under set -u without calling CLI.
for name in "${names[@]}"; do
  rm -f "$ARGS_LOG"
  env -u NAUTILUS_SCRIPT_SELECTED_FILE_PATHS -u NEMO_SCRIPT_SELECTED_FILE_PATHS bash "$here/$name.sh"
  [[ ! -e "$ARGS_LOG" ]]
done

# Nemo environment variable must work when Nautilus variable is unset.
for name in "${names[@]}"; do
  rm -f "$ARGS_LOG"
  env -u NAUTILUS_SCRIPT_SELECTED_FILE_PATHS \
    NEMO_SCRIPT_SELECTED_FILE_PATHS=$'/nemo/First File.pdf\n/nemo/报告.pdf\n' \
    bash "$here/$name.sh"
  expected=(quick)
  case "$name" in
    compress-maximum) expected+=(--preset maximum) ;;
    compress-scanned-grayscale) expected+=(--grayscale) ;;
    compress-scanned-g4) expected+=(--bilevel g4) ;;
    compress-target-5mb) expected+=(--target-size 5MB) ;;
  esac
  expected+=('/nemo/First File.pdf' '/nemo/报告.pdf')
  printf '%s\0' "${expected[@]}" >"$scratch/expected"
  cmp "$scratch/expected" "$ARGS_LOG"
done

printf '%s\n' 'Nautilus/Nemo installer, ownership/refusal, and CLI argument tests passed.'
