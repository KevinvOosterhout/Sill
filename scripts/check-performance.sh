#!/bin/sh
# Use one worker so workloads do not compete with other benchmarks.
# On macOS and Linux, measure_busy_project uses two PTYs and local Python fixtures.
# It creates 100,000 temporary files and removes them when the test completes.
set -eu
cargo test --locked -- --ignored --nocapture --test-threads=1 measure_ workspace_frame_timing
