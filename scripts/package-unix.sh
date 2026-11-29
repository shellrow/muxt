#!/usr/bin/env bash
# Shared implementation for the native macOS and Linux entry points.
set -euo pipefail

platform=${1:?Use package-macos.sh or package-linux.sh}
shift
action=build
target=
formats=
signed_dmg=false
rpm=false

usage() {
    cat <<HELP
Usage: package-$platform.sh [--inspect | --check] [--target TARGET] [--formats LIST] [--signed-dmg]

  --inspect       Resolve configuration only.
  --check         Diagnose prerequisites only.
  --target TARGET Select a native Rust target (macOS also supports universal-apple-darwin).
  --formats LIST  Comma-separated formats: macOS app,dmg; Linux deb,appimage,rpm.
  --signed-dmg    macOS: build an Apple Silicon DMG, sign it and submit it for notarization.
                  Set MUXT_MACOS_IDENTITY and MUXT_NOTARY_PROFILE first.
  -h, --help      Show this help.

The default build produces unsigned packages. Run on the matching operating system.
HELP
}

fail() { echo "Error: $*" >&2; exit 2; }
while (($#)); do
    case "$1" in
        --inspect|--check)
            [[ "$action" == build ]] || fail 'Choose only one mode.'
            if [[ "$1" == --inspect ]]; then action=inspect; else action=doctor; fi
            shift ;;
        --signed-dmg) signed_dmg=true; shift ;;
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
        [[ -z "$formats" || "$formats" =~ ^(app|dmg)(,(app|dmg))*$ ]] || fail 'Use app and/or dmg formats.'
        if "$signed_dmg"; then
            target=${target:-aarch64-apple-darwin}
            formats=${formats:-dmg}
            [[ "$target" == aarch64-apple-darwin && "$formats" == dmg ]] || fail '--signed-dmg requires aarch64-apple-darwin and dmg.'
            : "${MUXT_MACOS_IDENTITY:?Set the Developer ID Application certificate name or SHA-1 fingerprint.}"
            : "${MUXT_NOTARY_PROFILE:?Set the notarytool Keychain profile name.}"
        fi ;;
    linux)
        [[ "$(uname -s)" == Linux ]] || fail 'Linux packaging requires Linux.'
        [[ "$signed_dmg" == false ]] || fail '--signed-dmg requires macOS.'
        [[ -z "$target" || "$target" == *-unknown-linux-gnu ]] || fail 'Use a native Linux GNU target.'
        [[ -z "$formats" || "$formats" =~ ^(deb|appimage|rpm)(,(deb|appimage|rpm))*$ ]] || fail 'Use deb, appimage and/or rpm.'
        if [[ ",$formats," == *,rpm,* ]]; then
            rpm=true
            target=${target:-x86_64-unknown-linux-gnu}
            [[ "$(uname -m)" == x86_64 && "$target" == x86_64-unknown-linux-gnu ]] || fail 'RPM packaging requires native x86_64 GNU/Linux.'
            echo 'RPM uses the deb payload from this build and packaging/muxt.spec.' >&2
            if [[ "$action" != inspect ]]; then
                for tool in dpkg-deb rpmbuild rpm jq; do
                    command -v "$tool" >/dev/null || fail "RPM packaging requires $tool."
                done
            fi
            # cargo-guic builds the payload once, including for RPM-only requests.
            if [[ ",$formats," == *,appimage,* ]]; then formats=deb,appimage; else formats=deb; fi
        fi ;;
    *) fail 'Unsupported platform.' ;;
esac

repository_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd -- "$repository_root"
command -v cargo >/dev/null || fail 'Install Rust and Cargo first.'
cargo guic --version >&2

config="$repository_root/app/muxt/Guic.toml"
if "$signed_dmg"; then
    # Keep relative asset paths anchored at Guic.toml; leave the shared config untouched.
    local_config=$(mktemp "$repository_root/app/muxt/.guic-signing.XXXXXXXX")
    trap 'rm -f -- "$local_config"' EXIT
    cp "$config" "$local_config"
    python3 - >>"$local_config" <<'PY'
import json
import os

print('\n[platform.macos.signing]')
print('code-signing = "required"')
print('notarization = "required"')
for key, variable in [('macos-identity', 'MUXT_MACOS_IDENTITY'),
                      ('macos-keychain-profile', 'MUXT_NOTARY_PROFILE')]:
    print(f'{key} = {json.dumps(os.environ[variable], ensure_ascii=False)}')
PY
    config=$local_config
fi

selectors=(--config "$config")
if [[ -n "$target" ]]; then selectors+=(--target "$target"); fi
if [[ -n "$formats" ]]; then selectors+=(--formats "$formats"); fi
if [[ "$action" != build ]]; then
    cargo guic "$action" "${selectors[@]}"
    exit
fi

cargo guic doctor "${selectors[@]}"
if "$signed_dmg"; then
    cargo guic build "${selectors[@]}" --execute-signing
elif "$rpm"; then
    report=$(cargo guic build "${selectors[@]}")
    printf '%s\n' "$report"
    deb=$(jq -er 'select(.complete == true) | [.outputs[] | select(.format == "deb") | .path] | select(length == 1) | first' <<<"$report")
    bash scripts/package-rpm.sh "$deb"
else
    exec cargo guic build "${selectors[@]}"
fi
