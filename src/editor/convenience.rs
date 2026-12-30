use super::{
    Document, Editor, EditorLocation, Position, SourceCommand, Span, Split, Syntax, TokenKind,
    check_source,
};
use crate::{
    editing::EditorCommand,
    theme::{self, dialog},
};
use eframe::egui::{self, RichText};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

const MAX_RECENTS: usize = 100;
const MAX_TABS: usize = 100;
const MAX_RESTORE_BYTES: usize = 48 * 1024 * 1024;
const MAX_CLIPS: usize = 25;
const MAX_CLIP_BYTES: usize = 64 * 1024;
const MAX_TEMPLATES: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditorAction {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Find,
    Replace,
    FindNext,
    FindPrevious,
    RecentFiles,
    RecentEditedFiles,
    RecentLocations,
    LastEdit,
    NextEdit,
    NextTemplateParameter,
    PreviousTemplateParameter,
    PreviousMethod,
    NextMethod,
    NextTab,
    PreviousTab,
    FocusEditor,
    OtherSplit,
    MoveToSplit,
    SplitAndMove(Split),
    TogglePin,
    KeepPreview,
    CloseUnpinned,
    Reopen,
    CloseAll,
    CloseOthers,
    CloseToLeft,
    CloseToRight,
    CloseUnchanged,
    PasteHistory,
    Templates,
    Surround,
    CompleteStatement,
    SoftWrap,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    SmartTyping,
}

