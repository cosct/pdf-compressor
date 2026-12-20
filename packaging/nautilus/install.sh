#!/usr/bin/env sh
# Per-user Nautilus/Nemo Scripts integration. Ships alongside all five scripts
# at /usr/share/pdf-compressor/nautilus/install.sh in native Linux packages.
# Usage: ./install.sh [--uninstall] [--scripts-dir ABSOLUTE_DIR] [--dry-run]
# --scripts-dir also allows isolated tests without a real user's data folder.
set -eu

fail() { printf 'error: %s\n' "$*" >&2; exit 1; }
SCRIPT_NAMES='compress-settings
compress-maximum
compress-scanned-grayscale
compress-scanned-g4
compress-target-5mb'
OWNER='com.cosct.pdfcompressor.nautilus.v1'
MARKER='.pdf-compressor-scripts'
SCRIPT_DIR=$(CDPATH= cd -P -- "$(dirname -- "$0")" && pwd)
UNINSTALL=0 DRY_RUN=0 SCRIPTS_DIR=''
while [ "$#" -gt 0 ]; do
  case "$1" in
    --uninstall) UNINSTALL=1; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    --scripts-dir)
      [ "$#" -ge 2 ] || fail '--scripts-dir requires a value'
      SCRIPTS_DIR=$2; shift 2 ;;
    -h|--help)
      printf '%s\n' 'Usage: install.sh [--uninstall] [--scripts-dir ABSOLUTE_DIR] [--dry-run]'
      exit 0 ;;
    *) fail "unknown argument: $1" ;;
  esac
done
if [ -z "$SCRIPTS_DIR" ]; then
  DATA_HOME=${XDG_DATA_HOME:-${HOME:?}/.local/share}
  case "$DATA_HOME" in /*) ;; *) fail 'XDG_DATA_HOME must be absolute' ;; esac
  if command -v nemo >/dev/null 2>&1 && [ ! -d "$DATA_HOME/nautilus" ]; then
    SCRIPTS_DIR="$DATA_HOME/nemo/scripts"
  else
    SCRIPTS_DIR="$DATA_HOME/nautilus/scripts"
  fi
fi
case "$SCRIPTS_DIR" in /*) ;; *) fail '--scripts-dir must be absolute' ;; esac
while [ "${SCRIPTS_DIR%/}" != "$SCRIPTS_DIR" ]; do SCRIPTS_DIR=${SCRIPTS_DIR%/}; done
[ -n "$SCRIPTS_DIR" ] || fail 'the Scripts directory must not be the filesystem root'
case "$SCRIPTS_DIR/" in */../*|*/./*) fail 'use a normalized Scripts directory without dot components' ;; esac
TARGET="$SCRIPTS_DIR/PDF Compressor"

assert_plain_path() {
  path=$1
  while [ -n "$path" ] && [ "$path" != / ]; do
    [ ! -L "$path" ] || fail "refusing a symlink path: $path"
    path=${path%/*}
  done
}
assert_plain_path "$TARGET"
[ ! -e "$TARGET" ] || [ -d "$TARGET" ] || fail "not a directory: $TARGET"
OWNED=0
[ ! -L "$TARGET/$MARKER" ] || fail 'refusing a symlink ownership marker'
if [ -e "$TARGET/$MARKER" ]; then
  [ -f "$TARGET/$MARKER" ] || fail 'invalid ownership marker'
  printf '%s\n' "$OWNER" | cmp -s - "$TARGET/$MARKER" || fail 'the Scripts folder has a different ownership marker'
  OWNED=1
fi
for name in $SCRIPT_NAMES; do
  [ -f "$SCRIPT_DIR/$name.sh" ] || fail "the package is incomplete: $name.sh is missing"
  [ ! -L "$TARGET/$name" ] || fail "refusing a symlink script: $name"
  [ ! -e "$TARGET/$name" ] || [ -f "$TARGET/$name" ] || fail "refusing a non-file script path: $name"
  if [ "$UNINSTALL" -eq 0 ] && [ "$OWNED" -eq 0 ] && [ -e "$TARGET/$name" ]; then
    # Safely adopt byte-identical legacy scripts, never unrelated/user scripts.
    cmp -s "$SCRIPT_DIR/$name.sh" "$TARGET/$name" || fail "refusing to overwrite an unowned script: $name"
  fi
done
if [ "$DRY_RUN" -eq 1 ]; then
  printf '%s\n' "Dry run: scripts directory $TARGET (uninstall=$UNINSTALL)"
  exit 0
fi
if [ "$UNINSTALL" -eq 1 ]; then
  for name in $SCRIPT_NAMES; do
    if [ -f "$TARGET/$name" ]; then
      if [ "$OWNED" -eq 1 ] || cmp -s "$SCRIPT_DIR/$name.sh" "$TARGET/$name"; then
        rm -f -- "$TARGET/$name"
      else
        printf 'Preserved an unowned/modified script: %s\n' "$TARGET/$name"
      fi
    fi
  done
  [ "$OWNED" -eq 0 ] || rm -f -- "$TARGET/$MARKER"
  # Preserve all unknown files and parent directories; never rm -rf a menu.
  if [ -d "$TARGET" ]; then rmdir -- "$TARGET" 2>/dev/null || :; fi
  printf 'Removed owned PDF Compressor scripts from: %s\n' "$TARGET"
  exit 0
fi
mkdir -p -- "$TARGET"
assert_plain_path "$TARGET"
for name in $SCRIPT_NAMES; do
  install -m 755 "$SCRIPT_DIR/$name.sh" "$TARGET/$name"
done
printf '%s\n' "$OWNER" >"$TARGET/$MARKER"
printf 'Installed PDF Compressor scripts to: %s\n' "$TARGET"
printf '%s\n' "Restart Nautilus (nautilus -q) or Nemo to see 'Scripts > PDF Compressor'."
