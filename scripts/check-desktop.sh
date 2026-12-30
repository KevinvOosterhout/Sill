#!/bin/bash
set -euo pipefail
export RUST_TEST_THREADS=${RUST_TEST_THREADS:-4}
rustup component add rustfmt clippy
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
