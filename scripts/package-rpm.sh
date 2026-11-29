#!/usr/bin/env bash
# Called by package-linux.sh with the deb artifact from the current build.
set -euo pipefail

deb=${1:?Expected the path to the freshly built muxt deb}
[[ "$(dpkg-deb -f "$deb" Package)" == muxt && "$(dpkg-deb -f "$deb" Architecture)" == amd64 ]] || {
    echo 'Expected an amd64 muxt Debian package.' >&2
    exit 1
}
version=$(dpkg-deb -f "$deb" Version)
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Unsupported RPM release version: $version" >&2; exit 1; }

repository_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/SOURCES"
cp -- "$deb" "$work/SOURCES/muxt.deb"
cp -- "$repository_root/LICENSE" "$work/SOURCES/LICENSE"
rpmbuild -bb --target x86_64 --define "_topdir $work" --define "muxt_version $version" \
    "$repository_root/packaging/muxt.spec"
packages=("$work"/RPMS/x86_64/muxt-*.rpm)
[[ ${#packages[@]} == 1 && -f "${packages[0]}" ]] || { echo 'Expected one binary RPM.' >&2; exit 1; }
rpm -qp --queryformat '%{NAME} %{VERSION}-%{RELEASE} %{ARCH}\n' "${packages[0]}"
destination="$(dirname -- "$deb")/$(basename -- "${packages[0]}")"
mv -- "${packages[0]}" "$destination"
printf 'RPM: %s\n' "$destination"
