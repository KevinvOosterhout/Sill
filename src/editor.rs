use crate::theme::{self, dialog};
mod appearance;
mod autosave;
pub(crate) mod batch;
pub(crate) mod ci_shell;
mod conflicts;
mod convenience;
mod css;
mod dockerfile;
mod dotenv;
mod edit_actions;
mod file_options;
mod merge;
pub(crate) use file_options::Format as DraftFormat;
pub(crate) use file_options::{FileEncoding, LineEnding};
mod find;
mod incremental;
mod large_file;
pub(crate) mod layout;
mod markdown;
mod mouse;
mod opening;
#[cfg(test)]
mod performance;
mod python;
mod rust_tokens;
mod tabs;
mod undo;
mod vue;
mod web;
pub(crate) use web::scan as scan_web_tokens;
mod xml;

use crate::debugger::Breakpoints;
use crate::editing::{
    CodeStructure, EditorCommand, SourceBuffer, View, changed_range, code_structure,
};
use crate::icons::{self, Icon};
use crate::inline_diff::{FileDiff, InlineDiff};
use crate::intelligence::Action as CodeAction;
use crate::lsp::{Position, Span, TextEdit, edited_text};
use crate::test_discovery::{
    TestMarker, TestMarkerKind, javascript_markers, python_markers, rust_markers,
};
use crate::theme::{EditorPalette, SILL_EDITOR_PALETTE};
pub(crate) use appearance::{Decoration, DisplayPreferences};
use convenience::Convenience;
pub(crate) use convenience::{EditorAction, EditorSession, PreparedEditorSession, TabTarget};
use find::Find;
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use eframe::egui::{
    self, Color32, FontId, RichText, TextBuffer, scroll_area::ScrollSource, text::LayoutJob,
};
use egui::text::{CCursor, CCursorRange};

pub(crate) const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const DEFAULT_FONT_SIZE: f32 = 14.0;
pub(crate) const MIN_FONT_SIZE: f32 = 9.0;
pub(crate) const MAX_FONT_SIZE: f32 = 30.0;
const MAX_NAVIGATION_LOCATIONS: usize = 100;
const GUTTER_TEST_LEFT: f32 = 19.0;
const GUTTER_TEST_WIDTH: f32 = 12.0;
const GUTTER_BREAKPOINT_WIDTH: f32 = 12.0;
const GUTTER_BOOKMARK_WIDTH: f32 = 9.0;
const GUTTER_FOLD_WIDTH: f32 = 12.0;
const GUTTER_EDGE_WIDTH: f32 = 6.0;

#[derive(Default)]
pub struct Editor {
    opening: opening::Opening,
    documents: Vec<Document>,
    batch_undo: Vec<(PathBuf, u64, String)>,
    file_syntax: BTreeMap<PathBuf, Syntax>,
    palette: EditorPalette,
    inline_diff: InlineDiff,
    panes: [Pane; 2],
    active_pane: usize,
    split: Option<Split>,
    appearance_split_ratio: f32,
    workspace_font_scale: Option<f32>,
    font_family: Option<egui::FontFamily>,
    display: DisplayPreferences,
    appearance_maximized_pane: Option<usize>,
    commands: Vec<EditorCommand>,
    pending_close: Option<usize>,
    autosave: Option<autosave::Batch>,
    save_queue: BTreeMap<PathBuf, (u64, bool)>,
    pub(crate) waiting_for_format: bool,
    save_failures: BTreeMap<PathBuf, String>,
    saved_at: Option<std::time::Instant>,
    conflict_dialog: Option<conflicts::ConflictDialog>,
    focus_active: bool,
    error: Option<String>,
    pub revision: u64,
    jump: Option<Span>,
    test_action: Option<TestAction>,
    breakpoints: Breakpoints,
    removed_breakpoints: VecDeque<(PathBuf, usize)>,
    breakpoint_changes: BTreeSet<PathBuf>,
    debug_location: Option<(PathBuf, usize)>,
    pub(crate) toolbar_path: bool,
    pub(crate) tab_history: bool,
    context_action: Option<EditorContextAction>,
    navigation_back: VecDeque<EditorLocation>,
    navigation_forward: VecDeque<EditorLocation>,
    convenience: Convenience,
    find: Find,
    close_queue: VecDeque<(usize, PathBuf)>,
}

#[derive(Clone, PartialEq, Eq)]
struct EditorLocation {
    path: PathBuf,
    position: Position,
    pane: usize,
}

#[derive(Default)]
struct Pane {
    tabs: Vec<usize>,
    hidden_tabs: Vec<usize>,
    active: Option<usize>,
    gutter_width: Option<f32>,
    layout: layout::Cache,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Split {
    Right,
    Below,
}

pub struct Document {
    pub path: PathBuf,
    pub text: String,
    saved_text: String,
    disk_bytes: Arc<Vec<u8>>,
    disk_stamp: Option<(u64, SystemTime)>,
    format: file_options::Format,
    saved_format: file_options::Format,
    dirty: bool,
    saving: bool,
    save_conflict: bool,
    syntax: Syntax,
    shell_injection: bool,
    structure: Option<CodeStructure>,
    rust_tokens: rust_tokens::Cache,
    test_markers: Option<(TestMarkerKind, Vec<TestMarker>)>,
    cursor_position: (usize, usize),
    views: [View; 2],
    history: undo::History,
    menu_commands: [Option<SourceCommand>; 2],
    #[cfg(target_os = "linux")]
    primary_paste: [Option<mouse::PrimaryPaste>; 2],
    pub revision: u64,
    pub saved_revision: u64,
    pub selection: Span,
    pub hover: Option<(Position, egui::Pos2)>,
    pub caret_anchor: egui::Pos2,
    pub focused: bool,
}

pub struct Marker {
    pub range: Span,
    pub message: String,
    pub error: bool,
}

#[derive(Clone)]
pub struct Hint {
    pub position: Position,
    pub label: String,
}

#[derive(Clone, Copy, Default)]
pub struct TestGutter<'a> {
    pub pytest: bool,
    pub unittest: bool,
    pub rust: bool,
    pub javascript: bool,
    pub statuses: Option<&'a BTreeMap<usize, crate::testing::TestStatus>>,
    pub status_path: Option<&'a Path>,
    pub coverage_path: Option<&'a Path>,
    /// Covered and missed line numbers are sorted and one-based.
    pub covered_lines: &'a [usize],
    pub missed_lines: &'a [usize],
}

impl TestGutter<'_> {
    fn coverage(self, line: usize, palette: &EditorPalette) -> Option<(Color32, &'static str)> {
        if self.covered_lines.binary_search(&line).is_ok() {
            Some((palette.success, "Covered by tests"))
        } else if self.missed_lines.binary_search(&line).is_ok() {
            Some((palette.error, "Not covered by tests"))
        } else {
            None
        }
    }

    fn row<'a>(
        self,
        ui: &mut egui::Ui,
        id: egui::Id,
        rect: egui::Rect,
        line: usize,
        markers: &'a [TestMarker],
        palette: &EditorPalette,
    ) -> Option<(&'a TestMarker, bool)> {
        let painter = ui.painter_at(rect);
        if let Some((color, tooltip)) = self.coverage(line + 1, palette) {
            let stripe = egui::Rect::from_min_size(
                rect.left_top() + egui::vec2(0.5, 0.0),
                egui::vec2(2.5, rect.height()),
            );
            painter.rect_filled(stripe, 0, color);
            ui.interact(stripe, id.with("coverage"), egui::Sense::hover())
                .on_hover_text(tooltip);
        }
        let index = markers
            .binary_search_by_key(&line, |marker| marker.line)
            .ok()?;
        let marker = &markers[index];
        if let Some(status) = self.statuses.and_then(|all| all.get(&(line + 1))) {
            let color = match status {
                crate::testing::TestStatus::Passed => palette.success,
                crate::testing::TestStatus::Failed => palette.error,
                crate::testing::TestStatus::Skipped => palette.warning,
            };
            painter.circle_filled(
                egui::pos2(rect.left() + GUTTER_TEST_LEFT - 3., rect.center().y),
                2.5,
                color,
            );
        }
        let button = egui::Rect::from_center_size(
            egui::pos2(
                rect.left() + GUTTER_TEST_LEFT + GUTTER_TEST_WIDTH / 2.0,
                rect.center().y,
            ),
            egui::vec2(GUTTER_TEST_WIDTH, rect.height()),
        );
        test_marker_menu(
            ui,
            &painter,
            id.with("run test"),
            button,
            marker,
            matches!(marker.kind, TestMarkerKind::Pytest | TestMarkerKind::Python),
            palette,
        )
        .map(|debug| (marker, debug))
    }
}

pub struct TestAction {
    pub path: PathBuf,
    pub name: String,
    pub suite: Option<String>,
    pub kind: TestMarkerKind,
    pub debug: bool,
}

pub(crate) enum EditorContextAction {
    Back,
    Forward,
    Code(CodeAction),
    DefinitionAt(Position),
    GoToLine,
    FindInFiles,
    Reveal(PathBuf),
    RevealInFileManager(PathBuf),
    OpenTerminal(PathBuf),
    LocalHistory(PathBuf),
    ToggleBreakpointEnabled { path: PathBuf, line: usize },
    EditBreakpoint { path: PathBuf, line: usize },
}

#[derive(Clone, Copy)]
pub(crate) struct ContextMenus<'a> {
    pub root: &'a Path,
    pub supports_code: &'a dyn Fn(&Path, CodeAction) -> bool,
    pub breakpoint_enabled: &'a dyn Fn(&Path, usize) -> bool,
    pub bookmarks: &'a dyn Fn(&Path) -> BTreeMap<u32, &'a str>,
}

#[derive(Clone, Copy)]
enum SourceCommand {
    Undo,
    Redo,
    Edit(EditorCommand),
}

enum SourceMenuChoice {
    Command(SourceCommand),
    Clipboard(egui::ViewportCommand),
    Context(EditorContextAction),
}

enum TabAction {
    Close,
    KeepPreview,
    CloseAll,
    CloseOthers,
    CloseToLeft,
    CloseToRight,
    CloseUnchanged,
    Reopen,
    Pin,
    MoveLeft,
    MoveRight,
    MoveToSplit,
    Save,
    Split(Split),
    Unsplit,
    Context(EditorContextAction),
}

#[derive(Default)]
struct DocumentOutcome {
    changed: bool,
    test_action: Option<TestAction>,
    breakpoint_line: Option<usize>,
    context_action: Option<EditorContextAction>,
}

struct DocumentAnnotations<'a, 'menus> {
    markers: &'a [Marker],
    hints: &'a [Hint],
    tests: TestGutter<'a>,
    diff: Option<&'a FileDiff>,
    breakpoint_lines: Option<&'a BTreeSet<usize>>,
    debug_line: Option<usize>,
    menus: ContextMenus<'menus>,
    highlights: &'a [Range<usize>],
    smart_typing: bool,
    display: DisplayPreferences,
    font: &'a FontId,
    palette: &'a EditorPalette,
}

impl Editor {
    pub(crate) fn set_palette(&mut self, palette: EditorPalette) {
        if self.palette == palette {
            return;
        }
        self.palette = palette;
        self.invalidate_layouts();
    }

    pub(crate) fn set_workspace_font_scale(&mut self, scale: f32) {
        let scale = (scale != 1.0).then_some(scale);
        if self.workspace_font_scale == scale {
            return;
        }
        self.workspace_font_scale = scale;
        self.invalidate_layouts();
    }

    pub(crate) fn font_size(&self) -> f32 {
        self.display.font_size
    }

    pub(crate) fn font_id(&self) -> FontId {
        FontId::new(
            self.font_size() * self.workspace_font_scale.unwrap_or(1.0),
            self.font_family
                .clone()
                .unwrap_or(egui::FontFamily::Monospace),
        )
    }

    pub(crate) fn set_font_size(&mut self, size: f32) {
        if self.font_size() != size {
            self.display.font_size = size;
            self.invalidate_layouts();
        }
    }

    pub(crate) fn set_font_family(&mut self, family: Option<egui::FontFamily>) {
        if self.font_family != family {
            self.font_family = family;
            self.invalidate_layouts();
        }
    }

    fn invalidate_layouts(&mut self) {
        for document in &mut self.documents {
            for view in &mut document.views {
                view.layout = None;
            }
        }
    }

    pub(crate) fn background(&self) -> Color32 {
        self.palette.background
    }

    pub(crate) fn breakpoints(&self) -> &Breakpoints {
        &self.breakpoints
    }

    pub(crate) fn set_debug_location(&mut self, location: Option<(&Path, usize)>) {
        let current = self
            .debug_location
            .as_ref()
            .map(|(path, line)| (path.as_path(), *line));
        if current != location {
            self.debug_location = location.map(|(path, line)| (path.to_owned(), line));
        }
    }

    pub(crate) fn take_breakpoint_change(&mut self) -> Option<PathBuf> {
        self.breakpoint_changes.pop_first()
    }

    pub(crate) fn toggle_active_breakpoint(&mut self) -> io::Result<()> {
        if let Some(document) = self.active_document() {
            let path = document.path.clone();
            let line = document.selection.start.line as usize + 1;
            self.toggle_breakpoint(&path, line)?;
        }
        Ok(())
    }

    pub(crate) fn toggle_breakpoint(&mut self, path: &Path, line: usize) -> io::Result<()> {
        if path.to_str().is_none() || !is_debug_source(path) {
            return Err(io::Error::other(
                "Open a supported source file to set a breakpoint.",
            ));
        }
        if !self.breakpoints.contains_key(path) && self.breakpoints.len() >= 64 {
            return Err(io::Error::other(
                "Remove a breakpoint from another file before adding more.",
            ));
        }
        let lines = self.breakpoints.entry(path.to_owned()).or_default();
        if lines.remove(&line) {
            self.removed_breakpoints.push_front((path.to_owned(), line));
            self.removed_breakpoints.truncate(32);
        } else {
            if lines.len() >= 256 {
                return Err(io::Error::other("This file already has 256 breakpoints."));
            }
            lines.insert(line);
        }
        if lines.is_empty() {
            self.breakpoints.remove(path);
        }
        self.breakpoint_changes.insert(path.to_owned());
        Ok(())
    }

    pub(crate) fn can_restore_breakpoint(&self) -> bool {
        self.removed_breakpoints.iter().any(|(path, line)| {
            !self
                .breakpoints
                .get(path)
                .is_some_and(|lines| lines.contains(line))
        })
    }

    pub(crate) fn restore_breakpoint(&mut self) -> io::Result<()> {
        while let Some((path, line)) = self.removed_breakpoints.pop_front() {
            if !self
                .breakpoints
                .get(&path)
                .is_some_and(|lines| lines.contains(&line))
            {
                if let Err(error) = self.toggle_breakpoint(&path, line) {
                    self.removed_breakpoints.push_front((path, line));
                    return Err(error);
                }
                break;
            }
        }
        Ok(())
    }

    pub fn open(&mut self, path: &Path) -> io::Result<()> {
        if self.defer_open(path, opening::Intent::Open) {
            return Ok(());
        }
        self.open_now(path)
    }

    pub(crate) fn open_now(&mut self, path: &Path) -> io::Result<()> {
        let origin = self.location();
        self.open_file(path)?;
        if origin
            .as_ref()
            .is_some_and(|location| self.active_path() != Some(location.path.as_path()))
        {
            self.record_navigation(origin);
        } else if origin.is_none()
            && let Some(location) = self.location()
        {
            self.record_recent_location(location, false);
        }
        Ok(())
    }

    fn document_index(&mut self, path: &Path) -> io::Result<usize> {
        if let Some(index) = self.documents.iter().position(|doc| doc.path == path) {
            return Ok(index);
        }
        let path = path.canonicalize()?;
        match self.documents.iter().position(|doc| doc.path == path) {
            Some(index) => Ok(index),
            None => Ok(self.add_document(Document::read(path)?)),
        }
    }

    fn open_file(&mut self, path: &Path) -> io::Result<()> {
        let index = self.document_index(path)?;
        if self.convenience.preview[self.active_pane].as_ref() == Some(&self.documents[index].path)
        {
            self.convenience.preview[self.active_pane] = None;
        }
        self.select(index);
        self.error = None;
        Ok(())
    }

    fn add_document(&mut self, mut document: Document) -> usize {
        if let Some(syntax) = self.file_syntax.get(&document.path) {
            document.syntax = *syntax;
        }
        self.revision += 1;
        document.revision = self.revision;
        document.saved_revision = self.revision;
        self.documents.push(document);
        self.documents.len() - 1
    }

    #[cfg(test)]
    pub fn save_active(&mut self) -> io::Result<()> {
        if let Some(index) = self.active_index() {
            self.documents[index].save()?;
        }
        self.error = None;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn save_path(&mut self, path: &Path) -> io::Result<()> {
        let document = self
            .documents
            .iter_mut()
            .find(|doc| doc.path == path)
            .ok_or_else(|| io::Error::other("The file is no longer open."))?;
        document.save()
    }

    pub(crate) fn dirty_paths(&self) -> Vec<PathBuf> {
        self.documents
            .iter()
            .filter(|doc| doc.dirty)
            .map(|doc| doc.path.clone())
            .collect()
    }

    #[cfg(test)]
    pub fn save_all(&mut self) -> io::Result<()> {
        let mut first_error = None;
        for document in &mut self.documents {
            if let Err(error) = document.save() {
                first_error.get_or_insert(error);
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        self.error = None;
        Ok(())
    }

    pub fn has_dirty(&self) -> bool {
        self.documents.iter().any(|doc| doc.dirty)
    }

    fn active_index(&self) -> Option<usize> {
        self.panes[self.active_pane].active
    }

    pub fn split(&mut self, split: Split) {
        if self.split.is_none() {
            self.appearance_split_ratio = 0.5;
            self.panes[1] = Pane::default();
            self.panes[1].active = self.active_index();
            self.panes[1].tabs.extend(self.panes[1].active);
            for doc in &mut self.documents {
                doc.views[1] = View::default();
            }
            if let Some(index) = self.active_index() {
                let selection = self.documents[index].views[0].selection.clone();
                self.documents[index].views[1].set_selection(selection);
            }
            self.active_pane = 1;
        }
        self.split = Some(split);
        self.focus_active = self.active_index().is_some();
    }

    pub fn unsplit(&mut self) {
        self.appearance_maximized_pane = None;
        if self.split.take().is_none() {
            return;
        }
        let other = std::mem::take(&mut self.panes[1]);
        for index in other.tabs {
            if !self.panes[0].tabs.contains(&index) {
                self.panes[0].tabs.push(index);
            }
        }
        if self.active_pane == 1 {
            self.panes[0].active = other.active.or(self.panes[0].active);
            for doc in &mut self.documents {
                if let Some(selection) = doc.views[1].selection.clone() {
                    doc.views[0].set_selection(Some(selection));
                }
                doc.views[1] = View::default();
            }
        }
        self.active_pane = 0;
        self.focus_active = self.active_index().is_some();
    }

    pub fn is_split(&self) -> bool {
        self.split.is_some()
    }

    pub fn command(&mut self, command: EditorCommand) {
        self.commands.clear();
        self.commands.push(command);
        self.focus_active = self.active_index().is_some();
    }

    pub(crate) fn queue_macro(&mut self, commands: Vec<EditorCommand>) {
        self.commands = commands;
        self.focus_active = self.active_index().is_some();
    }

    pub fn focus(&mut self) {
        self.focus_active = self.active_index().is_some();
    }

    pub fn selected_text(&self) -> Option<&str> {
        let doc = self.active_document()?;
        let selection = doc.views[self.active_pane].selection.clone()?;
        doc.text
            .get(selection)
            .filter(|text| !text.is_empty() && !text.contains('\n') && text.chars().count() <= 1024)
    }

    pub(crate) fn has_primary_selection(&self) -> bool {
        self.active_document()
            .and_then(|doc| doc.views[self.active_pane].selection.as_ref())
            .is_some_and(|range| !range.is_empty())
    }

    pub(crate) fn selection_lines(&self) -> Option<(usize, usize)> {
        let doc = self.active_document()?;
        let range = doc.views[self.active_pane].selection.as_ref()?;
        if range.is_empty() {
            return None;
        }
        let start = Position::at(&doc.text, range.start);
        let end = Position::at(&doc.text, range.end);
        let first = start.line as usize + 1;
        let last = end.line as usize + usize::from(end.character != 0);
        Some((first, last.max(first)))
    }

    pub fn multiple_cursors(&self) -> bool {
        self.active_document()
            .is_some_and(|doc| !doc.views[self.active_pane].extra.is_empty())
    }

    pub fn active_path(&self) -> Option<&Path> {
        self.active_index()
            .map(|index| self.documents[index].path.as_path())
    }

    pub fn documents(&self) -> &[Document] {
        &self.documents
    }

    pub(crate) fn toggle_ci_shell(&mut self) -> Option<bool> {
        let index = self.active_index()?;
        let document = &mut self.documents[index];
        if !ci_shell::supports(&document.path) {
            return None;
        }
        document.shell_injection = !document.shell_injection;
        for view in &mut document.views {
            view.layout = None;
        }
        Some(document.shell_injection)
    }

    pub fn active_document(&self) -> Option<&Document> {
        self.active_index().map(|index| &self.documents[index])
    }

    pub(crate) fn code_source(&self, path: &Path) -> io::Result<String> {
        if let Some(document) = self.documents.iter().find(|doc| doc.path == path) {
            return Ok(document.text.clone());
        }
        Ok(Document::read(path.to_owned())?.text)
    }

    pub(crate) fn resource_is_dirty(&self, path: &Path) -> bool {
        self.documents
            .iter()
            .any(|doc| doc.path == path && doc.dirty)
    }

    pub(crate) fn reconcile_resources(
        &mut self,
        moved: &BTreeMap<PathBuf, PathBuf>,
        removed: &[PathBuf],
    ) {
        for index in (0..self.documents.len()).rev() {
            if removed.contains(&self.documents[index].path) {
                self.close(index);
            }
        }
        for document in &mut self.documents {
            let Some(to) = moved.get(&document.path) else {
                continue;
            };
            if &document.path == to {
                continue;
            }
            document.path.clone_from(to);
            document.syntax = self
                .file_syntax
                .get(to)
                .copied()
                .unwrap_or_else(|| Syntax::from_path(to));
            document.structure = None;
            document.test_markers = None;
            for view in &mut document.views {
                view.layout = None;
            }
            document.disk_stamp = fs::metadata(to)
                .ok()
                .and_then(|metadata| disk_stamp(&metadata));
            self.revision += 1;
            document.revision = self.revision;
        }
        for location in self
            .navigation_back
            .iter_mut()
            .chain(&mut self.navigation_forward)
        {
            if let Some(to) = moved.get(&location.path) {
                location.path.clone_from(to);
            }
        }
    }

    pub(crate) fn sync_reviewed_move(&mut self, from: &Path, to: &Path, updated: Option<Document>) {
        self.reconcile_resources(&BTreeMap::from([(from.to_owned(), to.to_owned())]), &[]);
        let Some(updated) = updated else {
            return;
        };
        if let Some(document) = self
            .documents
            .iter_mut()
            .find(|doc| doc.path == to && !doc.dirty)
        {
            if document.text != updated.text {
                document.replace_text(updated.text);
            }
            document.saved_text.clone_from(&document.text);
            document.format = updated.format;
            document.saved_format = updated.saved_format;
            document.disk_bytes = updated.disk_bytes;
            document.disk_stamp = updated.disk_stamp;
            document.saved_revision = document.revision;
            document.update_dirty();
        }
    }

    pub fn poll_diff(&mut self, root: &Path, in_repository: bool, ctx: &egui::Context) {
        let visible = self.panes.iter().filter_map(|pane| {
            let document = &self.documents[pane.active?];
            Some((
                document.path.as_path(),
                document.revision,
                document.text.as_str(),
            ))
        });
        self.inline_diff.poll(root, in_repository, ctx, visible);
    }

    pub fn invalidate_diff(&mut self) {
        self.inline_diff.invalidate();
    }

    pub(crate) fn changed_hunk_line(&self, forward: bool, current: usize) -> Option<usize> {
        let document = self.active_document()?;
        self.inline_diff
            .file(&document.path, document.revision)?
            .hunk_line(forward, current)
    }

    pub fn refresh_from_disk(&mut self, verify_contents: bool) -> bool {
        let mut changed = false;
        for index in (0..self.documents.len()).rev() {
            let document = &mut self.documents[index];
            if document.dirty {
                continue;
            }
            let refreshed = fs::symlink_metadata(&document.path).and_then(|metadata| {
                if !metadata.is_file() {
                    return Err(io::Error::other("The file location changed on disk"));
                }
                let stamp = disk_stamp(&metadata);
                if !verify_contents && stamp.is_some() && stamp == document.disk_stamp {
                    return Ok(None);
                }
                if document.path.canonicalize()? != document.path {
                    return Err(io::Error::other("The file location changed on disk"));
                }
                Document::read(document.path.clone()).map(Some)
            });
            match refreshed {
                Ok(Some(updated)) => changed |= self.install_disk_version(index, updated),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    self.close(index);
                    changed = true;
                }
                _ => (),
            }
        }
        changed
    }

    fn install_disk_version(&mut self, index: usize, mut updated: Document) -> bool {
        let document = &mut self.documents[index];
        if updated.disk_bytes == document.disk_bytes {
            document.disk_stamp = updated.disk_stamp;
            return false;
        }
        self.revision += 1;
        updated.saved_revision = self.revision;
        updated.revision = self.revision;
        updated.syntax = document.syntax;
        *document = updated;
        true
    }

    pub(crate) fn refresh_clean_tab(&mut self, revision: u64, updated: Document) -> bool {
        let Some(index) = self.documents.iter().position(|doc| {
            doc.path == updated.path && doc.revision == revision && !doc.dirty && !doc.saving
        }) else {
            return false;
        };
        self.install_disk_version(index, updated);
        true
    }

    pub(crate) fn recover(
        &mut self,
        disk: Document,
        text: String,
        format: DraftFormat,
        cursor: Position,
        conflict: bool,
    ) {
        let index = if let Some(index) = self.documents.iter().position(|doc| doc.path == disk.path)
        {
            self.documents[index] = disk;
            index
        } else {
            self.add_document(disk)
        };
        self.revision += 1;
        self.documents[index].saved_revision = self.revision;
        self.documents[index].format = format;
        self.replace_document_text(index, text);
        self.documents[index].save_conflict = conflict;
        self.select(index);
        self.jump_to_line(cursor);
    }

    pub fn restore_revision(&mut self, root: &Path, path: &Path, text: String) -> io::Result<()> {
        if self
            .documents
            .iter()
            .any(|doc| doc.path == path && doc.saving)
        {
            return Err(autosave::pending_error());
        }
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        if relative.as_os_str().is_empty()
            || relative.components().any(|part| {
                !matches!(part, Component::Normal(name) if !name.eq_ignore_ascii_case(".git"))
            })
        {
            return Err(io::Error::other("Choose a file inside this project"));
        }
        check_source(text.as_bytes())?;
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() && path.canonicalize()? == path => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                restore_deleted_file(root, relative, text.as_bytes())?;
            }
            Ok(_) => return Err(io::Error::other("The file location changed on disk")),
            Err(error) => return Err(error),
        }
        let mut disk = Document::read(path.to_path_buf())?;
        if let Some(syntax) = self.file_syntax.get(path) {
            disk.syntax = *syntax;
        }
        self.revision += 1;
        disk.saved_revision = self.revision;
        let index = if let Some(index) = self.documents.iter().position(|doc| doc.path == path) {
            let document = &mut self.documents[index];
            if document.disk_bytes != disk.disk_bytes {
                *document = disk;
            }
            index
        } else {
            self.documents.push(disk);
            self.documents.len() - 1
        };
        let document = &mut self.documents[index];
        if document.text != text {
            document.replace_text(text);
        }
        document.revision = self.revision;
        self.select(index);
        self.error = None;
        Ok(())
    }

