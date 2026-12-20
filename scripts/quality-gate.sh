#!/usr/bin/env bash
# Local native quality gate. Cross-platform installers, MSRV, fuzz and
# advisory audits remain separate CI gates; visual captures run separately.
set -euo pipefail

cd "$(dirname "$0")/.."
log() { printf '\n\033[1;36m==> %s\033[0m\n' "$1"; }

if ! command -v pdftoppm >/dev/null 2>&1; then
  printf 'poppler (pdftoppm) is required for the complete fidelity gate.\n' >&2
  exit 1
fi

log "Version consistency and repository script tests"
node --test scripts/sync-version.test.mjs
python3 -I scripts/test_native_tools.py
node scripts/sync-version.mjs --check

log "Workspace format"
cargo fmt --all -- --check

log "Workspace clippy (-D warnings)"
cargo clippy --locked --workspace --all-targets -- -D warnings

log "Workspace regressions (core, CLI, FFI, GPUI, release tooling)"
cargo test --locked --workspace

log "Engine codec features"
cargo clippy --locked -p pdf-core --all-targets --features jpx,cmyk-cms -- -D warnings
cargo test --locked -p pdf-core --features jpx,cmyk-cms

log "GPUI codec features"
cargo clippy --locked -p pdf-compressor-gui --all-targets --features jpx,cmyk-cms -- -D warnings
cargo test --locked -p pdf-compressor-gui --features jpx,cmyk-cms

log "Patch whitespace"
git diff --check

log "Native quality gate passed"
