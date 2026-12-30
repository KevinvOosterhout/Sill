use super::{Dock, Workspace};
use crate::theme::{self, dialog};
use crate::{
    editor::{Editor, EditorSession, PreparedEditorSession, TabTarget, read_source_text},
    file_browser::{SearchUpdate, scan_project_files},
    lsp::{Position, Span},
    runner::RunKind,
};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, hash_map::DefaultHasher},
    fs,
    hash::{Hash, Hasher},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

const MAX_RESULTS: usize = 1_000;
const MAX_SOURCE_BYTES: usize = 24 * 1024 * 1024;
const MAX_BOOKMARKS: usize = 400;
const MAX_STATE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Bookmark,
    ToggleBookmark,
    Bookmarks,
    Routes,
    Related,
    Test,
    Todo,
    NextProblem,
    PreviousProblem,
    Switcher,
}

impl Action {
    pub(super) const ITEMS: [(&'static str, &'static str, Self); 10] = [
        ("Add Bookmark…", "", Self::Bookmark),
        ("Toggle Bookmark", "", Self::ToggleBookmark),
        ("Bookmarks…", "", Self::Bookmarks),
        ("Go to Route or Endpoint…", "", Self::Routes),
        ("Related Files…", "", Self::Related),
        ("Go to Test / Source…", "", Self::Test),
        ("TODO", "", Self::Todo),
        ("Next Problem", "", Self::NextProblem),
        ("Previous Problem", "", Self::PreviousProblem),
        ("Switcher", "Ctrl+Tab", Self::Switcher),
    ];
}

#[derive(Default)]
pub(super) struct ProjectNavigation {
    bookmarks: Vec<Bookmark>,
    modal: Option<Dialog>,
    storage: Option<PathBuf>,
    expected: Option<Vec<u8>>,
    load: Option<Receiver<io::Result<LoadedState>>>,
    write_results: Option<Receiver<io::Result<Vec<u8>>>>,
    pending_state: Option<ProjectState>,
    switcher: Option<Switcher>,
    save_on_close: bool,
    recents_tools: Vec<Dock>,
    observed_dock: Option<Dock>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Bookmark {
    path: PathBuf,
    position: Position,
    name: String,
    #[serde(default)]
    mnemonic: String,
    #[serde(default = "default_bookmark_list")]
    list: String,
}

fn default_bookmark_list() -> String {
    "Bookmarks".into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BookmarkAction {
    AddToList,
    Rename,
    RemoveMnemonic,
    Previous,
    Next,
    GoToMnemonic,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct ProjectState {
    reviews: crate::git::ReviewDrafts,
    checks: crate::git::Checks,
    delivery: super::delivery::Saved,
    side_widths: [Option<f32>; 3],
    tree_options: [bool; 4],
    saved_searches: Vec<crate::search::PinnedQuery>,
    action_history: crate::search::ActionHistory,
    excluded_dirs: Vec<PathBuf>,
    tests: std::collections::VecDeque<super::test_feedback::Summary>,
    bookmarks: Vec<Bookmark>,
    editor: Option<EditorSession>,
    show_project: Option<bool>,
    dock: Option<String>,
    dock_height: Option<f32>,
    dock_heights: [Option<f32>; 9],
    git_modal_commit: bool,
    window_menu: super::window_menu::Preferences,
    view_appearance: super::view_appearance::Preferences,
    output_kind: Option<RunKind>,
}

struct LoadedState {
    state: ProjectState,
    editor: Option<PreparedEditorSession>,
    bytes: Option<Vec<u8>>,
}

enum Dialog {
    AddBookmark {
        mark: Bookmark,
        replace: Option<usize>,
        another_list: bool,
        error: Option<&'static str>,
        focus: bool,
    },
    Results(Results),
}

struct Results {
    mode: Mode,
    query: String,
    path_filter: String,
    markers: String,
    selection: usize,
    focus: bool,
    rows: Vec<ResultRow>,
    worker: Option<Scan>,
    notice: Option<String>,
}

#[derive(Clone)]
enum Mode {
    Bookmarks,
    MnemonicBookmarks,
    Routes,
    Related { active: PathBuf, test: bool },
    Todo,
}

impl Mode {
    fn title(&self) -> &'static str {
        match self {
            Self::Bookmarks => "Bookmarks",
            Self::MnemonicBookmarks => "Go to Bookmark Mnemonic",
            Self::Related { test: true, .. } => "Go to Test / Source",
            Self::Related { test: false, .. } => "Related Files",
            Self::Routes => "Routes and HTTP Endpoints",
            Self::Todo => "TODO",
        }
    }
}

struct Scan {
    results: Receiver<(Vec<ResultRow>, Option<String>)>,
    cancelled: Arc<AtomicBool>,
    revision: u64,
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct ResultRow {
    path: PathBuf,
    location: Option<Position>,
    summary: String,
    bookmark: Option<usize>,
}

struct Switcher {
    candidates: Vec<SwitchTarget>,
    selected: usize,
    held: bool,
}

enum SwitchTarget {
    Tab(TabTarget),
    Tool(Dock),
    Project,
}

impl ProjectNavigation {
    pub(super) fn bookmarks_for(&self, root: &Path, path: &Path) -> BTreeMap<u32, &str> {
        let Ok(relative) = path.strip_prefix(root) else {
            return BTreeMap::new();
        };
        self.bookmarks
            .iter()
            .filter(|mark| mark.path == relative)
            .map(|mark| (mark.position.line, mark.name.as_str()))
            .collect()
    }

    pub(super) fn new(root: &Path) -> Self {
        let storage = super::appearance_settings::storage_directory()
            .map(|directory| state_path(&directory, root));
        Self::with_storage(root, storage)
    }

    pub(super) fn with_storage(root: &Path, storage: Option<PathBuf>) -> Self {
        let load = storage.as_ref().map(|path| {
            let path = path.clone();
            let root = root.to_owned();
            let (send, receive) = mpsc::channel();
            std::thread::spawn(move || {
                let result = (|| {
                    let bytes = read_state_bytes(&path)?;
                    let mut state: ProjectState = bytes
                        .as_deref()
                        .map(serde_json::from_slice)
                        .transpose()?
                        .unwrap_or_default();
                    let editor = state.editor.take().map(|session| session.prepare(&root));
                    Ok(LoadedState {
                        state,
                        editor,
                        bytes,
                    })
                })();
                let _ = send.send(result);
            });
            receive
        });
        Self {
            storage,
            load,
            ..Self::default()
        }
    }

    pub(super) fn modal_open(&self) -> bool {
        self.modal.is_some() || self.switcher.is_some()
    }

    pub(super) fn restoring(&self) -> bool {
        self.load.is_some()
    }

    pub(super) fn switcher_open(&self) -> bool {
        self.switcher.is_some()
    }

    fn write(&mut self, state: ProjectState) {
        self.pending_state = Some(state);
        self.flush();
    }

    fn flush(&mut self) {
        if self.write_results.is_some() {
            return;
        }
        let (Some(path), Some(state)) = (self.storage.clone(), self.pending_state.take()) else {
            return;
        };
        let (send, receive) = mpsc::channel();
        let expected = self.expected.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let directory = path.parent().expect("workspace state has parent directory");
                fs::create_dir_all(directory)?;
                // Keep session recovery readable even when the editor has many open tabs.
                let mut state = state;
                let mut bytes = serde_json::to_vec(&state)?;
                while bytes.len() as u64 > MAX_STATE_BYTES {
                    if state.tests.pop_back().is_none() {
                        return Err(io::Error::other(
                            "Workspace state exceeds 1 MiB. Close some tabs and retry.",
                        ));
                    }
                    bytes = serde_json::to_vec(&state)?;
                }
                let file = tempfile::NamedTempFile::new_in(directory)?;
                use std::io::Write;
                file.as_file().write_all(&bytes)?;
                file.as_file().sync_all()?;
                if read_state_bytes(&path)? != expected {
                    return Err(io::Error::other(
                        "Workspace state changed on disk. Reopen the project to reload it.",
                    ));
                }
                if expected.is_some() {
                    file.persist(path).map_err(|error| error.error)?;
                } else {
                    file.persist_noclobber(path).map_err(|error| error.error)?;
                }
                Ok(bytes)
            })();
            let _ = send.send(result);
        });
        self.write_results = Some(receive);
    }
}

