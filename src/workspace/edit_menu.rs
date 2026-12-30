use super::{
    Dock, TASK_KINDS, Workspace, WorkspaceAction, navigation_tools::BookmarkAction,
    project_tools::Action as ProjectAction, search_tools::Action as SearchAction,
};
use crate::{
    editing::EditorCommand,
    editor::Split,
    git::{PendingLink, Provider},
    intelligence::Action as CodeAction,
    runner::{RunKind, TaskState},
    terminal::ToolTabAction,
    theme::{self, dialog},
};
use eframe::egui;
use std::path::Path;

mod macros;
mod queries;
mod table;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    CopyRich,
    CopySourcePath,
    CopyLink(Provider),
    CopyCurl,
    CopyJsonPointer,
    Delete,
    SearchSelection,
    ScrollToResults,
    StructuralSearch,
    StructuralReplace,
    XPath,
    FindXPath,
    UniqueXPath,
    JsonPath,
    UsageSettings,
    StepUsage(bool),
    RecentUsages,
    ContextInfo,
    ErrorDescription,
    SearchChanges,
    ManageMacros,
    PlayMacro,
    MacroActions,
    Bookmark(BookmarkAction),
    Symbols,
    EditTable,
    ViewTable,
    HiddenEditorTabs,
    ToolTabs(ToolTabAction),
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
        ("Copy as Rich Text", Self::CopyRich),
        ("Copy Path from Source Root", Self::CopySourcePath),
        (
            "Copy Link to GitHub Repository",
            Self::CopyLink(Provider::GitHub),
        ),
        (
            "Copy Link to GitLab Repository",
            Self::CopyLink(Provider::GitLab),
        ),
        (
            "Copy Link to Bitbucket Repository",
            Self::CopyLink(Provider::Bitbucket),
        ),
        ("Convert to cURL and Copy", Self::CopyCurl),
        ("Copy JSON Pointer", Self::CopyJsonPointer),
        ("Delete Selection or Project Entry", Self::Delete),
        ("Search in Selection Only", Self::SearchSelection),
        ("Scroll to Results During Typing", Self::ScrollToResults),
        ("Search Structurally…", Self::StructuralSearch),
        ("Replace Structurally…", Self::StructuralReplace),
        ("Evaluate XPath…", Self::XPath),
        ("Find by XPath…", Self::FindXPath),
        ("Show Unique XPath", Self::UniqueXPath),
        ("Evaluate JSONPath Expression…", Self::JsonPath),
        ("Find Usages Settings…", Self::UsageSettings),
        ("Next Highlighted Usage", Self::StepUsage(true)),
        ("Previous Highlighted Usage", Self::StepUsage(false)),
        ("Recent Find Usages", Self::RecentUsages),
        ("Context Info", Self::ContextInfo),
        ("Error Description", Self::ErrorDescription),
        ("Search In Changes", Self::SearchChanges),
        ("Edit Macros…", Self::ManageMacros),
        ("Play Saved Macros…", Self::PlayMacro),
        ("Macro Actions", Self::MacroActions),
        (
            "Add Bookmark to Another List",
            Self::Bookmark(BookmarkAction::AddToList),
        ),
        ("Rename Bookmark…", Self::Bookmark(BookmarkAction::Rename)),
        (
            "Remove Bookmark Mnemonic",
            Self::Bookmark(BookmarkAction::RemoveMnemonic),
        ),
        (
            "Previous Line Bookmark",
            Self::Bookmark(BookmarkAction::Previous),
        ),
        ("Next Line Bookmark", Self::Bookmark(BookmarkAction::Next)),
        (
            "Go to Bookmark Mnemonic…",
            Self::Bookmark(BookmarkAction::GoToMnemonic),
        ),
        ("Emoji & Symbols", Self::Symbols),
        ("Edit as Table", Self::EditTable),
        ("View as Table", Self::ViewTable),
        ("Show Hidden Editor Tabs", Self::HiddenEditorTabs),
        (
            "Pin Active Tool Window Tab",
            Self::ToolTabs(ToolTabAction::TogglePin),
        ),
        (
            "Select Next Tool Window Tab",
            Self::ToolTabs(ToolTabAction::Next),
        ),
        (
            "Select Previous Tool Window Tab",
            Self::ToolTabs(ToolTabAction::Previous),
        ),
        (
            "Close Active Tool Window Tab",
            Self::ToolTabs(ToolTabAction::Close),
        ),
        (
            "Close Other Tool Window Tabs",
            Self::ToolTabs(ToolTabAction::CloseOthers),
        ),
        (
            "Close All Tool Window Tabs",
            Self::ToolTabs(ToolTabAction::CloseAll),
        ),
        (
            "Split Tool Window Right",
            Self::ToolTabs(ToolTabAction::Split {
                direction: Split::Right,
                move_tab: false,
            }),
        ),
        (
            "Split and Move Tool Window Tab Right",
            Self::ToolTabs(ToolTabAction::Split {
                direction: Split::Right,
                move_tab: true,
            }),
        ),
        (
            "Split Tool Window Down",
            Self::ToolTabs(ToolTabAction::Split {
                direction: Split::Below,
                move_tab: false,
            }),
        ),
        (
            "Split and Move Tool Window Tab Down",
            Self::ToolTabs(ToolTabAction::Split {
                direction: Split::Below,
                move_tab: true,
            }),
        ),
        (
            "Unsplit Tool Window",
            Self::ToolTabs(ToolTabAction::Unsplit),
        ),
        (
            "Go to Next Tool Window Splitter",
            Self::ToolTabs(ToolTabAction::SwitchSplitter),
        ),
        (
            "Go to Previous Tool Window Splitter",
            Self::ToolTabs(ToolTabAction::SwitchSplitter),
        ),
        (
            "Group Tool Window Tabs",
            Self::ToolTabs(ToolTabAction::Group),
        ),
        (
            "Show List of Tool Window Tabs",
            Self::ToolTabs(ToolTabAction::List),
        ),
    ];
}

