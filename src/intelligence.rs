use crate::theme::{self, dialog};
use crate::{
    editing::format_json,
    editor::{Document, Editor, Hint, Marker},
    icons::{self, Icon},
    lsp::{
        Position, Span, TextEdit,
        client::{Client, Event, Reply},
        file_path, file_uri,
        refactoring::{Decision, Preview, needs_review},
    },
    theme::quiet_button,
    tool_window::{RowDetail, labeled_row, preview_frame},
};
use eframe::egui;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

mod assists;
mod completion;
mod navigation;
mod pytest_fixtures;
pub(crate) use assists::Assist;
use completion::{Acceptance, Completion};
use navigation::{Hierarchy, LocationMode, Navigation};

const HOVER_DELAY: Duration = Duration::from_millis(550);

pub struct Intelligence {
    client: Client,
    pending: HashMap<(String, u64), Request>,
    completion: Option<Completion>,
    command_completion: bool,
    recent_choices: std::collections::VecDeque<String>,
    show_import_popups: bool,
    contextual_completion: Option<(Target, Vec<Value>)>,
    auto_complete: Option<(Target, Instant)>,
    hover_target: Option<(Target, Instant)>,
    hover: Option<(Target, String)>,
    panel: Option<Panel>,
    review: Option<Review>,
    changed_resources: bool,
    panel_requested: bool,
    rename: Option<Rename>,
    notice: Option<(String, Instant)>,
    show_hints: bool,
    hints: Option<(Target, Vec<Hint>)>,
    requested_hints: Option<Target>,
    problem_group: usize,
    problem_filter: String,
    file_diagnostics: HashMap<PathBuf, DiagnosticLevel>,
    navigation: Navigation,
    pytest_fixtures: pytest_fixtures::Fixtures,
    servers_allowed: bool,
    power_save: bool,
    essential_highlighting: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    path: PathBuf,
    revision: u64,
    selection: Span,
    clicked_position: Option<Position>,
}

struct Request {
    target: Target,
    revision: u64,
    kind: RequestKind,
    fallback: Option<(String, Action, bool)>,
}

enum RequestKind {
    Complete {
        automatic: bool,
    },
    TypeMatchingCompletion(String),
    CompletionCommands,
    Insert(Value, Acceptance),
    Hover {
        automatic: bool,
    },
    TypeInfo,
    DataFlow(bool),
    Signature,
    Locations {
        title: &'static str,
        jump_single: bool,
    },
    FileUsages,
    NavigationLocations(LocationMode),
    PinnedUsages,
    Outline,
    Highlights,
    SelectionRange,
    PrepareHierarchy(Hierarchy),
    Hierarchy(Hierarchy),
    WorkspaceSymbols(String),
    FileMove {
        old: String,
        new: String,
    },
    PrepareRename,
    Rename,
    Actions {
        only: Option<&'static str>,
        assist: Option<Assist>,
    },
    ApplyAction(Value, bool),
    Format,
    Hints,
    Macro,
    RustInspection(RustInspection),
    ExternalDocs,
}

struct Rename {
    declarations: Vec<(String, Span)>,
    target: Target,
    server: String,
    text: String,
    focus: bool,
}

enum Panel {
    Problems,
    Locations(&'static str, Vec<Location>),
    Actions {
        target: Target,
        server: String,
        revision: u64,
        actions: Vec<Value>,
        assist: Option<Assist>,
    },
    Documentation(String),
    ExternalDocs(String),
    Review,
    Outline,
    Inspection(&'static str, String),
}

struct Review {
    state: ReviewState,
    server: String,
    id: Option<Value>,
    command: Option<Value>,
}

enum ReviewState {
    Preparing(Receiver<Result<Preview, String>>),
    Ready(Preview),
}

#[derive(Clone)]
struct Location {
    path: PathBuf,
    range: Span,
    summary: Option<String>,
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Complete,
    TypeMatchingCompletion,
    Documentation,
    TypeInfo,
    DataFlow(bool),
    Signature,
    Definition,
    TypeDefinition,
    QuickTypeDefinition,
    ExternalDocs,
    RustInspection(RustInspection),
    References,
    FileUsages,
    Rename,
    Actions,
    Format,
    FormatSelection,
    Assist(Assist),
    Macro,
    QuickDefinition,
    ShowUsages,
    Implementation,
    Outline,
    HighlightUsages,
    ExpandSelection,
    IncomingCalls,
    OutgoingCalls,
    Supertypes,
    Subtypes,
    Refactor,
    OrganizeImports,
    Intentions,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum DiagnosticLevel {
    #[default]
    All,
    Errors,
    Off,
}

#[derive(Clone, Copy)]
pub(crate) enum RustInspection {
    Obligations,
    BorrowMir,
}

impl RustInspection {
    fn title(self) -> &'static str {
        match self {
            Self::Obligations => "Rust Trait Obligations",
            Self::BorrowMir => "Rust MIR",
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::Obligations => "rust-analyzer/getFailedObligations",
            Self::BorrowMir => "rust-analyzer/viewMir",
        }
    }
}

impl Target {
    fn active(editor: &Editor) -> Option<Self> {
        let doc = editor.active_document()?;
        Some(Self {
            path: doc.path.clone(),
            revision: doc.revision,
            selection: doc.selection,
            clicked_position: None,
        })
    }

    fn document<'a>(&self, editor: &'a Editor) -> Option<&'a Document> {
        editor
            .active_document()
            .filter(|doc| doc.path == self.path && doc.revision == self.revision)
    }

    fn matches_caret(&self, editor: &Editor) -> bool {
        self.document(editor)
            .is_some_and(|doc| doc.selection == self.selection)
    }

    fn params(&self) -> Value {
        json!({
            "textDocument": {"uri": file_uri(&self.path)},
            "position": self.clicked_position.unwrap_or(self.selection.end)
        })
    }
}

impl Intelligence {
    pub fn new(root: PathBuf) -> Self {
        Self {
            pytest_fixtures: pytest_fixtures::Fixtures::new(root.clone()),
            client: Client::new(root),
            pending: HashMap::new(),
            completion: None,
            command_completion: false,
            recent_choices: Default::default(),
            show_import_popups: true,
            contextual_completion: None,
            auto_complete: None,
            hover_target: None,
            hover: None,
            panel: None,
            review: None,
            changed_resources: false,
            panel_requested: false,
            rename: None,
            notice: None,
            show_hints: false,
            hints: None,
            requested_hints: None,
            problem_group: 0,
            problem_filter: String::new(),
            file_diagnostics: HashMap::new(),
            navigation: Navigation::default(),
            servers_allowed: true,
            power_save: false,
            essential_highlighting: false,
        }
    }

    pub fn set_python_interpreter(&mut self, interpreter: Option<PathBuf>) {
        if self.client.set_python_interpreter(interpreter) {
            self.pending.retain(|(server, _), _| server != "python");
            self.clear_results();
        }
    }

    pub(crate) fn set_file_languages(
        &mut self,
        languages: std::collections::BTreeMap<PathBuf, Option<crate::lsp::languages::Language>>,
    ) {
        if self.client.set_file_languages(languages) {
            self.clear_results();
            self.pending.clear();
        }
    }

    pub(crate) fn power_save(&self) -> bool {
        self.power_save
    }

    pub(crate) fn activity(&self) -> (usize, usize) {
        self.client.activity()
    }
    pub(crate) fn set_permissions(&mut self, servers: bool, installs: bool) {
        self.servers_allowed = servers;
        self.client.set_install_permission(installs);
        self.set_power_save(self.power_save);
    }
    pub(crate) fn set_power_save(&mut self, enabled: bool) {
        self.power_save = enabled;
        if self.client.set_suspended(enabled || !self.servers_allowed) {
            self.clear_results();
            self.pending.clear();
        }
    }

    pub(crate) fn set_essential_highlighting(&mut self, enabled: bool) {
        self.essential_highlighting = enabled;
    }

    fn clear_results(&mut self) {
        self.cancel_review();
        self.completion = None;
        self.contextual_completion = None;
        self.hover = None;
        self.hover_target = None;
        self.auto_complete = None;
        self.hints = None;
        self.requested_hints = None;
        self.navigation = Navigation::default();
        self.rename = None;
        self.panel = None;
        self.panel_requested = false;
    }

