# Sill

[![Desktop checks](https://github.com/KevinvOosterhout/Sill/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/KevinvOosterhout/Sill/actions/workflows/ci.yml)
[![Alpha packages](https://github.com/KevinvOosterhout/Sill/actions/workflows/packages.yml/badge.svg?branch=main)](https://github.com/KevinvOosterhout/Sill/actions/workflows/packages.yml)

Sill is an open-source desktop editor for developers who want an alternative to JetBrains IDEs without giving up familiar workflows. Double-tap Shift to search your project, run tests from a saved configuration, and review changes in the Commit pane.

Built in Rust, Sill supports Python, JavaScript, TypeScript, Vue/Nuxt, and Rust. Each project opens in its own window with separate tabs, task configurations, and output. The editor runs locally and stores project state on your machine.

**Try the alpha.** [Build from source](#build-from-source) or check [Releases](https://github.com/KevinvOosterhout/Sill/releases) for available installers, checksums, and signing status. Sill targets Apple Silicon Macs (DMG), Windows x64 (MSI), and Debian-compatible Linux x64 (DEB). No minimum OS versions have been verified.

**Contributing.** We built Sill with the help of AI. We welcome [issues](https://github.com/KevinvOosterhout/Sill/issues/new/choose) and [pull requests](CONTRIBUTING.md#submit-a-change), including AI-assisted contributions. Please review and test your changes before submitting them.

[Build from source](#build-from-source) · [Open a project](#open-sill) · [Find commands](#find-commands) · [Review replacements](#review-replacements) · [Recover edits](#saving-and-recovery) · [Contribute](CONTRIBUTING.md) · [License](LICENSE)

## Build from source

Install [stable Rust](https://rustup.rs/) and Git. The manifest declares Rust 1.88. Use the current stable toolchain for the locked dependencies. On macOS install Xcode Command Line Tools. On Windows use the MSVC Rust toolchain with Visual Studio C++ Build Tools and a Windows SDK. On Debian or Ubuntu start with `build-essential pkg-config libx11-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev`. Use a desktop session with working graphics drivers.

```sh
git clone https://github.com/KevinvOosterhout/Sill.git
cd Sill
cargo run --locked --release
```

The first build downloads crates. Keep `vendor/eframe` in the checkout. Choose a sample project in the launcher and try editing in Restricted mode. Language servers and interpreters are optional for basic editing.

### Alpha limitations

Use version control or backups while evaluating the alpha. [Report issues](https://github.com/KevinvOosterhout/Sill/issues) with your OS, revision and steps to reproduce. Remove credentials and private project content from reports. Advanced tools depend on local executables and can vary by platform.

- Treat remote deployment, debugger adapters and language-server refactorings as experimental. Check the target paths and review changes on a disposable branch. If a tool is missing, use the project terminal or run the tool directly with the project's environment.
- Windows and Linux need working OpenGL drivers. On Wayland the launcher stays open. If a project window fails to appear, try an X11 session.
- The alpha may lack a verified publisher signature. Check the filename and warnings in the release notes before installing. Maintainers can follow the [packaging and verification guide](RELEASING.md).

Copyright © The Sill Contributors. Sill's original code is licensed under [GNU GPL version 3 only](LICENSE). See [third-party notices](THIRD_PARTY.md) for bundled software and artwork.

## Open Sill

On Apple Silicon, open `target/release/Sill.app` from Finder after building the app. To rebuild the bundle on macOS, run

```sh
./scripts/bundle-macos.sh
```

Sill uses `assets/Sill.icns` for the bundled application and the running Dock icon. Rebuild after replacing this file. If you also keep Sill in Applications, replace that copy with the rebuilt bundle so launchers pick up the new icon.

You can also start the editor from a terminal with Cargo. Pass any number of project folders, or omit them to open the Projects launcher.

```sh
cargo run --locked --release -- /path/to/first-project /path/to/second-project
```

Terminal launch inherits the environment of your shell, including active Node version managers and Python virtual environments. Finder launch adds common Homebrew, Cargo, pnpm, and Bun directories to the task search path.

On macOS, Sill uses wgpu with Apple Metal by default. If Metal fails to initialize or you want to compare display behavior, quit Sill and launch the same build with OpenGL for one session.

```sh
SILL_RENDERER=opengl target/release/Sill.app/Contents/MacOS/sill
```

Launch normally to return to Metal. Linux and Windows continue to use OpenGL.

## Work in a project

New folders open in **Restricted mode**. You can browse, search, edit, save and recover files while Git, language servers, automatic installs and project commands stay disabled. Choose **Trust once** for the current window or **Always trust this folder** to remember the exact folder locally. Choose permissions separately for language servers, automatic server installation, run/test/debug tasks and deployment. Trust still enables Git and other project tools. In **File → Project Trust…**, save revised permissions for the next open or choose **Forget** to return to restricted mode next time. Trust controls which tools Sill starts. It does not sandbox their processes.

### Find commands

- Start with **Help → Getting Started**. Sill suggests actions based on the project’s Cargo, Python, npm or Nuxt files and task configurations. Choose a suggestion to open it or press Escape to return to the editor.
- Open **Help → Keyboard Shortcuts…** to search the active keymap by action name or keys such as `Ctrl+P` or `⌘P`. Use ↑ and ↓ to select an action and Enter to run it. Check the explanation for a disabled command. Change bindings in **Preferences → Keymap**.
- Press Cmd/Ctrl+Shift+A for **Find Action**. Choose **All actions**, **Shortcuts**, **Favorites** or **Recent**. Press Alt+F or click **Add favorite** to pin the selected action. Repeat to remove it. Each project remembers up to 64 favorites and the 20 most recent distinct actions.

### Navigate the workspace

- Click the project name in the top-left toolbar to see **Recent Projects**. Each name has its folder path underneath. Hover for the full path or select a project to open it in a new window or bring its existing window forward. Sill remembers up to 20 recent folders.
- The Projects launcher closes when you open or switch to a project and returns when you close the last project window. To reopen it, choose **Open Projects…** from the menu under the project name or press Cmd/Ctrl+O. On Wayland, the launcher stays visible because the window backend does not support hiding it.
- Use the folder icon on the left rail to show or hide **Project**. Click a row to select it, double-click to open it, or click a folder’s arrow to expand it. In the tree, use Up and Down to move, Left and Right to navigate folders, and Enter to open the selection. **+** creates entries in the selected folder or beside the selected file. Open the **…** menu for **Select Opened File**, **Collapse All Folders**, **Always select opened file**, and **Open files with single click**. File names show Git status colors. A muted highlight and a blue line mark the active file independently of the tree selection.
- Select a file or folder in the Project tree and press **Delete** to open **Move to Trash**. On macOS, **Cmd+Delete** also works (shown as **Cmd+Backspace** in Keymap). Review the path and confirm, or press Esc to cancel. Save any unsaved edits in the selection first.
- macOS uses the system Trash. Windows and Linux show a recovery path in Sill Trash. Move the entry back from that folder to restore it. If a move to Trash fails across drives, use the system file manager. Before renaming, moving or trashing an entry shared with another open project, save your work and close the overlapping project window.
- Type while the Project tree has focus or click its magnifying glass to **Find file by name**. Use Up and Down to select a result, Enter to open it, or Shift+Enter to open it in the right split. Esc clears the filter and returns focus to the tree.
- Click the file path in the middle of the toolbar to open **Search Everywhere**. Press Esc to return to the editor. Right-click the path to copy it, reveal the file, or open a terminal in its folder. Hover over a shortened path to see the full location.
- Editor tabs use the same file-type icons as the Project tree. Drag a tab within its pane and drop it at the blue insertion line to reorder it. Hold it near an edge to scroll or press Esc to cancel. A dot marks unsaved edits. Use **Quick Open** or Cmd/Ctrl+P to search by filename or project-relative path. Add `:line` or `:line:column` to jump to a position. Use Up and Down to move through results, Enter to open, or Shift+Enter to open in the right split.
- Files open in the background. Selecting another file supersedes a pending open, and **Cancel** appears for slow reads. Sill switches to existing buffers immediately, preserving unsaved edits. Quick Open warms the file cache after you pause on a result. Session restoration reads the focused pane’s active file first.
- The Project tree and Quick Open include `.env*`, `.gitignore`, `.dockerignore`, and `.circleci` by default. To keep another hidden or generated folder visible, turn on **Project options → Show hidden and generated**, then right-click the folder and choose **Always Show Folder**. You can also select the folder and choose the action from **Project options**. Sill saves the choice for the project in `.sill/file-visibility.json` and keeps any parent folders visible so you can reach it. Choose **Use Default Folder Visibility** on the folder to remove the override.
- Filename search runs in the background. It scans up to 8,192 folders and 120,000 files, and displays up to 200 matches. Sill indicates when it reaches a limit.
- Choose **Project Image…** from the project menu to change the icon in the toolbar and recent-project list. Select **Text Icon** to edit the letters and background color with a live preview, or **Image File** to use a PNG or JPEG. Sill saves the choice per project. **Reset Text Icon** restores the previous image or the default monogram. You can also place a logo at `.sill/icon.png`, `.sill/icon.jpg`, or `.sill/icon.jpeg`. An image imported through Sill takes precedence over these logo files until you reset the image.
- Edit UTF-8 and BOM-marked UTF-16 files up to 2 MiB with line numbers. Above 1 MiB the editor skips syntax coloring and structure analysis, including folding, to keep editing responsive. When a project window loses focus, Sill automatically saves its modified editor files. If a file changed on disk, the affected tab keeps your edits and offers **Compare with Disk…**, **Merge with Disk…** and **Save a Copy…**. Use **Save File** or **Save All** in the project menu to save manually.
- The toolbar groups the configuration selector with **Run** and **Debug**. **Stop** appears while the selected task is running. Open the selector and choose **Configure Tasks…** to edit the configurations. At every window width, **More Task Actions** (the ellipsis beside the run controls) holds **Build Project**, **Run Tests**, and **Configure Tasks**. Build and Test use the selected configuration of that type or the first available one. Sill saves pending edits before starting the task.
- To run an app and a worker side by side, start the app, select the worker's Run configuration in the toolbar, and choose **Run** again. Use the configuration picker in **Run output** to switch between their logs. **Stop** in the toolbar acts on the toolbar selection, and **Stop** in Output acts on the process shown there. Choose **Close Output** to dismiss a finished run. Sill keeps the output you're viewing and up to 20 other finished runs.
- While a local configuration is running, choose **Restart** in its Output pane or **Run → Restart Running Configuration**. When the running configuration is selected in the toolbar, a restart icon replaces the Run icon. Sill waits for that process or workflow to stop, then runs its configuration again, including its before-launch steps and parallel tasks.
- The lower rail opens **Run**, **Build**, **Test**, **Problems**, **Git**, or **Terminal** in the resizable bottom dock. The checkmark near **Project** opens **Commit** on the left. Use the square in the dock header to maximize or restore the tool window. Open **…** in that header to pin, unpin, float, or detach the tool window. Use **Hide** (the minus icon) or Shift+Esc to return focus to the editor. Each project remembers separate heights for its bottom tool windows. Run, Build, and Test share the Output panel. In Run, Build, or Test Output, drag to select text and press Cmd/Ctrl+C or right-click and choose **Copy Selection**. Use **Copy All** for the full log. A failed test run offers **Rerun** beside its failure summary. Test commands without structured reports open their console output directly. Each task kind can run independently.

These shortcuts use Sill’s default keymap.

| Shortcut | Action |
| --- | --- |
| Cmd/Ctrl+O | Show Projects |
| Cmd/Ctrl+P | Find a file by name |
| Cmd/Ctrl+S | Save active file |
| Cmd/Ctrl+Shift+S | Save all files |
| Cmd+1 on macOS, Alt+1 elsewhere | Toggle the Project pane |
| Cmd+4 on macOS, Alt+4 elsewhere | Toggle Run output |
| Cmd+6 on macOS, Alt+6 elsewhere | Toggle Problems |
| Cmd+0 on macOS, Alt+0 elsewhere | Toggle Commit |
| Cmd/Ctrl+K | Open Commit and focus the message, or open the configured commit dialog |
| Cmd+9 on macOS, Alt+9 elsewhere | Show Git Log |
| Alt/Option+F12 | Toggle Terminal |
| Shift+Esc | Hide the active tool window and return focus to the editor |
| Shift+F10 | Start the selected configuration |
| Shift+F9 | Debug the selected configuration |
| Cmd/Ctrl+F8 | Toggle a breakpoint on the current line |
| Cmd+5 on macOS, Alt+5 elsewhere | Toggle the Debug dock |
| Cmd/Ctrl+W | Close the active editor tab |
| Cmd/Ctrl+Shift+W | Close the current project window |

### View large files

Open a UTF-8 text file larger than 2 MiB from the Project tree or Quick Open to inspect it in a read-only viewer. Sill reads up to 64 KiB per page and draws visible rows. **Start**, **Previous page**, **Next page**, and **End** move through the file. Page boundaries may split lines. Very long lines display in shorter sections. Select text to copy it with Cmd/Ctrl+C or choose **Copy page**.

- Press Cmd/Ctrl+F, enter case-sensitive text and press Enter to find the next occurrence across pages. Search wraps once.
- Press Cmd/Ctrl+G and enter a line number starting at 1. Sill counts LF and CRLF line breaks from the start. Use **Stop** to interrupt a long scan.
- Enable **Follow Tail** to refresh the end of a log every second. Turn it off to pause. Press Escape or Cmd/Ctrl+W to return to the editor.

### Saving and recovery

**Save File** and **Save All** write in the background. You can keep editing while they run. Edits made after the save request stay unsaved. If some writes fail, open the unsaved count to **Review** or **Retry** individual files. Run and Debug wait for pending saves and on-save formatting. If you edit again while saving, review the edits and start the task again.

- Choose **Merge with Disk…** after a conflict. Sill combines independent line changes and shows the last saved, editor and disk versions of overlapping edits. Choose **Keep editor** or **Use disk** for each conflict, edit the combined text and choose **Apply to Editor**. You can undo that edit. Saving checks the disk version again.
- **File → Save As…** writes a new file and switches the tab to it, keeping the original on disk. **Save a Copy…** in the conflict banner leaves the tab on the original. Neither replaces an existing destination. Cmd/Ctrl+Shift+S remains **Save All**.
- Sill periodically stores unsaved project text and cursor positions in a local recovery journal, separate from Local History. The journal holds up to 128 drafts and 32 MiB per project, including the saved versions. The latest keystrokes may be missing after a crash. On reopening, compare drafts with disk and choose **Restore selected**, **Restore all**, **Later** or **Dismiss selected**. Restoring opens unsaved tabs. If the file has disappeared, use **Save As…**. If you choose **Later** and edit the same file, recovery keeps the deferred draft and your new changes separately. Review the numbered drafts and save a copy of one before restoring another. Saving or explicitly discarding an active edit clears its draft.

### File templates and settings profiles

**File → New** and **Find Action** offer Python files and packages, Rust files and modules, JavaScript, JSX, TypeScript, TSX, Vue components, HTML, stylesheets, Markdown and HTTP requests. Preview and edit the contents before creating a file, or save your version as the project template. A Python package creates a folder with `__init__.py`. A Rust module creates a `.rs` file. Add its `mod` declaration in the parent yourself.

**File → New** also includes Dockerfile, Docker Compose, Dev Container, GitHub Actions, GitLab CI, Bitbucket Pipelines and CircleCI starters, plus `package.json`, `tsconfig.json`, EditorConfig, Cargo crates, Python subprojects, Jupyter notebooks and OpenAPI specifications. Review the project-relative path and contents first. Replace `make test` in CI templates with the project's test command. **Cargo Crate** creates a new directory with a manifest and `src/lib.rs`. **Python Subproject** creates a `pyproject.toml`. Add workspace members to the parent manifest separately.

Open **File → Settings Profiles…** to save a named profile, review defaults or transfer JSON by file or clipboard. Profiles include appearance across all windows and the current project’s shortcuts, quick lists and macros. Trust, tool settings, credentials and run configurations stay separate. Save a profile of your current choices before using **Apply reviewed settings**. Export to a new file. Imports are limited to 384 KiB.

## Workspace menus

The menu bar includes **File**, **Edit**, **View**, **Navigate**, **Code**, **Refactor**, **Build**, **Run**, **Tools**, **Git**, **Window**, and **Help**. On macOS, these appear in the system menu bar and act on the focused project window. Use **Sill → Quit Sill** or Cmd+Q to quit. Windows and Linux show the menus inside each project window, with **More Actions** available when a menu exceeds the window height. Search from **Navigate → Search Everywhere** or **Help → Find Action…**. Menu shortcuts follow the project’s active keymap.

Actions can be disabled when they need a file, project, tool, or active session.

### Projects and file properties

**File → New** creates projects and scratch buffers. **New Project from Existing Files…** opens a directory in its own workspace, and **Attach Project…** adds a separate browser to the current Project pane. **Close All Projects** and **Close Other Projects** use each affected workspace’s close confirmation. In **Preferences → New Projects**, set defaults and run configuration templates to use when creating a project.

**File Properties** changes encoding, byte order mark, line separators, read-only permissions, and language associations. Encoding and line separator conversions stay in the editor until you save. **Local History → Show History for Selection…** filters revision comparisons to changes affecting the selected lines. **Export** generates a self-contained HTML document from the chosen open files or selected text. **Print…** opens that source in the system browser’s print preview.

### Deployment

Open **Tools → Deployment → Configuration…** to define a known SSH host or alias, optional user, port, remote root, and default target for the project. File transfers use OpenSSH SFTP with host-key verification and your SSH keys or agent. Uploads send saved files. Downloads of existing text files open a review and can be applied as unsaved editor edits. **File Transfer** shows output and the Stop control.

Subtree sync uses rsync over SSH. Review its dry run before applying. Upload sync can replace changed remote files, and download sync fills missing local files. Automatic Upload requires enabling it in the current project window and sends saved files to the reviewed default target.

### Layout and tool windows

**View → Appearance** controls the toolbar, navigation bar, status bar, and tool window bars. On Windows and Linux it also controls the in-window menu bar. Use **Window → Layouts** to save or restore the current project layout. The active tool window can be docked, auto-hidden, floated, or opened in a separate window. Terminal tabs support pinning, grouped selection, and two panes. **Show Hidden Tabs** lists editor tabs clipped by the tab strip. On macOS, **Window** includes project window tab grouping and a command to move the focused project to the built-in display.

Project, Commit, and Cargo widths are saved per project and with named layouts. Drag a sidebar edge to see its width in points. Double-click the Project title to hide the panel. In Project options, turn on **Compact single-folder paths** to combine expanded paths or **Nest tests and source maps** to group related files. The Project panel accepts new names and renames inline. Press Enter to submit or Escape to cancel. Drag a file or directory over another folder to highlight it, then drop to review the move before confirming.

### Appearance and View tool windows

**View → Appearance** offers Presentation mode, Zen mode, compact controls, and a Presentation Assistant that displays invoked actions and shortcuts. The project keeps its previous layout when exiting a focus mode. **Status Bar Widgets** controls individual indicators and offers shortcuts into their settings and tools. Provider indicators report project-local state when available. The grid and aggregate widgets use CSV and TSV cells, and the Claude widget reads local project usage records when present.

**View → Bidi Text Base Direction** previews the active buffer using content-based, left-to-right, or right-to-left base direction. The preview follows the source and copies its logical order. [Unicode Bidirectional Algorithm](https://unicode.org/reports/tr9/)

**View → Tool Windows** opens project tools for Codex, local and Git-backed settings history, SQLite, GitLab merge requests, deployment, and npm, Gulp, and Grunt. SQLite queries are read-only, and Database Changes compares schemas against another database or Git’s saved revision. Merge Requests uses the authenticated `glab` CLI, and Gulp and Grunt discovery uses the project CLI installations. **Settings History** shows local changes and Git commits for project settings. [SQLite CLI](https://www.sqlite.org/cli.html) · [GitLab CLI](https://docs.gitlab.com/cli/mr/list/)

**Figma Layers** browses a design hierarchy and **Figma Inspect** displays the selected layer’s bounds, styles, and layout properties. Enter a Figma design link and a file-content read token, which stays in the project window’s session. **Jupyter Variables** inspects a live Python notebook kernel. **Data View** samples supported tables and collections, and **Plots** displays saved or produced PNG and JPEG outputs. Python Console, Python Packages, and Python Process Output use the project interpreter and task or debugger output. [Figma file endpoints](https://developers.figma.com/docs/rest-api/file-endpoints/)

### Reports and developer integrations

**Help → Diagnostic Tools → Activity Monitor…** shows index status, cached symbols, editor memory, running tools and peak process memory on macOS and Linux. Pause or rebuild the index, suspend language tools or stop individual tasks here. **Collect Troubleshooting Information** previews a JSON report for you to copy. It includes counts, permissions and recent event categories and ages. It excludes paths, messages, command lines and environment values.

**Run** imports JUnit and Valgrind XML reports and imports or exports LCOV coverage. **Rebuild Project** cleans and rebuilds the selected Cargo build configuration. CPU profiling uses Xcode Instruments on macOS and perf on Linux. Debugger actions such as **Jump to Line**, **Reset Frame**, and single-thread resume become available when the adapter advertises the relevant capability. **Attach to an Unstarted Process** uses LLDB’s wait-for-launch option. [Debug Adapter Protocol](https://microsoft.github.io/debug-adapter-protocol/overview.html) · [LLDB attach settings](https://lldb.llvm.org/use/lldbdap.html#attach-configurations)

**Tools → HTTP Client** creates request files, imports cURL or Postman requests, and shows project request history. Public variables are in the project’s `http-client.env.json`. Private variables are stored in Sill’s data directory for that project. **Open SARIF Report…** opens a local report and jumps to matching project sources. **Show MCP Tools** lists tools advertised by a local stdio server from the project’s `.mcp.json` after you select **List Tools**. **Ask Agent** opens a review before starting a local Codex CLI session.

**Code** and **Refactor** offer language-specific actions from the active language server. Python refactors such as **Change Signature** and **Invert Boolean** require Pyrefly. Set the Python server command to `["pyrefly", "lsp"]` in the language server configuration. Change Signature supports reordering or removing parameters and updating call sites. [Pyrefly IDE features](https://pyrefly.org/en/docs/IDE-features/)

### Services, project templates, and external tools

**Tools → Services** generates a new `.devcontainer/devcontainer.json`, manages local backend preferences, and shows containers for the active project. Start a configured dev container or open its shell from the dialog. Docker connections can use saved Docker contexts, and **Connections From Contexts** can import selected contexts into the project. Test the connection before use. Registry profiles open an interactive CLI login so credentials go through Docker or Podman’s normal login flow. Dev container start and shell actions require the Dev Container CLI and a reachable engine.

**Save Project as Template…** captures saved project files, directory structure, and reusable settings, including Sill configurations. The snapshot skips symbolic links, generated folders, version-control metadata, and common credential files. **Manage Project Templates…** lists templates and can create a project in a new folder or remove a saved template. The same browser is available from **File → New → Project from Template…**. Atomic creation of a template-based project uses the macOS and Linux directory move support.

**Open Figma** opens a Figma design link or your Figma files in the system browser. **HTTP Client → OpenAPI/Swagger Specification…** turns selected operations from a local OpenAPI 3 or Swagger 2 file into a new request file. Load the specification, choose endpoints, and review the generated requests before creating the file. JSON works directly. YAML uses Ruby’s YAML parser.

**Tools → Rust → Show MIR For LLVM Evaluation** compiles the chosen Cargo target and opens its MIR and LLVM IR in two preview tabs. It uses the project toolchain and existing Cargo lockfile. [Rust compiler output options](https://doc.rust-lang.org/rustc/command-line-arguments.html#option-emit)

### Python dependencies

Open **Tools → Check Python Dependencies…** and choose **Check PyPI** to review the manifest nearest the active file, or the project root’s manifest. Sill includes project, optional, build, and dependency-group requirements and uv’s legacy dev dependencies. The check uses `curl` to look up package names on public PyPI and shows the latest stable release that has a non-yanked distribution. Direct references and dependencies with a project-defined source are skipped. Legacy Poetry tables require manual review.

Select the proposed requirement edits and choose **Apply Selected** to open them in the editor. Review and save `pyproject.toml`, then use your package manager to resolve and install the changes. For uv, use **Tools → uv Project and Dependencies… → Sync**. [PyPI JSON API](https://docs.pypi.org/api/json/) · [PyPA dependency specifiers](https://packaging.python.org/en/latest/specifications/dependency-specifiers/)

### Python projects with uv

Open **Tools → uv Project and Dependencies…** or use the same action from **Python Interpreter…**. Enter `.` for the project root or a folder relative to it. **Initialize** creates a minimal `pyproject.toml`, and can add a new folder to the root uv workspace. **Sync** updates the project's lock and environment, **Sync Locked** requires a current lockfile, and **Dependency Tree** reads the existing lock. Both sync actions keep unrelated packages already installed in the environment. **Workspace Members** uses uv workspace metadata to choose a member after the initial sync. The root can sync all members, or you can sync one selected member. Enter a requirement to **Add** or a package name to **Remove**. Check **Development dependency** to use uv's dev group. The optional Python version or executable applies to initialization and sync. Save open manifest and lockfile edits before applying uv changes. Sill detects a synced `.venv` automatically. From a Python import, **Add Python Import Dependency with uv…** prefills the import name for review. Change it when the distribution name differs. [uv project synchronization](https://docs.astral.sh/uv/concepts/projects/sync/) · [uv workspaces](https://docs.astral.sh/uv/concepts/workspaces/)

### Python and remote notebooks

**Python or Debug Console** opens either the selected Python interpreter in a project terminal or an evaluation console for the paused debugger’s selected stack frame. **Tools → Execute Selection or Line in Python Console** sends selected code, or the line at the caret, to the same project console. Results and variables are available to later commands. Use Tab for completion when the interpreter provides readline. **Manage Python Packages…** and **Run manage.py Task…** open the project package and Django tools. **Create setup.py** reviews a new setuptools file, and **Run setup.py Task** runs a selected command in the project environment. **Sphinx Quickstart** uses Sphinx from that interpreter and previews files before creating the documentation folder on macOS and Linux.

**Add Jupyter Connection…** takes a Jupyter server URL and access token. **Connect to Server…** browses notebooks and imports selected copies into the current project. Connection credentials stay in the current project window’s memory. **Open CProfile Snapshot…** uses the project interpreter’s `pstats` module to open and sort recorded profile statistics. [Jupyter Server API](https://jupyter-server.readthedocs.io/en/stable/developers/rest-api.html)

### Source refactorings

Use **Refactor** or **Find Action** from a matching source file. **Review Changes** opens the proposed diff before Sill applies it. Save the resulting editor buffers when you are ready.

In a language-server review, select a file to inspect its diff and use the checkboxes to limit the edit. Review related changes together. Rename warns about matching declarations in the current file up to 256 KiB. **Change Signature** and **Safe Delete** depend on actions offered by the language server.

Multi-file language-server code actions also open a review. Switch on **Side by side** to compare versions or use **Previous hunk** and **Next hunk** to move between changes. Resolve read-only or changed files before retrying, or exclude them when the review allows it. [Replace in Files](#review-replacements) also supports selecting individual matches.

Sill checks the whole text batch before changing buffers. If the original text exceeds 16 MiB or the estimated recovery workload exceeds 128 files or 32 MiB, save other edits or apply smaller groups. The estimate includes saved and edited text in other unsaved tabs. Journal encoding and deferred recovery drafts can take additional space. Each new multi-file edit replaces the previous batch undo.

**Edit → Revert Last Multi-File Text Edit** restores the buffers from the latest supported batch of text edits if all affected files remain open and unchanged. Sill keeps up to 16 MiB of original text. Save to persist the restored text. File moves, creations, and deletions require separate recovery.

| Action | Supported source |
| --- | --- |
| Convert to Function Component / Convert to Class Component | A React class with a single render method or a function that renders JSX. Use Node.js and the project’s TypeScript package. Conversions that depend on state, hooks, lifecycle methods, or unsupported uses ask you to adjust the source. |
| Extract React Component… | A complete JSX element or fragment. Sill adds a component in the current module and passes captured local values as props. Requires Node.js and TypeScript. |
| Extract Angular Component… | Select balanced native markup in an inline template or in an HTML file beside its matching standalone component. Use a parent without component-scoped styles or template-local variables. Enter a name such as `item-card`. Sill generates TypeScript and template files, registers the new component, and turns simple interpolated values into inputs. |
| Introduce Field… | Select a scalar literal in a method of a private, same-module Rust struct. Supply a field name and compatible type. Sill updates the record and its supported constructors. |
| Extract Struct Fields… / Extract Delegate… | Select adjacent fields or complete instance methods in a private Rust struct’s module. Supply the new type and owner field name. Sill updates supported field references or keeps forwarding methods on the owner. |
| Modify Object… | Place the caret in a `CREATE TABLE` statement and supply an add column, rename column, or rename table operation. Review the generated `ALTER TABLE` in the SQL source. |
| Extract Routine… | Select or place the caret in a standalone PostgreSQL `SELECT`. Supply the new SQL function name and named return column types. |
| Table alias… / Subquery as CTE | Place the caret on a `FROM` or `JOIN` table to add or change an alias, or select an independent parenthesized derived `SELECT` to move it to a CTE. |

SQL refactorings edit the open script. Run migrations or routines with your database tools after reviewing them. Choose a smaller or simpler selection when a refactoring reports an unsupported construct.

### Code generation and dependency inspection

**Code → Generate…** offers constructors, field accessors, TypeScript member implementations, method delegation, and Python test files. Place the caret on the declaration or select the fields to generate from. Rust generation supports named records. JavaScript and TypeScript generation uses Node.js and the project’s TypeScript package. Python tests use pytest or unittest and start with a failing test that you can fill in.

The same menu generates shell loops, Jasmine suites, specs and hooks, QUnit tests and hooks, Markdown links, images, tables and a refreshable table of contents, and XML tags. Use an empty line for block generators or select complete shell lines to wrap in a loop. HTML column insertion fills every row in an explicitly closed rectangular table. Tables with row spans, column spans, or column groups require manual editing.

**Code → Fix Open Python Files…** previews safe Ruff fixes across open Python buffers. **Code → Apply Ruff Fixes…** reviews safe Ruff fixes for the active Python buffer using project configuration. Install Ruff on the search path or in the selected Python environment. **Code → Inject Shell Script in GitLab CI/CD** toggles shell highlighting for script sections in the active GitLab YAML file. [GitLab script syntax](https://docs.gitlab.com/ci/yaml/script/)

**Code → Analyze Code → Vulnerable Dependencies…** finds a saved package lockfile for the active package or its workspace. The audit uses npm, pnpm, Yarn, or Bun and displays the command’s advisory output. Running it sends package and version information to the configured registry. [npm audit](https://docs.npmjs.com/cli/commands/npm-audit/), [Yarn audit](https://yarnpkg.com/cli/npm/audit), [Bun audit](https://bun.com/docs/pm/cli/audit)

### Python, notebook, and XML refactorings

**Refactor → Extract/Introduce** can extract supported Python selections into a function or make a value inside an instance method an attribute. Review the proposed change to the active buffer before applying it.

**Refactor → Convert to Jupyter Notebook** creates a sibling notebook from a Python script, and **Convert to Python File** creates a sibling script from a Python notebook. The original source stays available. **Export Notebook As…** uses the project interpreter’s nbconvert exporters for Markdown, PDF, HTML, ASCII Doc, custom templates, LaTeX, Qt PDF, Qt PNG, reStructuredText, executable script, Reveal.js slides, and Web PDF. Review the generated files before saving them. PDF, Qt, and browser-based exports can require additional renderer tools, and custom templates must be installed locally.

**Refactor → Move Python Class or Function…** moves a top-level declaration to an existing project-relative `.py` module. Place the caret on the declaration line and review the edits to the source, destination, and affected imports and usages. Install Rope in the project interpreter, for example with `uv add --dev rope`. Sill prepares the change against a temporary snapshot that includes open edits and applies it through Refactoring Preview.

**Convert to Python Package** moves a saved module into a new package initializer. **Convert to Python Module** moves a saved initializer from a package with no other files into a sibling module. The review shows the move and any relative-import changes.

**Refactor → XML Refactorings** opens operations on the element or attribute at the caret. Rename, remove, wrap, unwrap, change values, convert between elements and attributes, and move attributes between adjacent levels of the tree. Each operation targets the active XML source and checks that the result remains well formed.

## Search and editing

- Open **Help → Project Health** or click **Health** to inspect the current Git branch, tool paths, configuration errors, language server status, and index coverage. Use **Restart language servers** or **Rebuild index** to retry. Under **Search exclusions**, enter one project-relative folder per line, then choose **Apply exclusions**. These exclusions apply to Quick Open and project search in this workspace.
- Quick Open and Search Everywhere cache directory names and modification times under the system cache directory in `sill/search`. The active project batches filesystem events and reuses unchanged directory listings. It also checks for missed changes every minute, or every five seconds when the watcher is unavailable. Symbol queries reuse parsed declarations for unchanged files in memory. Open documents use their current text. The project index is limited to 8,192 folders and 120,000 entries. Check the skipped and limited indicators when a search seems incomplete.
- Use **Navigate → Go to Route or Endpoint…** to find Nuxt pages, server routes, and common Python HTTP decorators. Place the caret inside a quoted path such as `'/api/orders/15'` to start with matching routes, including dynamic segments.
- Enable **Preferences → Editor Display → Keep block headers visible while scrolling** to pin the innermost enclosing fold header. Move the pointer over it to see the underlying text.

- Double-tap Shift or open **Search Everywhere** from the toolbar or Navigate menu. The **All** view lists recent files with an empty query and groups matching files, folders, symbols, and actions as you type. Enable **Include text matches** to add project text. Ctrl+Page Up and Ctrl+Page Down change scopes and keep your query. Tab reaches the palette controls. Up and Down select a result, and Enter opens it. Symbol search recognizes declarations in Rust, Python, JavaScript, TypeScript, and Vue, including files that are closed.
- **Find in Files** searches UTF-8 project files and includes unsaved editor text. Use **Aa** for Match Case or `.*` for Regular Expression. Select a match to see its surrounding lines, then choose **Open in Editor** or press Enter to jump to it. Choose **Replace…** to [review replacements](#review-replacements). The palette shows up to 1,000 results.
- In the editor’s Find bar, click the chevron to the left of the query to show or hide **Replace**. Opening it focuses the replacement field and keeps your query and filters. In narrow windows, look under **…** for **Match case**, **Whole word**, and **Regular expression**. A dot marks active filters in that menu. In Find, use Enter for the next match or Shift+Enter for the previous one. Enter in Replace replaces the current match. Use × or Esc to return to the editor.
- **Go to Line** accepts a line number or a line and column such as `42:8`. Use **Back** and **Forward** at the left of the editor tabs to retrace file switches and jumps. The buttons move to the toolbar when tabs are hidden.
- Click **Split Right** at the end of the tab strip or use **Window → Editor Tabs → Split Right** or **Split Down** to show two panes. Each pane has its own file breadcrumbs, tabs, selection, and scroll position. The gutter stays visible while you scroll horizontally. Indent guides and matching brackets help you read nested code. Edits and undo history are shared when both panes display the same file.
- The gutter fits the line numbers and marker icons, including breakpoints and bookmarks. Drag its right edge to resize it for that pane. Double-click the edge to return to automatic sizing.
- Alt/Option-click to add a cursor, or select a word and use **Select Next Occurrence** or **Select All Occurrences**. Escape returns to one cursor. Use the gutter arrows to fold blocks and **Code → Folding → Expand All** to expand them.
- **Code → Reformat Code** applies an undoable edit to the current file. It uses the project’s configured file tools when they match and otherwise uses language-server formatting or the built-in JSON formatter.
- Click **Problems** on the left of the status bar to open the Problems panel. Error and warning counts reflect visible diagnostics for the active file. Click the running task count to inspect processes and their output. On the right, the language menu shows language server details and a dot signals a status update.
- Click the settings icon at the bottom of the left rail, or open **Sill → Preferences…** on macOS with **Cmd+,**, or **File → Preferences…** on Windows and Linux with **Ctrl+Alt+S**. The sidebar contains Appearance, Interface, Editor Font, Editor Display, File Formatting, Keymap, Project, New Projects, Project Health, Notification History, and Inspections. Search by page name or combine keywords such as `panel borders`, `scroll speed`, or `interface font`. Find Action can still open a specific page by name, such as **Editor Theme** or **File Formatting Settings…**.
- The default **Sill** theme uses charcoal panels and blue selections. Choose a theme in **Preferences → Appearance**. **Graphite Vibrant** keeps the Sill Graphite background and uses richer colors for keywords, strings, numbers, functions, and types. Every preset themes the editor and project interface, including menus, tool windows, dialogs, and the terminal. The Vira presets adapt all ten palettes from the public previews. Choose from Teal, Ocean, Carbon, Palenight, Graphene, Deepforest, Clay, Sand, Montana, and Anthracite. Sill, Sill Graphite, Islands Dark, Islands Light, Classic Dark, Classic Light, Warm Dark, High Contrast, and Tokyo Night presets are also available. The current window previews changes immediately. Under **Interface colors**, adjust panels and dialogs, toolbar, tool window rails, input fields, buttons, hover color, and borders separately. Use **Reset** next to a custom interface color to restore its default. **Reset Colors** restores the selected preset’s colors, **Apply** saves the theme for all projects, and **Close** discards unapplied theme changes. [Vira Theme](https://marketplace.visualstudio.com/items?itemName=vira.vsc-vira-theme), [Tokyo Night extension](https://marketplace.visualstudio.com/items?itemName=enkia.tokyo-night).

- **Preferences → Interface** offers Comfortable, Compact, and Extra compact density, an interface font size independent of the editor, and **Main toolbar** options for the branch, run controls, and search path. **Import or export appearance settings** copies the current settings as JSON. Paste a complete export and choose **Apply imported appearance** to replace the shared appearance, including zoom, fonts, and display options.
- **Preferences → Editor Display → Rainbow brackets** colors matching `()`, `[]`, and `{}` by nesting level. It’s on by default. Switch it off to use regular syntax colors and keep the matching pair underlined at the caret. You can also use **View → Active Editor → Rainbow Brackets** or search for **Toggle Rainbow Brackets** in Find Action.
- **Preferences → Editor Display** also controls the enclosing block guide, sticky headers, inline diagnostics, navigation animation, and scroll speed. On saved files, enable **Show Git author and commit on the current line** for a short attribution after the caret settles. This is off by default. Completion documentation appears alongside the suggestions when space and documentation are available.
- Appearance, Interface, Editor Font, and Editor Display preferences are shared across project windows and saved between launches. The toolbar, navigation bar, status bar, tool window bars, and status widgets share their visibility settings across windows. The editor font size commands in Find Action also update the shared preference. Open files, splits, dock layouts, and project tooling settings belong to each project.
- On upgrade, Sill imports appearance preferences from the first project with saved styling among the folders passed at startup and the recent projects list, in that order. Once saved, the shared preferences apply when you open any project.

| Shortcut | Action |
| --- | --- |
| Double Shift or Cmd/Ctrl+Shift+P | Search Everywhere |
| Cmd/Ctrl+Shift+O | Find Symbol |
| Cmd/Ctrl+Shift+A | Find Action |
| Cmd/Ctrl+Shift+F | Find in Files |
| Cmd/Ctrl+Shift+R | Replace in Files |
| Cmd/Ctrl+F / Cmd/Ctrl+Alt+F | Find or Replace in the current file |
| F3 / Shift+F3 | Next or previous match in the current file |
| Cmd/Ctrl+E / Cmd/Ctrl+Shift+E | Recent Files or Recent Locations |
| Ctrl+Tab / Ctrl+Shift+Tab | Cycle through tabs and tool windows |
| Cmd/Ctrl+Shift+T | Reopen the last closed tab |
| Cmd/Ctrl+Shift+V | Paste from History |
| Cmd+L on macOS, Ctrl+G elsewhere | Go to Line |
| Cmd/Ctrl+[ | Navigate back |
| Cmd/Ctrl+] | Navigate forward |
| Cmd/Ctrl+D | Select Next Occurrence |
| Cmd/Ctrl+Shift+L | Select All Occurrences |
| Cmd/Ctrl+Alt+L | Format File |
| Double Ctrl | Run Anything |

### Review replacements

1. Press Cmd/Ctrl+Shift+R for **Replace in Files**. Enter the query and replacement. Regex replacements accept `$1` and `${name}`. Choose **Review Selected…** for one match or review the included matches once the search completes.
2. Select a file in the folder list or use Alt+↑/↓. Check entire files or individual changes, even when several matches share a line. **Exclude all** lets you start with an empty selection.
3. Switch between the unified diff and **Side by side**. Each change shows an independent excerpt with surrounding text. ↵ marks a line break and … marks a shortened match or replacement. Use F7 and Shift+F7 to move between changes and Alt+Enter to toggle the active one.
4. Check the selected file, match and line counts and the undo and recovery summary. **Apply Replacements** rechecks the files before editing the buffers. The usual save behavior applies. **Cancel** returns to the search without applying replacements.

If a file changes during review, select it and choose **Refresh file**. Sill rescans that file and starts its matches unchecked, keeping your other selections. A clean tab can reload from disk. Resolve conflicting unsaved edits before retrying, or exclude the file. To undo an applied batch, use **Edit → Revert Last Multi-File Text Edit** while its buffers are still open and unchanged.

### Alternate shortcuts

Open **Preferences → Keymap** and enable **Alternate shortcuts** for this project. Keymap and Find Action show the active shortcuts next to their commands. You can assign alternatives with `|` or a two-key sequence such as `Ctrl+K then J`. Sill saves the preset and overrides in `.sill/keymap.json`.

| Action | macOS | Windows/Linux |
| --- | --- | --- |
| Search Everywhere / Run Anything | Double Shift / Double Ctrl | Double Shift / Double Ctrl |
| Go to Class / Quick Open / Find Symbol | Cmd+O / Cmd+Shift+O / Cmd+Option+O | Ctrl+N / Ctrl+Shift+N / Ctrl+Alt+Shift+N |
| Next / Previous Editor Tab | Cmd+Shift+] / Cmd+Shift+[ | Alt+Right / Alt+Left |
| Close Editor Tab | Cmd+W | Ctrl+F4 |
| Expand / Shrink Selection | Option+Up / Option+Down | Ctrl+W / Ctrl+Shift+W |
| Select Next / All Occurrences | Ctrl+G / Cmd+Ctrl+G | Alt+J / Ctrl+Alt+Shift+J |
| Clone Caret Above / Below | Double Ctrl, hold the second press and press Up / Down | Same |
| Column Selection Mode | Cmd+Shift+8 | Alt+Shift+Insert |
| Go to Definition / Parameter Info | Cmd+B / Cmd+P | Ctrl+B / Ctrl+P |
| Find Usages / Rename Symbol | Option+F7 / Shift+F6 | Alt+F7 / Shift+F6 |
| Next / Previous Problem | F2 / Shift+F2 | F2 / Shift+F2 |
| Toggle Bookmark / View Bookmarks | F3 / Cmd+F3 | F11 / Shift+F11 |
| Run / Debug Selected Configuration | Ctrl+R / Ctrl+D | Shift+F10 / Shift+F9 |
| Choose Configuration and Run / Debug | Ctrl+Option+R / Ctrl+Option+D | Alt+Shift+F10 / Alt+Shift+F9 |
| Stop / View Breakpoints | Cmd+F2 / Cmd+Shift+F8 | Ctrl+F2 / Ctrl+Shift+F8 |
| Hide or Restore Tool Windows | Cmd+Shift+F12 | Ctrl+Shift+F12 |
| Commit Changes / Update Project / Push Branch | Cmd+K / Cmd+T / Cmd+Shift+K | Ctrl+K / Ctrl+T / Ctrl+Shift+K |

Use **Go to Class** to search supported source files for type declarations. **Previous Method** and **Next Method** use declarations from the current buffer. Assign a numbered bookmark with Ctrl+Shift plus a digit and return to it with Ctrl plus that digit. Language actions use the capabilities of the installed language server. Debugger actions depend on the adapter and session state.

Middle-click a tab to close it. The tab context menu groups related commands under **Close Tabs**, **Move or Split Tab**, and **File Actions**. In the editor, drag with the middle button for a rectangular selection, or use Alt/Option+Shift+middle-click to extend a rectangle from the caret. On macOS, middle-click a symbol to go to its declaration and Ctrl+middle-click for documentation. On Windows and Linux, use Alt+middle-click for documentation. On X11, a plain middle-click can paste the primary selection. Back and Forward mouse buttons retrace editor navigation.

Use the Project row menu or Shift+Enter on a focused file to open it in the right split. F4 opens the focused file in the editor. Cmd+1 on macOS or Alt+1 on Windows/Linux focuses Project. Cmd+N or Alt+Insert opens the file and folder chooser when the project tree has focus. Project and tab menus offer path information and an integrated terminal in the item’s folder. The editor context menu exposes editing, navigation, and available language actions. Open **Code** for common commands and its **Navigation**, **Usages and Selection**, or **Refactoring** submenus. Middle-click a saved breakpoint in the gutter to enable or disable it. Middle-click in the integrated terminal to paste when the running program has released mouse capture. Middle-click a terminal tab to close it. Running sessions prompt for confirmation.

## Git, Terminal, and Local History

Choose **Commit → Checks → Run with Coverage** or import LCOV from **Run**, then expand **Changed line coverage** in Commit. Sill compares working files with HEAD and counts added or modified executable lines in the report, up to 100 changed files. Select a file to jump to its first missed line or, if all are covered, its first changed executable line. Unsaved changes and files modified since the run began or the LCOV file was written make the results stale. Save and rerun coverage to refresh them.

Use **Previous hunk** and **Next hunk** to cycle through change blocks in unified and side-by-side diffs. The Git log outlines the selected commit. Drag the divider between terminal panes to resize them, or double-click to balance them. In terminal scrollback, **Previous prompt** and **Next prompt** in the context menu or Ctrl+Shift+Page Up and Ctrl+Shift+Page Down scan up to 2,048 lines for common shell prompts. Custom prompts and output resembling a prompt can affect where the jump lands.

- In **Commit**, use **Checks** to start inspections or tests manually. To commit a named change group, save the files, enter a commit message, open the change groups dialog and choose **Review group commit…**. Sill rechecks the reviewed changes before committing the selected paths. Unrelated staged files stay staged. Resolve conflicts and explicitly stage new or partially staged files first.
- Under **Edit → Copy Path/Reference…**, choose **Copy Link to GitHub Repository**, **Copy Link to GitLab Repository**, or **Copy Link to Bitbucket Repository**. These commands also appear in **Find Action**. Sill copies a link to the current commit at the caret or selected lines. It accounts for edits above the selection and asks you to commit first if the selected lines changed. An empty file or the blank line after the final newline gives a file link. Sill uses a matching SSH or HTTPS push remote on github.com, gitlab.com, or bitbucket.org (Bitbucket Cloud), preferring the upstream remote, then origin. Push the commit before sharing the link. Copying a link neither saves edits nor contacts the host.
- **Git → GitHub → Create Pull Request…** and **Git → GitLab → Create Merge Request…** prepare browser links for github.com or gitlab.com. Push your branch first. Check the destination and submit in the browser. **View Merge Requests** opens the GitLab list through a link.
- In GitHub **Pull Requests**, expand **CI** to view reported checks. Choose **New worktree from PR…** for a commit already available locally. In **Diff**, right-click a new or context line to add a comment or suggest a replacement. Edit the drafts, expand **Write a review**, enter a summary, and confirm submission. Review drafts are saved locally with project state. If the branch changes, refresh the review and check the new diff.

- Opening **Commit** preserves the current Git index. Stage the changes you want explicitly. **Stage All** includes unversioned files and respects Git ignore rules. Use the plus or minus next to a file to stage or unstage it. Cmd-click on macOS or Ctrl-click on Windows and Linux to select individual rows, or Shift-click to select a range within a group. Use **Stage Selected** or **Unstage Selected** in the toolbar or row menu. **Unstage All** clears the index back to HEAD and keeps working files, including files staged before the first commit. Enter a message and choose **Commit Staged**, or use **Commit and Push…** to create the local commit and review the remote destination before pushing. Git uses the executable on your `PATH`.
- Double-click a file or choose **Show Diff** to compare old and new line numbers and see each removed line above its green replacement. Toggle **Side by side** to align the old and new lines as you scroll. Use **Stage Block** or **Unstage Block** above a block of changed lines. **Roll Back File…** reviews a restore to the last commit and keeps a recovery stash. **Roll Back Block…** reverses the selected diff block and saves a backup patch. An unstaged block returns to its staged version. A staged block returns to HEAD when the file and index match. If the file also has unstaged edits, unstage the block and review it under **Unstaged**. Right-click the Git result and use **Copy Git Message** to retrieve the backup patch path for **Git → Patch → Apply Patch…**. Choose **Close Diff** to return to the editor.
- The current branch in the toolbar and status bar opens a searchable menu for switching, merging, and creating local branches. Its **Remote** menu offers fetch, pull, push, and remote configuration.
- Use **Git → Branches…**, **New Branch…**, **New Tag…**, **Merge…**, or **Rebase…** to work with refs. **Integrate Project** offers a merge or rebase. **Resolve Conflicts…** opens the current conflict list. During a Git operation, **Revert Resolved** can restore an original conflict after you choose a staged resolution.
- **Git → Toggle Commit UI…** chooses the Commit tool window or a separate commit dialog for this project. Drag the Commit sidebar’s right divider to resize it. **Current File** offers staging, a file-only commit, saved-file comparisons with revisions, and file or line-range history. Commit File includes the selected file’s saved changes and preserves other files’ staged changes.
- **Git → Patch** exports selected net changes relative to HEAD and previews patches from disk or the clipboard before applying them to the worktree. **Uncommitted Changes** shows shelves in the Stashes view. **Rollback…** saves the selected changes to a recovery stash. **Show Local Changes as UML** diagrams changed declarations in supported text sources.
- Open **Git → Manage Remotes…** to add, rename, change the URL of, or remove a remote. The Git tool window’s **Remote** menu offers the same workflow. With no remotes configured, choose **Add Remote…** and enter a name and a repository URL or local path. Sill saves the remote in the current repository and updates the list. Use **Fetch** to bring in its branches. **Unshallow repository** fetches history for a shallow checkout. **Clone…** and **New Worktree…** can open the resulting directory as a Sill project. **Worktrees…** lists linked checkouts and can open or remove a clean, unlocked checkout. **Browse VCS Repository** reads another local repository’s log. **Reset HEAD…** reviews soft, mixed, hard, and keep reset options.
- **Inline diffs** compare the open buffer, including unsaved edits, with Git `HEAD`. Green marks additions, blue marks modifications, and red marks deletions. Click a gutter mark to see the before and after lines.
- **Git → Resolve Conflicts…** opens the **Conflicts** group in **Commit**. Preview the base, current, and incoming versions. Choose a side to stage it, or open the file, edit the result, save, and choose **Stage resolution**. Once all resolutions are staged, continue the Git operation.
- The Git toolbar offers **Fetch**, **Pull**, and **Push**, and **Remote** lets you configure remotes. Pull fast-forwards from the configured upstream when possible. If the branches have diverged, choose **Cancel**, **Merge into Current**, or **Rebase onto Upstream** after reviewing the local and incoming commit counts. Cancel keeps the current branch and working files as they were and retains the fetched remote updates. Push asks you to review the destination. The first push sets its upstream. **Log** shows colored lanes for branch and merge connections. Choose a local or remote branch in the **Branches** pane to show its reachable commits, or use **All branches**. Narrow windows put the same choices in the branch picker above the graph. Right-click a branch for history, comparison with the current branch, checkout, branch creation, merge, or rebase. Commit and changed-file rows also have context actions. Press Alt/Option+Enter on a focused Git row to open its menu. The first 200 commits load automatically and **Load Older** extends the view to 1,000. **Find commits** matches messages, authors, refs, dates, and hashes within the loaded history. Open **Git → Show VCS Log**, use **Cmd+9** on macOS or **Alt+9** on Windows and Linux, or select **Log** in the Git tool window. Select a commit to see its message, author, hash, and changed files. Select a file to preview its diff, or choose **All Changes** for the complete commit patch. Merge diffs are relative to the first parent. Open **Commit Actions** on an ancestor and prepare an interactive rebase to reorder, edit, squash, fix up, or drop commits. Continue, amend, skip, or abort from **Commit**.
- In **Git**, **Blame** annotates the active saved file. **Stashes** supports inspection, apply with optional staged-state restoration, and confirmed drop.
- Drag the divider above the docked **Git** tool window to change its height. Scroll inside the panel to reach content when space is limited.
- Git errors appear in dismissible notifications at the bottom left of the workspace. Use **Copy Git error** to copy the full message.
- From **Conflicts**, use **Open merge editor** to accept individual blocks or edit the result and save and stage it. Sill checks for changes to the on-disk conflict and file before writing. **Pull Requests** uses the GitHub CLI to list diffs and submit reviews. Sign in with `gh auth login`.
- **Terminal** opens a shell in the project directory. Click **+** to open another tab or **×** on a tab to close it. Sill asks for confirmation before closing a tab with a running session. The terminal supports interactive programs, ANSI colors, scrollback, selection, and copy and paste. The shell keeps running when the dock is hidden. Use **End Session** to stop it.
- **Local History…** in the project menu compares past revisions with the current file. Sill records files as you open or save them and captures unsaved drafts after a pause. Restoring an existing file puts the revision in the editor for review and saving. Restoring a deleted file recreates it. History stays in Sill’s local application data and works without Git.

### Code review and CI

In a trusted project, open **Git → Code Review & CI…** or use **Find Action**. Sill uses `curl` and the cloud providers below. Set a token in the environment that launches Sill. Choose **Use Git origin** for a repository or enter the project directly.

| Service | Project example | Environment variable |
| --- | --- | --- |
| GitHub and Actions | `owner/repo` | `GH_TOKEN` |
| GitLab and GitLab CI | `group/subgroup/repo` | `GITLAB_TOKEN` |
| Bitbucket Cloud and Pipelines | `workspace/repo` | `BITBUCKET_TOKEN` with a bearer token or `email:API-token` |
| CircleCI | `gh/org/repo`, `bb/team/repo` or `circleci/org-id/project-id` | `CIRCLE_TOKEN` |

- In **Accounts & clone**, verify the account and remember the project. An optional suffix such as `WORK` selects `GH_TOKEN_WORK` for GitHub. Sill remembers project names and suffixes locally. Tokens stay in the environment. **Clone via Git…** uses Git's own credentials.
- In **Create**, enter a pushed source branch, target, title and description. In **Review**, load up to 50 open pull or merge requests and select a diff. Click an added line to draft a comment or choose **Approve…**. Check the destination and confirm before sending. Sill saves the creation draft and up to 24 inline drafts locally when you close the dialog. After the branch changes, reload the request and review the new lines before posting.
- In **Pipelines**, choose **Recent pipelines**, open a run and select a job log. Use **Refresh** to request updated results. **Git → CircleCI Pipelines…** opens the CircleCI view directly. Choose a pipeline, workflow, job and step. Select **stderr** to inspect error output. Sill shows the first page of results and previews up to 64,000 log characters. Requests are limited to 4 MiB and 25 seconds each.
- **Retry…** retries a failed GitHub or GitLab job. For CircleCI it reruns the workflow from failed jobs. For Bitbucket it starts a new default pipeline at the original commit. Check provider status before repeating an interrupted request.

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

## Language tools

- **Dotenv** — Sill highlights variable names, assignments, values, and comments in `.env`, `.env.*`, and `*.env` files. For other names, choose **File → File Properties → Associate with File Type…** and select **Dotenv**.
- **JavaScript, TypeScript, and JSON** — JavaScript and TypeScript highlight template expressions, regular expressions, and numeric literals. TypeScript also highlights its own keywords and type declarations. JSON and JSONC distinguish keys, values, and string escapes.
- **Markdown** — Open a `.md` or `.markdown` file to highlight headings, emphasis, links, lists, block quotes, tables, code spans and blocks, and HTML comments with the active editor theme. For other file extensions, choose **File → Associate File Type… → Markdown**.
- **Python** — Open **Python Interpreter…** from the project menu or click the interpreter indicator in the status bar. Select a detected interpreter, enter an executable path, or create a virtual environment in a new project folder using an installed Python. Sill remembers the selection per project and uses it for Python language analysis and tasks that use the project interpreter. **Automatic** uses the project’s `.venv` when available.
- **Vue and Nuxt** — CSS in Vue `<style>` blocks uses the same syntax highlighting as `.css` files, including scoped styles and CSS modules. With the Vue and TypeScript language servers running, use **Go to Definition** on a component tag or an auto-imported composable. Nuxt generates the auto-import types when you run `nuxt prepare` or start the dev server. Use **Find Usages** on a component. Template expressions and props support completion, hover types, diagnostics, and **Go to Type Definition**. [Vue SFC CSS features](https://vuejs.org/api/sfc-css-features), [Nuxt composable types](https://nuxt.com/docs/4.x/directory-structure/app/composables#types)
- **CSS** — Open a `.css` file or choose **File → New → Stylesheet…**. The editor highlights selectors, declarations, and values, indents with two spaces, and supports folding and `/* … */` comments through the Code menu. The CSS language server enables property and value completion, hover documentation, diagnostics, **File Structure**, and **Reformat Code**. After completing a property or function, type at the inserted caret or press Tab to advance through its placeholders.
- **XML** — Sill highlights tags, attributes, entity references, comments, CDATA, and declarations in XML, XHTML, XSD, XSL, XSLT, DTD, SVG, plist, FXML, RSS, and Atom files. For other extensions, choose **File → File Properties → Associate with File Type…** and select **XML**.
- **Dockerfile** — Sill shows a Dockerfile icon and highlights `Dockerfile`, `Containerfile`, and variants such as `Dockerfile.dev` and `build.dockerfile`. For other names, open **Associate with File Type…** from the File menu and select **Dockerfile** to apply highlighting and the editor tab icon.
- **Rust** — Click **Cargo** in the left rail to browse workspace packages and targets. Click a package manifest or target name to open its source. Use the action next to a target to run, test, check, or benchmark it. **Check**, **Rustfmt**, and **Clippy** run across the workspace and report output in the task dock. Install the Rustfmt and Clippy components with `rustup component add rustfmt clippy`.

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

## Code intelligence

Completion ranking uses recent selections, import edits, and expected types when available. On a line by itself, type an identifier or dotted name followed by `.if`, `.for`, or `.return` and choose the expansion in Python, Rust, JavaScript, TypeScript, or Vue. Rust also supports `.match`. Use Tab to move through placeholders.

The Cargo tool window lists package dependencies, links local workspace members, and offers checks with individual package features enabled.

The **Code → Language Server** submenu offers completion with auto-imports, documentation, parameter info, Go to Definition, Find Usages, Rename Symbol, quick fixes, refactorings, formatting, and optional inlay hints. Sill requests each feature from the active language server when the server supports it. Diagnostics appear in the editor gutter and under **Code → Problems**. Click a result to jump to its source. Rename and refactoring actions open **Refactoring Preview**. Include or exclude files in text-only edits before applying them. File operations apply together, and resulting text changes open as unsaved edits. Use **Expand Rust Macro** with the caret inside a macro invocation to read rust-analyzer's expansion.

Completion opens as you type or through **Code → Code Completion → Basic**. Use ↑ and ↓ to browse, Enter to insert, Tab to replace the rest of the identifier, or Escape to dismiss. For suggestions with a single language-server edit, both keys use the supplied range. If the language server is unavailable or has no matches, Sill offers nearby identifiers from the current file, including unsaved edits.

## Developer tools

Open these actions through **Find Action**. Individual file tools also appear under **Tools → Sill Developer Tools**.

- **Preferences → Inspections** manages named profiles in `.sill/inspections.json`. Duplicate a profile, set severities for tools or reported rules, and choose **Apply inspection profile**. Git changes and errors-only filters affect the report after analysis. Filter or group findings by rule and hide individual findings until you choose **Show hidden** or end the session.
- **Inspect Project** runs Cargo check, Pyright, and ESLint where applicable. Select a finding to jump to its source. Install the tools on the project's search path or in the local Node dependencies.
- **Python Packages** lists, installs, upgrades, and removes packages through `pip` in the selected interpreter. **Django Management** runs commands through the project's root `manage.py`. Enter one argument per line.
- **Sanic, FastAPI, and Flask** get loopback server configurations for conventional entry modules such as `app.py`, `main.py`, and `server.py`. Sill recognizes direct app declarations and conventional zero-argument `create_app` or `make_app` factories. Install the framework in your project interpreter and Uvicorn for FastAPI, then select the configuration in **Run** or **Debug**. Edit the configuration to customize the command or use another module. **Tools → Browse HTTP Endpoints…** lists literal decorator routes and jumps to their source. [Sanic CLI](https://sanic.dev/en/guide/running/running.html)
- **Open Notebook** edits nbformat 4 cells and runs code in a persistent local kernel. Install `jupyter-client` and `ipykernel` in the project interpreter. **Run Cell**, **Run All**, and **Stop Kernel** control execution. Text and PNG or JPEG output appear with the selected cell. Use **Save Notebook** to save cell changes and outputs.
- **Run HTTP Request** sends the request under the caret in an `.http` or `.rest` file using `curl`. Separate requests with `###` and define variables with `@name = value`. The response dock shows the status, headers, and body.

### File formatting

Open **Preferences → File Formatting** or find **File Formatting Settings…**. Enable each tool for **Reformat Code**, **On Save**, or both, then choose **Apply**. Sill keeps the project’s settings in `.sill/web-tools.json`, including existing ESLint and Prettier save choices. **Web Tool Settings** opens the same page.

| Tool | Files and setup |
| --- | --- |
| ESLint | JavaScript, TypeScript, Vue, Svelte, and Astro. Install ESLint and configure it in the project. |
| Oxlint | Safe lint fixes for JavaScript, TypeScript, Vue, Svelte, and Astro. Install Oxlint with language-server support. Sill uses the project configuration and the current editor text. |
| Prettier | Web files, JSON, Markdown, YAML, and GraphQL. Install Prettier and any parser plugins the project uses. |
| Oxfmt | Web files, JSON, Markdown, YAML, GraphQL, and TOML. Install Oxfmt with stdin support. For Astro and Svelte, also enable the corresponding Oxfmt option and install its required package. |
| Rustfmt | Rust source files. Install with `rustup component add rustfmt`. Sill reads the Cargo edition, including inherited workspace editions. |
| Ruff or Black | Python source and stubs. Install in the selected Python environment or on PATH. |
| ty | Python type checking. Install in the selected Python environment or on PATH. Enable its save action or use **Check Python File with ty** on a saved file. |

Use the individual tool commands in **Find Action** to apply a specific formatter. ESLint and Oxlint fixes run before Prettier and Oxfmt. Ruff runs before Black when both apply. Node tools use the nearest installed project executable and fall back to PATH. Save actions process eligible files after their edits are saved. If the editor version changes while a tool runs, Sill discards the stale result. Open **File Tool Output** for progress, errors, and ty diagnostics. [Prettier CLI](https://prettier.io/docs/cli/) · [Oxlint editor setup](https://oxc.rs/docs/guide/usage/linter/editors) · [Oxfmt language support](https://oxc.rs/docs/guide/usage/formatter/language-support) · [Ruff formatter](https://docs.astral.sh/ruff/formatter/) · [ty CLI](https://docs.astral.sh/ty/reference/cli/)

| Shortcut | Action |
| --- | --- |
| Ctrl+Space | Show completion suggestions. |
| F1 | Show documentation. You can also hover over a symbol. |
| Ctrl+Shift+Space | Show parameter info |
| F12 / Shift+F12 | Go to Definition / Find Usages |
| F2 | Rename Symbol |
| Cmd/Ctrl+. | Show quick fixes and refactorings |

In trusted projects, Sill starts language servers as you open files and keeps a separate session for each project. It uses configured commands or servers on its executable search path first. When a built-in server is missing, Sill installs it in the background where an installer is available. The bottom status bar shows installation progress and offers **Retry** if setup fails. Code intelligence becomes available automatically when the server starts, even if the file is already open.

Sill reuses managed installations from its local application data directory. npm-based servers require Node.js and npm. On macOS, Sill also looks for an nvm installation when Node.js is absent from its search path. Rust uses rustup to add components to the project’s active toolchain. Dart’s managed language server comes with a local copy of the stable SDK. For a tool you install yourself or a configuration change, choose **Code → Restart Language Servers**.

| Files and projects | Default language server |
| --- | --- |
| Rust and Cargo workspaces | `rust-analyzer` and `rust-src` via rustup |
| Python and Python stubs | `pyright-langserver` from `pyright`. Sill detects a project-local `.venv`. |
| JavaScript, TypeScript, JSX, TSX, Node.js, React, Next.js | `typescript-language-server` and TypeScript |
| Vue and Nuxt | `@vue/language-server` with the TypeScript server and Vue TypeScript plugin |
| Angular, Svelte, Astro | `ngserver` from `@angular/language-server`, `svelteserver` from `svelte-language-server`, `astro-ls` from `@astrojs/language-server`. Use a project with the relevant framework and TypeScript dependencies installed. |
| HTML, CSS, Less, JSON, JSONC | HTML, CSS and JSON servers from `vscode-langservers-extracted` |
| Sass, SCSS, Stylus | `some-sass-language-server` and `stylus-language-server` (from `stylus-lsp`) |
| YAML, TOML, XML, Markdown | `yaml-language-server`, `taplo`, LemMinX (requires Java for the managed version), `marksman` |
| Shell, Dockerfile, GraphQL, SQL | `bash-language-server`, `docker-langserver`, `graphql-lsp`, `sql-language-server`. Schema-aware features depend on the language server configuration. |
| C/C++ and Dart | `clangd` and the Dart SDK's `dart language-server` |
| CoffeeScript, Django templates, Jinja, Pug, Liquid | `coffeesense-language-server`, `djls`, `jinja-lsp`, `pug-lsp` (installed with Go), `theme-check-language-server` (Shopify CLI when managed). Django templates can use `.dj.html`, `.djhtml` or a `templates` folder in a project with `manage.py`. |

To supply a different server, create `sill/language-servers.json` in your user configuration directory. Hover over **Language server settings** in **Code → Language Server** for the full path. The file maps server keys to commands and can associate additional extensions. This example switches Python to BasedPyright and sends `.tmpl` files to Jinja.

```json
{
  "extensions": {
    "tmpl": "jinja"
  },
  "servers": {
    "python": {
      "command": ["basedpyright-langserver", "--stdio"],
      "settings": { "basedpyright": { "analysis": { "typeCheckingMode": "standard" } } }
    }
  }
}
```

Server entries also accept `initializationOptions` and `languageId`. Sill recognizes XSLT/XPath, Haml, Slim, and Chameleon file types for custom server configuration. Those formats require a compatible server you provide. Framework and language-server capabilities vary by tool, including which refactorings, SQL dialects, and types of embedded code they support. Refactoring previews can create, move, or delete regular project files. Save any open file involved in a move or deletion first.

## Convenience features

### Search and navigation

- Select **Saved searches → Save this search** in text, symbol, or type search to keep a query and its filters. Reopen or remove it in that scope. Each project keeps up to 12 saved searches. Replacement text is excluded. Pinned text results show surrounding lines when the Find dock is tall enough.
- In **Problems**, filter by message, path, severity, or inspection and group the results by file, directory, severity, or inspection. **Help → Notification History** keeps the last 100 workspace errors, Git messages, and task events for this window. Filter, copy, or clear them there.
- **Help → Project Health** reports the project index build time and reused directories. Pause or resume automatic indexing, or choose **Rebuild index** to start a fresh scan. Manual searches still work while background indexing is paused. Symbol searches cache declaration names and positions locally for up to 8,192 closed files per index. The editor checks file timestamps and sizes before reuse. Open buffers take precedence.

- **Search Everywhere** and **Quick Open** rank names, path segments, initials, and recent files. The Git scope searches local branches and commits. The Dependencies scope uses symbols returned by the active language server.
- **Pin to Find** keeps text, symbol, and usage results in the Find dock with source preview, next/previous navigation, and rerun. Project search supports open-file, folder, and file-mask filters. Exclude individual replacements before staging them.
- Use **Recent Files**, **Recent Locations**, the edited-only filters, and **Jump to Last Edit** to return to work. Hold Ctrl and press Tab to cycle between tabs and tool windows. Hold Shift to reverse and release Ctrl to switch.
- Find **File Structure**, **Quick Definition**, **Show Usages**, **Related Files**, and **Go to Test / Source** through Find Action. Use **Next Problem**, **Previous Problem**, and **TODO** to jump to findings. File Structure uses language-server symbols where available, with a declaration search fallback. Go to Implementation, code breadcrumbs, usage highlighting, and call and type hierarchies depend on language-server support.
- **Add Bookmark** and **Bookmarks** keep project-specific file and line locations. A numeric mnemonic can be opened with Cmd/Ctrl+Alt+Shift and the digit. **Select In** can reveal an item in the project or system file manager, open it in its associated app, or start a terminal in its folder. **Copy Reference** copies a project-relative file and line.

### Editing and workspace layout

- **Find in Current File** and **Replace in Current File** work on the live buffer. Use **Next** and **Previous** or press Enter and Shift+Enter in the Find field to scroll to the matching text. Search within the selection or use case-sensitive, whole-word, or regex matching. Replace All is one undoable edit.
- **Edit** exposes duplication, line joining, indentation, case changes, selection expansion, and extra carets. **Code** holds line movement, comments, and folding. **Navigate → Navigate in File** includes matching-brace navigation. Additional editor commands are available through **Find Action**. **Show Intentions** opens available fixes with Alt/Option+Enter. **Refactor This** and **Organize Imports** use actions advertised by the active language server and review workspace edits before applying them.
- Use **Insert Live Template / Generate** or **Surround With** for editable templates and Tab-through placeholders. **Complete Statement** and **Toggle Smart Typing** use the editor's language-aware typing rules. **Paste from History** shows recent text copied in this project window. Clear or disable it from its dialog.
- Pin, reorder, preview, move, reopen, or close tabs from the editor and project tree actions. Sill restores open project tabs, positions, splits, editor settings, and dock layout on reopen. Recover unsaved drafts through **Local History**.
- **Toggle Soft Wraps**, **Increase Editor Font Size**, **Toggle High Contrast**, **Distraction-Free View**, and **Restore Layout** are available through Find Action. Resize the bottom dock with Cmd/Ctrl+Alt+Up or Down.
- Open **Edit → Editor Font…**, or search for **Editor Font** in **Find Action**, to preview an installed monospaced font, bundled Hack, or the default [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) and change the size. JetBrains Mono ships under the [SIL Open Font License](assets/fonts/OFL.txt). **Apply** saves the choice for all projects. **Restore Defaults** selects the default family and 14 pt.
- Open **Keymap** to change shortcuts, disable or rebind the double-tap gestures, or select the alternate shortcut preset. Project bindings and **Quick Lists** are stored in `.sill/keymap.json`. **Start or Stop Recording Macro** records editor commands for undoable replay.

### Projects, tasks, and changes

- **Run Anything** searches saved configurations, detected targets, and recent tasks. Choose Run, Debug, or a terminal command. **Run Current File or Test**, **Debug Current File or Test**, **Rerun Last Task**, and **Rerun Failed Tests** respect the project working directory and toolchain. Click source links in output. The Debug dock offers **Run to Cursor** and breakpoint settings where supported.
- Create, preview, rename, move, duplicate, or trash entries from the project tree. Sill previews language-server edits for supported file moves. **New File from Template** offers editable starter content. **New Scratch File** and **Open Scratch File** use application storage outside the tracked project tree.
- Use **Compare with File**, **Compare with Clipboard**, or **Compare with Saved** to review differences. Local History supports labeled checkpoints, recent project changes, and restoring individual hunks. The Commit tool window supports named change groups and selective shelving using Git stashes. **Git Actions**, **Next Changed Hunk**, and **Previous Changed Hunk** keep these workflows accessible from the editor.

For the editor benchmark, run `cargo test --locked measure_rust_edit -- --ignored --nocapture`. In a debug build on a generated Rust file of 15,001 lines, editing the last line took a median 116.6 ms for fresh structure analysis and highlighting and 16.1 ms with cached tokens across seven edits. The benchmark excludes layout and drawing. Rust buffers from 4 KiB to 1 MiB reuse tokens before and after the edit, up to 131,072 tokens per buffer. Reuse resumes only at a newline that both versions tokenize outside a string or block comment.

Run `cargo test --locked measure_incremental_index -- --ignored --nocapture` for the incremental index benchmark. In a debug test on a generated workspace of 2,000 Rust files across 400 subdirectories (about 4.1 MB), the initial build and cache write took 27.6 ms. The median of five reloads was 4.7 ms with all 401 listings reused. A symbol query across those files took 199.7 ms initially, a median of 11.9 ms for five repeats, and 32.7 ms after reopening the index with a saved symbol cache. These timings exclude UI rendering and debounce.

For the inspection view, `cargo test --locked reuses_filtered_findings -- --nocapture` filtered and grouped 2,000 generated findings in 3.75 ms in the debug profile. One hundred unchanged lookups took 13 µs total, excluding rendering.

On an Apple Silicon Mac with a generated workspace of 2,000 files in 40 directories (4.05 MB across Rust, Python, TypeScript, Vue, and JSON), the median fresh filename index took 5.57 ms over seven scans. With a cached index, eleven queries took a median 9.50 ms for Files results and 9.54 ms for All's first filename results. All completed in 90.21 ms with 40 file matches and 250 capped symbol matches. Measurements used the debug test profile and exclude debounce, result delivery, and rendering. Text search in All was disabled.

On the same host class, batched selection geometry took 5.71 ms for 1,000 secondary selections in a generated 5,000-line Rust-like document in the debug test profile. Per-caret projection took 139.40 ms for the same rectangles.

### Large-file editing

Run `cargo test --release --locked editing_matrix -- --ignored --nocapture` to exercise the editor widget and CPU tessellation at 1130 × 750. The test generates distinct numbered lines, warms up for four frames, types 11 characters at the start of the buffer and sends 11 scroll events. These are median frame times in milliseconds on an Apple M2 Max, **before → after** this round of changes. File I/O, native windows and GPU presentation are excluded.

| File | Typing at 2,000 lines | Typing at 20,000 lines | Typing at 50,000 lines | Scrolling at 50,000 lines |
|---|---:|---:|---:|---:|
| Rust | 1.03 → 0.47 | 32.21 → 2.70 | 76.07 → 6.26 | 0.54 → 0.30 |
| TypeScript | 2.42 → 0.21 | 28.83 → 1.55 | 75.04 → 4.03 | 0.73 → 0.29 |
| Python | 3.43 → 0.27 | 38.20 → 1.38 | 94.15 → 3.54 | 0.60 → 0.28 |
| Vue | 3.95 → 0.23 | 45.85 → 1.73 | 113.38 → 4.64 | 0.72 → 0.31 |

These measurements cover ordinary identifier typing. Sill updates token colors and shifts existing line, fold and bracket offsets when it can preserve lexical context. Edits to delimiters, indentation or ambiguous syntax may still require full analysis. Undo history keeps one checkpoint and reversible changes shared between split panes.

For unwrapped files of at least 32 KiB, Sill builds visible text meshes with 1,024 points of extra content on either side. Eligible offscreen ASCII blocks use fixed-width geometry for cursor movement and scrolling. Blocks with non-ASCII text or incompatible font metrics use full layout. Soft wrapping and active accessibility trees also retain full layout.

### Compare macOS renderers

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

## Verify

Run the checks locally from the project root.

```sh
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

### Performance regression checks

Run `scripts/check-performance.sh` on an idle machine. It runs six serial checks on macOS and Linux. The busy-project check requires `python3` on PATH and temporary space for 100,000 files. Run it alone with `cargo test --locked measure_busy_project -- --ignored --nocapture --test-threads=1`.

The fixture restores 50 tabs with 2,000 lines each across Rust and Python files. Startup covers project opening, session restoration and the first headless editor frame. After two terminals and two local language-server fixtures start, a fresh background index scan starts with each interaction test. The table reports the slowest of the three scans. The fixtures handle protocol traffic and publish empty diagnostics. Each interaction samples 50 frames including UI layout and tessellation, excluding GPU presentation.

| Workload | macOS debug run | Regression limit |
| --- | ---: | ---: |
| Project startup | 68.3 ms | 2 s |
| Index 100,000 files | 154.3 ms | 5 s |
| Typing, p95 | 5.80 ms | 40 ms |
| Scrolling, p95 | 3.27 ms | 25 ms |
| Tab switch, p95 | 41.38 ms | 125 ms |

On a macOS debug build, a 1,500,000-byte Rust fixture with 30,000 lines took 1.67 ms to index line boundaries and 747 ms for full structure analysis. The headless workspace benchmark with 100 Rust files and 12 open tabs averaged 2.36–2.58 ms per frame across four batches of 100 frames. Run `cargo test --locked native_event_refreshes_project_index -- --ignored` where native filesystem events are available.

Run `cargo test --locked background_open_timing -- --ignored --nocapture` to compare synchronous file loading with background submission and completion. In a macOS debug build, 11 local Rust files of 1,485,000 bytes each took a median 9.71 ms to load synchronously. Submitting an open took 0.027 ms on the calling thread, with completion after 10.03 ms. This measures warm filesystem reads and decoding, excluding layout and rendering.

Run `cargo test --locked measure_background_save_all -- --ignored --nocapture` to measure Save All. In a macOS debug build, seven batches of 32 Rust files with 2,400 lines each took a median 159 ms synchronously. Submitting a background batch took 0.43 ms on the calling thread and completion took 160 ms overall. These timings exclude rendering, formatting and Local History.

### Integration checks

Run `cargo test --locked history_loads_older_commits_and_caps_the_graph -- --nocapture` to check Git Log pagination. In a debug test on Apple Silicon with a 1,005-commit linear fixture, the Git queries and graph layout took about 61 ms for 200 rows and 69 ms for 1,000 rows.

On macOS or Linux, install the Rust, Python, TypeScript, Vue, and VS Code HTML language servers, plus `vue` alongside the Vue server. With those tools on your search path, run `cargo test --locked real_servers_complete_navigate_refactor_and_report_problems -- --ignored` to exercise code intelligence against real servers.

Run `cargo test --locked real_vue_server_resolves_component_usages_and_template_types -- --ignored` to check Vue component navigation and template typing with the Vue and TypeScript servers.

Run `cargo test --locked real_vue_server_opens_nuxt_composable_definitions -- --ignored` with the same servers to check jumps to Nuxt composable source from Vue and TypeScript.

With `vscode-css-language-server` on your search path, run `cargo test --locked real_css_server_completes_properties_reports_problems_and_formats -- --ignored` to verify CSS completion, diagnostics, and formatting against the real server.

On macOS or Linux, put `oxlint` and `oxfmt` on PATH and run `cargo test --locked real_oxc_tools_fix_and_format_the_editor_buffer -- --ignored` to verify Reformat Code and save actions against both tools.

To exercise automatic installation on macOS or Linux, leave the Vue and TypeScript server executables off `PATH` and make npm available. Set `SILL_LANGUAGE_SERVER_DIR` to a new absolute directory and `SILL_VUE_TEST_NODE_MODULES` to an existing absolute `node_modules` directory containing `vue` and `typescript` for the project fixture. Run `cargo test --locked real_vue_installs_missing_servers_when_opening_a_file -- --ignored`. Use a second empty server directory with `cargo test --locked real_vue_adds_plugin_to_running_typescript -- --ignored` to try opening TypeScript first.

With `pytest` and `coverage` installed in a Python environment, set `SILL_PYTEST_PYTHON` to that environment’s Python executable and run `cargo test --locked pytest_reports_failures_reruns_parameters_and_steps_in_the_debugger -- --ignored` to verify test results against real pytest.

With the same interpreter, run `cargo test --locked real_pytest_commit_threshold_blocks_low_coverage -- --ignored` to check both a rejected and a passing coverage threshold in a temporary Git repository.

Set `SILL_PYTEST_PYTHON` to an interpreter with pytest and run `cargo test --locked real_pytest_reruns_on_save -- --ignored` to exercise the Test dock through a failing run, a saved correction, and an automatic passing rerun.

With uv, Python 3.13, and pytest available in the uv cache, run `cargo test --locked real_uv -- --ignored` to exercise initialization, workspace membership, locking, and dependency changes. Set `SILL_PYTEST_PYTHON` to a Python with pytest and Sanic to run `real_pytest_pauses_at_the_failed_assertion`, `real_python_console_executes_editor_code_in_one_session`, and `real_sanic_runs_the_project_configuration_and_serves_a_route` with `cargo test --locked <name> -- --ignored`. Set `SILL_PYTHON_REFACTOR_TEST` to a Python with Rope for `real_rope_previews_moving_a_function_and_preserves_open_edits`. Set `SILL_DEBUGPY_PYTHON` to a Python with debugpy for `real_debugpy_follows_a_python_subprocess`. The Sanic and debugpy tests need loopback sockets, and the console test needs a local PTY.


On macOS or Linux, install Jest, Vitest, and `@vitest/coverage-v8` in a temporary project. Set `SILL_TEST_NODE_MODULES` to its absolute `node_modules` path and run `cargo test --locked real_jest_and_vitest_navigate_rerun_and_report_coverage -- --ignored` to exercise test navigation, failed-test reruns, and coverage.

With `cargo-nextest` on your search path, run `cargo test --locked real_nextest_reruns_only_the_failed_binary_when_test_names_match -- --ignored` to verify that Sill scopes reruns to the failed Nextest binary.

Set `SILL_JS_DEBUG_ADAPTER` to the standalone js-debug server script and run `cargo test --locked real_js_debug_hits_node_breakpoint_and_shows_watch -- --ignored` to verify breakpoint hits, watches, and session exit through the real Node adapter. The test needs local loopback access.