#[derive(Default)]
pub(super) struct State {
    dialog: Option<Dialog>,
    link: Option<PendingLink>,
    include_declaration: Option<bool>,
    file_usages_only: bool,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    clipboard: Option<arboard::Clipboard>,
}

enum Dialog {
    Table(table::Table),
    Macros(macros::Macros),
    Query(queries::Query),
    Symbols(String),
    UsageSettings,
    RecentUsages,
    ContextInfo(Vec<(String, crate::lsp::Position)>),
    Diagnostics(Vec<(String, String)>),
    UniqueXPath(String),
    HiddenEditorTabs(Vec<crate::editor::TabTarget>),
    OutputTabs,
}

impl Workspace {
    pub(super) fn edit_menu_enabled(&self, action: Action) -> bool {
        let path = self.editor.active_path();
        match action {
            Action::SearchSelection => {
                self.editor.has_primary_selection() || self.editor.find_is_open()
            }
            Action::ScrollToResults
            | Action::CopyRich
            | Action::StructuralSearch
            | Action::StructuralReplace
            | Action::Symbols => path.is_some(),
            Action::Delete => {
                if self.tree.has_focus() {
                    self.project_tools_enabled(ProjectAction::Trash)
                } else {
                    path.is_some()
                }
            }
            Action::CopySourcePath => self.edit_source_path().is_some(),
            Action::CopyLink(_) => path
                .and_then(|path| self.git.repository_relative_path(path))
                .is_some(),
            Action::CopyCurl => path.is_some_and(|path| extension(path, &["http", "rest"])),
            Action::CopyJsonPointer | Action::JsonPath => {
                path.is_some_and(|path| extension(path, &["json"]))
            }
            Action::XPath | Action::FindXPath | Action::UniqueXPath => {
                path.is_some_and(|path| extension(path, &["xml", "svg", "xhtml", "xsl", "xslt"]))
            }
            Action::UsageSettings => true,
            Action::StepUsage(_) => self.intelligence.has_highlighted_usage(&self.editor),
            Action::RecentUsages => self.intelligence.has_usage_history(),
            Action::ContextInfo => self
                .intelligence
                .enclosing_declarations(&self.editor)
                .next()
                .is_some(),
            Action::ErrorDescription => self
                .intelligence
                .caret_diagnostics(&self.editor)
                .next()
                .is_some(),
            Action::SearchChanges => {
                self.dock == Some(super::Dock::Commit) && self.git.active_diff_text().is_some()
            }
            Action::ManageMacros | Action::MacroActions => true,
            Action::PlayMacro => {
                path.is_some()
                    && !self.keymap.macro_busy()
                    && !self.keymap.saved_macros().is_empty()
            }
            Action::Bookmark(action) => self.bookmark_action_enabled(action),
            Action::EditTable | Action::ViewTable => path.is_some_and(table::Table::supports),
            Action::HiddenEditorTabs => self.editor.has_hidden_tabs(),
            Action::ToolTabs(action) => match self.dock {
                Some(Dock::Terminal) => self.terminal.tab_action_enabled(action),
                Some(Dock::Output) => match action {
                    ToolTabAction::List => true,
                    ToolTabAction::Next | ToolTabAction::Previous => {
                        self.active_output_tabs().count() > 1
                    }
                    _ => false,
                },
                _ => false,
            },
        }
    }

