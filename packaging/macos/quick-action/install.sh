#!/usr/bin/env bash
# Per-user Finder Quick Action; no app/config installation or recursive cleanup.
# Usage: ./install.sh [CLI_PATH] [--uninstall] [--services-dir ABSOLUTE_DIR] [--dry-run]
# Default CLI remains inside PDF Compressor.app/Contents/Resources/binaries.
# --services-dir permits isolated tests, never a real user's Services folder.
set -euo pipefail

fail() { printf 'error: %s\n' "$*" >&2; exit 1; }
WORKFLOW_NAME='Compress with PDF Compressor'
IDENTIFIER='com.cosct.pdfcompressor.quick-action'
HERE=$(CDPATH= cd -P -- "$(dirname -- "$0")" && pwd)
HOME_DIR=${HOME:?}
while [[ "${HOME_DIR%/}" != "$HOME_DIR" ]]; do HOME_DIR=${HOME_DIR%/}; done
SERVICES_DIR="${HOME_DIR}/Library/Services"
CLI_PATH='/Applications/PDF Compressor.app/Contents/Resources/binaries/pdf-compressor-cli'
CLI_SET=0 UNINSTALL=0 DRY_RUN=0 STAGE=''
while (( $# > 0 )); do
  case "$1" in
    --uninstall) UNINSTALL=1; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    --services-dir)
      (( $# >= 2 )) || fail '--services-dir requires a value'
      SERVICES_DIR=$2; shift 2 ;;
    -h|--help)
      printf '%s\n' 'Usage: install.sh [CLI_PATH] [--uninstall] [--services-dir ABSOLUTE_DIR] [--dry-run]'
      exit 0 ;;
    --)
      shift
      (( $# == 1 && CLI_SET == 0 )) || fail 'pass only one CLI path after --'
      CLI_PATH=$1; CLI_SET=1; shift ;;
    -*) fail "unknown argument: $1" ;;
    *)
      (( CLI_SET == 0 )) || fail 'pass only one CLI path'
      CLI_PATH=$1; CLI_SET=1; shift ;;
  esac