impl Workspace {
    fn bookmark_at_caret(&self) -> Option<usize> {
        let document = self.editor.active_document()?;
        let relative = document.path.strip_prefix(&self.project.root).ok()?;
        self.navigation_tools.bookmarks.iter().position(|mark| {
            mark.path == relative && mark.position.line == document.selection.end.line
        })
    }

    pub(super) fn bookmark_action_enabled(&self, action: BookmarkAction) -> bool {
        let marks = &self.navigation_tools.bookmarks;
        self.navigation_tools.load.is_none()
            && match action {
                BookmarkAction::AddToList => self.navigation_enabled(Action::Bookmark),
                BookmarkAction::Rename => self.bookmark_at_caret().is_some(),
                BookmarkAction::RemoveMnemonic => self
                    .bookmark_at_caret()
                    .is_some_and(|index| !marks[index].mnemonic.is_empty()),
                BookmarkAction::Next | BookmarkAction::Previous => self
                    .editor
                    .active_path()
                    .and_then(|path| path.strip_prefix(&self.project.root).ok())
                    .is_some_and(|path| marks.iter().any(|mark| mark.path == path)),
                BookmarkAction::GoToMnemonic => marks.iter().any(|mark| !mark.mnemonic.is_empty()),
            }
    }

    pub(super) fn run_bookmark_action(&mut self, action: BookmarkAction, ctx: &egui::Context) {
        let here = self.bookmark_at_caret();
        let marks = &mut self.navigation_tools.bookmarks;
        match action {
            BookmarkAction::AddToList => {
                self.run_navigation(Action::Bookmark, ctx);
                if let Some(Dialog::AddBookmark {
                    another_list, mark, ..
                }) = &mut self.navigation_tools.modal
                {
                    *another_list = true;
                    mark.list.clear();
                }
            }
            BookmarkAction::Rename => {
                if let Some(index) = here {
                    self.navigation_tools.modal = Some(Dialog::AddBookmark {
                        mark: marks[index].clone(),
                        replace: Some(index),
                        another_list: true,
                        error: None,
                        focus: true,
                    });
                }
            }
            BookmarkAction::RemoveMnemonic => {
                if let Some(index) = here {
                    marks[index].mnemonic.clear();
                    self.save_navigation_state();
                }
            }
            BookmarkAction::Next | BookmarkAction::Previous => {
                let Some(document) = self.editor.active_document() else {
                    return;
                };
                let Ok(path) = document.path.strip_prefix(&self.project.root) else {
                    return;
                };
                let current = document.selection.end.line;
                let same_file = marks.iter().filter(|mark| mark.path == path);
                let position = if action == BookmarkAction::Next {
                    same_file
                        .clone()
                        .filter(|mark| mark.position.line > current)
                        .min_by_key(|mark| mark.position.line)
                        .or_else(|| same_file.min_by_key(|mark| mark.position.line))
                } else {
                    same_file
                        .clone()
                        .filter(|mark| mark.position.line < current)
                        .max_by_key(|mark| mark.position.line)
                        .or_else(|| same_file.max_by_key(|mark| mark.position.line))
                }
                .map(|mark| mark.position);
                if let Some(position) = position {
                    self.editor.jump_to_line(position);
                }
            }
            BookmarkAction::GoToMnemonic => {
                let mut rows = self.navigation_tools.bookmark_rows(&self.project.root);
                rows.retain(|row| {
                    row.bookmark.is_some_and(|index| {
                        !self.navigation_tools.bookmarks[index].mnemonic.is_empty()
                    })
                });
                self.navigation_tools.modal =
                    Some(Dialog::Results(Results::new(Mode::MnemonicBookmarks, rows)));
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn navigation_enabled(&self, action: Action) -> bool {
        match action {
            Action::Bookmark | Action::ToggleBookmark => {
                self.navigation_tools.load.is_none()
                    && self
                        .editor
                        .active_path()
                        .is_some_and(|path| path.starts_with(&self.project.root))
            }
            Action::Bookmarks => self.navigation_tools.load.is_none(),
            Action::Related | Action::Test | Action::NextProblem | Action::PreviousProblem => {
                self.editor.active_path().is_some()
            }
            _ => true,
        }
    }

    pub(super) fn run_navigation(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Bookmark => {
                if let Some(doc) = self.editor.active_document()
                    && let Ok(path) = doc.path.strip_prefix(&self.project.root)
                {
                    let position = doc.selection.end;
                    let name = format!("{}:{}", path.display(), position.line.saturating_add(1));
                    self.navigation_tools.modal = Some(Dialog::AddBookmark {
                        mark: Bookmark {
                            path: path.to_owned(),
                            position,
                            name,
                            mnemonic: String::new(),
                            list: default_bookmark_list(),
                        },
                        replace: None,
                        another_list: false,
                        error: None,
                        focus: true,
                    });
                }
            }
            Action::ToggleBookmark => self.toggle_bookmark(None),
            Action::Bookmarks => {
                let rows = self.navigation_tools.bookmark_rows(&self.project.root);
                self.navigation_tools.modal =
                    Some(Dialog::Results(Results::new(Mode::Bookmarks, rows)));
            }
            Action::Related | Action::Test => {
                if let Some(active) = self.editor.active_path() {
                    let mode = Mode::Related {
                        active: active.to_owned(),
                        test: matches!(action, Action::Test),
                    };
                    self.open_navigation_scan(mode, ctx);
                }
            }
            Action::Routes => {
                let mut results = Results::new(Mode::Routes, Vec::new());
                if let Some(doc) = self.editor.active_document()
                    && let Some(byte) = doc.selection.end.offset(&doc.text)
                    && let Some(route) = route_at(&doc.text, byte)
                {
                    results.query = route;
                }
                results.scan(&self.project.root, &self.editor, ctx);
                self.navigation_tools.modal = Some(Dialog::Results(results));
            }
            Action::Todo => self.open_navigation_scan(Mode::Todo, ctx),
            Action::NextProblem => self.intelligence.step_problem(&mut self.editor, true),
            Action::PreviousProblem => self.intelligence.step_problem(&mut self.editor, false),
            Action::Switcher => self.open_switcher(false, false),
        }
        ctx.request_repaint();
    }

    fn open_navigation_scan(&mut self, mode: Mode, ctx: &egui::Context) {
        let mut results = Results::new(mode, Vec::new());
        results.scan(&self.project.root, &self.editor, ctx);
        self.navigation_tools.modal = Some(Dialog::Results(results));
    }

    pub(super) fn poll_navigation_state(&mut self, ctx: &egui::Context) {
        if self.navigation_tools.observed_dock != self.dock {
            self.navigation_tools.observed_dock = self.dock;
            if let Some(dock) = self.dock {
                self.navigation_tools
                    .recents_tools
                    .retain(|recent| *recent != dock);
                self.navigation_tools.recents_tools.insert(0, dock);
            }
        }
        if let Some(receive) = &self.navigation_tools.load {
            match receive.try_recv() {
                Ok(result) => {
                    self.navigation_tools.load = None;
                    match result {
                        // A new project has nothing to restore. Applying defaults here
                        // would undo actions taken while the disk read was in flight.
                        Ok(LoadedState { bytes: None, .. }) => {}
                        Ok(LoadedState {
                            mut state,
                            editor,
                            bytes,
                        }) => {
                            self.navigation_tools.expected = bytes;
                            self.restore_side_widths(state.side_widths);
                            self.search.restore_queries(state.saved_searches);
                            self.search.actions.restore(state.action_history);
                            self.tree.set_options(state.tree_options);
                            state.excluded_dirs.truncate(128);
                            if self.search.excluded_dirs != state.excluded_dirs {
                                self.search.excluded_dirs = state.excluded_dirs;
                                self.search.invalidate_project_index();
                            }
                            state.tests.truncate(20);
                            self.git.restore_drafts(state.reviews);
                            self.git.checks = state.checks;
                            self.feedback.unstable = state
                                .tests
                                .front()
                                .map(|s| s.unstable.clone())
                                .unwrap_or_default();
                            self.feedback.history = state.tests;
                            self.delivery.saved = state.delivery;
                            state.bookmarks.retain(|mark| {
                                mark.path
                                    .components()
                                    .all(|part| matches!(part, std::path::Component::Normal(_)))
                            });
                            state.bookmarks.truncate(MAX_BOOKMARKS);
                            self.navigation_tools.bookmarks = state.bookmarks;
                            self.git.set_modal_commit(state.git_modal_commit);
                            self.window_menu.load_preferences(state.window_menu);
                            self.view_appearance.load_preferences(state.view_appearance);
                            if self.editor.documents().is_empty()
                                && !self.editor.opening_file()
                                && !self.editor.viewing_large_file()
                                && let Some(editor) = editor
                            {
                                self.editor.restore_session(editor);
                                if let Some(show) = state.show_project {
                                    self.show_project = show;
                                }
                                if let Some(dock) = state.dock.as_deref() {
                                    self.dock = restored_dock(dock);
                                    if self.dock == Some(Dock::Code) {
                                        self.intelligence.show_problems();
                                    }
                                }
                                if let Some(kind) = state.output_kind {
                                    self.output_kind = kind;
                                }
                                self.restore_dock_heights(
                                    state.dock_heights,
                                    state.dock_height,
                                    self.dock,
                                );
                            }
                        }
                        Err(error) => {
                            self.navigation_tools.storage = None;
                            self.record_error::<()>("Couldn’t load workspace state", Err(error));
                        }
                    }
                }
                Err(TryRecvError::Disconnected) => self.navigation_tools.load = None,
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(40))
                }
            }
        }
        if let Some(receive) = &self.navigation_tools.write_results {
            match receive.try_recv() {
                Ok(result) => {
                    self.navigation_tools.write_results = None;
                    match result {
                        Ok(bytes) => self.navigation_tools.expected = Some(bytes),
                        Err(error) => {
                            self.record_error::<()>("Couldn’t save workspace state", Err(error));
                        }
                    }
                    self.navigation_tools.flush();
                }
                Err(TryRecvError::Disconnected) => {
                    self.navigation_tools.write_results = None;
                    self.navigation_tools.flush();
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(45))
                }
            }
        }
    }

    pub(super) fn save_navigation_state(&mut self) {
        if self.navigation_tools.load.is_some() {
            return;
        }
        let state = ProjectState {
            delivery: self.delivery.saved.clone(),
            side_widths: self.side_widths,
            tree_options: self.tree.options(),
            saved_searches: self.search.saved_queries.clone(),
            action_history: self.search.actions.clone(),
            excluded_dirs: self.search.excluded_dirs.clone(),
            reviews: self.git.review_drafts(),
            checks: self.git.checks.clone(),
            tests: self.feedback.history.clone(),
            bookmarks: self.navigation_tools.bookmarks.clone(),
            editor: Some(self.editor.session(&self.project.root)),
            show_project: Some(self.show_project),
            dock: self.dock.map(|dock| dock_key(dock).to_owned()),
            dock_height: self.dock_height,
            dock_heights: self.dock_menu.heights,
            git_modal_commit: self.git.modal_commit(),
            window_menu: self.window_menu.preferences(),
            view_appearance: self.view_appearance.preferences(),
            output_kind: Some(self.output_kind),
        };
        self.navigation_tools.write(state);
    }

    pub(crate) fn begin_persisting_session(&mut self) {
        self.navigation_tools.save_on_close = true;
    }

    pub(crate) fn session_persisted(&mut self, ctx: &egui::Context) -> bool {
        self.poll_navigation_state(ctx);
        if !self.history.finish_writing(ctx)
            || !self.recovery_finished(ctx)
            || self.navigation_tools.load.is_some()
            || super::appearance_settings::persisting(ctx)
        {
            return false;
        }
        if std::mem::take(&mut self.navigation_tools.save_on_close) {
            self.save_navigation_state();
        }
        if self.navigation_tools.write_results.is_some() || self.keymap.persisting(ctx) {
            ctx.request_repaint_after(std::time::Duration::from_millis(40));
            return false;
        }
        true
    }

    pub(super) fn navigation_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers as M};
        if self.keymap.uses_default("Switcher", "Ctrl+Tab") {
            let reverse = super::shortcut_pressed(ctx, M::CTRL | M::SHIFT, Key::Tab);
            if reverse || super::shortcut_pressed(ctx, M::CTRL, Key::Tab) {
                self.open_switcher(true, reverse);
                ctx.request_repaint();
                return;
            }
        }
        if self.navigation_tools.modal_open() || self.navigation_tools.load.is_some() {
            return;
        }
        let alternate_shortcuts = self.keymap.uses_alternate_shortcuts();
        let jump = if alternate_shortcuts {
            M::CTRL
        } else {
            M::COMMAND | M::ALT | M::SHIFT
        };
        for (index, key) in [
            egui::Key::Num0,
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
        ]
        .into_iter()
        .enumerate()
        {
            let mnemonic = char::from(b'0' + index as u8);
            if alternate_shortcuts
                && self.navigation_enabled(Action::ToggleBookmark)
                && super::shortcut_pressed(ctx, M::CTRL | M::SHIFT, key)
            {
                self.toggle_bookmark(Some(mnemonic));
                ctx.request_repaint();
                return;
            }
            if let Some(mark) = self
                .navigation_tools
                .bookmarks
                .iter()
                .find(|mark| mark.mnemonic.starts_with(mnemonic))
                && super::shortcut_pressed(ctx, jump, key)
            {
                let path = self.project.root.join(&mark.path);
                let span = Span {
                    start: mark.position,
                    end: mark.position,
                };
                let result = self.editor.jump_to(&path, span);
                self.record_error("Couldn’t open bookmark", result);
                return;
            }
        }
    }

    fn toggle_bookmark(&mut self, mnemonic: Option<char>) {
        let Some(doc) = self.editor.active_document() else {
            return;
        };
        let Ok(path) = doc.path.strip_prefix(&self.project.root) else {
            return;
        };
        let position = doc.selection.end;
        let marks = &mut self.navigation_tools.bookmarks;
        let here = marks
            .iter()
            .position(|mark| mark.path == path && mark.position.line == position.line);
        let assigned = mnemonic.and_then(|number| {
            marks
                .iter()
                .position(|mark| mark.mnemonic.starts_with(number))
        });
        if let Some(index) = here
            && (mnemonic.is_none() || Some(index) == assigned)
        {
            marks.remove(index);
        } else {
            let mark = Bookmark {
                path: path.to_owned(),
                position,
                name: format!("{}:{}", path.display(), position.line.saturating_add(1)),
                mnemonic: mnemonic
                    .map(|number| number.to_string())
                    .unwrap_or_default(),
                list: default_bookmark_list(),
            };
            if let Some(index) = here {
                marks[index].mnemonic = mark.mnemonic;
                if let Some(index) = assigned {
                    marks.remove(index);
                }
            } else if let Some(index) = assigned {
                marks[index] = mark;
            } else if marks.len() < MAX_BOOKMARKS {
                marks.push(mark);
            } else {
                self.error = Some("Remove a bookmark before adding another.".into());
                return;
            }
        }
        self.save_navigation_state();
    }

    fn open_switcher(&mut self, held: bool, reverse: bool) {
        if let Some(switcher) = &mut self.navigation_tools.switcher {
            switcher.cycle(reverse);
            return;
        }
        let mut candidates: Vec<_> = self
            .editor
            .switcher_tabs()
            .into_iter()
            .map(SwitchTarget::Tab)
            .collect();
        candidates.push(SwitchTarget::Project);
        let mut tools = self.navigation_tools.recents_tools.clone();
        for dock in [
            Dock::Find,
            Dock::Terminal,
            Dock::Output,
            Dock::Code,
            Dock::Git,
            Dock::Commit,
            Dock::Debug,
        ] {
            if !tools.contains(&dock) {
                tools.push(dock);
            }
        }
        candidates.extend(tools.into_iter().map(SwitchTarget::Tool));
        let mut switcher = Switcher {
            candidates,
            selected: 0,
            held,
        };
        if held {
            switcher.cycle(reverse);
        }
        self.navigation_tools.switcher = Some(switcher);
    }

    pub(super) fn navigation_tools_ui(&mut self, ctx: &egui::Context) {
        self.switcher_ui(ctx);
        let Some(mut dialog) = self.navigation_tools.modal.take() else {
            return;
        };
        let mut close = false;
        let mut jump = None;
        let mut changed_bookmark = false;
        let width = match dialog {
            Dialog::AddBookmark { .. } => 390.0,
            Dialog::Results(_) => 620.0,
        };
        let response = dialog::show(
            ctx,
            egui::Id::new("workspace navigation tools"),
            width,
            |ui| match &mut dialog {
                Dialog::AddBookmark {
                    mark,
                    replace,
                    another_list,
                    error,
                    focus,
                } => {
                    dialog::heading(
                        ui,
                        if replace.is_some() {
                            "Edit Bookmark"
                        } else {
                            "Add Bookmark"
                        },
                    );
                    let input = ui.add(
                        theme::text_field(&mut mark.name)
                            .desired_width(f32::INFINITY)
                            .hint_text("Name")
                            .char_limit(180),
                    );
                    if std::mem::take(focus) {
                        input.request_focus();
                    }
                    if *another_list {
                        ui.add(
                            theme::text_field(&mut mark.list)
                                .desired_width(f32::INFINITY)
                                .hint_text("Bookmark list")
                                .char_limit(80),
                        );
                        let lists = self
                            .navigation_tools
                            .bookmarks
                            .iter()
                            .map(|mark| mark.list.as_str())
                            .collect::<std::collections::BTreeSet<_>>();
                        if !lists.is_empty() {
                            egui::ComboBox::from_id_salt("bookmark lists")
                                .selected_text("Choose an existing list")
                                .show_ui(ui, |ui| {
                                    for list in lists {
                                        ui.selectable_value(&mut mark.list, list.to_owned(), list);
                                    }
                                });
                        }
                    }
                    ui.add(
                        theme::text_field(&mut mark.mnemonic)
                            .desired_width(f32::INFINITY)
                            .hint_text("Optional mnemonic")
                            .char_limit(1),
                    );
                    if let Some(error) = error {
                        ui.colored_label(ui.visuals().error_fg_color, *error);
                    }
                    let enter =
                        input.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    let save = dialog::footer(ui, |ui| {
                        let save = theme::primary_action(
                            ui,
                            !mark.name.trim().is_empty(),
                            "Save Bookmark",
                        )
                        .clicked();
                        close |= ui.add(theme::action_button("Cancel")).clicked();
                        save
                    });
                    if save || enter {
                        if mark.name.trim().is_empty() {
                            *error = Some("Enter a bookmark name.");
                        } else if mark.list.trim().is_empty() {
                            *error = Some("Enter a bookmark list name.");
                        } else if replace.is_none()
                            && self.navigation_tools.bookmarks.len() >= MAX_BOOKMARKS
                        {
                            *error = Some("Remove a bookmark before adding another.");
                        } else if !mark.mnemonic.is_empty()
                            && self.navigation_tools.bookmarks.iter().enumerate().any(
                                |(index, other)| {
                                    Some(index) != *replace
                                        && other.mnemonic.eq_ignore_ascii_case(&mark.mnemonic)
                                },
                            )
                        {
                            *error = Some("That mnemonic is already in use.");
                        } else {
                            mark.list = mark.list.trim().to_owned();
                            if let Some(index) = *replace {
                                self.navigation_tools.bookmarks[index] = mark.clone();
                            } else {
                                self.navigation_tools.bookmarks.push(mark.clone());
                            }
                            changed_bookmark = true;
                            close = true;
                        }
                    }
                }
                Dialog::Results(results) => {
                    if results.poll(self.editor.revision) {
                        results.scan(&self.project.root, &self.editor, ctx);
                    }
                    close |= dialog::header(ui, results.mode.title());
                    let (selected, remove) = results.ui(ui, &self.project.root);
                    if let Some(row) = selected {
                        jump = Some((row.path.clone(), row.location));
                        close = true;
                    }
                    if let Some(index) = remove {
                        self.navigation_tools.bookmarks.remove(index);
                        results.rows = self.navigation_tools.bookmark_rows(&self.project.root);
                        if matches!(results.mode, Mode::MnemonicBookmarks) {
                            results.rows.retain(|row| {
                                row.bookmark.is_some_and(|index| {
                                    !self.navigation_tools.bookmarks[index].mnemonic.is_empty()
                                })
                            });
                        }
                        changed_bookmark = true;
                    }
                    if matches!(results.mode, Mode::Todo | Mode::Routes)
                        && ui.button("Scan again").clicked()
                    {
                        results.scan(&self.project.root, &self.editor, ctx);
                    }
                }
            },
        );
        if changed_bookmark {
            self.save_navigation_state();
        }
        if let Some((path, position)) = jump {
            let result = match position {
                Some(position) => self.editor.jump_to(
                    &path,
                    Span {
                        start: position,
                        end: position,
                    },
                ),
                None => self.editor.open(&path),
            };
            self.record_error("Couldn’t open navigation result", result);
        }
        if close || response.should_close() {
            self.editor.focus();
        } else {
            self.navigation_tools.modal = Some(dialog);
        }
    }

    fn switcher_ui(&mut self, ctx: &egui::Context) {
        let Some(mut switcher) = self.navigation_tools.switcher.take() else {
            return;
        };
        if !ctx.input(|input| input.focused) {
            return;
        }
        let held = ctx.input(|input| input.modifiers.ctrl);
        let mut selected = switcher.held && !held;
        if !selected {
            let response = dialog::show(ctx, egui::Id::new("workspace switcher"), 375.0, |ui| {
                dialog::heading(ui, "Switcher");
                if super::shortcut_pressed(ctx, egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    switcher.cycle(false);
                }
                if super::shortcut_pressed(ctx, egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    switcher.cycle(true);
                }
                selected = super::shortcut_pressed(ctx, egui::Modifiers::NONE, egui::Key::Enter);
                egui::ScrollArea::vertical()
                    .max_height(280.0)
                    .show(ui, |ui| {
                        for (index, item) in switcher.candidates.iter().enumerate() {
                            let label = match item {
                                SwitchTarget::Tab(tab) => tab
                                    .path
                                    .strip_prefix(&self.project.root)
                                    .unwrap_or(&tab.path)
                                    .display()
                                    .to_string(),
                                SwitchTarget::Tool(dock) => match dock {
                                    Dock::Output => "Run and Test",
                                    Dock::Find => "Find",
                                    Dock::Terminal => "Terminal",
                                    Dock::Code => "Problems and Code Results",
                                    Dock::Git => "Git",
                                    Dock::Commit => "Commit",
                                    Dock::Debug => "Debug",
                                    Dock::Developer => "Developer Tools",
                                    Dock::ViewTools => "View Tools",
                                }
                                .into(),
                                SwitchTarget::Project => "Project".into(),
                            };
                            let row = ui.selectable_label(index == switcher.selected, label);
                            if index == switcher.selected {
                                row.scroll_to_me(None);
                            }
                            if row.clicked() {
                                switcher.selected = index;
                                selected = true;
                            }
                        }
                    });
            });
            if response.should_close() {
                self.editor.focus();
                return;
            }
        }
        if selected {
            match &switcher.candidates[switcher.selected] {
                SwitchTarget::Tab(target) => {
                    self.editor.activate_tab(target);
                    self.editor.focus();
                }
                SwitchTarget::Project => {
                    self.show_project = true;
                    self.tree.focus_search();
                }
                SwitchTarget::Tool(dock) => {
                    if self.dock != Some(*dock) {
                        self.toggle_dock(*dock);
                    }
                    if *dock == Dock::Code && self.intelligence.panel_title().is_none() {
                        self.intelligence.show_problems();
                    }
                    if *dock == Dock::Terminal {
                        self.terminal.focus();
                    }
                }
            }
        } else {
            self.navigation_tools.switcher = Some(switcher);
        }
    }
}

