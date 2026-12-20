#!/usr/bin/env bash
# Build an Arch zst from already-built native GPUI/CLI executables; no compile,
# dependency installation, frontend toolchain, or per-user integration install.
#
# Default binaries: <cargo target_directory>/[<target>/]release/pdf-compressor
#                  <cargo target_directory>/[<target>/]release/pdf-compressor-cli
# Default output:   <cargo target_directory>/release/bundle/archlinux/
# xtask may supply all three paths explicitly (also works without Cargo):
#   bash scripts/build-arch-bundle.sh --gui <stage/main> --cli <stage/cli> \
#     --output-dir <dist> --target x86_64-unknown-linux-gnu
set -euo pipefail

fail() { printf 'error: %s\n' "$*" >&2; exit 1; }
usage() {
  printf '%s\n' 'Usage: build-arch-bundle.sh [--gui FILE] [--cli FILE] [--output-dir DIR] [--target x86_64-unknown-linux-gnu]'
}
root=$(CDPATH= cd -P -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
gui='' cli='' outdir='' triple=''
while (( $# > 0 )); do
  case "$1" in
    --gui|--cli|--output-dir|--target)
      (( $# >= 2 )) || fail "$1 requires a value"
      case "$1" in
        --gui) gui=$2 ;; --cli) cli=$2 ;; --output-dir) outdir=$2 ;; --target) triple=$2 ;;
      esac
      shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; fail "unknown argument: $1" ;;
  esac
done
[[ -z "$triple" || "$triple" == 'x86_64-unknown-linux-gnu' ]] || fail 'the amd64 Arch asset supports only x86_64-unknown-linux-gnu'
for tool in makepkg python3 readelf tar realpath; do
  command -v "$tool" >/dev/null 2>&1 || fail "$tool is required (run this script in an Arch packaging environment)"
done
(( EUID != 0 )) || fail 'makepkg must run as an unprivileged user; this script never installs system packages'

version=$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["version"])' "$root/package.json")
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail 'the root package version must be a stable x.y.z release for this Arch asset'

# Cargo metadata honors shared/configured target directories. Never silently
# guess ./target when Cargo is present but metadata fails. Explicit staged
# inputs can still be packaged while no dependency resolver/toolchain is
# available; in that case verify the named GUI manifest directly instead.
metadata=''
if command -v cargo >/dev/null 2>&1; then
  if ! metadata=$(cd "$root" && cargo metadata --format-version 1 --no-deps --locked --offline); then
    [[ -n "$gui" && -n "$cli" && -n "$outdir" ]] || fail 'cargo metadata failed; supply --gui, --cli and --output-dir for staged-only packaging'
    printf '%s\n' 'warning: Cargo metadata unavailable; using explicit staged inputs and checking the named GUI manifest' >&2
  fi
