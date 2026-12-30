use super::{Action, Intelligence, Location, Panel, RequestKind, Target};
use crate::theme::{self, dialog};
use crate::{
    editor::{Document, Editor, read_source_text},
    lsp::{Position, Span, file_path, file_uri},
};
use eframe::egui;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const OUTLINE_DELAY: Duration = Duration::from_millis(220);
const MAX_LOCATIONS: usize = 2_000;

pub(super) fn prefer_nuxt_composable_sources(origin: &Path, locations: &mut Vec<Location>) {
    if locations.len() < 2 {
        return;
    }
    let has_vue_composable = origin.extension().is_some_and(|ext| ext == "vue")
        && locations.iter().any(|location| {
            location
                .path
                .components()
                .any(|part| part.as_os_str() == "composables")
                && !location.path.to_string_lossy().ends_with(".d.ts")
        });
    let indirect = |location: &Location| {
        let path = &location.path;
        path.ends_with(".nuxt/types/imports.d.ts")
            || path.ends_with(".nuxt/imports.d.ts")
            // Nuxt's template declarations wrap composables in Vue's UnwrapRef.
            || (has_vue_composable && path.ends_with("@vue/reactivity/dist/reactivity.d.ts"))
    };
    if locations.iter().any(|location| !indirect(location)) {
        locations.retain(|location| !indirect(location));
    }
}

type WorkspaceSymbols = (String, Vec<(PathBuf, String, Span)>);
type PinnedUsages = (bool, Vec<(PathBuf, Span)>);

#[derive(Default)]
pub(super) struct Navigation {
    outline: Option<(Target, Vec<Symbol>)>,
    outline_due: Option<(Target, Instant)>,
    outline_requested: Option<Target>,
    outline_query: String,
    outline_focus: bool,
    outline_selected: usize,
    pub highlights: Option<(Target, Vec<Span>)>,
    pub selection: Option<(Target, Span)>,
    peek: Option<Peek>,
    pinned: Option<PinnedUsages>,
    usage_target: Option<Target>,
    usage_history: std::collections::VecDeque<(Target, Vec<Location>)>,
    hide_usage_declaration: bool,
    pinned_target: Option<Target>,
    symbol_request: Option<(Target, String)>,
    symbol_due: Option<(String, Instant)>,
    pub symbol_reply: Option<WorkspaceSymbols>,
}

struct Symbol {
    name: String,
    scope: Span,
    selection: Span,
    depth: usize,
}

#[derive(Clone, Copy)]
pub(super) enum LocationMode {
    Definition,
    TypeDefinition,
    Usages,
}

impl LocationMode {
    fn title(self) -> &'static str {
        match self {
            Self::Definition => "Quick Definition",
            Self::TypeDefinition => "Quick Type Definition",
            Self::Usages => "Show Usages",
        }
    }
}

struct Peek {
    target: Target,
    mode: LocationMode,
    locations: Vec<Location>,
    selected: usize,
    preview: Option<Result<String, String>>,
    pending: Option<Receiver<Result<String, String>>>,
    focus: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Hierarchy {
    Incoming,
    Outgoing,
    Super,
    Sub,
}

impl Hierarchy {
    pub(super) fn from_action(action: Action) -> Self {
        match action {
            Action::IncomingCalls => Self::Incoming,
            Action::OutgoingCalls => Self::Outgoing,
            Action::Supertypes => Self::Super,
            Action::Subtypes => Self::Sub,
            _ => unreachable!("not a hierarchy action"),
        }
    }

    pub(super) fn prepare(self) -> &'static str {
        match self {
            Self::Incoming | Self::Outgoing => "textDocument/prepareCallHierarchy",
            Self::Super | Self::Sub => "textDocument/prepareTypeHierarchy",
        }
    }

