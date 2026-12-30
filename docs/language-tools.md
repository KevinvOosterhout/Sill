# Language tools

[User guide](user-guide.md) · [Code intelligence](#code-intelligence) · [Developer tools](#developer-tools) · [File formatting](#file-formatting) · [Language servers](#language-servers)

- **Dotenv** — Sill highlights variable names, assignments, values, and comments in `.env`, `.env.*`, and `*.env` files. For other names, choose **File → File Properties → Associate with File Type…** and select **Dotenv**.
- **JavaScript, TypeScript, and JSON** — JavaScript and TypeScript highlight template expressions, regular expressions, and numeric literals. TypeScript also highlights its own keywords and type declarations. JSON and JSONC distinguish keys, values, and string escapes.
- **Markdown** — Open a `.md` or `.markdown` file to highlight headings, emphasis, links, lists, block quotes, tables, code spans and blocks, and HTML comments with the active editor theme. For other file extensions, choose **File → Associate File Type… → Markdown**.
- **Python** — Open **Python Interpreter…** from the project menu or click the interpreter indicator in the status bar. Select a detected interpreter, enter an executable path, or create a virtual environment in a new project folder using an installed Python. Sill remembers the selection per project and uses it for Python language analysis and tasks that use the project interpreter. **Automatic** uses the project’s `.venv` when available.
- **Vue and Nuxt** — CSS in Vue `<style>` blocks uses the same syntax highlighting as `.css` files, including scoped styles and CSS modules. With the Vue and TypeScript language servers running, use **Go to Definition** on a component tag or an auto-imported composable. Nuxt generates the auto-import types when you run `nuxt prepare` or start the dev server. Use **Find Usages** on a component. Template expressions and props support completion, hover types, diagnostics, and **Go to Type Definition**. [Vue SFC CSS features](https://vuejs.org/api/sfc-css-features), [Nuxt composable types](https://nuxt.com/docs/4.x/directory-structure/app/composables#types)
- **CSS** — Open a `.css` file or choose **File → New → Stylesheet…**. The editor highlights selectors, declarations, and values, indents with two spaces, and supports folding and `/* … */` comments through the Code menu. The CSS language server enables property and value completion, hover documentation, diagnostics, **File Structure**, and **Reformat Code**. After completing a property or function, type at the inserted caret or press Tab to advance through its placeholders.
- **XML** — Sill highlights tags, attributes, entity references, comments, CDATA, and declarations in XML, XHTML, XSD, XSL, XSLT, DTD, SVG, plist, FXML, RSS, and Atom files. For other extensions, choose **File → File Properties → Associate with File Type…** and select **XML**.
- **Dockerfile** — Sill shows a Dockerfile icon and highlights `Dockerfile`, `Containerfile`, and variants such as `Dockerfile.dev` and `build.dockerfile`. For other names, open **Associate with File Type…** from the File menu and select **Dockerfile** to apply highlighting and the editor tab icon.
- **Rust** — Click **Cargo** in the left rail to browse workspace packages and targets. Click a package manifest or target name to open its source. Use the action next to a target to run, test, check, or benchmark it. **Check**, **Rustfmt**, and **Clippy** run across the workspace and report output in the task dock. Install the Rustfmt and Clippy components with `rustup component add rustfmt clippy`.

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

## File formatting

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

## Language servers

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
