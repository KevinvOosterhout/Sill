# Sill project instructions

Sill is a local Rust desktop editor built with eframe/egui. Design complete developer workflows. Study how users discover an action, invoke it, review the result, and return to their work. Adapt those patterns to Sill’s interface.

## Stability

- Protect user work. Preserve unsaved edits and detect external changes before overwriting files. For multi-file edits and persistent state changes, account for partial failure and make recovery clear.
- Keep project state isolated across windows. Scope task output, language-server responses, search results, and settings to the originating project. Discard stale background results when the project, document, or query changes.
- Treat missing tools, malformed configuration, and failed subprocesses as recoverable. Show what failed and how to retry. Match the lifecycle of background work and child processes to the project or session that owns them.

## Speed

- Keep typing, scrolling, focus changes, and window interaction responsive. Keep blocking filesystem and subprocess work off the UI thread. Bound background scans and output buffers, and cancel or supersede work when its results are obsolete.
- Avoid full rescans, reparsing, and large allocations on every frame or keystroke. Reuse existing incremental updates where possible. Measure performance changes against a representative workspace and record the workload and result.

## Developer experience

- Make common actions discoverable and keyboard-accessible. Reuse established menus, shortcuts, tool windows, and focus behavior. After a search, navigation jump, or task, make it easy to return to the editor.
- Preserve the project’s working directory, toolchain, and configuration across editing, run, test, and debug workflows. When a capability is unavailable, explain what is missing and keep the rest of the workflow usable.
- Reuse existing modules and UI patterns. Keep changes scoped to the requested workflow and update the README when user-visible commands, shortcuts, or setup change.

## Verification

For Rust changes, run the relevant formatting, test, and lint checks.

```sh
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

Exercise changed UI behavior through the normal editor entry points when possible. For language-server or pytest changes, see the README for integration checks that use real tools. Report any relevant checks you could not run.