    pub fn jump_to(&mut self, path: &Path, range: Span) -> io::Result<()> {
        if self.defer_open(path, opening::Intent::Jump(range)) {
            return Ok(());
        }
        let origin = self.location();
        self.open_file(path)?;
        self.set_jump(origin, range);
        Ok(())
    }

    pub fn jump_to_line(&mut self, position: Position) {
        self.cancel_open();
        if let Some(origin) = self.location() {
            self.focus_active = true;
            self.set_jump(
                Some(origin),
                Span {
                    start: position,
                    end: position,
                },
            );
        }
    }

    fn set_jump(&mut self, origin: Option<EditorLocation>, range: Span) {
        self.jump = Some(range);
        if origin != self.location() {
            self.record_navigation(origin);
        }
    }

    fn location(&self) -> Option<EditorLocation> {
        let document = self.active_document()?;
        let (line, character) = document.cursor_position;
        Some(EditorLocation {
            path: document.path.clone(),
            position: self.jump.map_or(
                Position {
                    line: line.saturating_sub(1) as u32,
                    character: character.saturating_sub(1) as u32,
                },
                |span| span.end,
            ),
            pane: self.active_pane,
        })
    }

    fn record_navigation(&mut self, origin: Option<EditorLocation>) {
        self.navigation_forward.clear();
        if let Some(location) = &origin {
            self.record_recent_location(location.clone(), false);
        }
        if let Some(location) = self.location() {
            self.record_recent_location(location, false);
        }
        push_location(&mut self.navigation_back, origin);
    }

    pub fn can_navigate_back(&self) -> bool {
        !self.navigation_back.is_empty()
    }

    pub fn can_navigate_forward(&self) -> bool {
        !self.navigation_forward.is_empty()
    }

    pub fn navigate(&mut self, forward: bool) -> io::Result<()> {
        let origin = self.location();
        let stack = if forward {
            &mut self.navigation_forward
        } else {
            &mut self.navigation_back
        };
        let Some(destination) = stack.pop_back() else {
            return Ok(());
        };
        if self.defer_open(&destination.path, opening::Intent::History(forward)) {
            if forward {
                self.navigation_forward.push_back(destination);
            } else {
                self.navigation_back.push_back(destination);
            }
            return Ok(());
        }
        let last_pane = self.active_pane;
        self.active_pane = destination.pane.min(usize::from(self.is_split()));
        if let Err(error) = self.open_file(&destination.path) {
            self.active_pane = last_pane;
            return Err(error);
        }
        if let Some(document) = self.active_document() {
            let position = destination.position.clamped(&document.text);
            self.jump = Some(Span {
                start: position,
                end: position,
            });
        }
        let opposite = if forward {
            &mut self.navigation_back
        } else {
            &mut self.navigation_forward
        };
        push_location(opposite, origin);
        if let Some(location) = self.location() {
            self.record_recent_location(location, false);
        }
        Ok(())
    }

    pub fn take_test_action(&mut self) -> Option<TestAction> {
        self.test_action.take()
    }

    pub(crate) fn take_context_action(&mut self) -> Option<EditorContextAction> {
        self.context_action.take()
    }

    pub fn apply_edits(
        &mut self,
        root: &Path,
        edits: BTreeMap<PathBuf, Vec<TextEdit>>,
    ) -> io::Result<usize> {
        let paths = edits.keys().cloned().collect::<Vec<_>>();
        self.stage_changes(root, paths, |path, text| {
            edited_text(text, &edits[path]).ok_or_else(|| {
                io::Error::other("Language server returned invalid or overlapping edits")
            })
        })
    }

    pub(crate) fn apply_completion(
        &mut self,
        main: TextEdit,
        additional: Vec<TextEdit>,
    ) -> io::Result<()> {
        self.apply_completion_with_stops(main, additional, Vec::new(), None)
    }

    pub(crate) fn apply_completion_with_stops(
        &mut self,
        main: TextEdit,
        mut additional: Vec<TextEdit>,
        stops: Vec<Range<usize>>,
        final_offset: Option<usize>,
    ) -> io::Result<()> {
        let Some(index) = self.active_index() else {
            return Ok(());
        };
        let document = &mut self.documents[index];
        let invalid = || io::Error::other("Completion contains invalid or overlapping edits");
        let bytes = |range: Span| {
            let bytes = range.bytes(&document.text)?;
            (Position::at(&document.text, bytes.start) == range.start
                && Position::at(&document.text, bytes.end) == range.end)
                .then_some(bytes)
        };
        let range = bytes(main.range).ok_or_else(invalid)?;
        let mut start = range.start;
        for edit in &additional {
            let import = bytes(edit.range).ok_or_else(invalid)?;
            if import.end <= range.start {
                start = start
                    .checked_add(edit.new_text.len())
                    .and_then(|offset| offset.checked_sub(import.len()))
                    .ok_or_else(invalid)?;
            }
        }
        let caret = start + final_offset.unwrap_or(main.new_text.len());
        additional.push(main);
        let text = edited_text(&document.text, &additional).ok_or_else(invalid)?;
        check_source(text.as_bytes())?;
        if !text.is_char_boundary(caret) {
            return Err(invalid());
        }
        let position = Position::at(&text, caret);
        if document.text != text {
            document.replace_text(text);
            self.revision += 1;
            document.revision = self.revision;
            self.record_edit(index, self.active_pane);
        }
        if stops.is_empty() {
            self.jump = Some(Span {
                start: position,
                end: position,
            });
        } else {
            let stops = stops
                .into_iter()
                .map(|stop| start + stop.start..start + stop.end)
                .collect();
            self.documents[index].views[self.active_pane].select_template(stops, caret);
            self.jump = None;
        }
        self.focus();
        Ok(())
    }

    pub fn stage_changes(
        &mut self,
        root: &Path,
        paths: Vec<PathBuf>,
        mut change: impl FnMut(&Path, &str) -> io::Result<String>,
    ) -> io::Result<usize> {
        let mut seen = HashSet::new();
        let paths = paths
            .into_iter()
            .map(|path| {
                let canonical = path.canonicalize()?;
                if !canonical.starts_with(root) || !seen.insert(canonical.clone()) {
                    return Err(io::Error::other(
                        "Code edits must target distinct files in this project",
                    ));
                }
                Ok(canonical)
            })
            .collect::<io::Result<Vec<_>>>()?;
        self.stage_document_edits(paths, Document::read, |document| {
            change(&document.path, &document.text)
        })
    }

    /// Stage edits for distinct, canonical paths after validating every input.
    pub(crate) fn stage_document_edits(
        &mut self,
        paths: Vec<PathBuf>,
        mut load: impl FnMut(PathBuf) -> io::Result<Document>,
        mut change: impl FnMut(&Document) -> io::Result<String>,
    ) -> io::Result<usize> {
        let multi = paths.len() > 1;
        let mut prepared = Vec::new();
        for path in paths {
            let index = self.documents.iter().position(|doc| doc.path == path);
            let new_document = index.is_none().then(|| load(path)).transpose()?;
            let document = index
                .map(|index| &self.documents[index])
                .or(new_document.as_ref())
                .expect("open or newly read document");
            let text = change(document)?;
            check_source(text.as_bytes())?;
            if document.text != text {
                if multi && (document.saving || document.save_conflict) {
                    return Err(io::Error::other(format!(
                        "Resolve pending saves or conflicts in {} and retry.",
                        document.path.display()
                    )));
                }
                document.format.check_size(&text).map_err(|error| {
                    io::Error::other(format!("{} · {error}", document.path.display()))
                })?;
                prepared.push((index, new_document, text));
            }
        }
        let count = prepared.len();
        if count > 1 {
            self.batch_impact(prepared.iter().map(|(index, new_document, text)| {
                let doc = index
                    .map(|i| &self.documents[i])
                    .or(new_document.as_ref())
                    .unwrap();
                (
                    doc.path.as_path(),
                    doc.text.len(),
                    doc.saved_text.len(),
                    text.len(),
                )
            }))
            .check()?;
        }
        let mut undo = Vec::new();
        for (index, new_document, text) in prepared {
            let index = index.unwrap_or_else(|| {
                let index = self.add_document(new_document.expect("new document"));
                self.panes[self.active_pane].tabs.push(index);
                index
            });
            let doc = &self.documents[index];
            if count > 1 {
                undo.push((doc.path.clone(), self.revision + 1, doc.text.clone()));
            }
            self.replace_document_text(index, text);
            if self.active_index().is_none() {
                self.select(index);
            }
        }
        if count > 1 {
            self.batch_undo = undo;
        }
        Ok(count)
    }

    pub(crate) fn has_batch_undo(&self) -> bool {
        !self.batch_undo.is_empty()
    }
    pub(crate) fn undo_batch(&mut self) -> io::Result<()> {
        if self.batch_undo.is_empty() {
            return Err(io::Error::other(
                "No multi-file text edit available to undo.",
            ));
        }
        let indices = self
            .batch_undo
            .iter()
            .map(|(path, rev, _)| {
                self.documents
                    .iter()
                    .position(|doc| doc.path == *path && doc.revision == *rev)
                    .ok_or_else(|| {
                        io::Error::other(format!(
                            "{} changed or closed. No files were reverted. Review Local History.",
                            path.display()
                        ))
                    })
            })
            .collect::<io::Result<Vec<_>>>()?;
        for (index, (_, _, text)) in indices
            .into_iter()
            .zip(std::mem::take(&mut self.batch_undo))
        {
            self.replace_document_text(index, text);
        }
        self.focus();
        Ok(())
    }

    pub(crate) fn stage_formatted_text(
        &mut self,
        path: &Path,
        revision: u64,
        text: String,
    ) -> io::Result<bool> {
        let index = self
            .documents
            .iter()
            .position(|doc| doc.path == path && doc.revision == revision)
            .ok_or_else(|| io::Error::other("The editor version changed. Run the action again."))?;
        let text = if self.documents[index].format.line_ending != file_options::LineEnding::Mixed
            && text.contains('\r')
        {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text
        };
        check_source(text.as_bytes())?;
        if self.documents[index].text == text {
            return Ok(false);
        }
        self.replace_document_text(index, text);
        Ok(true)
    }

    fn replace_document_text(&mut self, index: usize, text: String) {
        let document = &mut self.documents[index];
        document.replace_text(text);
        self.revision += 1;
        document.revision = self.revision;
        self.record_edit(index, self.active_pane);
    }

    pub fn active_format(&self) -> Option<(&'static str, &'static str, &'static str)> {
        self.active_index().map(|index| {
            let document = &self.documents[index];
            (
                document.syntax.name(),
                document.format.encoding.label(),
                document.format.line_ending.label(),
            )
        })
    }

    pub(crate) fn active_indent_width(&self) -> Option<usize> {
        self.active_document()
            .map(|document| document.syntax.indent_width())
    }

    pub fn cursor_position(&self) -> Option<(usize, usize)> {
        self.active_index()
            .map(|index| self.documents[index].cursor_position)
    }

    pub(crate) fn column_selection_mode(&self) -> bool {
        self.active_document()
            .is_some_and(|doc| doc.views[self.active_pane].column_mode)
    }

    pub(crate) fn paint_toolbar_path(&mut self, ui: &egui::Ui, rect: egui::Rect, root: &Path) {
        let painter = ui.painter_at(rect);
        let font = egui::TextStyle::Button.resolve(ui.style());
        let colors = theme::colors(ui.ctx());
        let label = if let Some(doc) = self
            .active_document()
            .filter(|_| self.display.appearance.breadcrumbs)
        {
            let full = painter.layout_job(doc.path_label(root, &self.palette, font.clone()));
            if full.size().x <= rect.width() {
                full
            } else {
                // Keep the filename visible even when the parent directories don't fit.
                let mut name = LayoutJob::simple_singleline(doc.name(), font, colors.text);
                name.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
                painter.layout_job(name)
            }
        } else {
            painter.layout_no_wrap(
                if rect.width() >= 145.0 {
                    "Search Everywhere"
                } else {
                    "Search"
                }
                .to_owned(),
                font,
                colors.muted,
            )
        };
        let pos = egui::pos2(rect.left(), rect.center().y - label.size().y / 2.0);
        painter.galley(pos, label, colors.text);
        self.toolbar_path = true;
    }

    pub(crate) fn path_menu(&mut self, response: &egui::Response, root: &Path) {
        if let Some(path) = self.active_path() {
            let mut action = None;
            theme::context_menu(response).show(|ui| action = file_path_menu(ui, path, root));
            if action.is_some() {
                self.context_action = action;
            }
        }
    }

    pub(crate) fn file_tabs(&mut self, ui: &mut egui::Ui, root: &Path) {
        let original = ui.style().clone();
        apply_editor_visuals(ui, &self.palette);
        self.tab_bar(ui, self.active_pane, root);
        ui.set_style(original);
        self.confirm_close(ui);
    }

    pub(crate) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        markers: &[Marker],
        hints: &[Hint],
        tests: TestGutter<'_>,
    ) -> bool {
        self.ui_with_context_menus(
            ui,
            markers,
            hints,
            tests,
            ContextMenus {
                root,
                supports_code: &|_, _| false,
                breakpoint_enabled: &|_, _| true,
                bookmarks: &|_| BTreeMap::new(),
            },
        )
    }

    pub(crate) fn ui_with_context_menus(
        &mut self,
        ui: &mut egui::Ui,
        markers: &[Marker],
        hints: &[Hint],
        tests: TestGutter<'_>,
        menus: ContextMenus<'_>,
    ) -> bool {
        self.convenience_ui(ui.ctx(), menus.root);
        self.conflict_dialog_ui(ui.ctx());
        self.close_queued_tabs();
        apply_editor_visuals(ui, &self.palette);
        if self.documents.is_empty() {
            return self.empty_state(ui);
        }

        self.find_ui(ui);
        for document in &mut self.documents {
            document.focused = false;
        }
        if let Some(error) = &self.error {
            ui.colored_label(self.palette.warning, error);
        }
        let annotated = self.active_index();
        let ratio = if self.appearance_split_ratio >= 0.18 {
            self.appearance_split_ratio
        } else {
            0.5
        };
        let find = if let Some(pane) = self.appearance_maximized_pane.filter(|_| self.is_split()) {
            self.pane_ui(ui, menus, pane, markers, hints, tests)
        } else if let Some(split) = self.split {
            let horizontal = split == Split::Right;
            let layout = if horizontal {
                egui::Layout::left_to_right(egui::Align::Min)
            } else {
                egui::Layout::top_down(egui::Align::Min)
            };
            let mut first = ui.available_size_before_wrap();
            if horizontal {
                first.x = (first.x - 1.0).max(0.0) * ratio;
            } else {
                first.y = (first.y - 1.0).max(0.0) * ratio;
            }
            ui.with_layout(layout, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                let pane = |ui: &mut egui::Ui, size: egui::Vec2| {
                    ui.set_min_size(size);
                    ui.set_max_size(size);
                    ui.shrink_clip_rect(egui::Rect::from_min_size(ui.min_rect().min, size));
                };
                let left = ui
                    .allocate_ui_with_layout(
                        first,
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            pane(ui, first);
                            self.pane_ui(
                                ui,
                                menus,
                                0,
                                if annotated == self.panes[0].active {
                                    markers
                                } else {
                                    &[]
                                },
                                if annotated == self.panes[0].active {
                                    hints
                                } else {
                                    &[]
                                },
                                tests,
                            )
                        },
                    )
                    .inner;
                ui.separator();
                let remaining = ui.available_size_before_wrap();
                let right = ui
                    .allocate_ui_with_layout(
                        remaining,
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            pane(ui, remaining);
                            self.pane_ui(
                                ui,
                                menus,
                                1,
                                if annotated == self.panes[1].active {
                                    markers
                                } else {
                                    &[]
                                },
                                if annotated == self.panes[1].active {
                                    hints
                                } else {
                                    &[]
                                },
                                tests,
                            )
                        },
                    )
                    .inner;
                left || right
            })
            .inner
        } else {
            self.pane_ui(ui, menus, 0, markers, hints, tests)
        };
        self.confirm_close(ui);
        find
    }

    fn pane_ui(
        &mut self,
        ui: &mut egui::Ui,
        menus: ContextMenus<'_>,
        pane: usize,
        markers: &[Marker],
        hints: &[Hint],
        tests: TestGutter<'_>,
    ) -> bool {
        ui.push_id((ui.ctx().viewport_id(), pane), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let appearance = self.display.appearance;
            if appearance.tabs {
                ui.scope(|ui| {
                    if appearance.compact_tabs {
                        ui.spacing_mut().interact_size.y = theme::COMPACT_CONTROL_HEIGHT;
                    }
                    self.tab_bar(ui, pane, menus.root);
                });
            }
            let Some(index) = self.panes[pane].active else {
                if self.empty_state(ui) {
                    self.active_pane = pane;
                    return true;
                }
                return false;
            };
            let active = self.active_pane == pane;
            let ready = active && ui.memory(|memory| memory.allows_interaction(ui.layer_id()));
            if active && !ready && (self.focus_active || self.jump.is_some()) {
                ui.ctx().request_repaint();
            }
            let font = self.font_id();
            let document = &mut self.documents[index];
            let annotated = active
                && self.convenience.nav_path.as_ref() == Some(&document.path)
                && self.convenience.nav_revision == document.revision;
            let breadcrumbs = if annotated {
                self.convenience.breadcrumbs.as_slice()
            } else {
                &[]
            };
            if appearance.breadcrumbs {
                let mut symbols = |ui: &mut egui::Ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_height(ui.spacing().interact_size.y);
                        for (name, span) in breadcrumbs {
                            if ui.add(theme::quiet_button(name).truncate()).clicked() {
                                self.jump = Some(*span);
                                self.focus_active = true;
                            }
                        }
                    });
                };
                if self.toolbar_path && self.split.is_none() {
                    // Symbol updates must never move the first line of the editor.
                    if !breadcrumbs.is_empty() {
                        egui::TopBottomPanel::bottom(ui.id().with("code-breadcrumbs"))
                            .frame(
                                egui::Frame::new()
                                    .fill(self.palette.gutter)
                                    .inner_margin(egui::Margin::symmetric(8, 0)),
                            )
                            .show_inside(ui, symbols);
                    }
                } else {
                    if let Some(action) = document.breadcrumb(ui, menus.root, &self.palette) {
                        self.context_action = Some(action);
                    }
                    symbols(ui);
                }
            }
            if document.save_conflict
                && let Some(action) = document.conflict_banner(ui)
            {
                self.conflict_dialog =
                    Some(conflicts::ConflictDialog::new(ui.ctx(), document, action));
                ui.ctx().request_repaint();
            }
            let outcome = document.ui(
                ui,
                (pane, active, &mut self.panes[pane]),
                ready && std::mem::take(&mut self.focus_active),
                ready.then(|| self.jump.take()).flatten(),
                if ready {
                    std::mem::take(&mut self.commands)
                } else {
                    Vec::new()
                },
                DocumentAnnotations {
                    markers,
                    hints,
                    tests,
                    diff: self.inline_diff.file(&document.path, document.revision),
                    breakpoint_lines: self.breakpoints.get(&document.path),
                    debug_line: self
                        .debug_location
                        .as_ref()
                        .and_then(|(path, line)| (*path == document.path).then_some(*line)),
                    menus,
                    highlights: if annotated {
                        &self.convenience.highlights
                    } else {
                        &[]
                    },
                    smart_typing: self.convenience.settings.smart_typing,
                    display: self.display,
                    font: &font,
                    palette: &self.palette,
                },
            );
            if outcome.changed {
                self.revision += 1;
                document.revision = self.revision;
            }
            if document.views[pane].focused && !self.focus_active {
                self.active_pane = pane;
            }
            if let Some(action) = outcome.test_action {
                self.active_pane = pane;
                self.test_action = Some(action);
            }
            if let Some(action) = outcome.context_action {
                self.active_pane = pane;
                self.context_action = Some(action);
            }
            if let Some(line) = outcome.breakpoint_line {
                let path = document.path.clone();
                if let Err(error) = self.toggle_breakpoint(&path, line) {
                    self.error = Some(error.to_string());
                }
            }
            if outcome.changed {
                self.record_edit(index, pane);
            }
            false
        })
        .inner
    }

    fn empty_state(&self, ui: &mut egui::Ui) -> bool {
        let palette = &self.palette;
        ui.vertical_centered(|ui| {
            ui.add_space(((ui.available_height() - 115.0) * 0.43).max(0.0));
            ui.label(RichText::new("No file open").size(17.0).color(palette.text));
            ui.label(
                RichText::new("Choose a file in Project or search by name.").color(palette.muted),
            );
            ui.add_space(9.0);
            ui.add(
                egui::Button::new(RichText::new("Quick Open…").color(palette.text))
                    .frame_when_inactive(false)
                    .fill(hover_fill(palette))
                    .stroke(egui::Stroke::NONE),
            )
            .clicked()
        })
        .inner
    }

    fn select(&mut self, index: usize) {
        self.cancel_open();
        self.jump = None;
        self.commands.clear();
        let pane = &mut self.panes[self.active_pane];
        if !pane.tabs.contains(&index) {
            pane.tabs.push(index);
        }
        pane.active = Some(index);
        self.focus_active = true;
        self.record_recent_file(self.documents[index].path.clone(), false);
    }

    fn select_tab(&mut self, pane: usize, index: usize) {
        let origin = self.location();
        self.active_pane = pane;
        self.select(index);
        if origin != self.location() {
            self.record_navigation(origin);
        }
    }

    pub fn close_active_tab(&mut self) {
        self.cancel_open();
        if let Some(index) = self.active_index() {
            self.close_tab(self.active_pane, index);
        }
    }

    pub fn has_close_confirmation(&self) -> bool {
        self.pending_close.is_some()
    }

    fn close_tab(&mut self, pane: usize, index: usize) {
        self.cancel_open();
        #[cfg(target_os = "linux")]
        {
            self.documents[index].primary_paste[pane] = None;
        }
        if self.convenience.preview[pane].as_ref() == Some(&self.documents[index].path) {
            self.convenience.preview[pane] = None;
        }
        if self.panes[1 - pane].tabs.contains(&index) {
            self.remember_closed(pane, index);
            self.panes[pane].remove(index);
            if self.active_pane == pane {
                self.focus_active = self.active_index().is_some();
            }
        } else if self.documents[index].dirty {
            self.active_pane = pane;
            self.pending_close = Some(index);
        } else {
            self.remember_closed(pane, index);
            self.close(index);
        }
    }

    fn close(&mut self, index: usize) {
        let document = self.documents.remove(index);
        for preview in &mut self.convenience.preview {
            if preview.as_ref() == Some(&document.path) {
                *preview = None;
            }
        }
        self.revision += 1;
        self.pending_close = None;
        self.error = None;
        for pane in &mut self.panes {
            pane.remove(index);
            for tab in &mut pane.tabs {
                *tab -= usize::from(*tab > index);
            }
            for tab in &mut pane.hidden_tabs {
                *tab -= usize::from(*tab > index);
            }
            if let Some(active) = &mut pane.active {
                *active -= usize::from(*active > index);
            }
        }
        self.focus_active = self.active_index().is_some();
    }

    fn confirm_close(&mut self, ui: &egui::Ui) {
        let Some(index) = self.pending_close else {
            return;
        };
        if !self.documents[index].dirty {
            if self.waiting_for_format {
                return;
            }
            self.remember_closed(self.active_pane, index);
            self.close(index);
            return;
        }
        let dialog = dialog::show(
            ui.ctx(),
            ui.make_persistent_id("close editor tab"),
            440.0,
            |ui| {
                dialog::heading(ui, "Save Changes?");
                ui.label(self.documents[index].name());
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().warn_fg_color, error);
                }
                let saving = self.documents[index].saving;
                if saving {
                    ui.label("Saving changes…");
                }
                dialog::footer(ui, |ui| {
                    if theme::primary_action(ui, !saving, "Save and Close").clicked() {
                        let path = self.documents[index].path.clone();
                        if let Err(error) = self.start_save(ui.ctx(), &[path], true) {
                            self.error = Some(error.to_string());
                        }
                    }
                    if ui.add(theme::action_button("Cancel")).clicked() {
                        self.pending_close = None;
                    }
                    if ui
                        .add_enabled(!saving, theme::action_button("Discard Changes"))
                        .clicked()
                    {
                        self.remember_closed(self.active_pane, index);
                        self.close(index);
                    }
                });
            },
        );
        if dialog.should_close() {
            self.pending_close = None;
            self.close_queue.clear();
        }
    }
}

