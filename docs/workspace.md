# Workspace menus

[User guide](user-guide.md) · [Python projects](#python-projects-with-uv) · [Refactoring](#source-refactorings) · [Deployment](#deployment)

The menu bar includes **File**, **Edit**, **View**, **Navigate**, **Code**, **Refactor**, **Build**, **Run**, **Tools**, **Git**, **Window**, and **Help**. On macOS, these appear in the system menu bar and act on the focused project window. Use **Sill → Quit Sill** or Cmd+Q to quit. Windows and Linux show the menus inside each project window, with **More Actions** available when a menu exceeds the window height. Search from **Navigate → Search Everywhere** or **Help → Find Action…**. Menu shortcuts follow the project’s active keymap.

Actions can be disabled when they need a file, project, tool, or active session.

## Projects and file properties

**File → New** creates projects and scratch buffers. **New Project from Existing Files…** opens a directory in its own workspace, and **Attach Project…** adds a separate browser to the current Project pane. **Close All Projects** and **Close Other Projects** use each affected workspace’s close confirmation. In **Preferences → New Projects**, set defaults and run configuration templates to use when creating a project.

**File Properties** changes encoding, byte order mark, line separators, read-only permissions, and language associations. Encoding and line separator conversions stay in the editor until you save. **Local History → Show History for Selection…** filters revision comparisons to changes affecting the selected lines. **Export** generates a self-contained HTML document from the chosen open files or selected text. **Print…** opens that source in the system browser’s print preview.

## Deployment

Open **Tools → Deployment → Configuration…** to define a known SSH host or alias, optional user, port, remote root, and default target for the project. File transfers use OpenSSH SFTP with host-key verification and your SSH keys or agent. Uploads send saved files. Downloads of existing text files open a review and can be applied as unsaved editor edits. **File Transfer** shows output and the Stop control.

Subtree sync uses rsync over SSH. Review its dry run before applying. Upload sync can replace changed remote files, and download sync fills missing local files. Automatic Upload requires enabling it in the current project window and sends saved files to the reviewed default target.

## Layout and tool windows

**View → Appearance** controls the toolbar, navigation bar, status bar, and tool window bars. On Windows and Linux it also controls the in-window menu bar. Use **Window → Layouts** to save or restore the current project layout. The active tool window can be docked, auto-hidden, floated, or opened in a separate window. Terminal tabs support pinning, grouped selection, and two panes. **Show Hidden Tabs** lists editor tabs clipped by the tab strip. On macOS, **Window** includes project window tab grouping and a command to move the focused project to the built-in display.

Project, Commit, and Cargo widths are saved per project and with named layouts. Drag a sidebar edge to see its width in points. Double-click the Project title to hide the panel. In Project options, turn on **Compact single-folder paths** to combine expanded paths or **Nest tests and source maps** to group related files. The Project panel accepts new names and renames inline. Press Enter to submit or Escape to cancel. Drag a file or directory over another folder to highlight it, then drop to review the move before confirming.

## Appearance and View tool windows

**View → Appearance** offers Presentation mode, Zen mode, compact controls, and a Presentation Assistant that displays invoked actions and shortcuts. The project keeps its previous layout when exiting a focus mode. **Status Bar Widgets** controls individual indicators and offers shortcuts into their settings and tools. Provider indicators report project-local state when available. The grid and aggregate widgets use CSV and TSV cells, and the Claude widget reads local project usage records when present.

**View → Bidi Text Base Direction** previews the active buffer using content-based, left-to-right, or right-to-left base direction. The preview follows the source and copies its logical order. [Unicode Bidirectional Algorithm](https://unicode.org/reports/tr9/)

**View → Tool Windows** opens project tools for Codex, local and Git-backed settings history, SQLite, GitLab merge requests, deployment, and npm, Gulp, and Grunt. SQLite queries are read-only, and Database Changes compares schemas against another database or Git’s saved revision. Merge Requests uses the authenticated `glab` CLI, and Gulp and Grunt discovery uses the project CLI installations. **Settings History** shows local changes and Git commits for project settings. [SQLite CLI](https://www.sqlite.org/cli.html) · [GitLab CLI](https://docs.gitlab.com/cli/mr/list/)

**Figma Layers** browses a design hierarchy and **Figma Inspect** displays the selected layer’s bounds, styles, and layout properties. Enter a Figma design link and a file-content read token, which stays in the project window’s session. **Jupyter Variables** inspects a live Python notebook kernel. **Data View** samples supported tables and collections, and **Plots** displays saved or produced PNG and JPEG outputs. Python Console, Python Packages, and Python Process Output use the project interpreter and task or debugger output. [Figma file endpoints](https://developers.figma.com/docs/rest-api/file-endpoints/)

## Reports and developer integrations

**Help → Diagnostic Tools → Activity Monitor…** shows index status, cached symbols, editor memory, running tools and peak process memory on macOS and Linux. Pause or rebuild the index, suspend language tools or stop individual tasks here. **Collect Troubleshooting Information** previews a JSON report for you to copy. It includes counts, permissions and recent event categories and ages. It excludes paths, messages, command lines and environment values.

**Run** imports JUnit and Valgrind XML reports and imports or exports LCOV coverage. **Rebuild Project** cleans and rebuilds the selected Cargo build configuration. CPU profiling uses Xcode Instruments on macOS and perf on Linux. Debugger actions such as **Jump to Line**, **Reset Frame**, and single-thread resume become available when the adapter advertises the relevant capability. **Attach to an Unstarted Process** uses LLDB’s wait-for-launch option. [Debug Adapter Protocol](https://microsoft.github.io/debug-adapter-protocol/overview.html) · [LLDB attach settings](https://lldb.llvm.org/use/lldbdap.html#attach-configurations)

**Tools → HTTP Client** creates request files, imports cURL or Postman requests, and shows project request history. Public variables are in the project’s `http-client.env.json`. Private variables are stored in Sill’s data directory for that project. **Open SARIF Report…** opens a local report and jumps to matching project sources. **Show MCP Tools** lists tools advertised by a local stdio server from the project’s `.mcp.json` after you select **List Tools**. **Ask Agent** opens a review before starting a local Codex CLI session.

**Code** and **Refactor** offer language-specific actions from the active language server. Python refactors such as **Change Signature** and **Invert Boolean** require Pyrefly. Set the Python server command to `["pyrefly", "lsp"]` in the language server configuration. Change Signature supports reordering or removing parameters and updating call sites. [Pyrefly IDE features](https://pyrefly.org/en/docs/IDE-features/)

## Services, project templates, and external tools

**Tools → Services** generates a new `.devcontainer/devcontainer.json`, manages local backend preferences, and shows containers for the active project. Start a configured dev container or open its shell from the dialog. Docker connections can use saved Docker contexts, and **Connections From Contexts** can import selected contexts into the project. Test the connection before use. Registry profiles open an interactive CLI login so credentials go through Docker or Podman’s normal login flow. Dev container start and shell actions require the Dev Container CLI and a reachable engine.

**Save Project as Template…** captures saved project files, directory structure, and reusable settings, including Sill configurations. The snapshot skips symbolic links, generated folders, version-control metadata, and common credential files. **Manage Project Templates…** lists templates and can create a project in a new folder or remove a saved template. The same browser is available from **File → New → Project from Template…**. Atomic creation of a template-based project uses the macOS and Linux directory move support.

**Open Figma** opens a Figma design link or your Figma files in the system browser. **HTTP Client → OpenAPI/Swagger Specification…** turns selected operations from a local OpenAPI 3 or Swagger 2 file into a new request file. Load the specification, choose endpoints, and review the generated requests before creating the file. JSON works directly. YAML uses Ruby’s YAML parser.

**Tools → Rust → Show MIR For LLVM Evaluation** compiles the chosen Cargo target and opens its MIR and LLVM IR in two preview tabs. It uses the project toolchain and existing Cargo lockfile. [Rust compiler output options](https://doc.rust-lang.org/rustc/command-line-arguments.html#option-emit)

## Python dependencies

Open **Tools → Check Python Dependencies…** and choose **Check PyPI** to review the manifest nearest the active file, or the project root’s manifest. Sill includes project, optional, build, and dependency-group requirements and uv’s legacy dev dependencies. The check uses `curl` to look up package names on public PyPI and shows the latest stable release that has a non-yanked distribution. Direct references and dependencies with a project-defined source are skipped. Legacy Poetry tables require manual review.

Select the proposed requirement edits and choose **Apply Selected** to open them in the editor. Review and save `pyproject.toml`, then use your package manager to resolve and install the changes. For uv, use **Tools → uv Project and Dependencies… → Sync**. [PyPI JSON API](https://docs.pypi.org/api/json/) · [PyPA dependency specifiers](https://packaging.python.org/en/latest/specifications/dependency-specifiers/)

## Python projects with uv

Open **Tools → uv Project and Dependencies…** or use the same action from **Python Interpreter…**. Enter `.` for the project root or a folder relative to it. **Initialize** creates a minimal `pyproject.toml`, and can add a new folder to the root uv workspace. **Sync** updates the project's lock and environment, **Sync Locked** requires a current lockfile, and **Dependency Tree** reads the existing lock. Both sync actions keep unrelated packages already installed in the environment. **Workspace Members** uses uv workspace metadata to choose a member after the initial sync. The root can sync all members, or you can sync one selected member. Enter a requirement to **Add** or a package name to **Remove**. Check **Development dependency** to use uv's dev group. The optional Python version or executable applies to initialization and sync. Save open manifest and lockfile edits before applying uv changes. Sill detects a synced `.venv` automatically. From a Python import, **Add Python Import Dependency with uv…** prefills the import name for review. Change it when the distribution name differs. [uv project synchronization](https://docs.astral.sh/uv/concepts/projects/sync/) · [uv workspaces](https://docs.astral.sh/uv/concepts/workspaces/)

## Python and remote notebooks

**Python or Debug Console** opens either the selected Python interpreter in a project terminal or an evaluation console for the paused debugger’s selected stack frame. **Tools → Execute Selection or Line in Python Console** sends selected code, or the line at the caret, to the same project console. Results and variables are available to later commands. Use Tab for completion when the interpreter provides readline. **Manage Python Packages…** and **Run manage.py Task…** open the project package and Django tools. **Create setup.py** reviews a new setuptools file, and **Run setup.py Task** runs a selected command in the project environment. **Sphinx Quickstart** uses Sphinx from that interpreter and previews files before creating the documentation folder on macOS and Linux.

**Add Jupyter Connection…** takes a Jupyter server URL and access token. **Connect to Server…** browses notebooks and imports selected copies into the current project. Connection credentials stay in the current project window’s memory. **Open CProfile Snapshot…** uses the project interpreter’s `pstats` module to open and sort recorded profile statistics. [Jupyter Server API](https://jupyter-server.readthedocs.io/en/stable/developers/rest-api.html)

## Source refactorings

Use **Refactor** or **Find Action** from a matching source file. **Review Changes** opens the proposed diff before Sill applies it. Save the resulting editor buffers when you are ready.

In a language-server review, select a file to inspect its diff and use the checkboxes to limit the edit. Review related changes together. Rename warns about matching declarations in the current file up to 256 KiB. **Change Signature** and **Safe Delete** depend on actions offered by the language server.

Multi-file language-server code actions also open a review. Switch on **Side by side** to compare versions or use **Previous hunk** and **Next hunk** to move between changes. Resolve read-only or changed files before retrying, or exclude them when the review allows it. [Replace in Files](search-and-editing.md#review-replacements) also supports selecting individual matches.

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

## Code generation and dependency inspection

**Code → Generate…** offers constructors, field accessors, TypeScript member implementations, method delegation, and Python test files. Place the caret on the declaration or select the fields to generate from. Rust generation supports named records. JavaScript and TypeScript generation uses Node.js and the project’s TypeScript package. Python tests use pytest or unittest and start with a failing test that you can fill in.

The same menu generates shell loops, Jasmine suites, specs and hooks, QUnit tests and hooks, Markdown links, images, tables and a refreshable table of contents, and XML tags. Use an empty line for block generators or select complete shell lines to wrap in a loop. HTML column insertion fills every row in an explicitly closed rectangular table. Tables with row spans, column spans, or column groups require manual editing.

**Code → Fix Open Python Files…** previews safe Ruff fixes across open Python buffers. **Code → Apply Ruff Fixes…** reviews safe Ruff fixes for the active Python buffer using project configuration. Install Ruff on the search path or in the selected Python environment. **Code → Inject Shell Script in GitLab CI/CD** toggles shell highlighting for script sections in the active GitLab YAML file. [GitLab script syntax](https://docs.gitlab.com/ci/yaml/script/)

**Code → Analyze Code → Vulnerable Dependencies…** finds a saved package lockfile for the active package or its workspace. The audit uses npm, pnpm, Yarn, or Bun and displays the command’s advisory output. Running it sends package and version information to the configured registry. [npm audit](https://docs.npmjs.com/cli/commands/npm-audit/), [Yarn audit](https://yarnpkg.com/cli/npm/audit), [Bun audit](https://bun.com/docs/pm/cli/audit)

## Python, notebook, and XML refactorings

**Refactor → Extract/Introduce** can extract supported Python selections into a function or make a value inside an instance method an attribute. Review the proposed change to the active buffer before applying it.

**Refactor → Convert to Jupyter Notebook** creates a sibling notebook from a Python script, and **Convert to Python File** creates a sibling script from a Python notebook. The original source stays available. **Export Notebook As…** uses the project interpreter’s nbconvert exporters for Markdown, PDF, HTML, ASCII Doc, custom templates, LaTeX, Qt PDF, Qt PNG, reStructuredText, executable script, Reveal.js slides, and Web PDF. Review the generated files before saving them. PDF, Qt, and browser-based exports can require additional renderer tools, and custom templates must be installed locally.

**Refactor → Move Python Class or Function…** moves a top-level declaration to an existing project-relative `.py` module. Place the caret on the declaration line and review the edits to the source, destination, and affected imports and usages. Install Rope in the project interpreter, for example with `uv add --dev rope`. Sill prepares the change against a temporary snapshot that includes open edits and applies it through Refactoring Preview.

**Convert to Python Package** moves a saved module into a new package initializer. **Convert to Python Module** moves a saved initializer from a package with no other files into a sibling module. The review shows the move and any relative-import changes.

**Refactor → XML Refactorings** opens operations on the element or attribute at the caret. Rename, remove, wrap, unwrap, change values, convert between elements and attributes, and move attributes between adjacent levels of the tree. Each operation targets the active XML source and checks that the result remains well formed.