    pub fn poll(&mut self, editor: &mut Editor, ctx: &egui::Context) {
        if self.power_save {
            return;
        }
        self.pytest_fixtures.poll(editor, ctx);
        self.sync(editor, ctx);
        for event in self.client.poll(editor, ctx) {
            match event {
                Event::Reply(reply) => self.receive(reply, editor),
                Event::Notice(notice) => self.tell(notice),
                Event::Preview { server, edit, id } => {
                    self.review_edit(&server, &edit, id, None, editor)
                }
            }
        }
        self.sync(editor, ctx);
        self.poll_review(ctx);
        let done: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(id, request)| {
                let stale = match request.kind {
                    RequestKind::Complete { .. }
                    | RequestKind::TypeMatchingCompletion(_)
                    | RequestKind::CompletionCommands
                    | RequestKind::Insert(..) => !request.target.matches_caret(editor),
                    RequestKind::Hover { automatic: true } => {
                        !self
                            .hover_target
                            .as_ref()
                            .is_some_and(|(target, _)| target == &request.target)
                            || request.target.document(editor).is_none()
                    }
                    RequestKind::PinnedUsages => !request.target.is_open(editor),
                    _ => request.target.document(editor).is_none(),
                };
                stale.then(|| id.clone())
            })
            .collect();
        for (server, id) in done {
            self.client.cancel(&server, id);
            self.pending.remove(&(server, id));
        }
    }

    fn sync(&mut self, editor: &Editor, ctx: &egui::Context) {
        if !self.client.sync(editor, ctx) {
            return;
        }
        self.pending.retain(|(server, _), _| server != "typescript");
        self.hints = None;
        self.requested_hints = None;
        if self
            .completion
            .as_ref()
            .is_some_and(|completion| completion.server.as_deref() == Some("typescript"))
        {
            self.completion = None;
        }
        if self
            .rename
            .as_ref()
            .is_some_and(|rename| rename.server == "typescript")
        {
            self.rename = None;
        }
        if self
            .review
            .as_ref()
            .is_some_and(|review| review.server == "typescript")
        {
            self.review = None;
            self.panel = None;
        }
        if matches!(&self.panel, Some(Panel::Actions { server, .. }) if server == "typescript") {
            self.panel = None;
        }
    }

    pub(crate) fn supports_action(&self, action: Action, editor: &Editor) -> bool {
        if matches!(action, Action::TypeMatchingCompletion)
            && editor
                .active_document()
                .and_then(completion::expected_type)
                .is_none()
        {
            return false;
        }
        (matches!(action, Action::Definition) && pytest_fixtures::at_parameter(editor))
            || editor
                .active_path()
                .is_some_and(|path| self.supports_path_action(action, path))
    }

    pub(crate) fn supports_path_action(&self, action: Action, path: &Path) -> bool {
        if matches!(action, Action::Outline | Action::Complete) {
            return true;
        }
        if matches!(action, Action::Macro) {
            return path.extension().is_some_and(|ext| ext == "rs");
        }
        if matches!(action, Action::ExternalDocs | Action::RustInspection(_)) {
            return path.extension().is_some_and(|ext| ext == "rs")
                && self.client.supported("rust", "hoverProvider");
        }
        let server_provides = |key: &str| {
            !matches!(action, Action::Assist(assist) if !assist.supports_server(key))
                && self.client.supported(key, action.capability())
        };
        (matches!(action, Action::Format) && path.extension().is_some_and(|ext| ext == "json"))
            || self.client.language(path).is_some_and(|language| {
                let key = &language.key;
                server_provides(key) || self.client.companion(key).is_some_and(server_provides)
            })
    }

    pub(crate) fn run_action(&mut self, action: Action, editor: &mut Editor, root: &Path) {
        if matches!(action, Action::Definition) && self.go_to_fixture(editor) {
            return;
        }
        if matches!(action, Action::Outline) {
            self.open_outline(editor);
            return;
        }
        if matches!(action, Action::Format) {
            let Some(path) = editor.active_path().map(Path::to_path_buf) else {
                return;
            };
            let server_formats = self.client.language(&path).is_some_and(|language| {
                self.client.supported(&language.key, action.capability())
                    || self
                        .client
                        .companion(&language.key)
                        .is_some_and(|companion| {
                            self.client.supported(companion, action.capability())
                        })
            });
            if !server_formats && path.extension().is_some_and(|ext| ext == "json") {
                let result = editor.stage_changes(root, vec![path], |_, text| format_json(text));
                self.tell(match result {
                    Ok(0) => "File is already formatted".into(),
                    Ok(_) => "Formatted file".into(),
                    Err(error) => format!("Couldn’t format JSON. {error}"),
                });
                return;
            }
            if !self.supports_action(action, editor) {
                let language = self.client.language(&path);
                let status = self
                    .client
                    .status(language.as_ref().map(|lang| lang.key.as_str()));
                self.tell(if status == "Code intelligence" || language.is_none() {
                    "No formatter is available for this file".into()
                } else {
                    status
                });
                return;
            }
        }
        if matches!(action, Action::Complete | Action::TypeMatchingCompletion) {
            editor.focus();
        }
        self.act(action, editor);
    }

    pub(crate) fn rename_open(&self) -> bool {
        self.rename.is_some()
    }

    pub fn menu_status(&self, editor: &Editor) -> String {
        if self.power_save {
            return "Power Save Mode".into();
        }
        let language = editor
            .active_path()
            .and_then(|path| self.client.language(path));
        let key = language.as_ref().map(|language| language.key.as_str());
        self.client.status(key)
    }

    pub fn menu_contents(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut Editor,
        root: &Path,
        status: &str,
        shortcut_label: impl Fn(&str, &str) -> String,
    ) {
        if status != "Code intelligence" {
            ui.add(
                egui::Label::new(egui::RichText::new(status).color(ui.visuals().warn_fg_color))
                    .truncate(),
            )
            .on_hover_text(status);
            ui.separator();
        }
        if let Some(action) = Action::menu(
            ui,
            |action| self.supports_action(action, editor),
            shortcut_label,
        ) {
            self.run_action(action, editor, root);
        }
        ui.separator();
        if ui.add(icons::button(Icon::Problems, "Problems")).clicked() {
            self.show_problems();
            ui.close();
        }
        ui.checkbox(&mut self.show_hints, "Show inlay hints");
        if ui
            .add(icons::button(Icon::Refresh, "Restart Language Servers"))
            .clicked()
        {
            self.restart_servers();
            ui.ctx().request_repaint();
            ui.close();
        }
        if let Some(path) = crate::lsp::languages::settings_path() {
            ui.label(
                egui::RichText::new("Language server settings")
                    .small()
                    .color(ui.visuals().weak_text_color()),
            )
            .on_hover_text(path.display().to_string());
        }
    }

    pub(crate) fn restart_servers(&mut self) {
        self.client.restart();
        self.pending.clear();
        self.clear_results();
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn inlay_hints(&self) -> bool {
        self.show_hints
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn toggle_inlay_hints(&mut self) {
        self.show_hints ^= true;
    }

    pub fn status(&self) -> Option<&str> {
        if let Some((notice, time)) = &self.notice
            && time.elapsed() < Duration::from_secs(8)
        {
            return Some(notice);
        }
        None
    }

    pub fn installation_status(&mut self, ui: &mut egui::Ui, editor: &Editor) {
        let mut names: Vec<_> = self.client.installations().collect();
        if !names.is_empty() {
            names.sort_unstable();
            names.dedup();
            let detail = format!("Installing {}…", names.join(", "));
            let caption = if names.len() == 1 {
                detail.clone()
            } else {
                format!("Installing {} language server packages…", names.len())
            };
            let width = (ui.available_width() * 0.1).clamp(35.0, 76.0);
            let (track, response) =
                ui.allocate_exact_size(egui::vec2(width, 5.0), egui::Sense::hover());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::ProgressIndicator, true, &caption)
            });
            response.on_hover_text(&detail);
            let phase = ui.input(|input| (input.time * 0.8).fract()) as f32;
            let segment = track.width() * 0.32;
            let left = track.left() - segment + phase * (track.width() + segment);
            let fill = egui::Rect::from_min_size(
                egui::pos2(left, track.top()),
                egui::vec2(segment, track.height()),
            );
            ui.painter()
                .rect_filled(track, 2.0, ui.visuals().extreme_bg_color);
            ui.painter()
                .rect_filled(fill.intersect(track), 2.0, ui.visuals().hyperlink_color);
            ui.ctx().request_repaint_after(Duration::from_millis(32));
            let max_width = (ui.available_width() * 0.4).min(310.0);
            ui.scope(|ui| {
                ui.set_max_width(max_width);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(caption)
                            .small()
                            .color(ui.visuals().hyperlink_color),
                    )
                    .truncate(),
                )
                .on_hover_text(detail);
            });
        }
        let language = editor
            .active_path()
            .and_then(|path| self.client.language(path));
        if let Some((key, error)) = language
            .as_ref()
            .and_then(|language| self.client.install_error(&language.key))
        {
            let width = (ui.available_width() * 0.5).min(320.0);
            ui.scope(|ui| {
                ui.set_max_width(width);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(error)
                            .small()
                            .color(ui.visuals().warn_fg_color),
                    )
                    .truncate(),
                )
                .on_hover_text(error);
            });
            if ui
                .add(quiet_button("Retry"))
                .on_hover_text("Retry language server installation")
                .clicked()
            {
                let key = key.to_owned();
                self.client.retry_install(&key);
                ui.ctx().request_repaint();
            }
        }
    }

    pub(crate) fn problem_counts(&self, path: &Path) -> (usize, usize) {
        let mut errors = 0;
        let mut warnings = 0;
        for value in self.client.diagnostics_for(path) {
            if self.diagnostic_visible(path, value) {
                match value["severity"].as_u64() {
                    Some(1) => errors += 1,
                    Some(2) => warnings += 1,
                    _ => {}
                }
            }
        }
        (errors, warnings)
    }

    pub fn markers(&self, path: &Path) -> Vec<Marker> {
        self.client
            .diagnostics_for(path)
            .filter(|value| self.diagnostic_visible(path, value))
            .filter_map(|value| {
                Some(Marker {
                    range: serde_json::from_value(value["range"].clone()).ok()?,
                    message: value["message"].as_str()?.to_owned(),
                    error: value["severity"] == 1,
                })
            })
            .collect()
    }

    pub(crate) fn diagnostic_level(&self, path: &Path) -> DiagnosticLevel {
        self.file_diagnostics.get(path).copied().unwrap_or_default()
    }

    pub(crate) fn set_diagnostic_level(&mut self, path: PathBuf, level: DiagnosticLevel) {
        if level == DiagnosticLevel::All {
            self.file_diagnostics.remove(&path);
        } else {
            self.file_diagnostics.insert(path, level);
        }
    }

    fn diagnostic_visible(&self, path: &Path, value: &Value) -> bool {
        diagnostic_visible(
            self.diagnostic_level(path),
            self.essential_highlighting,
            value,
        )
    }

    pub fn hints(&self, editor: &Editor) -> &[Hint] {
        if self.show_hints
            && !self.essential_highlighting
            && let Some((target, hints)) = &self.hints
            && target.document(editor).is_some()
        {
            return hints;
        }
        &[]
    }

    pub fn after_editor(
        &mut self,
        editor: &mut Editor,
        ctx: &egui::Context,
        changed: bool,
        enabled: bool,
        debugger: &crate::debugger::Debugger,
    ) {
        if !enabled || self.power_save || self.rename.is_some() || editor.multiple_cursors() {
            self.hover = None;
            self.hover_target = None;
            self.dismiss_completion();
            return;
        }
        let Some(target) = Target::active(editor) else {
            self.dismiss_completion();
            self.hover = None;
            self.hover_target = None;
            return;
        };
        let doc = editor.active_document().expect("active document");
        self.update_outline(editor, &target, ctx);
        self.update_completion(editor, ctx, &target, changed);

        let hover = doc
            .hover
            .filter(|(position, _)| {
                position
                    .offset(&doc.text)
                    .is_some_and(|byte| doc.text[byte..].chars().next().is_some_and(is_word))
            })
            .map(|(position, anchor)| {
                let mut target = target.clone();
                target.selection = Span {
                    start: position,
                    end: position,
                };
                (target, anchor)
            });
        if hover.as_ref().map(|(target, _)| target)
            != self.hover_target.as_ref().map(|(target, _)| target)
        {
            self.hover = None;
            self.hover_target = hover
                .as_ref()
                .map(|(target, _)| (target.clone(), Instant::now()));
        }
        if self.completion.is_none()
            && !ctx.input(|input| input.pointer.any_down())
            && let Some((hover_target, anchor)) = hover
            && let Some((_, since)) = self.hover_target.as_ref()
        {
            if let Some(delay) = HOVER_DELAY.checked_sub(since.elapsed()) {
                ctx.request_repaint_after(delay);
            } else if !editor.resource_is_dirty(&doc.path)
                && let Some(bytes) = word_span(doc, hover_target.selection).bytes(&doc.text)
                && let Some(value) = debugger.hover_value(&doc.path, &doc.text[bytes])
            {
                hover_area(ctx, anchor, &value);
            } else if let Some((_, description)) = &self.hover {
                if !description.is_empty() {
                    hover_area(ctx, anchor, description);
                }
            } else if !self.pending.values().any(|request| {
                matches!(request.kind, RequestKind::Hover { automatic: true })
                    && request.target == hover_target
            }) {
                self.send_action(Action::Documentation, hover_target, true, editor);
            }
        }

        if self.show_hints {
            let mut hint_target = target.clone();
            hint_target.selection = Span::default();
            if self.requested_hints.as_ref() != Some(&hint_target)
                && let Some(key) = self.server_key(&hint_target)
                && self.client.supported(&key, "inlayHintProvider")
            {
                let params = json!({"textDocument": {"uri": file_uri(&doc.path)},
                    "range": Span { start: Position::default(), end: Position::at(&doc.text, doc.text.len()) }});
                self.request(
                    key,
                    "textDocument/inlayHint",
                    params,
                    hint_target.clone(),
                    RequestKind::Hints,
                    editor.revision,
                );
                self.requested_hints = Some(hint_target);
            }
        }
        self.completion_area(ctx, editor);
    }

    pub fn show_problems(&mut self) {
        self.open_panel(Panel::Problems);
    }

    fn open_panel(&mut self, panel: Panel) {
        self.cancel_review();
        self.panel = Some(panel);
        self.panel_requested = true;
    }

    pub fn take_panel_request(&mut self) -> bool {
        std::mem::take(&mut self.panel_requested)
    }

    pub fn take_resource_change(&mut self) -> bool {
        std::mem::take(&mut self.changed_resources)
    }

    pub fn panel_title(&self) -> Option<&'static str> {
        Some(match self.panel.as_ref()? {
            Panel::Problems => "Problems",
            Panel::Locations(title, _) => title,
            Panel::Actions { assist, .. } => {
                assist.map_or("Quick Fixes and Refactorings", Assist::name)
            }
            Panel::Documentation(_) => "Documentation",
            Panel::ExternalDocs(_) => "External Documentation",
            Panel::Inspection(title, _) => title,
            Panel::Review => "Refactoring Preview",
            Panel::Outline => "File Structure",
        })
    }

    pub fn panel_ui(&mut self, ui: &mut egui::Ui, editor: &mut Editor, root: &Path) {
        let Some(panel) = &self.panel else { return };
        let mut jump = None;
        let mut chosen = None;
        let mut decision = None;
        let mut pin = None;
        let file_diagnostics = &self.file_diagnostics;
        let essential_highlighting = self.essential_highlighting;
        egui::ScrollArea::vertical()
            .id_salt(self.panel_title())
            .show(ui, |ui| match panel {
                Panel::Problems => {
                    let groups = ["File", "Directory", "Severity", "Inspection"];
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt("problem-group")
                            .selected_text(groups[self.problem_group])
                            .show_ui(ui, |ui| {
                                for (i, name) in groups.iter().enumerate() {
                                    ui.selectable_value(&mut self.problem_group, i, *name);
                                }
                            });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.problem_filter)
                                .hint_text("Filter problems")
                                .desired_width(200.)
                                .char_limit(180),
                        );
                    });
                    let filter = self.problem_filter.to_lowercase();
                    let mut grouped: BTreeMap<String, Vec<Location>> = BTreeMap::new();
                    for (path, value) in self.client.diagnostics() {
                        let level = file_diagnostics.get(&path).copied().unwrap_or_default();
                        if !diagnostic_visible(level, essential_highlighting, value) {
                            continue;
                        }
                        let (Some(message), Ok(range)) = (
                            value["message"].as_str(),
                            serde_json::from_value(value["range"].clone()),
                        ) else {
                            continue;
                        };
                        let relative = path.strip_prefix(root).unwrap_or(&path);
                        let severity = match value["severity"].as_u64() {
                            Some(1) => "Error",
                            Some(2) => "Warning",
                            Some(4) => "Hint",
                            _ => "Information",
                        };
                        let source = value["source"].as_str().unwrap_or("Language server");
                        let inspection = match &value["code"] {
                            Value::String(code) => format!("{source} · {code}"),
                            Value::Number(code) => format!("{source} · {code}"),
                            _ => source.to_owned(),
                        };
                        if !filter.is_empty()
                            && ![
                                message,
                                &inspection,
                                severity,
                                relative.to_string_lossy().as_ref(),
                            ]
                            .iter()
                            .any(|text| text.to_lowercase().contains(&filter))
                        {
                            continue;
                        }
                        let key = match self.problem_group {
                            1 => relative
                                .parent()
                                .filter(|p| !p.as_os_str().is_empty())
                                .unwrap_or(Path::new("."))
                                .display()
                                .to_string(),
                            2 => severity.into(),
                            3 => inspection,
                            _ => relative.display().to_string(),
                        };
                        grouped.entry(key).or_default().push(Location {
                            path,
                            range,
                            summary: Some(format!("{severity} · {message}")),
                        });
                    }
                    if grouped.is_empty() {
                        crate::theme::tool_notice(
                            ui,
                            if filter.is_empty() {
                                "No problems reported."
                            } else {
                                "No matching problems."
                            },
                            false,
                        );
                    }
                    for (name, mut locations) in grouped {
                        locations.sort_by(|a, b| {
                            (&a.path, a.range.start.line, a.range.start.character).cmp(&(
                                &b.path,
                                b.range.start.line,
                                b.range.start.character,
                            ))
                        });
                        egui::CollapsingHeader::new(format!("{name}  ({})", locations.len()))
                            .id_salt(("problem-group", self.problem_group, &name))
                            .default_open(true)
                            .show(ui, |ui| {
                                if let Some(selected) = locations_ui(ui, root, &locations) {
                                    jump = Some(selected);
                                }
                            });
                    }
                }
                Panel::Locations(title, locations) => {
                    if *title == "Usages" && ui.button("Pin to Find").clicked() {
                        pin = Some(
                            locations
                                .iter()
                                .map(|location| (location.path.clone(), location.range))
                                .collect(),
                        );
                    }
                    jump = locations_ui(ui, root, locations);
                }
                Panel::Outline => {
                    jump = self.navigation.outline_ui(ui, editor);
                }
                Panel::Actions {
                    target,
                    server,
                    revision,
                    actions,
                    assist,
                } => {
                    if *revision != editor.revision || target.document(editor).is_none() {
                        ui.label("The editor changed. Request code actions again.");
                        return;
                    }
                    for (label, prefix) in [
                        ("Quick fixes", "quickfix"),
                        ("Refactorings", "refactor"),
                        ("Source actions", "source"),
                        ("Other actions", ""),
                    ] {
                        let group = actions.iter().filter(|action| {
                            let kind = action["kind"].as_str().unwrap_or_default();
                            if prefix.is_empty() {
                                !["quickfix", "refactor", "source"]
                                    .iter()
                                    .any(|key| kind.starts_with(key))
                            } else {
                                kind.starts_with(prefix)
                            }
                        });
                        if group.clone().next().is_none() {
                            continue;
                        }
                        ui.strong(label);
                        for action in group {
                            let title = action["title"].as_str().unwrap_or("Code action");
                            let reason = action["disabled"]["reason"].as_str();
                            if ui
                                .add_enabled(reason.is_none(), egui::Button::new(title))
                                .on_disabled_hover_text(reason.unwrap_or_default())
                                .clicked()
                            {
                                chosen = Some((
                                    target.clone(),
                                    server.clone(),
                                    action.clone(),
                                    assist.is_some(),
                                ));
                            }
                        }
                    }
                }
                Panel::Documentation(description) => {
                    preview_frame(ui.ctx()).show(ui, |ui| documentation_ui(ui, description, true));
                }
                Panel::ExternalDocs(url) => {
                    ui.hyperlink_to("Open documentation in browser", url);
                    ui.label(url);
                }
                Panel::Inspection(_, text) => {
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(text.clone());
                    }
                    ui.monospace(text);
                }
                Panel::Review => {
                    if let Some(review) = &mut self.review {
                        match &mut review.state {
                            ReviewState::Preparing(_) => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label("Preparing refactoring preview…");
                                    if ui.button("Cancel").clicked() {
                                        decision = Some(Decision::Cancel);
                                    }
                                });
                            }
                            ReviewState::Ready(preview) => {
                                decision = preview.ui(ui, editor, root, review.id.is_none())
                            }
                        }
                    }
                }
            });
        if let Some(decision) = decision {
            match decision {
                Decision::Apply => self.apply_review(editor, root),
                Decision::Cancel => self.cancel_review(),
            }
            self.panel = None;
            editor.focus();
        }
        if let Some((path, range)) = jump {
            self.jump(editor, &path, range);
        }
        if let Some(locations) = pin {
            self.navigation.pin_new_usages(locations);
        }
        if let Some((target, server, action, review)) = chosen {
            self.submit_code_action(target, server, action, review, editor);
        }
    }

    fn submit_code_action(
        &mut self,
        target: Target,
        server: String,
        action: Value,
        review: bool,
        editor: &mut Editor,
    ) {
        self.panel = None;
        if action.get("data").is_some()
            && self.client.code_action_resolve(&server)
            && action.get("edit").is_none()
        {
            self.request(
                server,
                "codeAction/resolve",
                action.clone(),
                target,
                RequestKind::ApplyAction(action, review),
                editor.revision,
            );
        } else {
            self.apply_action(&server, &action, editor, review);
        }
    }

    pub fn rename_dialog(&mut self, ctx: &egui::Context, editor: &Editor) {
        let Some(rename) = &mut self.rename else {
            return;
        };
        let mut submit = false;
        let mut cancel = false;
        let response = dialog::show(ctx, egui::Id::new("rename symbol"), 350.0, |ui| {
            dialog::heading(ui, "Rename Symbol");
            let label = ui.label("New name");
            let input = ui
                .add(theme::text_field(&mut rename.text).desired_width(f32::INFINITY))
                .labelled_by(label.id);
            if std::mem::take(&mut rename.focus) {
                input.request_focus();
            }
            if let Some((_, span)) = rename
                .declarations
                .iter()
                .find(|(name, _)| name == rename.text.trim())
            {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!(
                        "This name is also declared on line {}. Check the scope in the preview.",
                        span.start.line + 1
                    ),
                );
            }
            dialog::footer(ui, |ui| {
                let enabled = !rename.text.trim().is_empty();
                submit = theme::primary_action(ui, enabled, "Rename").clicked()
                    || (enabled
                        && input.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter)));
                cancel = ui.add(theme::action_button("Cancel")).clicked();
            });
        });
        if submit {
            let rename = self.rename.take().expect("open rename dialog");
            if rename.target.document(editor).is_some() {
                let mut params = rename.target.params();
                params["newName"] = json!(rename.text.trim());
                self.request(
                    rename.server,
                    "textDocument/rename",
                    params,
                    rename.target,
                    RequestKind::Rename,
                    editor.revision,
                );
            }
        } else if cancel || response.should_close() {
            self.rename = None;
        }
    }

    fn act(&mut self, action: Action, editor: &Editor) {
        if matches!(action, Action::Complete | Action::TypeMatchingCompletion) {
            self.dismiss_completion();
            if editor.multiple_cursors() {
                return;
            }
        }
        if let Some(target) = Target::active(editor) {
            self.send_action(action, target, false, editor);
        }
    }

    fn send_action(&mut self, action: Action, target: Target, automatic: bool, editor: &Editor) {
        if matches!(
            action,
            Action::Macro | Action::ExternalDocs | Action::RustInspection(_)
        ) {
            if target
                .path
                .extension()
                .is_some_and(|extension| extension == "rs")
            {
                let (method, kind) = match action {
                    Action::Macro => ("rust-analyzer/expandMacro", RequestKind::Macro),
                    Action::ExternalDocs => {
                        ("experimental/externalDocs", RequestKind::ExternalDocs)
                    }
                    Action::RustInspection(inspection) => {
                        (inspection.method(), RequestKind::RustInspection(inspection))
                    }
                    _ => unreachable!(),
                };
                self.request(
                    "rust".into(),
                    method,
                    target.params(),
                    target,
                    kind,
                    editor.revision,
                );
            }
            return;
        }
        let Some(server) = self.server_key(&target) else {
            if matches!(action, Action::Complete) {
                self.complete_from_buffer(target, automatic, editor);
            }
            return;
        };
        let fallback = self
            .client
            .companion(&server)
            .filter(|companion| self.client.supported(companion, action.capability()))
            .map(str::to_owned);
        let prefer_companion = server == "vue"
            && matches!(
                action,
                Action::Definition
                    | Action::QuickDefinition
                    | Action::TypeDefinition
                    | Action::QuickTypeDefinition
                    | Action::References
            );
        let (server, fallback) = match fallback {
            Some(companion) if !self.client.supported(&server, action.capability()) => {
                (companion, None)
            }
            Some(companion) if prefer_companion => (companion, Some(server)),
            fallback => (server, fallback),
        };
        if matches!(action, Action::Complete)
            && self.command_completion
            && (!automatic
                || target.document(editor).is_some_and(|doc| {
                    target
                        .selection
                        .end
                        .offset(&doc.text)
                        .is_some_and(|offset| doc.text[..offset].ends_with('.'))
                }))
        {
            self.request_contextual_completion(&server, &target, editor);
        }
        self.send_action_to(action, target, automatic, editor, server, fallback);
    }

    fn send_action_to(
        &mut self,
        action: Action,
        target: Target,
        automatic: bool,
        editor: &Editor,
        server: String,
        fallback: Option<String>,
    ) {
        if !self.client.supported(&server, action.capability()) {
            if matches!(action, Action::Complete) {
                self.complete_from_buffer(target, automatic, editor);
            } else if !automatic {
                let status = self.client.status(Some(&server));
                self.tell(if status == "Code intelligence" {
                    "This language server does not provide that action".into()
                } else {
                    status
                });
            }
            return;
        }
        let mut params = target.params();
        let (method, kind) = match action {
            Action::Complete => {
                let trigger = target.document(editor).and_then(|doc| {
                    let offset = target.selection.end.offset(&doc.text)?;
                    doc.text[..offset].chars().next_back()
                });
                params["context"] = if automatic
                    && let Some(ch) =
                        trigger.filter(|&ch| self.client.completion_trigger(&server, ch))
                {
                    json!({"triggerKind": 2, "triggerCharacter": ch})
                } else {
                    json!({"triggerKind": 1})
                };
                (
                    "textDocument/completion",
                    RequestKind::Complete { automatic },
                )
            }
            Action::TypeMatchingCompletion => {
                let Some(required) = target.document(editor).and_then(completion::expected_type)
                else {
                    self.tell(
                        "Place the caret at the start of an explicitly typed initializer.".into(),
                    );
                    return;
                };
                params["context"] = json!({"triggerKind": 1});
                (
                    "textDocument/completion",
                    RequestKind::TypeMatchingCompletion(required),
                )
            }
            Action::Documentation => ("textDocument/hover", RequestKind::Hover { automatic }),
            Action::TypeInfo => ("textDocument/hover", RequestKind::TypeInfo),
            Action::DataFlow(incoming) => (
                "textDocument/documentHighlight",
                RequestKind::DataFlow(incoming),
            ),
            Action::Signature => ("textDocument/signatureHelp", RequestKind::Signature),
            Action::Definition => (
                "textDocument/definition",
                RequestKind::Locations {
                    title: "Definitions",
                    jump_single: true,
                },
            ),
            Action::QuickDefinition => (
                "textDocument/definition",
                RequestKind::NavigationLocations(LocationMode::Definition),
            ),
            Action::Implementation => (
                "textDocument/implementation",
                RequestKind::Locations {
                    title: "Implementations",
                    jump_single: true,
                },
            ),
            Action::TypeDefinition => (
                "textDocument/typeDefinition",
                RequestKind::Locations {
                    title: "Type Definitions",
                    jump_single: true,
                },
            ),
            Action::QuickTypeDefinition => (
                "textDocument/typeDefinition",
                RequestKind::NavigationLocations(LocationMode::TypeDefinition),
            ),
            Action::References | Action::ShowUsages | Action::FileUsages => {
                params["context"] =
                    json!({"includeDeclaration": self.navigation.includes_usage_declaration()});
                (
                    "textDocument/references",
                    match action {
                        Action::ShowUsages => {
                            RequestKind::NavigationLocations(LocationMode::Usages)
                        }
                        Action::FileUsages => RequestKind::FileUsages,
                        _ => RequestKind::Locations {
                            title: "Usages",
                            jump_single: false,
                        },
                    },
                )
            }
            Action::Outline => ("textDocument/documentSymbol", RequestKind::Outline),
            Action::HighlightUsages => ("textDocument/documentHighlight", RequestKind::Highlights),
            Action::ExpandSelection => {
                params["positions"] = json!([target.selection.end]);
                ("textDocument/selectionRange", RequestKind::SelectionRange)
            }
            Action::IncomingCalls
            | Action::OutgoingCalls
            | Action::Supertypes
            | Action::Subtypes => {
                let hierarchy = Hierarchy::from_action(action);
                (
                    hierarchy.prepare(),
                    RequestKind::PrepareHierarchy(hierarchy),
                )
            }
            Action::Rename => {
                if self.client.supported(&server, "renameProvider")
                    && self.client.rename_prepare(&server)
                {
                    ("textDocument/prepareRename", RequestKind::PrepareRename)
                } else {
                    self.open_rename(target, server, &Value::Null, editor);
                    return;
                }
            }
            Action::Actions
            | Action::Intentions
            | Action::Refactor
            | Action::OrganizeImports
            | Action::Assist(_) => {
                let only = match action {
                    Action::Refactor => Some("refactor"),
                    Action::OrganizeImports => Some("source.organizeImports"),
                    Action::Assist(assist) => assist.requested_kind(),
                    _ => None,
                };
                let assist = match action {
                    Action::Assist(kind) => Some(kind),
                    _ => None,
                };
                let range = if assist.is_some() {
                    target.selection
                } else {
                    target
                        .document(editor)
                        .map_or(target.selection, |doc| word_span(doc, target.selection))
                };
                let diagnostics: Vec<_> = self
                    .client
                    .diagnostics()
                    .filter(|(path, value)| {
                        path == &target.path
                            && serde_json::from_value::<Span>(value["range"].clone()).is_ok_and(
                                |span| {
                                    span.start.line <= range.end.line
                                        && span.end.line >= range.start.line
                                },
                            )
                    })
                    .map(|(_, value)| value)
                    .collect();
                params = json!({"textDocument": params["textDocument"], "range": range, "context": {
                    "triggerKind": 1, "diagnostics": diagnostics
                }});
                if let Some(only) = only {
                    params["context"]["only"] = json!([only]);
                }
                (
                    "textDocument/codeAction",
                    RequestKind::Actions { only, assist },
                )
            }
            Action::Format | Action::FormatSelection => {
                let tab_size = target
                    .document(editor)
                    .filter(|doc| doc.syntax() == crate::editor::Syntax::Css)
                    .map_or(4, |doc| doc.syntax().indent_width());
                params = json!({"textDocument": params["textDocument"], "options": {"tabSize": tab_size, "insertSpaces": true}});
                let method = if matches!(action, Action::FormatSelection) {
                    params["range"] = json!(target.selection);
                    "textDocument/rangeFormatting"
                } else {
                    "textDocument/formatting"
                };
                (method, RequestKind::Format)
            }
            Action::Macro | Action::ExternalDocs | Action::RustInspection(_) => unreachable!(),
        };
        let completion_target = matches!(action, Action::Complete).then(|| target.clone());
        let queued = self.queue(
            server,
            method,
            params,
            Request {
                target,
                kind,
                revision: editor.revision,
                fallback: fallback.map(|server| (server, action, automatic)),
            },
        );
        if !queued && let Some(target) = completion_target {
            self.complete_from_buffer(target, automatic, editor);
        }
    }

    fn server_key(&self, target: &Target) -> Option<String> {
        Some(self.client.language(&target.path)?.key)
    }

    fn request(
        &mut self,
        server: String,
        method: &str,
        params: Value,
        target: Target,
        kind: RequestKind,
        revision: u64,
    ) {
        self.queue(
            server,
            method,
            params,
            Request {
                target,
                kind,
                revision,
                fallback: None,
            },
        );
    }

    fn queue(&mut self, server: String, method: &str, params: Value, request: Request) -> bool {
        let Some(id) = self.client.request(&server, method, params) else {
            return false;
        };
        self.pending.insert((server, id), request);
        true
    }

    fn receive(&mut self, reply: Reply, editor: &mut Editor) {
        let server = reply.server;
        let Some(request) = self.pending.remove(&(server.clone(), reply.id)) else {
            return;
        };
        let target = request.target;
        if matches!(
            request.kind,
            RequestKind::Complete { .. }
                | RequestKind::TypeMatchingCompletion(_)
                | RequestKind::Insert(..)
        ) && (!target.matches_caret(editor) || editor.multiple_cursors())
        {
            return;
        }
        let formatting = matches!(request.kind, RequestKind::Format);
        let document = if formatting || matches!(request.kind, RequestKind::PinnedUsages) {
            editor
                .documents()
                .iter()
                .find(|doc| doc.path == target.path && doc.revision == target.revision)
        } else {
            target.document(editor)
        };
        let Some(document) = document else {
            if formatting {
                self.tell("The file changed or closed. Request formatting again.".into());
            }
            return;
        };
        if let Some((fallback, action, automatic)) = request.fallback
            && reply.result.as_ref().map_or(true, empty_response)
        {
            self.send_action_to(action, target, automatic, editor, fallback, None);
            return;
        }
        let result = match reply.result {
            Ok(result) => result,
            Err(error) => {
                match request.kind {
                    RequestKind::Insert(item, acceptance) => {
                        self.insert(&target, &item, acceptance, editor);
                    }
                    RequestKind::Complete { automatic } => {
                        self.complete_from_buffer(target, automatic, editor);
                        if !automatic && self.completion.is_none() {
                            self.tell(error);
                        }
                    }
                    RequestKind::ApplyAction(original, review)
                        if request.revision == editor.revision
                            && original.get("command").is_some() =>
                    {
                        self.apply_action(&server, &original, editor, review);
                    }
                    RequestKind::Hover { automatic: true } => {
                        self.hover = Some((target, String::new()))
                    }
                    RequestKind::Hints | RequestKind::Outline => {}
                    RequestKind::WorkspaceSymbols(query) => {
                        self.navigation.symbol_reply = Some((query, Vec::new()))
                    }
                    _ => self.tell(error),
                }
                return;
            }
        };
        match request.kind {
            RequestKind::Complete { automatic } => {
                self.complete_from_server(server, target, &result, automatic, editor);
            }
            RequestKind::TypeMatchingCompletion(required) => {
                self.complete_by_type(server, target, &result, &required, editor);
            }
            RequestKind::CompletionCommands
                if self.command_completion
                    && request.revision == editor.revision
                    && target.matches_caret(editor) =>
            {
                self.receive_contextual_completion(server, target, request.revision, &result);
            }
            RequestKind::Insert(mut original, acceptance) => {
                if let (Some(item), Some(resolved)) = (original.as_object_mut(), result.as_object())
                {
                    item.extend(
                        resolved
                            .iter()
                            .map(|(key, value)| (key.clone(), value.clone())),
                    );
                }
                self.insert(&target, &original, acceptance, editor);
            }
            RequestKind::Hover { automatic } => {
                let description = documentation(&result["contents"]);
                if automatic {
                    if self
                        .hover_target
                        .as_ref()
                        .is_some_and(|(current, _)| current == &target)
                    {
                        self.hover = Some((target, description));
                    }
                } else if description.is_empty() {
                    self.tell("No documentation available".into());
                } else {
                    self.open_panel(Panel::Documentation(description));
                }
            }
            RequestKind::TypeInfo if target.matches_caret(editor) => {
                let description = documentation(&result["contents"]);
                if let Some(code) = first_code_block(&description) {
                    self.open_panel(Panel::Inspection("Type Info", code.to_owned()));
                } else {
                    self.tell("The language server did not report a type here.".into());
                }
            }
            RequestKind::DataFlow(incoming) if target.matches_caret(editor) => {
                let flow = data_flow(&result, target.selection.end, incoming);
                if flow.is_empty() {
                    self.tell("No classified reads or writes for this symbol were found.".into());
                } else {
                    let title = if incoming {
                        "Earlier Symbol Writes"
                    } else {
                        "Reads Before Next Write"
                    };
                    let locations = flow
                        .into_iter()
                        .map(|range| Location {
                            path: target.path.clone(),
                            range,
                            summary: None,
                        })
                        .collect();
                    self.open_panel(Panel::Locations(title, locations));
                }
            }
            RequestKind::Signature => {
                let index = result["activeSignature"].as_u64().unwrap_or(0) as usize;
                let signature = &result["signatures"][index];
                if let Some(label) = signature["label"].as_str() {
                    let contents = documentation(&signature["documentation"]);
                    self.open_panel(Panel::Documentation(format!("{label}\n\n{contents}")));
                } else {
                    self.tell("No parameter information available".into());
                }
            }
            RequestKind::Locations { title, jump_single } if target.matches_caret(editor) => {
                let mut locations = locations(&result);
                if title == "Definitions" {
                    navigation::prefer_nuxt_composable_sources(&target.path, &mut locations);
                }
                if title == "Usages" {
                    self.navigation.remember_usage_target(target, &locations);
                }
                match locations.as_slice() {
                    [] => self.tell(format!("No {} found", title.to_lowercase())),
                    [location] if jump_single => self.jump(editor, &location.path, location.range),
                    _ => self.open_panel(Panel::Locations(title, locations)),
                }
            }
            RequestKind::FileUsages if target.matches_caret(editor) => {
                let mut usages = locations(&result);
                usages.retain(|location| location.path == target.path);
                self.navigation.remember_usage_target(target, &usages);
                if usages.is_empty() {
                    self.tell("No usages found in this file".into());
                } else {
                    self.open_panel(Panel::Locations("Usages in File", usages));
                }
            }
            RequestKind::NavigationLocations(mode) if target.matches_caret(editor) => {
                let mut locations = locations(&result);
                if matches!(mode, LocationMode::Definition) {
                    navigation::prefer_nuxt_composable_sources(&target.path, &mut locations);
                }
                if matches!(mode, LocationMode::Usages) {
                    self.navigation
                        .remember_usage_target(target.clone(), &locations);
                }
                self.open_location_preview(target, mode, locations);
            }
            RequestKind::PinnedUsages => self.navigation.pin_locations(
                locations(&result)
                    .into_iter()
                    .map(|location| (location.path, location.range))
                    .collect(),
            ),
            RequestKind::Outline => self.finish_outline(target, &result, editor),
            RequestKind::Highlights if target.matches_caret(editor) => {
                self.navigation.highlights = Some((target, navigation::highlight_ranges(&result)));
            }
            RequestKind::SelectionRange if target.matches_caret(editor) => {
                if let Some(range) = navigation::next_selection(&result, document, target.selection)
                {
                    self.navigation.selection = Some((target, range));
                } else {
                    self.tell("There is no larger syntactic selection here".into());
                }
            }
            RequestKind::PrepareHierarchy(hierarchy) if target.matches_caret(editor) => {
                self.prepare_hierarchy(server, target, hierarchy, &result, editor);
            }
            RequestKind::Hierarchy(hierarchy) if target.matches_caret(editor) => {
                let items = hierarchy.locations(&result);
                if items.is_empty() {
                    self.tell(format!("No {} found", hierarchy.title().to_lowercase()));
                } else {
                    self.open_panel(Panel::Locations(hierarchy.title(), items));
                }
            }
            RequestKind::WorkspaceSymbols(query) => self.finish_workspace_symbols(query, &result),
            RequestKind::FileMove { old, new } if request.revision == editor.revision => {
                let edit = navigation::file_move_edit(&result, &old, &new);
                self.review_edit(&server, &edit, None, None, editor);
            }
            RequestKind::FileMove { .. } => {
                self.tell("The workspace changed. Request the move again.".into())
            }
            RequestKind::PrepareRename if target.matches_caret(editor) => {
                if result.is_null() {
                    self.tell("This symbol cannot be renamed".into());
                } else {
                    self.open_rename(target, server, &result, editor);
                }
            }
            RequestKind::Format => {
                let Some(uri) = file_uri(&target.path) else {
                    return;
                };
                let edit =
                    json!({"changes": {uri: result.as_array().cloned().unwrap_or_default()}});
                self.apply_workspace_edit(&server, editor, &edit);
            }
            RequestKind::Rename if request.revision == editor.revision => {
                self.review_edit(&server, &result, None, None, editor);
            }
            RequestKind::Macro if target.matches_caret(editor) => {
                if let Some(expansion) = result["expansion"].as_str() {
                    self.open_panel(Panel::Documentation(format!("```rust\n{expansion}\n```")));
                } else {
                    self.tell("Place the caret inside a Rust macro invocation.".into());
                }
            }
            RequestKind::RustInspection(inspection) if target.matches_caret(editor) => {
                if let Some(view) = result.as_str().filter(|view| !view.trim().is_empty()) {
                    let mut display = view.chars().take(100_000).collect::<String>();
                    if display.len() < view.len() {
                        display.push_str("\n… Output limited for display.");
                    }
                    self.open_panel(Panel::Inspection(inspection.title(), display));
                } else {
                    self.tell(format!("No {} is available here", inspection.title()));
                }
            }
            RequestKind::ExternalDocs if target.matches_caret(editor) => {
                let url = result.as_str().or_else(|| result["web"].as_str());
                if let Some(url) = url.and_then(|url| url::Url::parse(url).ok()).filter(|url| {
                    matches!(url.scheme(), "http" | "https")
                        && url.username().is_empty()
                        && url.password().is_none()
                }) {
                    self.open_panel(Panel::ExternalDocs(url.into()));
                } else {
                    self.tell("No external documentation link is available here".into());
                }
            }
            RequestKind::Actions { only, assist }
                if request.revision == editor.revision
                    && (assist.is_none() || target.matches_caret(editor)) =>
            {
                let actions: Vec<_> = result
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|action| {
                        assist.is_none_or(|assist| assist.matches(&server, action))
                            && only.is_none_or(|prefix| {
                                action["kind"]
                                    .as_str()
                                    .is_none_or(|kind| kind.starts_with(prefix))
                            })
                    })
                    .cloned()
                    .collect();
                if actions.is_empty() {
                    self.tell(assist.map_or_else(
                        || "No quick fixes or refactorings available here".into(),
                        |assist| {
                            format!(
                                "The language server did not offer ‘{}’ at this location",
                                assist.name()
                            )
                        },
                    ));
                } else if assist.is_some_and(Assist::silent) {
                    if let Some(action) = actions
                        .iter()
                        .filter(|action| action["disabled"].is_null())
                        .max_by_key(|action| action["isPreferred"] == true)
                        .cloned()
                    {
                        self.submit_code_action(target, server, action, false, editor);
                    } else {
                        self.tell("The cleanup action is currently disabled".into());
                    }
                } else {
                    self.open_panel(Panel::Actions {
                        target,
                        server,
                        revision: request.revision,
                        actions,
                        assist,
                    });
                }
            }
            RequestKind::ApplyAction(original, review) if request.revision == editor.revision => {
                self.apply_action(
                    &server,
                    if result.is_null() { &original } else { &result },
                    editor,
                    review,
                );
            }
            RequestKind::Hints => {
                let hints = result
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|hint| {
                        Some(Hint {
                            position: serde_json::from_value(hint["position"].clone()).ok()?,
                            label: if let Some(label) = hint["label"].as_str() {
                                label.to_owned()
                            } else {
                                hint["label"]
                                    .as_array()?
                                    .iter()
                                    .filter_map(|part| part["value"].as_str())
                                    .collect()
                            },
                        })
                    })
                    .collect();
                self.hints = Some((target, hints));
            }
            RequestKind::Rename | RequestKind::ApplyAction(..) => {
                self.tell("The editor changed. Request the code edit again.".into());
            }
            _ => {}
        }
    }

    fn open_rename(&mut self, target: Target, server: String, result: &Value, editor: &Editor) {
        let Some(doc) = target.document(editor) else {
            return;
        };
        let range = serde_json::from_value(result.get("range").unwrap_or(result).clone())
            .unwrap_or_else(|_| word_span(doc, target.selection));
        let text = result["placeholder"]
            .as_str()
            .or_else(|| range.bytes(&doc.text).map(|range| &doc.text[range]))
            .unwrap_or_default()
            .to_owned();
        let declarations = if doc.text.len() <= 256 * 1024 {
            crate::search::file_symbols(&doc.path, &doc.text)
                .into_iter()
                .filter(|(_, location)| *location != range)
                .collect()
        } else {
            Vec::new()
        };
        self.rename = Some(Rename {
            declarations,
            target,
            server,
            text,
            focus: true,
        });
    }

    fn apply_workspace_edit(&mut self, server: &str, editor: &mut Editor, edit: &Value) {
        let status = match self.client.apply_edit(server, editor, edit) {
            Ok(0) => "No code changes".into(),
            Ok(1) => "Updated 1 file. Changes are unsaved.".into(),
            Ok(count) => format!("Updated {count} files. Changes are unsaved."),
            Err(error) => error,
        };
        self.tell(status);
    }

    fn apply_action(&mut self, server: &str, action: &Value, editor: &mut Editor, review: bool) {
        let refactor = review
            || action["kind"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("refactor"));
        let command = if action["command"].is_string() {
            action
        } else {
            &action["command"]
        };
        if let Some(edit) = action.get("edit") {
            if needs_review(edit) || refactor {
                self.review_edit(
                    server,
                    edit,
                    None,
                    command.is_object().then(|| command.clone()),
                    editor,
                );
                return;
            }
            match self.client.apply_edit(server, editor, edit) {
                Ok(count) => self.tell(format!("Updated {count} files. Changes are unsaved.")),
                Err(error) => {
                    self.tell(error);
                    return;
                }
            }
        }
        if command.is_object()
            && let Err(error) = self
                .client
                .execute(server, command, editor.revision, refactor)
        {
            self.tell(error);
        }
    }

    fn review_edit(
        &mut self,
        server: &str,
        edit: &Value,
        id: Option<Value>,
        command: Option<Value>,
        editor: &Editor,
    ) {
        match self.client.preview(server, editor, edit) {
            Ok(receiver) => {
                self.open_panel(Panel::Review);
                self.review = Some(Review {
                    state: ReviewState::Preparing(receiver),
                    server: server.into(),
                    id,
                    command,
                });
            }
            Err(error) => {
                if let Some(id) = &id {
                    self.client.finish_edit(server, id, Err(&error));
                }
                self.tell(error);
            }
        }
    }

    pub(crate) fn review_local_edit(
        &mut self,
        root: &Path,
        editor: &Editor,
        edit: &Value,
    ) -> Result<(), String> {
        self.review_checked_local_edit(root, editor, edit, BTreeMap::new())
    }

    pub(crate) fn review_checked_local_edit(
        &mut self,
        root: &Path,
        editor: &Editor,
        edit: &Value,
        expected: BTreeMap<PathBuf, String>,
    ) -> Result<(), String> {
        let receiver = Preview::prepare_checked(root.to_owned(), editor, edit, expected)?;
        self.open_panel(Panel::Review);
        self.review = Some(Review {
            state: ReviewState::Preparing(receiver),
            server: String::new(),
            id: None,
            command: None,
        });
        Ok(())
    }

    fn poll_review(&mut self, ctx: &egui::Context) {
        let Some(review) = &mut self.review else {
            return;
        };
        let ReviewState::Preparing(receiver) = &review.state else {
            return;
        };
        let error = match receiver.try_recv() {
            Ok(Ok(preview)) => {
                review.state = ReviewState::Ready(preview);
                return;
            }
            Ok(Err(error)) => error,
            Err(TryRecvError::Disconnected) => "Refactoring preview was interrupted.".into(),
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(45));
                return;
            }
        };
        if let Some(id) = &review.id {
            self.client.finish_edit(&review.server, id, Err(&error));
        }
        self.review = None;
        self.panel = None;
        self.tell(error);
    }

    fn cancel_review(&mut self) {
        if let Some(review) = self.review.take()
            && let Some(id) = &review.id
        {
            self.client
                .finish_edit(&review.server, id, Err("Refactoring review was canceled"));
        }
    }

    fn apply_review(&mut self, editor: &mut Editor, root: &Path) {
        let Some(review) = self.review.take() else {
            return;
        };
        let ReviewState::Ready(preview) = review.state else {
            return;
        };
        let changed_resources = preview.changes_resources();
        let result = preview.apply(root, editor);
        if let Some(id) = &review.id {
            self.client.finish_edit(
                &review.server,
                id,
                result.as_ref().map(|_| ()).map_err(String::as_str),
            );
        }
        match result {
            Ok(count) => {
                self.changed_resources |= changed_resources;
                self.tell(format!(
                    "Applied {count} changes. Review and save edited files."
                ));
                if let Some(command) = &review.command
                    && let Err(error) =
                        self.client
                            .execute(&review.server, command, editor.revision, true)
                {
                    self.tell(error);
                }
            }
            Err(error) => self.tell(error),
        }
    }

    fn jump(&mut self, editor: &mut Editor, path: &Path, range: Span) {
        if let Err(error) = editor.jump_to(path, range) {
            self.tell(error.to_string());
        }
    }

    pub(crate) fn tell(&mut self, message: String) {
        self.notice = Some((message, Instant::now()));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActionSection {
    Common,
    Navigation,
    Usages,
    Refactor,
}

impl Action {
    pub(crate) const ITEMS: [(&'static str, &'static str, Self); 24] = [
        ("Complete", "Ctrl+Space", Self::Complete),
        ("Documentation", "F1", Self::Documentation),
        ("Parameter Info", "Ctrl+Shift+Space", Self::Signature),
        ("Go to Definition", "F12", Self::Definition),
        ("Go to Type Definition", "", Self::TypeDefinition),
        ("Find Usages", "Shift+F12", Self::References),
        ("Find Usages in File", "", Self::FileUsages),
        ("Rename Symbol…", "F2", Self::Rename),
        ("Quick Fixes and Refactorings…", "Cmd/Ctrl+.", Self::Actions),
        ("Format File", "Cmd/Ctrl+Alt+L", Self::Format),
        ("Expand Rust Macro", "", Self::Macro),
        ("Quick Definition", "", Self::QuickDefinition),
        ("Show Usages", "", Self::ShowUsages),
        ("Go to Implementation", "", Self::Implementation),
        ("File Structure", "", Self::Outline),
        ("Highlight Usages in File", "", Self::HighlightUsages),
        ("Expand Syntactic Selection", "", Self::ExpandSelection),
        ("Incoming Calls", "", Self::IncomingCalls),
        ("Outgoing Calls", "", Self::OutgoingCalls),
        ("Show Supertypes", "", Self::Supertypes),
        ("Show Subtypes", "", Self::Subtypes),
        ("Refactor This…", "", Self::Refactor),
        ("Organize Imports", "", Self::OrganizeImports),
        ("Show Intentions", "Alt+Enter", Self::Intentions),
    ];

    pub(crate) fn icon(self) -> Icon {
        match self {
            Self::Format
            | Self::Rename
            | Self::Actions
            | Self::Refactor
            | Self::OrganizeImports
            | Self::Intentions => Icon::Edit,
            Self::References | Self::FileUsages | Self::ShowUsages | Self::HighlightUsages => {
                Icon::Find
            }
            Self::Definition
            | Self::TypeDefinition
            | Self::QuickDefinition
            | Self::Implementation
            | Self::IncomingCalls
            | Self::OutgoingCalls
            | Self::Supertypes
            | Self::Subtypes => Icon::Reveal,
            Self::Documentation | Self::Signature | Self::TypeInfo => Icon::Help,
            Self::ExpandSelection => Icon::Select,
            _ => Icon::Code,
        }
    }

    pub(crate) fn section(self) -> ActionSection {
        use ActionSection::*;
        match self {
            Self::TypeDefinition
            | Self::QuickDefinition
            | Self::Implementation
            | Self::Outline
            | Self::IncomingCalls
            | Self::OutgoingCalls
            | Self::Supertypes
            | Self::Subtypes => Navigation,
            Self::FileUsages | Self::ShowUsages | Self::HighlightUsages | Self::ExpandSelection => {
                Usages
            }
            Self::Rename
            | Self::Refactor
            | Self::OrganizeImports
            | Self::Intentions
            | Self::Macro => Refactor,
            _ => Common,
        }
    }

    pub(crate) fn menu(
        ui: &mut egui::Ui,
        enabled: impl Fn(Self) -> bool,
        shortcut_label: impl Fn(&str, &str) -> String,
    ) -> Option<Self> {
        use ActionSection::*;
        let entries = |ui: &mut egui::Ui, section| {
            for (label, shortcut, action) in Self::ITEMS {
                if action.section() == section
                    && ui
                        .add_enabled(
                            enabled(action),
                            icons::button(action.icon(), label).style(|button| {
                                button.shortcut_text(shortcut_label(label, shortcut))
                            }),
                        )
                        .clicked()
                {
                    ui.close();
                    return Some(action);
                }
            }
            None
        };
        if let Some(action) = entries(ui, Common) {
            return Some(action);
        }
        for (section, icon, label) in [
            (Navigation, Icon::Reveal, "Navigation"),
            (Usages, Icon::Find, "Usages and Selection"),
            (Refactor, Icon::Edit, "Refactoring"),
        ] {
            if let Some(action) = icons::submenu(ui, icon, label, |ui| entries(ui, section))
                .inner
                .flatten()
            {
                return Some(action);
            }
        }
        None
    }

    fn capability(self) -> &'static str {
        match self {
            Self::Complete | Self::TypeMatchingCompletion => "completionProvider",
            Self::Documentation | Self::TypeInfo => "hoverProvider",
            Self::Signature => "signatureHelpProvider",
            Self::Definition | Self::QuickDefinition => "definitionProvider",
            Self::TypeDefinition | Self::QuickTypeDefinition => "typeDefinitionProvider",
            Self::References | Self::FileUsages | Self::ShowUsages => "referencesProvider",
            Self::Rename => "renameProvider",
            Self::Actions
            | Self::Intentions
            | Self::Refactor
            | Self::OrganizeImports
            | Self::Assist(_) => "codeActionProvider",
            Self::Format => "documentFormattingProvider",
            Self::FormatSelection => "documentRangeFormattingProvider",
            Self::Macro | Self::ExternalDocs | Self::RustInspection(_) => "",
            Self::Implementation => "implementationProvider",
            Self::Outline => "documentSymbolProvider",
            Self::HighlightUsages | Self::DataFlow(_) => "documentHighlightProvider",
            Self::ExpandSelection => "selectionRangeProvider",
            Self::IncomingCalls | Self::OutgoingCalls => "callHierarchyProvider",
            Self::Supertypes | Self::Subtypes => "typeHierarchyProvider",
        }
    }
}

