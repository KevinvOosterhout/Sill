# Run, test and debug

[User guide](user-guide.md) · [Configure tasks](#configure-tasks) · [Debug applications](#debug-applications) · [Test navigation and results](#test-navigation-and-results)

## Configure tasks

| Project | Detected tasks |
| --- | --- |
| Rust | Cargo build and test, plus run configurations for binaries declared or found at the project root |
| JavaScript, TypeScript, Vue/Nuxt | Scripts from the root and declared npm, Yarn, Bun, or pnpm workspace members, run in each package's folder |
| Python | Common entry scripts, pytest and unittest, and packaging when a build system is declared. A project-local `.venv` takes precedence when present. |

In **Run → Edit Configurations…**, select a task under **Run**, **Build**, or **Test** to edit its name, executable, arguments, working folder, and environment. Choose **Add** to create a configuration or **Duplicate** (Cmd+D on macOS, Ctrl+D on Windows and Linux) to copy the selected configuration, including its environment and launch steps. The copy opens for renaming. Choose **Save** to keep your changes or **Cancel** to discard them.

Enter each argument in a separate field. The working folder is relative to the project root unless you supply an absolute path. Task execution uses the named program directly and streams output through pipes. Interactive programs need a terminal.

The **Run**, **Build**, and **Test** output panes display ANSI colors and copy plain text. Drag to select text, then press Cmd+C on macOS or Ctrl+C on Windows and Linux. Click the log and press Cmd/Ctrl+A to select all, or choose **Copy All** to copy the log in one step. Set `NO_COLOR=1` in a task’s environment to suppress the default color request.

In **Run → Edit Configurations…**, add **Environment files** to a configuration. On macOS, **Browse…** starts in the project folder and shows hidden files such as `.env`. Enter project-relative or absolute paths with **Add file path**. Files load in the displayed order each time the task starts. Later files override earlier files, and entries under **Environment variables** take precedence over all files. Sill reads `NAME=value` assignments and treats variable references in values as literal text. Clear **Include parent environment variables** to start without the parent environment.

Custom configurations are written to `.sill/configurations.json` inside the project. Choose **Use detected configurations**, then **Save**, to resume automatic discovery. Under **Configure…**, add **Before launch** steps to finish prerequisites in order, or **Launch in parallel** configurations for services that run together. The Output dock shows each step and can stop the group. Cargo configurations have controls for the Rust toolchain, named features, all features, and default features.

**Run → Manage Run Targets…** saves local, SSH, and Docker choices per project. A remote target maps the standalone Run configuration’s working directory and project paths onto a project directory already present on the host or in the running container. Build, test, and debug use their existing execution paths. Choose Local for environment files, isolated environments, and configurations with before-launch or parallel tasks.

**Run with Valgrind Memcheck** instruments the selected executable. For Cargo, Sill builds the selected target and uses the reported executable. Memcheck findings open in the test results panel. **Update Application** reloads a chosen page in an attached local Chrome session after you save its sources.

## Debug applications

While paused, hover over a local name in the current source file to inspect an already loaded value. The debugger highlights changes to loaded top-level variables when stepping in the same thread, file, and function. Use **Pin** to keep a watch at the top. In Run, expand **Source locations** to open stack frames and compiler diagnostics, including TypeScript file, line, and column links.

When paused, the editor shows up to four loaded values beside the selected frame in a clean source buffer. The Watches panel compares evaluated values with the previous pause.

Select a run configuration and choose **Debug** or press Shift+F9. Set a breakpoint with Cmd/Ctrl+F8 or the editor gutter context menu. When paused, select a frame to open its source and inspect scopes or enter watch expressions. The Debug dock can pause, step, resume, or disconnect.

- **Python** uses `debugpy` in the selected interpreter. Install it with `python -m pip install debugpy`. **Debug Target…** can also attach by process ID or connect to a local `debugpy` port. Python launches and local-port attachments follow Python child processes. Each child has its own entry in the Debug target selector, and stopping debugging closes the attached sessions.
- **Rust and native executables** use `lldb-dap`. Sill uses `xcrun lldb-dap` on macOS when no override is set. Set `SILL_LLDB_DAP` to an adapter executable if needed. Cargo Run and Test configurations build before launch. Native attach uses a process ID.
- **Node.js and Chrome** use the standalone Microsoft JavaScript debug adapter. Start it with `node /path/to/js-debug/src/dapDebugServer.js 8123 127.0.0.1` and set its port in **Debug Target…**. That dialog can launch Chrome against a URL or attach to a local Chrome or Node debugging port. Shift+F9 debugs the selected command. Node.js launch configurations require **Include parent environment variables** for this adapter. Start companion services separately.

The **Debugging Actions** menu offers adapter-appropriate force steps, project-only Python stepping, thread suspension, source reload, and Jump to Cursor. In a paused debugpy session, source reload can replace compatible Python function bodies without running module initialization again. LLDB thread holds remain active until resumed, and Reload Natvis applies supported unconditional display strings. Action availability follows the selected adapter and pause state.

## Test navigation and results

- After a structured test run, save your edits and choose **Run → Run Affected Tests** or use the Test dock. Sill estimates dependencies from Git changes and references to module names in Python, Rust, JavaScript, TypeScript and Vue files. It falls back to the full configuration when it cannot narrow the selection or exceeds scan limits. Dynamic imports and unreported tests can be missed. Run the full suite before merging.
- In **Commit → Checks → Pre-commit requirements**, choose direct formatting, lint and test configurations. Prefer check-only commands. Set minimum coverage to zero to disable the threshold. Save the requirements for this project. The checks run against saved working files, including unstaged edits. Failed checks or changes to the tracked snapshot block the commit. Review the result, stage any fixes and retry.
- After running with coverage, open **Commit → Changed line coverage → Compare target coverage**. Enter a locally available Git ref and the repository-relative path of an LCOV report committed there, or an absolute path to a downloaded report. Compare equivalent suites. The difference in percentage points covers the whole report.

**Test history** shows the sum of reported case durations relative to the longest recent run. **Possibly flaky** lists tests in the latest sample whose outcome changed twice in the last three recorded results for that configuration. Skipped tests are ignored. Review code and environment changes before treating this as evidence of flakiness.

- **Test history** saves the latest 20 structured reports per project as summaries. Expand slower tests to see cases that took over 50% longer and increased by more than 100 ms. It compares outcomes and durations for up to 200 cases per configuration and shows coverage changes in percentage points. Gutter markers indicate recent outcomes for known source locations. Failure details compare adjacent Expected/Received, Expected/Actual, or left/right lines when available.
- **Run changed tests** reruns selectable cases from the current report whose test files have Git changes. Run the full suite to discover new tests or check changes to dependencies.
- For a direct structured test configuration, enable **Rerun on save** to repeat the same selection after a source or configuration file is saved under its working directory. Sill waits for pending edits, formatting, and the test runner to finish. Changing targets or stopping the run turns it off. This option is session-only.

Select a configuration and run **Test** to use its configured executable, working folder, arguments, and environment. The Test dock keeps command output and exit status under **Output**. **Results** groups individual tests from direct pytest and unittest, Cargo tests, `cargo nextest run` (0.9.66 or later), and Jest and Vitest. JavaScript configurations can invoke the runner directly or through a single-command npm, pnpm, Yarn, or Bun script. Other commands still show their console output.

- Use the gutter button beside a pytest function or test method to **Run Test** or **Debug Test**. The debugger pauses at the start of the selected test. Use the Test dock to step, continue, or enter Python debugger commands such as `p variable`. After a pytest run, **Debug failed** in Results or **Run → Debug Failed Pytest Tests** reruns the failures and opens pdb at the failing statement. Completion in pytest test parameters includes local and ancestor `conftest.py` fixtures. Use **Go to Definition** on a project fixture parameter to open its declaration.
- **Tools → Run Python Doctests in Current File** runs standard-library doctest. Projects configured for pytest also get a **pytest and doctest** test configuration. Test configurations such as `uv run --package member pytest` can use the structured pytest reports. Sill detects a **tox** test configuration from `tox.ini`, `tox.toml`, or `[tool.tox]` in `pyproject.toml`. Tox and standalone doctest report in Test Output.
- Select a result to see its duration and details. Use **Go to failure** to open the failing line or **Go to test** to open the test declaration. **Rerun failed** uses the original configuration and selects the failed cases, including individual parameter values.
- Use **Run Test** in the gutter for recognized test declarations. Choose **Run with Coverage** for pytest, Jest, Vitest, or a `cargo llvm-cov` configuration. Install `coverage` for pytest, the configured coverage provider for Vitest, or `cargo-llvm-cov` and `llvm-tools-preview` for Cargo. **Coverage** shows covered and missed lines per file and in the editor gutter.

## Projects, tasks, and changes

- **Run Anything** searches saved configurations, detected targets, and recent tasks. Choose Run, Debug, or a terminal command. **Run Current File or Test**, **Debug Current File or Test**, **Rerun Last Task**, and **Rerun Failed Tests** respect the project working directory and toolchain. Click source links in output. The Debug dock offers **Run to Cursor** and breakpoint settings where supported.
- Create, preview, rename, move, duplicate, or trash entries from the project tree. Sill previews language-server edits for supported file moves. **New File from Template** offers editable starter content. **New Scratch File** and **Open Scratch File** use application storage outside the tracked project tree.
- Use **Compare with File**, **Compare with Clipboard**, or **Compare with Saved** to review differences. Local History supports labeled checkpoints, recent project changes, and restoring individual hunks. The Commit tool window supports named change groups and selective shelving using Git stashes. **Git Actions**, **Next Changed Hunk**, and **Previous Changed Hunk** keep these workflows accessible from the editor.