    fn request(self) -> &'static str {
        match self {
            Self::Incoming => "callHierarchy/incomingCalls",
            Self::Outgoing => "callHierarchy/outgoingCalls",
            Self::Super => "typeHierarchy/supertypes",
            Self::Sub => "typeHierarchy/subtypes",
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Incoming => "Incoming Calls",
            Self::Outgoing => "Outgoing Calls",
            Self::Super => "Supertypes",
            Self::Sub => "Subtypes",
        }
    }

    pub(super) fn locations(self, result: &Value) -> Vec<Location> {
        result
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_LOCATIONS)
            .filter_map(|entry| {
                let item = match self {
                    Self::Incoming => &entry["from"],
                    Self::Outgoing => &entry["to"],
                    Self::Super | Self::Sub => entry,
                };
                Some(Location {
                    path: file_path(item["uri"].as_str()?)?,
                    range: serde_json::from_value(item["selectionRange"].clone()).ok()?,
                    summary: item["name"].as_str().map(str::to_owned),
                })
            })
            .collect()
    }
}

impl Intelligence {
    pub(crate) fn definition_at(&mut self, editor: &Editor, position: Position) {
        let Some(mut target) = Target::active(editor) else {
            return;
        };
        target.clicked_position = Some(position);
        self.send_action(Action::Definition, target, false, editor);
    }

    fn navigation_server(&self, target: &Target, action: Action) -> Option<String> {
        let key = self.server_key(target)?;
        if self.client.supported(&key, action.capability()) {
            Some(key)
        } else {
            self.client
                .companion(&key)
                .filter(|server| self.client.supported(server, action.capability()))
                .map(str::to_owned)
        }
    }

    pub(super) fn update_outline(&mut self, editor: &Editor, target: &Target, ctx: &egui::Context) {
        let target = Target {
            selection: Span::default(),
            ..target.clone()
        };
        if self.navigation.outline_requested.as_ref() == Some(&target) {
            return;
        }
        let server = self.navigation_server(&target, Action::Outline);
        if server.is_none()
            && (!matches!(self.panel, Some(Panel::Outline))
                || self
                    .navigation
                    .outline
                    .as_ref()
                    .is_some_and(|(current, _)| current == &target))
        {
            return;
        }
        if self
            .navigation
            .outline_due
            .as_ref()
            .is_none_or(|(waiting, _)| waiting != &target)
        {
            self.navigation.outline_due = Some((target.clone(), Instant::now()));
        }
        if let Some(wait) = self
            .navigation
            .outline_due
            .as_ref()
            .and_then(|(_, since)| OUTLINE_DELAY.checked_sub(since.elapsed()))
        {
            ctx.request_repaint_after(wait);
            return;
        }
        self.navigation.outline_due = None;
        if let Some(server) = server {
            self.navigation.outline_requested = Some(target.clone());
            self.request(
                server,
                "textDocument/documentSymbol",
                target.params(),
                target,
                RequestKind::Outline,
                editor.revision,
            );
        } else if let Some(doc) = target.document(editor) {
            self.navigation.outline = Some((target, fallback_symbols(doc)));
        }
    }

    pub(super) fn open_outline(&mut self, editor: &Editor) {
        let Some(doc) = editor.active_document() else {
            return;
        };
        let target = Target {
            selection: Span::default(),
            ..Target::active(editor).expect("active document")
        };
        if self
            .navigation
            .outline
            .as_ref()
            .is_none_or(|(cached, _)| cached != &target)
        {
            self.navigation.outline = Some((target, fallback_symbols(doc)));
        }
        self.navigation.outline_query.clear();
        self.navigation.outline_selected = 0;
        self.navigation.outline_focus = true;
        self.open_panel(Panel::Outline);
    }

    pub(super) fn finish_outline(&mut self, target: Target, result: &Value, editor: &Editor) {
        let Some(doc) = target.document(editor) else {
            return;
        };
        let mut symbols = Vec::new();
        document_symbols(result, &target.path, 0, &mut symbols);
        if symbols.is_empty() && matches!(self.panel, Some(Panel::Outline)) {
            symbols = fallback_symbols(doc);
        }
        self.navigation.outline = Some((target, symbols));
    }