fn hover_fill(palette: &EditorPalette) -> Color32 {
    if *palette == SILL_EDITOR_PALETTE {
        theme::HOVER
    } else {
        palette.gutter.lerp_to_gamma(palette.selection, 0.45)
    }
}

pub(crate) fn apply_editor_visuals(ui: &mut egui::Ui, palette: &EditorPalette) {
    if *palette == SILL_EDITOR_PALETTE {
        return;
    }
    let visuals = ui.visuals_mut();
    visuals.dark_mode = palette.background.intensity() < palette.text.intensity();
    visuals.override_text_color = None;
    visuals.weak_text_color = Some(palette.muted);
    visuals.hyperlink_color = palette.accent;
    visuals.extreme_bg_color = palette.background;
    visuals.text_edit_bg_color = Some(palette.background);
    visuals.faint_bg_color = palette.active_line;
    visuals.code_bg_color = palette.gutter;
    visuals.window_fill = palette.gutter;
    visuals.window_stroke.color = palette.border;
    visuals.warn_fg_color = palette.warning;
    visuals.error_fg_color = palette.error;
    visuals.selection.bg_fill = palette.selection;
    visuals.selection.stroke.color = palette.text;
    visuals.text_cursor.stroke.color = palette.text;

    let widgets = &mut visuals.widgets;
    for (widget, fill, border) in [
        (&mut widgets.noninteractive, palette.gutter, palette.border),
        (&mut widgets.inactive, palette.active_line, palette.border),
        (&mut widgets.hovered, hover_fill(palette), palette.accent),
        (&mut widgets.active, palette.selection, palette.accent),
        (&mut widgets.open, palette.gutter, palette.accent),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke.color = border;
        widget.fg_stroke.color = palette.text;
    }
}

fn preserve_source_selection_colors(
    ui: &egui::Ui,
    first_shape: egui::layers::ShapeIdx,
    source: Arc<egui::Galley>,
    output: &mut egui::text_edit::TextEditOutput,
) {
    if Arc::ptr_eq(&source, &output.galley) {
        return;
    }
    ui.ctx().graphics_mut(|graphics| {
        let list = graphics.entry(ui.layer_id());
        let Some(index) =
            list.all_entries()
                .enumerate()
                .skip(first_shape.0)
                .find_map(|(index, clipped)| match &clipped.shape {
                    egui::Shape::Text(text) if Arc::ptr_eq(&text.galley, &output.galley) => {
                        Some(egui::layers::ShapeIdx(index))
                    }
                    _ => None,
                })
        else {
            return;
        };

        // TextEdit adds its selection fill to a copy of the source galley and recolors the
        // selected glyphs. Release our reference to its copy before restoring the glyph colors.
        output.galley = Arc::clone(&source);
        list.mutate_shape(index, |clipped| {
            let egui::Shape::Text(text) = &mut clipped.shape else {
                return;
            };
            let rows = &mut Arc::make_mut(&mut text.galley).rows;
            let y = text.pos.y;
            let first = rows.partition_point(|row| row.max_y() + y <= clipped.clip_rect.top());
            let end = rows.partition_point(|row| row.min_y() + y < clipped.clip_rect.bottom());
            let visible_rows = rows.get_mut(first..end).unwrap_or_default();
            for (row, original) in visible_rows.iter_mut().zip(&source.rows[first..]) {
                if Arc::ptr_eq(&row.row, &original.row) {
                    continue;
                }
                let visuals = &mut Arc::make_mut(&mut row.row).visuals;
                let glyphs = visuals.glyph_vertex_range.clone();
                for (vertex, original) in visuals.mesh.vertices[glyphs.clone()]
                    .iter_mut()
                    .zip(&original.visuals.mesh.vertices[glyphs])
                {
                    vertex.color = original.color;
                }
            }
        });
    });
}

fn tab_menu(
    ui: &mut egui::Ui,
    document: &Document,
    root: &Path,
    split: bool,
    pinned: bool,
    position: usize,
    tab_count: usize,
) -> Option<TabAction> {
    if let Some(action) = tab_menu_items(
        ui,
        [
            (document.dirty, Icon::Save, "Save File", TabAction::Save),
            (true, Icon::Close, "Close Tab", TabAction::Close),
            (
                tab_count > 1,
                Icon::Close,
                "Close Other Tabs",
                TabAction::CloseOthers,
            ),
            (true, Icon::History, "Reopen Closed Tab", TabAction::Reopen),
            (
                true,
                Icon::Pin,
                if pinned { "Unpin Tab" } else { "Pin Tab" },
                TabAction::Pin,
            ),
        ],
    ) {
        return Some(action);
    }
    if let Some(action) = icons::submenu(ui, Icon::Close, "Close Tabs", |ui| {
        tab_menu_items(
            ui,
            [
                (
                    position > 0,
                    Icon::Close,
                    "Close Tabs to the Left",
                    TabAction::CloseToLeft,
                ),
                (
                    position + 1 < tab_count,
                    Icon::Close,
                    "Close Tabs to the Right",
                    TabAction::CloseToRight,
                ),
                (
                    true,
                    Icon::Close,
                    "Close Unchanged Tabs",
                    TabAction::CloseUnchanged,
                ),
                (true, Icon::Close, "Close All Tabs", TabAction::CloseAll),
            ],
        )
    })
    .inner
    .flatten()
    {
        return Some(action);
    }
    if let Some(action) = icons::submenu(ui, Icon::Split, "Move or Split Tab", |ui| {
        tab_menu_items(
            ui,
            [
                (true, Icon::Back, "Move Tab Left", TabAction::MoveLeft),
                (true, Icon::Forward, "Move Tab Right", TabAction::MoveRight),
                (
                    true,
                    Icon::Split,
                    "Move Tab to Other Split",
                    TabAction::MoveToSplit,
                ),
                (
                    true,
                    Icon::Split,
                    "Split Right",
                    TabAction::Split(Split::Right),
                ),
                (
                    true,
                    Icon::Split,
                    "Split Below",
                    TabAction::Split(Split::Below),
                ),
                (split, Icon::Split, "Remove Split", TabAction::Unsplit),
            ],
        )
    })
    .inner
    .flatten()
    {
        return Some(action);
    }
    ui.separator();
    icons::submenu(ui, Icon::File, "File Actions", |ui| {
        file_path_menu(ui, &document.path, root).map(TabAction::Context)
    })
    .inner
    .flatten()
}

