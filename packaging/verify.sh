#!/bin/bash
# Check the final, signed bytes, and fail if packages are missing or duplicated.
set -euo pipefail
cd "$(dirname "$0")/../dist"
version=$1
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-alpha\.[1-9][0-9]{0,2})?$ ]]
shopt -s nullglob
mac=(Sill-"$version"-macos-arm64-*.dmg)
win=(Sill-"$version"-windows-x64-*.msi)
[[ ${#mac[@]} == 1 && ${#win[@]} == 1 ]] || { echo "Expected one DMG and one MSI." >&2; exit 1; }
linux="sill_${version/-alpha./~alpha.}_amd64.deb"
source="Sill-$version-source.tar.gz"
files=(*)
[[ ${#files[@]} == 4 ]] || { echo "Expected exactly four release files before hashing." >&2; exit 1; }
[[ $(tar -xOf "$source" "Sill-$version-source/REVISION") == "$(git rev-parse HEAD)" ]]
for file in "${mac[0]}" "${win[0]}" "$linux" "$source"; do
    [[ -s "$file" ]] || { echo "Missing $file" >&2; exit 1; }
done
sha256sum "${mac[0]}" "${win[0]}" "$linux" "$source" > SHA256SUMS
sha256sum -c SHA256SUMS
