# Sill user guide

[Back to Sill](../README.md) · [Build from source](../README.md#build-from-source) · [Alpha limitations](#alpha-limitations)

| What do you want to do? | Start here |
| --- | --- |
| Open a project | [Launch Sill](#open-sill) · [Project trust](#work-in-a-project) · [Find commands](#find-commands) |
| Work with files | [Navigate the workspace](#navigate-the-workspace) · [Large files](#view-large-files) · [Save and recover edits](#saving-and-recovery) |
| Customize Sill | [Workspace menus](workspace.md) · [Layout](workspace.md#layout-and-tool-windows) · [Templates and settings profiles](#file-templates-and-settings-profiles) |
| Find and change code | [Search Everywhere](search-and-editing.md) · [Review replacements](search-and-editing.md#review-replacements) · [Refactor code](workspace.md#source-refactorings) |
| Run a project | [Configure tasks](run-and-debug.md#configure-tasks) · [Debug applications](run-and-debug.md#debug-applications) · [Run tests and review results](run-and-debug.md#test-navigation-and-results) |
| Set up language tools | [Supported languages](language-tools.md) · [Language servers](language-tools.md#language-servers) · [Format files](language-tools.md#file-formatting) |
| Review changes | [Git, Terminal, and Local History](git.md) · [Code review and CI](git.md#code-review-and-ci) |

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

## Alpha limitations

Use version control or backups while evaluating the alpha. [Report issues](https://github.com/KevinvOosterhout/Sill/issues) with your OS, revision and steps to reproduce. Remove credentials and private project content from reports. Advanced tools depend on local executables and can vary by platform.

- Treat remote deployment, debugger adapters and language-server refactorings as experimental. Check the target paths and review changes on a disposable branch. If a tool is missing, use the project terminal or run the tool directly with the project's environment.
- Windows and Linux need working OpenGL drivers. On Wayland the launcher stays open. If a project window fails to appear, try an X11 session.
- The alpha may lack a verified publisher signature. Check the filename and warnings in the release notes before installing. Maintainers can follow the [packaging and verification guide](../RELEASING.md).