fn tab_menu_items(
    ui: &mut egui::Ui,
    items: impl IntoIterator<Item = (bool, Icon, &'static str, TabAction)>,
) -> Option<TabAction> {
    for (enabled, icon, label, action) in items {
        if ui
            .add_enabled(enabled, icons::button(icon, label))
            .clicked()
        {
            ui.close();
            return Some(action);
        }
    }
    None
}

fn file_path_menu(ui: &mut egui::Ui, path: &Path, root: &Path) -> Option<EditorContextAction> {
    if ui
        .add(icons::button(Icon::Copy, "Copy Absolute Path"))
        .clicked()
    {
        ui.ctx().copy_text(path.to_string_lossy().into_owned());
        ui.close();
    }
    if let Some(name) = path.file_name()
        && ui
            .add(icons::button(Icon::Copy, "Copy File Name"))
            .clicked()
    {
        ui.ctx().copy_text(name.to_string_lossy().into_owned());
        ui.close();
    }
    if let Ok(relative) = path.strip_prefix(root) {
        if ui
            .add(icons::button(Icon::Copy, "Copy Relative Path"))
            .clicked()
        {
            ui.ctx().copy_text(relative.to_string_lossy().into_owned());
            ui.close();
        }
        if ui
            .add(icons::button(Icon::Reveal, "Reveal in Project"))
            .clicked()
        {
            ui.close();
            return Some(EditorContextAction::Reveal(path.to_path_buf()));
        }
    }
    if ui
        .add(icons::button(Icon::Project, "Show in File Manager"))
        .clicked()
    {
        ui.close();
        return Some(EditorContextAction::RevealInFileManager(path.to_path_buf()));
    }
    if let Some(parent) = path.parent()
        && ui
            .add(icons::button(Icon::Terminal, "Open Terminal Here"))
            .clicked()
    {
        ui.close();
        return Some(EditorContextAction::OpenTerminal(parent.to_path_buf()));
    }
    if ui
        .add(icons::button(Icon::History, "Local History…"))
        .clicked()
    {
        ui.close();
        return Some(EditorContextAction::LocalHistory(path.to_path_buf()));
    }
    None
}

fn push_location(stack: &mut VecDeque<EditorLocation>, location: Option<EditorLocation>) {
    if let Some(location) = location
        && stack.back() != Some(&location)
    {
        if stack.len() == MAX_NAVIGATION_LOCATIONS {
            stack.pop_front();
        }
        stack.push_back(location);
    }
}

impl Pane {
    fn remove(&mut self, index: usize) {
        self.hidden_tabs.retain(|tab| *tab != index);
        if let Some(tab) = self.tabs.iter().position(|&item| item == index) {
            self.tabs.remove(tab);
            if self.active == Some(index) {
                self.layout = Default::default();
                self.active = self.tabs.get(tab).or_else(|| self.tabs.last()).copied();
            }
        }
    }
}

impl Document {
    pub(crate) fn disk_snapshot(&self) -> Arc<Vec<u8>> {
        self.disk_bytes.clone()
    }

    pub(crate) fn read(path: PathBuf) -> io::Result<Self> {
        let disk_stamp = fs::metadata(&path)
            .ok()
            .and_then(|metadata| disk_stamp(&metadata));
        let disk_bytes = read_file_bytes(&path)?;
        Self::from_bytes(path, disk_bytes, disk_stamp)
    }

    pub(crate) fn has_unsaved_changes(&self) -> bool {
        self.dirty
    }
    pub(crate) fn recovery_formats(&self) -> (DraftFormat, DraftFormat) {
        (self.saved_format, self.format)
    }

    pub(crate) fn from_bytes(
        path: PathBuf,
        disk_bytes: Vec<u8>,
        disk_stamp: Option<(u64, SystemTime)>,
    ) -> io::Result<Self> {
        let (text, format) = file_options::Format::decode(&disk_bytes)?;
        let syntax = Syntax::from_path(&path);
        Ok(Self {
            path,
            saved_text: text.clone(),
            text,
            disk_bytes: Arc::new(disk_bytes),
            disk_stamp,
            format,
            saved_format: format,
            dirty: false,
            saving: false,
            save_conflict: false,
            syntax,
            shell_injection: false,
            structure: None,
            rust_tokens: Default::default(),
            test_markers: None,
            cursor_position: (1, 1),
            views: Default::default(),
            history: Default::default(),
            menu_commands: [None, None],
            #[cfg(target_os = "linux")]
            primary_paste: [None, None],
            revision: 0,
            saved_revision: 0,
            selection: Span::default(),
            hover: None,
            caret_anchor: egui::Pos2::ZERO,
            focused: false,
        })
    }

    fn replace_text(&mut self, text: String) {
        self.history.add_undo(&self.text);
        let (old, new) = changed_range(&self.text, &text);
        for view in &mut self.views {
            view.source_changed(&old, new.len());
        }
        self.text = text;
        self.test_markers = None;
        self.history.add_undo(&self.text);
        self.structure = None;
        self.update_dirty();
    }

    fn update_dirty(&mut self) {
        self.dirty =
            self.saving || self.text != self.saved_text || self.format != self.saved_format;
        if !self.dirty {
            self.save_conflict = false;
        }
    }

    pub fn saved_text(&self) -> &str {
        &self.saved_text
    }

    pub(crate) fn syntax(&self) -> Syntax {
        self.syntax
    }

    fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or(self.path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }

    fn path_label(&self, root: &Path, palette: &EditorPalette, font: FontId) -> LayoutJob {
        let parent = self.path.parent().unwrap_or(&self.path);
        let directory = if let Ok(relative) = parent.strip_prefix(root) {
            root.file_name().map_or(root, Path::new).join(relative)
        } else {
            parent.to_path_buf()
        };
        let mut job = LayoutJob::default();
        for component in directory.components() {
            job.append(
                &component.as_os_str().to_string_lossy(),
                0.0,
                egui::TextFormat::simple(font.clone(), palette.muted),
            );
            job.append(
                "  ›  ",
                0.0,
                egui::TextFormat::simple(font.clone(), palette.comment),
            );
        }
        job.append(
            &self.name(),
            0.0,
            egui::TextFormat::simple(font, palette.text),
        );
        job
    }

    fn breadcrumb(
        &self,
        ui: &mut egui::Ui,
        root: &Path,
        palette: &EditorPalette,
    ) -> Option<EditorContextAction> {
        let job = self.path_label(root, palette, FontId::proportional(11.0));
        let response = egui::Frame::new()
            .fill(palette.gutter)
            .inner_margin(egui::Margin::symmetric(theme::PANEL_INSET, 4))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.add(
                    egui::Label::new(job)
                        .truncate()
                        .selectable(false)
                        .sense(egui::Sense::click()),
                )
                .on_hover_text(self.path.to_string_lossy())
            });
        let bar = response.response.rect;
        ui.painter().line_segment(
            [bar.left_bottom(), bar.right_bottom()],
            egui::Stroke::new(1.0_f32, palette.border),
        );
        let mut action = None;
        theme::context_menu(&response.inner).show(|ui| {
            action = file_path_menu(ui, &self.path, root);
        });
        action
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        (pane, active, pane_state): (usize, bool, &mut Pane),
        focus: bool,
        jump: Option<Span>,
        mut commands: Vec<EditorCommand>,
        annotations: DocumentAnnotations<'_, '_>,
    ) -> DocumentOutcome {
        let DocumentAnnotations {
            markers,
            hints,
            mut tests,
            diff,
            breakpoint_lines,
            debug_line,
            menus,
            highlights,
            smart_typing,
            display,
            font,
            palette,
        } = annotations;
        if self.dirty || tests.status_path != Some(self.path.as_path()) {
            tests.statuses = None;
        }
        if self.dirty || tests.coverage_path != Some(self.path.as_path()) {
            tests.covered_lines = &[];
            tests.missed_lines = &[];
        }
        let appearance = display.appearance;
        let large = self.text.len() > 1024 * 1024;
        let mut web_layout = None;
        let structure = self.structure.get_or_insert_with(|| {
            if large {
                self.rust_tokens = Default::default();
                return crate::editing::CodeStructure::lines_only(&self.text);
            }
            self.rust_tokens.update(self.syntax, &self.text);
            if matches!(self.syntax, Syntax::JavaScript | Syntax::TypeScript) {
                let (job, structure) =
                    web::highlight_with_structure(self.syntax, &self.text, font, palette);
                web_layout = Some(job);
                return structure;
            }
            crate::editing::structure_with_tokens(self.syntax, &self.text, &self.rust_tokens.tokens)
        });
        let test_mode = match self.syntax {
            _ if large => None,
            Syntax::Python if tests.pytest && tests.unittest => Some(TestMarkerKind::Python),
            Syntax::Python if tests.pytest => Some(TestMarkerKind::Pytest),
            Syntax::Python if tests.unittest => Some(TestMarkerKind::Unittest),
            Syntax::Rust if tests.rust => Some(TestMarkerKind::Rust),
            Syntax::JavaScript | Syntax::TypeScript if tests.javascript => {
                Some(TestMarkerKind::JavaScript)
            }
            _ => None,
        };
        let test_markers = if let Some(test_mode) = test_mode {
            if self
                .test_markers
                .as_ref()
                .is_none_or(|(mode, _)| *mode != test_mode)
            {
                let markers = match test_mode {
                    TestMarkerKind::Pytest | TestMarkerKind::Python | TestMarkerKind::Unittest => {
                        python_markers(&self.path, &self.text, tests.pytest, tests.unittest)
                    }
                    TestMarkerKind::Rust => rust_markers(&self.text, structure),
                    TestMarkerKind::JavaScript => javascript_markers(&self.text, structure),
                };
                self.test_markers = Some((test_mode, markers));
            }
            self.test_markers
                .as_ref()
                .map_or(&[] as &[TestMarker], |(_, markers)| markers.as_slice())
        } else {
            &[]
        };
        let mut test_action = None;
        let mut breakpoint_line = None;
        let mut context_action = None;
        if active {
            self.hover = None;
        }
        let (view, other) = if pane == 0 {
            let [view, other] = &mut self.views;
            (view, other)
        } else {
            let [other, view] = &mut self.views;
            (view, other)
        };
        view.focused = false;
        let mut changed = false;
        let editor_rect = ui.available_rect_before_wrap();
        let width = (editor_rect.width() - 4.0).max(0.0);
        let height = editor_rect.height().max(0.0);
        let (space_width, digit_width) =
            ui.fonts_mut(|fonts| (fonts.glyph_width(font, ' '), fonts.glyph_width(font, '0')));
        let number_columns = structure.line_count.ilog10() + 1;
        let debug_source = is_debug_source(&self.path);
        let bookmarks = (menus.bookmarks)(&self.path);
        let breakpoint_left = GUTTER_TEST_LEFT
            + if test_mode.is_some() {
                GUTTER_TEST_WIDTH
            } else {
                0.0
            };
        let bookmark_left = breakpoint_left
            + if debug_source {
                GUTTER_BREAKPOINT_WIDTH
            } else {
                0.0
            };
        let number_left = bookmark_left + GUTTER_BOOKMARK_WIDTH;
        let number_right_inset = GUTTER_FOLD_WIDTH + GUTTER_EDGE_WIDTH;
        let min_gutter_width =
            number_left + (digit_width * number_columns as f32).ceil() + number_right_inset + 4.0;
        let max_gutter_width = (width - 72.0).max(min_gutter_width);
        let resize_id = ui.make_persistent_id("gutter resize");
        let preferred_gutter_width = &mut pane_state.gutter_width;
        let mut gutter_width = preferred_gutter_width
            .unwrap_or(min_gutter_width)
            .clamp(min_gutter_width, max_gutter_width);
        // Read the drag before laying out the source so it follows the divider in the same frame.
        if let Some(resize) = ui.ctx().read_response(resize_id) {
            if resize.double_clicked() {
                *preferred_gutter_width = None;
                gutter_width = min_gutter_width;
            } else if resize.dragged_by(egui::PointerButton::Primary)
                && let Some(pointer) = resize.interact_pointer_pos()
            {
                gutter_width =
                    (pointer.x - editor_rect.left()).clamp(min_gutter_width, max_gutter_width);
                *preferred_gutter_width = Some(gutter_width);
            }
        }
        let mut edited_structure = None;
        let regions = &structure.folds;
        view.retain_folds(regions);
        if !display.smooth {
            ui.style_mut().scroll_animation = egui::style::ScrollAnimation::none();
        }
        let scroll = egui::ScrollArea::new([!display.soft_wrap, true])
            .wheel_scroll_multiplier(egui::vec2(1., display.scroll_speed))
            .auto_shrink([false, false])
            .id_salt((&self.path, "editor content"))
            .scroll_source(ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL);
        let scroll = if std::mem::take(&mut view.restore_scroll) {
            scroll.scroll_offset(view.scroll.unwrap_or_default())
        } else {
            scroll
        };
        let offset = scroll
            .show_viewport(ui, |ui, viewport| {
                let viewport = egui::Rect::from_min_size(editor_rect.min, viewport.size());
                let viewport_clip = ui.clip_rect().intersect(viewport);
                ui.set_clip_rect(viewport_clip);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let minimum_width = (width - gutter_width).max(0.0);
                    let gutter_origin = egui::pos2(viewport.left(), ui.cursor().min.y);
                    let gutter_background = ui.painter().add(egui::Shape::Noop);
                    let line_highlight = ui.painter().add(egui::Shape::Noop);
                    let indent_guides = ui.painter().add(egui::Shape::Noop);
                    ui.allocate_space(egui::vec2(gutter_width, 1.0));
                    let id = ui.make_persistent_id((&self.path, "source"));
                    if focus {
                        ui.memory_mut(|memory| memory.request_focus(id));
                    }
                    let jump = jump.and_then(|span| span.bytes(&self.text));
                    if let Some(range) = &jump {
                        let end = range.end.max(range.start + 1);
                        view.folded
                            .retain(|fold| fold.end < range.start || fold.start >= end);
                        view.set_selection(Some(range.clone()));
                    }
                    let has_focus = ui.memory(|memory| memory.has_focus(id));
                    let menu_command = has_focus.then(|| self.menu_commands[pane].take()).flatten();
                    if let Some(SourceCommand::Edit(command)) = menu_command {
                        commands.push(command);
                    }
                    let scroll_to_command =
                        commands.iter().any(|command| command.scrolls_to_caret());
                    let mut scroll_to_column = false;
                    if !commands.is_empty() {
                        let before = commands
                            .iter()
                            .any(|command| command.is_edit())
                            .then(|| self.text.clone());
                        for command in commands.drain(..) {
                            let revised = (changed && command.needs_structure())
                                .then(|| code_structure(self.syntax, &self.text));
                            changed |= view.apply_editor_command(
                                command,
                                &mut self.text,
                                self.syntax,
                                revised.as_ref().unwrap_or(structure),
                            );
                        }
                        if let Some(before) = before.filter(|before| *before != self.text) {
                            if check_source(self.text.as_bytes()).is_ok() {
                                let (old, new) = changed_range(&before, &self.text);
                                other.source_changed(&old, new.len());
                                self.history.add_undo(&before);
                                self.history.add_undo(&self.text);
                            } else {
                                self.text = before;
                                *view = View::default();
                                changed = false;
                            }
                        }
                    }
                    #[cfg(target_os = "linux")]
                    if let Some(text) = mouse::PrimaryPaste::take_text(
                        &mut self.primary_paste[pane],
                        ui,
                        active && has_focus && !focus && !changed && jump.is_none(),
                        self.revision,
                        view.selection.as_ref(),
                    ) {
                        ui.input_mut(|input| input.events.push(egui::Event::Paste(text)));
                    }
                    let before_multi = if has_focus {
                        scroll_to_column = view.column_input(&self.text, ui);
                        let time = ui.input(|input| input.time);
                        self.history.begin_frame(time, &self.text);
                        let (undo, redo) = ui.input_mut(|input| {
                            use egui::{Key, Modifiers as M};
                            let redo = matches!(menu_command, Some(SourceCommand::Redo))
                                || input.consume_key(M::COMMAND | M::SHIFT, Key::Z)
                                || input.consume_key(M::COMMAND, Key::Y);
                            let undo = !redo
                                && (matches!(menu_command, Some(SourceCommand::Undo))
                                    || input.consume_key(M::COMMAND, Key::Z));
                            (undo, redo)
                        });
                        if let Some(text) = if undo {
                            self.history.undo(&self.text)
                        } else if redo {
                            self.history.redo(&self.text)
                        } else {
                            None
                        } {
                            let (old, new) = changed_range(&self.text, text);
                            view.source_changed(&old, new.len());
                            other.source_changed(&old, new.len());
                            self.text.clone_from(text);
                            changed = true;
                        }
                        if view.needs_multi_input(ui) {
                            Some(self.text.clone())
                        } else {
                            if (smart_typing || view.has_template_stops())
                                && ui.input(|input| !input.events.is_empty())
                                && let Some((old, inserted)) =
                                    view.smart_input(&mut self.text, ui, self.syntax, smart_typing)
                            {
                                other.source_changed(&old, inserted);
                                self.history.edited(time, &self.text);
                                changed = true;
                            }
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(before) = before_multi {
                        view.multi_input(&mut self.text, ui);
                        if self.text != before {
                            let (old, new) = changed_range(&before, &self.text);
                            other.source_changed(&old, new.len());
                            let time = ui.input(|input| input.time);
                            self.history.edited(time, &self.text);
                            changed = true;
                        }
                    }
                    let mut buffer = SourceBuffer::new(&mut self.text, &mut view.folded)
                        .track_manual_folds(&mut view.custom_folds);
                    if std::mem::take(&mut view.reset_cursor) {
                        let mut state =
                            egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                        let selection = view.selection.as_ref().map(|range| {
                            let start = buffer.cursor(range.start);
                            let end = buffer.cursor(range.end);
                            if view.selection_backwards {
                                CCursorRange::two(end, start)
                            } else {
                                CCursorRange::two(start, end)
                            }
                        });
                        state.cursor.set_char_range(selection);
                        state.store(ui.ctx(), id);
                    }
                    let shell_injection = self.shell_injection && ci_shell::supports(&self.path);
                    let mut highlight = |source: &str, previous: Option<&LayoutJob>| {
                        if large || source.len() > 1024 * 1024 {
                            edited_structure = None;
                            return LayoutJob::simple(
                                source.to_owned(),
                                font.clone(),
                                palette.text,
                                f32::INFINITY,
                            );
                        }
                        if shell_injection {
                            ci_shell::highlight(source, font, palette)
                        } else {
                            if let Some(previous) = previous {
                                if !changed
                                    && previous.text.len() <= 1024 * 1024
                                    && let Some((job, updated)) = incremental::identifier_edit(
                                        self.syntax,
                                        previous,
                                        source,
                                        edited_structure.as_ref().unwrap_or(structure),
                                        font,
                                        palette,
                                    )
                                {
                                    edited_structure = Some(updated);
                                    return job;
                                }
                                // A delimiter can change how the rest of the file is parsed.
                                // Keep this full analysis for the next frame as well.
                                if matches!(self.syntax, Syntax::JavaScript | Syntax::TypeScript) {
                                    let (job, updated) = web::highlight_with_structure(
                                        self.syntax,
                                        source,
                                        font,
                                        palette,
                                    );
                                    web_layout = Some(job);
                                    edited_structure = Some(updated);
                                } else if matches!(
                                    self.syntax,
                                    Syntax::Rust | Syntax::Python | Syntax::Vue
                                ) {
                                    self.rust_tokens.update(self.syntax, source);
                                    edited_structure = Some(crate::editing::structure_with_tokens(
                                        self.syntax,
                                        source,
                                        &self.rust_tokens.tokens,
                                    ));
                                }
                            }
                            let mut job = web_layout
                                .take()
                                .filter(|job| job.text == source)
                                .or_else(|| self.rust_tokens.highlight(source, font, palette))
                                .unwrap_or_else(|| self.syntax.highlight(source, font, palette));
                            if appearance.rainbow
                                && (!changed || edited_structure.is_some())
                                && source.len() <= 1024 * 1024
                                && matches!(
                                    self.syntax,
                                    Syntax::Rust
                                        | Syntax::JavaScript
                                        | Syntax::TypeScript
                                        | Syntax::Json
                                        | Syntax::Python
                                        | Syntax::Vue
                                        | Syntax::Css
                                )
                            {
                                color_pairs(
                                    &mut job,
                                    edited_structure.as_ref().unwrap_or(structure),
                                    palette,
                                );
                            }
                            job
                        }
                    };
                    if buffer.has_folds()
                        && view
                            .layout
                            .as_ref()
                            .is_none_or(|job| job.text != buffer.as_str())
                    {
                        view.layout = Some(Arc::new(
                            buffer.project_layout(highlight(buffer.source, None)),
                        ));
                    }
                    let unfolded = !buffer.has_folds();
                    let visible = if ui.ctx().accesskit_node_builder(id, |_| ()).is_some() {
                        None
                    } else {
                        let top = viewport_clip.top() - gutter_origin.y - 8.;
                        Some(top..top + viewport_clip.height())
                    };
                    let mut source_galley = None;
                    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _: f32| {
                        let text = text.as_str();
                        let job = view
                            .layout
                            .get_or_insert_with(|| Arc::new(highlight(text, None)));
                        if job.text != text {
                            *job = Arc::new(highlight(
                                text,
                                (unfolded && source_galley.is_some()).then_some(job.as_ref()),
                            ));
                        }
                        let wrap = if display.soft_wrap {
                            (minimum_width - 20.0).max(1.0).round()
                        } else {
                            f32::INFINITY
                        };
                        if job.wrap.max_width != wrap {
                            Arc::make_mut(job).wrap.max_width = wrap;
                        }
                        let galley = ui.fonts_mut(|fonts| {
                            pane_state
                                .layout
                                .layout_viewport(fonts, job, visible.clone())
                        });
                        source_galley = Some(Arc::clone(&galley));
                        galley
                    };
                    let previous_cursor = egui::TextEdit::load_state(ui.ctx(), id)
                        .and_then(|state| state.cursor.char_range());
                    let mut text_clip = viewport_clip;
                    text_clip.min.x = text_clip.min.x.max(gutter_origin.x + gutter_width);
                    ui.set_clip_rect(text_clip);
                    let first_shape = ui
                        .ctx()
                        .graphics_mut(|graphics| graphics.entry(ui.layer_id()).next_idx());
                    // The caret is a timed toggle. Waking a frame early for
                    // each blink spins through extra repaints until it toggles.
                    let predicted = ui.input_mut(|input| std::mem::take(&mut input.predicted_dt));
                    let mut output = egui::TextEdit::multiline(&mut buffer)
                        .id(id)
                        .code_editor()
                        .font(font.clone())
                        .cursor_at_end(false)
                        .frame(false)
                        .margin(egui::Margin::symmetric(10, 8))
                        .desired_rows(1)
                        .min_size(egui::vec2(minimum_width, height))
                        .desired_width((minimum_width - 20.0).max(0.0))
                        .layouter(&mut layouter)
                        .show(ui);
                    ui.input_mut(|input| input.predicted_dt = predicted);
                    ui.ctx().accesskit_node_builder(output.response.id, |node| {
                        node.set_label(format!(
                            "{} — editor",
                            self.path
                                .file_name()
                                .unwrap_or(self.path.as_os_str())
                                .to_string_lossy()
                        ));
                    });
                    if let Some(source) = source_galley {
                        preserve_source_selection_colors(ui, first_shape, source, &mut output);
                    }
                    let text_painter = ui.painter().clone();
                    ui.set_clip_rect(viewport_clip);
                    // Avoid retaining duplicate full snapshots for every edit
                    // or cursor move. Sill handles undo/redo across both panes.
                    if output.cursor_range != previous_cursor || !buffer.edits.is_empty() {
                        output.state.clear_undoer();
                    }
                    if !buffer.edits.is_empty() {
                        for (range, inserted) in &buffer.edits {
                            other.source_changed(range, *inserted);
                        }
                        view.extra.clear();
                        view.needle.clear();
                        self.history
                            .edited(ui.input(|input| input.time), buffer.source);
                        changed = true;
                    }
                    let mut clear_selection_history = false;
                    let gesture = mouse::primary_rectangle(
                        ui,
                        &output,
                        previous_cursor,
                        &buffer,
                        view.column_mode,
                    )
                    .or_else(|| mouse::middle_gesture(ui, &output, previous_cursor, &buffer));
                    let context_cursor = if let Some(gesture) = gesture {
                        match gesture {
                            mouse::SourceGesture::Preserve => previous_cursor,
                            mouse::SourceGesture::Rectangle { cursor, other_rows } => {
                                let [start, end] = cursor.sorted_cursors();
                                let start = buffer.source_byte(start.index, false);
                                let end = buffer.source_byte(end.index, false);
                                view.selection = Some(start..end);
                                view.extra = other_rows;
                                view.needle.clear();
                                clear_selection_history = true;
                                Some(cursor)
                            }
                            mouse::SourceGesture::Navigate { cursor, action }
                                if (menus.supports_code)(&self.path, action) =>
                            {
                                context_action = Some(match action {
                                    CodeAction::Definition => {
                                        EditorContextAction::DefinitionAt(Position::at(
                                            buffer.source,
                                            buffer.source_byte(cursor.index, false),
                                        ))
                                    }
                                    _ => EditorContextAction::Code(action),
                                });
                                Some(CCursorRange::one(cursor))
                            }
                            mouse::SourceGesture::Navigate { .. } => previous_cursor,
                            #[cfg(target_os = "linux")]
                            mouse::SourceGesture::PrimaryPaste(cursor) => {
                                let caret = buffer.source_byte(cursor.index, false);
                                self.primary_paste[pane] =
                                    mouse::PrimaryPaste::start(ui, self.revision, caret);
                                Some(CCursorRange::one(cursor))
                            }
                        }
                    } else if output.response.secondary_clicked()
                        && let Some(pointer) = output.response.interact_pointer_pos()
                    {
                        let cursor = output.galley.cursor_from_pos(pointer - output.galley_pos);
                        let byte = buffer.source_byte(cursor.index, false);
                        let selected = view
                            .selection
                            .iter()
                            .chain(&view.extra)
                            .any(|range| range.start <= byte && byte <= range.end);
                        if selected {
                            previous_cursor.or(Some(CCursorRange::one(cursor)))
                        } else {
                            Some(CCursorRange::one(cursor))
                        }
                    } else if output.response.dragged_by(egui::PointerButton::Secondary)
                        || (output.response.is_pointer_button_down_on()
                            && ui.input(|input| {
                                input.pointer.button_pressed(egui::PointerButton::Secondary)
                            }))
                    {
                        // TextEdit starts a selection on any button press.
                        previous_cursor
                    } else {
                        None
                    };
                    if let Some(range) = context_cursor {
                        output.state.cursor.set_char_range(Some(range));
                        output.state.store(ui.ctx(), id);
                        output.cursor_range = Some(range);
                        output.response.request_focus();
                        self.hover = None;
                        ui.ctx().request_repaint();
                    }
                    // TextEdit surrenders focus on an outside click, including the control
                    // that explicitly sent focus back to this pane.
                    if focus && output.response.clicked_elsewhere() {
                        output.response.request_focus();
                    }
                    view.focused = output.response.has_focus();
                    if active || view.focused {
                        self.focused |= view.focused;
                    }
                    let position = |cursor: CCursor| {
                        Position::at(buffer.source, buffer.source_byte(cursor.index, false))
                    };
                    // Find can move the source selection while its query field has focus.
                    let cursor_range = match output.cursor_range {
                        None if jump.is_some() => previous_cursor,
                        range => range,
                    };
                    if let Some(range) = cursor_range {
                        let [start, end] = range.sorted_cursors();
                        let from = buffer.source_byte(start.index, false);
                        let to = buffer.source_byte(end.index, false);
                        let selection = from..to;
                        let press = output.response.is_pointer_button_down_on()
                            && ui.input(|input| {
                                input.pointer.button_pressed(egui::PointerButton::Primary)
                            });
                        let add_cursor = press && ui.input(|input| input.modifiers.alt);
                        if add_cursor {
                            if view.selection.as_ref() != Some(&selection) {
                                view.extra.retain(|range| *range != selection);
                                if let Some(previous) = &view.selection {
                                    view.extra.push(previous.clone());
                                }
                                view.needle.clear();
                            }
                        } else if press || view.selection.as_ref() != Some(&selection) {
                            view.extra.clear();
                            view.needle.clear();
                        }
                        clear_selection_history |= view.selection.as_ref() != Some(&selection);
                        view.selection = Some(selection);
                        view.selection_backwards = range.primary.index < range.secondary.index;
                        let rect = output
                            .galley
                            .pos_from_cursor(range.primary)
                            .translate(output.galley_pos.to_vec2());
                        if active || view.focused {
                            self.selection = Span {
                                start: position(start),
                                end: position(end),
                            };
                            self.caret_anchor = rect.left_bottom();
                            let caret = position(range.primary);
                            let position = (caret.line as usize + 1, caret.character as usize + 1);
                            if position != self.cursor_position {
                                self.cursor_position = position;
                                ui.ctx().request_repaint();
                            }
                        }
                        if jump.is_some() || scroll_to_command {
                            ui.scroll_to_rect(rect, Some(egui::Align::Center));
                        } else if scroll_to_column && !text_clip.contains_rect(rect) {
                            ui.scroll_to_rect(rect, None);
                        } else if view.focused
                            && rect.left() < text_clip.left()
                            && (output.response.changed() || previous_cursor != Some(range))
                        {
                            let mut target = rect;
                            target.min.x -= gutter_width + 10.0;
                            ui.scroll_to_rect(target, None);
                        }
                    }
                    let mut choice = None;
                    let menu_open = theme::context_menu(&output.response)
                        .show(|ui| {
                            let selected = view
                                .selection
                                .iter()
                                .chain(&view.extra)
                                .any(|range| !range.is_empty());
                            choice = source_menu(
                                ui,
                                &self.path,
                                menus.supports_code,
                                selected,
                                view.column_mode,
                                self.history.has_undo(buffer.source),
                                self.history.has_redo(buffer.source),
                            );
                        })
                        .is_some();
                    if let Some(choice) = choice {
                        output.response.request_focus();
                        match choice {
                            SourceMenuChoice::Command(command) => {
                                self.menu_commands[pane] = Some(command);
                            }
                            SourceMenuChoice::Clipboard(command) => {
                                ui.ctx().send_viewport_cmd(command);
                            }
                            SourceMenuChoice::Context(action) => context_action = Some(action),
                        }
                        ui.ctx().request_repaint();
                    }
                    if !menu_open
                        && (active || view.focused)
                        && output.response.hovered()
                        && let Some(pointer) = ui.input(|input| input.pointer.hover_pos())
                    {
                        let cursor = output.galley.cursor_from_pos(pointer - output.galley_pos);
                        let rect = output
                            .galley
                            .pos_from_cursor(cursor)
                            .translate(output.galley_pos.to_vec2());
                        if (rect.left() - pointer.x).abs() <= 9.0
                            && rect.expand(2.0).y_range().contains(pointer.y)
                        {
                            self.hover = Some((position(cursor), pointer));
                            if output.response.clicked()
                                && ui.input(|input| {
                                    input.modifiers.command
                                        && !input.modifiers.shift
                                        && !input.modifiers.alt
                                })
                                && (menus.supports_code)(&self.path, CodeAction::Definition)
                            {
                                context_action =
                                    Some(EditorContextAction::DefinitionAt(position(cursor)));
                            }
                        }
                    }
                    let caret = output
                        .cursor_range
                        .map(|range| output.galley.layout_from_cursor(range.primary));
                    let mut toggle = None;
                    let mut select_line = None;
                    if view.focused {
                        let extra_selection_fill = if *palette == SILL_EDITOR_PALETTE {
                            palette.accent.gamma_multiply(0.22)
                        } else {
                            palette.selection.gamma_multiply(0.45)
                        };
                        let rows = &output.galley.rows;
                        let y = output.galley_pos.y;
                        let first_visible =
                            rows.partition_point(|row| row.max_y() + y <= text_clip.top());
                        let last_visible =
                            rows.partition_point(|row| row.min_y() + y < text_clip.bottom());
                        let rects = mouse::selection_rects(&output.galley, &buffer, &view.extra);
                        for (range, [start, end]) in view.extra.iter().zip(rects) {
                            let start_rect = start.translate(output.galley_pos.to_vec2());
                            let end_rect = end.translate(output.galley_pos.to_vec2());
                            if range.is_empty() {
                                if text_clip.intersects(start_rect) {
                                    text_painter.line_segment(
                                        [start_rect.left_top(), start_rect.left_bottom()],
                                        egui::Stroke::new(1.0_f32, palette.accent),
                                    );
                                }
                            } else {
                                let start_row =
                                    first_visible.max(rows.partition_point(|row| {
                                        row.max_y() + y <= start_rect.top()
                                    }));
                                let end_row =
                                    last_visible.min(rows.partition_point(|row| {
                                        row.min_y() + y < end_rect.bottom()
                                    }));
                                for row in rows.get(start_row..end_row).unwrap_or_default() {
                                    let row = row.rect().translate(output.galley_pos.to_vec2());
                                    let left = if row.top() < start_rect.bottom() {
                                        start_rect.left()
                                    } else {
                                        row.left()
                                    };
                                    let right = if row.bottom() > end_rect.top() {
                                        end_rect.right()
                                    } else {
                                        row.right()
                                    };
                                    text_painter.rect_filled(
                                        egui::Rect::from_min_max(
                                            egui::pos2(left, row.top()),
                                            egui::pos2(right, row.bottom()),
                                        ),
                                        0,
                                        extra_selection_fill,
                                    );
                                }
                            }
                        }
                    }
                    let gutter = egui::Rect::from_min_max(
                        gutter_origin,
                        egui::pos2(
                            gutter_origin.x + gutter_width,
                            output.response.rect.bottom(),
                        ),
                    );
                    let painter = ui.painter_at(gutter);
                    ui.painter().set(
                        gutter_background,
                        egui::Shape::rect_filled(gutter, 0, palette.gutter),
                    );
                    let clip = painter.clip_rect();
                    let number_right = gutter.right() - number_right_inset;
                    let rows = &output.galley.rows;
                    if view.focused
                        && let Some(row) = caret.and_then(|caret| rows.get(caret.row))
                    {
                        let top = output.galley_pos.y + row.pos.y;
                        let rect = egui::Rect::from_min_max(
                            egui::pos2(gutter.left(), top),
                            egui::pos2(viewport.right(), top + row.size.y),
                        );
                        ui.painter().set(
                            line_highlight,
                            egui::Shape::rect_filled(rect, 0, palette.active_line),
                        );
                    }
                    let mut guide_shapes = Vec::new();
                    let guide_color = palette.border;
                    let indent_width = self.syntax.indent_width();
                    let mut annotations: BTreeMap<_, (Option<&Marker>, Vec<&str>)> =
                        BTreeMap::new();
                    if !changed {
                        for marker in markers {
                            let entry = annotations.entry(marker.range.start.line).or_default();
                            if entry.0.is_none_or(|current| !current.error && marker.error) {
                                entry.0 = Some(marker);
                            }
                        }
                        for hint in hints {
                            annotations
                                .entry(hint.position.line)
                                .or_default()
                                .1
                                .push(&hint.label);
                        }
                    }
                    let first = rows.partition_point(|row| {
                        row.pos.y + row.size.y + output.galley_pos.y < clip.top()
                    });
                    // In a one-to-one layout, start at the viewport instead of walking
                    // every source line above it. Wrapped and collapsed rows need projection.
                    let skip = if !changed
                        && !display.soft_wrap
                        && !buffer.has_folds()
                        && rows.len() == structure.line_count
                    {
                        first.min(structure.line_count - 1)
                    } else {
                        0
                    };
                    let mut source_start = structure.line_starts[skip];
                    let mut source_lines = (skip..).zip(buffer.source[source_start..].split('\n'));
                    let scope = (appearance.scope_guides && view.focused && !changed)
                        .then(|| structure.enclosing_block(view.selection.as_ref()?.end))
                        .flatten()
                        .map(|range| {
                            let header = buffer.source[..range.start]
                                .rsplit('\n')
                                .next()
                                .unwrap_or_default();
                            let column = header
                                .bytes()
                                .take_while(|b| matches!(b, b' ' | b'\t'))
                                .map(|b| if b == b'\t' { 4 } else { 1 })
                                .sum::<usize>();
                            (range, column)
                        });
                    for (line, row) in rows.iter().enumerate().skip(skip) {
                        if line > 0 && !rows[line - 1].ends_with_newline {
                            continue;
                        }
                        let Some((real_line, line_end, source_line)) =
                            source_lines.find_map(|(number, text)| {
                                let end = source_start + text.len();
                                let visible = !buffer.hides_line(source_start);
                                source_start = end + 1;
                                visible.then_some((number, end, text))
                            })
                        else {
                            break;
                        };
                        if line < first {
                            continue;
                        }
                        let y = output.galley_pos.y + row.pos.y;
                        if y > clip.bottom() {
                            break;
                        }
                        let at_caret = view.focused && caret.is_some_and(|caret| caret.row == line);
                        let leading_columns = source_line
                            .bytes()
                            .take_while(|byte| matches!(byte, b' ' | b'\t'))
                            .map(|byte| if byte == b'\t' { 4 } else { 1 })
                            .sum::<usize>();
                        let row_left = output.galley_pos.x + row.pos.x;
                        for column in (0..if appearance.indent_guides {
                            leading_columns
                        } else {
                            0
                        })
                            .step_by(indent_width)
                        {
                            let x = row_left + space_width * column as f32 - 0.5;
                            if x >= text_clip.right() {
                                break;
                            }
                            if x >= text_clip.left() {
                                guide_shapes.push(egui::Shape::line_segment(
                                    [egui::pos2(x, y), egui::pos2(x, y + row.size.y)],
                                    egui::Stroke::new(
                                        1.0_f32,
                                        if scope.is_some_and(|(range, col)| {
                                            col == column
                                                && line_end > range.start
                                                && line_end <= range.end
                                        }) {
                                            palette.border.lerp_to_gamma(palette.accent, 0.6)
                                        } else {
                                            guide_color
                                        },
                                    ),
                                ));
                            }
                        }
                        if appearance.line_numbers {
                            painter.text(
                                egui::pos2(number_right - 2.0, y),
                                egui::Align2::RIGHT_TOP,
                                real_line + 1,
                                font.clone(),
                                if at_caret {
                                    palette.text
                                } else {
                                    palette.muted
                                },
                            );
                        }
                        let fold = (!changed)
                            .then(|| {
                                regions
                                    .binary_search_by_key(&line_end, |range| range.start)
                                    .ok()
                            })
                            .flatten()
                            .map(|index| &regions[index])
                            .or_else(|| {
                                (!changed)
                                    .then(|| {
                                        buffer.manual_fold_on_line(
                                            line_end - source_line.len(),
                                            line_end,
                                        )
                                    })
                                    .flatten()
                            });
                        let line_number = ui.interact(
                            egui::Rect::from_min_max(
                                egui::pos2(gutter.left() + number_left, y),
                                egui::pos2(number_right, y + row.size.y),
                            ),
                            id.with(("line", real_line)),
                            egui::Sense::click(),
                        );
                        theme::context_menu(&line_number).show(|ui| {
                            if debug_source && ui.button("Toggle Breakpoint").clicked() {
                                breakpoint_line = Some(real_line + 1);
                                ui.close();
                            }
                            if ui.button("Select Line").clicked() {
                                let start = line_end - source_line.len();
                                select_line = Some(start..source_start.min(buffer.source.len()));
                                ui.close();
                            }
                            if ui.button("Copy Line").clicked() {
                                ui.ctx().copy_text(source_line.to_owned());
                                ui.close();
                            }
                            if ui.button("Copy Line Number").clicked() {
                                ui.ctx().copy_text((real_line + 1).to_string());
                                ui.close();
                            }
                            if let Some(range) = fold {
                                ui.separator();
                                let label = if buffer.collapsed(range) {
                                    "Unfold Code"
                                } else {
                                    "Fold Code"
                                };
                                if ui.button(label).clicked() {
                                    toggle = Some(range.clone());
                                    ui.close();
                                }
                            }
                        });
                        if debug_source {
                            let number = real_line + 1;
                            let center = egui::pos2(
                                gutter.left() + breakpoint_left + GUTTER_BREAKPOINT_WIDTH / 2.0,
                                y + row.size.y / 2.0,
                            );
                            let present =
                                breakpoint_lines.is_some_and(|lines| lines.contains(&number));
                            let enabled = present && (menus.breakpoint_enabled)(&self.path, number);
                            let label = if present {
                                "Remove breakpoint"
                            } else {
                                "Add breakpoint"
                            };
                            let hit = ui
                                .interact(
                                    egui::Rect::from_center_size(
                                        center,
                                        egui::vec2(GUTTER_BREAKPOINT_WIDTH, row.size.y),
                                    ),
                                    id.with(("breakpoint", number)),
                                    egui::Sense::click(),
                                )
                                .on_hover_text(label);
                            hit.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::Button,
                                    true,
                                    format!("{label} on line {number}"),
                                )
                            });
                            let toggle_enabled = || EditorContextAction::ToggleBreakpointEnabled {
                                path: self.path.clone(),
                                line: number,
                            };
                            let clicked = hit.clicked();
                            if present
                                && (hit.middle_clicked()
                                    || (clicked && ui.input(|input| input.modifiers.alt)))
                            {
                                context_action = Some(toggle_enabled());
                            } else if clicked {
                                breakpoint_line = Some(number);
                            }
                            theme::context_menu(&hit).show(|ui| {
                                if present {
                                    let label = if enabled {
                                        "Disable Breakpoint"
                                    } else {
                                        "Enable Breakpoint"
                                    };
                                    if ui.button(label).clicked() {
                                        context_action = Some(toggle_enabled());
                                        ui.close();
                                    }
                                    if ui.button("Edit Breakpoint…").clicked() {
                                        context_action =
                                            Some(EditorContextAction::EditBreakpoint {
                                                path: self.path.clone(),
                                                line: number,
                                            });
                                        ui.close();
                                    }
                                }
                                let label = if present {
                                    "Remove Breakpoint"
                                } else {
                                    "Add Breakpoint"
                                };
                                if ui.button(label).clicked() {
                                    breakpoint_line = Some(number);
                                    ui.close();
                                }
                            });
                            if enabled {
                                painter.circle_filled(center, 4.0, palette.error);
                            } else if present || hit.hovered() {
                                painter.circle_stroke(
                                    center,
                                    4.0,
                                    egui::Stroke::new(
                                        1.0_f32,
                                        if present {
                                            palette.muted
                                        } else {
                                            palette.error
                                        },
                                    ),
                                );
                            }
                            if debug_line == Some(number) && !changed {
                                painter.line_segment(
                                    [
                                        egui::pos2(gutter.right() - GUTTER_EDGE_WIDTH / 2.0, y),
                                        egui::pos2(
                                            gutter.right() - GUTTER_EDGE_WIDTH / 2.0,
                                            y + row.size.y,
                                        ),
                                    ],
                                    egui::Stroke::new(3.0_f32, palette.warning),
                                );
                            }
                        }
                        if appearance.gutter_icons
                            && let Some(name) = bookmarks.get(&(real_line as u32))
                        {
                            let center = egui::pos2(
                                gutter.left() + bookmark_left + GUTTER_BOOKMARK_WIDTH / 2.0,
                                y + row.size.y / 2.0,
                            );
                            let points = [
                                egui::vec2(-2.5, 4.0),
                                egui::vec2(-2.5, -4.0),
                                egui::vec2(2.5, -4.0),
                                egui::vec2(2.5, 4.0),
                                egui::vec2(0.0, 2.0),
                            ];
                            painter.add(egui::Shape::closed_line(
                                points.map(|point| center + point).to_vec(),
                                egui::Stroke::new(1.2_f32, palette.accent),
                            ));
                            ui.interact(
                                egui::Rect::from_center_size(
                                    center,
                                    egui::vec2(GUTTER_BOOKMARK_WIDTH, row.size.y),
                                ),
                                id.with(("bookmark", real_line)),
                                egui::Sense::hover(),
                            )
                            .on_hover_text(*name);
                        }
                        if let Some(range) = fold {
                            let collapsed = buffer.collapsed(range);
                            let center = egui::pos2(
                                number_right + GUTTER_FOLD_WIDTH / 2.0,
                                y + row.size.y / 2.0,
                            );
                            let toggle_rect = egui::Rect::from_center_size(
                                center,
                                egui::vec2(GUTTER_FOLD_WIDTH, row.size.y),
                            );
                            let interaction = ui
                                .interact(
                                    toggle_rect,
                                    id.with(("fold", real_line)),
                                    egui::Sense::click(),
                                )
                                .on_hover_text(if collapsed {
                                    "Unfold code"
                                } else {
                                    "Fold code"
                                });
                            let points = if collapsed {
                                [
                                    egui::vec2(-2.0, -3.0),
                                    egui::vec2(2.0, 0.0),
                                    egui::vec2(-2.0, 3.0),
                                ]
                            } else {
                                [
                                    egui::vec2(-3.0, -2.0),
                                    egui::vec2(0.0, 2.0),
                                    egui::vec2(3.0, -2.0),
                                ]
                            };
                            painter.add(egui::Shape::line(
                                points.map(|point| center + point).to_vec(),
                                egui::Stroke::new(
                                    1.3_f32,
                                    if interaction.hovered() || collapsed {
                                        palette.accent
                                    } else {
                                        palette.muted
                                    },
                                ),
                            ));
                            if interaction.clicked() {
                                toggle = Some(range.clone());
                            }
                            if collapsed {
                                text_painter.text(
                                    egui::pos2(
                                        output.galley_pos.x + row.pos.x + row.size.x + 8.0,
                                        y,
                                    ),
                                    egui::Align2::LEFT_TOP,
                                    "…",
                                    font.clone(),
                                    palette.accent,
                                );
                            }
                        }
                        if !changed {
                            let rect = egui::Rect::from_min_size(
                                egui::pos2(gutter.left(), y),
                                egui::vec2(gutter.width(), row.size.y),
                            );
                            if let Some(diff) = diff {
                                diff.gutter(
                                    ui,
                                    id,
                                    egui::Rect::from_min_size(
                                        rect.left_top() + egui::vec2(4.0, 0.0),
                                        egui::vec2(5.0, row.size.y),
                                    ),
                                    real_line,
                                    line + 1 == rows.len(),
                                    palette,
                                );
                            }
                            if appearance.gutter_icons
                                && let Some((marker, debug)) = tests.row(
                                    ui,
                                    id.with(("test gutter", real_line)),
                                    rect,
                                    real_line,
                                    test_markers,
                                    palette,
                                )
                            {
                                test_action = Some(TestAction {
                                    path: self.path.clone(),
                                    name: marker.name.clone(),
                                    suite: marker.suite.clone(),
                                    kind: marker.kind,
                                    debug,
                                });
                            }
                        }
                        if let Some((marker, labels)) = annotations.get(&(real_line as u32)) {
                            if appearance.gutter_icons
                                && let Some(marker) = marker
                            {
                                let color = if marker.error {
                                    palette.error
                                } else {
                                    palette.warning
                                };
                                let center = egui::pos2(gutter.left() + 14.0, y + row.size.y / 2.0);
                                painter.circle_filled(center, 3.0, color);
                                let response = ui
                                    .interact(
                                        egui::Rect::from_center_size(
                                            center,
                                            egui::vec2(8.0, row.size.y),
                                        ),
                                        id.with(("diagnostic", line)),
                                        egui::Sense::click(),
                                    )
                                    .on_hover_text(&marker.message);
                                if response.clicked()
                                    && (menus.supports_code)(&self.path, CodeAction::Actions)
                                {
                                    let line = marker.range.start;
                                    if let Some(at) = line.offset(buffer.source) {
                                        select_line = Some(at..at);
                                        self.selection = Span {
                                            start: line,
                                            end: line,
                                        };
                                        context_action =
                                            Some(EditorContextAction::Code(CodeAction::Actions));
                                    }
                                }
                            }
                            if let Some(marker) = marker.filter(|_| {
                                appearance.inline_diagnostics
                                    && labels.is_empty()
                                    && (row.ends_with_newline || line + 1 == rows.len())
                                    && !display.soft_wrap
                            }) {
                                let x = output.galley_pos.x + row.pos.x + row.size.x + 16.;
                                if x + 36. < text_clip.right() {
                                    let message = marker
                                        .message
                                        .lines()
                                        .next()
                                        .unwrap_or_default()
                                        .chars()
                                        .take(180)
                                        .collect::<String>();
                                    let tone = if marker.error {
                                        palette.error
                                    } else {
                                        palette.warning
                                    };
                                    text_painter.text(
                                        egui::pos2(x, y + row.size.y * 0.5),
                                        egui::Align2::LEFT_CENTER,
                                        message,
                                        FontId::proportional((font.size - 2.).max(10.)),
                                        tone,
                                    );
                                }
                            }
                            if !labels.is_empty() {
                                text_painter.text(
                                    egui::pos2(
                                        output.galley_pos.x + row.pos.x + row.size.x + 14.0,
                                        y,
                                    ),
                                    egui::Align2::LEFT_TOP,
                                    labels.join("   "),
                                    FontId::monospace(11.0),
                                    palette.muted,
                                );
                            }
                        }
                    }
                    text_painter.set(indent_guides, egui::Shape::Vec(guide_shapes));
                    if appearance.whitespaces {
                        appearance::paint_whitespace(
                            &text_painter,
                            &output.galley,
                            output.galley_pos,
                            palette.muted,
                        );
                    }
                    if appearance.focus_declaration && !changed {
                        let caret_byte = view.selection.as_ref().map_or(0, |range| range.end);
                        let declaration = regions
                            .iter()
                            .filter(|range| range.contains(&caret_byte))
                            .max_by_key(|range| range.len());
                        if let Some(range) = declaration {
                            let first = output.galley.pos_from_cursor(buffer.cursor(range.start));
                            let last = output.galley.pos_from_cursor(buffer.cursor(range.end));
                            for (start, end) in [
                                (text_clip.top(), output.galley_pos.y + first.min.y),
                                (output.galley_pos.y + last.max.y, text_clip.bottom()),
                            ] {
                                if start < end {
                                    let dim = egui::Rect::from_min_max(
                                        egui::pos2(text_clip.left(), start),
                                        egui::pos2(text_clip.right(), end),
                                    );
                                    text_painter.rect_filled(
                                        dim,
                                        0.0,
                                        palette.background.gamma_multiply(0.55),
                                    );
                                }
                            }
                        }
                    }
                    if !changed && !highlights.is_empty() {
                        let top = output.galley.cursor_from_pos(egui::vec2(
                            0.0,
                            text_clip.top() - output.galley_pos.y,
                        ));
                        let bottom = output.galley.cursor_from_pos(egui::vec2(
                            output.galley.rect.width() + 1.0,
                            text_clip.bottom() - output.galley_pos.y,
                        ));
                        let first = buffer.source_byte(top.index, false);
                        let last = buffer.source_byte(bottom.index, true);
                        for range in highlights {
                            if first <= range.end
                                && range.start <= last
                                && !buffer.hides_byte(range.start)
                            {
                                let start =
                                    output.galley.pos_from_cursor(buffer.cursor(range.start));
                                let end = output.galley.pos_from_cursor(buffer.cursor(range.end));
                                if start.top() == end.top() {
                                    let rect =
                                        start.union(end).translate(output.galley_pos.to_vec2());
                                    text_painter.rect_filled(
                                        rect,
                                        1,
                                        palette.accent.gamma_multiply(0.20),
                                    );
                                }
                            }
                        }
                    }
                    if view.focused
                        && !changed
                        && let Some(range) = output.cursor_range.filter(|range| range.is_empty())
                        && let Some((bracket, matching)) = structure
                            .matching_brackets(buffer.source_byte(range.primary.index, false))
                    {
                        for byte in [bracket, matching] {
                            if buffer.hides_byte(byte) {
                                continue;
                            }
                            let from = output.galley.pos_from_cursor(buffer.cursor(byte));
                            let to = output.galley.pos_from_cursor(buffer.cursor(byte + 1));
                            let rect = from.union(to).translate(output.galley_pos.to_vec2());
                            if rect.intersects(text_clip) {
                                text_painter.rect_filled(
                                    egui::Rect::from_min_max(
                                        egui::pos2(rect.left(), rect.bottom() - 2.0),
                                        rect.right_bottom(),
                                    ),
                                    1,
                                    palette.accent,
                                );
                            }
                        }
                    }
                    if appearance.sticky && !changed && text_clip.height() > font.size * 5. {
                        let top = output
                            .galley
                            .cursor_from_pos(egui::vec2(0., text_clip.top() - output.galley_pos.y));
                        let byte = buffer.source_byte(top.index, false);
                        let mut strip = text_clip;
                        strip.max.y = strip.min.y + font.size * 1.6;
                        let caret_visible = view.focused
                            && output.cursor_range.is_some_and(|range| {
                                let rect = output.galley.pos_from_cursor(range.primary);
                                strip.intersects(rect.translate(output.galley_pos.to_vec2()))
                            });
                        if !caret_visible
                            && !ui.rect_contains_pointer(strip)
                            && let Some(range) =
                                structure.enclosing_block(byte).filter(|r| r.start < byte)
                            && let Some(header) = buffer.source[..range.start].rsplit('\n').next()
                            && !header.trim().is_empty()
                        {
                            let painter = text_painter.with_clip_rect(strip);
                            painter.rect_filled(strip, 0., palette.gutter);
                            painter.text(
                                strip.left_center() + egui::vec2(4., 0.),
                                egui::Align2::LEFT_CENTER,
                                header.trim().chars().take(240).collect::<String>(),
                                font.clone(),
                                palette.text,
                            );
                            painter.hline(
                                strip.x_range(),
                                strip.bottom() - 1.,
                                egui::Stroke::new(1.0_f32, palette.border),
                            );
                        }
                    }
                    let widget_edits = std::mem::take(&mut buffer.edits);
                    drop(buffer);
                    view.widget_edits(&widget_edits);
                    if clear_selection_history {
                        view.clear_selection_history();
                    }
                    if let Some(range) = toggle {
                        view.toggle_fold(range);
                        ui.ctx().request_repaint();
                    }
                    if let Some(range) = select_line {
                        view.set_selection(Some(range));
                        output.response.request_focus();
                        view.focused = true;
                        ui.ctx().request_repaint();
                    }
                    if view.focused
                        && !menu_open
                        && (!view.extra.is_empty() || view.has_template_stops())
                    {
                        ui.memory_mut(|memory| {
                            memory.set_focus_lock_filter(
                                id,
                                egui::EventFilter {
                                    tab: true,
                                    horizontal_arrows: true,
                                    vertical_arrows: true,
                                    escape: true,
                                },
                            );
                        });
                    }
                });
                let edge = viewport.left() + gutter_width;
                let divider = egui::Rect::from_x_y_ranges(edge..=edge, viewport.y_range());
                let grab_radius = ui
                    .style()
                    .interaction
                    .resize_grab_radius_side
                    .min(GUTTER_EDGE_WIDTH);
                let resize = ui
                    .interact(
                        divider.expand2(egui::vec2(grab_radius, 0.0)),
                        resize_id,
                        egui::Sense::click_and_drag().difference(egui::Sense::FOCUSABLE),
                    )
                    .on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal)
                    .on_hover_text("Drag to resize the gutter. Double-click to fit.");
                let divider_color = if resize.hovered() || resize.dragged() {
                    palette.accent
                } else {
                    palette.border
                };
                ui.painter().line_segment(
                    [divider.left_top(), divider.left_bottom()],
                    egui::Stroke::new(1.0_f32, divider_color),
                );
            })
            .state
            .offset;
        view.scroll = Some(offset);
        if changed {
            if edited_structure.is_none()
                || view.layout.as_ref().is_none_or(|job| job.text != self.text)
            {
                view.layout = None;
                edited_structure = None;
            }
            self.structure = edited_structure;
            self.test_markers = None;
            self.update_dirty();
            ui.ctx().request_repaint();
        }
        DocumentOutcome {
            changed,
            test_action,
            breakpoint_line,
            context_action,
        }
    }
}