impl ProjectNavigation {
    fn bookmark_rows(&self, root: &Path) -> Vec<ResultRow> {
        self.bookmarks
            .iter()
            .enumerate()
            .map(|(index, mark)| ResultRow {
                path: root.join(&mark.path),
                location: Some(mark.position),
                summary: match (mark.list.as_str(), mark.mnemonic.is_empty()) {
                    ("Bookmarks", true) => mark.name.clone(),
                    ("Bookmarks", false) => format!("[{}] {}", mark.mnemonic, mark.name),
                    (_, true) => format!("{} · {}", mark.list, mark.name),
                    (_, false) => format!("{} · [{}] {}", mark.list, mark.mnemonic, mark.name),
                },
                bookmark: Some(index),
            })
            .collect()
    }
}

impl Results {
    fn new(mode: Mode, rows: Vec<ResultRow>) -> Self {
        Self {
            mode,
            query: String::new(),
            path_filter: String::new(),
            markers: "TODO, FIXME, XXX".into(),
            selection: 0,
            focus: true,
            rows,
            worker: None,
            notice: None,
        }
    }

    fn scan(&mut self, root: &Path, editor: &Editor, ctx: &egui::Context) {
        self.worker = None;
        self.rows.clear();
        self.notice = None;
        self.selection = 0;
        let marker_names: Vec<_> = self
            .markers
            .split(',')
            .map(str::trim)
            .filter(|marker| !marker.is_empty())
            .take(24)
            .map(str::to_owned)
            .collect();
        if matches!(self.mode, Mode::Todo) && marker_names.is_empty() {
            self.notice = Some("Enter at least one comment marker.".into());
            return;
        }
        let mut remaining = MAX_SOURCE_BYTES;
        let open = if matches!(self.mode, Mode::Todo | Mode::Routes) {
            editor
                .documents()
                .iter()
                .filter(|doc| doc.path.starts_with(root) && editor.resource_is_dirty(&doc.path))
                .filter(|doc| {
                    if doc.text.len() > remaining {
                        return false;
                    }
                    remaining -= doc.text.len();
                    true
                })
                .map(|doc| (doc.path.clone(), doc.text.clone()))
                .collect()
        } else {
            HashMap::new()
        };
        let root = root.to_owned();
        let mode = self.mode.clone();
        let ctx = ctx.clone();
        let (send, receive) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        std::thread::spawn(move || {
            let results = scan_results(&root, &mode, &marker_names, open, &stop);
            if !stop.load(Ordering::Relaxed) && send.send(results).is_ok() {
                ctx.request_repaint();
            }
        });
        self.worker = Some(Scan {
            results: receive,
            cancelled,
            revision: editor.revision,
        });
    }