    pub(crate) fn update_workspace_symbols(
        &mut self,
        query: Option<&str>,
        editor: &Editor,
        ctx: &egui::Context,
    ) -> Option<&'static str> {
        let Some(query) = query
            .map(str::trim)
            .filter(|query| query.chars().count() >= 2)
        else {
            self.navigation.symbol_request = None;
            self.navigation.symbol_due = None;
            self.navigation.symbol_reply = None;
            return None;
        };
        let Some(target) = Target::active(editor) else {
            return Some("Open a source file to search with its language server.");
        };
        let target = Target {
            selection: Span::default(),
            ..target
        };
        if self
            .navigation
            .symbol_request
            .as_ref()
            .is_some_and(|(current, sent)| current == &target && sent == query)
        {
            return None;
        }
        let Some(server) = self.server_key(&target) else {
            return Some("The active file has no language server.");
        };
        let server = [Some(server.as_str()), self.client.companion(&server)]
            .into_iter()
            .flatten()
            .find(|key| self.client.supported(key, "workspaceSymbolProvider"))
            .map(str::to_owned);
        let Some(server) = server else {
            return Some("The active language server does not currently offer workspace symbols.");
        };
        if self
            .navigation
            .symbol_due
            .as_ref()
            .is_none_or(|(waiting, _)| waiting != query)
        {
            self.navigation.symbol_due = Some((query.into(), Instant::now()));
        }
        if let Some(wait) = self
            .navigation
            .symbol_due
            .as_ref()
            .and_then(|(_, since)| OUTLINE_DELAY.checked_sub(since.elapsed()))
        {
            ctx.request_repaint_after(wait);
            return None;
        }
        self.navigation.symbol_due = None;
        self.navigation.symbol_request = Some((target.clone(), query.into()));
        self.request(
            server,
            "workspace/symbol",
            json!({"query":query}),
            target,
            RequestKind::WorkspaceSymbols(query.into()),
            editor.revision,
        );
        None
    }

    pub(super) fn finish_workspace_symbols(&mut self, query: String, result: &Value) {
        let symbols = result
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_LOCATIONS)
            .filter_map(|symbol| {
                Some((
                    file_path(symbol["location"]["uri"].as_str()?)?,
                    symbol["name"].as_str()?.to_owned(),
                    serde_json::from_value(symbol["location"]["range"].clone()).ok()?,
                ))
            })
            .collect();
        self.navigation.symbol_reply = Some((query, symbols));
    }

    pub(crate) fn take_workspace_symbols(&mut self) -> Option<WorkspaceSymbols> {
        self.navigation.symbol_reply.take()
    }

    pub(crate) fn request_file_move(
        &mut self,
        editor: &Editor,
        path: &Path,
        destination: &Path,
    ) -> bool {
        let Some(target) = Target::active(editor).filter(|target| target.path == path) else {
            return false;
        };
        if editor.resource_is_dirty(path) {
            return false;
        }
        let Some(key) = self.server_key(&target) else {
            return false;
        };
        if !self
            .client
            .file_rename_filters(&key)
            .iter()
            .any(|filter| file_filter_matches(filter, path))
        {
            return false;
        }
        let (Some(old), Some(new)) = (file_uri(path), file_uri(destination)) else {
            return false;
        };
        let Some(id) = self.client.request(
            &key,
            "workspace/willRenameFiles",
            json!({"files":[{"oldUri":old,"newUri":new}]}),
        ) else {
            return false;
        };
        self.pending.insert(
            (key, id),
            super::Request {
                target,
                revision: editor.revision,
                kind: RequestKind::FileMove { old, new },
                fallback: None,
            },
        );
        self.tell("Preparing file move preview…".into());
        true
    }

    pub(crate) fn breadcrumbs(&self, editor: &Editor) -> Vec<(String, Span)> {
        let Some((target, symbols)) = &self.navigation.outline else {
            return Vec::new();
        };
        let Some(doc) = target.document(editor) else {
            return Vec::new();
        };
        let caret = position_key(doc.selection.end);
        symbols
            .iter()
            .filter(|symbol| {
                position_key(symbol.scope.start) <= caret && caret <= position_key(symbol.scope.end)
            })
            .take(12)
            .map(|symbol| (symbol.name.clone(), symbol.selection))
            .collect()
    }

    pub(crate) fn enclosing_declarations<'a>(
        &'a self,
        editor: &Editor,
    ) -> impl Iterator<Item = (&'a str, Position)> + 'a {
        self.navigation
            .outline
            .as_ref()
            .and_then(|(target, symbols)| {
                let doc = target.document(editor)?;
                Some((symbols.as_slice(), position_key(doc.selection.end)))
            })
            .into_iter()
            .flat_map(|(symbols, caret)| {
                symbols
                    .iter()
                    .filter(move |symbol| {
                        position_key(symbol.scope.start) <= caret
                            && caret <= position_key(symbol.scope.end)
                    })
                    .map(|symbol| (symbol.name.as_str(), symbol.scope.start))
            })
    }

    pub(crate) fn caret_diagnostics<'a>(
        &'a self,
        editor: &'a Editor,
    ) -> impl Iterator<Item = &'a Value> + 'a {
        editor
            .active_document()
            .into_iter()
            .flat_map(move |document| {
                let caret = position_key(document.selection.end);
                self.client
                    .diagnostics_for(&document.path)
                    .filter(move |value| {
                        if !self.diagnostic_visible(&document.path, value) {
                            return false;
                        }
                        let position = |value: &Value| {
                            Some((value["line"].as_u64()?, value["character"].as_u64()?))
                        };
                        let range = &value["range"];
                        let Some(start) = position(&range["start"]) else {
                            return false;
                        };
                        let Some(end) = position(&range["end"]) else {
                            return false;
                        };
                        let caret = (u64::from(caret.0), u64::from(caret.1));
                        start <= caret && caret <= end
                    })
            })
    }

    pub(crate) fn highlights(&self, editor: &Editor) -> &[Span] {
        self.navigation
            .highlights
            .as_ref()
            .filter(|(target, ranges)| {
                target.document(editor).is_some_and(|document| {
                    let position = position_key(document.selection.start);
                    target.matches_caret(editor)
                        || ranges.iter().any(|range| {
                            position_key(range.start) <= position
                                && position < position_key(range.end)
                        })
                })
            })
            .map_or(&[], |(_, spans)| spans)
    }

    pub(crate) fn set_usage_declaration(&mut self, include: bool) {
        self.navigation.hide_usage_declaration = !include;
    }

    pub(crate) fn has_usage_history(&self) -> bool {
        !self.navigation.usage_history.is_empty()
    }

    pub(crate) fn usage_labels<'a>(&'a self, root: &'a Path) -> impl Iterator<Item = String> + 'a {
        self.navigation
            .usage_history
            .iter()
            .map(move |(target, locations)| {
                let path = target.path.strip_prefix(root).unwrap_or(&target.path);
                format!(
                    "{}:{} · {} result{}",
                    path.display(),
                    target.selection.end.line + 1,
                    locations.len(),
                    if locations.len() == 1 { "" } else { "s" }
                )
            })
    }

    pub(crate) fn reopen_usage_history(&mut self, index: usize, editor: &Editor) {
        if let Some((target, locations)) = self.navigation.usage_history.get(index) {
            if target.is_open(editor) {
                self.navigation.usage_target = Some(target.clone());
                self.open_panel(Panel::Locations("Usages", locations.clone()));
            } else {
                self.tell(
                    "The source changed or closed. Open Find Usages at that symbol again.".into(),
                );
            }
        }
    }

    pub(crate) fn has_highlighted_usage(&self, editor: &Editor) -> bool {
        self.navigation
            .highlights
            .as_ref()
            .is_some_and(|(target, ranges)| !ranges.is_empty() && target.document(editor).is_some())
    }

    pub(crate) fn highlighted_usage(&self, editor: &Editor, forward: bool) -> Option<Span> {
        let (target, ranges) = self.navigation.highlights.as_ref()?;
        let document = target.document(editor)?;
        let origin = position_key(document.selection.start);
        let key = |range: &&Span| position_key(range.start);
        if forward {
            ranges
                .iter()
                .filter(|range| key(range) > origin)
                .min_by_key(key)
                .or_else(|| ranges.iter().min_by_key(key))
                .copied()
        } else {
            ranges
                .iter()
                .filter(|range| key(range) < origin)
                .max_by_key(key)
                .or_else(|| ranges.iter().max_by_key(key))
                .copied()
        }
    }

    pub(crate) fn take_selection(&mut self, editor: &Editor) -> Option<Span> {
        let (target, range) = self.navigation.selection.take()?;
        target.matches_caret(editor).then_some(range)
    }

    pub(super) fn prepare_hierarchy(
        &mut self,
        server: String,
        target: Target,
        hierarchy: Hierarchy,
        result: &Value,
        editor: &Editor,
    ) {
        let Some(item) = result.as_array().and_then(|items| items.first()) else {
            self.tell("No hierarchy is available at the caret".into());
            return;
        };
        self.request(
            server,
            hierarchy.request(),
            json!({"item": item}),
            target,
            RequestKind::Hierarchy(hierarchy),
            editor.revision,
        );
    }

    pub(super) fn open_location_preview(
        &mut self,
        target: Target,
        mode: LocationMode,
        mut locations: Vec<Location>,
    ) {
        if locations.is_empty() {
            self.tell("No source locations found".into());
            return;
        }
        locations.truncate(MAX_LOCATIONS);
        self.navigation.peek = Some(Peek {
            target,
            mode,
            locations,
            selected: 0,
            preview: None,
            pending: None,
            focus: true,
        });
    }

    pub(crate) fn location_preview_open(&self) -> bool {
        self.navigation.peek.is_some()
    }

    pub(crate) fn take_pinned_usages(&mut self) -> Option<PinnedUsages> {
        self.navigation.pinned.take()
    }

    pub(crate) fn rerun_pinned_usages(&mut self, editor: &Editor) {
        let Some(target) = self.navigation.pinned_target.clone() else {
            return;
        };
        if !target.is_open(editor) {
            self.tell("The source changed or closed. Open Show Usages at the symbol again.".into());
            return;
        }
        let Some(server) = self.navigation_server(&target, Action::References) else {
            self.tell("Find Usages is unavailable for the source language server.".into());
            return;
        };
        let mut params = target.params();
        params["context"] =
            json!({"includeDeclaration":self.navigation.includes_usage_declaration()});
        self.request(
            server,
            "textDocument/references",
            params,
            target,
            RequestKind::PinnedUsages,
            editor.revision,
        );
    }

    pub(crate) fn location_preview_ui(
        &mut self,
        ctx: &egui::Context,
        editor: &mut Editor,
        root: &Path,
    ) {
        let Some(peek) = &mut self.navigation.peek else {
            return;
        };
        if peek.target.document(editor).is_none() {
            self.navigation.peek = None;
            return;
        }
        if let Some(pending) = &peek.pending {
            match pending.try_recv() {
                Ok(result) => {
                    peek.preview = Some(result);
                    peek.pending = None;
                }
                Err(TryRecvError::Disconnected) => {
                    peek.preview = Some(Err("Source preview stopped".into()));
                    peek.pending = None;
                }
                Err(TryRecvError::Empty) => (),
            }
        }
        let mut jump = false;
        let mut pin = false;
        let mut close = false;
        let previous = peek.selected;
        let response = dialog::show(ctx, egui::Id::new("source location preview"), 610.0, |ui| {
            dialog::heading(ui, peek.mode.title());
            let (step, enter) = ui.input_mut(|input| {
                let down = input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
                let up = input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
                (
                    isize::from(down) - isize::from(up),
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                )
            });
            peek.selected = peek
                .selected
                .saturating_add_signed(step)
                .min(peek.locations.len() - 1);
            if peek.locations.len() > 1 {
                egui::ScrollArea::vertical()
                    .id_salt("locations")
                    .max_height(145.0)
                    .show(ui, |ui| {
                        for (index, location) in peek.locations.iter().enumerate() {
                            let relative =
                                location.path.strip_prefix(root).unwrap_or(&location.path);
                            let row = ui.selectable_label(
                                index == peek.selected,
                                format!("{}:{}", relative.display(), location.range.start.line + 1),
                            );
                            if index == peek.selected && (step != 0 || peek.focus) {
                                row.scroll_to_me(None);
                            }
                            if row.clicked() {
                                peek.selected = index;
                            }
                            if row.double_clicked() {
                                jump = true;
                            }
                        }
                    });
            }
            if let Some(preview) = &peek.preview {
                match preview {
                    Ok(text) => {
                        egui::ScrollArea::vertical()
                            .id_salt("source-preview")
                            .max_height(dialog::remaining_height(ui, 55.0).clamp(75.0, 265.0))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(text).monospace())
                                        .selectable(true)
                                        .wrap(),
                                );
                            });
                    }
                    Err(error) => {
                        ui.label(error);
                    }
                }
            } else {
                ui.spinner();
            }
            dialog::footer(ui, |ui| {
                let open = theme::primary_action(ui, true, "Go to Source");
                if std::mem::take(&mut peek.focus) {
                    open.request_focus();
                }
                jump |= enter || open.clicked();
                close = ui.add(theme::action_button("Close")).clicked();
                if matches!(peek.mode, LocationMode::Usages) {
                    pin = ui.add(theme::action_button("Pin to Find")).clicked();
                }
            });
        });
        if jump {
            let location = &peek.locations[peek.selected];
            let (path, range) = (location.path.clone(), location.range);
            self.navigation.peek = None;
            self.jump(editor, &path, range);
        } else if pin {
            let locations = peek
                .locations
                .iter()
                .map(|item| (item.path.clone(), item.range))
                .collect();
            self.navigation.pinned_target = Some(peek.target.clone());
            self.navigation.pinned = Some((false, locations));
            self.navigation.peek = None;
            editor.focus();
        } else if close || response.should_close() {
            self.navigation.peek = None;
            editor.focus();
        } else if previous != peek.selected || (peek.preview.is_none() && peek.pending.is_none()) {
            peek.start_preview(editor, ctx);
        }
    }

    pub(crate) fn step_problem(&mut self, editor: &mut Editor, forward: bool) {
        let Some(doc) = editor.active_document() else {
            return;
        };
        let origin = position_key(doc.selection.end);
        let path = doc.path.clone();
        let mut ranges: Vec<_> = self
            .markers(&path)
            .into_iter()
            .map(|marker| marker.range)
            .collect();
        ranges.sort_by_key(|range| position_key(range.start));
        let next = if forward {
            ranges
                .iter()
                .find(|range| position_key(range.start) > origin)
                .or(ranges.first())
        } else {
            ranges
                .iter()
                .rev()
                .find(|range| position_key(range.start) < origin)
                .or(ranges.last())
        };
        if let Some(&range) = next {
            self.jump(editor, &path, range);
        } else {
            self.tell("No problems in the current file".into());
        }
    }
}