fn is_debug_source(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|extension| extension.to_str()),
        Some(
            "rs" | "py"
                | "pyw"
                | "js"
                | "jsx"
                | "ts"
                | "tsx"
                | "mjs"
                | "cjs"
                | "mts"
                | "cts"
                | "vue"
                | "c"
                | "cc"
                | "cpp"
        )
    )
}

fn source_menu(
    ui: &mut egui::Ui,
    path: &Path,
    supports_code: &dyn Fn(&Path, CodeAction) -> bool,
    selected: bool,
    column_mode: bool,
    undo: bool,
    redo: bool,
) -> Option<SourceMenuChoice> {
    use SourceMenuChoice::{Clipboard, Command, Context};
    use egui::{Key, Modifiers as M, ViewportCommand};

    for (enabled, icon, label, modifiers, key, choice) in [
        (
            undo,
            Icon::Undo,
            "Undo",
            M::COMMAND,
            Key::Z,
            Command(SourceCommand::Undo),
        ),
        (
            redo,
            Icon::Redo,
            "Redo",
            M::COMMAND | M::SHIFT,
            Key::Z,
            Command(SourceCommand::Redo),
        ),
        (
            selected,
            Icon::Cut,
            "Cut",
            M::COMMAND,
            Key::X,
            Clipboard(ViewportCommand::RequestCut),
        ),
        (
            selected,
            Icon::Copy,
            "Copy",
            M::COMMAND,
            Key::C,
            Clipboard(ViewportCommand::RequestCopy),
        ),
        (
            true,
            Icon::Paste,
            "Paste",
            M::COMMAND,
            Key::V,
            Clipboard(ViewportCommand::RequestPaste),
        ),
        (
            true,
            Icon::Select,
            "Select All",
            M::COMMAND,
            Key::A,
            Command(SourceCommand::Edit(EditorCommand::SelectAll)),
        ),
    ] {
        let shortcut = ui
            .ctx()
            .format_shortcut(&egui::KeyboardShortcut::new(modifiers, key));
        if ui
            .add_enabled(
                enabled,
                icons::button(icon, label).style(|button| button.shortcut_text(shortcut)),
            )
            .clicked()
        {
            ui.close();
            return Some(choice);
        }
    }

    ui.separator();
    if let Some(choice) = icons::submenu(ui, Icon::Collapse, "Folding", |ui| {
        for (label, command) in [
            ("Fold All", EditorCommand::FoldAll),
            ("Unfold All", EditorCommand::UnfoldAll),
        ] {
            if ui.button(label).clicked() {
                ui.close();
                return Some(Command(SourceCommand::Edit(command)));
            }
        }
        None
    })
    .inner
    .flatten()
    {
        return Some(choice);
    }
    if let Some(choice) = icons::submenu(ui, Icon::Select, "Selection and Carets", |ui| {
        let mut column_mode = column_mode;
        if ui
            .checkbox(&mut column_mode, "Column Selection Mode")
            .changed()
        {
            ui.close();
            return Some(Command(SourceCommand::Edit(
                EditorCommand::ToggleColumnMode,
            )));
        }
        for (enabled, label, command) in [
            (true, "Expand Selection", EditorCommand::ExpandSelection),
            (true, "Shrink Selection", EditorCommand::ShrinkSelection),
            (
                selected,
                "Rectangular Selection",
                EditorCommand::RectangleSelection,
            ),
            (
                selected,
                "Add Caret on Each Selected Line",
                EditorCommand::CaretPerLine,
            ),
        ] {
            if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                ui.close();
                return Some(Command(SourceCommand::Edit(command)));
            }
        }
        None
    })
    .inner
    .flatten()
    {
        return Some(choice);
    }
    if let Some(choice) = icons::submenu(ui, Icon::Edit, "Edit Lines", |ui| {
        for (label, command) in [
            ("Duplicate Line or Selection", EditorCommand::Duplicate),
            ("Move Lines Up", EditorCommand::MoveUp),
            ("Move Lines Down", EditorCommand::MoveDown),
            ("Delete Line", EditorCommand::DeleteLine),
            ("Toggle Line Comment", EditorCommand::CommentLine),
        ] {
            if ui.button(label).clicked() {
                ui.close();
                return Some(Command(SourceCommand::Edit(command)));
            }
        }
        None
    })
    .inner
    .flatten()
    {
        return Some(choice);
    }
    if ui.add(icons::button(Icon::Reveal, "Go to Line…")).clicked() {
        ui.close();
        return Some(Context(EditorContextAction::GoToLine));
    }
    if ui
        .add(icons::button(Icon::Find, "Find in Files…"))
        .clicked()
    {
        ui.close();
        return Some(Context(EditorContextAction::FindInFiles));
    }
    icons::submenu(ui, Icon::Code, "Code", |ui| {
        CodeAction::menu(
            ui,
            |action| supports_code(path, action),
            |_, shortcut| shortcut.to_owned(),
        )
        .map(|action| Context(EditorContextAction::Code(action)))
    })
    .inner
    .flatten()
}

fn test_marker_menu(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    id: egui::Id,
    rect: egui::Rect,
    marker: &TestMarker,
    can_debug: bool,
    palette: &EditorPalette,
) -> Option<bool> {
    let response = ui.interact(rect, id, egui::Sense::click());
    let action = if can_debug { "Run or debug" } else { "Run" };
    let label = format!("{action} {}", marker.name);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    if response.hovered() || response.has_focus() {
        painter.rect_filled(rect.shrink(1.0), 3, hover_fill(palette));
    }
    let center = rect.center();
    painter.add(egui::Shape::convex_polygon(
        vec![
            center + egui::vec2(-3.0, -4.5),
            center + egui::vec2(4.0, 0.0),
            center + egui::vec2(-3.0, 4.5),
        ],
        palette.success,
        egui::Stroke::NONE,
    ));
    let response = response.on_hover_text(label);
    theme::menu(&response)
        .show(|ui| {
            let run = ui.add(icons::button(Icon::Run, "Run Test")).clicked();
            let debug = can_debug && ui.add(icons::button(Icon::Debug, "Debug Test")).clicked();
            if run || debug {
                ui.close();
                Some(debug)
            } else {
                None
            }
        })
        .and_then(|popup| popup.inner)
}

fn disk_stamp(metadata: &fs::Metadata) -> Option<(u64, SystemTime)> {
    Some((metadata.len(), metadata.modified().ok()?))
}

fn restore_deleted_file(root: &Path, relative: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut parent = root.to_path_buf();
    for component in relative.parent().into_iter().flat_map(Path::components) {
        parent.push(component);
        match fs::create_dir(&parent) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
        if !fs::symlink_metadata(&parent)?.is_dir() || parent.canonicalize()? != parent {
            return Err(io::Error::other("The file location changed on disk"));
        }
    }
    let mut temporary = tempfile::NamedTempFile::new_in(&parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(root.join(relative))
        .map_err(|error| error.error)?;
    Ok(())
}

pub(crate) fn read_source_text(path: &Path) -> io::Result<String> {
    decode_source_text(&read_file_bytes(path)?)
}

pub(crate) fn decode_source_text(bytes: &[u8]) -> io::Result<String> {
    file_options::Format::decode(bytes).map(|(text, _)| text)
}

pub(crate) fn read_source(path: &Path) -> io::Result<Vec<u8>> {
    let bytes = read_file_bytes(path)?;
    check_source(&bytes)?;
    Ok(bytes)
}

pub(crate) fn read_file_bytes(path: &Path) -> io::Result<Vec<u8>> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose a regular file",
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The editor opens files up to 2 MiB",
        ));
    }
    Ok(bytes)
}

pub(crate) fn check_source(bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The editor opens files up to 2 MiB",
        ));
    }
    if bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The file contains binary data",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Syntax {
    Plain,
    Python,
    JavaScript,
    TypeScript,
    Vue,
    Xml,
    Css,
    Rust,
    Json,
    Toml,
    Yaml,
    Dotenv,
    Dockerfile,
    Markdown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenKind {
    Text,
    Comment,
    Keyword,
    String,
    Number,
    Function,
    Type,
    Key,
    Operator,
    Lifetime,
}

impl TokenKind {
    fn color(self, palette: &EditorPalette) -> Color32 {
        match self {
            Self::Text => palette.text,
            Self::Comment => palette.comment,
            Self::Keyword => palette.keyword,
            Self::String => palette.string,
            Self::Number => palette.number,
            Self::Function => palette.function,
            Self::Type => palette.type_name,
            Self::Key => palette.muted,
            Self::Operator => palette.accent,
            Self::Lifetime => palette.warning,
        }
    }
}

