#!/usr/bin/env bash
# Shared implementation for the native macOS and Linux entry points.
set -euo pipefail

platform=${1:?Use package-macos.sh or package-linux.sh}
shift
action=build
target=
formats=

usage() {
    cat <<EOF
Usage: package-$platform.sh [--inspect | --check] [--target TARGET] [--formats LIST]

Without a mode flag, check prerequisites, then build unsigned native packages.
  --inspect       Resolve configuration only; do not build or package.
  --check         Diagnose prerequisites only; do not build or package.
  --target TARGET Select a native Rust target (macOS also supports universal-apple-darwin).
  --formats LIST  Comma-separated formats: macOS app,dmg; Linux deb,appimage.
  -h, --help      Show this help.

Run on the matching operating system. Cargo.lock remains locked.
Signing, notarization, installation and publication are separate manual steps.
EOF
}

fail() { echo "Error: $*" >&2; exit 2; }
while (($#)); do
    case "$1" in
        --inspect|--check)
            [[ "$action" == build ]] || fail 'Choose only one mode.'
            if [[ "$1" == --inspect ]]; then action=inspect; else action=doctor; fi
            shift ;;
        --target|--formats)
            [[ $# -ge 2 && -n "$2" && "$2" != -* ]] || fail "$1 requires a value."
            if [[ "$1" == --target ]]; then target=$2; else formats=$2; fi
            shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) fail "Unknown option: $1" ;;
    esac
done

case "$platform" in
    macos)
        [[ "$(uname -s)" == Darwin ]] || fail 'macOS packaging requires macOS.'
        [[ -z "$target" || "$target" == aarch64-apple-darwin || "$target" == x86_64-apple-darwin || "$target" == universal-apple-darwin ]] || fail 'Unsupported macOS target.'
        [[ -z "$formats" || "$formats" =~ ^(app|dmg)(,(app|dmg))*$ ]] || fail 'Use app and/or dmg formats.' ;;
    linux)
        [[ "$(uname -s)" == Linux ]] || fail 'Linux packaging requires Linux.'
        [[ -z "$target" || "$target" == *-unknown-linux-gnu ]] || fail 'Use a native Linux GNU target.'
        [[ -z "$formats" || "$formats" =~ ^(deb|appimage)(,(deb|appimage))*$ ]] || fail 'Use deb and/or appimage formats.' ;;
    *) fail 'Unsupported platform.' ;;
esac

repository_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd -- "$repository_root"
command -v cargo >/dev/null || fail 'Install Rust and Cargo first.'
cargo guic --version >&2
selectors=(--config "$repository_root/app/muxt/Guic.toml")
if [[ -n "$target" ]]; then selectors+=(--target "$target"); fi
if [[ -n "$formats" ]]; then selectors+=(--formats "$formats"); fi

if [[ "$action" == build ]]; then
    cargo guic doctor "${selectors[@]}"
fi
exec cargo guic "$action" "${selectors[@]}"
