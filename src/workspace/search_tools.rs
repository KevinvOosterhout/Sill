use super::{Workspace, WorkspaceAction};
use crate::theme::{self, dialog};
use crate::{
    editing::EditorCommand,
    modifier_gesture::{Gesture, ModifierGesture},
};
use eframe::egui::{self, Key, KeyboardShortcut, Modifiers as M};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

const MAX_CONFIG: u64 = 256 * 1024;
const MAX_MACRO: usize = 100;
const MAX_SAVED_MACROS: usize = 32;
const MAX_LISTS: usize = 24;
const MAX_LIST_ACTIONS: usize = 40;
type Spec = (&'static str, &'static str, WorkspaceAction);
type LoadedSettings = (Option<Vec<u8>>, Result<Settings, serde_json::Error>);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Binding {
    first: KeyboardShortcut,
    second: Option<KeyboardShortcut>,
}

#[derive(Clone, Copy)]
struct BoundAction {
    name: &'static str,
    action: WorkspaceAction,
    binding: Binding,
}

#[derive(Clone, Copy)]
struct PendingChord {
    first: KeyboardShortcut,
    expires: f64,
    focus: Option<egui::Id>,
}

#[derive(Clone, Copy)]
struct ShortcutPress {
    key: Key,
    physical: Option<Key>,
    modifiers: M,
    repeat: bool,
}

impl ShortcutPress {
    fn from_event(event: &egui::Event, current_modifiers: M) -> Option<Self> {
        let (key, physical, modifiers, repeat) = match event {
            egui::Event::Key {
                key,
                physical_key,
                modifiers,
                pressed: true,
                repeat,
            } => (*key, *physical_key, *modifiers, *repeat),
            // egui-winit turns Command+C/X/V into clipboard events, even when
            // Shift or Alt is held. Recover the key for assigned shortcuts.
            egui::Event::Copy if current_modifiers.command => {
                (Key::C, None, current_modifiers, false)
            }
            egui::Event::Cut if current_modifiers.command => {
                (Key::X, None, current_modifiers, false)
            }
            egui::Event::Paste(_) if current_modifiers.command => {
                (Key::V, None, current_modifiers, false)
            }
            _ => return None,
        };
        let modifiers = if modifiers.command && !modifiers.ctrl && !modifiers.mac_cmd {
            modifiers
                | if cfg!(target_os = "macos") {
                    M::MAC_CMD
                } else {
                    M::CTRL
                }
        } else {
            modifiers
        };
        Some(Self {
            key,
            physical,
            modifiers,
            repeat,
        })
    }

    fn matches(self, binding: KeyboardShortcut) -> bool {
        self.modifiers.matches_exact(binding.modifiers)
            && (self.key == binding.logical_key
                || (self.physical == Some(binding.logical_key)
                    && ((cfg!(target_os = "macos") && self.modifiers.alt)
                        || (self.modifiers.shift
                            && !binding
                                .logical_key
                                .name()
                                .chars()
                                .any(char::is_alphanumeric)))))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    OpenKeymap,
    OpenQuickLists,
    RecordMacro,
    ReplayMacro,
}

pub(super) const ACTIONS: &[Spec] = &[
    (
        "Keymap…",
        "",
        WorkspaceAction::SearchTool(Action::OpenKeymap),
    ),
    (
        "Quick Lists…",
        "",
        WorkspaceAction::SearchTool(Action::OpenQuickLists),
    ),
    (
        "Start or Stop Recording Macro",
        "",
        WorkspaceAction::SearchTool(Action::RecordMacro),
    ),
    (
        "Replay Keyboard Macro",
        "",
        WorkspaceAction::SearchTool(Action::ReplayMacro),
    ),
];

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Settings {
    search: Option<ModifierGesture>,
    run: Option<ModifierGesture>,
    alternate_shortcuts: bool,
    overrides: BTreeMap<String, String>,
    quick_lists: BTreeMap<String, Vec<String>>,
    macros: BTreeMap<String, Vec<EditorCommand>>,
}

impl Settings {
    pub(super) fn summary(&self) -> String {
        format!(
            "{} overrides, {} quick lists, {} macros.",
            self.overrides.len(),
            self.quick_lists.len(),
            self.macros.len()
        )
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            search: Some(ModifierGesture::Shift),
            run: Some(ModifierGesture::Control),
            alternate_shortcuts: false,
            overrides: BTreeMap::new(),
            quick_lists: BTreeMap::new(),
            macros: BTreeMap::new(),
        }
    }
}

fn read_settings(bytes: &[u8]) -> serde_json::Result<Settings> {
    let mut fields: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(bytes)?;
    if !fields.contains_key("alternate_shortcuts") {
        // Earlier keymap files stored the preset as their only top-level boolean.
        let mut presets = fields.values().filter_map(serde_json::Value::as_bool);
        if let (Some(enabled), None) = (presets.next(), presets.next()) {
            fields.insert("alternate_shortcuts".into(), enabled.into());
        }
    }
    serde_json::from_value(fields.into())
}

#[derive(Default)]
pub(super) struct Keymap {
    settings: Settings,
    path: PathBuf,
    expected: Option<Vec<u8>>,
    read: Option<mpsc::Receiver<io::Result<LoadedSettings>>>,
    save: Option<mpsc::Receiver<io::Result<Vec<u8>>>>,
    dirty: bool,
    error: Option<String>,
    quick_lists_open: bool,
    filter: String,
    selected: Option<&'static str>,
    shortcut_input: String,
    list_name: String,
    selected_list: Option<String>,
    macro_recording: Option<Vec<EditorCommand>>,
    last_macro: Vec<EditorCommand>,
    bindings: Option<Vec<BoundAction>>,
    chord: Option<PendingChord>,
}