impl Syntax {
    pub(crate) fn from_path(path: &Path) -> Self {
        if dotenv::matches_path(path) {
            return Self::Dotenv;
        }
        if dockerfile::matches_path(path) {
            return Self::Dockerfile;
        }
        match path.extension().and_then(|ext| ext.to_str()) {
            Some("py" | "pyi") => Self::Python,
            Some("js" | "jsx" | "mjs" | "cjs") => Self::JavaScript,
            Some("ts" | "tsx" | "mts" | "cts") => Self::TypeScript,
            Some("vue") => Self::Vue,
            Some(ext) if xml::matches_extension(ext) => Self::Xml,
            Some(ext) if ext.eq_ignore_ascii_case("css") => Self::Css,
            Some("rs") => Self::Rust,
            Some("json" | "jsonc") => Self::Json,
            Some("toml") => Self::Toml,
            Some("yml" | "yaml") => Self::Yaml,
            Some(ext) if ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown") => {
                Self::Markdown
            }
            _ => Self::Plain,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Plain => "Plain text",
            Self::Python => "Python",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Vue => "Vue",
            Self::Xml => "XML",
            Self::Css => "CSS",
            Self::Rust => "Rust",
            Self::Json => "JSON",
            Self::Toml => "TOML",
            Self::Yaml => "YAML",
            Self::Dotenv => "Dotenv",
            Self::Dockerfile => "Dockerfile",
            Self::Markdown => "Markdown",
        }
    }

    pub(crate) fn indent_width(self) -> usize {
        match self {
            Self::JavaScript
            | Self::TypeScript
            | Self::Vue
            | Self::Xml
            | Self::Css
            | Self::Json
            | Self::Yaml => 2,
            Self::Plain
            | Self::Python
            | Self::Rust
            | Self::Toml
            | Self::Dotenv
            | Self::Dockerfile
            | Self::Markdown => 4,
        }
    }

    fn highlight(self, text: &str, font: &FontId, palette: &EditorPalette) -> LayoutJob {
        if self == Self::Plain {
            return LayoutJob::simple(text.to_owned(), font.clone(), palette.text, f32::INFINITY);
        }
        let mut job = LayoutJob {
            text: text.to_owned(),
            ..Default::default()
        };
        match self {
            Self::Css => css::append_highlight(&mut job, text, 0, font, palette),
            Self::Dotenv => dotenv::append_highlight(&mut job, text, font, palette),
            Self::Dockerfile => dockerfile::append_highlight(&mut job, text, font, palette),
            Self::Markdown => markdown::append_highlight(&mut job, text, font, palette),
            Self::Python => python::append_highlight(&mut job, text, font, palette),
            Self::Vue => vue::append_highlight(&mut job, text, font, palette),
            Self::Xml => xml::append_highlight(&mut job, text, font, palette),
            Self::JavaScript | Self::TypeScript | Self::Json => {
                web::append_highlight(&mut job, text, self, font, palette);
            }
            _ => self.append_tokens(&mut job, text, 0, font, palette),
        }
        job
    }

    fn append_tokens(
        self,
        job: &mut LayoutJob,
        text: &str,
        offset: usize,
        font: &FontId,
        palette: &EditorPalette,
    ) {
        let mut position = 0;
        while position < text.len() {
            let (length, token) = self.token(&text[position..]);
            append_color(
                job,
                offset + position..offset + position + length,
                token.color(palette),
                font,
            );
            position += length;
        }
    }

    pub(crate) fn token(self, text: &str) -> (usize, TokenKind) {
        match self {
            Self::Css => return css::token(text),
            Self::JavaScript | Self::TypeScript | Self::Json => return web::token(self, text),
            _ => {}
        }
        let bytes = text.as_bytes();
        let first = bytes[0];
        let c_style = matches!(self, Self::Rust | Self::Vue);
        let hash_comments = matches!(self, Self::Python | Self::Toml | Self::Yaml);

        if (c_style && text.starts_with("//")) || (hash_comments && first == b'#') {
            return (text.find('\n').unwrap_or(text.len()), TokenKind::Comment);
        }
        if c_style && text.starts_with("/*") {
            return (
                block_comment_end(text, self == Self::Rust),
                TokenKind::Comment,
            );
        }
        if matches!(self, Self::Vue | Self::Xml)
            && let Some(comment) = text.strip_prefix("<!--")
        {
            return (
                comment.find("-->").map_or(text.len(), |end| end + 7),
                TokenKind::Comment,
            );
        }
        if self == Self::Rust
            && let Some(length) = rust_raw_string_end(text)
        {
            return (length, TokenKind::String);
        }
        if self == Self::Rust
            && first == b'\''
            && let Some(word) = identifier_len(&text[1..])
            && bytes.get(word + 1) != Some(&b'\'')
        {
            return (word + 1, TokenKind::Lifetime);
        }
        if matches!(first, b'\'' | b'"') || (c_style && first == b'`') {
            let triple =
                matches!(self, Self::Python | Self::Toml) && bytes.get(..3) == Some(&[first; 3]);
            let multiline = triple || first == b'`' || (self == Self::Rust && first == b'"');
            let length = quoted_end(text, if triple { 3 } else { 1 }, multiline);
            let rest = text[length..].trim_start();
            let kind = match self {
                Self::Yaml if rest.starts_with(':') => TokenKind::Key,
                Self::Toml if rest.starts_with('=') => TokenKind::Key,
                _ => TokenKind::String,
            };
            return (length, kind);
        }
        if self == Self::Vue && first == b'<' {
            let prefix = if text.starts_with("</") { 2 } else { 1 };
            if let Some(name) = identifier_len(&text[prefix..]) {
                return (prefix + name, TokenKind::Keyword);
            }
        }
        if first.is_ascii_digit() {
            let length = bytes
                .iter()
                .enumerate()
                .take_while(|(index, ch)| {
                    ch.is_ascii_alphanumeric()
                        || **ch == b'_'
                        || (**ch == b'.' && bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
                })
                .count();
            return (length, TokenKind::Number);
        }
        if let Some(length) = identifier_len(text) {
            let (word, rest) = text.split_at(length);
            return (length, self.word_kind(word, rest));
        }
        let length = text
            .chars()
            .next()
            .expect("lexer input is non-empty")
            .len_utf8();
        let kind = match first {
            b':' | b'=' => TokenKind::Operator,
            b'+' | b'-' | b'*' | b'/' | b'%' | b'!' | b'<' | b'>' | b'&' | b'|' | b'^'
                if matches!(self, Self::Rust | Self::Python) =>
            {
                TokenKind::Operator
            }
            _ => TokenKind::Text,
        };
        (length, kind)
    }

    fn word_kind(self, word: &str, rest: &str) -> TokenKind {
        let is_literal = match self {
            Self::Python => matches!(word, "True" | "False" | "None"),
            Self::Rust => matches!(word, "true" | "false"),
            Self::Toml => matches!(word, "true" | "false" | "inf" | "nan"),
            Self::Yaml => matches!(
                word,
                "true" | "false" | "null" | "True" | "False" | "Null" | "yes" | "no"
            ),
            _ => matches!(word, "true" | "false" | "null" | "undefined"),
        };
        if is_literal {
            return TokenKind::Number;
        }
        let is_type = match self {
            Self::Rust => matches!(
                word,
                "bool"
                    | "char"
                    | "str"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "i128"
                    | "isize"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "u128"
                    | "usize"
                    | "f32"
                    | "f64"
            ),
            _ => false,
        };
        if is_type {
            return TokenKind::Type;
        }
        if self.is_keyword(word) {
            return TokenKind::Keyword;
        }
        let rest = rest.trim_start_matches([' ', '\t']);
        match self {
            Self::Toml if rest.starts_with('=') => TokenKind::Key,
            Self::Yaml if rest.starts_with(':') => TokenKind::Key,
            Self::Python | Self::Vue | Self::Rust if rest.starts_with('(') => TokenKind::Function,
            _ => TokenKind::Text,
        }
    }

    fn is_keyword(self, word: &str) -> bool {
        let words = match self {
            Self::Python => {
                "and as assert async await break case class continue def del elif else except finally for from global if import in is lambda match nonlocal not or pass raise return try while with yield"
            }
            Self::Vue => {
                "abstract any as async await break case catch class const constructor continue debugger declare default delete do else enum export extends finally for from function get if implements import in infer instanceof interface keyof let module namespace never new number object of private protected public readonly return satisfies set static string super switch this throw try type typeof unknown var void while with yield"
            }
            Self::Rust => {
                "as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait type unsafe use where while"
            }
            _ => return false,
        };
        words
            .split_ascii_whitespace()
            .any(|keyword| keyword == word)
    }
}

fn color_pairs(
    job: &mut LayoutJob,
    structure: &crate::editing::CodeStructure,
    palette: &EditorPalette,
) {
    let colors = [
        palette.warning,
        palette.accent,
        palette.success,
        palette.keyword,
    ];
    let mut brackets = structure.paired_brackets().peekable();
    if brackets.peek().is_none() {
        return;
    }
    let mut sections = Vec::with_capacity(job.sections.len());
    for mut section in std::mem::take(&mut job.sections) {
        while let Some(&(pos, depth)) = brackets.peek() {
            if pos >= section.byte_range.end {
                break;
            }
            brackets.next();
            if pos < section.byte_range.start
                || !matches!(
                    job.text.as_bytes().get(pos),
                    Some(b'(' | b')' | b'[' | b']' | b'{' | b'}')
                )
            {
                continue;
            }
            if pos > section.byte_range.start {
                let mut before = section.clone();
                before.byte_range.end = pos;
                sections.push(before);
            }
            let mut symbol = section.clone();
            symbol.byte_range = pos..pos + 1;
            symbol.format.color = colors[depth % colors.len()];
            sections.push(symbol);
            section.byte_range.start = pos + 1;
        }
        if !section.byte_range.is_empty() {
            sections.push(section);
        }
    }
    job.sections = sections;
}

fn append_color(job: &mut LayoutJob, range: Range<usize>, color: Color32, font: &FontId) {
    if let Some(last) = job.sections.last_mut()
        && last.format.color == color
    {
        last.byte_range.end = range.end;
        return;
    }
    job.sections.push(egui::text::LayoutSection {
        leading_space: 0.0,
        byte_range: range,
        format: egui::TextFormat {
            font_id: font.clone(),
            color,
            ..Default::default()
        },
    });
}

fn identifier_len(text: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    let (_, first) = chars.next()?;
    if first != '_' && first != '$' && !first.is_alphabetic() {
        return None;
    }
    Some(
        chars
            .find(|(_, ch)| *ch != '_' && *ch != '$' && !ch.is_alphanumeric())
            .map_or(text.len(), |(index, _)| index),
    )
}

fn quoted_end(text: &str, width: usize, multiline: bool) -> usize {
    let bytes = text.as_bytes();
    let delimiter = &bytes[..width];
    let mut index = width;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index = (index + 2).min(bytes.len()),
            b'\n' if !multiline => return index,
            _ if bytes[index..].starts_with(delimiter) => return index + width,
            _ => index += 1,
        }
    }
    bytes.len()
}

fn block_comment_end(text: &str, nested: bool) -> usize {
    let bytes = text.as_bytes();
    let mut index = 2;
    let mut depth = 1u32;
    while index + 1 < bytes.len() {
        match &bytes[index..index + 2] {
            b"/*" if nested => {
                depth += 1;
                index += 2;
            }
            b"*/" => {
                depth -= 1;
                index += 2;
                if depth == 0 {
                    return index;
                }
            }
            _ => index += 1,
        }
    }
    bytes.len()
}