    pub(super) fn run_edit_menu(&mut self, action: Action, ctx: &egui::Context) {
        use Action::*;
        match action {
            SearchSelection => self.editor.toggle_find_selection(),
            ScrollToResults => self.editor.toggle_find_scroll(),
            Delete if self.tree.has_focus() => self.run_project_tool(ProjectAction::Trash, ctx),
            Delete => self.run_action(WorkspaceAction::Editor(EditorCommand::Delete), ctx),
            CopyRich => {
                if let Some((text, html)) = self.editor.rich_source()
                    && let Err(error) = self.edit_menu.rich_clipboard(text, html)
                {
                    self.error = Some(error);
                }
            }
            CopySourcePath => {
                if let Some(path) = self.edit_source_path() {
                    let relative = source_relative(&self.project.root, path)
                        .to_string_lossy()
                        .into_owned();
                    ctx.copy_text(relative);
                }
            }
            CopyLink(provider) => {
                self.edit_menu.link = None;
                match self.git.prepare_link(provider, &self.editor, ctx) {
                    Ok(link) => self.edit_menu.link = Some(link),
                    Err(error) => self.error = Some(error),
                }
                self.editor.focus();
            }
            CopyCurl => {
                if let Some(doc) = self.editor.active_document() {
                    let line = doc.text.as_bytes()[..self.editor.active_caret_offset()]
                        .iter()
                        .filter(|&&byte| byte == b'\n')
                        .count();
                    match super::dev_tools::curl_command(&doc.text, line) {
                        Ok(command) => ctx.copy_text(command),
                        Err(error) => self.error = Some(error),
                    }
                }
            }
            CopyJsonPointer => {
                if let Some(doc) = self.editor.active_document() {
                    match queries::json_pointer(&doc.text, self.editor.active_caret_offset()) {
                        Ok(pointer) if pointer.is_empty() => {
                            ctx.copy_text(pointer);
                            self.error =
                                Some("Copied the empty pointer for the JSON document root.".into());
                        }
                        Ok(pointer) => ctx.copy_text(pointer),
                        Err(error) => self.error = Some(error),
                    }
                }
            }
            StructuralSearch | StructuralReplace | XPath | FindXPath | JsonPath => {
                if let Some(doc) = self.editor.active_document() {
                    let kind = match action {
                        StructuralSearch => queries::Kind::StructuralSearch,
                        StructuralReplace => queries::Kind::StructuralReplace,
                        XPath => queries::Kind::XPath,
                        FindXPath => queries::Kind::FindXPath,
                        _ => queries::Kind::JsonPath,
                    };
                    self.edit_menu.dialog =
                        Some(Dialog::Query(queries::Query::document(kind, doc)));
                }
            }
            UniqueXPath => {
                if let Some(doc) = self.editor.active_document() {
                    match queries::unique_xpath(&doc.text, self.editor.active_caret_offset()) {
                        Ok(xpath) => self.edit_menu.dialog = Some(Dialog::UniqueXPath(xpath)),
                        Err(error) => self.error = Some(error),
                    }
                }
            }
            UsageSettings => self.edit_menu.dialog = Some(Dialog::UsageSettings),
            StepUsage(forward) => {
                if let Some(span) = self.intelligence.highlighted_usage(&self.editor, forward)
                    && let Some(doc) = self.editor.active_document()
                    && let Some(range) = span.bytes(&doc.text)
                {
                    self.editor.select_source_range(range);
                }
            }
            RecentUsages => self.edit_menu.dialog = Some(Dialog::RecentUsages),
            ContextInfo => {
                if let Some(document) = self.editor.active_document() {
                    let declarations = self
                        .intelligence
                        .enclosing_declarations(&self.editor)
                        .take(20)
                        .map(|(name, position)| {
                            let declaration = document
                                .text
                                .lines()
                                .nth(position.line as usize)
                                .map_or(name, str::trim)
                                .chars()
                                .take(360)
                                .collect();
                            (declaration, position)
                        })
                        .collect();
                    self.edit_menu.dialog = Some(Dialog::ContextInfo(declarations));
                }
            }
            ErrorDescription => {
                let diagnostics = self
                    .intelligence
                    .caret_diagnostics(&self.editor)
                    .take(16)
                    .map(|value| {
                        let severity = match value["severity"].as_u64() {
                            Some(1) => "Error",
                            Some(2) => "Warning",
                            Some(3) => "Information",
                            _ => "Diagnostic",
                        };
                        let label = value["source"].as_str().map_or_else(
                            || severity.to_owned(),
                            |source| format!("{severity} · {source}"),
                        );
                        let message = value["message"]
                            .as_str()
                            .unwrap_or_default()
                            .chars()
                            .take(12_000)
                            .collect();
                        (label, message)
                    })
                    .collect();
                self.edit_menu.dialog = Some(Dialog::Diagnostics(diagnostics));
            }
            SearchChanges => {
                if let Some(text) = self.git.active_diff_text() {
                    self.edit_menu.dialog = Some(Dialog::Query(queries::Query::diff(text)));
                }
            }
            ManageMacros | PlayMacro | MacroActions => {
                let mode = match action {
                    ManageMacros => macros::Mode::Edit,
                    PlayMacro => macros::Mode::Play,
                    _ => macros::Mode::Actions,
                };
                self.edit_menu.dialog = Some(Dialog::Macros(macros::Macros::new(mode)));
            }
            Bookmark(action) => self.run_bookmark_action(action, ctx),
            Symbols => self.edit_menu.dialog = Some(Dialog::Symbols(String::new())),
            EditTable | ViewTable => {
                if let Some(doc) = self.editor.active_document() {
                    match table::Table::open(doc, action == EditTable) {
                        Ok(table) => self.edit_menu.dialog = Some(Dialog::Table(table)),
                        Err(error) => self.error = Some(error.into()),
                    }
                }
            }
            HiddenEditorTabs => {
                self.edit_menu.dialog = Some(Dialog::HiddenEditorTabs(self.editor.hidden_tabs()))
            }
            ToolTabs(action) => match self.dock {
                Some(Dock::Terminal) => {
                    if self.terminal.run_tab_action(action, ctx) {
                        self.hide_dock();
                    }
                }
                Some(Dock::Output)
                    if matches!(action, ToolTabAction::Next | ToolTabAction::Previous) =>
                {
                    let next = if action == ToolTabAction::Next {
                        self.active_output_tabs()
                            .cycle()
                            .skip_while(|kind| *kind != self.output_kind)
                            .nth(1)
                    } else {
                        self.active_output_tabs()
                            .rev()
                            .cycle()
                            .skip_while(|kind| *kind != self.output_kind)
                            .nth(1)
                    };
                    if let Some(next) = next {
                        self.output_kind = next;
                    }
                }
                Some(Dock::Output) if action == ToolTabAction::List => {
                    self.edit_menu.dialog = Some(Dialog::OutputTabs);
                }
                _ => (),
            },
        }
        ctx.request_repaint();
    }