impl Navigation {
    pub(super) fn includes_usage_declaration(&self) -> bool {
        !self.hide_usage_declaration
    }

    pub(super) fn remember_usage_target(&mut self, target: Target, locations: &[Location]) {
        self.usage_target = Some(target.clone());
        if !locations.is_empty() {
            self.usage_history
                .retain(|(previous, _)| previous != &target);
            self.usage_history
                .push_front((target, locations.iter().take(400).cloned().collect()));
            self.usage_history.truncate(12);
        }
    }

    pub(super) fn pin_new_usages(&mut self, locations: Vec<(PathBuf, Span)>) {
        self.pinned_target = self.usage_target.clone();
        self.pinned = Some((false, locations));
    }

    pub(super) fn pin_locations(&mut self, locations: Vec<(PathBuf, Span)>) {
        self.pinned = Some((true, locations));
    }

    pub(super) fn outline_ui(
        &mut self,
        ui: &mut egui::Ui,
        editor: &Editor,
    ) -> Option<(PathBuf, Span)> {
        let Some((target, symbols)) = &self.outline else {
            ui.label("Open a file to see its structure.");
            return None;
        };
        if target.document(editor).is_none() {
            ui.label("Updating structure for the active file…");
            return None;
        }
        let id = ui.make_persistent_id("outline-filter");
        let (step, enter) = if self.outline_focus || ui.memory(|memory| memory.has_focus(id)) {
            ui.input_mut(|input| {
                let down = input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
                let up = input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
                (
                    isize::from(down) - isize::from(up),
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                )
            })
        } else {
            (0, false)
        };
        let input = ui.add(
            theme::text_field(&mut self.outline_query)
                .id(id)
                .hint_text("Filter declarations"),
        );
        if input.changed() {
            self.outline_selected = 0;
        }
        if std::mem::take(&mut self.outline_focus) {
            input.request_focus();
        }
        let query = self.outline_query.trim().to_lowercase();
        let visible: Vec<_> = symbols
            .iter()
            .filter(|symbol| symbol.name.to_lowercase().contains(&query))
            .collect();
        if visible.is_empty() {
            ui.label("No matching declarations.");
            return None;
        }
        self.outline_selected = self
            .outline_selected
            .saturating_add_signed(step)
            .min(visible.len() - 1);
        for (index, symbol) in visible.iter().enumerate() {
            let row = ui.selectable_label(
                self.outline_selected == index,
                format!("{}{}", "  ".repeat(symbol.depth.min(12)), symbol.name),
            );
            if row.clicked() {
                return Some((target.path.clone(), symbol.selection));
            }
            if step != 0 && self.outline_selected == index {
                row.scroll_to_me(None);
            }
        }
        (enter && input.has_focus()).then(|| {
            (
                target.path.clone(),
                visible[self.outline_selected].selection,
            )
        })
    }
}