fn rust_raw_string_end(text: &str) -> Option<usize> {
    let payload = text
        .strip_prefix('r')
        .or_else(|| text.strip_prefix("br"))
        .or_else(|| text.strip_prefix("cr"))?;
    let hashes = payload
        .as_bytes()
        .iter()
        .take_while(|byte| **byte == b'#')
        .count();
    let body = payload[hashes..].strip_prefix('"')?;
    let tail = &payload[..hashes];
    let prefix = text.len() - body.len();
    let end = body
        .match_indices('"')
        .find(|(index, _)| body[index + 1..].starts_with(tail));
    Some(end.map_or(text.len(), |(index, _)| prefix + index + 1 + hashes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_file_uses_its_own_mode_and_line_comment_command() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("styles.CSS");
        let source = ".card {\n  color: red;\n}\n";
        fs::write(&path, source)?;
        let context = egui::Context::default();
        let mut editor = Editor::default();
        let position = Position::at(source, source.find("color").unwrap());
        editor.jump_to(
            &path,
            Span {
                start: position,
                end: position,
            },
        )?;
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        assert_eq!(editor.active_format().unwrap().0, "CSS");
        assert_eq!(editor.active_indent_width(), Some(2));
        for expected in [".card {\n/*  color: red;*/\n}\n", source] {
            editor.command(EditorCommand::CommentLine);
            editor_frame(&context, &mut editor, directory.path(), Vec::new());
            assert_eq!(editor.active_document().unwrap().text, expected);
        }
        assert_eq!(fs::read_to_string(path)?, source);
        Ok(())
    }

    #[test]
    fn vue_editor_colors_css_in_an_unfinished_style_block_as_you_type() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Card.vue");
        let source =
            "<template><article class=\"card\" /></template>\n<style scoped>\n.card { color:";
        fs::write(&path, source)?;
        let mut editor = Editor::default();
        let end = Position::at(source, source.len());
        editor.jump_to(&path, Span { start: end, end })?;
        let context = egui::Context::default();
        editor_frame(&context, &mut editor, directory.path(), Vec::new());

        let value = " #42b883; }";
        editor_frame(
            &context,
            &mut editor,
            directory.path(),
            vec![egui::Event::Text(value.into())],
        );
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        let document = editor.active_document().unwrap();
        let job = document.views[0].layout.as_ref().unwrap();
        assert_eq!(job.text, format!("{source}{value}"));
        for (needle, kind) in [
            ("<template", TokenKind::Keyword),
            ("<style", TokenKind::Keyword),
            (".card", TokenKind::Type),
            ("color", TokenKind::Key),
            ("#42b883", TokenKind::Number),
        ] {
            let byte = job.text.find(needle).unwrap();
            let section = job
                .sections
                .iter()
                .find(|section| section.byte_range.contains(&byte));
            assert_eq!(
                section.unwrap().format.color,
                kind.color(&editor.palette),
                "{needle}"
            );
        }
        assert_eq!(fs::read_to_string(path)?, source);
        Ok(())
    }

    #[test]
    fn dockerfile_highlighting_follows_instructions_through_editor_edits() -> io::Result<()> {
        for name in [
            "Dockerfile",
            "containers/Containerfile",
            "dockerfile.dev",
            "Containerfile.test",
            "build.DOCKERFILE",
            "build.containerfile",
        ] {
            assert_eq!(
                Syntax::from_path(Path::new(name)),
                Syntax::Dockerfile,
                "{name}"
            );
        }
        assert_eq!(Syntax::from_path(Path::new(".dockerignore")), Syntax::Plain);

        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Dockerfile");
        let source = concat!(
            "# syntax=docker/dockerfile:1\n",
            "# escape=`\n",
            "  from --platform=$BUILDPLATFORM alpine:${VERSION:-3} aS base\n",
            "RUN echo hello `\n",
            "    # continuation comment\n",
            "    COPY is an argument\n",
            "ENV LABEL=\"café # value\" LITERAL=#hash\n",
            "COPY <<-'EOF' /example.txt\n",
            "FROM heredoc content\n",
            "\tEOF\n",
            "ONBUILD COPY --from=base /source /target\n",
            "CMD [\"echo\", \"done\"]\n",
        );
        fs::write(&path, source)?;
        let mut editor = Editor::default();
        let end = Position::at(source, source.len());
        editor.jump_to(&path, Span { start: end, end })?;
        let context = egui::Context::default();
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        assert_eq!(editor.active_format().unwrap().0, "Dockerfile");

        let added = "WORKDIR /app";
        editor_frame(
            &context,
            &mut editor,
            directory.path(),
            vec![egui::Event::Text(added.into())],
        );
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        let job = editor.active_document().unwrap().views[0]
            .layout
            .as_ref()
            .unwrap();
        assert_eq!(job.text, format!("{source}{added}"));
        assert_eq!(
            job.sections
                .iter()
                .map(|section| &job.text[section.byte_range.clone()])
                .collect::<String>(),
            job.text
        );
        for (needle, kind) in [
            ("# syntax", TokenKind::Comment),
            ("from --platform", TokenKind::Keyword),
            ("--platform", TokenKind::Key),
            ("$BUILDPLATFORM", TokenKind::Number),
            ("${VERSION:-3}", TokenKind::Number),
            ("aS base", TokenKind::Keyword),
            ("# continuation", TokenKind::Comment),
            ("COPY is an argument", TokenKind::Text),
            ("café", TokenKind::String),
            ("#hash", TokenKind::Text),
            ("<<-'EOF'", TokenKind::Operator),
            ("FROM heredoc", TokenKind::String),
            ("COPY --from", TokenKind::Keyword),
            ("\"done\"", TokenKind::String),
            ("WORKDIR", TokenKind::Keyword),
        ] {
            let byte = job.text.find(needle).unwrap();
            let section = job
                .sections
                .iter()
                .find(|section| section.byte_range.contains(&byte))
                .unwrap();
            assert_eq!(
                section.format.color,
                kind.color(&editor.palette),
                "{needle}"
            );
        }
        assert_eq!(fs::read_to_string(path)?, source);
        Ok(())
    }

    #[test]
    fn language_modes_color_literals_and_interpolations_in_the_editor() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let mut editor = Editor::default();
        let context = egui::Context::default();
        let python = r#"title = f"hello {name}! {{escaped}}"
report = Fr'{café!r:>{width}.{precision}f}'
lookup = f"{row["key"] if ready() else {'x': 42}['x']}"
nested = f"outer {f"inner {value=}"} tail"
multiline = f"""first {(
    amount  # a brace } inside a comment
    + 3
)} last"""
escaped = f"\N{RIGHT CURLY BRACKET} \\{after_escape}"
plain = r"f{literal_only}"
# f"{comment_only}"
raw = rf"\N{unicode_name}"
unfinished = f"{pending(
"#;
        let javascript = r#"#!/usr/bin/env node
const format = `first ${{ size: .5e+4 }.size} ${`nested ${render("\u{00e9}")}`} next \${literal}`;
const matcher = /[}/]+\/café/gu;
const ratio = value++ / count / 2;
const escaped = obj?.return / count;
if (ready()) /ok/i.test(value);
const name = satisfies("value");
const bits = 0b1010_0101n;
const next = `editing ${display(42)
"#;
        let typescript = r#"interface Item { readonly count: number }
type Result = Item | undefined;
const result = { count: 0xFF_FFn } satisfies Result;
const ratio = value! / divisor / 2;
@sealed
class Store implements Item {}
"#;
        let json = r#"{
  /* editor config */
  "café" /* comment before the colon */ : -1.25e-3,
  "line" // the colon is on its own line
    : "\u00e9\n",
  "flags": [true, false, null]
}"#;
        let xml = r#"<?xml version="1.0"?>
<?setup raw > data?>
<!DOCTYPE ns:élément [
  <!-- ] > -->
  <!ENTITY custom "literal >">
]>
<ns:élément xmlns:ns="urn:demo" data-value='café &amp;
  suite'>true 123 &#x20; &custom;
  <!-- <fake-xml/> -->
  <![CDATA[<fake-cdata/> &literal;]]>
  <style>color: blue;</style>
  <incomplete value="unfinished
  <ns:child/>
</ns:élément>"#;
        type HighlightFixture<'a> = (&'a str, &'a str, &'a [(&'a str, TokenKind)]);
        let fixtures: [HighlightFixture<'_>; 5] = [
            (
                "example.XML",
                xml,
                &[
                    ("<?xml", TokenKind::Keyword),
                    ("version", TokenKind::Key),
                    ("\"1.0\"", TokenKind::String),
                    ("<?setup raw > data?>", TokenKind::Keyword),
                    ("<!DOCTYPE", TokenKind::Keyword),
                    ("<!-- ] > -->", TokenKind::Comment),
                    ("<!ENTITY custom", TokenKind::Keyword),
                    ("\"literal >\"", TokenKind::String),
                    ("<ns:élément", TokenKind::Keyword),
                    ("xmlns:ns", TokenKind::Key),
                    ("data-value", TokenKind::Key),
                    ("'café ", TokenKind::String),
                    ("&amp;", TokenKind::Number),
                    ("suite'", TokenKind::String),
                    ("true 123", TokenKind::Text),
                    ("&#x20;", TokenKind::Number),
                    ("&custom;", TokenKind::Number),
                    ("<!-- <fake-xml/> -->", TokenKind::Comment),
                    ("<![CDATA[<fake-cdata/> &literal;]]>", TokenKind::String),
                    ("color: blue;", TokenKind::Text),
                    ("\"unfinished", TokenKind::String),
                    ("<ns:child", TokenKind::Keyword),
                    ("</ns:élément", TokenKind::Keyword),
                ],
            ),
            (
                "example.py",
                python,
                &[
                    ("hello ", TokenKind::String),
                    ("{", TokenKind::Operator),
                    ("name", TokenKind::Text),
                    ("}", TokenKind::Operator),
                    ("{{escaped}}", TokenKind::String),
                    ("Fr'", TokenKind::String),
                    ("café", TokenKind::Text),
                    ("!r:", TokenKind::Operator),
                    (">", TokenKind::String),
                    ("width", TokenKind::Text),
                    ("precision", TokenKind::Text),
                    ("row", TokenKind::Text),
                    ("\"key\"", TokenKind::String),
                    ("if", TokenKind::Keyword),
                    ("ready", TokenKind::Function),
                    ("42", TokenKind::Number),
                    ("inner ", TokenKind::String),
                    ("value", TokenKind::Text),
                    (" tail", TokenKind::String),
                    ("amount", TokenKind::Text),
                    ("# a brace } inside a comment", TokenKind::Comment),
                    (" last", TokenKind::String),
                    (r"\N{RIGHT CURLY BRACKET}", TokenKind::String),
                    ("after_escape", TokenKind::Text),
                    ("{literal_only}", TokenKind::String),
                    ("{comment_only}", TokenKind::Comment),
                    ("unicode_name", TokenKind::Text),
                    ("pending", TokenKind::Function),
                ],
            ),
            (
                "example.js",
                javascript,
                &[
                    ("#!/usr/bin/env node", TokenKind::Comment),
                    ("first ", TokenKind::String),
                    (r"\$", TokenKind::Operator),
                    ("{literal}", TokenKind::String),
                    ("${", TokenKind::Operator),
                    ("size", TokenKind::Key),
                    (".5e+4", TokenKind::Number),
                    ("nested ", TokenKind::String),
                    ("render", TokenKind::Function),
                    (r"\u{00e9}", TokenKind::Operator),
                    (r"/[}/]+\/café/gu", TokenKind::String),
                    ("++", TokenKind::Operator),
                    ("count", TokenKind::Text),
                    ("return", TokenKind::Key),
                    ("/ok/i", TokenKind::String),
                    ("satisfies", TokenKind::Function),
                    ("0b1010_0101n", TokenKind::Number),
                    ("display", TokenKind::Function),
                ],
            ),
            (
                "example.ts",
                typescript,
                &[
                    ("interface", TokenKind::Keyword),
                    ("Item", TokenKind::Type),
                    ("readonly", TokenKind::Keyword),
                    ("number", TokenKind::Type),
                    ("Result", TokenKind::Type),
                    ("undefined", TokenKind::Keyword),
                    ("0xFF_FFn", TokenKind::Number),
                    ("satisfies", TokenKind::Keyword),
                    ("divisor", TokenKind::Text),
                    ("sealed", TokenKind::Function),
                    ("Store", TokenKind::Type),
                    ("implements", TokenKind::Keyword),
                ],
            ),
            (
                "example.jsonc",
                json,
                &[
                    ("/* editor config */", TokenKind::Comment),
                    ("\"café\"", TokenKind::Key),
                    ("-1.25e-3", TokenKind::Number),
                    ("\"line\"", TokenKind::Key),
                    (r"\u00e9", TokenKind::Operator),
                    (r"\n", TokenKind::Operator),
                    ("true", TokenKind::Keyword),
                    ("false", TokenKind::Keyword),
                    ("null", TokenKind::Keyword),
                ],
            ),
        ];
        for (name, source, expected) in fixtures {
            let path = directory.path().join(name);
            fs::write(&path, source)?;
            editor.open(&path)?;
            editor_frame(&context, &mut editor, directory.path(), Vec::new());
            let document = editor.active_document().unwrap();
            let job = document.views[0].layout.as_ref().unwrap();
            assert_eq!(job.text, source);
            assert_eq!(
                job.sections
                    .iter()
                    .map(|section| &source[section.byte_range.clone()])
                    .collect::<String>(),
                source
            );
            for &(needle, kind) in expected {
                let byte = source.find(needle).unwrap();
                let section = job
                    .sections
                    .iter()
                    .find(|section| {
                        section.byte_range.contains(&byte)
                            && section.byte_range.end >= byte + needle.len()
                    })
                    .unwrap();
                assert_eq!(
                    section.format.color,
                    kind.color(&editor.palette),
                    "{name}: {needle}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn editor_stays_in_place_while_code_breadcrumbs_refresh() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("breadcrumbs.rs");
        fs::write(&path, "fn example() {}")?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let context = egui::Context::default();
        theme::apply_style(&context);
        let frame =
            |editor: &mut Editor, events| editor_frame(&context, editor, directory.path(), events);
        let text_y = |output: &egui::FullOutput, label| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos.y),
                    _ => None,
                })
        };
        let initial = frame(&mut editor, Vec::new());
        let top = text_y(&initial, "1").expect("first gutter line");
        editor.navigation_annotations(&[], &[("example".into(), Span::default())]);
        let annotated = frame(&mut editor, Vec::new());
        assert!(text_y(&annotated, "example").is_some());
        assert_eq!(text_y(&annotated, "1"), Some(top));

        frame(&mut editor, vec![egui::Event::Text(" ".into())]);
        assert!(editor.has_dirty());
        let pending = frame(&mut editor, Vec::new());
        assert!(text_y(&pending, "example").is_none());
        assert_eq!(text_y(&pending, "1"), Some(top));
        Ok(())
    }

    #[test]
    fn typing_a_generated_closer_moves_the_caret_without_duplicating_it() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("typing.rs");
        fs::write(&path, "call")?;
        let mut editor = Editor::default();
        let end = Position {
            line: 0,
            character: 4,
        };
        editor.jump_to(&path, Span { start: end, end })?;
        let ctx = egui::Context::default();
        for typed in ["", "(", "value", ")"] {
            let events = if typed.is_empty() {
                Vec::new()
            } else {
                vec![egui::Event::Text(typed.into())]
            };
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.ui(ui, directory.path(), &[], &[], Default::default());
                    });
                },
            );
        }
        assert_eq!(editor.active_document().unwrap().text, "call(value)");
        assert_eq!(editor.cursor_position(), Some((1, 12)));
        assert_eq!(fs::read_to_string(path)?, "call");
        Ok(())
    }

    #[test]
    fn editor_macro_commands_share_one_undo_step() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("macro.rs");
        let original = "let value = 2;\n";
        fs::write(&path, original)?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let context = egui::Context::default();
        let frame = |editor: &mut Editor, events| {
            let _ = context.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.ui(ui, directory.path(), &[], &[], Default::default());
                    });
                },
            );
        };
        frame(&mut editor, Vec::new());
        editor.queue_macro(vec![EditorCommand::Duplicate, EditorCommand::NewLineBelow]);
        frame(&mut editor, Vec::new());
        assert_eq!(
            editor.active_document().unwrap().text,
            "let value = 2;\nlet value = 2;\n\n"
        );
        frame(
            &mut editor,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        assert_eq!(editor.active_document().unwrap().text, original);
        assert_eq!(fs::read_to_string(path)?, original);
        Ok(())
    }

    #[test]
    fn editing_preview_promotes_tab_and_session_restores_clean_state() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        let third = root.join("third.txt");
        fs::write(&first, "first")?;
        fs::write(&second, "second")?;
        fs::write(&third, "third")?;
        let mut editor = Editor::default();
        editor.preview(&first)?;
        editor.preview(&second)?;
        assert!(!editor.documents().iter().any(|doc| doc.path == first));
        editor.replace_active_text("draft".into());
        editor.preview(&third)?;
        assert!(editor.has_dirty_under(&second));
        editor.open_right(&first, None)?;
        let json = serde_json::to_string(&editor.session(&root))?;
        let stored: EditorSession = serde_json::from_str(&json)?;
        let prepared = stored.prepare(&root);
        let mut restored = Editor::default();
        restored.restore_session(prepared);
        assert!(restored.is_split());
        assert_eq!(restored.active_path(), Some(first.as_path()));
        assert!(
            restored
                .documents()
                .iter()
                .any(|doc| doc.path == second && doc.text == "second")
        );
        assert!(!restored.documents().iter().any(|doc| doc.path == third));
        assert_eq!(editor.active_path(), Some(first.as_path()));
        assert!(editor.has_dirty_under(&second));
        Ok(())
    }

    #[test]
    fn navigation_retraces_jumps_and_tab_switches_in_both_panes() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let first = directory.path().join("first.txt");
        let second = directory.path().join("second.txt");
        fs::write(&first, "first\nlocation\n")?;
        fs::write(&second, "second\n")?;
        let first = first.canonicalize()?;
        let second = second.canonicalize()?;
        let start = Position {
            line: 1,
            character: 2,
        };
        let mut editor = Editor::default();
        editor.jump_to(&first, Span { start, end: start })?;
        editor.split(Split::Right);
        editor.open(&second)?;
        assert_eq!(editor.active_path(), Some(second.as_path()));
        editor.navigate(false)?;
        assert_eq!(editor.active_path(), Some(first.as_path()));
        assert_eq!(editor.location().unwrap().position, start);
        editor.navigate(true)?;
        assert_eq!(editor.active_path(), Some(second.as_path()));

        editor.select_tab(0, 0);
        assert_eq!(editor.active_pane, 0);
        editor.navigate(false)?;
        assert_eq!(editor.active_pane, 1);
        assert_eq!(editor.active_path(), Some(second.as_path()));
        assert!(editor.can_navigate_forward());

        editor.jump_to_line(Position {
            line: 0,
            character: 1,
        });
        assert!(!editor.can_navigate_forward());
        editor.navigate(false)?;
        assert_eq!(editor.location().unwrap().position, Position::default());
        Ok(())
    }

    #[test]
    fn closing_a_split_tab_prompts_only_for_the_last_dirty_view() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("shared.txt");
        fs::write(&path, "saved")?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        editor.documents[0].replace_text("unsaved".into());
        editor.split(Split::Right);

        editor.close_active_tab();
        assert!(!editor.has_close_confirmation());
        assert!(editor.panes[1].tabs.is_empty());
        assert!(editor.has_dirty());

        editor.select_tab(0, 0);
        editor.close_active_tab();
        assert!(editor.has_close_confirmation());
        assert!(editor.has_dirty());
        assert_eq!(fs::read_to_string(path)?, "saved");
        Ok(())
    }

    #[test]
    fn gutter_resizes_and_restores_per_pane() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let path = root.join("gutter.rs");
        fs::write(&path, "let value = 0;\n")?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        editor.split(Split::Right);
        let context = egui::Context::default();
        let gutter_edges = |output: egui::FullOutput| {
            output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == "1" => {
                        Some(egui::pos2(clipped.clip_rect.right(), text.pos.y + 3.0))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let frame = |editor: &mut Editor, events| {
            gutter_edges(editor_frame(&context, editor, &root, events))
        };
        let initial = frame(&mut editor, Vec::new());
        assert_eq!(initial.len(), 2);
        let handle = initial[0];
        assert!(handle.x < 86.0, "expected a compact gutter at {handle}");
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let wider = handle + egui::vec2(48.0, 0.0);
        frame(
            &mut editor,
            vec![egui::Event::PointerMoved(handle), button(handle, true)],
        );
        let dragged = frame(&mut editor, vec![egui::Event::PointerMoved(wider)]);
        assert_eq!(dragged, [wider, initial[1]]);
        frame(&mut editor, vec![button(wider, false)]);

        let saved = serde_json::to_string(&editor.session(&root))?;
        let saved: EditorSession = serde_json::from_str(&saved)?;
        let mut restored = Editor::default();
        restored.restore_session(saved.prepare(&root));
        let reopened = editor_frame(&egui::Context::default(), &mut restored, &root, vec![]);
        assert_eq!(gutter_edges(reopened), dragged);

        for pressed in [true, false, true, false] {
            frame(&mut editor, vec![button(wider, pressed)]);
        }
        assert_eq!(frame(&mut editor, Vec::new()), initial);
        Ok(())
    }

    #[test]
    fn gutter_stays_pinned_when_navigation_scrolls_the_source() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("wide.rs");
        let source = "let value = ".to_owned() + &"x".repeat(220) + ";";
        fs::write(&path, &source)?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let context = egui::Context::default();
        context.style_mut(|style| {
            style.scroll_animation = egui::style::ScrollAnimation::none();
        });
        let frame = |editor: &mut Editor| {
            context.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.ui(ui, directory.path(), &[], &[], Default::default());
                    });
                },
            )
        };
        let positions = |output: egui::FullOutput| {
            let x = |label| {
                output
                    .shapes
                    .iter()
                    .find_map(|clipped| match &clipped.shape {
                        egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos.x),
                        _ => None,
                    })
                    .expect("editor text shape")
            };
            (x("1"), x(source.as_str()))
        };
        let (gutter_before, source_before) = positions(frame(&mut editor));
        let target = Position::at(&source, source.len() - 2);
        editor.jump_to(
            &path,
            Span {
                start: target,
                end: target,
            },
        )?;
        frame(&mut editor);
        frame(&mut editor);
        let (gutter_after, source_after) = positions(frame(&mut editor));
        assert_eq!(gutter_before, gutter_after);
        assert!(
            source_after < source_before - 100.0,
            "{source_before} → {source_after}"
        );
        Ok(())
    }

    #[test]
    fn find_navigation_reveals_matches_while_the_query_has_focus() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let path = root.join("find.txt");
        let source = format!("match\n{}{} match", "\n".repeat(90), "x".repeat(140));
        fs::write(&path, &source)?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let context = egui::Context::default();
        context.style_mut(|style| {
            style.scroll_animation = egui::style::ScrollAnimation::none();
        });
        editor_frame(&context, &mut editor, root, Vec::new());
        editor.perform(EditorAction::Find, &context)?;
        editor_frame(&context, &mut editor, root, Vec::new());
        editor_frame(
            &context,
            &mut editor,
            root,
            vec![egui::Event::Text("match".into())],
        );

        for (modifiers, start) in [
            (egui::Modifiers::NONE, 0),
            (egui::Modifiers::NONE, source.len() - 5),
            (egui::Modifiers::SHIFT, 0),
        ] {
            editor_frame_with_modifiers(
                &context,
                &mut editor,
                root,
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                modifiers,
            );
            editor_frame(&context, &mut editor, root, Vec::new());
            let frame = editor_frame(&context, &mut editor, root, Vec::new());
            assert_eq!(editor.active_selection_range(), Some(start..start + 5));
            let (clip, text) = frame
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == source => {
                        Some((clipped.clip_rect, text))
                    }
                    _ => None,
                })
                .expect("painted source text");
            let match_rect = text
                .galley
                .pos_from_cursor(CCursor::new(start))
                .union(text.galley.pos_from_cursor(CCursor::new(start + 5)))
                .translate(text.pos.to_vec2());
            assert!(
                clip.contains_rect(match_rect),
                "{match_rect:?} outside {clip:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn alt_click_keeps_the_existing_cursor() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("click.txt");
        fs::write(&path, "first\nsecond\n")?;
        let mut editor = Editor::default();
        let context = egui::Context::default();
        let frame = |editor: &mut Editor, modifiers, events| {
            let _ = context.run(
                egui::RawInput {
                    modifiers,
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.ui(ui, directory.path(), &[], &[], Default::default());
                    });
                },
            );
        };
        let mods = egui::Modifiers::NONE;
        let second = Position {
            line: 1,
            character: 2,
        };
        editor.jump_to(
            &path,
            Span {
                start: second,
                end: second,
            },
        )?;
        frame(&mut editor, mods, Vec::new());
        let destination = editor.documents[0].caret_anchor - egui::vec2(0.0, 5.0);
        editor.jump_to(&path, Span::default())?;
        frame(&mut editor, mods, Vec::new());
        let alt = egui::Modifiers::ALT;
        for pressed in [true, false] {
            frame(
                &mut editor,
                alt,
                vec![
                    egui::Event::PointerMoved(destination),
                    egui::Event::PointerButton {
                        pos: destination,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: alt,
                    },
                ],
            );
        }
        assert!(editor.multiple_cursors());
        frame(&mut editor, mods, vec![egui::Event::Text("!".into())]);
        assert_eq!(editor.documents[0].text, "!first\nse!cond\n");
        Ok(())
    }

    #[test]
    fn split_panes_share_edits_undo_and_save() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("shared.rs");
        let other = directory.path().join("other.rs");
        let original = "let café = café + café;";
        fs::write(&path, original)?;
        fs::write(&other, "")?;
        let mut editor = Editor::default();
        let context = egui::Context::default();
        let frame = |editor: &mut Editor, events| {
            let _ = context.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.ui(ui, directory.path(), &[], &[], TestGutter::default());
                    });
                },
            );
        };
        let start = original.find("café").unwrap();
        editor.jump_to(
            &path,
            Span {
                start: Position::at(original, start),
                end: Position::at(original, start + "café".len()),
            },
        )?;
        frame(&mut editor, Vec::new());
        editor.split(Split::Right);
        frame(&mut editor, Vec::new());
        assert_eq!(editor.active_pane, 1);
        editor.command(EditorCommand::SelectAllMatches);
        frame(&mut editor, Vec::new());
        assert!(editor.multiple_cursors());
        frame(&mut editor, vec![egui::Event::Text("beans".into())]);
        assert_eq!(editor.documents[0].text, "let beans = beans + beans;");

        let undo = |modifiers| egui::Event::Key {
            key: egui::Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        frame(&mut editor, vec![undo(egui::Modifiers::COMMAND)]);
        assert_eq!(editor.documents[0].text, original);
        frame(
            &mut editor,
            vec![undo(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT)],
        );
        assert_eq!(editor.documents[0].text, "let beans = beans + beans;");
        editor.save_active()?;
        editor.open(&other)?;
        assert_eq!(editor.panes[0].active, Some(0));
        assert_eq!(editor.panes[1].active, Some(1));
        editor.unsplit();
        assert_eq!(editor.panes[0].tabs, [0, 1]);
        assert_eq!(fs::read_to_string(path)?, "let beans = beans + beans;");
        Ok(())
    }

    #[test]
    fn gutter_menu_dispatches_run_and_debug_for_the_target() {
        use egui::accesskit::{Action, ActionRequest, NodeId, TreeUpdate};

        fn frame(
            context: &egui::Context,
            editor: &mut Editor,
            root: &Path,
            click: Option<NodeId>,
        ) -> TreeUpdate {
            let input = egui::RawInput {
                events: click
                    .map(|target| {
                        egui::Event::AccessKitActionRequest(ActionRequest {
                            action: Action::Click,
                            target,
                            data: None,
                        })
                    })
                    .into_iter()
                    .collect(),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760.0, 480.0),
                )),
                ..Default::default()
            };
            context
                .run(input, |context| {
                    egui::CentralPanel::default().show(context, |ui| {
                        editor.ui(
                            ui,
                            root,
                            &[],
                            &[],
                            TestGutter {
                                pytest: true,
                                ..TestGutter::default()
                            },
                        );
                    });
                })
                .platform_output
                .accesskit_update
                .unwrap()
        }

        fn button(update: TreeUpdate, label: &str) -> NodeId {
            update
                .nodes
                .into_iter()
                .find_map(|(id, node)| (node.label() == Some(label)).then_some(id))
                .unwrap_or_else(|| panic!("Missing button {label}"))
        }

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test_sample.py");
        fs::write(&path, "class TestSample:\n    def test_case(self): ...\n").unwrap();
        let canonical = path.canonicalize().unwrap();
        for (label, debug) in [("Run Test", false), ("Debug Test", true)] {
            let mut editor = Editor::default();
            editor.open(&path).unwrap();
            let context = egui::Context::default();
            context.enable_accesskit();

            let initial = frame(&context, &mut editor, directory.path(), None);
            let menu = button(initial, "Run or debug TestSample::test_case");
            let menu = frame(&context, &mut editor, directory.path(), Some(menu));
            let choice = button(menu, label);
            frame(&context, &mut editor, directory.path(), Some(choice));
            let action = editor.take_test_action().expect("gutter action");
            assert_eq!(action.path, canonical);
            assert_eq!(action.name, "TestSample::test_case");
            assert_eq!(action.debug, debug);
        }
    }

    #[test]
    fn editor_gutter_toggles_a_breakpoint_on_the_selected_line() -> io::Result<()> {
        use egui::accesskit::{Action, ActionRequest};

        let directory = tempfile::tempdir()?;
        let path = directory.path().join("debug.rs");
        fs::write(&path, "fn main() {\n    println!(\"Hello\");\n}\n")?;
        let path = path.canonicalize()?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let context = egui::Context::default();
        context.enable_accesskit();

        for (label, enabled) in [
            ("Add breakpoint on line 2", true),
            ("Remove breakpoint on line 2", false),
        ] {
            let output = editor_frame(&context, &mut editor, directory.path(), Vec::new());
            let node = output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find_map(|(id, node)| (node.label() == Some(label)).then_some(id))
                .expect("breakpoint gutter action");
            editor_frame(
                &context,
                &mut editor,
                directory.path(),
                vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target: node,
                    data: None,
                })],
            );
            assert_eq!(
                editor.take_breakpoint_change().as_deref(),
                Some(path.as_path())
            );
            assert_eq!(
                editor
                    .breakpoints()
                    .get(&path)
                    .is_some_and(|lines| lines.contains(&2)),
                enabled
            );
            if enabled {
                let output = editor_frame(&context, &mut editor, directory.path(), Vec::new());
                let bounds = output
                    .platform_output
                    .accesskit_update
                    .unwrap()
                    .nodes
                    .into_iter()
                    .find_map(|(_, node)| {
                        (node.label() == Some("Remove breakpoint on line 2"))
                            .then(|| node.bounds())
                            .flatten()
                    })
                    .expect("breakpoint marker bounds");
                let pos = egui::pos2(
                    ((bounds.x0 + bounds.x1) * 0.5) as f32,
                    ((bounds.y0 + bounds.y1) * 0.5) as f32,
                );
                for pressed in [true, false] {
                    editor_frame(
                        &context,
                        &mut editor,
                        directory.path(),
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Middle,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                    );
                }
                assert!(matches!(
                    editor.take_context_action(),
                    Some(EditorContextAction::ToggleBreakpointEnabled { path: target, line: 2 })
                        if target == path
                ));
                assert!(editor.breakpoints().get(&path).unwrap().contains(&2));
            }
        }
        Ok(())
    }

    #[test]
    fn escape_clears_cloned_carets_and_keeps_the_editor_focused() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("carets.ts");
        fs::write(&path, "let first = 0;\nlet second = 1;\n")?;
        let position = Position {
            line: 0,
            character: 4,
        };
        let mut editor = Editor::default();
        editor.jump_to(
            &path,
            Span {
                start: position,
                end: position,
            },
        )?;
        let context = egui::Context::default();
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        editor.command(EditorCommand::CloneCaretBelow);
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        assert!(editor.multiple_cursors());
        assert_eq!(editor.cursor_position(), Some((2, 5)));
        editor_frame(
            &context,
            &mut editor,
            directory.path(),
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!editor.multiple_cursors());
        assert!(editor.active_document().unwrap().focused);
        editor_frame(
            &context,
            &mut editor,
            directory.path(),
            vec![egui::Event::Text("_".to_owned())],
        );
        assert_eq!(
            editor.active_document().unwrap().text,
            "let first = 0;\nlet _second = 1;\n"
        );
        Ok(())
    }

    #[test]
    fn column_mode_uses_the_same_columns_across_short_and_unicode_rows() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("column.txt");
        fs::write(&path, "α123\nx\nβ456\n")?;
        let position = Position {
            line: 0,
            character: 1,
        };
        let mut editor = Editor::default();
        editor.jump_to(
            &path,
            Span {
                start: position,
                end: position,
            },
        )?;
        let context = egui::Context::default();
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        editor.command(EditorCommand::ToggleColumnMode);
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        assert!(editor.column_selection_mode());
        for key in [
            egui::Key::ArrowRight,
            egui::Key::ArrowDown,
            egui::Key::ArrowDown,
        ] {
            editor_frame(
                &context,
                &mut editor,
                directory.path(),
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::SHIFT,
                }],
            );
        }
        assert!(editor.multiple_cursors());
        editor_frame(
            &context,
            &mut editor,
            directory.path(),
            vec![egui::Event::Text("Q".to_owned())],
        );
        assert_eq!(editor.active_document().unwrap().text, "αQ23\nxQ\nβQ56\n");
        editor.command(EditorCommand::ToggleColumnMode);
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        assert!(!editor.column_selection_mode());
        assert!(!editor.multiple_cursors());
        Ok(())
    }

    #[test]
    fn method_commands_skip_comments_types_and_control_blocks() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("methods.ts");
        fs::write(
            &path,
            "// function comment() {}\ninterface Item {}\nfunction first() {\n  if (true) { }\n}\nclass Store {\n  second() {}\n}",
        )?;
        let context = egui::Context::default();
        let mut editor = Editor::default();
        editor.open(&path)?;
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        for (command, line, column) in [
            (EditorAction::NextMethod, 3, 1),
            (EditorAction::NextMethod, 7, 3),
            (EditorAction::PreviousMethod, 3, 1),
        ] {
            editor.perform(command, &context)?;
            editor_frame(&context, &mut editor, directory.path(), Vec::new());
            assert_eq!(editor.cursor_position(), Some((line, column)));
        }
        Ok(())
    }

    fn editor_frame(
        context: &egui::Context,
        editor: &mut Editor,
        root: &Path,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        editor_frame_with_modifiers(context, editor, root, events, egui::Modifiers::NONE)
    }

    fn editor_frame_with_modifiers(
        context: &egui::Context,
        editor: &mut Editor,
        root: &Path,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> egui::FullOutput {
        context.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760.0, 480.0),
                )),
                events,
                modifiers,
                ..Default::default()
            },
            |context| {
                egui::CentralPanel::default().show(context, |ui| {
                    editor.ui(ui, root, &[], &[], Default::default());
                });
            },
        )
    }

    fn right_click(
        context: &egui::Context,
        editor: &mut Editor,
        root: &Path,
        pos: egui::Pos2,
    ) -> egui::FullOutput {
        let frame = |editor: &mut Editor, pressed| {
            editor_frame(
                context,
                editor,
                root,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Secondary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            )
        };
        frame(editor, true);
        frame(editor, false)
    }

    fn menu_click(output: egui::FullOutput, label: &str) -> egui::Event {
        let nodes = output
            .platform_output
            .accesskit_update
            .expect("accessibility nodes")
            .nodes;
        let target = nodes
            .iter()
            .find_map(|(id, node)| (node.label() == Some(label)).then_some(*id))
            .unwrap_or_else(|| {
                let labels: Vec<_> = nodes.iter().filter_map(|(_, node)| node.label()).collect();
                panic!("missing menu item {label} in {labels:?}");
            });
        egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target,
            data: None,
        })
    }

    #[test]
    fn source_context_menu_copies_the_selection_at_the_pointer() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let path = root.join("source.txt");
        let source = "first\nsecond\n";
        fs::write(&path, source)?;
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut editor = Editor::default();
        let next_line = Position::at(source, 8);
        editor.jump_to(
            &path,
            Span {
                start: next_line,
                end: next_line,
            },
        )?;
        editor_frame(&context, &mut editor, root, vec![]);
        let outside_selection = editor.documents[0].caret_anchor - egui::vec2(0.0, 5.0);
        let within_word = Position::at(source, 2);
        editor.jump_to(
            &path,
            Span {
                start: within_word,
                end: within_word,
            },
        )?;
        editor_frame(&context, &mut editor, root, vec![]);
        let within_selection = editor.documents[0].caret_anchor - egui::vec2(0.0, 5.0);
        editor.jump_to(
            &path,
            Span {
                start: Position::default(),
                end: Position::at(source, 5),
            },
        )?;
        editor_frame(&context, &mut editor, root, vec![]);
        let menu = right_click(&context, &mut editor, root, within_selection);
        assert_eq!(editor.selected_text(), Some("first"));
        let shortcut = context.format_shortcut(&egui::KeyboardShortcut::new(
            egui::Modifiers::COMMAND,
            egui::Key::C,
        ));
        let requested = editor_frame(
            &context,
            &mut editor,
            root,
            vec![menu_click(menu, &format!("Copy {shortcut}"))],
        );
        assert!(
            requested.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::RequestCopy)
        );
        let copy = editor_frame(&context, &mut editor, root, vec![egui::Event::Copy]);
        assert!(
            copy.platform_output
                .commands
                .contains(&egui::OutputCommand::CopyText("first".into()))
        );
        right_click(&context, &mut editor, root, outside_selection);
        assert_eq!(editor.selected_text(), None);
        assert_eq!(editor.active_document().unwrap().selection.start, next_line);
        Ok(())
    }

    #[test]
    fn middle_drag_edits_separate_rows_and_clips_at_the_end_of_short_lines() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let path = root.join("source.txt");
        let source = "abédef\nx\nABÉDEF\n";
        fs::write(&path, source)?;
        let context = egui::Context::default();
        let mut editor = Editor::default();
        let mut point = |offset| {
            let position = Position::at(source, offset);
            editor.jump_to(
                &path,
                Span {
                    start: position,
                    end: position,
                },
            )?;
            editor_frame(&context, &mut editor, root, vec![]);
            Ok::<_, io::Error>(editor.documents[0].caret_anchor - egui::vec2(0.0, 5.0))
        };
        let start = point(1)?;
        let end = point(source.find('D').unwrap())?;
        let middle = |pos, pressed, modifiers| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Middle,
            pressed,
            modifiers,
        };
        for events in [
            vec![
                egui::Event::PointerMoved(start),
                middle(start, true, egui::Modifiers::NONE),
            ],
            vec![egui::Event::PointerMoved(end)],
            vec![middle(end, false, egui::Modifiers::NONE)],
        ] {
            editor_frame(&context, &mut editor, root, events);
        }
        assert_eq!(editor.documents[0].views[0].extra, vec![1..4, 9..9]);
        assert_eq!(editor.selected_text(), Some("BÉ"));
        let position = Position::at(source, 1);
        editor.jump_to(
            &path,
            Span {
                start: position,
                end: position,
            },
        )?;
        editor_frame(&context, &mut editor, root, vec![]);
        let alt_shift = egui::Modifiers::ALT | egui::Modifiers::SHIFT;
        for pressed in [true, false] {
            editor_frame_with_modifiers(
                &context,
                &mut editor,
                root,
                vec![
                    egui::Event::PointerMoved(end),
                    middle(end, pressed, alt_shift),
                ],
                alt_shift,
            );
        }
        assert_eq!(editor.documents[0].views[0].extra, vec![1..4, 9..9]);
        assert_eq!(editor.selected_text(), Some("BÉ"));
        for column_mode in [false, true] {
            editor.jump_to(
                &path,
                Span {
                    start: position,
                    end: position,
                },
            )?;
            if column_mode {
                editor.command(EditorCommand::ToggleColumnMode);
            }
            editor_frame(&context, &mut editor, root, vec![]);
            let modifiers = if column_mode {
                egui::Modifiers::NONE
            } else {
                alt_shift
            };
            let primary = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers,
            };
            for events in [
                vec![egui::Event::PointerMoved(start), primary(start, true)],
                vec![egui::Event::PointerMoved(end)],
                vec![primary(end, false)],
            ] {
                editor_frame_with_modifiers(&context, &mut editor, root, events, modifiers);
            }
            assert_eq!(editor.documents[0].views[0].extra, vec![1..4, 9..9]);
            assert_eq!(editor.selected_text(), Some("BÉ"));
        }
        editor_frame(
            &context,
            &mut editor,
            root,
            vec![egui::Event::Text("_".into())],
        );
        assert_eq!(editor.documents[0].text, "a_def\nx_\nA_DEF\n");
        Ok(())
    }

    #[test]
    fn source_tab_displays_the_language_icon_next_to_its_filename() -> io::Result<()> {
        fn has_text(shape: &egui::Shape, text: &str) -> bool {
            match shape {
                egui::Shape::Text(shape) => shape.galley.text() == text,
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| has_text(shape, text)),
                _ => false,
            }
        }
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let path = root.join("component.ts");
        fs::write(&path, "export const value = true;\n")?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let context = egui::Context::default();
        let output = editor_frame(&context, &mut editor, &root, Vec::new());
        assert!(
            output
                .shapes
                .iter()
                .any(|shape| has_text(&shape.shape, "TS"))
        );
        assert!(
            output
                .shapes
                .iter()
                .any(|shape| has_text(&shape.shape, "component.ts"))
        );
        Ok(())
    }

    #[test]
    fn tab_hover_covers_the_label_gap_and_close_button() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let context = egui::Context::default();
        let mut editor = Editor::default();
        for name in ["first.txt", "second.txt"] {
            fs::write(root.join(name), name)?;
            editor.open(&root.join(name))?;
        }
        let center = |frame: &egui::FullOutput, name: &str| {
            frame
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == name => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    }
                    _ => None,
                })
                .expect("tab text")
        };
        let initial = editor_frame(&context, &mut editor, root, vec![]);
        let name = center(&initial, "first.txt");
        let hover = hover_fill(&editor.palette);
        let mut point = |pos| {
            editor_frame(
                &context,
                &mut editor,
                root,
                vec![egui::Event::PointerMoved(pos)],
            )
        };
        let frame = point(name);
        let close = center(&frame, "×");
        assert!(close.x < center(&initial, "second.txt").x);
        let surface = |frame: &egui::FullOutput| {
            let rects = frame
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(r) if r.fill == hover && r.rect.contains(name) => {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(rects.len(), 1);
            assert!(rects[0].contains(close));
            rects[0]
        };
        let highlight = surface(&frame);
        for pos in [
            close - egui::vec2(theme::COMPACT_CONTROL_HEIGHT / 2.0 + 2.0, 0.0),
            close,
        ] {
            let moved = point(pos);
            assert_eq!(surface(&moved), highlight);
            assert_eq!(center(&moved, "×"), close);
        }
        for pressed in [true, false] {
            editor_frame(
                &context,
                &mut editor,
                root,
                vec![egui::Event::PointerButton {
                    pos: close,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert_eq!(editor.documents.len(), 1);
        assert_eq!(editor.active_document().unwrap().name(), "second.txt");
        Ok(())
    }

    #[test]
    fn tab_drag_reorders_without_switching_or_discarding_edits() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let context = egui::Context::default();
        let mut editor = Editor::default();
        for name in ["first.txt", "second.txt", "third.txt"] {
            fs::write(root.join(name), name)?;
            editor.open(&root.join(name))?;
        }
        editor.documents[0].replace_text("edited".into());
        let frame = editor_frame(&context, &mut editor, root, vec![]);
        let center = |name| {
            frame
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == name => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    }
                    _ => None,
                })
                .expect("tab label")
        };
        let from = center("first.txt");
        let to = center("third.txt") + egui::vec2(20.0, 0.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        for events in [
            vec![egui::Event::PointerMoved(from), button(from, true)],
            vec![egui::Event::PointerMoved(to)],
            vec![button(to, false)],
        ] {
            editor_frame(&context, &mut editor, root, events);
        }
        assert_eq!(editor.panes[0].tabs, [1, 2, 0]);
        assert_eq!(editor.panes[0].active, Some(2));
        assert_eq!(editor.documents[0].text, "edited");
        assert!(editor.documents[0].dirty);
        Ok(())
    }

    #[test]
    fn tab_context_menu_and_middle_click_confirm_dirty_changes() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        fs::write(&first, "first")?;
        fs::write(&second, "second")?;
        for middle in [false, true] {
            let context = egui::Context::default();
            context.enable_accesskit();
            let mut editor = Editor::default();
            editor.open(&first)?;
            editor.documents[0].replace_text("edited".into());
            editor.open(&second)?;
            let output = editor_frame(&context, &mut editor, root, vec![]);
            let first_tab = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == "first.txt" => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    }
                    _ => None,
                })
                .expect("first tab");
            if middle {
                for pressed in [true, false] {
                    editor_frame(
                        &context,
                        &mut editor,
                        root,
                        vec![
                            egui::Event::PointerMoved(first_tab),
                            egui::Event::PointerButton {
                                pos: first_tab,
                                button: egui::PointerButton::Middle,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                    );
                }
            } else {
                let menu = right_click(&context, &mut editor, root, first_tab);
                editor_frame(
                    &context,
                    &mut editor,
                    root,
                    vec![menu_click(menu, "Close Tab")],
                );
            }
            assert_eq!(editor.pending_close, Some(0));
            assert_eq!(editor.active_path(), Some(second.canonicalize()?.as_path()));
        }
        Ok(())
    }

    #[test]
    fn a_new_tab_receives_text_and_saves_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source.ts");
        fs::write(&path, "").unwrap();
        let mut editor = Editor::default();
        editor.open(&path).unwrap();

        let context = egui::Context::default();
        for events in [
            vec![],
            vec![egui::Event::Text("const ready = true;".into())],
            vec![egui::Event::Paste("\n// é".into())],
        ] {
            let input = egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760.0, 480.0),
                )),
                ..Default::default()
            };
            let _ = context.run(input, |context| {
                egui::CentralPanel::default().show(context, |ui| {
                    editor.ui(ui, directory.path(), &[], &[], TestGutter::default())
                });
            });
        }

        assert!(editor.has_dirty());
        assert_eq!(editor.cursor_position(), Some((2, 5)));
        editor.save_active().unwrap();
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "const ready = true;\n// é"
        );
    }

    #[test]
    fn edits_keep_bom_and_crlf_and_refuse_to_replace_external_changes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source.py");
        fs::write(&path, b"\xef\xbb\xbfprint(1)\r\n").unwrap();

        let mut editor = Editor::default();
        editor.open(&path).unwrap();
        editor.documents[0].text = "print(2)\n".to_owned();
        editor.documents[0].dirty = true;
        editor.save_active().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"\xef\xbb\xbfprint(2)\r\n");
        assert!(!editor.has_dirty());

        editor.documents[0].text = "print(3)\n".to_owned();
        editor.documents[0].dirty = true;
        fs::write(&path, b"print(4)\n").unwrap();
        assert!(editor.save_all().is_err());
        assert!(editor.has_dirty());
        assert_eq!(fs::read(&path).unwrap(), b"print(4)\n");
    }

    #[test]
    fn reload_keeps_dirty_buffers_and_history_restores_missing_files() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let clean = root.join("clean.txt");
        let changed = root.join("changed.txt");
        fs::write(&clean, "previous branch\n")?;
        fs::write(&changed, "saved\n")?;
        let mut editor = Editor::default();
        editor.open(&clean)?;
        editor.open(&changed)?;
        editor.documents[1].replace_text("unsaved\n".to_owned());

        fs::write(&clean, "next branch\n")?;
        fs::write(&changed, "updated on disk\n")?;
        assert!(editor.refresh_from_disk(true));
        assert_eq!(editor.documents[0].text, "next branch\n");
        assert_eq!(editor.documents[1].text, "unsaved\n");
        assert!(editor.save_all().is_err());

        editor.restore_revision(&root, &changed, "older revision\n".to_owned())?;
        assert_eq!(fs::read_to_string(&changed)?, "updated on disk\n");
        assert_eq!(editor.active_document().unwrap().text, "older revision\n");
        editor.save_active()?;
        assert_eq!(fs::read_to_string(&changed)?, "older revision\n");

        fs::remove_file(&clean)?;
        assert!(editor.refresh_from_disk(false));
        assert_eq!(editor.documents().len(), 1);
        editor.restore_revision(&root, &clean, "recovered\n".to_owned())?;
        assert_eq!(fs::read_to_string(clean)?, "recovered\n");
        assert!(!editor.has_dirty());
        Ok(())
    }

    #[test]
    fn highlighting_keeps_utf8_and_string_boundaries() {
        use crate::theme::{COMMENT, CONSTANT, STRING};

        let source = "fn éclair<'a>() -> bool { log(r#\"hello \" world\"#, 42); /* outer /* inner */ */ true }\n";
        let job = Syntax::Rust.highlight(source, &FontId::monospace(14.0), &SILL_EDITOR_PALETTE);
        assert_eq!(job.text, source);
        assert_eq!(
            job.sections
                .iter()
                .map(|section| &source[section.byte_range.clone()])
                .collect::<String>(),
            source
        );
        for (token, color) in [
            ("fn", SILL_EDITOR_PALETTE.keyword),
            ("bool", SILL_EDITOR_PALETTE.type_name),
            ("log", SILL_EDITOR_PALETTE.function),
            ("r#\"hello \" world\"#", STRING),
            ("42", CONSTANT),
            ("/* outer /* inner */ */", COMMENT),
            ("true", CONSTANT),
        ] {
            assert!(
                job.sections.iter().any(|section| {
                    &source[section.byte_range.clone()] == token && section.format.color == color
                }),
                "incorrect format for {token}"
            );
        }
    }

    #[test]
    fn rust_typing_reuses_the_corrected_layout_on_the_next_frame() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("demo.rs");
        fs::write(&path, "fn demo() { call(42); }\n".repeat(200))?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let ctx = egui::Context::default();
        editor_frame(&ctx, &mut editor, dir.path(), vec![]);
        for edit in ["λ", "/*\n", "*/\n", "let x = r#\"", "\"#;\n"] {
            editor_frame(
                &ctx,
                &mut editor,
                dir.path(),
                vec![egui::Event::Text(edit.into())],
            );
            let doc = editor.active_document().unwrap();
            assert!(doc.text.contains(edit));
            let job = doc.views[0].layout.clone().unwrap();
            let mut expected =
                Syntax::Rust.highlight(&doc.text, &editor.font_id(), &editor.palette);
            color_pairs(
                &mut expected,
                &code_structure(Syntax::Rust, &doc.text),
                &editor.palette,
            );
            assert!(*job == expected);
            editor_frame(&ctx, &mut editor, dir.path(), vec![]);
            let next = editor.active_document().unwrap().views[0]
                .layout
                .as_ref()
                .unwrap();
            assert!(Arc::ptr_eq(&job, next));
        }
        Ok(())
    }

    #[test]
    fn markdown_editor_highlights_the_original_source_after_paste() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("guide.md");
        fs::write(&path, "")?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let context = egui::Context::default();
        editor_frame(&context, &mut editor, directory.path(), vec![]);

        let source = concat!(
            "# Guide **café** today\n\n",
            "Setext heading\n==============\n\n",
            "> Quote\n\n",
            "1. [x] [docs][ref] and `**literal**`\n\n",
            "[ref]: https://example.com\n\n",
            "| Name | Status |\n| --- | --- |\n| Sill | ~~old~~ |\n\n",
            "```md\n# inside code\n```\n\n",
            "<!-- note\n# inside comment\n-->\n\n",
            "Escaped \\*text* and ![alt](picture.png).\n",
        );
        editor_frame(
            &context,
            &mut editor,
            directory.path(),
            vec![egui::Event::Paste(source.into())],
        );
        editor_frame(&context, &mut editor, directory.path(), vec![]);

        let document = editor.active_document().unwrap();
        assert_eq!(document.syntax(), Syntax::Markdown);
        assert_eq!(
            Syntax::from_path(Path::new("guide.MARKDOWN")),
            Syntax::Markdown
        );
        let job = document.views[0].layout.as_ref().unwrap();
        assert_eq!(job.text, source);
        assert_eq!(
            job.sections
                .iter()
                .map(|section| &source[section.byte_range.clone()])
                .collect::<String>(),
            source
        );
        let palette = SILL_EDITOR_PALETTE;
        for (token, color) in [
            ("# Guide", palette.keyword),
            ("**café**", palette.number),
            ("today", palette.keyword),
            ("Setext heading\n==============", palette.keyword),
            ("> Quote", palette.muted),
            ("1.", palette.accent),
            ("[x]", palette.accent),
            ("[docs][ref]", palette.function),
            ("`**literal**`", palette.string),
            ("[ref]: https://example.com", palette.function),
            ("| --- | --- |", palette.accent),
            ("Sill", palette.text),
            ("~~old~~", palette.muted),
            ("# inside code", palette.string),
            ("# inside comment", palette.comment),
            (r"\*text*", palette.text),
            ("![alt](picture.png)", palette.function),
        ] {
            let start = source.find(token).unwrap();
            assert!(
                job.sections.iter().any(|section| {
                    section.byte_range.start <= start
                        && section.byte_range.end >= start + token.len()
                        && section.format.color == color
                }),
                "incorrect format for {token}"
            );
        }
        Ok(())
    }

    #[test]
    fn dotenv_files_open_with_assignment_highlighting() -> io::Result<()> {
        for name in [".env", ".env.example", "config/.env.prod.local", "app.env"] {
            assert_eq!(Syntax::from_path(Path::new(name)), Syntax::Dotenv, "{name}");
        }
        assert_eq!(Syntax::from_path(Path::new(".envrc")), Syntax::Plain);
        assert_eq!(Syntax::from_path(Path::new("app.env.json")), Syntax::Json);

        let directory = tempfile::tempdir()?;
        let path = directory.path().join(".env.local");
        let source = concat!(
            "# defaults\n",
            "  export APP-NAME = café=dev # public\n",
            "NOTE=\"hé\\\"llo # here\n# still a value\" # end\n",
            "A='literal # value'\n",
            "EMPTY=\n",
            "NEXT=ready",
        );
        fs::write(&path, source)?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        editor_frame(
            &egui::Context::default(),
            &mut editor,
            directory.path(),
            vec![],
        );

        let document = editor.active_document().unwrap();
        assert_eq!(document.syntax, Syntax::Dotenv);
        assert_eq!(document.text, source);
        let job = document.views[0].layout.as_ref().unwrap();
        assert_eq!(
            job.sections
                .iter()
                .map(|section| &source[section.byte_range.clone()])
                .collect::<String>(),
            source
        );
        let palette = &SILL_EDITOR_PALETTE;
        for (token, kind) in [
            ("# defaults", TokenKind::Comment),
            ("export", TokenKind::Keyword),
            ("APP-NAME", TokenKind::Key),
            ("=", TokenKind::Operator),
            ("café=dev", TokenKind::String),
            ("# public", TokenKind::Comment),
            ("\"hé\\\"llo # here\n# still a value\"", TokenKind::String),
            ("# end", TokenKind::Comment),
            ("'literal # value'", TokenKind::String),
            ("NEXT", TokenKind::Key),
            ("ready", TokenKind::String),
        ] {
            assert!(
                job.sections.iter().any(|section| {
                    &source[section.byte_range.clone()] == token
                        && section.format.color == kind.color(palette)
                }),
                "incorrect format for {token}"
            );
        }
        Ok(())
    }

    #[test]
    fn typescript_pairs_follow_code_inside_templates_and_skip_regexes() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("example.ts");
        let source = r#"format(/(foo)\(/, `(café) ${render(getId())} ${`(${next()})`}`);