impl EditorAction {
    pub(crate) const CLIPBOARD_ITEMS: &'static [(&'static str, &'static str, Self)] = &[
        ("Undo", "Cmd/Ctrl+Z", Self::Undo),
        ("Redo", "Cmd/Ctrl+Shift+Z", Self::Redo),
        ("Cut", "Cmd/Ctrl+X", Self::Cut),
        ("Copy", "Cmd/Ctrl+C", Self::Copy),
        ("Paste", "Cmd/Ctrl+V", Self::Paste),
    ];

    pub(crate) const ITEMS: &'static [(&'static str, &'static str, Self)] = &[
        ("Find in Current File", "Cmd/Ctrl+F", Self::Find),
        ("Replace in Current File", "Cmd/Ctrl+Alt+F", Self::Replace),
        ("Find Next Match", "F3", Self::FindNext),
        ("Find Previous Match", "Shift+F3", Self::FindPrevious),
        ("Recent Files", "Cmd/Ctrl+E", Self::RecentFiles),
        ("Recent Edited Files", "", Self::RecentEditedFiles),
        (
            "Recent Locations",
            "Cmd/Ctrl+Shift+E",
            Self::RecentLocations,
        ),
        ("Jump to Last Edit", "", Self::LastEdit),
        ("Next Edit Location", "", Self::NextEdit),
        (
            "Next Live Template Parameter",
            "",
            Self::NextTemplateParameter,
        ),
        (
            "Previous Live Template Parameter",
            "",
            Self::PreviousTemplateParameter,
        ),
        ("Previous Method", "", Self::PreviousMethod),
        ("Next Method", "", Self::NextMethod),
        ("Next Editor Tab", "", Self::NextTab),
        ("Previous Editor Tab", "", Self::PreviousTab),
        ("Focus Editor", "", Self::FocusEditor),
        ("Focus Other Split", "", Self::OtherSplit),
        ("Move Tab to Other Split", "", Self::MoveToSplit),
        (
            "Split and Move Tab Right",
            "",
            Self::SplitAndMove(Split::Right),
        ),
        (
            "Split and Move Tab Down",
            "",
            Self::SplitAndMove(Split::Below),
        ),
        ("Toggle Pin Tab", "", Self::TogglePin),
        ("Keep Preview Tab Open", "", Self::KeepPreview),
        ("Close Unpinned Tabs", "", Self::CloseUnpinned),
        ("Reopen Closed Tab", "Cmd/Ctrl+Shift+T", Self::Reopen),
        ("Close All Tabs", "", Self::CloseAll),
        ("Close Other Tabs", "", Self::CloseOthers),
        ("Close Tabs to the Left", "", Self::CloseToLeft),
        ("Close Tabs to the Right", "", Self::CloseToRight),
        ("Close Unchanged Tabs", "", Self::CloseUnchanged),
        ("Paste from History", "Cmd/Ctrl+Shift+V", Self::PasteHistory),
        ("Insert Live Template / Generate", "", Self::Templates),
        ("Surround With", "", Self::Surround),
        ("Complete Statement", "", Self::CompleteStatement),
        ("Toggle Soft Wraps", "", Self::SoftWrap),
        ("Increase Editor Font Size", "", Self::ZoomIn),
        ("Decrease Editor Font Size", "", Self::ZoomOut),
        ("Reset Editor Font Size", "", Self::ResetZoom),
        ("Toggle Smart Typing", "", Self::SmartTyping),
    ];
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TabTarget {
    pub(crate) path: PathBuf,
    pub(crate) pane: usize,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredTab {
    path: PathBuf,
    selection: Option<Span>,
    scroll: Option<(f32, f32)>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct StoredPane {
    active: Option<PathBuf>,
    tabs: Vec<StoredTab>,
    gutter_width: Option<f32>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct EditorSession {
    split: Option<u8>,
    active_pane: usize,
    panes: [StoredPane; 2],
    pinned: BTreeSet<PathBuf>,
    recents: VecDeque<RecentFile>,
    settings: Settings,
}

pub(crate) struct PreparedEditorSession {
    session: EditorSession,
    documents: BTreeMap<PathBuf, Document>,
    skipped: usize,
}

impl EditorSession {
    pub(crate) fn prepare(mut self, root: &Path) -> PreparedEditorSession {
        let mut skipped = 0;
        let mut documents = BTreeMap::new();
        let mut bytes_remaining = MAX_RESTORE_BYTES;
        self.pinned = self
            .pinned
            .into_iter()
            .take(MAX_TABS)
            .filter_map(|path| stored_path(root, &path))
            .collect();
        self.recents = self
            .recents
            .into_iter()
            .take(MAX_RECENTS)
            .filter_map(|entry| {
                Some(RecentFile {
                    path: stored_path(root, &entry.path)?,
                    edited: entry.edited,
                })
            })
            .collect();
        for pane in &mut self.panes {
            pane.active = pane.active.take().and_then(|path| stored_path(root, &path));
            pane.tabs.truncate(MAX_TABS);
            pane.tabs.retain_mut(|tab| {
                if let Some(path) = stored_path(root, &tab.path) {
                    tab.path = path;
                    true
                } else {
                    skipped += 1;
                    false
                }
            });
        }
        let active = self.active_pane.min(1);
        let paths = [active, 1 - active]
            .into_iter()
            .filter_map(|i| self.panes[i].active.as_ref())
            .chain(
                self.panes
                    .iter()
                    .flat_map(|pane| pane.tabs.iter().map(|tab| &tab.path)),
            );
        let mut examined = BTreeSet::new();
        for path in paths {
            if !examined.insert(path) {
                continue;
            }
            if bytes_remaining == 0 {
                skipped += 1;
                continue;
            }
            match Document::read(path.to_owned()) {
                Ok(document) if document.text.len() <= bytes_remaining => {
                    bytes_remaining -= document.text.len();
                    documents.insert(path.to_owned(), document);
                }
                _ => skipped += 1,
            }
        }
        PreparedEditorSession {
            session: self,
            documents,
            skipped,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Settings {
    pub(super) smart_typing: bool,
    pub(super) clipboard_enabled: bool,
    templates: Vec<UserTemplate>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            smart_typing: true,
            clipboard_enabled: true,
            templates: Vec::new(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct UserTemplate {
    name: String,
    body: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct RecentFile {
    path: PathBuf,
    edited: bool,
}

struct RecentLocation {
    location: EditorLocation,
    snippet: String,
    edited: bool,
}

enum DialogKind {
    Files,
    Locations,
    Clipboard,
    Templates { surround: bool, editing: bool },
}

struct Dialog {
    kind: DialogKind,
    query: String,
    selection: usize,
    focus: bool,
    initial_edited_only: Option<bool>,
    draft_name: String,
    draft_body: String,
    editing_name: Option<String>,
}

#[derive(Default)]
pub(super) struct Convenience {
    pub(super) settings: Settings,
    pub(super) pinned: BTreeSet<PathBuf>,
    pub(super) preview: [Option<PathBuf>; 2],
    closed: VecDeque<(usize, StoredTab)>,
    recent_files: VecDeque<RecentFile>,
    recent_locations: VecDeque<RecentLocation>,
    clips: VecDeque<String>,
    dialog: Option<Dialog>,
    pub(super) nav_path: Option<PathBuf>,
    pub(super) nav_revision: u64,
    highlight_spans: Vec<Span>,
    pub(super) highlights: Vec<Range<usize>>,
    pub(super) breadcrumbs: Vec<(String, Span)>,
}

impl Editor {
    pub(crate) fn convenience_modal_open(&self) -> bool {
        self.convenience.dialog.is_some()
    }

    pub(crate) fn capture_clipboard_output(&mut self, ctx: &egui::Context) {
        if self.convenience.settings.clipboard_enabled {
            ctx.output(|output| {
                for command in &output.commands {
                    if let egui::OutputCommand::CopyText(text) = command
                        && !text.is_empty()
                        && text.len() <= MAX_CLIP_BYTES
                    {
                        self.record_clip(text);
                    }
                }
            });
        }
    }

    pub(crate) fn action_available(&self, action: EditorAction) -> bool {
        match action {
            EditorAction::Undo => self
                .active_document()
                .is_some_and(|doc| doc.history.has_undo(&doc.text)),
            EditorAction::Redo => self
                .active_document()
                .is_some_and(|doc| doc.history.has_redo(&doc.text)),
            EditorAction::Cut | EditorAction::Copy => self.active_document().is_some_and(|doc| {
                let view = &doc.views[self.active_pane];
                view.selection
                    .iter()
                    .chain(&view.extra)
                    .any(|range| !range.is_empty())
            }),
            EditorAction::RecentFiles => !self.convenience.recent_files.is_empty(),
            EditorAction::RecentEditedFiles => self
                .convenience
                .recent_files
                .iter()
                .any(|entry| entry.edited),
            EditorAction::SplitAndMove(_) => !self.is_split() && self.active_index().is_some(),
            EditorAction::FindNext | EditorAction::FindPrevious => {
                self.active_index().is_some() && !self.find.query.is_empty()
            }
            EditorAction::RecentLocations => !self.convenience.recent_locations.is_empty(),
            EditorAction::LastEdit | EditorAction::NextEdit => self
                .recent_edit_location(action == EditorAction::NextEdit)
                .is_some(),
            EditorAction::NextTemplateParameter | EditorAction::PreviousTemplateParameter => {
                self.active_document().is_some_and(|doc| {
                    doc.views[self.active_pane].can_step_template_parameter(
                        action == EditorAction::PreviousTemplateParameter,
                    )
                })
            }
            EditorAction::KeepPreview => self.convenience.preview[self.active_pane]
                .as_deref()
                .is_some_and(|path| Some(path) == self.active_path()),
            EditorAction::Reopen => !self.convenience.closed.is_empty(),
            EditorAction::PasteHistory
            | EditorAction::SoftWrap
            | EditorAction::ZoomIn
            | EditorAction::ZoomOut
            | EditorAction::ResetZoom
            | EditorAction::SmartTyping => true,
            EditorAction::OtherSplit => self.is_split(),
            EditorAction::Surround => self.active_document().is_some_and(|doc| {
                doc.views[self.active_pane]
                    .selection
                    .as_ref()
                    .is_some_and(|range| !range.is_empty())
            }),
            EditorAction::NextTab | EditorAction::PreviousTab => {
                self.panes[self.active_pane].tabs.len() > 1
            }
            _ => self.active_index().is_some(),
        }
    }

    pub(crate) fn perform(&mut self, action: EditorAction, ctx: &egui::Context) -> io::Result<()> {
        match action {
            EditorAction::Undo | EditorAction::Redo => {
                if let Some(index) = self.active_index() {
                    let command = if action == EditorAction::Undo {
                        SourceCommand::Undo
                    } else {
                        SourceCommand::Redo
                    };
                    self.documents[index].menu_commands[self.active_pane] = Some(command);
                    self.focus();
                }
            }
            EditorAction::Cut | EditorAction::Copy | EditorAction::Paste => {
                self.focus();
                let command = match action {
                    EditorAction::Cut => egui::ViewportCommand::RequestCut,
                    EditorAction::Copy => egui::ViewportCommand::RequestCopy,
                    _ => egui::ViewportCommand::RequestPaste,
                };
                ctx.send_viewport_cmd(command);
            }
            EditorAction::Replace if self.find.open => self.expand_find_replace(),
            EditorAction::Find | EditorAction::Replace => {
                if let Some(doc) = self.active_document() {
                    let range = doc.views[self.active_pane]
                        .selection
                        .clone()
                        .filter(|range| !range.is_empty());
                    let original = range
                        .clone()
                        .map(|range| (doc.path.clone(), doc.revision, range));
                    if let Some(seed) = range
                        .and_then(|range| doc.text.get(range))
                        .filter(|value| !value.contains('\n') && value.len() <= 4096)
                    {
                        self.find.query = seed.to_owned();
                    }
                    self.find.original_selection = original;
                    self.find.open = true;
                    self.find.replace = action == EditorAction::Replace;
                    self.find.focus = true;
                    self.find.invalidate();
                    self.focus_active = false;
                }
            }
            EditorAction::RecentFiles | EditorAction::RecentEditedFiles => {
                self.open_convenience_dialog(DialogKind::Files);
                if let Some(dialog) = &mut self.convenience.dialog {
                    dialog.initial_edited_only =
                        (action == EditorAction::RecentEditedFiles).then_some(true);
                }
            }
            EditorAction::FindNext | EditorAction::FindPrevious => {
                self.find_step(action == EditorAction::FindPrevious);
            }
            EditorAction::RecentLocations => self.open_convenience_dialog(DialogKind::Locations),
            EditorAction::PasteHistory => self.open_convenience_dialog(DialogKind::Clipboard),
            EditorAction::Templates | EditorAction::Surround => {
                self.open_convenience_dialog(DialogKind::Templates {
                    surround: action == EditorAction::Surround,
                    editing: false,
                });
            }
            EditorAction::LastEdit | EditorAction::NextEdit => {
                if let Some(location) = self
                    .recent_edit_location(action == EditorAction::NextEdit)
                    .cloned()
                {
                    self.open_location(&location)?;
                }
            }
            EditorAction::NextTemplateParameter | EditorAction::PreviousTemplateParameter => self
                .command(if action == EditorAction::NextTemplateParameter {
                    EditorCommand::NextTemplateParameter
                } else {
                    EditorCommand::PreviousTemplateParameter
                }),
            EditorAction::PreviousMethod | EditorAction::NextMethod => {
                if let Some(position) = self.active_document().and_then(|document| {
                    let view = &document.views[self.active_pane];
                    let caret = view.selection.as_ref().map_or(0, |range| {
                        if view.selection_backwards {
                            range.start
                        } else {
                            range.end
                        }
                    });
                    crate::search::adjacent_method(
                        &document.path,
                        &document.text,
                        caret,
                        action == EditorAction::PreviousMethod,
                    )
                    .map(|target| Position::at(&document.text, target))
                }) {
                    self.jump_to_line(position);
                }
            }
            EditorAction::Reopen => self.reopen_tab()?,
            EditorAction::NextTab | EditorAction::PreviousTab => {
                self.cycle_tab(action == EditorAction::PreviousTab)
            }
            EditorAction::OtherSplit => {
                if self.is_split() {
                    self.active_pane = 1 - self.active_pane;
                    self.focus();
                }
            }
            EditorAction::MoveToSplit => {
                if let Some(index) = self.active_index() {
                    self.move_tab_other(self.active_pane, index);
                }
            }
            EditorAction::SplitAndMove(split) => {
                if !self.is_split()
                    && let Some(index) = self.active_index()
                {
                    self.move_tab_to_split(self.active_pane, index, split);
                }
            }
            EditorAction::TogglePin => {
                if let Some(index) = self.active_index() {
                    self.toggle_pin(self.active_pane, index);
                }
            }
            EditorAction::KeepPreview => {
                if self.action_available(action) {
                    self.convenience.preview[self.active_pane] = None;
                }
            }
            EditorAction::CloseUnpinned => self.queue_close_tabs(self.active_pane, None, false),
            EditorAction::CloseAll => self.close_all_tabs(self.active_pane),
            EditorAction::CloseToLeft | EditorAction::CloseToRight => {
                if let Some(index) = self.active_index() {
                    self.close_tabs_on_side(
                        self.active_pane,
                        index,
                        action == EditorAction::CloseToLeft,
                    );
                }
            }
            EditorAction::CloseOthers | EditorAction::CloseUnchanged => {
                self.queue_close_tabs(
                    self.active_pane,
                    if action == EditorAction::CloseOthers {
                        self.active_index()
                    } else {
                        None
                    },
                    action == EditorAction::CloseUnchanged,
                );
            }
            EditorAction::FocusEditor => self.focus(),
            EditorAction::CompleteStatement => self.complete_statement()?,
            EditorAction::SoftWrap => self.display.soft_wrap ^= true,
            EditorAction::SmartTyping => self.convenience.settings.smart_typing ^= true,
            EditorAction::ZoomIn | EditorAction::ZoomOut | EditorAction::ResetZoom => {
                let font = self.font_size();
                self.set_font_size(match action {
                    EditorAction::ZoomIn => (font + 1.0).min(super::MAX_FONT_SIZE),
                    EditorAction::ZoomOut => (font - 1.0).max(super::MIN_FONT_SIZE),
                    _ => super::DEFAULT_FONT_SIZE,
                });
            }
        }
        ctx.request_repaint();
        Ok(())
    }

    pub(crate) fn recent_files(&self) -> impl Iterator<Item = &Path> {
        self.convenience
            .recent_files
            .iter()
            .map(|entry| entry.path.as_path())
    }

    pub(super) fn record_recent_file(&mut self, path: PathBuf, edited: bool) {
        let recents = &mut self.convenience.recent_files;
        if recents.front().is_some_and(|entry| entry.path == path) {
            if let Some(entry) = recents.front_mut() {
                entry.edited |= edited;
            }
            return;
        }
        let edited = edited
            || recents
                .iter()
                .any(|entry| entry.path == path && entry.edited);
        recents.retain(|entry| entry.path != path);
        recents.push_front(RecentFile { path, edited });
        recents.truncate(MAX_RECENTS);
    }

    pub(super) fn record_recent_location(&mut self, location: EditorLocation, edited: bool) {
        let snippet = self
            .documents
            .iter()
            .find(|doc| doc.path == location.path)
            .and_then(|doc| doc.text.lines().nth(location.position.line as usize))
            .map_or_else(String::new, |line| line.trim().chars().take(240).collect());
        let recents = &mut self.convenience.recent_locations;
        recents.retain(|old| {
            !(old.edited == edited
                && old.location.path == location.path
                && old.location.position.line == location.position.line)
        });
        recents.push_front(RecentLocation {
            location,
            snippet,
            edited,
        });
        recents.truncate(MAX_RECENTS);
    }

    fn recent_edit_location(&self, forward: bool) -> Option<&EditorLocation> {
        let mut locations = self
            .convenience
            .recent_locations
            .iter()
            .filter(|entry| entry.edited)
            .map(|entry| &entry.location);
        let current = self.active_document().and_then(|document| {
            let position = self.jump.map_or(document.selection.end, |span| span.end);
            locations.clone().position(|location| {
                location.path == document.path && location.position == position
            })
        });
        let next = match (current, forward) {
            (Some(current), true) => current.checked_sub(1)?,
            (Some(current), false) => current + 1,
            (None, false) => 0,
            (None, true) => return None,
        };
        locations.nth(next)
    }

    pub(super) fn record_edit(&mut self, index: usize, pane: usize) {
        let doc = &self.documents[index];
        let path = doc.path.clone();
        let position = doc.selection.end;
        for preview in &mut self.convenience.preview {
            if preview.as_ref() == Some(&path) {
                *preview = None;
            }
        }
        self.record_recent_file(path.clone(), true);
        self.record_recent_location(
            EditorLocation {
                path,
                position,
                pane,
            },
            true,
        );
    }

    pub(crate) fn switcher_tabs(&self) -> Vec<TabTarget> {
        let mut targets: Vec<_> = (0..if self.is_split() { 2 } else { 1 })
            .flat_map(|pane| {
                self.panes[pane].tabs.iter().map(move |&index| TabTarget {
                    pane,
                    path: self.documents[index].path.clone(),
                })
            })
            .collect();
        targets.sort_by_key(|target| {
            let active = self.active_path() == Some(target.path.as_path())
                && self.active_pane == target.pane;
            let order = self
                .convenience
                .recent_files
                .iter()
                .position(|entry| entry.path == target.path);
            (!active, order.unwrap_or(usize::MAX))
        });
        targets
    }

    pub(crate) fn activate_tab(&mut self, target: &TabTarget) -> bool {
        let Some(pane) = self.panes.get(target.pane) else {
            return false;
        };
        let Some(index) = pane
            .tabs
            .iter()
            .copied()
            .find(|&index| self.documents[index].path == target.path)
        else {
            return false;
        };
        self.select_tab(target.pane, index);
        true
    }

    pub(crate) fn open_right(&mut self, path: &Path, span: Option<Span>) -> io::Result<()> {
        if self.defer_open(path, super::opening::Intent::Right(span)) {
            return Ok(());
        }
        let index = self.document_index(path)?;
        let path = self.documents[index].path.clone();
        let origin = self.location();
        if self.split.is_none() {
            self.panes[1] = super::Pane::default();
        }
        self.split = Some(Split::Right);
        self.active_pane = 1;
        if self.convenience.preview[1].as_ref() == Some(&path) {
            self.convenience.preview[1] = None;
        }
        self.select(index);
        if let Some(span) = span {
            self.set_jump(origin, span);
        } else {
            self.record_navigation(origin);
        }
        Ok(())
    }

    pub(crate) fn preview(&mut self, path: &Path) -> io::Result<()> {
        if self.defer_open(path, super::opening::Intent::Preview) {
            return Ok(());
        }
        let pane = self.active_pane;
        let index = self.document_index(path)?;
        let path = self.documents[index].path.clone();
        if let Some(index) = self.panes[pane]
            .tabs
            .iter()
            .copied()
            .find(|&index| self.documents[index].path == path)
        {
            self.select_tab(pane, index);
            return Ok(());
        }
        self.open(&path)?;
        if let Some(previous) = self.convenience.preview[pane].replace(path)
            && let Some(index) = self.panes[pane]
                .tabs
                .iter()
                .copied()
                .find(|&index| self.documents[index].path == previous)
            && !self.documents[index].dirty
            && !self.convenience.pinned.contains(&previous)
        {
            if self.panes[1 - pane].tabs.contains(&index) {
                self.panes[pane].remove(index);
            } else {
                self.close(index);
            }
        }
        Ok(())
    }

    pub(crate) fn navigation_annotations(
        &mut self,
        highlights: &[Span],
        breadcrumbs: &[(String, Span)],
    ) {
        let active = self.active_index().map(|index| &self.documents[index]);
        let convenience = &mut self.convenience;
        let (path, revision) = active.map_or((None, 0), |doc| (Some(&doc.path), doc.revision));
        let changed_target =
            (convenience.nav_path.as_ref(), convenience.nav_revision) != (path, revision);
        if changed_target {
            convenience.nav_path = path.cloned();
            convenience.nav_revision = revision;
        }
        let highlights = &highlights[..highlights.len().min(500)];
        if changed_target || convenience.highlight_spans != highlights {
            convenience.highlight_spans = highlights.to_vec();
            convenience.highlights = active.map_or_else(Vec::new, |doc| {
                highlights
                    .iter()
                    .filter_map(|span| span.bytes(&doc.text))
                    .collect()
            });
        }
        let breadcrumbs = &breadcrumbs[..breadcrumbs.len().min(20)];
        if changed_target || convenience.breadcrumbs != breadcrumbs {
            convenience.breadcrumbs = breadcrumbs.to_vec();
        }
    }

    pub(crate) fn apply_structural_selection(&mut self, span: Span) {
        if let Some(index) = self.active_index()
            && let Some(range) = span.bytes(&self.documents[index].text)
        {
            self.documents[index].views[self.active_pane].expand_to(range);
            self.focus();
        }
    }

    pub(crate) fn session(&self, root: &Path) -> EditorSession {
        let panes = std::array::from_fn(|pane| StoredPane {
            gutter_width: self.panes[pane].gutter_width,
            active: self.panes[pane].active.and_then(|index| {
                self.documents[index]
                    .path
                    .strip_prefix(root)
                    .ok()
                    .map(Path::to_owned)
            }),
            tabs: self.panes[pane]
                .tabs
                .iter()
                .take(MAX_TABS)
                .filter_map(|&index| {
                    if self.convenience.preview[pane].as_ref() == Some(&self.documents[index].path)
                    {
                        return None;
                    }
                    let mut tab = StoredTab::new(&self.documents[index], pane);
                    tab.path = tab.path.strip_prefix(root).ok()?.to_owned();
                    Some(tab)
                })
                .collect(),
        });
        let recents = self
            .convenience
            .recent_files
            .iter()
            .filter_map(|entry| {
                Some(RecentFile {
                    path: entry.path.strip_prefix(root).ok()?.to_owned(),
                    edited: entry.edited,
                })
            })
            .collect();
        EditorSession {
            split: self
                .split
                .map(|split| if split == Split::Right { 1 } else { 2 }),
            active_pane: self.active_pane,
            panes,
            pinned: self
                .convenience
                .pinned
                .iter()
                .filter_map(|path| path.strip_prefix(root).ok().map(Path::to_owned))
                .collect(),
            recents,
            settings: Settings {
                smart_typing: self.convenience.settings.smart_typing,
                clipboard_enabled: self.convenience.settings.clipboard_enabled,
                templates: self.convenience.settings.templates.clone(),
            },
        }
    }

    pub(crate) fn restore_session(&mut self, prepared: PreparedEditorSession) {
        let PreparedEditorSession {
            session,
            mut documents,
            skipped,
        } = prepared;
        self.split = match session.split {
            Some(1) => Some(Split::Right),
            Some(2) => Some(Split::Below),
            _ => None,
        };
        let mut settings = session.settings;
        settings.templates.retain(|template| {
            !template.name.is_empty() && template.name.len() <= 128 && template.body.len() <= 4096
        });
        settings.templates.truncate(MAX_TEMPLATES);
        self.convenience.settings = settings;
        self.convenience.pinned = session.pinned;
        for (pane, saved) in session
            .panes
            .into_iter()
            .enumerate()
            .take(if self.is_split() { 2 } else { 1 })
        {
            self.active_pane = pane;
            self.panes[pane].gutter_width = saved
                .gutter_width
                .filter(|width| width.is_finite() && *width > 0.0);
            for tab in saved.tabs {
                let index = if let Some(index) =
                    self.documents.iter().position(|doc| doc.path == tab.path)
                {
                    index
                } else if let Some(document) = documents.remove(&tab.path) {
                    self.add_document(document)
                } else {
                    continue;
                };
                self.select(index);
                self.restore_tab_view(index, pane, &tab);
            }
            if let Some(index) = self.panes[pane]
                .tabs
                .iter()
                .copied()
                .find(|&index| Some(&self.documents[index].path) == saved.active.as_ref())
            {
                self.panes[pane].active = Some(index);
            }
        }
        let discovered = std::mem::take(&mut self.convenience.recent_files);
        self.convenience.recent_files = session.recents;
        for entry in discovered.into_iter().rev() {
            if !self
                .convenience
                .recent_files
                .iter()
                .any(|existing| existing.path == entry.path)
            {
                self.convenience.recent_files.push_back(entry);
            }
        }
        self.convenience.recent_files.truncate(MAX_RECENTS);
        self.active_pane = session.active_pane.min(usize::from(self.is_split()));
        if self.active_index().is_none() {
            self.active_pane = 0;
        }
        if skipped > 0 {
            self.error = Some(format!(
                "Couldn’t restore {skipped} previously open file(s)."
            ));
        }
        self.focus();
    }

    pub(crate) fn has_dirty_under(&self, path: &Path) -> bool {
        self.documents
            .iter()
            .any(|doc| doc.dirty && doc.path.starts_with(path))
    }

    pub(crate) fn relocate_paths(&mut self, from: &Path, to: &Path) {
        let relocated = |path: &Path| {
            let suffix = path.strip_prefix(from).ok()?;
            // Joining an empty suffix adds a directory separator to a file name.
            Some(if suffix.as_os_str().is_empty() {
                to.to_owned()
            } else {
                to.join(suffix)
            })
        };
        let moves: BTreeMap<_, _> = self
            .documents
            .iter()
            .filter_map(|doc| Some((doc.path.clone(), relocated(&doc.path)?)))
            .collect();
        self.reconcile_resources(&moves, &[]);
        let remap = |path: &mut PathBuf| {
            if let Some(new_path) = relocated(path) {
                *path = new_path;
            }
        };
        for location in self
            .navigation_back
            .iter_mut()
            .chain(&mut self.navigation_forward)
        {
            remap(&mut location.path);
        }
        for entry in &mut self.convenience.recent_locations {
            remap(&mut entry.location.path);
        }
        for entry in &mut self.convenience.recent_files {
            remap(&mut entry.path);
        }
        for (_, tab) in &mut self.convenience.closed {
            remap(&mut tab.path);
        }
        for path in self.convenience.preview.iter_mut().flatten() {
            remap(path);
        }
        self.convenience.pinned = std::mem::take(&mut self.convenience.pinned)
            .into_iter()
            .map(|mut path| {
                remap(&mut path);
                path
            })
            .collect();
    }

    pub(crate) fn remove_clean_paths(&mut self, path: &Path) {
        let removed: Vec<_> = self
            .documents
            .iter()
            .filter(|doc| !doc.dirty && doc.path.starts_with(path))
            .map(|doc| doc.path.clone())
            .collect();
        self.reconcile_resources(&BTreeMap::new(), &removed);
        self.convenience
            .recent_files
            .retain(|entry| !entry.path.starts_with(path));
        self.convenience
            .recent_locations
            .retain(|entry| !entry.location.path.starts_with(path));
        self.convenience
            .closed
            .retain(|(_, entry)| !entry.path.starts_with(path));
        self.convenience
            .pinned
            .retain(|entry| !entry.starts_with(path));
    }

    pub(super) fn remember_closed(&mut self, pane: usize, index: usize) {
        self.convenience
            .closed
            .push_front((pane, StoredTab::new(&self.documents[index], pane)));
        self.convenience.closed.truncate(MAX_TABS);
    }

    pub(super) fn reopen_tab(&mut self) -> io::Result<()> {
        if let Some((pane, tab)) = self.convenience.closed.front().cloned() {
            if self.defer_open(&tab.path, super::opening::Intent::Reopen) {
                return Ok(());
            }
            self.restore_tab(pane.min(usize::from(self.is_split())), &tab)?;
            self.convenience.closed.pop_front();
        }
        Ok(())
    }

    fn restore_tab(&mut self, pane: usize, tab: &StoredTab) -> io::Result<()> {
        let previous = self.active_pane;
        self.active_pane = pane;
        if let Err(error) = self.open_file(&tab.path) {
            self.active_pane = previous;
            return Err(error);
        }
        if let Some(index) = self.active_index() {
            self.restore_tab_view(index, pane, tab);
        }
        Ok(())
    }

    fn restore_tab_view(&mut self, index: usize, pane: usize, tab: &StoredTab) {
        let doc = &mut self.documents[index];
        let selection = tab
            .selection
            .map(|span| Span {
                start: span.start.clamped(&doc.text),
                end: span.end.clamped(&doc.text),
            })
            .and_then(|span| span.bytes(&doc.text));
        doc.views[pane].set_selection(selection);
        doc.views[pane].scroll = tab
            .scroll
            .filter(|(x, y)| x.is_finite() && y.is_finite() && *x >= 0.0 && *y >= 0.0)
            .map(|(x, y)| egui::vec2(x, y));
        doc.views[pane].restore_scroll = true;
    }

    pub(super) fn cycle_tab(&mut self, reverse: bool) {
        let pane = &self.panes[self.active_pane];
        if pane.tabs.is_empty() {
            return;
        }
        let next = pane
            .active
            .and_then(|index| pane.tabs.iter().position(|tab| *tab == index))
            .map_or(0, |at| {
                (at + if reverse { pane.tabs.len() - 1 } else { 1 }) % pane.tabs.len()
            });
        self.select_tab(self.active_pane, pane.tabs[next]);
    }

    pub(super) fn toggle_pin(&mut self, pane: usize, index: usize) {
        let path = self.documents[index].path.clone();
        if self.convenience.preview[pane].as_ref() == Some(&path) {
            self.convenience.preview[pane] = None;
        }
        if !self.convenience.pinned.remove(&path) {
            self.convenience.pinned.insert(path);
        }
        self.panes[pane].tabs.sort_by_key(|&index| {
            !self
                .convenience
                .pinned
                .contains(&self.documents[index].path)
        });
    }

    pub(super) fn move_tab_other(&mut self, pane: usize, index: usize) {
        self.move_tab_to_split(pane, index, Split::Right);
    }

    fn move_tab_to_split(&mut self, pane: usize, index: usize, split: Split) {
        if self.convenience.preview[pane].as_ref() == Some(&self.documents[index].path) {
            self.convenience.preview[pane] = None;
        }
        if !self.is_split() {
            self.select_tab(pane, index);
            self.split(split);
        } else {
            let selection = self.documents[index].views[pane].selection.clone();
            self.documents[index].views[1 - pane].set_selection(selection);
            self.select_tab(1 - pane, index);
        }
        self.panes[pane].remove(index);
    }

    pub(super) fn reorder_tab(&mut self, pane: usize, index: usize, left: bool) {
        let tabs = &mut self.panes[pane].tabs;
        if let Some(at) = tabs.iter().position(|item| *item == index) {
            let target = if left {
                at.checked_sub(1)
            } else {
                at.checked_add(1).filter(|at| *at < tabs.len())
            };
            if let Some(target) = target {
                tabs.swap(at, target);
            }
        }
    }

    pub(super) fn queue_close_tabs(&mut self, pane: usize, keep: Option<usize>, clean_only: bool) {
        self.queue_close_tabs_where(pane, false, |_, index, document| {
            Some(index) != keep && (!document.dirty || !clean_only)
        });
    }

    pub(super) fn close_all_tabs(&mut self, pane: usize) {
        self.queue_close_tabs_where(pane, true, |_, _, _| true);
    }

    pub(super) fn close_tabs_on_side(&mut self, pane: usize, index: usize, left: bool) {
        if let Some(position) = self.panes[pane].tabs.iter().position(|&i| i == index) {
            self.queue_close_tabs_where(pane, false, |tab, _, _| {
                if left { tab < position } else { tab > position }
            });
        }
    }

    pub(super) fn queue_close_tabs_where(
        &mut self,
        pane: usize,
        include_pinned: bool,
        select: impl Fn(usize, usize, &Document) -> bool,
    ) {
        self.close_queue = self.panes[pane]
            .tabs
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(position, index)| {
                let document = &self.documents[index];
                ((include_pinned || !self.convenience.pinned.contains(&document.path))
                    && select(position, index, document))
                .then(|| (pane, document.path.clone()))
            })
            .collect();
        self.close_queued_tabs();
    }

    pub(super) fn close_queued_tabs(&mut self) {
        while self.pending_close.is_none()
            && let Some((pane, path)) = self.close_queue.pop_front()
        {
            if let Some(index) = self.panes[pane]
                .tabs
                .iter()
                .copied()
                .find(|&index| self.documents[index].path == path)
            {
                self.close_tab(pane, index);
            }
        }
    }

    pub(super) fn open_location(&mut self, location: &EditorLocation) -> io::Result<()> {
        if self.defer_open(
            &location.path,
            super::opening::Intent::Location(location.clone()),
        ) {
            return Ok(());
        }
        let previous = self.active_pane;
        let origin = self.location();
        self.active_pane = location.pane.min(usize::from(self.is_split()));
        if let Err(error) = self.open_file(&location.path) {
            self.active_pane = previous;
            return Err(error);
        }
        if let Some(doc) = self.active_document() {
            let position = location.position.clamped(&doc.text);
            self.set_jump(
                origin,
                Span {
                    start: position,
                    end: position,
                },
            );
        }
        Ok(())
    }

    pub(super) fn replace_active_text(&mut self, text: String) {
        if let Some(index) = self.active_index() {
            self.documents[index].replace_text(text);
            self.revision += 1;
            self.documents[index].revision = self.revision;
            self.record_edit(index, self.active_pane);
        }
    }

    fn insert_with_stops(&mut self, text: &str, stops: Vec<Range<usize>>) -> io::Result<()> {
        let Some(index) = self.active_index() else {
            return Ok(());
        };
        let doc = &self.documents[index];
        let range = doc.views[self.active_pane]
            .selection
            .clone()
            .unwrap_or_default();
        let end = range.start + text.len();
        let stops = stops
            .into_iter()
            .map(|stop| range.start + stop.start..range.start + stop.end)
            .collect();
        let mut output = doc.text.clone();
        output.replace_range(range, text);
        check_source(output.as_bytes())?;
        self.replace_active_text(output);
        self.documents[index].views[self.active_pane].select_template(stops, end);
        self.focus();
        Ok(())
    }

    fn complete_statement(&mut self) -> io::Result<()> {
        let Some(doc) = self.active_document() else {
            return Ok(());
        };
        if !matches!(
            doc.syntax,
            Syntax::Rust | Syntax::JavaScript | Syntax::TypeScript
        ) {
            return Err(io::Error::other(
                "Complete Statement is available for Rust, JavaScript, and TypeScript.",
            ));
        }
        let selection = doc.views[self.active_pane]
            .selection
            .clone()
            .unwrap_or_default();
        let end = doc.text[selection.end..]
            .find('\n')
            .map_or(doc.text.len(), |at| selection.end + at);
        let line = doc.text[..end].rsplit('\n').next().unwrap_or_default();
        let mut stop = 0;
        while stop < line.len() {
            let (length, kind) = doc.syntax.token(&line[stop..]);
            if kind == TokenKind::Comment {
                break;
            }
            stop += length;
        }
        let trimmed = line[..stop].trim_end();
        if trimmed.is_empty() || trimmed.ends_with([';', '{', '}', ',', ':', '\\']) {
            return Ok(());
        }
        let at = end - (line.len() - trimmed.len());
        let mut output = doc.text.clone();
        output.insert(at, ';');
        check_source(output.as_bytes())?;
        self.replace_active_text(output);
        if let Some(index) = self.active_index() {
            self.documents[index].views[self.active_pane].set_selection(Some(at + 1..at + 1));
        }
        self.focus();
        Ok(())
    }

    pub(crate) fn open_recent_files_filtered(&mut self, edited_only: bool) {
        self.open_convenience_dialog(DialogKind::Files);
        if let Some(dialog) = &mut self.convenience.dialog {
            dialog.initial_edited_only = Some(edited_only);
        }
    }

    fn open_convenience_dialog(&mut self, kind: DialogKind) {
        self.convenience.dialog = Some(Dialog {
            kind,
            query: String::new(),
            selection: 0,
            focus: true,
            initial_edited_only: None,
            draft_name: String::new(),
            draft_body: String::new(),
            editing_name: None,
        });
    }

    pub(crate) fn draft_selected_template(&mut self) -> bool {
        let body = self.active_document().and_then(|doc| {
            let text = &doc.text[doc.selection.bytes(&doc.text)?];
            (!text.is_empty() && text.len() <= 4096 && text.chars().count() <= 2048)
                .then(|| text.to_owned())
        });
        if let Some(body) = body {
            self.open_convenience_dialog(DialogKind::Templates {
                surround: false,
                editing: true,
            });
            if let Some(dialog) = &mut self.convenience.dialog {
                dialog.draft_body = body;
            }
            true
        } else {
            false
        }
    }

    pub(super) fn convenience_ui(&mut self, ctx: &egui::Context, root: &Path) {
        let Some(mut dialog) = self.convenience.dialog.take() else {
            return;
        };
        let mut accept = None;
        let mut cancel = false;
        let mut save_template = false;
        let mut delete_template = None;
        let response = dialog::show(ctx, egui::Id::new("editor-convenience"), 620.0, |ui| {
            let (title, edited_filter) = match dialog.kind {
                DialogKind::Files => ("Recent Files", true),
                DialogKind::Locations => ("Recent Locations", true),
                DialogKind::Clipboard => ("Paste from History", false),
                DialogKind::Templates { surround: true, .. } => ("Surround With", false),
                DialogKind::Templates { .. } => ("Live Templates", false),
            };
            cancel = dialog::header(ui, title);
            if matches!(dialog.kind, DialogKind::Clipboard) {
                ui.horizontal(|ui| {
                    ui.checkbox(
                        &mut self.convenience.settings.clipboard_enabled,
                        "Keep clipboard history",
                    );
                    if ui.button("Clear History").clicked()
                        || !self.convenience.settings.clipboard_enabled
                    {
                        self.convenience.clips.clear();
                    }
                });
            }
            if let DialogKind::Templates { editing, .. } = &mut dialog.kind {
                if *editing {
                    ui.label(
                        "Use ${1:placeholder} for a tab stop and ${SELECTION} for selected text.",
                    );
                    ui.add(
                        theme::text_field(&mut dialog.draft_name)
                            .desired_width(f32::INFINITY)
                            .hint_text("Name")
                            .char_limit(64),
                    );
                    ui.add(
                        theme::text_area(&mut dialog.draft_body)
                            .desired_width(f32::INFINITY)
                            .code_editor()
                            .desired_rows(5)
                            .char_limit(2048),
                    );
                    let name = dialog.draft_name.trim();
                    let size_valid = name.len() <= 128 && dialog.draft_body.len() <= 4096;
                    if !size_valid {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            "Use up to 128 bytes for the name and 4 KiB for the template.",
                        );
                    }
                    dialog::footer(ui, |ui| {
                        let enabled =
                            size_valid && !name.is_empty() && !dialog.draft_body.is_empty();
                        save_template =
                            theme::primary_action(ui, enabled, "Save Template").clicked();
                        if ui.add(theme::action_button("Back")).clicked() {
                            *editing = false;
                            dialog.focus = true;
                        }
                    });
                    return;
                }
                if ui.button("New Template").clicked() {
                    *editing = true;
                    dialog.draft_name.clear();
                    dialog.draft_body.clear();
                    dialog.editing_name = None;
                }
            }
            let id = ui.make_persistent_id("query");
            if std::mem::take(&mut dialog.focus) {
                ui.memory_mut(|mem| mem.request_focus(id));
            }
            let (shift, enter) = if ui.memory(|mem| mem.has_focus(id)) {
                ui.input_mut(|input| {
                    let up = input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) as isize;
                    let down =
                        input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) as isize;
                    (
                        down - up,
                        input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                    )
                })
            } else {
                (0, false)
            };
            if ui
                .add(
                    theme::text_field(&mut dialog.query)
                        .desired_width(f32::INFINITY)
                        .id(id)
                        .hint_text("Filter")
                        .char_limit(128),
                )
                .changed()
            {
                dialog.selection = 0;
            }
            let mut edited_only = false;
            if edited_filter {
                let id = ui.make_persistent_id("edited-only");
                edited_only = ui.data_mut(|data| {
                    if let Some(edited_only) = dialog.initial_edited_only.take() {
                        data.insert_temp(id, edited_only);
                    }
                    data.get_temp::<bool>(id).unwrap_or_default()
                });
                if ui.checkbox(&mut edited_only, "Edited only").changed() {
                    ui.data_mut(|data| data.insert_temp(id, edited_only));
                    dialog.selection = 0;
                }
            }
            let query = dialog.query.trim().to_lowercase();
            let rows = self.dialog_rows(root, &dialog.kind, edited_only);
            let rows: Vec<_> = rows
                .into_iter()
                .filter(|row| row.label.to_lowercase().contains(&query))
                .collect();
            dialog.selection = dialog
                .selection
                .saturating_add_signed(shift)
                .min(rows.len().saturating_sub(1));
            egui::ScrollArea::vertical()
                .max_height(dialog::remaining_height(ui, 110.0).clamp(70.0, 280.0))
                .show(ui, |ui| {
                    if rows.is_empty() {
                        ui.label("No matches");
                    }
                    for (index, row) in rows.iter().enumerate() {
                        let enabled =
                            !matches!(row.value, Choice::Paste(_)) || self.active_index().is_some();
                        let item = ui.add_enabled(
                            enabled,
                            egui::Button::selectable(
                                index == dialog.selection,
                                RichText::new(&row.label),
                            ),
                        );
                        if shift != 0 && index == dialog.selection {
                            item.scroll_to_me(None);
                        }
                        if enabled && (item.clicked() || enter && index == dialog.selection) {
                            accept = Some(row.value.clone());
                        }
                        if let Choice::Template(name) = &row.value
                            && let Some(template) = self
                                .convenience
                                .settings
                                .templates
                                .iter()
                                .find(|template| &template.name == name)
                            && theme::context_menu(&item)
                                .show(|ui| {
                                    if ui.button("Edit Template").clicked() {
                                        dialog.draft_name = template.name.clone();
                                        dialog.draft_body = template.body.clone();
                                        dialog.editing_name = Some(template.name.clone());
                                        if let DialogKind::Templates { editing, .. } =
                                            &mut dialog.kind
                                        {
                                            *editing = true;
                                        }
                                        ui.close();
                                    }
                                    if ui.button("Delete Template").clicked() {
                                        delete_template = Some(template.name.clone());
                                        ui.close();
                                    }
                                })
                                .is_some()
                        {
                            dialog.focus = false;
                        }
                    }
                });
            if let Some(row) = rows.get(dialog.selection)
                && let Choice::Paste(index) = row.value
                && let Some(text) = self.convenience.clips.get(index)
            {
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("clipboard-preview")
                    .max_height(dialog::remaining_height(ui, 0.0).clamp(50.0, 110.0))
                    .show(ui, |ui| {
                        ui.monospace(text.chars().take(900).collect::<String>())
                    });
                if ui
                    .add_enabled(
                        self.active_index().is_some(),
                        egui::Button::new("Paste as Plain Text"),
                    )
                    .clicked()
                {
                    accept = Some(Choice::Paste(index));
                }
            }
        });
        if let Some(name) = delete_template {
            self.convenience
                .settings
                .templates
                .retain(|template| template.name != name);
        }
        if save_template {
            let name = dialog.draft_name.trim().to_owned();
            let body = dialog.draft_body.clone();
            if name.len() <= 128 && body.len() <= 4096 {
                self.convenience.settings.templates.retain(|template| {
                    template.name != name && Some(&template.name) != dialog.editing_name.as_ref()
                });
                self.convenience
                    .settings
                    .templates
                    .insert(0, UserTemplate { name, body });
                self.convenience.settings.templates.truncate(MAX_TEMPLATES);
                if let DialogKind::Templates { editing, .. } = &mut dialog.kind {
                    *editing = false;
                }
                dialog.focus = true;
            }
        }
        if let Some(choice) = accept {
            let result = match choice {
                Choice::Open(path) => self.open(&path),
                Choice::Location(location) => self.open_location(&location),
                Choice::Paste(index) => {
                    let text = self
                        .convenience
                        .clips
                        .get(index)
                        .cloned()
                        .unwrap_or_default();
                    self.insert_with_stops(&text, Vec::new())
                }
                Choice::Template(name) => self.insert_template(&name),
            };
            if let Err(error) = result {
                self.error = Some(error.to_string());
            }
            self.focus();
            ctx.request_repaint();
        } else if cancel || response.should_close() {
            self.focus();
            ctx.request_repaint();
        } else {
            self.convenience.dialog = Some(dialog);
        }
    }

    fn dialog_rows(&self, root: &Path, kind: &DialogKind, edited_only: bool) -> Vec<Row> {
        let label_path = |path: &Path| {
            path.strip_prefix(root)
                .unwrap_or(path)
                .display()
                .to_string()
        };
        match kind {
            DialogKind::Files => self
                .convenience
                .recent_files
                .iter()
                .filter(|entry| !edited_only || entry.edited)
                .map(|entry| Row {
                    label: label_path(&entry.path),
                    value: Choice::Open(entry.path.clone()),
                })
                .collect(),
            DialogKind::Locations => self
                .convenience
                .recent_locations
                .iter()
                .filter(|entry| !edited_only || entry.edited)
                .map(|entry| Row {
                    label: format!(
                        "{}:{}   {}",
                        label_path(&entry.location.path),
                        entry.location.position.line + 1,
                        entry.snippet
                    ),
                    value: Choice::Location(entry.location.clone()),
                })
                .collect(),
            DialogKind::Clipboard => self
                .convenience
                .clips
                .iter()
                .enumerate()
                .map(|(index, clip)| Row {
                    label: clip
                        .lines()
                        .find(|line| !line.trim().is_empty())
                        .unwrap_or_default()
                        .chars()
                        .take(100)
                        .collect(),
                    value: Choice::Paste(index),
                })
                .collect(),
            DialogKind::Templates { surround, .. } => {
                let syntax = self
                    .active_document()
                    .map_or(Syntax::Plain, |doc| doc.syntax);
                let mut rows: Vec<_> = self
                    .convenience
                    .settings
                    .templates
                    .iter()
                    .filter(|template| !*surround || template.body.contains("${SELECTION}"))
                    .map(|template| Row {
                        label: template.name.clone(),
                        value: Choice::Template(template.name.clone()),
                    })
                    .collect();
                for (name, body) in builtins(syntax) {
                    if (!*surround || body.contains("${SELECTION}"))
                        && !rows.iter().any(|row| row.label == *name)
                    {
                        rows.push(Row {
                            label: (*name).into(),
                            value: Choice::Template((*name).into()),
                        });
                    }
                }
                rows
            }
        }
    }

    fn insert_template(&mut self, name: &str) -> io::Result<()> {
        let Some(doc) = self.active_document() else {
            return Ok(());
        };
        let Some(body) = self
            .convenience
            .settings
            .templates
            .iter()
            .find(|template| template.name == name)
            .map(|template| template.body.as_str())
            .or_else(|| {
                builtins(doc.syntax)
                    .iter()
                    .find(|(label, _)| *label == name)
                    .map(|(_, body)| *body)
            })
        else {
            return Ok(());
        };
        let range = doc.views[self.active_pane]
            .selection
            .clone()
            .unwrap_or_default();
        let selection = &doc.text[range.clone()];
        let prefix = doc.text[..range.start]
            .rsplit('\n')
            .next()
            .unwrap_or_default();
        let mut indent = prefix.len() - prefix.trim_start_matches([' ', '\t']).len();
        let prepend = prefix.is_empty() && !selection.is_empty();
        let indent = if prepend {
            indent = selection.len() - selection.trim_start_matches([' ', '\t']).len();
            &selection[..indent]
        } else {
            &prefix[..indent]
        };
        let selection: String =
            selection
                .split('\n')
                .enumerate()
                .fold(String::new(), |mut output, (index, line)| {
                    if index != 0 {
                        output.push('\n');
                    }
                    output.push_str(if index == 0 && !prepend {
                        line
                    } else {
                        line.strip_prefix(indent).unwrap_or(line)
                    });
                    output
                });
        let (text, stops) = expand_template(body, &selection);
        let (text, stops) = indent_template(text, stops, indent, prepend);
        self.insert_with_stops(&text, stops)
    }

    fn record_clip(&mut self, text: &str) {
        let clips = &mut self.convenience.clips;
        clips.retain(|clip| clip != text);
        clips.push_front(text.to_owned());
        clips.truncate(MAX_CLIPS);
    }
}

struct Row {
    label: String,
    value: Choice,
}

#[derive(Clone)]
enum Choice {
    Open(PathBuf),
    Location(EditorLocation),
    Paste(usize),
    Template(String),
}

impl StoredTab {
    fn new(doc: &Document, pane: usize) -> Self {
        let view = &doc.views[pane];
        Self {
            path: doc.path.clone(),
            selection: view.selection.as_ref().map(|range| Span {
                start: Position::at(&doc.text, range.start),
                end: Position::at(&doc.text, range.end),
            }),
            scroll: view.scroll.map(|offset| (offset.x, offset.y)),
        }
    }
}

fn stored_path(root: &Path, path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let path = root.join(path).canonicalize().ok()?;
    path.starts_with(root).then_some(path)
}

fn builtins(syntax: Syntax) -> &'static [(&'static str, &'static str)] {
    match syntax {
        Syntax::Python => &[
            ("Function", "def ${1:name}(${2:args}):\n    ${3:pass}"),
            (
                "Try / Except",
                "try:\n    ${SELECTION}\nexcept ${1:Exception}:\n    ${2:raise}",
            ),
            ("Test Function", "def test_${1:case}():\n    ${2:pass}"),
        ],
        Syntax::Rust => &[
            ("Function", "fn ${1:name}(${2:args}) {\n    ${3:todo!()}\n}"),
            ("If Block", "if ${1:condition} {\n    ${SELECTION}\n}"),
            (
                "Test Function",
                "#[test]\nfn ${1:test_case}() {\n    ${2:todo!()}\n}",
            ),
        ],
        Syntax::JavaScript | Syntax::TypeScript | Syntax::Vue => &[
            (
                "Function",
                "function ${1:name}(${2:args}) {\n  ${3:// ...}\n}",
            ),
            ("If Block", "if (${1:condition}) {\n  ${SELECTION}\n}"),
            (
                "Try / Catch",
                "try {\n  ${SELECTION}\n} catch (${1:error}) {\n  ${2:throw error;}\n}",
            ),
        ],
        _ => &[("Parentheses", "(${SELECTION})")],
    }
}

fn expand_template(body: &str, selection: &str) -> (String, Vec<Range<usize>>) {
    let mut output = String::new();
    let mut stops = Vec::new();
    let mut remaining = body;
    while let Some((prefix, rest)) = remaining.split_once("${") {
        output.push_str(prefix);
        let Some((token, tail)) = rest.split_once('}') else {
            output.push_str("${");
            output.push_str(rest);
            return (output, Vec::new());
        };
        remaining = tail;
        if token == "SELECTION" {
            let line = output.rsplit('\n').next().unwrap_or_default();
            if line.bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
                let indent = line.to_owned();
                for (index, selected) in selection.split('\n').enumerate() {
                    if index != 0 {
                        output.push('\n');
                        output.push_str(&indent);
                    }
                    output.push_str(selected);
                }
            } else {
                output.push_str(selection);
            }
        } else if let Some((number, value)) = token.split_once(':')
            && let Ok(number) = number.parse::<u16>()
        {
            let start = output.len();
            output.push_str(value);
            stops.push((number, start..output.len()));
        } else {
            output.push_str("${");
            output.push_str(token);
            output.push('}');
        }
    }
    output.push_str(remaining);
    stops.sort_unstable_by_key(|(index, range)| (*index, range.start));
    (output, stops.into_iter().map(|(_, range)| range).collect())
}

fn indent_template(
    text: String,
    mut stops: Vec<Range<usize>>,
    indent: &str,
    prepend: bool,
) -> (String, Vec<Range<usize>>) {
    if indent.is_empty() {
        return (text, stops);
    }
    let lines: Vec<_> = text
        .match_indices('\n')
        .map(|(index, _)| index + 1)
        .collect();
    let offset =
        |at| at + indent.len() * (usize::from(prepend) + lines.partition_point(|&line| line <= at));
    for stop in &mut stops {
        *stop = offset(stop.start)..offset(stop.end);
    }
    let mut output = String::new();
    if prepend {
        output.push_str(indent);
    }
    let mut previous = 0;
    for line in lines {
        output.push_str(&text[previous..line]);
        output.push_str(indent);
        previous = line;
    }
    output.push_str(&text[previous..]);
    (output, stops)
}

#[test]
fn save_after_file_and_parent_rename_uses_the_new_path() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let parent = root.join("folder");
    std::fs::create_dir(&parent)?;
    let source = parent.join("old.txt");
    std::fs::write(&source, "before")?;
    let mut editor = Editor::default();
    editor.open_now(&source)?;
    let renamed = parent.join("new.txt");
    std::fs::rename(&source, &renamed)?;
    editor.relocate_paths(&source, &renamed);
    assert_eq!(
        editor.active_path().unwrap().as_os_str(),
        renamed.as_os_str()
    );
    editor.restore_revision(&root, &renamed, "after".into())?;
    assert!(editor.has_dirty_under(&parent));
    editor.save_active()?;
    let moved = root.join("moved");
    std::fs::rename(&parent, &moved)?;
    editor.relocate_paths(&parent, &moved);
    assert_eq!(editor.active_path().unwrap(), moved.join("new.txt"));
    assert_eq!(std::fs::read_to_string(moved.join("new.txt"))?, "after");
    Ok(())
}