impl Keymap {
    pub(super) fn profile_ready(&mut self, ui: &mut egui::Ui) -> bool {
        self.poll(ui.ctx());
        if let Some(error) = &self.error {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("{error} Open Keymap to reload or retry."),
            );
            return false;
        }
        if self.save.is_some() || self.read.is_some() || self.dirty {
            ui.weak("Loading or saving project keymap…");
            return false;
        }
        true
    }

    pub(super) fn profile(&self) -> Settings {
        self.settings.clone()
    }

    pub(super) fn apply_profile(&mut self, settings: Settings, ctx: &egui::Context) {
        self.settings = settings;
        self.submit(ctx);
    }

    pub(super) fn macro_busy(&self) -> bool {
        self.read.is_some() || self.macro_recording.is_some()
    }

    pub(super) fn last_macro(&self) -> &[EditorCommand] {
        &self.last_macro
    }

    pub(super) fn saved_macros(&self) -> &BTreeMap<String, Vec<EditorCommand>> {
        &self.settings.macros
    }

    pub(super) fn update_macro(
        &mut self,
        original: Option<&str>,
        name: &str,
        commands: &[EditorCommand],
        ctx: &egui::Context,
    ) -> Result<(), &'static str> {
        let name = name.trim();
        if self.macro_busy() {
            return Err("Finish recording or wait for keymap settings to load.");
        }
        if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
            return Err("Enter a macro name of up to 80 characters.");
        }
        if commands.is_empty() || commands.len() > MAX_MACRO {
            return Err("Record at least one editor command before saving.");
        }
        let macros = &mut self.settings.macros;
        if macros.contains_key(name) && original != Some(name) {
            return Err("A macro already has that name.");
        }
        if original.is_none() && macros.len() >= MAX_SAVED_MACROS {
            return Err("Remove a saved macro before adding another.");
        }
        if let Some(original) = original {
            macros.remove(original);
        }
        macros.insert(name.to_owned(), commands.to_vec());
        self.submit(ctx);
        Ok(())
    }

    pub(super) fn delete_macro(&mut self, name: &str, ctx: &egui::Context) {
        if !self.macro_busy() && self.settings.macros.remove(name).is_some() {
            self.submit(ctx);
        }
    }

    pub(super) fn load(root: &Path) -> Self {
        let path = root.join(".sill").join("keymap.json");
        let mut keymap = Self {
            path,
            ..Default::default()
        };
        keymap.reload();
        keymap
    }

    fn reload(&mut self) {
        self.bindings = None;
        self.chord = None;
        let path = self.path.clone();
        let (sender, receiver) = mpsc::channel();
        match thread::Builder::new()
            .name("sill-keymap-read".into())
            .spawn(move || {
                let result = config_bytes(&path).map(|bytes| {
                    let settings = bytes
                        .as_deref()
                        .map_or_else(|| Ok(Settings::default()), read_settings);
                    (bytes, settings)
                });
                let _ = sender.send(result);
            }) {
            Ok(_) => self.read = Some(receiver),
            Err(error) => self.error = Some(format!("Couldn't read keymap. {error}")),
        }
    }

    pub(super) fn shortcut_label(&self, name: &str, default: &str) -> String {
        let shortcut = self.effective(name, default);
        let gesture = match name {
            "Search Everywhere…" => self.settings.search,
            "Run Anything…" => self.settings.run,
            _ => None,
        };
        if self.uses_alternate_shortcuts()
            && matches!(name, "Clone Caret Above" | "Clone Caret Below")
        {
            let direction = if name == "Clone Caret Above" {
                "Up"
            } else {
                "Down"
            };
            let hint = format!("Double Ctrl, hold and press {direction}");
            return if shortcut.is_empty() {
                hint
            } else {
                format!("{shortcut} / {hint}")
            };
        }
        match (gesture, shortcut.is_empty()) {
            (Some(gesture), true) => gesture.label().into(),
            (Some(gesture), false) => format!("{shortcut} / {}", gesture.label()),
            (None, _) => shortcut.into(),
        }
    }

    pub(super) fn uses_default(&self, name: &str, default: &str) -> bool {
        self.effective(name, default) == default
    }

    pub(super) fn tooltip(&self, label: &str, name: &str, default: &str) -> String {
        let shortcut = self.shortcut_label(name, default);
        if shortcut.is_empty() {
            label.into()
        } else {
            format!("{label} ({shortcut})")
        }
    }

    pub(super) fn uses_alternate_shortcuts(&self) -> bool {
        self.settings.alternate_shortcuts
    }

    fn effective<'a>(&'a self, name: &str, default: &'a str) -> &'a str {
        self.settings.overrides.get(name).map_or_else(
            || {
                if self.uses_alternate_shortcuts() {
                    super::alternate_keymap::shortcut(name, cfg!(target_os = "macos"))
                        .unwrap_or(default)
                } else {
                    default
                }
            },
            String::as_str,
        )
    }

    fn compile_bindings(&mut self) {
        if self.bindings.is_some() {
            return;
        }
        let specs = Workspace::command_specs();
        let mut bindings = Vec::new();
        for custom in [true, false] {
            for &(name, default, action) in &specs {
                if self.settings.overrides.contains_key(name) != custom
                    || (name == "Switcher" && !custom)
                {
                    continue;
                }
                for binding in bindings_in(self.effective(name, default)) {
                    bindings.push(BoundAction {
                        name,
                        action,
                        binding,
                    });
                }
                if cfg!(target_os = "macos") && !self.uses_alternate_shortcuts() && !custom {
                    let alias = match action {
                        WorkspaceAction::ToggleProject => "Alt+1",
                        WorkspaceAction::ToggleOutput => "Alt+4",
                        _ => "",
                    };
                    for binding in bindings_in(alias) {
                        bindings.push(BoundAction {
                            name,
                            action,
                            binding,
                        });
                    }
                }
            }
        }
        self.bindings = Some(bindings);
    }

    pub(super) fn record(&mut self, action: WorkspaceAction) {
        if let WorkspaceAction::Editor(command) = action
            && let Some(commands) = &mut self.macro_recording
            && commands.len() < MAX_MACRO
        {
            commands.push(command);
        }
    }

    pub(super) fn modal_open(&self) -> bool {
        self.quick_lists_open
    }

    pub(super) fn persisting(&mut self, ctx: &egui::Context) -> bool {
        self.poll(ctx);
        self.save.is_some()
    }

    fn submit(&mut self, ctx: &egui::Context) {
        self.bindings = None;
        self.chord = None;
        self.dirty = true;
        self.error = None;
        self.poll(ctx);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(reader) = &self.read {
            match reader.try_recv() {
                Ok(Ok((bytes, settings))) => {
                    match settings {
                        Ok(settings) => {
                            self.settings = settings;
                            self.bindings = None;
                            self.chord = None;
                            self.error = None;
                        }
                        Err(error) => self.error = Some(format!("Couldn't read keymap. {error}")),
                    }
                    self.expected = bytes;
                    self.dirty = false;
                }
                Ok(Err(error)) => self.error = Some(format!("Couldn't read keymap. {error}")),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("The keymap read stopped.".into());
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(16));
                    return;
                }
            }
            self.read = None;
        }
        if let Some(worker) = &self.save {
            match worker.try_recv() {
                Ok(Ok(bytes)) => {
                    self.expected = Some(bytes);
                    self.save = None;
                }
                Ok(Err(error)) => {
                    self.error = Some(format!("Couldn't save keymap. {error}"));
                    self.dirty = true;
                    self.save = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("The keymap save stopped.".into());
                    self.dirty = true;
                    self.save = None;
                }
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
        if self.save.is_some() || !self.dirty || self.error.is_some() {
            return;
        }
        let bytes = match serde_json::to_vec_pretty(&self.settings) {
            Ok(bytes) if bytes.len() as u64 <= MAX_CONFIG => bytes,
            Ok(_) => {
                self.error = Some("Keymap settings exceed the size limit.".into());
                return;
            }
            Err(error) => {
                self.error = Some(error.to_string());
                return;
            }
        };
        let path = self.path.clone();
        let expected = self.expected.clone();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let (sender, receiver) = mpsc::channel();
        match thread::Builder::new()
            .name("sill-keymap-save".into())
            .spawn(move || {
                let _ = sender.send(write_config(&path, expected.as_deref(), bytes));
                ctx.request_repaint_of(viewport);
            }) {
            Ok(_) => {
                self.save = Some(receiver);
                self.dirty = false;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }
}

fn config_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.len() > MAX_CONFIG {
        return Err(io::Error::other(
            "Keymap must be a regular file under 256 KiB.",
        ));
    }
    if path.canonicalize()? != path {
        return Err(io::Error::other("Project keymap changed location."));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_CONFIG + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG {
        return Err(io::Error::other(
            "Keymap must be a regular file under 256 KiB.",
        ));
    }
    Ok(Some(bytes))
}

fn write_config(path: &Path, expected: Option<&[u8]>, bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("No project settings directory."))?;
    fs::create_dir_all(directory)?;
    if directory.canonicalize()? != directory {
        return Err(io::Error::other(
            "Project settings directory changed location.",
        ));
    }
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    if config_bytes(path)?.as_deref() != expected {
        return Err(io::Error::other(
            "Keymap changed on disk. Reload the file before editing.",
        ));
    }
    if expected.is_some() {
        temp.persist(path)?;
    } else {
        temp.persist_noclobber(path)?;
    }
    Ok(bytes)
}

impl Workspace {
    pub(crate) fn modifier_gesture(&mut self, gesture: Gesture, ctx: &egui::Context) {
        if !self.trust.enabled {
            return;
        }
        self.keymap.poll(ctx);
        if self.keymap.read.is_some() {
            return;
        }
        if ctx.memory(|memory| memory.top_modal_layer().is_some()) && !self.search.open {
            return;
        }
        match gesture {
            Gesture::Tap(gesture) if self.keymap.settings.search == Some(gesture) => {
                self.search_gesture(ctx)
            }
            Gesture::Tap(gesture) if self.keymap.settings.run == Some(gesture) => {
                self.run_gesture(ctx)
            }
            Gesture::CloneCaret { above }
                if self.keymap.uses_alternate_shortcuts()
                    && !self.search.open
                    && self.editor.active_document().is_some_and(|doc| doc.focused) =>
            {
                let (key, command) = if above {
                    (Key::ArrowUp, EditorCommand::CloneCaretAbove)
                } else {
                    (Key::ArrowDown, EditorCommand::CloneCaretBelow)
                };
                consume_shortcut(ctx, KeyboardShortcut::new(M::CTRL, key), false);
                self.run_action(WorkspaceAction::Editor(command), ctx);
            }
            _ => {}
        }
    }

    pub(super) fn keymap_shortcuts(
        &mut self,
        ctx: &egui::Context,
        editing: bool,
        terminal_focused: bool,
    ) {
        let focus = ctx.memory(|memory| memory.focused());
        let (window_focused, time, clicked) =
            ctx.input(|input| (input.focused, input.time, input.pointer.any_pressed()));
        let overlay = egui::Popup::is_any_open(ctx)
            || ctx.memory(|memory| memory.top_modal_layer().is_some());
        if !editing || !window_focused || (overlay && !self.search.open) {
            self.keymap.chord = None;
            return;
        }
        if self.keymap.chord.as_ref().is_some_and(|chord| {
            chord.focus != focus || chord.expires < time || clicked || terminal_focused
        }) {
            self.keymap.chord = None;
        }
        let chord_pending = self.keymap.chord.is_some();
        let pressed = ctx.input(|input| {
            input.events.iter().find_map(|event| {
                let press = ShortcutPress::from_event(event, input.modifiers)?;
                (chord_pending || press.modifiers.any() || !text_key(press.key)).then_some(press)
            })
        });
        let Some(pressed) = pressed else {
            return;
        };
        self.keymap.compile_bindings();
        let chord = self.keymap.chord.take();
        let in_editor = self.editor.active_document().is_some_and(|doc| doc.focused);
        let usable = |action| self.shortcut_in_context(action, in_editor, focus, terminal_focused);
        let bindings = self.keymap.bindings.as_deref().unwrap_or_default();
        if let Some(chord) = chord
            && !pressed.repeat
            && let Some(bound) = bindings.iter().find_map(|bound| {
                let second = bound.binding.second?;
                (bound.binding.first == chord.first
                    && pressed.matches(second)
                    && usable(bound.action)
                    && consume_shortcut(ctx, second, true))
                .then_some(*bound)
            })
        {
            self.show_bound_shortcut(bound, ctx);
            self.run_action(bound.action, ctx);
            return;
        }
        for bound in bindings {
            if !pressed.matches(bound.binding.first)
                || !usable(bound.action)
                || !consume_shortcut(ctx, bound.binding.first, false)
            {
                continue;
            }
            if bound.binding.second.is_some() {
                self.keymap.chord = if pressed.repeat {
                    chord
                } else {
                    let timeout = Duration::from_secs(2);
                    ctx.request_repaint_after(timeout);
                    Some(PendingChord {
                        first: bound.binding.first,
                        expires: time + timeout.as_secs_f64(),
                        focus,
                    })
                };
            } else if !pressed.repeat || repeats(bound.action) {
                let bound = *bound;
                self.show_bound_shortcut(bound, ctx);
                self.run_action(bound.action, ctx);
            }
            return;
        }
    }

    fn show_bound_shortcut(&mut self, bound: BoundAction, ctx: &egui::Context) {
        self.search.actions.record(bound.name);
        if !self.view_assistant_enabled() {
            return;
        }
        let mut keys = ctx.format_shortcut(&bound.binding.first);
        if let Some(second) = bound.binding.second {
            keys.push_str(", ");
            keys.push_str(&ctx.format_shortcut(&second));
        }
        self.record_view_command(bound.name, keys);
    }

    fn shortcut_in_context(
        &self,
        action: WorkspaceAction,
        in_editor: bool,
        focus: Option<egui::Id>,
        terminal_focused: bool,
    ) -> bool {
        use super::project_tools::Action as ProjectAction;
        use crate::editor::EditorAction;
        if self.search.open {
            return matches!(action, WorkspaceAction::Search(..));
        }
        if terminal_focused {
            return matches!(
                action,
                WorkspaceAction::ToggleDock(_)
                    | WorkspaceAction::ToggleProject
                    | WorkspaceAction::ToggleStructure
                    | WorkspaceAction::ToggleOutput
                    | WorkspaceAction::ResizeDock(_)
                    | WorkspaceAction::HideActiveTool
                    | WorkspaceAction::ToggleToolWindows
                    | WorkspaceAction::LastToolWindow
            ) && self.action_enabled(action);
        }
        let editor_target = in_editor || focus.is_none();
        let in_context = match action {
            WorkspaceAction::Editor(_) => editor_target,
            WorkspaceAction::Navigation(
                super::navigation_tools::Action::NextProblem
                | super::navigation_tools::Action::PreviousProblem,
            ) => editor_target,
            WorkspaceAction::NewProjectEntry => self.show_project && self.tree.has_focus(),
            WorkspaceAction::Code(_) | WorkspaceAction::Breakpoint => editor_target,
            WorkspaceAction::EditorTool(EditorAction::FocusEditor) => {
                !editor_target && !self.editor.find_is_open()
            }
            WorkspaceAction::EditorTool(EditorAction::Replace)
                if self.keymap.uses_alternate_shortcuts() && cfg!(target_os = "macos") =>
            {
                editor_target || self.editor.find_is_open()
            }
            WorkspaceAction::ProjectTool(ProjectAction::Trash) => {
                self.show_project && self.tree.row_has_focus(focus)
            }
            WorkspaceAction::ProjectTool(
                ProjectAction::Rename | ProjectAction::Move | ProjectAction::Duplicate,
            ) => self.show_project && self.tree.has_focus(),
            WorkspaceAction::ProjectTool(
                ProjectAction::NextChange | ProjectAction::PreviousChange,
            ) if self.keymap.uses_alternate_shortcuts() => editor_target,
            WorkspaceAction::ResizeDock(_) if self.keymap.uses_alternate_shortcuts() => {
                !editor_target
            }
            _ => true,
        };
        in_context && self.action_enabled(action)
    }

    pub(super) fn search_tool_action(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::OpenKeymap => self.open_preferences(super::preferences::Page::Keymap, ctx),
            Action::OpenQuickLists => self.keymap.quick_lists_open = true,
            Action::RecordMacro => {
                if let Some(commands) = self.keymap.macro_recording.take() {
                    self.keymap.last_macro = commands;
                } else {
                    self.keymap.macro_recording = Some(Vec::new());
                }
            }
            Action::ReplayMacro => {
                if self.editor.active_path().is_some() && self.keymap.macro_recording.is_none() {
                    self.editor.queue_macro(self.keymap.last_macro.clone());
                }
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn search_tool_enabled(&self, action: Action) -> bool {
        !matches!(action, Action::ReplayMacro)
            || (self.editor.active_path().is_some()
                && self.keymap.macro_recording.is_none()
                && !self.keymap.last_macro.is_empty())
    }

    pub(super) fn action_unavailable_reason(
        &self,
        action: WorkspaceAction,
    ) -> Option<&'static str> {
        if self.action_enabled(action) {
            return None;
        }
        use super::edit_menu::Action as Edit;
        Some(match action {
            WorkspaceAction::EditMenu(Edit::CopyCurl) => {
                "Open an HTTP request (.http or .rest) to copy it as cURL."
            }
            WorkspaceAction::EditMenu(Edit::CopyJsonPointer | Edit::JsonPath) => {
                "Open a JSON document and place the caret on a value."
            }
            WorkspaceAction::EditMenu(Edit::XPath | Edit::FindXPath | Edit::UniqueXPath) => {
                "Open an XML, SVG, XHTML, XSL, or XSLT file."
            }
            WorkspaceAction::EditMenu(Edit::SearchSelection) => {
                "Select text in the editor or open Find first."
            }
            WorkspaceAction::EditMenu(Edit::StepUsage(_)) => "Highlight usages of a symbol first.",
            WorkspaceAction::EditMenu(Edit::RecentUsages) => "Run Find Usages on a symbol first.",
            WorkspaceAction::EditMenu(Edit::HiddenEditorTabs) => {
                "There are no hidden tabs to restore."
            }
            WorkspaceAction::Code(_) if self.editor.active_path().is_none() => {
                "Open a source file to start language tools."
            }
            WorkspaceAction::Code(_) => {
                "Open a matching source file or start a language server that supports this action."
            }
            WorkspaceAction::RefactorMenu(action) => self.refactor_menu_unavailable_reason(action),
            WorkspaceAction::NavigateBack => "There is no earlier editor location.",
            WorkspaceAction::NavigateForward => "There is no later editor location.",
            WorkspaceAction::SaveAll => "There are no unsaved files.",
            WorkspaceAction::Stop => "Start a task or select a running configuration to stop it.",
            WorkspaceAction::ResizeDock(_) => "Open a bottom tool window to resize it.",
            WorkspaceAction::LastToolWindow => "Open a tool window first.",
            WorkspaceAction::HideActiveTool => "No tool window is visible.",
            WorkspaceAction::Menu(super::menus::Action::Cargo) => {
                "Open a Rust project containing Cargo.toml."
            }
            WorkspaceAction::Menu(super::menus::Action::FormatCargo) => {
                "Wait for Cargo metadata or check the Rust toolchain in Project Health."
            }
            WorkspaceAction::Menu(super::menus::Action::RunCoverage) => {
                "Configure a test task with coverage support."
            }
            WorkspaceAction::Menu(super::menus::Action::CopyGitPath) => {
                "Open a tracked repository file."
            }
            WorkspaceAction::Menu(super::menus::Action::SaveAs)
                if self.editor.active_path().is_some() =>
            {
                "Wait for the current file operation to finish."
            }
            WorkspaceAction::EditorTool(crate::editor::EditorAction::Reopen) => {
                "Close a tab first to reopen it."
            }
            WorkspaceAction::Run(_) => "No matching task configuration is available.",
            WorkspaceAction::RunSelected => "Select a task configuration first.",
            WorkspaceAction::RestartConfiguration => {
                "Select a running local configuration or open its output."
            }
            WorkspaceAction::Debug | WorkspaceAction::DebugTarget => {
                "A debugger session is already active."
            }
            WorkspaceAction::Debugger(command) => command.unavailable_reason(),
            WorkspaceAction::Unsplit => "The editor has no split.",
            WorkspaceAction::GitMenu(_) => {
                "Check the repository, active file, and unsaved changes in this project."
            }
            WorkspaceAction::SearchTool(Action::ReplayMacro) => {
                "Stop recording and open a file to replay a recorded macro."
            }
            _ if self.editor.active_path().is_none() => "Open a file to use this action.",
            _ => "This action is unavailable for the current file or project state.",
        })
    }

    pub(super) fn search_tools_ui(&mut self, ctx: &egui::Context) {
        self.keymap.poll(ctx);
        if self.keymap.quick_lists_open {
            let specs = Self::command_specs();
            let available = specs
                .iter()
                .filter(|(_, _, action)| self.action_enabled(*action))
                .map(|(name, _, _)| *name)
                .collect::<Vec<_>>();
            if let Some(action) = self.keymap.quick_lists_ui(ctx, &specs, &available) {
                self.run_action(action, ctx);
            }
            if !self.keymap.quick_lists_open {
                self.editor.focus();
            }
        }
    }

    pub(super) fn macro_status(&self) -> Option<String> {
        self.keymap
            .macro_recording
            .as_ref()
            .map(|commands| format!("Recording macro · {}", commands.len()))
    }
}

impl Keymap {
    pub(super) fn settings_ui(&mut self, ui: &mut egui::Ui, specs: &[Spec]) {
        let ctx = &ui.ctx().clone();
        if self.read.is_some() {
            ui.spinner();
            return;
        }
        egui::Grid::new("keymap-gestures")
            .spacing(ui.spacing().item_spacing)
            .show(ui, |ui| {
                let label = ui.label("Search Everywhere");
                let search = &mut self.settings.search;
                let before = *search;
                gesture_combo(ui, "search-gesture", search, self.settings.run)
                    .labelled_by(label.id);
                if before != *search {
                    self.submit(ctx);
                }
                ui.end_row();
                let label = ui.label("Run Anything");
                let run = &mut self.settings.run;
                let before = *run;
                gesture_combo(ui, "run-gesture", run, self.settings.search).labelled_by(label.id);
                if before != *run {
                    self.submit(ctx);
                }
                ui.end_row();
            });
        ui.horizontal(|ui| {
            if ui
                .checkbox(
                    &mut self.settings.alternate_shortcuts,
                    "Alternate shortcuts",
                )
                .changed()
            {
                self.submit(ctx);
            }
            if ui.button("Reset Shortcuts").clicked() {
                self.settings.search = Settings::default().search;
                self.settings.run = Settings::default().run;
                self.settings.alternate_shortcuts = false;
                self.settings.overrides.clear();
                self.shortcut_input.clear();
                self.submit(ctx);
            }
        });
        ui.separator();
        ui.add(
            theme::text_field(&mut self.filter)
                .desired_width(f32::INFINITY)
                .hint_text("Filter actions")
                .char_limit(64),
        );
        let filter = self.filter.to_lowercase();
        egui::ScrollArea::vertical()
            .id_salt("keymap-actions")
            .max_height(dialog::remaining_height(ui, 125.0).clamp(95.0, 250.0))
            .show(ui, |ui| {
                for &(name, default, _) in specs {
                    let display = self.shortcut_label(name, default);
                    if !name.to_lowercase().contains(&filter)
                        && !display.to_lowercase().contains(&filter)
                    {
                        continue;
                    }
                    let label = if display.is_empty() {
                        name.into()
                    } else {
                        format!("{name} · {display}")
                    };
                    if ui
                        .selectable_label(self.selected == Some(name), label)
                        .clicked()
                    {
                        self.selected = Some(name);
                        self.shortcut_input = self.effective(name, default).into();
                    }
                }
            });
        if let Some(name) = self.selected {
            ui.separator();
            ui.label(name);
            ui.horizontal(|ui| {
                ui.add(
                    theme::text_field(&mut self.shortcut_input)
                        .hint_text("Ctrl+K then C")
                        .desired_width(140.0)
                        .char_limit(80),
                );
                if ui.button("Assign").clicked() {
                    self.assign(name, ctx, specs);
                }
                if ui.button("Clear").clicked() {
                    self.shortcut_input.clear();
                    self.settings.overrides.insert(name.into(), String::new());
                    self.submit(ctx);
                }
                if ui.button("Use Default").clicked() {
                    self.settings.overrides.remove(name);
                    self.submit(ctx);
                }
            });
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        dialog::footer(ui, |ui| {
            if self.save.is_some() {
                ui.spinner();
            } else if self.error.is_some() {
                if ui.button("Reload from Disk").clicked() {
                    self.reload();
                }
                if self.dirty && ui.button("Retry Save").clicked() {
                    self.submit(ctx);
                }
            }
        });
    }

    fn assign(&mut self, name: &str, ctx: &egui::Context, specs: &[Spec]) {
        let input = self.shortcut_input.trim();
        let Some(bindings) = input
            .split(" | ")
            .map(parse_binding)
            .collect::<Option<Vec<_>>>()
        else {
            self.error = Some(
                "Enter a shortcut such as F6 or Ctrl+K then C. Use | between alternatives.".into(),
            );
            return;
        };
        if bindings
            .iter()
            .any(|binding| !binding.first.modifiers.any() && text_key(binding.first.logical_key))
        {
            self.error =
                Some("Add a modifier so this shortcut leaves text entry available.".into());
            return;
        }
        if let Some((other, _, _)) = specs.iter().find(|(other, default, _)| {
            *other != name
                && bindings_in(self.effective(other, default)).any(|existing| {
                    bindings
                        .iter()
                        .any(|binding| bindings_conflict(*binding, existing))
                })
        }) {
            self.error = Some(format!("{input} is already assigned to {other}."));
            return;
        }
        if bindings.iter().enumerate().any(|(index, binding)| {
            bindings[..index]
                .iter()
                .any(|earlier| bindings_conflict(*binding, *earlier))
        }) {
            self.error = Some("Remove repeated shortcuts or conflicting prefixes.".into());
            return;
        }
        self.settings.overrides.insert(name.into(), input.into());
        self.submit(ctx);
    }

    fn quick_lists_ui(
        &mut self,
        ctx: &egui::Context,
        specs: &[Spec],
        available: &[&str],
    ) -> Option<WorkspaceAction> {
        let mut choice = None;
        let mut close = false;
        let mut changed = false;
        let modal = dialog::show(ctx, egui::Id::new("quick-lists"), 520.0, |ui| {
            dialog::heading(ui, "Quick Lists");
            if self.read.is_some() {
                ui.spinner();
                return;
            }
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("quick-lists-names")
                    .selected_text(self.selected_list.as_deref().unwrap_or("Choose a list"))
                    .width(200.0)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for name in self.settings.quick_lists.keys() {
                            ui.selectable_value(&mut self.selected_list, Some(name.clone()), name);
                        }
                    });
                ui.add(
                    theme::text_field(&mut self.list_name)
                        .hint_text("New list name")
                        .desired_width(126.0)
                        .char_limit(48),
                );
                let candidate = self.list_name.trim();
                if ui
                    .add_enabled(
                        !candidate.is_empty()
                            && self.settings.quick_lists.len() < MAX_LISTS
                            && !self.settings.quick_lists.contains_key(candidate),
                        theme::action_button("Create"),
                    )
                    .clicked()
                {
                    self.settings
                        .quick_lists
                        .insert(candidate.into(), Vec::new());
                    self.selected_list = Some(candidate.into());
                    self.list_name.clear();
                    changed = true;
                }
            });
            if let Some(name) = self.selected_list.clone()
                && let Some(actions) = self.settings.quick_lists.get_mut(&name)
            {
                let mut move_item = None;
                let mut remove = None;
                egui::ScrollArea::vertical()
                    .id_salt("quick-list-actions")
                    .max_height(dialog::remaining_height(ui, 140.0).clamp(75.0, 260.0))
                    .show(ui, |ui| {
                        for (index, action_name) in actions.iter().enumerate() {
                            ui.horizontal(|ui| {
                                let active = available.contains(&action_name.as_str());
                                if ui
                                    .add_enabled(active, egui::Button::new(action_name))
                                    .clicked()
                                {
                                    choice = specs
                                        .iter()
                                        .find(|(name, _, _)| name == action_name)
                                        .map(|(_, _, action)| *action);
                                    close = true;
                                }
                                if ui.add_enabled(index > 0, egui::Button::new("↑")).clicked() {
                                    move_item = Some((index, index - 1));
                                }
                                if ui
                                    .add_enabled(index + 1 < actions.len(), egui::Button::new("↓"))
                                    .clicked()
                                {
                                    move_item = Some((index, index + 1));
                                }
                                if ui.button("Remove").clicked() {
                                    remove = Some(index);
                                }
                            });
                        }
                    });
                if let Some((from, to)) = move_item {
                    actions.swap(from, to);
                    changed = true;
                }
                if let Some(index) = remove {
                    actions.remove(index);
                    changed = true;
                }
                if actions.len() < MAX_LIST_ACTIONS {
                    egui::ComboBox::from_id_salt("quick-list-add-action")
                        .selected_text("Add action…")
                        .show_ui(ui, |ui| {
                            for (name, _, _) in specs {
                                if !actions.iter().any(|action| action == name)
                                    && ui.button(*name).clicked()
                                {
                                    actions.push((*name).into());
                                    changed = true;
                                    ui.close();
                                }
                            }
                        });
                }
                if ui.button("Delete List").clicked() {
                    self.settings.quick_lists.remove(&name);
                    self.selected_list = None;
                    changed = true;
                }
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            close |= dialog::footer(ui, |ui| theme::primary_action(ui, true, "Done").clicked());
        });
        self.quick_lists_open = !(close || modal.should_close());
        if changed {
            self.submit(ctx);
        }
        choice
    }
}