    fn poll(&mut self, revision: u64) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        let stale = matches!(self.mode, Mode::Todo | Mode::Routes) && revision != worker.revision;
        match worker.results.try_recv() {
            Ok((rows, notice)) => {
                self.worker = None;
                if stale {
                    return true;
                }
                self.rows = rows;
                self.notice = notice;
            }
            Err(TryRecvError::Disconnected) => {
                self.worker = None;
                self.notice = Some("Scan stopped. Try again.".into());
            }
            Err(TryRecvError::Empty) => (),
        }
        false
    }

    fn ui(&mut self, ui: &mut egui::Ui, root: &Path) -> (Option<&ResultRow>, Option<usize>) {
        if matches!(self.mode, Mode::Todo) {
            ui.add(
                theme::text_field(&mut self.markers)
                    .desired_width(f32::INFINITY)
                    .hint_text("Comma-separated markers")
                    .char_limit(250),
            );
            ui.add(
                theme::text_field(&mut self.path_filter)
                    .desired_width(f32::INFINITY)
                    .hint_text("Filter by path")
                    .char_limit(180),
            );
        }
        let mut step = 0;
        let mut enter = false;
        let mut remove = false;
        let id = ui.make_persistent_id("navigation-filter");
        if self.focus || ui.memory(|memory| memory.has_focus(id)) {
            (step, enter, remove) = ui.input_mut(|input| {
                let mods = egui::Modifiers::NONE;
                let down = input.consume_key(mods, egui::Key::ArrowDown);
                let up = input.consume_key(mods, egui::Key::ArrowUp);
                (
                    isize::from(down) - isize::from(up),
                    input.consume_key(mods, egui::Key::Enter),
                    matches!(self.mode, Mode::Bookmarks | Mode::MnemonicBookmarks)
                        && input.consume_key(egui::Modifiers::COMMAND, egui::Key::Delete),
                )
            });
        }
        let response = ui.add(
            theme::text_field(&mut self.query)
                .desired_width(f32::INFINITY)
                .id(id)
                .hint_text("Filter results")
                .char_limit(200),
        );
        if std::mem::take(&mut self.focus) {
            response.request_focus();
        }
        if response.changed() {
            self.selection = 0;
        }
        if self.worker.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Scanning project…");
            });
        }
        if let Some(notice) = &self.notice {
            ui.weak(notice);
        }
        let query = self.query.to_lowercase();
        let path_filter = self.path_filter.to_lowercase();
        let visible: Vec<_> = self
            .rows
            .iter()
            .filter(|row| {
                let path = row
                    .path
                    .strip_prefix(root)
                    .unwrap_or(&row.path)
                    .to_string_lossy()
                    .to_lowercase();
                path.contains(&path_filter)
                    && (row.summary.to_lowercase().contains(&query)
                        || path.contains(&query)
                        || matches!(self.mode, Mode::Routes) && route_matches(&row.summary, &query))
            })
            .collect();
        if visible.is_empty() && self.worker.is_none() {
            ui.label("No matching results.");
        }
        self.selection = self
            .selection
            .saturating_add_signed(step)
            .min(visible.len().saturating_sub(1));
        let mut open = enter
            .then(|| visible.get(self.selection).copied())
            .flatten();
        let mut remove = remove
            .then(|| visible.get(self.selection)?.bookmark)
            .flatten();
        egui::ScrollArea::vertical()
            .max_height(dialog::remaining_height(ui, 38.0).clamp(80.0, 360.0))
            .show_rows(ui, theme::CONTROL_HEIGHT, visible.len(), |ui, rows| {
                for index in rows {
                    let result = visible[index];
                    let path = result.path.strip_prefix(root).unwrap_or(&result.path);
                    let line = result
                        .location
                        .map(|position| format!(":{}", position.line.saturating_add(1)))
                        .unwrap_or_default();
                    let label = if result.summary.is_empty() {
                        format!("{}{line}", path.display())
                    } else {
                        format!("{}{line}   {}", path.display(), result.summary)
                    };
                    let row = ui
                        .add(egui::Button::selectable(index == self.selection, &label).truncate())
                        .on_hover_text(label);
                    if row.clicked() {
                        self.selection = index;
                        open = Some(result);
                    }
                    if index == self.selection && step != 0 {
                        row.scroll_to_me(None);
                    }
                    if let Some(bookmark) = result.bookmark {
                        theme::context_menu(&row).show(|ui| {
                            if ui.button("Remove Bookmark").clicked() {
                                remove = Some(bookmark);
                                ui.close();
                            }
                        });
                    }
                }
            });
        (open, remove)
    }
}

