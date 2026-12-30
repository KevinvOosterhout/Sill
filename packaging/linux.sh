#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -m) == x86_64 && $(dpkg --print-architecture) == amd64 ]]
cargo build --release --locked --target-dir target
mkdir -p dist
stage=$(mktemp -d "$PWD/target/deb.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
deb_version=${version/-alpha./~alpha.}
root="$stage/package"
docs="$root/usr/share/doc/sill"
install -Dm755 target/release/sill "$root/usr/bin/sill"
install -Dm644 assets/Sill.icon/Assets/sill-icon.png "$root/usr/share/icons/hicolor/1024x1024/apps/sill.png"
install -Dm644 LICENSE "$docs/LICENSE"
python3 packaging/notices.py "$docs/NOTICES.txt"
cat "$docs/LICENSE" "$docs/NOTICES.txt" > "$docs/copyright"
mkdir -p "$root/usr/share/applications" "$root/DEBIAN" "$stage/debian"
cat > "$root/usr/share/applications/sill.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Sill
Comment=Edit local code projects
Exec=/usr/bin/sill
Icon=sill
Terminal=false
Categories=Development;IDE;
DESKTOP
# Include both the ELF dependencies and the display libraries loaded at runtime.
touch "$stage/debian/control"
deps=$(cd "$stage" && dpkg-shlibdeps -O -e"$root/usr/bin/sill")
[[ $deps == shlibs:Depends=* ]]
cat > "$root/DEBIAN/control" <<CONTROL
Package: sill
Version: $deb_version
Architecture: amd64
Section: editors
Priority: optional
Maintainer: The Sill Contributors <1365476+KevinvOosterhout@users.noreply.github.com>
Homepage: https://github.com/KevinvOosterhout/Sill
Depends: ${deps#shlibs:Depends=}, libgl1, libegl1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libx11-6, libxcursor1, libxi6, libxrandr2
Description: Desktop code editor with independent project windows
 Edit, search, and recover local project files in Sill.
CONTROL
out="dist/sill_${deb_version}_amd64.deb"
dpkg-deb --build --root-owner-group "$root" "$out"
dpkg-deb --info "$out"