fn gesture_combo(
    ui: &mut egui::Ui,
    id: &str,
    selected: &mut Option<ModifierGesture>,
    occupied: Option<ModifierGesture>,
) -> egui::Response {
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected.map_or("Disabled", ModifierGesture::label))
        .width(190.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(selected, None, "Disabled");
            for gesture in ModifierGesture::ALL {
                ui.add_enabled_ui(occupied != Some(gesture), |ui| {
                    ui.selectable_value(selected, Some(gesture), gesture.label());
                });
            }
        })
        .response
}

fn bindings_in(value: &str) -> impl Iterator<Item = Binding> {
    value.split(" | ").filter_map(parse_binding)
}

fn bindings_conflict(a: Binding, b: Binding) -> bool {
    a.first == b.first && (a.second == b.second || a.second.is_none() || b.second.is_none())
}

fn parse_binding(value: &str) -> Option<Binding> {
    let (first, second) = match value.split_once(" then ") {
        Some((first, second)) => (first, Some(parse_shortcut(second)?)),
        None => (value, None),
    };
    Some(Binding {
        first: parse_shortcut(first)?,
        second,
    })
}

pub(super) fn parse_shortcut(value: &str) -> Option<KeyboardShortcut> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let command = if cfg!(target_os = "macos") {
        M::MAC_CMD
    } else {
        M::CTRL
    };
    let (parts, mut key) = if let Some(prefix) = value.strip_suffix("++") {
        (Some(prefix), "+")
    } else if let Some((prefix, key)) = value.rsplit_once('+') {
        (Some(prefix), key.trim())
    } else {
        (None, value)
    };
    let mut modifiers = M::NONE;
    for part in parts.into_iter().flat_map(|prefix| prefix.split('+')) {
        modifiers |= match part.trim().to_ascii_lowercase().as_str() {
            "cmd" | "cmd/ctrl" | "command" => command,
            "ctrl" | "control" => M::CTRL,
            "alt" | "option" | "alt/option" => M::ALT,
            "shift" => M::SHIFT,
            _ => return None,
        };
    }
    while let Some((first, rest)) = key.split_at_checked(key.chars().next()?.len_utf8()) {
        modifiers |= match first {
            "⌘" => command,
            "⌃" => M::CTRL,
            "⌥" => M::ALT,
            "⇧" => M::SHIFT,
            _ => break,
        };
        key = rest;
    }
    let key = Key::from_name(key)?;
    Some(KeyboardShortcut::new(modifiers, key))
}