impl Switcher {
    fn cycle(&mut self, reverse: bool) {
        let count = self.candidates.len();
        self.selected = (self.selected + if reverse { count - 1 } else { 1 }) % count;
    }
}

fn dock_key(dock: Dock) -> &'static str {
    match dock {
        Dock::Output => "output",
        Dock::Git => "git",
        Dock::Commit => "commit",
        Dock::Terminal => "terminal",
        Dock::Code => "code",
        Dock::Debug => "debug",
        Dock::Find => "find",
        Dock::Developer => "developer",
        Dock::ViewTools => "view-tools",
    }
}

fn restored_dock(key: &str) -> Option<Dock> {
    match key {
        "output" => Some(Dock::Output),
        "git" => Some(Dock::Git),
        "commit" => Some(Dock::Commit),
        "terminal" => Some(Dock::Terminal),
        "code" => Some(Dock::Code),
        "debug" => Some(Dock::Debug),
        "find" => Some(Dock::Find),
        "developer" => Some(Dock::Developer),
        _ => None,
    }
}

pub(super) fn state_path(directory: &Path, root: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    root.hash(&mut hasher);
    directory
        .join("workspace-state")
        .join(format!("{:016x}.json", hasher.finish()))
}

pub(super) fn read_state_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.len() > MAX_STATE_BYTES {
        return Err(io::Error::other(
            "Workspace state must be a regular file under 1 MiB.",
        ));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_STATE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_STATE_BYTES {
        return Err(io::Error::other("Workspace state exceeds 1 MiB."));
    }
    Ok(Some(bytes))
}