done
case "$SERVICES_DIR" in /*) ;; *) fail '--services-dir must be absolute' ;; esac
while [[ "${SERVICES_DIR%/}" != "$SERVICES_DIR" ]]; do SERVICES_DIR=${SERVICES_DIR%/}; done
[[ -n "$SERVICES_DIR" ]] || fail 'the Services directory must not be the filesystem root'
case "$SERVICES_DIR/" in */../*|*/./*) fail 'use a normalized Services directory without dot components' ;; esac
case "$CLI_PATH" in /*) ;; *) CLI_PATH="$PWD/$CLI_PATH" ;; esac
TARGET="$SERVICES_DIR/$WORKFLOW_NAME.workflow"

is_macos_system_alias() {
  local path=$1 target=''
  case "$path" in
    /tmp|/var|/etc)
      target=$(readlink "$path" 2>/dev/null || :)
      [[ "$target" == "private${path}" || "$target" == "/private${path}" ]]
      return ;;
  esac
  return 1
}
assert_plain_path() {
  local path=$1
  while [[ -n "$path" && "$path" != / ]]; do
    if [[ -L "$path" ]] && ! is_macos_system_alias "$path"; then
      fail "refusing a symlink path: $path"
    fi
    path=${path%/*}
  done
}
for path in "$TARGET" "$TARGET/Contents" "$TARGET/Contents/Info.plist" "$TARGET/Contents/document.wflow" "$TARGET/Contents/document.wfdesc"; do
  assert_plain_path "$path"
done
[[ ! -e "$TARGET" || -d "$TARGET" ]] || fail 'the workflow path is an existing file'
if (( UNINSTALL == 1 )) && [[ ! -e "$TARGET" ]]; then
  printf '%s\n' 'No PDF Compressor Quick Action is installed at the selected path.'
  exit 0
fi
PLUTIL=$(command -v plutil) || fail 'macOS plutil is required to edit/validate the workflow'

plist_string() { "$PLUTIL" -extract "$2" raw -o - "$1" 2>/dev/null; }
assert_owned_workflow() {
  local owner='' name='' action='' menu='' message='' source='' header='' body='' expected=''
  [[ -f "$TARGET/Contents/Info.plist" ]] || fail 'refusing an incomplete/unowned existing workflow'
  [[ -f "$TARGET/Contents/document.wflow" || -f "$TARGET/Contents/document.wfdesc" ]] || fail 'refusing an incomplete/unowned existing workflow'
  owner=$(plist_string "$TARGET/Contents/Info.plist" CFBundleIdentifier) || :
  if [[ "$owner" == "$IDENTIFIER" ]]; then return; fi
  [[ -z "$owner" ]] || fail 'the existing workflow has a different bundle identifier'
  # Strictly recognize the original unmarked legacy template; do not replace a
  # custom workflow just because its directory has our service's name.
  [[ -f "$TARGET/Contents/document.wfdesc" ]] || fail 'refusing to replace an unowned workflow'
  name=$(plist_string "$TARGET/Contents/document.wfdesc" AMName) || :
  action=$(plist_string "$TARGET/Contents/document.wfdesc" AMActions.0.Action) || :
  menu=$(plist_string "$TARGET/Contents/Info.plist" NSServices.0.NSMenuItem.default) || :
  message=$(plist_string "$TARGET/Contents/Info.plist" NSServices.0.NSMessage) || :
  source=$(plist_string "$TARGET/Contents/document.wfdesc" AMActions.0.AMActionParameters.source) || :
  header=${source%%$'\n'*}
  body=${source#*$'\n'}
  expected=$(printf '%s\n' 'if [ ! -x "$CLI" ]; then' \
    "  osascript -e 'display notification \"pdf-compressor-cli not found\" with title \"PDF Compressor\"'" \
    '  exit 1' 'fi' '"$CLI" quick --no-notify "$@"')
  [[ "$name" == "$WORKFLOW_NAME" && "$menu" == "$WORKFLOW_NAME" &&
     "$action" == 'com.apple.RunShellScript' && "$message" == 'runWorkflowAsService' &&
     "$header" == CLI=\"*\" && "$body" == "$expected" ]] || fail 'refusing to replace an unowned or modified legacy workflow'
}
if [[ -e "$TARGET" ]]; then assert_owned_workflow; fi
if (( DRY_RUN == 1 )); then
  printf 'Dry run: %s (uninstall=%s), CLI=%s\n' "$TARGET" "$UNINSTALL" "$CLI_PATH"
  exit 0
fi
refresh_services() {
  # Isolated/custom destinations never touch the real services registry.
  if [[ "$SERVICES_DIR" == "${HOME_DIR}/Library/Services" && -x /System/Library/CoreServices/pbs ]]; then
    /System/Library/CoreServices/pbs -update >/dev/null 2>&1 || :
  fi
}
if (( UNINSTALL == 1 )); then
  rm -f -- "$TARGET/Contents/document.wflow" "$TARGET/Contents/document.wfdesc" "$TARGET/Contents/Info.plist"
  rmdir -- "$TARGET/Contents" 2>/dev/null || :
  rmdir -- "$TARGET" 2>/dev/null || :
  refresh_services
  printf 'Removed owned Quick Action files from: %s\n' "$TARGET"
  exit 0
fi
if [[ ! -x "$CLI_PATH" ]]; then
  printf 'warning: CLI not found at %s; install the app or rerun with its CLI path.\n' "$CLI_PATH" >&2
fi
for file in Info.plist document.wflow; do
  [[ -f "$HERE/$WORKFLOW_NAME.workflow/Contents/$file" ]] || fail "the package is incomplete: $file is missing"
done
mkdir -p -- "$SERVICES_DIR"
assert_plain_path "$SERVICES_DIR"
STAGE=$(mktemp -d "$SERVICES_DIR/.pdf-compressor-workflow.XXXXXX")
cleanup() {
  if [[ -n "$STAGE" ]]; then
    rm -f -- "$STAGE/Contents/Info.plist" "$STAGE/Contents/document.wflow"
    rmdir -- "$STAGE/Contents" 2>/dev/null || :
    rmdir -- "$STAGE" 2>/dev/null || :
  fi
}
trap cleanup EXIT
mkdir -- "$STAGE/Contents"
for file in Info.plist document.wflow; do
  install -m644 "$HERE/$WORKFLOW_NAME.workflow/Contents/$file" "$STAGE/Contents/$file"
done

# Bash %q serializes one literal path for the workflow's /bin/bash, including
# quotes, $, backticks, newlines and Unicode. plutil then handles XML escaping;
# no sed replacement, eval, or interpolation into an XML document is involved.
# Finder passes absolute paths to the workflow; pdf-compressor-cli quick does
# not implement a POSIX `--` end-of-options marker, so invoke it directly.
printf -v assignment 'CLI=%q' "$CLI_PATH"
shell_source=$(printf '%s\n' "$assignment" 'if [ ! -x "$CLI" ]; then' \
  "  osascript -e 'display notification \"pdf-compressor-cli not found\" with title \"PDF Compressor\"'" \
  '  exit 1' 'fi' '"$CLI" quick --no-notify "$@"')
"$PLUTIL" -replace actions.0.action.ActionParameters.COMMAND_STRING -string "$shell_source" "$STAGE/Contents/document.wflow"
"$PLUTIL" -lint "$STAGE/Contents/Info.plist" "$STAGE/Contents/document.wflow" >/dev/null
mkdir -p -- "$TARGET/Contents"
assert_plain_path "$TARGET/Contents"
for file in Info.plist document.wflow; do
  install -m644 "$STAGE/Contents/$file" "$TARGET/Contents/$file"
done
# Remove obsolete pre-fix legacy descriptor when upgrading an owned install.
rm -f -- "$TARGET/Contents/document.wfdesc"
refresh_services
printf 'Installed: %s\n' "$TARGET"
printf 'Finder right-click -> Quick Actions -> %s\n' "$WORKFLOW_NAME"
printf '%s\n' '(Enable it in System Settings -> Keyboard -> Keyboard Shortcuts -> Services if hidden.)'
