# Testing Sill

[Contributing](../CONTRIBUTING.md) · [Benchmarks and performance checks](benchmarks.md) · [Integration checks](#integration-checks)

## Verify

Run the checks locally from the project root.

```sh
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

## Integration checks

Choose the checks that cover your changes. Run them from the repository root with the tools listed for each workflow.

### Language servers and formatters

On macOS or Linux, install the Rust, Python, TypeScript, Vue, and VS Code HTML language servers, plus `vue` alongside the Vue server. With those tools on your search path, run `cargo test --locked real_servers_complete_navigate_refactor_and_report_problems -- --ignored` to exercise code intelligence against real servers.

Run `cargo test --locked real_vue_server_resolves_component_usages_and_template_types -- --ignored` to check Vue component navigation and template typing with the Vue and TypeScript servers.

Run `cargo test --locked real_vue_server_opens_nuxt_composable_definitions -- --ignored` with the same servers to check jumps to Nuxt composable source from Vue and TypeScript.

With `vscode-css-language-server` on your search path, run `cargo test --locked real_css_server_completes_properties_reports_problems_and_formats -- --ignored` to verify CSS completion, diagnostics, and formatting against the real server.

On macOS or Linux, put `oxlint` and `oxfmt` on PATH and run `cargo test --locked real_oxc_tools_fix_and_format_the_editor_buffer -- --ignored` to verify Reformat Code and save actions against both tools.

To exercise automatic installation on macOS or Linux, leave the Vue and TypeScript server executables off `PATH` and make npm available. Set `SILL_LANGUAGE_SERVER_DIR` to a new absolute directory and `SILL_VUE_TEST_NODE_MODULES` to an existing absolute `node_modules` directory containing `vue` and `typescript` for the project fixture. Run `cargo test --locked real_vue_installs_missing_servers_when_opening_a_file -- --ignored`. Use a second empty server directory with `cargo test --locked real_vue_adds_plugin_to_running_typescript -- --ignored` to try opening TypeScript first.

### Python and pytest

With `pytest` and `coverage` installed in a Python environment, set `SILL_PYTEST_PYTHON` to that environment’s Python executable and run `cargo test --locked pytest_reports_failures_reruns_parameters_and_steps_in_the_debugger -- --ignored` to verify test results against real pytest.

With the same interpreter, run `cargo test --locked real_pytest_commit_threshold_blocks_low_coverage -- --ignored` to check both a rejected and a passing coverage threshold in a temporary Git repository.

Set `SILL_PYTEST_PYTHON` to an interpreter with pytest and run `cargo test --locked real_pytest_reruns_on_save -- --ignored` to exercise the Test dock through a failing run, a saved correction, and an automatic passing rerun.

With uv, Python 3.13, and pytest available in the uv cache, run `cargo test --locked real_uv -- --ignored` to exercise initialization, workspace membership, locking, and dependency changes. Set `SILL_PYTEST_PYTHON` to a Python with pytest and Sanic to run `real_pytest_pauses_at_the_failed_assertion`, `real_python_console_executes_editor_code_in_one_session`, and `real_sanic_runs_the_project_configuration_and_serves_a_route` with `cargo test --locked <name> -- --ignored`. Set `SILL_PYTHON_REFACTOR_TEST` to a Python with Rope for `real_rope_previews_moving_a_function_and_preserves_open_edits`. Set `SILL_DEBUGPY_PYTHON` to a Python with debugpy for `real_debugpy_follows_a_python_subprocess`. The Sanic and debugpy tests need loopback sockets, and the console test needs a local PTY.

### JavaScript tests and debugging

On macOS or Linux, install Jest, Vitest, and `@vitest/coverage-v8` in a temporary project. Set `SILL_TEST_NODE_MODULES` to its absolute `node_modules` path and run `cargo test --locked real_jest_and_vitest_navigate_rerun_and_report_coverage -- --ignored` to exercise test navigation, failed-test reruns, and coverage.

Set `SILL_JS_DEBUG_ADAPTER` to the standalone js-debug server script and run `cargo test --locked real_js_debug_hits_node_breakpoint_and_shows_watch -- --ignored` to verify breakpoint hits, watches, and session exit through the real Node adapter. The test needs local loopback access.

### Rust tests

With `cargo-nextest` on your search path, run `cargo test --locked real_nextest_reruns_only_the_failed_binary_when_test_names_match -- --ignored` to verify that Sill scopes reruns to the failed Nextest binary.

### Git

See the [Git log pagination check](benchmarks.md#git-log-pagination) for the test command and recorded timings.