fn text_key(key: Key) -> bool {
    key.name().chars().count() == 1 || key == Key::Space
}

fn repeats(action: WorkspaceAction) -> bool {
    use crate::editor::EditorAction;
    matches!(
        action,
        WorkspaceAction::Editor(
            EditorCommand::CloneCaretAbove
                | EditorCommand::CloneCaretBelow
                | EditorCommand::DeleteLine
                | EditorCommand::MoveUp
                | EditorCommand::MoveDown
        ) | WorkspaceAction::EditorTool(
            EditorAction::FindNext
                | EditorAction::FindPrevious
                | EditorAction::PreviousMethod
                | EditorAction::NextMethod
        ) | WorkspaceAction::NavigateBack
            | WorkspaceAction::NavigateForward
    )
}

fn consume_shortcut(ctx: &egui::Context, binding: KeyboardShortcut, chord: bool) -> bool {
    ctx.input_mut(|input| {
        let mut result = false;
        let mut skip_generated = false;
        let modifiers = input.modifiers;
        input.events.retain(|event| {
            if std::mem::take(&mut skip_generated) && matches!(event, egui::Event::Text(_)) {
                return false;
            }
            if let Some(press) = ShortcutPress::from_event(event, modifiers)
                && press.matches(binding)
            {
                result = true;
                skip_generated = (cfg!(target_os = "macos") && press.modifiers.alt)
                    || (chord && text_key(press.key) && !press.modifiers.any());
                return false;
            }
            true
        });
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{artwork::ArtworkCache, project::Project};

    fn key(key: Key, modifiers: M) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            modifiers,
            pressed: true,
            repeat: false,
        }
    }

    fn frame(
        workspace: &mut Workspace,
        ctx: &egui::Context,
        artwork: &mut ArtworkCache,
        events: Vec<egui::Event>,
        modifiers: M,
    ) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1150.0, 760.0),
                )),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                workspace.ui(ctx, artwork);
            },
        );
    }

    fn command_modifiers() -> M {
        M::COMMAND
            | if cfg!(target_os = "macos") {
                M::MAC_CMD
            } else {
                M::CTRL
            }
    }

    #[test]
    fn alternate_shortcut_duplicates_through_the_workspace_editor() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let document = root.join("lines.txt");
        fs::write(&document, "alpha")?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        let settings =
            read_settings(br#"{"legacy_preset":true,"overrides":{"Copy":"Ctrl+Alt+C"}}"#)?;
        assert_eq!(settings.overrides["Copy"], "Ctrl+Alt+C");
        assert_eq!(
            serde_json::to_value(&settings)?["alternate_shortcuts"],
            true
        );
        workspace.keymap = Keymap {
            settings,
            ..Default::default()
        };
        workspace.editor.open(&document)?;
        let ctx = egui::Context::default();
        let mut artwork = ArtworkCache::default();
        frame(&mut workspace, &ctx, &mut artwork, vec![], M::NONE);
        let modifiers = command_modifiers();
        frame(
            &mut workspace,
            &ctx,
            &mut artwork,
            vec![key(Key::D, modifiers)],
            modifiers,
        );
        assert_eq!(
            workspace.editor.active_document().unwrap().text,
            "alpha\nalpha"
        );
        assert_eq!(fs::read_to_string(document)?, "alpha");
        Ok(())
    }

    #[test]
    fn chord_suffix_and_modified_clipboard_events_do_not_edit_the_buffer() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let document = root.join("buffer.txt");
        fs::write(&document, "saved")?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.keymap = Keymap::default();
        workspace.keymap.settings.overrides.extend([
            ("Toggle Project Pane".into(), "Ctrl+Alt+K then J".into()),
            ("Toggle Run Output".into(), "Cmd/Ctrl+Shift+V".into()),
        ]);
        workspace.editor.open(&document)?;
        let ctx = egui::Context::default();
        let mut artwork = ArtworkCache::default();
        frame(&mut workspace, &ctx, &mut artwork, vec![], M::NONE);
        let showing_project = workspace.show_project;
        let prefix = M::CTRL
            | M::ALT
            | if cfg!(target_os = "macos") {
                M::NONE
            } else {
                M::COMMAND
            };
        frame(
            &mut workspace,
            &ctx,
            &mut artwork,
            vec![key(Key::K, prefix)],
            prefix,
        );
        assert_eq!(workspace.show_project, showing_project);
        frame(
            &mut workspace,
            &ctx,
            &mut artwork,
            vec![key(Key::J, M::NONE), egui::Event::Text("j".into())],
            M::NONE,
        );
        assert_ne!(workspace.show_project, showing_project);
        frame(
            &mut workspace,
            &ctx,
            &mut artwork,
            vec![egui::Event::Paste("clipboard".into())],
            command_modifiers() | M::SHIFT,
        );
        assert!(workspace.dock == Some(super::super::Dock::Output));
        assert_eq!(workspace.editor.active_document().unwrap().text, "saved");
        Ok(())
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn alternate_cmd_backspace_edits_lines_and_protects_unsaved_tree_entries() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let path = root.join("notes.txt");
        fs::write(&path, "original")?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.keymap = Keymap::default();
        workspace.keymap.settings.alternate_shortcuts = true;
        workspace.editor.open(&path)?;
        let ctx = egui::Context::default();
        let mut artwork = ArtworkCache::default();
        let mut render = |workspace: &mut Workspace, events| {
            frame(workspace, &ctx, &mut artwork, events, command_modifiers());
        };
        let delete = key(Key::Backspace, command_modifiers());
        render(&mut workspace, vec![]);
        render(&mut workspace, vec![delete.clone()]);
        assert_eq!(workspace.editor.active_document().unwrap().text, "");
        workspace.tree.reveal(&root, &path);
        workspace.tree.focus_tree();
        let mut release = delete.clone();
        if let egui::Event::Key { pressed, .. } = &mut release {
            *pressed = false;
        }
        render(&mut workspace, vec![release]);
        render(&mut workspace, vec![delete]);
        assert_eq!(
            workspace.error.as_deref(),
            Some("Save affected editor tabs before managing this entry.")
        );
        assert!(!workspace.project_tools.modal_open());
        assert_eq!(fs::read_to_string(path)?, "original");
        Ok(())
    }

    #[test]
    fn project_shortcut_focuses_the_tree_then_opens_the_entry_chooser() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.keymap = Keymap {
            settings: Settings {
                alternate_shortcuts: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut artwork = ArtworkCache::default();
        frame(&mut workspace, &ctx, &mut artwork, vec![], M::NONE);
        let (tool, create, create_modifiers) = if cfg!(target_os = "macos") {
            (command_modifiers(), Key::N, command_modifiers())
        } else {
            (M::ALT, Key::Insert, M::ALT)
        };
        frame(
            &mut workspace,
            &ctx,
            &mut artwork,
            vec![key(Key::Num1, tool)],
            tool,
        );
        assert!(workspace.tree.has_focus());
        frame(
            &mut workspace,
            &ctx,
            &mut artwork,
            vec![key(create, create_modifiers)],
            create_modifiers,
        );
        assert!(
            workspace
                .new_entry
                .as_ref()
                .is_some_and(|entry| entry.choose_kind && entry.parent == root)
        );
        Ok(())
    }
}
