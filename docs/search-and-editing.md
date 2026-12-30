# Search and editing

[User guide](user-guide.md) · [Review replacements](#review-replacements) · [Alternate shortcuts](#alternate-shortcuts) · [Search and navigation](#search-and-navigation) · [Editing and workspace layout](#editing-and-workspace-layout)

Double-tap **Shift** or choose **Search Everywhere** from the toolbar or Navigate menu. Start typing to see matching files, folders, symbols and actions together in **All**. Use ↑ and ↓ to select a result, then press **Enter** to open it or **Esc** to return to the editor.

![Search Everywhere showing files and symbols matching “route”, with route.ts selected](screenshots/search-everywhere.png)

- Clear the query to see recent files. Enable **Include text matches** to add project text. Ctrl+Page Up and Ctrl+Page Down change scopes and keep your query. Tab reaches the palette controls. Symbol search recognizes declarations in Rust, Python, JavaScript, TypeScript, and Vue, including files that are closed.
- Open **Help → Project Health** or click **Health** to inspect the current Git branch, tool paths, configuration errors, language server status, and index coverage. Use **Restart language servers** or **Rebuild index** to retry. Under **Search exclusions**, enter one project-relative folder per line, then choose **Apply exclusions**. These exclusions apply to Quick Open and project search in this workspace.
- Quick Open and Search Everywhere cache directory names and modification times under the system cache directory in `sill/search`. The active project batches filesystem events and reuses unchanged directory listings. It also checks for missed changes every minute, or every five seconds when the watcher is unavailable. Symbol queries reuse parsed declarations for unchanged files in memory. Open documents use their current text. The project index is limited to 8,192 folders and 120,000 entries. Check the skipped and limited indicators when a search seems incomplete.
- Use **Navigate → Go to Route or Endpoint…** to find Nuxt pages, server routes, and common Python HTTP decorators. Place the caret inside a quoted path such as `'/api/orders/15'` to start with matching routes, including dynamic segments.
- Enable **Preferences → Editor Display → Keep block headers visible while scrolling** to pin the innermost enclosing fold header. Move the pointer over it to see the underlying text.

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

## Review replacements

1. Press Cmd/Ctrl+Shift+R for **Replace in Files**. Enter the query and replacement. Regex replacements accept `$1` and `${name}`. Choose **Review Selected…** for one match or review the included matches once the search completes.
2. Select a file in the folder list or use Alt+↑/↓. Check entire files or individual changes, even when several matches share a line. **Exclude all** lets you start with an empty selection.
3. Switch between the unified diff and **Side by side**. Each change shows an independent excerpt with surrounding text. ↵ marks a line break and … marks a shortened match or replacement. Use F7 and Shift+F7 to move between changes and Alt+Enter to toggle the active one.
4. Check the selected file, match and line counts and the undo and recovery summary. **Apply Replacements** rechecks the files before editing the buffers. The usual save behavior applies. **Cancel** returns to the search without applying replacements.

If a file changes during review, select it and choose **Refresh file**. Sill rescans that file and starts its matches unchecked, keeping your other selections. A clean tab can reload from disk. Resolve conflicting unsaved edits before retrying, or exclude the file. To undo an applied batch, use **Edit → Revert Last Multi-File Text Edit** while its buffers are still open and unchanged.

## Alternate shortcuts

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

## Search and navigation

- Select **Saved searches → Save this search** in text, symbol, or type search to keep a query and its filters. Reopen or remove it in that scope. Each project keeps up to 12 saved searches. Replacement text is excluded. Pinned text results show surrounding lines when the Find dock is tall enough.
- In **Problems**, filter by message, path, severity, or inspection and group the results by file, directory, severity, or inspection. **Help → Notification History** keeps the last 100 workspace errors, Git messages, and task events for this window. Filter, copy, or clear them there.
- **Help → Project Health** reports the project index build time and reused directories. Pause or resume automatic indexing, or choose **Rebuild index** to start a fresh scan. Manual searches still work while background indexing is paused. Symbol searches cache declaration names and positions locally for up to 8,192 closed files per index. The editor checks file timestamps and sizes before reuse. Open buffers take precedence.

- **Search Everywhere** and **Quick Open** rank names, path segments, initials, and recent files. The Git scope searches local branches and commits. The Dependencies scope uses symbols returned by the active language server.
- **Pin to Find** keeps text, symbol, and usage results in the Find dock with source preview, next/previous navigation, and rerun. Project search supports open-file, folder, and file-mask filters. Exclude individual replacements before staging them.
- Use **Recent Files**, **Recent Locations**, the edited-only filters, and **Jump to Last Edit** to return to work. Hold Ctrl and press Tab to cycle between tabs and tool windows. Hold Shift to reverse and release Ctrl to switch.
- Find **File Structure**, **Quick Definition**, **Show Usages**, **Related Files**, and **Go to Test / Source** through Find Action. Use **Next Problem**, **Previous Problem**, and **TODO** to jump to findings. File Structure uses language-server symbols where available, with a declaration search fallback. Go to Implementation, code breadcrumbs, usage highlighting, and call and type hierarchies depend on language-server support.
- **Add Bookmark** and **Bookmarks** keep project-specific file and line locations. A numeric mnemonic can be opened with Cmd/Ctrl+Alt+Shift and the digit. **Select In** can reveal an item in the project or system file manager, open it in its associated app, or start a terminal in its folder. **Copy Reference** copies a project-relative file and line.

## Editing and workspace layout

- **Find in Current File** and **Replace in Current File** work on the live buffer. Use **Next** and **Previous** or press Enter and Shift+Enter in the Find field to scroll to the matching text. Search within the selection or use case-sensitive, whole-word, or regex matching. Replace All is one undoable edit.
- **Edit** exposes duplication, line joining, indentation, case changes, selection expansion, and extra carets. **Code** holds line movement, comments, and folding. **Navigate → Navigate in File** includes matching-brace navigation. Additional editor commands are available through **Find Action**. **Show Intentions** opens available fixes with Alt/Option+Enter. **Refactor This** and **Organize Imports** use actions advertised by the active language server and review workspace edits before applying them.
- Use **Insert Live Template / Generate** or **Surround With** for editable templates and Tab-through placeholders. **Complete Statement** and **Toggle Smart Typing** use the editor's language-aware typing rules. **Paste from History** shows recent text copied in this project window. Clear or disable it from its dialog.
- Pin, reorder, preview, move, reopen, or close tabs from the editor and project tree actions. Sill restores open project tabs, positions, splits, editor settings, and dock layout on reopen. Recover unsaved drafts through **Local History**.
- **Toggle Soft Wraps**, **Increase Editor Font Size**, **Toggle High Contrast**, **Distraction-Free View**, and **Restore Layout** are available through Find Action. Resize the bottom dock with Cmd/Ctrl+Alt+Up or Down.
- Open **Edit → Editor Font…**, or search for **Editor Font** in **Find Action**, to preview an installed monospaced font, bundled Hack, or the default [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) and change the size. JetBrains Mono ships under the [SIL Open Font License](../assets/fonts/OFL.txt). **Apply** saves the choice for all projects. **Restore Defaults** selects the default family and 14 pt.
- Open **Keymap** to change shortcuts, disable or rebind the double-tap gestures, or select the alternate shortcut preset. Project bindings and **Quick Lists** are stored in `.sill/keymap.json`. **Start or Stop Recording Macro** records editor commands for undoable replay.