impl Target {
    pub(super) fn is_open(&self, editor: &Editor) -> bool {
        editor
            .documents()
            .iter()
            .any(|doc| doc.path == self.path && doc.revision == self.revision)
    }
}

impl Peek {
    fn start_preview(&mut self, editor: &Editor, ctx: &egui::Context) {
        let location = &self.locations[self.selected];
        let line = location.range.start.line as usize;
        self.preview = None;
        self.pending = None;
        if let Some(doc) = editor
            .documents()
            .iter()
            .find(|doc| doc.path == location.path)
        {
            self.preview = Some(Ok(snippet(&doc.text, line)));
            ctx.request_repaint();
            return;
        }
        let path = location.path.clone();
        let ctx = ctx.clone();
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let result = read_source_text(&path)
                .map(|text| snippet(&text, line))
                .map_err(|error| error.to_string());
            if send.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
        self.pending = Some(receive);
    }
}

fn snippet(text: &str, line: usize) -> String {
    text.lines()
        .enumerate()
        .skip(line.saturating_sub(3))
        .take(7)
        .map(|(index, text)| {
            format!(
                "{} {:>5}  {}",
                if index == line { "›" } else { " " },
                index + 1,
                text.chars().take(200).collect::<String>()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn position_key(position: Position) -> (u32, u32) {
    (position.line, position.character)
}

fn fallback_symbols(doc: &Document) -> Vec<Symbol> {
    crate::search::file_symbols(&doc.path, &doc.text)
        .into_iter()
        .take(MAX_LOCATIONS)
        .map(|(name, selection)| Symbol {
            name,
            scope: selection,
            selection,
            depth: 0,
        })
        .collect()
}

fn document_symbols(result: &Value, path: &Path, depth: usize, symbols: &mut Vec<Symbol>) {
    if depth > 24 {
        return;
    }
    for symbol in result.as_array().into_iter().flatten() {
        if symbols.len() == MAX_LOCATIONS {
            break;
        }
        let Some(name) = symbol["name"].as_str() else {
            continue;
        };
        if let Some(uri) = symbol["location"]["uri"].as_str()
            && file_path(uri).as_deref() != Some(path)
        {
            continue;
        }
        let range = symbol.get("range").unwrap_or(&symbol["location"]["range"]);
        let Ok(scope) = serde_json::from_value::<Span>(range.clone()) else {
            continue;
        };
        let selection = symbol
            .get("selectionRange")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or(scope);
        symbols.push(Symbol {
            name: name.to_owned(),
            scope,
            selection,
            depth,
        });
        document_symbols(&symbol["children"], path, depth + 1, symbols);
    }
}

pub(super) fn highlight_ranges(result: &Value) -> Vec<Span> {
    result
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_LOCATIONS)
        .filter_map(|entry| serde_json::from_value(entry["range"].clone()).ok())
        .collect()
}

pub(super) fn next_selection(result: &Value, doc: &Document, selection: Span) -> Option<Span> {
    let active = selection.bytes(&doc.text)?;
    let mut node = result.as_array()?.first()?;
    for _ in 0..64 {
        let span: Span = serde_json::from_value(node["range"].clone()).ok()?;
        let bytes = span.bytes(&doc.text)?;
        if bytes != active && bytes.start <= active.start && bytes.end >= active.end {
            return Some(span);
        }
        node = node.get("parent")?;
    }
    None
}

pub(super) fn file_move_edit(result: &Value, old: &str, new: &str) -> Value {
    let mut changes = result["documentChanges"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| {
            result["changes"].as_object().into_iter().flatten().map(|(uri, edits)| {
            json!({"textDocument":{"uri": uri, "version":null}, "edits": edits})
        }).collect()
        });
    changes.push(json!({"kind":"rename", "oldUri":old, "newUri":new}));
    json!({"documentChanges":changes})
}

fn file_filter_matches(filter: &Value, path: &Path) -> bool {
    if filter["scheme"]
        .as_str()
        .is_some_and(|scheme| scheme != "file")
        || filter["pattern"]["matches"] == "folder"
    {
        return false;
    }
    let Some(glob) = filter["pattern"]["glob"]
        .as_str()
        .filter(|glob| glob.len() < 1024)
    else {
        return false;
    };
    let mut regex = String::from("^");
    let mut characters = glob.chars().peekable();
    let mut alternatives = false;
    while let Some(ch) = characters.next() {
        match ch {
            '*' if characters.next_if_eq(&'*').is_some() => {
                if characters.next_if_eq(&'/').is_some() {
                    regex.push_str("(?:.*/)?");
                } else {
                    regex.push_str(".*");
                }
            }
            '*' => regex.push_str("[^/]*"),
            '?' => regex.push_str("[^/]"),
            '{' if !alternatives => {
                alternatives = true;
                regex.push_str("(?:");
            }
            '}' if alternatives => {
                alternatives = false;
                regex.push(')');
            }
            ',' if alternatives => regex.push('|'),
            '[' | ']' => return false,
            _ => regex.push_str(&regex::escape(&ch.to_string())),
        }
    }
    regex.push('$');
    let path = path.to_string_lossy().replace('\\', "/");
    regex::RegexBuilder::new(&regex)
        .case_insensitive(filter["pattern"]["options"]["ignoreCase"] == true)
        .build()
        .is_ok_and(|matcher| {
            matcher.is_match(&path)
                || path
                    .rsplit_once('/')
                    .is_some_and(|(_, name)| matcher.is_match(name))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_move_keeps_language_server_edits_before_the_rename() {
        let old = "file:///workspace/src/old.ts";
        let new = "file:///workspace/src/new.ts";
        let reference = "file:///workspace/src/importer.ts";
        let edit = json!({"range":Span::default(), "newText":"./new"});
        let result = json!({"changes":{(reference):[edit.clone()]}});
        let move_edit = file_move_edit(&result, old, new);
        assert_eq!(
            move_edit["documentChanges"][0]["textDocument"]["uri"],
            reference
        );
        assert_eq!(move_edit["documentChanges"][0]["edits"][0], edit);
        assert_eq!(
            move_edit["documentChanges"][1],
            json!({"kind":"rename","oldUri":old,"newUri":new})
        );
    }

    #[test]
    fn language_server_rename_filters_respect_extension_and_entry_kind() {
        let source = Path::new("/workspace/sub/component.ts");
        let mut filter =
            json!({"scheme":"file","pattern":{"glob":"**/*.{ts,tsx}","matches":"file"}});
        assert!(file_filter_matches(&filter, source));
        assert!(!file_filter_matches(&filter, &source.with_extension("py")));
        filter["pattern"]["matches"] = json!("folder");
        assert!(!file_filter_matches(&filter, source));
    }
}
