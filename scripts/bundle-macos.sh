#!/bin/sh
set -eu

if [ "$(uname -s)" != Darwin ]; then
    echo "Build the macOS app on a Mac." >&2
    exit 1
fi

cd "$(dirname "$0")/.."
cargo build --locked --release --target-dir target "$@"

bundle_path=target/release/Sill.app
mkdir -p "$bundle_path/Contents/MacOS" "$bundle_path/Contents/Resources"
install -m 755 target/release/sill "$bundle_path/Contents/MacOS/sill"
install -m 644 assets/fonts/OFL.txt "$bundle_path/Contents/Resources/JetBrainsMono-OFL.txt"
install -m 644 assets/Sill.icns "$bundle_path/Contents/Resources/Sill.icns"
# Retire the generated catalog in bundles built by the previous script.
if [ -f "$bundle_path/Contents/Resources/Assets.car" ]; then
    mv "$bundle_path/Contents/Resources/Assets.car" target/release/Sill-legacy-Assets.car
fi
cat > "$bundle_path/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleDisplayName</key><string>Sill</string>
    <key>CFBundleExecutable</key><string>sill</string>
    <key>CFBundleIconFile</key><string>Sill.icns</string>
    <key>CFBundleIdentifier</key><string>local.sill.editor</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>Sill</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>CFBundleVersion</key><string>2</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$bundle_path"
codesign --verify --strict "$bundle_path"
# Replacing files inside an existing bundle leaves its directory timestamp stale.
touch "$bundle_path"
printf '%s/%s\n' "$(pwd)" "$bundle_path"