fn diagnostic_visible(level: DiagnosticLevel, essential: bool, value: &Value) -> bool {
    level != DiagnosticLevel::Off
        && (!(essential || level == DiagnosticLevel::Errors) || value["severity"] == 1)
}

fn first_code_block(description: &str) -> Option<&str> {
    let (_, fragment) = description.split_once("```")?;
    let (_, fragment) = fragment.split_once('\n')?;
    let (body, _) = fragment.split_once("```")?;
    (!body.trim().is_empty()).then_some(body.trim())
}

fn data_flow(value: &Value, caret: Position, incoming: bool) -> Vec<Span> {
    let key = |position: Position| (position.line, position.character);
    let mut typed = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let span: Span = serde_json::from_value(entry["range"].clone()).ok()?;
            Some((span, entry["kind"].as_u64()?))
        })
        .collect::<Vec<_>>();
    typed.sort_unstable_by_key(|(span, _)| key(span.start));
    let caret = key(caret);
    if incoming {
        typed
            .into_iter()
            .filter(|(span, kind)| *kind == 3 && key(span.end) < caret)
            .map(|(span, _)| span)
            .collect()
    } else {
        typed
            .into_iter()
            .filter(|(span, _)| key(span.start) > caret)
            .take_while(|(_, kind)| *kind != 3)
            .filter_map(|(span, kind)| (kind == 2).then_some(span))
            .collect()
    }
}

