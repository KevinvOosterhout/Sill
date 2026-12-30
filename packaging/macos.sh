#!/bin/bash
# Build the disk image in a clean staging area. Never package a developer's existing app.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -m) == arm64 && $(uname -s) == Darwin ]]
mkdir -p target dist
stage=$(mktemp -d "$PWD/target/dmg.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
mkdir "$stage/image"
app="$stage/image/Sill.app"
SILL_BUNDLE_PATH="$app" scripts/bundle-macos.sh
lipo "$app/Contents/MacOS/sill" -verify_arch arm64
cp LICENSE "$app/Contents/Resources/"
python3 packaging/notices.py "$app/Contents/Resources/NOTICES.txt"
ln -s /Applications "$stage/image/Applications"
identity=${MAC_SIGN_IDENTITY:-}
if [[ -n "$identity" ]]; then
    : "${MAC_NOTARY_PROFILE:?Set the notarytool keychain profile}"
    codesign --force --options runtime --timestamp --sign "$identity" "$app"
    kind=developer-id
else
    codesign --force --sign - "$app"
    kind=ad-hoc
fi
codesign --verify --deep --strict "$app"
image="$stage/Sill-$version-macos-arm64-$kind.dmg"
hdiutil create -quiet -volname Sill -srcfolder "$stage/image" -format UDZO "$image"
if [[ -n "$identity" ]]; then
    codesign --timestamp --sign "$identity" "$image"
    xcrun notarytool submit "$image" --keychain-profile "$MAC_NOTARY_PROFILE" --wait
    xcrun stapler staple "$image"
    xcrun stapler validate "$image"
fi
hdiutil verify "$image"
mv "$image" dist/
