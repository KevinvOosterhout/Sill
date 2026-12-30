# Sill benchmarks

[Back to Sill](../README.md) · [Testing](testing.md) · [Regression checks](#performance-regression-checks) · [Large files](#large-file-editing) · [macOS renderers](#compare-macos-renderers)

Run these commands from the repository root. The recorded timings depend on the machine, build profile and workload. The regression checks list their pass limits separately.

## Editing, indexing and search

For the editor benchmark, run `cargo test --locked measure_rust_edit -- --ignored --nocapture`. In a debug build on a generated Rust file of 15,001 lines, editing the last line took a median 116.6 ms for fresh structure analysis and highlighting and 16.1 ms with cached tokens across seven edits. The benchmark excludes layout and drawing. Rust buffers from 4 KiB to 1 MiB reuse tokens before and after the edit, up to 131,072 tokens per buffer. Reuse resumes only at a newline that both versions tokenize outside a string or block comment.

Run `cargo test --locked measure_incremental_index -- --ignored --nocapture` for the incremental index benchmark. In a debug test on a generated workspace of 2,000 Rust files across 400 subdirectories (about 4.1 MB), the initial build and cache write took 27.6 ms. The median of five reloads was 4.7 ms with all 401 listings reused. A symbol query across those files took 199.7 ms initially, a median of 11.9 ms for five repeats, and 32.7 ms after reopening the index with a saved symbol cache. These timings exclude UI rendering and debounce.

For the inspection view, `cargo test --locked reuses_filtered_findings -- --nocapture` filtered and grouped 2,000 generated findings in 3.75 ms in the debug profile. One hundred unchanged lookups took 13 µs total, excluding rendering.

On an Apple Silicon Mac with a generated workspace of 2,000 files in 40 directories (4.05 MB across Rust, Python, TypeScript, Vue, and JSON), the median fresh filename index took 5.57 ms over seven scans. With a cached index, eleven queries took a median 9.50 ms for Files results and 9.54 ms for All's first filename results. All completed in 90.21 ms with 40 file matches and 250 capped symbol matches. Measurements used the debug test profile and exclude debounce, result delivery, and rendering. Text search in All was disabled.

On the same host class, batched selection geometry took 5.71 ms for 1,000 secondary selections in a generated 5,000-line Rust-like document in the debug test profile. Per-caret projection took 139.40 ms for the same rectangles.

## Large-file editing

Run `cargo test --release --locked editing_matrix -- --ignored --nocapture` to exercise the editor widget and CPU tessellation at 1130 × 750. The test generates distinct numbered lines, warms up for four frames, types 11 characters at the start of the buffer and sends 11 scroll events. These are median frame times in milliseconds on an Apple M2 Max, **before → after** this round of changes. File I/O, native windows and GPU presentation are excluded.

| File | Typing at 2,000 lines | Typing at 20,000 lines | Typing at 50,000 lines | Scrolling at 50,000 lines |
|---|---:|---:|---:|---:|
| Rust | 1.03 → 0.47 | 32.21 → 2.70 | 76.07 → 6.26 | 0.54 → 0.30 |
| TypeScript | 2.42 → 0.21 | 28.83 → 1.55 | 75.04 → 4.03 | 0.73 → 0.29 |
| Python | 3.43 → 0.27 | 38.20 → 1.38 | 94.15 → 3.54 | 0.60 → 0.28 |
| Vue | 3.95 → 0.23 | 45.85 → 1.73 | 113.38 → 4.64 | 0.72 → 0.31 |

These measurements cover ordinary identifier typing. Sill updates token colors and shifts existing line, fold and bracket offsets when it can preserve lexical context. Edits to delimiters, indentation or ambiguous syntax may still require full analysis. Undo history keeps one checkpoint and reversible changes shared between split panes.

For unwrapped files of at least 32 KiB, Sill builds visible text meshes with 1,024 points of extra content on either side. Eligible offscreen ASCII blocks use fixed-width geometry for cursor movement and scrolling. Blocks with non-ASCII text or incompatible font metrics use full layout. Soft wrapping and active accessibility trees also retain full layout.

## Compare macOS renderers

Run `python3 scripts/benchmark-renderers.py` from a macOS desktop session. The script runs six temporary projects with fresh preferences and generated files, checks the active backend and reports medians of three runs per renderer. Windows request background launch and receive simulated focus and input. Keep them on one display.

The workload opens 12 tabs in a restricted project containing 100 Rust files of 2,000 lines each. After 45 warm-up frames, Sill inserts one character per frame at the start of the active file for 180 frames, then sends one 48-point scroll event per frame for 180 frames. CPU time is process-wide. Root frame intervals include presentation waits. The display can show fewer frames than the application submits. This benchmark does not measure physical input latency, GPU execution time or battery use.

Earlier Metal profiles with macOS `sample` found egui text layout in 73% of main-thread samples during typing and 81% during scrolling. After adding per-pane layout caching, 92% of scrolling samples were waiting for a Metal drawable. These waits can occur while the CPU is idle.

The baseline below already includes that layout cache. Both release builds used the same isolated benchmark harness on the M2 Max at 1130 × 750 and 1× scale. Each cell shows **before → after**.

| Workload | Renderer | CPU ms/frame | Median interval (ms) | 95th percentile (ms) | Peak RSS (MiB) |
|---|---|---:|---:|---:|---:|
| Typing | Metal | 5.26 → 5.15 | 16.66 → 16.67 | 17.30 → 17.72 | 180.53 → 131.25 |
| Typing | OpenGL | 3.49 → 2.74 | 7.42 → 6.93 | 15.06 → 15.20 | 181.44 → 132.83 |
| Scrolling | Metal | 4.63 → 4.29 | 16.59 → 16.66 | 18.22 → 17.65 | 180.78 → 133.53 |
| Scrolling | OpenGL | 2.17 → 2.26 | 6.08 → 7.67 | 16.63 → 15.46 | 181.86 → 135.00 |

Use `--second-window` to keep a second project open, `--idle` to sample eight seconds without typing or scrolling, or both. In a single eight-second sample per configuration on Metal, one project went from 62 to 18 root frames and 3.89% to 1.22% of one CPU core. Two projects went from 480 to 19 frames and 35.43% to 1.72%. Separate tab and file tree scroll states prevent windows from repeatedly changing each other's scrollbar visibility. Inactive projects can reuse their last presentation for up to 125 ms during another window's updates. Input, close events, pending saves and explicit immediate repaints bypass that delay.

Use `--latency 1` or `--latency 2` to compare Metal frame queue depths. Sill skips redundant presentation of the hidden launcher when there are no texture updates or screenshots to process. The default queue depth remains unchanged. A one-frame queue showed no consistent interval improvement in local trials.

## Performance regression checks

Run `scripts/check-performance.sh` on an idle machine. It runs six serial checks on macOS and Linux. The busy-project check requires `python3` on PATH and temporary space for 100,000 files. Run it alone with `cargo test --locked measure_busy_project -- --ignored --nocapture --test-threads=1`.

The fixture restores 50 tabs with 2,000 lines each across Rust and Python files. Startup covers project opening, session restoration and the first headless editor frame. After two terminals and two local language-server fixtures start, a fresh background index scan starts with each interaction test. The table reports the slowest of the three scans. The fixtures handle protocol traffic and publish empty diagnostics. Each interaction samples 50 frames including UI layout and tessellation, excluding GPU presentation.

| Workload | macOS debug run | Regression limit |
| --- | ---: | ---: |
| Project startup | 68.3 ms | 2 s |
| Index 100,000 files | 154.3 ms | 5 s |
| Typing, p95 | 5.80 ms | 40 ms |
| Scrolling, p95 | 3.27 ms | 25 ms |
| Tab switch, p95 | 41.38 ms | 125 ms |

## File operations and workspace rendering

On a macOS debug build, a 1,500,000-byte Rust fixture with 30,000 lines took 1.67 ms to index line boundaries and 747 ms for full structure analysis. The headless workspace benchmark with 100 Rust files and 12 open tabs averaged 2.36–2.58 ms per frame across four batches of 100 frames. Run `cargo test --locked native_event_refreshes_project_index -- --ignored` where native filesystem events are available.

Run `cargo test --locked background_open_timing -- --ignored --nocapture` to compare synchronous file loading with background submission and completion. In a macOS debug build, 11 local Rust files of 1,485,000 bytes each took a median 9.71 ms to load synchronously. Submitting an open took 0.027 ms on the calling thread, with completion after 10.03 ms. This measures warm filesystem reads and decoding, excluding layout and rendering.

Run `cargo test --locked measure_background_save_all -- --ignored --nocapture` to measure Save All. In a macOS debug build, seven batches of 32 Rust files with 2,400 lines each took a median 159 ms synchronously. Submitting a background batch took 0.43 ms on the calling thread and completion took 160 ms overall. These timings exclude rendering, formatting and Local History.

## Git log pagination

Run `cargo test --locked history_loads_older_commits_and_caps_the_graph -- --nocapture` to check Git Log pagination. In a debug test on Apple Silicon with a 1,005-commit linear fixture, the Git queries and graph layout took about 61 ms for 200 rows and 69 ms for 1,000 rows.