fn scan_results(
    root: &Path,
    mode: &Mode,
    markers: &[String],
    mut open: HashMap<PathBuf, String>,
    cancelled: &AtomicBool,
) -> (Vec<ResultRow>, Option<String>) {
    let mut ranked = Vec::new();
    let mut scanned_bytes = 0;
    let mut limited_scan = false;
    let mut skipped_scan = 0;
    scan_project_files(root, false, true, |update| {
        if cancelled.load(Ordering::Relaxed) {
            return false;
        }
        match update {
            SearchUpdate::Items(items) => {
                for item in items {
                    if ranked.len() >= MAX_RESULTS || scanned_bytes >= MAX_SOURCE_BYTES {
                        limited_scan = true;
                        return false;
                    }
                    let path = item.entry.path;
                    match mode {
                        Mode::Bookmarks | Mode::MnemonicBookmarks => unreachable!(),
                        Mode::Related { active, test } => {
                            if let Some(rank) = related_rank(active, &path, *test) {
                                ranked.push((
                                    rank,
                                    ResultRow {
                                        path,
                                        location: None,
                                        summary: String::new(),
                                        bookmark: None,
                                    },
                                ));
                            }
                        }
                        Mode::Routes => {
                            if let Some(route) =
                                nuxt_route(path.strip_prefix(root).unwrap_or(&path))
                            {
                                ranked.push((
                                    0,
                                    ResultRow {
                                        path,
                                        location: None,
                                        summary: route,
                                        bookmark: None,
                                    },
                                ));
                            } else if path.extension().is_some_and(|ext| ext == "py") {
                                let Some(source) =
                                    open.remove(&path).or_else(|| read_source_text(&path).ok())
                                else {
                                    continue;
                                };
                                scanned_bytes += source.len();
                                for (line, text) in source.lines().enumerate() {
                                    if ranked.len() >= MAX_RESULTS {
                                        limited_scan = true;
                                        break;
                                    }
                                    if let Some(summary) = python_route(text) {
                                        ranked.push((
                                            1,
                                            ResultRow {
                                                path: path.clone(),
                                                location: Some(Position {
                                                    line: line as u32,
                                                    character: 0,
                                                }),
                                                summary,
                                                bookmark: None,
                                            },
                                        ));
                                    }
                                }
                            }
                        }
                        Mode::Todo => {
                            let Some(extension) = path.extension().and_then(|ext| ext.to_str())
                            else {
                                continue;
                            };
                            let (line, block) = comment_syntax(extension);
                            if line.is_empty() && block.is_none() {
                                continue;
                            }
                            let text = if let Some(text) = open.remove(&path) {
                                text
                            } else if let Ok(text) = read_source_text(&path) {
                                text
                            } else {
                                continue;
                            };
                            scanned_bytes += text.len();
                            let mut in_block = false;
                            for (line_number, source) in text.lines().enumerate() {
                                if ranked.len() >= MAX_RESULTS {
                                    break;
                                }
                                if let Some(comment) =
                                    comment_on_line(source, line, block, &mut in_block)
                                    && markers.iter().any(|marker| {
                                        comment
                                            .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                                            .any(|word| word.eq_ignore_ascii_case(marker))
                                    })
                                {
                                    ranked.push((
                                        0,
                                        ResultRow {
                                            path: path.clone(),
                                            location: Some(Position {
                                                line: line_number as u32,
                                                character: 0,
                                            }),
                                            summary: comment.trim().chars().take(180).collect(),
                                            bookmark: None,
                                        },
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            SearchUpdate::Done { limited, skipped } => {
                limited_scan |= limited;
                skipped_scan = skipped;
            }
        }
        true
    });
    ranked.sort_by(|(left_rank, left), (right_rank, right)| {
        (left_rank, &left.path).cmp(&(right_rank, &right.path))
    });
    let notice = if limited_scan {
        Some("Search limit reached. Some files or results are omitted.".into())
    } else if skipped_scan > 0 {
        Some(format!("{skipped_scan} folders could not be searched."))
    } else {
        None
    };
    (ranked.into_iter().map(|(_, row)| row).collect(), notice)
}

fn related_rank(active: &Path, candidate: &Path, test: bool) -> Option<u8> {
    if active == candidate {
        return None;
    }
    let (active_stem, active_test) = related_stem(active)?;
    let (candidate_stem, candidate_test) = related_stem(candidate)?;
    let same_family = matches!(
        (
            active.extension()?.to_str()?,
            candidate.extension()?.to_str()?
        ),
        (
            "ts" | "tsx" | "js" | "jsx" | "vue" | "css" | "scss",
            "ts" | "tsx" | "js" | "jsx" | "vue" | "css" | "scss"
        ) | ("py", "py")
            | ("rs", "rs")
    );
    (active_stem == candidate_stem && same_family && (!test || active_test != candidate_test)).then(
        || {
            if active_test != candidate_test {
                0
            } else if active.parent() == candidate.parent() {
                1
            } else {
                2
            }
        },
    )
}

fn related_stem(path: &Path) -> Option<(&str, bool)> {
    let stem = path.file_stem()?.to_str()?;
    let stripped = stem.strip_prefix("test_").or_else(|| {
        [".test", ".spec", "_test", "_tests"]
            .iter()
            .find_map(|suffix| stem.strip_suffix(suffix))
    });
    let test_folder = path.parent().is_some_and(|parent| {
        parent
            .components()
            .any(|part| matches!(part.as_os_str().to_str(), Some("tests" | "__tests__")))
    });
    Some((stripped.unwrap_or(stem), stripped.is_some() || test_folder))
}

fn comment_syntax(extension: &str) -> (&'static str, Option<(&'static str, &'static str)>) {
    match extension {
        "py" | "sh" | "toml" | "yml" | "yaml" | "rb" => ("#", None),
        "rs" | "js" | "ts" | "jsx" | "tsx" | "c" | "h" | "cpp" | "java" | "jsonc" => {
            ("//", Some(("/*", "*/")))
        }
        "css" | "scss" | "less" => ("", Some(("/*", "*/"))),
        "vue" | "html" | "xml" | "md" => ("", Some(("<!--", "-->"))),
        "sql" => ("--", Some(("/*", "*/"))),
        _ => ("", None),
    }
}

fn comment_on_line<'a>(
    source: &'a str,
    line: &str,
    block: Option<(&str, &str)>,
    in_block: &mut bool,
) -> Option<&'a str> {
    if *in_block {
        let (_, end) = block?;
        if let Some((comment, _)) = source.split_once(end) {
            *in_block = false;
            return Some(comment);
        }
        return Some(source);
    }
    let mut quote = None;
    let mut escaped = false;
    for (offset, ch) in source.char_indices() {
        if std::mem::take(&mut escaped) {
            continue;
        }
        if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            }
            if ch == '\\' {
                escaped = true;
            }
            continue;
        }
        let rest = &source[offset..];
        if !line.is_empty()
            && let Some(comment) = rest.strip_prefix(line)
        {
            return Some(comment);
        }
        if let Some((start, end)) = block
            && let Some(rest) = rest.strip_prefix(start)
        {
            if let Some((comment, _)) = rest.split_once(end) {
                return Some(comment);
            }
            *in_block = true;
            return Some(rest);
        }
        if matches!(ch, '\'' | '"' | '`') {
            quote = Some(ch);
        }
    }
    None
}

fn route_at(text: &str, byte: usize) -> Option<String> {
    let left = text[..byte].rsplit('\n').next()?;
    let right = text[byte..].split('\n').next()?;
    let start = left.rfind(['\'', '"', '`'])?;
    let quote = left[start..].chars().next()?;
    let route = &text[byte - left.len() + start + 1..byte + right.find(quote)?];
    let route = route.split(['?', '#']).next()?;
    (route.starts_with('/') && !route.starts_with("//") && route.len() <= 200).then(|| route.into())
}
fn nuxt_route(relative: &Path) -> Option<String> {
    let value = relative.to_str()?.replace('\\', "/");
    let (base, file, method) = if let Some(page) = value
        .strip_prefix("pages/")
        .or_else(|| value.strip_prefix("app/pages/"))
    {
        ("", page.strip_suffix(".vue")?, "Page")
    } else {
        let (base, handler) = if let Some(api) = value.strip_prefix("server/api/") {
            ("/api", api)
        } else {
            ("", value.strip_prefix("server/routes/")?)
        };
        let (stem, ext) = handler.rsplit_once('.')?;
        if !matches!(ext, "ts" | "js" | "mjs") {
            return None;
        }
        let (file, method) = stem
            .rsplit_once('.')
            .filter(|(_, part)| {
                matches!(
                    *part,
                    "get" | "post" | "put" | "delete" | "patch" | "head" | "options"
                )
            })
            .unwrap_or((stem, "any"));
        (base, file, method)
    };
    let page = file.strip_suffix("/index").unwrap_or(file);
    let path = if page == "index" { "" } else { page };
    let route = format!("{base}/{path}");
    let route = if route == "/" {
        "/"
    } else {
        route.trim_end_matches('/')
    };
    Some(format!("{} {route}", method.to_uppercase()))
}

fn python_route(line: &str) -> Option<String> {
    let (call, args) = line.trim().strip_prefix('@')?.split_once('(')?;
    let method = call.rsplit_once('.')?.1;
    if !matches!(
        method,
        "route" | "get" | "post" | "put" | "delete" | "patch" | "head" | "options" | "websocket"
    ) {
        return None;
    }
    let args = args.trim_start();
    let quote = args.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let path = args[1..].split_once(quote)?.0;
    (path.starts_with('/') && path.len() < 512).then(|| format!("{} {path}", method.to_uppercase()))
}

fn route_matches(summary: &str, query: &str) -> bool {
    if !query.starts_with('/') {
        return false;
    }
    let Some((_, route)) = summary.split_once(' ') else {
        return false;
    };
    let mut parts = query.trim_matches('/').split('/');
    for segment in route.trim_matches('/').split('/') {
        if segment.starts_with("[...") {
            return true;
        }
        let Some(part) = parts.next() else {
            return false;
        };
        if !segment.eq_ignore_ascii_case(part)
            && !(segment.starts_with(['[', '{', '<']) && !part.is_empty())
        {
            return false;
        }
    }
    parts.next().is_none()
}

#[test]
fn routes_match_framework_paths_and_dynamic_segments() {
    let text = "await useFetch('/api/orders/15?info=yes')";
    let query = route_at(text, 20).unwrap();
    let route = nuxt_route(Path::new("server/api/orders/[id].get.ts")).unwrap();
    assert_eq!(route, "GET /api/orders/[id]");
    assert!(route_matches(&route, &query));
    assert_eq!(
        nuxt_route(Path::new("app/pages/account/index.vue")).unwrap(),
        "PAGE /account"
    );
    assert!(route_matches(
        &python_route("@router.get('/api/orders/{id}')").unwrap(),
        &query
    ));
    assert!(!route_matches(&route, "/api/orders"));
}
