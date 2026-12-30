#!/bin/bash
# Export a committed revision, including dependency sources for offline builds.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p target dist
dest=$PWD/dist
stage=$(mktemp -d "$PWD/target/source.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
version=$(git show HEAD:Cargo.toml | sed -n 's/^version = "\([^"]*\)"/\1/p' | head -1)
name="Sill-$version-source"
mkdir "$stage/$name"
git archive HEAD | tar -xf - -C "$stage/$name"
git rev-parse HEAD > "$stage/$name/REVISION"
(
    cd "$stage/$name"
    mkdir -p .cargo
    cargo vendor --locked --versioned-dirs vendor-crates > .cargo/config.toml
    CARGO_HOME="$stage/empty-cache" cargo metadata --frozen --format-version 1 > /dev/null
)
COPYFILE_DISABLE=1 tar -czf "$stage/$name.tar.gz" -C "$stage" "$name"
mv "$stage/$name.tar.gz" "$dest/"