    fn edit_source_path(&self) -> Option<&Path> {
        (if self.tree.has_focus() {
            self.tree.selected_path()
        } else {
            self.editor.active_path()
        })
        .filter(|path| path.starts_with(&self.project.root))
    }

    fn active_output_tabs(&self) -> impl DoubleEndedIterator<Item = RunKind> + Clone + '_ {
        TASK_KINDS.into_iter().filter(|&kind| {
            self.index_for(kind).is_some()
                || self.output_state(kind) != TaskState::Ready
                || self.output_kind == kind
        })
    }

    pub(super) fn edit_menu_ui(&mut self, ctx: &egui::Context) {
        if let Some(link) = &self.edit_menu.link {
            match link.poll(&self.git, &self.editor, ctx) {
                Ok(false) => (),
                result => {
                    self.edit_menu.link = None;
                    if let Err(error) = result {
                        self.error = Some(error);
                    }
                }
            }
        }
        let Some(mut action) = self.edit_menu.dialog.take() else {
            return;
        };
        let close = match &mut action {
            Dialog::Table(table) => match table.ui(ctx) {
                table::Response::Keep => false,
                table::Response::Close => true,
                table::Response::Apply(text) => {
                    match self
                        .editor
                        .replace_active_version(&table.path, table.revision, text)
                    {
                        Ok(()) => true,
                        Err(error) => {
                            table.error(error.to_string());
                            false
                        }
                    }
                }
            },
            Dialog::Macros(macros) => {
                match macros.ui(ctx, &mut self.keymap, self.editor.active_path().is_some()) {
                    macros::Response::Keep => false,
                    macros::Response::Close => true,
                    macros::Response::Record => {
                        self.search_tool_action(SearchAction::RecordMacro, ctx);
                        true
                    }
                    macros::Response::Replay(commands) => {
                        self.editor.queue_macro(commands);
                        true
                    }
                }
            }
            Dialog::Query(query) => {
                let current = query.target.as_ref().is_none_or(|(path, revision)| {
                    self.editor
                        .active_document()
                        .is_some_and(|doc| &doc.path == path && &doc.revision == revision)
                });
                match query.ui(ctx, current) {
                    queries::Response::Keep => false,
                    queries::Response::Close => true,
                    queries::Response::Select(range) => {
                        self.editor.select_source_range(range);
                        true
                    }
                    queries::Response::Apply(text) => {
                        if let Some((path, revision)) = &query.target {
                            match self.editor.replace_active_version(path, *revision, text) {
                                Ok(()) => true,
                                Err(error) => {
                                    query.error(error.to_string());
                                    false
                                }
                            }
                        } else {
                            true
                        }
                    }
                }
            }
            Dialog::Symbols(filter) => {
                let (closed, character) = symbols_ui(ctx, filter);
                if let Some(character) = character {
                    let result = self.editor.insert_at_selection(character.to_string());
                    self.record_error("Couldn’t insert symbol", result);
                }
                closed || character.is_some()
            }
            Dialog::UsageSettings => {
                let mut launch = false;
                let mut closed = false;
                let response = dialog::show(
                    ctx,
                    egui::Id::new("reference search settings"),
                    460.0,
                    |ui| {
                        closed = dialog::header(ui, "Find Usages Settings");
                        let declaration = self.edit_menu.include_declaration.get_or_insert(true);
                        ui.checkbox(declaration, "Include declaration");
                        ui.checkbox(&mut self.edit_menu.file_usages_only, "Current file only");
                        let action = if self.edit_menu.file_usages_only {
                            CodeAction::FileUsages
                        } else {
                            CodeAction::References
                        };
                        launch = theme::primary_action(
                            ui,
                            self.intelligence.supports_action(action, &self.editor),
                            "Find Usages",
                        )
                        .clicked();
                    },
                );
                self.intelligence
                    .set_usage_declaration(self.edit_menu.include_declaration.unwrap_or(true));
                if launch {
                    let action = if self.edit_menu.file_usages_only {
                        CodeAction::FileUsages
                    } else {
                        CodeAction::References
                    };
                    self.intelligence
                        .run_action(action, &mut self.editor, &self.project.root);
                }
                launch || closed || response.should_close()
            }
            Dialog::RecentUsages => {
                let mut chosen = None;
                let mut closed = false;
                let response =
                    dialog::show(ctx, egui::Id::new("recent usage searches"), 605.0, |ui| {
                        closed = dialog::header(ui, "Recent Find Usages");
                        egui::ScrollArea::vertical()
                            .max_height(280.0)
                            .show(ui, |ui| {
                                for (index, label) in self
                                    .intelligence
                                    .usage_labels(&self.project.root)
                                    .enumerate()
                                {
                                    if ui.button(label).clicked() {
                                        chosen = Some(index);
                                    }
                                }
                            });
                    });
                if let Some(index) = chosen {
                    self.intelligence.reopen_usage_history(index, &self.editor);
                }
                chosen.is_some() || closed || response.should_close()
            }
            Dialog::UniqueXPath(path) => {
                let mut close = false;
                let response = dialog::show(ctx, egui::Id::new("unique XPath"), 550.0, |ui| {
                    close = dialog::header(ui, "Unique XPath");
                    ui.add(
                        egui::Label::new(egui::RichText::new(path.as_str()).monospace())
                            .selectable(true)
                            .wrap(),
                    );
                    if ui.button("Copy XPath").clicked() {
                        ctx.copy_text(path.clone());
                    }
                });
                close || response.should_close()
            }
            Dialog::HiddenEditorTabs(tabs) => {
                let mut chosen = None;
                let response =
                    dialog::show(ctx, egui::Id::new("hidden editor tabs"), 510.0, |ui| {
                        let close = dialog::header(ui, "Hidden Editor Tabs");
                        egui::ScrollArea::vertical()
                            .max_height(270.0)
                            .show(ui, |ui| {
                                for (index, target) in tabs.iter().enumerate() {
                                    let relative = target
                                        .path
                                        .strip_prefix(&self.project.root)
                                        .unwrap_or(&target.path);
                                    if ui.button(relative.display().to_string()).clicked() {
                                        chosen = Some(index);
                                    }
                                }
                            });
                        close
                    });
                if let Some(index) = chosen
                    && !self.editor.activate_tab(&tabs[index])
                {
                    self.error = Some("The editor tab has already closed.".into());
                }
                chosen.is_some() || response.inner || response.should_close()
            }
            Dialog::OutputTabs => {
                let mut chosen = None;
                let response = dialog::show(ctx, egui::Id::new("output tab list"), 360.0, |ui| {
                    let close = dialog::header(ui, "Output Tabs");
                    for kind in self.active_output_tabs() {
                        if ui
                            .selectable_label(kind == self.output_kind, kind.to_string())
                            .clicked()
                        {
                            chosen = Some(kind);
                        }
                    }
                    close
                });
                if let Some(kind) = chosen {
                    self.output_kind = kind;
                }
                chosen.is_some() || response.inner || response.should_close()
            }
            Dialog::ContextInfo(declarations) => {
                let mut selected = None;
                let response =
                    dialog::show(ctx, egui::Id::new("declarations at caret"), 630.0, |ui| {
                        let close = dialog::header(ui, "Context Info");
                        egui::ScrollArea::vertical()
                            .max_height(280.0)
                            .show(ui, |ui| {
                                for (title, position) in declarations {
                                    let item = format!("{} · {title}", position.line + 1);
                                    if ui.button(egui::RichText::new(item).monospace()).clicked() {
                                        selected = Some(*position);
                                    }
                                }
                            });
                        close
                    });
                if let Some(position) = selected {
                    self.editor.jump_to_line(position);
                }
                selected.is_some() || response.inner || response.should_close()
            }
            Dialog::Diagnostics(diagnostics) => {
                let response =
                    dialog::show(ctx, egui::Id::new("diagnostics at caret"), 570.0, |ui| {
                        let close = dialog::header(ui, "Error Description");
                        egui::ScrollArea::vertical()
                            .max_height(280.0)
                            .show(ui, |ui| {
                                for (title, message) in diagnostics {
                                    ui.strong(title.as_str());
                                    ui.add(
                                        egui::Label::new(message.as_str()).selectable(true).wrap(),
                                    );
                                }
                            });
                        close
                    });
                response.inner || response.should_close()
            }
        };
        if close {
            self.editor.focus();
        } else {
            self.edit_menu.dialog = Some(action);
        }
    }

    pub(super) fn edit_menu_open(&self) -> bool {
        self.edit_menu.dialog.is_some()
    }

    pub(super) fn edit_menu_dirty(&self) -> bool {
        matches!(&self.edit_menu.dialog, Some(Dialog::Table(table)) if table.dirty)
    }

    pub(super) fn apply_edit_menu_draft(&mut self) -> std::io::Result<()> {
        if let Some(Dialog::Table(table)) = &mut self.edit_menu.dialog
            && table.dirty
        {
            let text = table.draft_text().map_err(std::io::Error::other)?;
            self.editor
                .replace_active_version(&table.path, table.revision, text)?;
            if let Some(document) = self.editor.active_document() {
                table.revision = document.revision;
            }
            table.dirty = false;
        }
        Ok(())
    }
}