const ratio = value! / size() / 2;"#;
        fs::write(&path, source)?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        editor_frame(
            &egui::Context::default(),
            &mut editor,
            directory.path(),
            vec![],
        );
        let document = editor.active_document().unwrap();
        let job = document.views[0].layout.as_ref().unwrap();
        let structure = document.structure.as_ref().unwrap();
        let palette = editor.palette;
        let at = |byte| {
            job.sections
                .iter()
                .find(|section| section.byte_range.contains(&byte))
                .unwrap()
                .format
                .color
        };
        for (call, color) in [
            ("format(", palette.warning),
            ("render(", palette.accent),
            ("getId(", palette.success),
            ("next(", palette.accent),
            ("size(", palette.warning),
        ] {
            let open = source.find(call).unwrap() + call.len() - 1;
            let (_, close) = structure.matching_brackets(open).expect(call);
            assert_eq!(at(open), color, "{call}");
            assert_eq!(at(close), color, "{call}");
        }
        for literal in [r"/(foo)\(/", "(café)", "(${", ")`"] {
            let start = source.find(literal).unwrap();
            for (index, _) in literal.match_indices(['(', ')']) {
                assert_eq!(at(start + index), palette.string, "{literal}");
            }
        }
        Ok(())
    }

    #[test]
    fn rainbow_brackets_toggle_recolors_an_open_typescript_file() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("calls.ts");
        let source = "run([{}])";
        fs::write(&path, source)?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let ctx = egui::Context::default();
        let palette = editor.palette;
        for enabled in [true, false, true] {
            editor_frame(&ctx, &mut editor, directory.path(), vec![]);
            let document = editor.active_document().unwrap();
            let job = document.views[0].layout.as_ref().unwrap();
            let structure = document.structure.as_ref().unwrap();
            let colors = [palette.warning, palette.accent, palette.success];
            for (byte, depth) in structure.paired_brackets() {
                let section = job
                    .sections
                    .iter()
                    .find(|s| s.byte_range.contains(&byte))
                    .unwrap();
                let expected = if enabled { colors[depth] } else { palette.text };
                assert_eq!(section.format.color, expected);
            }
            assert_eq!(structure.matching_brackets(3), Some((3, 8)));
            assert_eq!(job.text, source);
            editor.toggle_decoration(Decoration::Rainbow);
        }
        Ok(())
    }

    #[test]
    fn pairs_respect_string_boundaries_and_keep_every_byte() {
        let source = r#"fn café() { call("[x]", [1]); }"#;
        let palette = &SILL_EDITOR_PALETTE;
        let mut job = Syntax::Rust.highlight(source, &FontId::monospace(14.), palette);
        color_pairs(&mut job, &code_structure(Syntax::Rust, source), palette);
        let mut end = 0;
        for section in &job.sections {
            assert_eq!(section.byte_range.start, end);
            end = section.byte_range.end;
        }
        assert_eq!(end, source.len());
        let at = |index| {
            job.sections
                .iter()
                .find(|s| s.byte_range.contains(&index))
                .unwrap()
                .format
                .color
        };
        assert_eq!(at(source.find('[').unwrap()), palette.string);
        assert_eq!(at(source.rfind('[').unwrap()), palette.success);
        assert_eq!(at(source.rfind(']').unwrap()), palette.success);
        assert_eq!(at(source.rfind(')').unwrap()), palette.accent);
    }

    #[test]
    fn selected_source_keeps_its_syntax_colors() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.rs");
        let source = "fn greet() {\n    log(\"héllo\", 42);\n}";
        fs::write(&path, source)?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let context = egui::Context::default();
        theme::apply_style(&context);

        for palette in [
            SILL_EDITOR_PALETTE,
            EditorPalette {
                background: Color32::WHITE,
                selection: Color32::from_rgb(0xD0, 0xDF, 0xFE),
                text: Color32::BLACK,
                keyword: Color32::from_rgb(0x00, 0x33, 0xB3),
                string: Color32::from_rgb(0x06, 0x7D, 0x17),
                ..SILL_EDITOR_PALETTE
            },
        ] {
            editor.set_palette(palette);
            editor_frame(&context, &mut editor, directory.path(), Vec::new());
            editor.command(EditorCommand::SelectAll);
            let frame = editor_frame(&context, &mut editor, directory.path(), Vec::new());
            assert_eq!(editor.active_selection_range(), Some(0..source.len()));
            let galley = frame
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.job.text == source => Some(&text.galley),
                    _ => None,
                })
                .expect("painted source text");
            for (row, colors) in galley.rows.iter().zip([
                &[palette.keyword, palette.function][..],
                &[palette.string, palette.number],
                // The final line consists solely of the outer closing brace.
                &[palette.warning],
            ]) {
                let vertices = &row.visuals.mesh.vertices;
                let glyphs = &vertices[row.visuals.glyph_vertex_range.clone()];
                for color in colors {
                    assert!(glyphs.iter().any(|vertex| vertex.color == *color));
                }
                assert!(
                    vertices
                        .iter()
                        .any(|vertex| vertex.color == palette.selection)
                );
            }
        }
        Ok(())
    }

    #[test]
    fn palette_changes_recolor_existing_split_and_folded_views() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.rs");
        let source = "fn main() {\n    println!(\"hello\");\n}\n";
        fs::write(&path, source)?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        editor.split(Split::Right);
        let context = egui::Context::default();
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        editor.command(EditorCommand::FoldAll);
        editor_frame(&context, &mut editor, directory.path(), Vec::new());
        let keywords_are = |editor: &Editor, color| {
            editor.documents[0].views.iter().all(|view| {
                let job = view.layout.as_ref().unwrap();
                job.sections.iter().any(|section| {
                    &job.text[section.byte_range.clone()] == "fn" && section.format.color == color
                })
            })
        };
        assert!(keywords_are(&editor, SILL_EDITOR_PALETTE.keyword));
        let views = &editor.documents[0].views;
        assert_eq!(views[0].layout.as_ref().unwrap().text, source);
        assert_ne!(views[1].layout.as_ref().unwrap().text, source);

        let palette = EditorPalette {
            keyword: Color32::from_rgb(0xBE, 0x3A, 0x24),
            ..SILL_EDITOR_PALETTE
        };
        let revision = editor.revision;
        editor.set_palette(palette);
        editor_frame(&context, &mut editor, directory.path(), Vec::new());

        assert!(keywords_are(&editor, palette.keyword));
        assert!(!editor.documents[0].views[1].folded.is_empty());
        assert_eq!(editor.active_document().unwrap().text, source);
        assert_eq!(editor.revision, revision);
        assert!(!editor.has_dirty());
        Ok(())
    }
}

#[test]
fn multi_file_undo_preserves_prior_edits_and_rejects_later_edits() -> io::Result<()> {
    let project = tempfile::tempdir()?;
    let root = project.path().canonicalize()?;
    let paths = vec![root.join("a"), root.join("b")];
    for path in &paths {
        fs::write(path, "saved")?;
    }
    let mut editor = Editor::default();
    editor.restore_revision(&root, &paths[0], "draft".into())?;
    editor.stage_changes(&root, paths.clone(), |_, _| Ok("changed".into()))?;
    editor.undo_batch()?;
    assert_eq!(editor.code_source(&paths[0])?, "draft");
    assert_eq!(editor.code_source(&paths[1])?, "saved");
    editor.stage_changes(&root, paths.clone(), |_, _| Ok("changed".into()))?;
    editor.restore_revision(&root, &paths[1], "new edit".into())?;
    assert!(editor.undo_batch().is_err());
    assert_eq!(editor.code_source(&paths[0])?, "changed");
    assert_eq!(editor.code_source(&paths[1])?, "new edit");
    Ok(())
}