fn popup_position(ctx: &egui::Context, anchor: egui::Pos2, width: f32, height: f32) -> egui::Pos2 {
    let area = ctx.content_rect();
    let x = anchor
        .x
        .clamp(area.left(), (area.right() - width).max(area.left()));
    let y = if anchor.y + height <= area.bottom() {
        anchor.y
    } else {
        (anchor.y - height - 23.0).max(area.top())
    };
    egui::pos2(x, y)
}

fn hover_area(ctx: &egui::Context, anchor: egui::Pos2, text: &str) {
    let position = popup_position(ctx, anchor + egui::vec2(12.0, 18.0), 420.0, 180.0);
    egui::Area::new(egui::Id::new("code hover"))
        .order(egui::Order::Tooltip)
        .fixed_pos(position)
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(405.0);
                let short: String = text
                    .lines()
                    .take(11)
                    .collect::<Vec<_>>()
                    .join("\n")
                    .chars()
                    .take(800)
                    .collect();
                documentation_ui(ui, &short, false);
            })
        });
}

fn empty_response(value: &Value) -> bool {
    value.is_null()
        || value.as_array().is_some_and(Vec::is_empty)
        || value["items"].as_array().is_some_and(Vec::is_empty)
}

fn documentation(value: &Value) -> String {
    match value {
        Value::Array(values) => values
            .iter()
            .map(documentation)
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::String(text) => text.clone(),
        Value::Object(object) => object
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

fn documentation_ui(ui: &mut egui::Ui, text: &str, selectable: bool) {
    for (index, part) in text.split("```").enumerate() {
        if part.trim().is_empty() {
            continue;
        }
        let content = if index % 2 == 0 {
            egui::RichText::new(part.trim())
        } else {
            let body = part.split_once('\n').map_or(part, |(_, body)| body);
            egui::RichText::new(body.trim_end()).monospace()
        };
        ui.add(egui::Label::new(content).selectable(selectable).wrap());
    }
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '$')
}

fn completion_word(doc: &Document, ch: char) -> bool {
    if doc.syntax() == crate::editor::Syntax::Css {
        ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') || !ch.is_ascii()
    } else {
        is_word(ch)
    }
}

fn completion_prefix(doc: &Document, offset: usize) -> &str {
    let start = doc.text[..offset]
        .char_indices()
        .rev()
        .find(|&(_, ch)| !completion_word(doc, ch))
        .map_or(0, |(byte, ch)| byte + ch.len_utf8());
    &doc.text[start..offset]
}

fn word_span(doc: &Document, selection: Span) -> Span {
    let mut range = selection;
    if range.start != range.end {
        return range;
    }
    if let Some(byte) = range.end.offset(&doc.text) {
        range.start.character -= completion_prefix(doc, byte).encode_utf16().count() as u32;
        range.end.character += doc.text[byte..]
            .chars()
            .take_while(|&ch| completion_word(doc, ch))
            .map(char::len_utf16)
            .sum::<usize>() as u32;
    }
    range
}

fn locations(value: &Value) -> Vec<Location> {
    let entries = value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
    entries
        .iter()
        .filter_map(|value| {
            let uri = value["uri"]
                .as_str()
                .or_else(|| value["targetUri"].as_str())?;
            let range = value.get("range").unwrap_or(&value["targetSelectionRange"]);
            Some(Location {
                path: file_path(uri)?,
                range: serde_json::from_value(range.clone()).ok()?,
                summary: None,
            })
        })
        .collect()
}

fn locations_ui(ui: &mut egui::Ui, root: &Path, locations: &[Location]) -> Option<(PathBuf, Span)> {
    let mut selected = None;
    for (index, location) in locations.iter().enumerate() {
        let display = location.path.strip_prefix(root).unwrap_or(&location.path);
        let caption = format!(
            "{}:{}:{}",
            display.display(),
            location.range.start.line.saturating_add(1),
            location.range.start.character.saturating_add(1)
        );
        let label = location.summary.as_deref().unwrap_or(&caption);
        let detail = location
            .summary
            .as_ref()
            .map(|_| RowDetail::Subtitle(&caption));
        let row = labeled_row(
            ui,
            (index, &location.path, &caption),
            label,
            false,
            None,
            detail,
        )
        .on_hover_text(location.summary.as_ref().map_or_else(
            || caption.clone(),
            |summary| format!("{summary}\n{caption}"),
        ));
        if row.clicked() {
            selected = Some((location.path.clone(), location.range));
        }
        theme::context_menu(&row).show(|ui| {
            if ui.button("Go to Location").clicked() {
                selected = Some((location.path.clone(), location.range));
                ui.close();
            }
            if ui.button("Copy Location").clicked() {
                ui.ctx().copy_text(caption.clone());
                ui.close();
            }
            if let Some(summary) = &location.summary
                && ui.button("Copy Message").clicked()
            {
                ui.ctx().copy_text(summary.clone());
                ui.close();
            }
        });
    }
    selected
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, thread};

    fn enter(editor: &mut Editor, ctx: &egui::Context, path: &Path, needle: &str, advance: usize) {
        let text = fs::read_to_string(path).unwrap();
        let byte = text.rfind(needle).unwrap() + advance;
        let position = Position::at(&text, byte);
        editor
            .jump_to(
                path,
                Span {
                    start: position,
                    end: position,
                },
            )
            .unwrap();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.ui(ui, path.parent().unwrap(), &[], &[], Default::default())
            });
        });
        assert_eq!(editor.active_document().unwrap().selection.end, position);
    }

    #[track_caller]
    fn wait(
        intelligence: &mut Intelligence,
        editor: &mut Editor,
        ctx: &egui::Context,
        when: impl Fn(&Intelligence, &Editor) -> bool,
    ) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            intelligence.poll(editor, ctx);
            if when(intelligence, editor) {
                return;
            }
            thread::sleep(Duration::from_millis(12));
        }
        let status = Target::active(editor)
            .and_then(|target| intelligence.server_key(&target))
            .map(|key| intelligence.client.status(Some(&key)));
        panic!(
            "Language server check timed out, status {status:?}, notice {:?}",
            intelligence.notice
        );
    }

    #[test]
    #[ignore = "requires vscode-css-language-server on PATH"]
    fn real_css_server_completes_properties_reports_problems_and_formats() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let completion_path = root.join("completion.css");
        let completion_source = ".card { background-col }\n";
        fs::write(&completion_path, completion_source).unwrap();
        let path = root.join("styles.css");
        let source =
            ":root{--accent-color:#69c}\n.card{color:var(--accent-color);sill-unknown:1}\n";
        fs::write(&path, source).unwrap();
        let ctx = egui::Context::default();
        let mut editor = Editor::default();
        let mut intelligence = Intelligence::new(root.clone());

        enter(
            &mut editor,
            &ctx,
            &completion_path,
            "background-col",
            "background-col".len(),
        );
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.client.supported("css", "completionProvider")
        });
        intelligence.act(Action::Complete, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.completion.as_ref().is_some_and(|completion| {
                completion
                    .items
                    .iter()
                    .any(|item| item["label"] == "background-color")
            })
        });
        let mut completion = intelligence.completion.take().unwrap();
        completion.selected = completion
            .items
            .iter()
            .position(|item| item["label"] == "background-color")
            .unwrap();
        intelligence.choose_completion(completion, Acceptance::Insert, &mut editor);
        assert!(
            editor
                .active_document()
                .unwrap()
                .text
                .contains("background-color:")
        );
        assert_eq!(
            fs::read_to_string(&completion_path).unwrap(),
            completion_source
        );

        enter(&mut editor, &ctx, &path, "sill-unknown", 2);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel
                .markers(&path)
                .iter()
                .any(|marker| marker.message.contains("sill-unknown"))
        });
        assert!(intelligence.problem_counts(&path).1 > 0);
        intelligence.set_diagnostic_level(path.clone(), DiagnosticLevel::Off);
        assert_eq!(intelligence.problem_counts(&path), (0, 0));
        intelligence.set_diagnostic_level(path.clone(), DiagnosticLevel::default());
        intelligence.run_action(Action::Format, &mut editor, &root);
        wait(&mut intelligence, &mut editor, &ctx, |_, editor| {
            editor
                .active_document()
                .unwrap()
                .text
                .contains("\n  color: var(--accent-color);")
        });
        assert_eq!(fs::read_to_string(path).unwrap(), source);
    }

    fn link_vue_dependencies(root: &Path) {
        let modules = crate::lsp::languages::npm_modules("vue-language-server")
            .expect("installed Vue language server");
        assert!(
            modules.join("vue/package.json").is_file(),
            "install the Vue runtime alongside the Vue language server for the test fixture"
        );
        std::os::unix::fs::symlink(modules, root.join("node_modules")).unwrap();
    }

    #[test]
    #[ignore = "requires Vue, TypeScript, and their language servers on PATH"]
    fn real_vue_server_resolves_component_usages_and_template_types() {
        check_vue(None, false);
    }

    #[test]
    #[ignore = "requires Vue, TypeScript, and their language servers on PATH"]
    fn real_vue_server_opens_nuxt_composable_definitions() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        link_vue_dependencies(&root);
        fs::create_dir_all(root.join(".nuxt/types")).unwrap();
        fs::create_dir_all(root.join("app/composables")).unwrap();
        fs::write(root.join("nuxt.config.ts"), "export default {}\n").unwrap();
        fs::write(
            root.join("tsconfig.json"),
            r#"{"files":[],"references":[{"path":"./.nuxt/tsconfig.app.json"}]}"#,
        )
        .unwrap();
        fs::write(
            root.join(".nuxt/tsconfig.app.json"),
            r#"{"compilerOptions":{"strict":true,"module":"esnext","moduleResolution":"bundler"},"include":["../app/**/*","./nuxt.d.ts"]}"#,
        )
        .unwrap();
        fs::write(
            root.join(".nuxt/nuxt.d.ts"),
            "/// <reference path=\"./types/imports.d.ts\" />\n",
        )
        .unwrap();
        fs::write(
            root.join(".nuxt/types/imports.d.ts"),
            r#"// Generated by auto imports
export {}
declare global {
  const useAnswer: typeof import('../../app/composables/use-answer')['default']
  const useCount: typeof import('../../app/composables/index').useCount
}
declare module 'vue' {
  interface ComponentCustomProperties {
    readonly useCount: import('vue').UnwrapRef<typeof import('../../app/composables/index')['useCount']>
  }
}
"#,
        )
        .unwrap();
        let answer = root.join("app/composables/use-answer.ts");
        fs::write(&answer, "export default function answer() { return 42 }\n").unwrap();
        let count = root.join("app/composables/count.ts");
        fs::write(&count, "export function useCount() { return 0 }\n").unwrap();
        fs::write(
            root.join("app/composables/index.ts"),
            "export { useCount } from './count'\n",
        )
        .unwrap();
        let app = root.join("app/app.vue");
        fs::write(
            &app,
            "<script setup lang=\"ts\">\nconst answer: string = useAnswer()\n</script>\n<template>{{ useCount() }} {{ answer }}</template>\n",
        )
        .unwrap();
        let script = root.join("app/page.ts");
        fs::write(&script, "export const answer = useAnswer()\n").unwrap();
        let ctx = egui::Context::default();
        let mut editor = Editor::default();
        let mut intelligence = Intelligence::new(root.clone());
        enter(&mut editor, &ctx, &app, "useAnswer", 3);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.markers(&app).iter().any(|marker| {
                marker
                    .message
                    .contains("Type 'number' is not assignable to type 'string'")
            })
        });

        intelligence.act(Action::Definition, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |_, editor| {
            editor.active_path() == Some(answer.as_path())
        });
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default()
                .show(ctx, |ui| editor.ui(ui, &root, &[], &[], Default::default()));
        });
        assert_eq!(
            editor.active_document().unwrap().selection.start.character,
            24
        );

        editor.navigate(false).unwrap();
        assert_eq!(editor.active_path(), Some(app.as_path()));

        enter(&mut editor, &ctx, &app, "{{ answer", 5);
        let text = &editor.active_document().unwrap().text;
        let clicked = Position::at(text, text.find("useCount").unwrap() + 3);
        intelligence.definition_at(&editor, clicked);
        wait(&mut intelligence, &mut editor, &ctx, |_, editor| {
            editor.active_path() == Some(count.as_path())
        });

        enter(&mut editor, &ctx, &script, "useAnswer", 3);
        intelligence.poll(&mut editor, &ctx);
        intelligence.act(Action::Definition, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |_, editor| {
            editor.active_path() == Some(answer.as_path())
        });
    }

    #[test]
    #[ignore = "requires npm and Vue fixture dependencies; see README"]
    fn real_vue_installs_missing_servers_when_opening_a_file() {
        let modules =
            std::env::var_os("SILL_VUE_TEST_NODE_MODULES").expect("Vue fixture dependencies");
        check_vue(Some(Path::new(&modules)), false);
    }

    #[test]
    #[ignore = "requires npm and Vue fixture dependencies; see README"]
    fn real_vue_adds_plugin_to_running_typescript() {
        let modules =
            std::env::var_os("SILL_VUE_TEST_NODE_MODULES").expect("Vue fixture dependencies");
        check_vue(Some(Path::new(&modules)), true);
    }

    fn check_vue(install_fixture: Option<&Path>, open_typescript_first: bool) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        if let Some(modules) = install_fixture {
            std::os::unix::fs::symlink(modules, root.join("node_modules")).unwrap();
        } else {
            link_vue_dependencies(&root);
        }
        fs::write(
            root.join("tsconfig.json"),
            r#"{
                "compilerOptions": {"strict": true},
                "vueCompilerOptions": {"strictTemplates": true},
                "include": ["*.ts", "*.vue"]
            }"#,
        )
        .unwrap();
        let component = root.join("UserCard.vue");
        fs::write(
            &component,
            "<script setup lang=\"ts\">\ndefineProps<{age: number}>()\n</script>\n\
             <template><p>{{ age }}</p></template>\n",
        )
        .unwrap();
        let types = root.join("types.ts");
        fs::write(&types, "export interface Name { first: string }\n").unwrap();
        let app = root.join("App.vue");
        fs::write(
            &app,
            r#"<script setup lang="ts">
import UserCard from './UserCard.vue'
import type { Name } from './types'
const user: { name: Name } = { name: { first: 'Sill' } }
</script>
<template>
  <UserCard :age="user.name.first" />
  <UserCard :age="123" />
  {{ user.name.first }}
</template>
"#,
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut editor = Editor::default();
        let mut intelligence = Intelligence::new(root);

        if open_typescript_first {
            // Opening TypeScript first also exercises reloading its session with
            // the Vue plugin once the second installation completes.
            enter(&mut editor, &ctx, &types, "Name", 1);
            intelligence.poll(&mut editor, &ctx);
            assert!(
                intelligence
                    .client
                    .installations()
                    .any(|name| name.contains("TypeScript"))
            );
            wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
                intel.client.supported("typescript", "definitionProvider")
            });
        }
        enter(&mut editor, &ctx, &app, "<UserCard", 4);
        if install_fixture.is_some() {
            intelligence.poll(&mut editor, &ctx);
            assert!(
                intelligence
                    .client
                    .installations()
                    .any(|name| name.contains("Vue"))
            );
            ctx.enable_accesskit();
            let frame = ctx.run(egui::RawInput::default(), |ctx| {
                egui::TopBottomPanel::bottom("installation-status").show(ctx, |ui| {
                    intelligence.installation_status(ui, &editor);
                });
            });
            assert!(
                frame
                    .platform_output
                    .accesskit_update
                    .unwrap()
                    .nodes
                    .iter()
                    .any(|(_, node)| {
                        node.role() == egui::accesskit::Role::ProgressIndicator
                            && node
                                .label()
                                .is_some_and(|label| label.starts_with("Installing Vue"))
                    })
            );
        }
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.markers(&app).iter().any(|marker| {
                marker.error
                    && marker.range.start.line == 6
                    && marker
                        .message
                        .contains("Type 'string' is not assignable to type 'number'")
            })
        });
        intelligence.act(Action::Definition, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |_, editor| {
            editor.active_path() == Some(component.as_path())
        });

        enter(&mut editor, &ctx, &app, "<UserCard", 4);
        intelligence.act(Action::References, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            matches!(&intel.panel, Some(Panel::Locations("Usages", locations))
                if [1, 6, 7].into_iter().all(|line| locations.iter()
                    .any(|location| location.path == app && location.range.start.line == line)))
        });

        enter(&mut editor, &ctx, &app, ":age", 2);
        intelligence.act(Action::Documentation, &editor);
        wait(
            &mut intelligence,
            &mut editor,
            &ctx,
            |intel, _| matches!(&intel.panel, Some(Panel::Documentation(doc)) if doc.contains("age: number")),
        );

        enter(&mut editor, &ctx, &app, "user.name.first", 10);
        intelligence.act(Action::Complete, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.completion.as_ref().is_some_and(|completion| {
                completion.items.iter().any(|item| item["label"] == "first")
            })
        });

        enter(&mut editor, &ctx, &app, "user.name.first", 7);
        intelligence.act(Action::TypeDefinition, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |_, editor| {
            editor.active_path() == Some(types.as_path())
        });
    }

    #[test]
    #[ignore = "requires pyright, TypeScript, Vue, VS Code HTML servers and rust-analyzer on PATH"]
    fn real_servers_complete_navigate_refactor_and_report_problems() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        link_vue_dependencies(&root);
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            path
        };
        write(
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"module":"esnext","moduleResolution":"bundler"},"include":["*.ts","*.vue"]}"#,
        );
        let types = write(
            "types.ts",
            "export const account = { username: 'sill', active: true };\nexport function formatAccount(name: string) { return name.toUpperCase(); }\n",
        );
        let ts = write(
            "test.ts",
            "import { account } from './types';\naccount.username;\nconst flag: boolean = 'wrong';\n",
        );
        let python = write(
            "test.py",
            "def greet(name: str) -> str:\n    return name.upper()\n\nmessage = greet('sill')\n",
        );
        let auto_import = write("import.ts", "export {};\nconst output = formatAccou;\n");
        let quick_fix = write("quick-fix.ts", "const values = [1];\nvalues.lenght;\n");
        let vue = write(
            "App.vue",
            "<script setup lang=\"ts\">\nconst user = { name: 'Sill' }\n</script>\n<template>{{ user.name }}</template>\n",
        );
        let html = write("index.html", "<section id=\"home\"></section>\n");
        write(
            "Cargo.toml",
            "[package]\nname = \"sill-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        );
        let rust = write(
            "src/main.rs",
            "macro_rules! example { () => { let expanded_variable = 42; }; }\nfn greet(name: &str) -> &str { name }\nfn main() { let _name = greet(\"Sill\"); example!(); }\n",
        );
        let ctx = egui::Context::default();
        let mut editor = Editor::default();
        let mut intelligence = Intelligence::new(root);

        enter(&mut editor, &ctx, &ts, "username", 2);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.markers(&ts).iter().any(|marker| marker.error)
        });
        intelligence.act(Action::Complete, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.completion.as_ref().is_some_and(|completion| {
                completion
                    .items
                    .iter()
                    .any(|item| item["label"] == "username")
            })
        });
        intelligence.completion = None;

        enter(&mut editor, &ctx, &ts, "username", 2);
        intelligence.act(Action::Definition, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |_, editor| {
            editor.active_path() == Some(types.as_path())
        });

        enter(&mut editor, &ctx, &ts, "username", 2);
        intelligence.act(Action::References, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            matches!(&intel.panel, Some(Panel::Locations("Usages", locations))
                if locations.iter().any(|location| location.path == types))
        });
        intelligence.act(Action::Rename, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.rename.is_some()
        });
        let target = intelligence.rename.take().unwrap().target;
        let mut params = target.params();
        params["newName"] = json!("displayName");
        intelligence.request(
            "typescript".into(),
            "textDocument/rename",
            params,
            target,
            RequestKind::Rename,
            editor.revision,
        );
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel
                .review
                .as_ref()
                .is_some_and(|review| matches!(review.state, ReviewState::Ready(_)))
        });
        intelligence.apply_review(&mut editor, ts.parent().unwrap());
        assert!({
            [&types, &ts].iter().all(|path| {
                editor
                    .documents()
                    .iter()
                    .any(|doc| &doc.path == *path && doc.text.contains("displayName"))
            })
        });
        assert!(fs::read_to_string(&types).unwrap().contains("username"));

        enter(
            &mut editor,
            &ctx,
            &auto_import,
            "formatAccou",
            "formatAccou".len(),
        );
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            !intel.markers(&auto_import).is_empty()
        });
        intelligence.act(Action::Complete, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.completion.as_ref().is_some_and(|completion| {
                completion
                    .items
                    .iter()
                    .any(|item| item["label"] == "formatAccount")
            })
        });
        let mut completion = intelligence.completion.take().unwrap();
        completion.selected = completion
            .items
            .iter()
            .position(|item| item["label"] == "formatAccount")
            .unwrap();
        intelligence.choose_completion(completion, Acceptance::Insert, &mut editor);
        wait(&mut intelligence, &mut editor, &ctx, |_, editor| {
            editor.active_document().is_some_and(|doc| {
                doc.text.contains("import { formatAccount }")
                    && doc.text.contains("output = formatAccount;")
            })
        });

        enter(&mut editor, &ctx, &quick_fix, "lenght", 2);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            !intel.markers(&quick_fix).is_empty()
        });
        intelligence.act(Action::Actions, &editor);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            matches!(&intel.panel, Some(Panel::Actions { actions, .. })
                if actions.iter().any(|action| action["title"].as_str().is_some_and(|title| title.contains("length"))))
        });
        let Some(Panel::Actions {
            server, actions, ..
        }) = intelligence.panel.take()
        else {
            unreachable!()
        };
        let action = actions
            .iter()
            .find(|action| {
                action["title"]
                    .as_str()
                    .is_some_and(|title| title.contains("length"))
            })
            .unwrap();
        intelligence.apply_action(&server, action, &mut editor, false);
        wait(&mut intelligence, &mut editor, &ctx, |_, editor| {
            editor
                .active_document()
                .is_some_and(|doc| doc.text.contains("values.length"))
        });

        enter(&mut editor, &ctx, &python, "greet('", 2);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.client.supported("python", "hoverProvider")
        });
        intelligence.act(Action::Documentation, &editor);
        wait(
            &mut intelligence,
            &mut editor,
            &ctx,
            |intel, _| matches!(&intel.panel, Some(Panel::Documentation(doc)) if doc.contains("greet") && doc.contains("str")),
        );

        enter(&mut editor, &ctx, &vue, "user.name", 7);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.client.supported("vue", "hoverProvider")
        });
        intelligence.act(Action::Documentation, &editor);
        wait(
            &mut intelligence,
            &mut editor,
            &ctx,
            |intel, _| matches!(&intel.panel, Some(Panel::Documentation(doc)) if doc.contains("name") && doc.contains("string")),
        );

        enter(&mut editor, &ctx, &html, "<section", 3);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.client.supported("html", "hoverProvider")
        });
        intelligence.act(Action::Documentation, &editor);
        wait(
            &mut intelligence,
            &mut editor,
            &ctx,
            |intel, _| matches!(&intel.panel, Some(Panel::Documentation(doc)) if doc.contains("section")),
        );

        enter(&mut editor, &ctx, &rust, "greet(", 2);
        wait(&mut intelligence, &mut editor, &ctx, |intel, _| {
            intel.client.quiescent("rust")
        });
        intelligence.act(Action::Documentation, &editor);
        wait(
            &mut intelligence,
            &mut editor,
            &ctx,
            |intel, _| matches!(&intel.panel, Some(Panel::Documentation(doc)) if doc.contains("greet") && doc.contains("&str")),
        );
        enter(&mut editor, &ctx, &rust, "example!()", 3);
        intelligence.act(Action::Macro, &editor);
        wait(
            &mut intelligence,
            &mut editor,
            &ctx,
            |intel, _| matches!(&intel.panel, Some(Panel::Documentation(doc)) if doc.contains("let expanded_variable = 42")),
        );
    }
}