fn extension(path: &Path, names: &[&str]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| names.iter().any(|name| ext.eq_ignore_ascii_case(name)))
}

fn source_relative<'a>(root: &Path, path: &'a Path) -> &'a Path {
    let source_root = path
        .ancestors()
        .skip(1)
        .take_while(|ancestor| ancestor.starts_with(root))
        .find(|ancestor| {
            ancestor
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| matches!(name, "src" | "source" | "sources"))
        });
    path.strip_prefix(source_root.unwrap_or(root))
        .unwrap_or(path)
}

impl State {
    #[cfg(target_os = "macos")]
    fn rich_clipboard(&mut self, text: String, html: String) -> Result<(), String> {
        use objc2_app_kit::NSPasteboard;
        use objc2_foundation::{NSArray, NSString};
        let clipboard = NSPasteboard::generalPasteboard();
        let plain = NSString::from_str("public.utf8-plain-text");
        let rich = NSString::from_str("public.html");
        // The data is supplied immediately, so no pasteboard owner callback is needed.
        unsafe {
            clipboard.declareTypes_owner(&NSArray::from_slice(&[&*plain, &*rich]), None);
        }
        if clipboard.setString_forType(&NSString::from_str(&text), &plain)
            && clipboard.setString_forType(&NSString::from_str(&html), &rich)
        {
            Ok(())
        } else {
            Err("Couldn’t put rich text on the clipboard.".into())
        }
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    fn rich_clipboard(&mut self, text: String, html: String) -> Result<(), String> {
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new().map_err(|error| error.to_string())?);
        }
        if let Some(clipboard) = &mut self.clipboard {
            clipboard
                .set_html(html, Some(text))
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    fn rich_clipboard(&mut self, _text: String, _html: String) -> Result<(), String> {
        Err("Rich clipboard data is unavailable on this platform.".into())
    }
}

const SYMBOLS: &[(char, &str)] = &[
    ('😀', "grinning face"),
    ('🙂', "smile"),
    ('😂', "laughing with tears"),
    ('🎉', "celebration party"),
    ('✨', "sparkles"),
    ('🚀', "rocket"),
    ('♥', "heart"),
    ('⚡', "lightning"),
    ('✅', "green check"),
    ('👍', "thumbs up"),
    ('🛠', "tools"),
    ('🐛', "bug"),
    ('🧪', "test tube science"),
    ('📎', "paperclip"),
    ('📌', "pin"),
    ('🔍', "search magnifying glass"),
    ('🔒', "lock"),
    ('⚠', "warning"),
    ('→', "right arrow"),
    ('←', "left arrow"),
    ('↔', "left right arrow"),
    ('↑', "up arrow"),
    ('↓', "down arrow"),
    ('✓', "check mark"),
    ('×', "multiplication"),
    ('÷', "division"),
    ('±', "plus minus"),
    ('≠', "not equal"),
    ('≤', "less than or equal"),
    ('≥', "greater than or equal"),
    ('∞', "infinity"),
    ('π', "pi"),
    ('Δ', "delta"),
    ('√', "square root"),
    ('°', "degree"),
    ('µ', "micro"),
    ('©', "copyright"),
    ('®', "registered"),
    ('™', "trademark"),
    ('€', "euro"),
    ('£', "pound"),
    ('¥', "yen"),
    ('—', "em dash"),
    ('…', "ellipsis"),
    ('§', "section"),
    ('•', "bullet"),
];

fn symbols_ui(ctx: &egui::Context, filter: &mut String) -> (bool, Option<char>) {
    let mut selected = None;
    let mut closed = false;
    let response = dialog::show(ctx, egui::Id::new("editor symbol picker"), 470.0, |ui| {
        closed = dialog::header(ui, "Emoji & Symbols");
        ui.add(
            theme::text_field(filter)
                .hint_text("Search names or enter U+03C0")
                .char_limit(80)
                .desired_width(f32::INFINITY),
        );
        let query = filter.trim().to_lowercase();
        let unicode = query
            .strip_prefix("u+")
            .and_then(|digits| u32::from_str_radix(digits, 16).ok())
            .and_then(char::from_u32)
            .filter(|ch| !ch.is_control());
        if let Some(ch) = unicode
            && ui
                .button(format!("{ch}  Insert Unicode character"))
                .clicked()
        {
            selected = Some(ch);
        }
        egui::ScrollArea::vertical()
            .max_height(210.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for &(symbol, name) in SYMBOLS {
                        if (name.contains(&query) || symbol.to_string() == query)
                            && ui.button(symbol.to_string()).on_hover_text(name).clicked()
                        {
                            selected = Some(symbol);
                        }
                    }
                });
            });
    });
    (closed || response.should_close(), selected)
}