fi
if [[ -n "$metadata" ]]; then
  target=$(python3 -I -c '
import json, sys
metadata = json.load(sys.stdin)
gui = [p for p in metadata["packages"] if p["name"] == "pdf-compressor-gui"]
if len(gui) != 1 or gui[0]["version"] != sys.argv[1]:
    raise SystemExit("error: root and GPUI package versions are not synchronized")
print(metadata["target_directory"])
' "$version" <<<"$metadata")
else
  python3 -I -c '
import sys, tomllib
with open(sys.argv[1], "rb") as source:
    package = tomllib.load(source)["package"]
if package["name"] != "pdf-compressor-gui" or package["version"] != sys.argv[2]:
    raise SystemExit("error: root and GPUI package versions are not synchronized")
' "$root/crates/pdf-compressor-gui/Cargo.toml" "$version"
  target=${CARGO_TARGET_DIR:-$root/target}
  [[ "$target" = /* ]] || target="$root/$target"
fi
[[ "$target" = /* ]] || fail 'cargo metadata returned a nonabsolute target directory'
bindir="$target/${triple:+$triple/}release"
gui=${gui:-$bindir/pdf-compressor}
cli=${cli:-$bindir/pdf-compressor-cli}
outdir=${outdir:-$target/release/bundle/archlinux}
for binary in "$gui" "$cli"; do
  [[ -f "$binary" && -x "$binary" ]] || fail "missing native executable: $binary (build the GPUI GUI and CLI first)"
  header=$(LC_ALL=C readelf -h "$binary") || fail "not an ELF executable: $binary"
  grep -F 'Advanced Micro Devices X86-64' <<<"$header" >/dev/null || fail "not an amd64 ELF executable: $binary"
done
gui=$(realpath -e -- "$gui")
cli=$(realpath -e -- "$cli")
mkdir -p -- "$outdir"
outdir=$(realpath -e -- "$outdir")
stage=$(mktemp -d "$outdir/.pdf-compressor-arch.XXXXXX")
trap 'rm -rf -- "${stage:?}"' EXIT
export PDF_COMPRESSOR_ROOT="$root" PDF_COMPRESSOR_GUI="$gui" PDF_COMPRESSOR_CLI="$cli"

# Paths travel as quoted environment data, never as interpolated shell code in
# a generated PKGBUILD. Keep dependencies synchronized with both AUR templates.
read -r -d '' pkgbuild <<'PKGBUILD' || :
pkgname=pdf-compressor
pkgrel=1
pkgdesc='Local-first native GPUI PDF compressor with a shared Rust engine and headless CLI'
arch=('x86_64')
url='https://github.com/cosct/pdf-compressor'
license=('MIT' 'Apache-2.0' 'ISC' 'Zlib' 'BSD' 'custom:IJG')
depends=('glibc' 'gcc-libs' 'libxcb' 'libxkbcommon' 'libxkbcommon-x11' 'wayland' 'fontconfig' 'freetype2' 'vulkan-icd-loader' 'libglvnd' 'hicolor-icon-theme')
optdepends=('libnotify: desktop notifications for the right-click quick-compress mode' 'xdg-desktop-portal: native file dialogs and desktop integration' 'vulkan-driver: GPU rendering with the Vulkan backend' 'ttf-dejavu: fallback fonts')
provides=('pdf-compressor')
conflicts=('pdf-compressor-bin')
options=(!strip !debug)
build() { :; }
package() {
  local root="${PDF_COMPRESSOR_ROOT:?}"
  install -Dm755 "${PDF_COMPRESSOR_GUI:?}" "$pkgdir/usr/bin/pdf-compressor"
  install -Dm755 "${PDF_COMPRESSOR_CLI:?}" "$pkgdir/usr/bin/pdf-compressor-cli"
  install -Dm644 "$root/packaging/icons/128x128@2x.png" "$pkgdir/usr/share/icons/hicolor/256x256/apps/pdf-compressor.png"
  install -Dm644 "$root/packaging/icons/128x128.png" "$pkgdir/usr/share/icons/hicolor/128x128/apps/pdf-compressor.png"
  install -Dm644 "$root/packaging/icons/32x32.png" "$pkgdir/usr/share/icons/hicolor/32x32/apps/pdf-compressor.png"
  install -Dm644 "$root/README.md" "$pkgdir/usr/share/doc/$pkgname/README.md"
  install -Dm644 "$root/README.zh-CN.md" "$pkgdir/usr/share/doc/$pkgname/README.zh-CN.md"
  install -Dm644 "$root/LICENSE" "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
  install -Dm644 "$root/packaging/licenses/LICENSE-APACHE.txt" "$pkgdir/usr/share/licenses/$pkgname/LICENSE-APACHE.txt"
  install -Dm644 "$root/packaging/licenses/LICENSE-LUCIDE.txt" "$pkgdir/usr/share/licenses/$pkgname/LICENSE-LUCIDE.txt"
  install -Dm644 "$root/THIRD-PARTY-NOTICES.md" "$pkgdir/usr/share/licenses/$pkgname/THIRD-PARTY-NOTICES.md"
  install -Dm644 "$root/packaging/pdf-compressor.desktop" "$pkgdir/usr/share/applications/pdf-compressor.desktop"
  install -Dm644 "$root/packaging/servicemenus/pdf-compressor.desktop" "$pkgdir/usr/share/kio/servicemenus/pdf-compressor.desktop"
  install -dm755 "$pkgdir/usr/share/$pkgname/nautilus"
  local script
  for script in "$root"/packaging/nautilus/compress-*.sh "$root/packaging/nautilus/install.sh"; do
    install -m755 "$script" "$pkgdir/usr/share/$pkgname/nautilus/"
  done
}
PKGBUILD
printf 'pkgver=%q\n%s\n' "$version" "$pkgbuild" >"$stage/PKGBUILD"
# Force zst and isolate every makepkg output via environment overrides, not inside PKGBUILD.
(cd "$stage" && PKGEXT='.pkg.tar.zst' PKGDEST="$stage" BUILDDIR="$stage" makepkg -fd --noconfirm)

pkg="$stage/pdf-compressor-$version-1-x86_64.pkg.tar.zst"
[[ -f "$pkg" ]] || fail 'makepkg did not produce the expected non-debug zst'
required=(
  usr/bin/pdf-compressor
  usr/bin/pdf-compressor-cli
  usr/share/icons/hicolor/256x256/apps/pdf-compressor.png
  usr/share/icons/hicolor/128x128/apps/pdf-compressor.png
  usr/share/icons/hicolor/32x32/apps/pdf-compressor.png
  usr/share/doc/pdf-compressor/README.md
  usr/share/doc/pdf-compressor/README.zh-CN.md
  usr/share/licenses/pdf-compressor/LICENSE
  usr/share/licenses/pdf-compressor/LICENSE-APACHE.txt
  usr/share/licenses/pdf-compressor/LICENSE-LUCIDE.txt
  usr/share/licenses/pdf-compressor/THIRD-PARTY-NOTICES.md
  usr/share/applications/pdf-compressor.desktop
  usr/share/kio/servicemenus/pdf-compressor.desktop
  usr/share/pdf-compressor/nautilus/install.sh
  usr/share/pdf-compressor/nautilus/compress-maximum.sh
  usr/share/pdf-compressor/nautilus/compress-scanned-g4.sh
  usr/share/pdf-compressor/nautilus/compress-scanned-grayscale.sh
  usr/share/pdf-compressor/nautilus/compress-settings.sh
  usr/share/pdf-compressor/nautilus/compress-target-5mb.sh
)
# Read the listing fully before grep so pipefail cannot misread an early
# consumer exit/SIGPIPE as a broken zst. Verify BEFORE publishing the asset.
listing=$(tar -tf "$pkg")
for want in "${required[@]}"; do
  grep -Fx -- "$want" <<<"$listing" >/dev/null || fail "packaged zst is missing $want"
done
asset="$outdir/pdf-compressor_${version}_amd64.pkg.tar.zst"
[[ ! -L "$asset" ]] || fail 'refusing to overwrite a symlink at the output asset path'
install -m644 -- "$pkg" "$asset"
printf '==> %s\n' "$asset"
