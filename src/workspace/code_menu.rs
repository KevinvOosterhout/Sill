use super::{Dock, Workspace, WorkspaceAction, dev_tools::Inspector};
use crate::{
    editing::EditorCommand,
    intelligence::{
        Action as CodeIntelligence, Assist as CodeAssist, DiagnosticLevel, RustInspection,
    },
    lsp::{Position, Span, TextEdit},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

mod audit;
mod complete;
mod duplicates;
mod maintenance;
mod refactor;
mod stack;
mod structure;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Reformat,
    Editor(EditorCommand),
    Intelligence(CodeIntelligence),
    SaveTemplate,
    CycleWord(bool),
    InlineProposal,
    AcceptProposal(complete::Part),
    MoveElement(bool),
    Unwrap,
    StackTrace,
    RustRepl,
    Playground,
    ConfigureAnalysis,
    NamedInspection,
    OfflineInspection,
    Duplicates,
    Rearrange,
    Copyright,
    VulnerableDependencies,
    CiShell,
    CommandCompletion,
    ImportPopups,
    Include,
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
        ("Reformat File…", Self::Reformat),
        (
            "Expand Fold to Level 1",
            Self::Editor(EditorCommand::ExpandFoldDepth {
                depth: 1,
                all: false,
            }),
        ),
        (
            "Expand Fold to Level 2",
            Self::Editor(EditorCommand::ExpandFoldDepth {
                depth: 2,
                all: false,
            }),
        ),
        (
            "Expand Fold to Level 3",
            Self::Editor(EditorCommand::ExpandFoldDepth {
                depth: 3,
                all: false,
            }),
        ),
        (
            "Expand Fold to Level 4",
            Self::Editor(EditorCommand::ExpandFoldDepth {
                depth: 4,
                all: false,
            }),
        ),
        (
            "Expand Fold to Level 5",
            Self::Editor(EditorCommand::ExpandFoldDepth {
                depth: 5,
                all: false,
            }),
        ),
        (
            "Expand All Folds to Level 1",
            Self::Editor(EditorCommand::ExpandFoldDepth {
                depth: 1,
                all: true,
            }),
        ),
        (
            "Expand All Folds to Level 2",
            Self::Editor(EditorCommand::ExpandFoldDepth {
                depth: 2,
                all: true,
            }),
        ),
        (
            "Expand All Folds to Level 3",
            Self::Editor(EditorCommand::ExpandFoldDepth {
                depth: 3,
                all: true,
            }),
        ),
        (
            "Expand All Folds to Level 4",
            Self::Editor(EditorCommand::ExpandFoldDepth {
                depth: 4,
                all: true,
            }),
        ),
        (
            "Expand All Folds to Level 5",
            Self::Editor(EditorCommand::ExpandFoldDepth {
                depth: 5,
                all: true,
            }),
        ),
        (
            "Expand Doc Comments",
            Self::Editor(EditorCommand::FoldDocumentation(false)),
        ),
        (
            "Collapse Doc Comments",
            Self::Editor(EditorCommand::FoldDocumentation(true)),
        ),
        (
            "Fold Selection / Remove Region",
            Self::Editor(EditorCommand::FoldSelection),
        ),
        (
            "Fold Code Block",
            Self::Editor(EditorCommand::FoldCodeBlock),
        ),
        (
            "Quick Type Definition",
            Self::Intelligence(CodeIntelligence::QuickTypeDefinition),
        ),
        (
            "External Documentation",
            Self::Intelligence(CodeIntelligence::ExternalDocs),
        ),
        (
            "Override Methods…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::OverrideMethods)),
        ),
        (
            "Implement Methods…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::ImplementMethods)),
        ),
        (
            "Code Cleanup…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::Cleanup)),
        ),
        ("Save Selection as Live Template…", Self::SaveTemplate),
        (
            "Introduce Variable…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::IntroduceVariable)),
        ),
        (
            "Introduce Constant…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::IntroduceConstant)),
        ),
        (
            "Extract Method…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::ExtractMethod)),
        ),
        (
            "Extract Enum Variant",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::ExtractEnumVariant)),
        ),
        (
            "Extract Trait…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::ExtractTrait)),
        ),
        (
            "Extract Module…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::ExtractModule)),
        ),
        (
            "Extract Type Alias…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::ExtractTypeAlias)),
        ),
        (
            "Inline…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::Inline)),
        ),
        (
            "Promote Module to Directory",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::PromoteModule)),
        ),
        (
            "Downgrade Module to File",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::DowngradeModule)),
        ),
        (
            "Convert to Named Fields",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::NamedFields)),
        ),
        (
            "Convert to Tuple",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::TupleFields)),
        ),
        ("Cyclic Expand Word", Self::CycleWord(false)),
        (
            "Type-Matching Completion",
            Self::Intelligence(CodeIntelligence::TypeMatchingCompletion),
        ),
        ("Cyclic Expand Word (Backward)", Self::CycleWord(true)),
        ("Call Inline Completion", Self::InlineProposal),
        (
            "Insert Inline Proposal",
            Self::AcceptProposal(complete::Part::All),
        ),
        (
            "Insert Inline Proposal’s Word",
            Self::AcceptProposal(complete::Part::Word),
        ),
        (
            "Insert Inline Proposal’s Line",
            Self::AcceptProposal(complete::Part::Line),
        ),
        ("Move Element Left", Self::MoveElement(false)),
        ("Move Element Right", Self::MoveElement(true)),
        ("Unwrap/Remove…", Self::Unwrap),
        ("Analyze Stack Trace or Thread Dump…", Self::StackTrace),
        ("Rust REPL", Self::RustRepl),
        ("Share on Playground", Self::Playground),
        (
            "Show Rust Trait Obligations",
            Self::Intelligence(CodeIntelligence::RustInspection(
                RustInspection::Obligations,
            )),
        ),
        (
            "Show Rust MIR",
            Self::Intelligence(CodeIntelligence::RustInspection(RustInspection::BorrowMir)),
        ),
        ("Type Info", Self::Intelligence(CodeIntelligence::TypeInfo)),
        (
            "Data Flow to Here…",
            Self::Intelligence(CodeIntelligence::DataFlow(true)),
        ),
        (
            "Data Flow from Here…",
            Self::Intelligence(CodeIntelligence::DataFlow(false)),
        ),
        (
            "Silent Code Cleanup",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::SilentCleanup)),
        ),
        ("Configure Current File Analysis…", Self::ConfigureAnalysis),
        ("Run Inspection by Name…", Self::NamedInspection),
        ("View Offline Inspection Results…", Self::OfflineInspection),
        ("Locate Duplicates…", Self::Duplicates),
        ("Rearrange Code", Self::Rearrange),
        ("Update Copyright…", Self::Copyright),
        ("Vulnerable Dependencies…", Self::VulnerableDependencies),
        ("Inject Shell Script in GitLab CI/CD", Self::CiShell),
        ("Enable Command Completion", Self::CommandCompletion),
        ("Show Import Popups", Self::ImportPopups),
        (
            "Introduce Parameter Object…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::ParameterObject)),
        ),
        (
            "Introduce Parameter…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::IntroduceParameter)),
        ),
        (
            "Extract Interface…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::ExtractInterface)),
        ),
        (
            "Extract Superclass…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::ExtractSuperclass)),
        ),
        (
            "Extract Vue component",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::ExtractVueComponent)),
        ),
        (
            "Change Signature…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::ChangeSignature)),
        ),
        (
            "Pull Members Up…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::PullMembersUp)),
        ),
        (
            "Push Members Down…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::PushMembersDown)),
        ),
        (
            "Invert Boolean…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::InvertBoolean)),
        ),
        (
            "Safe Delete…",
            Self::Intelligence(CodeIntelligence::Assist(CodeAssist::SafeDelete)),
        ),
        ("Rust Include File…", Self::Include),
    ];
}

#[derive(Default)]
pub(super) struct State {
    reformat: bool,
    format_selection: bool,
    cycle: Option<complete::Cycle>,
    proposal: Option<complete::Proposal>,
    unwrap: Option<Unwrap>,
    stack: Option<stack::Stack>,
    playground: Option<(PathBuf, u64)>,
    analysis_settings: Option<(PathBuf, DiagnosticLevel)>,
    inspection: Option<InspectionDialog>,
    duplicates: Option<duplicates::Duplicates>,
    rearrange: Option<Rearrange>,
    copyright: Option<Copyright>,
    audit: Option<audit::Audit>,
    include: Option<Include>,
}

struct Unwrap {
    path: PathBuf,
    revision: u64,
    replacement: structure::Replacement,
}

struct InspectionDialog {
    inspector: Inspector,
    report: Option<String>,
}

struct Rearrange {
    path: PathBuf,
    revision: u64,
    output: Receiver<io::Result<String>>,
}

struct Copyright {
    path: PathBuf,
    revision: u64,
    owner: String,
    year: String,
    preview: Option<io::Result<String>>,
}

struct Include {
    path: PathBuf,
    revision: u64,
    selection: Span,
    name: String,
    error: Option<String>,
}

impl Workspace {
    pub(super) fn code_menu_enabled(&self, action: Action) -> bool {
        match action {
            Action::Reformat | Action::Editor(_) => self.editor.active_path().is_some(),
            Action::Intelligence(action) => self.intelligence.supports_action(action, &self.editor),
            Action::SaveTemplate => self.editor.has_primary_selection(),
            Action::CycleWord(_) | Action::InlineProposal => {
                self.editor.active_path().is_some()
                    && !self.editor.has_primary_selection()
                    && !self.editor.multiple_cursors()
            }
            Action::AcceptProposal(_) => self
                .code_menu
                .proposal
                .as_ref()
                .is_some_and(|proposal| proposal.visible(&self.editor).is_some()),
            Action::MoveElement(_) | Action::Unwrap => {
                self.editor.active_path().is_some() && !self.editor.multiple_cursors()
            }
            Action::StackTrace
            | Action::VulnerableDependencies
            | Action::RustRepl
            | Action::NamedInspection
            | Action::OfflineInspection
            | Action::CommandCompletion
            | Action::ImportPopups => true,
            Action::ConfigureAnalysis => self.editor.active_path().is_some(),
            Action::Duplicates => self.editor.has_primary_selection(),
            Action::Rearrange => {
                self.code_menu.rearrange.is_none()
                    && self
                        .editor
                        .active_path()
                        .is_some_and(|path| path.extension().is_some_and(|ext| ext == "json"))
            }
            Action::CiShell => self
                .editor
                .active_path()
                .is_some_and(crate::editor::ci_shell::supports),
            Action::Copyright => self
                .editor
                .active_path()
                .is_some_and(|path| copyright_style(path).is_some()),
            Action::Include => {
                self.editor.has_primary_selection()
                    && self
                        .editor
                        .active_path()
                        .is_some_and(|path| path.extension().is_some_and(|ext| ext == "rs"))
            }
            Action::Playground => self
                .editor
                .active_path()
                .is_some_and(|path| path.extension().is_some_and(|ext| ext == "rs")),
        }
    }

    pub(super) fn run_code_menu(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Reformat => {
                self.code_menu.reformat = true;
                self.code_menu.format_selection = self.editor.has_primary_selection();
            }
            Action::Editor(command) => self.editor.command(command),
            Action::Intelligence(action) => {
                self.intelligence
                    .run_action(action, &mut self.editor, &self.project.root);
            }
            Action::SaveTemplate => {
                if !self.editor.draft_selected_template() {
                    self.error = Some(
                        "Select up to 2,048 characters and 4 KiB to save as a template.".into(),
                    );
                }
            }
            Action::CycleWord(backward) => {
                let prior = self.code_menu.cycle.take();
                let result = complete::Cycle::expand(prior, &mut self.editor, backward);
                if let Some(result) = self.record_error("Couldn’t expand word", result) {
                    if result.is_none() {
                        self.error = Some("There are no nearby matches for this word.".into());
                    }
                    self.code_menu.cycle = result;
                }
            }
            Action::InlineProposal => {
                self.code_menu.proposal = self
                    .editor
                    .active_document()
                    .and_then(complete::Proposal::at);
                if self.code_menu.proposal.is_none() {
                    self.error = Some("No inline proposal matches nearby code.".into());
                } else {
                    self.editor.focus();
                }
            }
            Action::AcceptProposal(part) => {
                if let Some(proposal) = self.code_menu.proposal.take() {
                    let result = proposal.insert(&mut self.editor, part);
                    if let Some(result) = self.record_error("Couldn’t insert proposal", result) {
                        self.code_menu.proposal = result;
                    }
                }
            }
            Action::MoveElement(right) => {
                if let Some(replacement) = self
                    .editor
                    .active_document()
                    .and_then(|document| structure::move_element(document, right))
                {
                    self.apply_code_replacement(replacement);
                } else {
                    self.error = Some("Place the caret inside a comma-separated element with a neighbor in that direction.".into());
                }
            }
            Action::Unwrap => {
                self.code_menu.unwrap = self.editor.active_document().and_then(|doc| {
                    Some(Unwrap {
                        path: doc.path.clone(),
                        revision: doc.revision,
                        replacement: structure::unwrap(doc)?,
                    })
                });
                if self.code_menu.unwrap.is_none() {
                    self.error = Some("Place the caret in a parenthesized expression, or select a complete delimiter pair and its contents.".into());
                }
            }
            Action::StackTrace => self.code_menu.stack = Some(stack::Stack::default()),
            Action::RustRepl => {
                let result =
                    self.terminal
                        .new_tab(self.project.root.clone(), Some("evcxr".into()), ctx);
                if self
                    .record_error("Couldn’t open the Rust REPL terminal", result)
                    .is_some()
                {
                    self.show_dock(Dock::Terminal);
                }
            }
            Action::Playground => {
                self.code_menu.playground = self
                    .editor
                    .active_document()
                    .map(|doc| (doc.path.clone(), doc.revision));
            }
            Action::ConfigureAnalysis => {
                self.code_menu.analysis_settings = self
                    .editor
                    .active_path()
                    .map(|path| (path.to_path_buf(), self.intelligence.diagnostic_level(path)));
            }
            Action::NamedInspection | Action::OfflineInspection => {
                self.code_menu.inspection = Some(InspectionDialog {
                    inspector: Inspector::Cargo,
                    report: matches!(action, Action::OfflineInspection).then(String::new),
                });
            }
            Action::Duplicates => {
                let result = duplicates::Duplicates::start(&self.editor, &self.project.root, ctx);
                self.code_menu.duplicates =
                    self.record_error("Couldn’t locate duplicate code", result);
            }
            Action::Rearrange => self.start_rearranging(ctx),
            Action::VulnerableDependencies => {
                self.code_menu.audit = Some(audit::Audit::open(
                    self.project.root.clone(),
                    self.editor.active_path().map(Path::to_owned),
                    ctx,
                ));
            }
            Action::CiShell => {
                if let Some(enabled) = self.editor.toggle_ci_shell() {
                    let state = if enabled { "enabled" } else { "disabled" };
                    self.intelligence
                        .tell(format!("GitLab CI shell highlighting {state}."));
                }
            }
            Action::Copyright => {
                self.code_menu.copyright = self.editor.active_document().map(|doc| Copyright {
                    path: doc.path.clone(),
                    revision: doc.revision,
                    owner: String::new(),
                    year: String::new(),
                    preview: None,
                });
            }
            Action::CommandCompletion => self.intelligence.toggle_command_completion(),
            Action::ImportPopups => self.intelligence.toggle_import_popups(),
            Action::Include => {
                self.code_menu.include = self.editor.active_document().map(|doc| Include {
                    path: doc.path.clone(),
                    revision: doc.revision,
                    selection: doc.selection,
                    name: String::new(),
                    error: None,
                });
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn code_menu_ui(&mut self, ctx: &egui::Context) {
        self.inline_proposal_ui(ctx);
        self.unwrap_ui(ctx);
        self.stack_trace_ui(ctx);
        self.playground_ui(ctx);
        self.analysis_settings_ui(ctx);
        self.inspection_dialog_ui(ctx);
        self.include_file_ui(ctx);
        self.duplicates_ui(ctx);
        self.poll_rearrange();
        self.copyright_ui(ctx);
        if self
            .code_menu
            .audit
            .as_mut()
            .is_some_and(|audit| audit.ui(ctx, &self.project.root))
        {
            self.code_menu.audit = None;
            self.editor.focus();
        }
        if self.code_menu.reformat {
            let response = dialog::show(ctx, egui::Id::new("reformat-file"), 440.0, |ui| {
                let close = crate::theme::dialog::header(ui, "Reformat File");
                let can_format_selection = self.editor.has_primary_selection()
                    && self
                        .intelligence
                        .supports_action(CodeIntelligence::FormatSelection, &self.editor);
                if !can_format_selection {
                    self.code_menu.format_selection = false;
                }
                if let Some(path) = self.editor.active_path() {
                    ui.label(path.display().to_string());
                }
                ui.add_enabled_ui(can_format_selection, |ui| {
                    ui.checkbox(&mut self.code_menu.format_selection, "Selected text only");
                });
                let action = if self.code_menu.format_selection {
                    CodeIntelligence::FormatSelection
                } else {
                    CodeIntelligence::Format
                };
                let enabled = self.action_enabled(WorkspaceAction::Code(action));
                if !enabled {
                    ui.label("The active file has no formatter.");
                }
                let run = crate::theme::dialog::footer(ui, |ui| {
                    crate::theme::primary_action(ui, enabled, "Reformat").clicked()
                })
                .then_some(action);
                (close, run)
            });
            let (close, run) = response.inner;
            if close || run.is_some() || response.should_close() {
                self.code_menu.reformat = false;
            }
            if let Some(action) = run {
                if matches!(action, CodeIntelligence::Format) {
                    self.reformat_file();
                } else {
                    self.intelligence
                        .run_action(action, &mut self.editor, &self.project.root);
                }
            }
        }
    }

    pub(super) fn has_inline_proposal(&self) -> bool {
        self.code_menu
            .proposal
            .as_ref()
            .is_some_and(|proposal| proposal.visible(&self.editor).is_some())
    }

    pub(super) fn inline_proposal_action(&self) -> Action {
        if self.has_inline_proposal() {
            Action::AcceptProposal(complete::Part::All)
        } else {
            Action::InlineProposal
        }
    }

    pub(super) fn code_menu_open(&self) -> bool {
        self.code_menu.reformat
            || self.code_menu.unwrap.is_some()
            || self.code_menu.stack.is_some()
            || self.code_menu.playground.is_some()
            || self.code_menu.analysis_settings.is_some()
            || self.code_menu.inspection.is_some()
            || self.code_menu.duplicates.is_some()
            || self.code_menu.copyright.is_some()
            || self.code_menu.audit.is_some()
            || self.code_menu.include.is_some()
    }

    fn apply_code_replacement(&mut self, replacement: structure::Replacement) {
        let Some(document) = self.editor.active_document() else {
            return;
        };
        let range = Span {
            start: Position::at(&document.text, replacement.range.start),
            end: Position::at(&document.text, replacement.range.end),
        };
        let result = self.editor.apply_completion(
            TextEdit {
                range,
                new_text: replacement.text,
            },
            Vec::new(),
        );
        self.record_error("Couldn’t apply the code edit", result);
    }

    fn unwrap_ui(&mut self, ctx: &egui::Context) {
        let Some(review) = self.code_menu.unwrap.take() else {
            return;
        };
        let Some(doc) = self
            .editor
            .active_document()
            .filter(|doc| doc.path == review.path && doc.revision == review.revision)
        else {
            self.error = Some("The source changed. Request the unwrap again.".into());
            return;
        };
        let (old, new) = (
            &doc.text[review.replacement.range.clone()],
            &review.replacement.text,
        );
        let response = dialog::show(ctx, egui::Id::new("unwrap-code"), 560.0, |ui| {
            let close = dialog::header(ui, "Unwrap/Remove");
            egui::ScrollArea::vertical()
                .max_height(dialog::remaining_height(ui, 60.0).clamp(0.0, 320.0))
                .show(ui, |ui| {
                    for (title, text) in [("Before", old), ("After", new.as_str())] {
                        ui.strong(title);
                        ui.add(egui::Label::new(egui::RichText::new(text).monospace()).wrap());
                    }
                });
            let apply =
                dialog::footer(ui, |ui| theme::primary_action(ui, true, "Unwrap").clicked());
            (close, apply)
        });
        if response.inner.1 {
            self.apply_code_replacement(review.replacement);
        } else if !response.inner.0 && !response.should_close() {
            self.code_menu.unwrap = Some(review);
        } else {
            self.editor.focus();
        }
    }

    fn inline_proposal_ui(&mut self, ctx: &egui::Context) {
        let Some(proposal) = &self.code_menu.proposal else {
            return;
        };
        let Some(text) = proposal.visible(&self.editor) else {
            self.code_menu.proposal = None;
            return;
        };
        if self.code_menu_open() || egui::Popup::is_any_open(ctx) {
            return;
        }
        let Some(doc) = self.editor.active_document().filter(|doc| doc.focused) else {
            return;
        };
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("inline-proposal"),
        ))
        .text(
            doc.caret_anchor,
            egui::Align2::LEFT_BOTTOM,
            text,
            self.editor.font_id(),
            theme::colors(ctx).muted,
        );
    }

    fn stack_trace_ui(&mut self, ctx: &egui::Context) {
        let Some(stack) = &mut self.code_menu.stack else {
            return;
        };
        let (close, frame) = stack.show(ctx, &self.project.root);
        if close || frame.is_some() {
            self.code_menu.stack = None;
            self.editor.focus();
        }
        if let Some(frame) = frame {
            let result = frame.path.canonicalize().and_then(|path| {
                if !path.starts_with(&self.project.root) {
                    return Err(std::io::Error::other(
                        "The location is outside this project.",
                    ));
                }
                self.editor.jump_to(
                    &path,
                    Span {
                        start: frame.position,
                        end: frame.position,
                    },
                )
            });
            self.record_error("Couldn’t open the stack location", result);
        }
    }

    fn playground_ui(&mut self, ctx: &egui::Context) {
        let Some((path, revision)) = &self.code_menu.playground else {
            return;
        };
        let Some(document) = self
            .editor
            .active_document()
            .filter(|doc| &doc.path == path && &doc.revision == revision)
        else {
            self.code_menu.playground = None;
            return;
        };
        const MAX_SOURCE: usize = 8 * 1024;
        let response = dialog::show(ctx, egui::Id::new("rust-playground"), 540.0, |ui| {
            let close = dialog::header(ui, "Share on Rust Playground");
            let source = &document.text;
            ui.label(
                "Opening the Playground sends this source code to play.rust-lang.org in the URL.",
            );
            ui.label(path.display().to_string());
            if source.len() <= MAX_SOURCE {
                egui::ScrollArea::vertical()
                    .max_height(dialog::remaining_height(ui, 54.0).clamp(0.0, 260.0))
                    .show(ui, |ui| {
                        ui.monospace(source);
                    });
            } else {
                ui.label("The file is larger than 8 KiB. Share a smaller example.");
            }
            let open = dialog::footer(ui, |ui| {
                theme::primary_action(
                    ui,
                    !source.is_empty() && source.len() <= MAX_SOURCE,
                    "Open Playground",
                )
                .clicked()
            });
            if open {
                let mut url =
                    url::Url::parse("https://play.rust-lang.org/").expect("fixed Playground URL");
                url.query_pairs_mut()
                    .append_pair("edition", "2024")
                    .append_pair("code", source);
                ctx.open_url(egui::OpenUrl::new_tab(url.to_string()));
            }
            close || open
        });
        if response.inner || response.should_close() {
            self.code_menu.playground = None;
            self.editor.focus();
        }
    }

    fn analysis_settings_ui(&mut self, ctx: &egui::Context) {
        let Some((path, level)) = &mut self.code_menu.analysis_settings else {
            return;
        };
        let response = dialog::show(ctx, egui::Id::new("current-file-analysis"), 470.0, |ui| {
            let close = dialog::header(ui, "Configure Current File Analysis");
            ui.label(path.display().to_string());
            for (choice, label) in [
                (DiagnosticLevel::All, "Show all diagnostics"),
                (DiagnosticLevel::Errors, "Show errors only"),
                (DiagnosticLevel::Off, "Hide diagnostics"),
            ] {
                ui.radio_value(level, choice, label);
            }
            let apply = dialog::footer(ui, |ui| theme::primary_action(ui, true, "Apply").clicked());
            (close, apply)
        });
        if response.inner.1 {
            self.intelligence.set_diagnostic_level(path.clone(), *level);
        }
        if response.inner.0 || response.inner.1 || response.should_close() {
            self.code_menu.analysis_settings = None;
            self.editor.focus();
        }
    }

    fn inspection_dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(inspection) = &mut self.code_menu.inspection else {
            return;
        };
        let offline = inspection.report.is_some();
        let title = if offline {
            "View Offline Inspection Results"
        } else {
            "Run Inspection by Name"
        };
        let response = dialog::show(ctx, egui::Id::new("inspection-dialog"), 510.0, |ui| {
            let close = dialog::header(ui, title);
            for inspector in Inspector::ALL {
                ui.radio_value(&mut inspection.inspector, inspector, inspector.name());
            }
            if let Some(path) = &mut inspection.report {
                ui.add(
                    theme::text_field(path)
                        .desired_width(f32::INFINITY)
                        .hint_text("Inspection JSON report path"),
                );
            }
            let enabled = inspection
                .report
                .as_ref()
                .is_none_or(|path| !path.trim().is_empty());
            let submit = dialog::footer(ui, |ui| {
                theme::primary_action(
                    ui,
                    enabled,
                    if offline {
                        "Open Report"
                    } else {
                        "Run Inspection"
                    },
                )
                .clicked()
            });
            (close, submit)
        });
        if response.inner.1 {
            let inspection = self
                .code_menu
                .inspection
                .take()
                .expect("inspection form is open");
            if let Some(path) = inspection.report {
                let path = self.project.root.join(crate::app::expand_path(path.trim()));
                self.import_inspection(inspection.inspector, path, ctx);
            } else {
                self.run_named_inspection(inspection.inspector, ctx);
            }
        } else if response.inner.0 || response.should_close() {
            self.code_menu.inspection = None;
            self.editor.focus();
        }
    }

    fn duplicates_ui(&mut self, ctx: &egui::Context) {
        let Some(duplicates) = &mut self.code_menu.duplicates else {
            return;
        };
        let (close, jump) = duplicates.show(&self.editor, &self.project.root, ctx);
        if close || jump.is_some() {
            self.code_menu.duplicates = None;
            self.editor.focus();
        }
        if let Some((path, span)) = jump {
            let result = self.editor.jump_to(&path, span);
            self.record_error("Couldn’t open duplicate code", result);
        }
    }

    fn start_rearranging(&mut self, ctx: &egui::Context) {
        let Some(doc) = self.editor.active_document() else {
            return;
        };
        let text = doc.text.clone();
        let path = doc.path.clone();
        let revision = doc.revision;
        let (sender, output) = mpsc::channel();
        let repaint = ctx.clone();
        let viewport = ctx.viewport_id();
        let worker = std::thread::Builder::new()
            .name("sill-rearrange-json".into())
            .spawn(move || {
                let _ = sender.send(maintenance::rearrange_json(&text));
                repaint.request_repaint_of(viewport);
            });
        if self
            .record_error("Couldn’t start Rearrange Code", worker)
            .is_some()
        {
            self.code_menu.rearrange = Some(Rearrange {
                path,
                revision,
                output,
            });
        }
    }

    fn poll_rearrange(&mut self) {
        let Some(job) = &self.code_menu.rearrange else {
            return;
        };
        let output = match job.output.try_recv() {
            Ok(output) => output,
            Err(TryRecvError::Disconnected) => {
                Err(io::Error::other("The rearrangement was interrupted."))
            }
            Err(TryRecvError::Empty) => return,
        };
        let job = self
            .code_menu
            .rearrange
            .take()
            .expect("rearrangement was pending");
        let result = output.and_then(|text| {
            if self
                .editor
                .documents()
                .iter()
                .any(|doc| doc.path == job.path && doc.revision == job.revision)
            {
                self.editor
                    .stage_changes(&self.project.root, vec![job.path], |_, _| Ok(text.clone()))
            } else {
                Err(io::Error::other(
                    "The file changed while rearranging. Run the action again.",
                ))
            }
        });
        self.record_error("Couldn’t rearrange code", result);
    }

    fn copyright_ui(&mut self, ctx: &egui::Context) {
        let Some(copyright) = &mut self.code_menu.copyright else {
            return;
        };
        let Some(doc) = self
            .editor
            .active_document()
            .filter(|doc| doc.path == copyright.path && doc.revision == copyright.revision)
        else {
            self.code_menu.copyright = None;
            return;
        };
        let Some((prefix, suffix)) = copyright_style(&doc.path) else {
            self.code_menu.copyright = None;
            return;
        };
        let response = dialog::show(ctx, egui::Id::new("copyright-header"), 540.0, |ui| {
            let close = dialog::header(ui, "Update Copyright");
            let owner = ui.add(
                theme::text_field(&mut copyright.owner)
                    .char_limit(180)
                    .desired_width(f32::INFINITY)
                    .hint_text("Copyright owner"),
            );
            let year = ui.add(
                theme::text_field(&mut copyright.year)
                    .char_limit(4)
                    .desired_width(f32::INFINITY)
                    .hint_text("Year"),
            );
            if owner.changed() || year.changed() {
                copyright.preview = None;
            }
            if ui.button("Preview").clicked() {
                copyright.preview = Some(maintenance::copyright_header(
                    &doc.text,
                    prefix,
                    suffix,
                    &copyright.year,
                    &copyright.owner,
                ));
            }
            match &copyright.preview {
                Some(Ok(preview)) => {
                    if let Some(notice) = preview.lines().take(15).find(|line| {
                        line.starts_with(prefix)
                            && line[prefix.len()..].starts_with("Copyright (c) ")
                    }) {
                        ui.monospace(notice);
                    }
                }
                Some(Err(error)) => {
                    ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                }
                None => (),
            }
            let enabled = copyright.preview.as_ref().is_some_and(Result::is_ok);
            let apply = dialog::footer(ui, |ui| {
                theme::primary_action(ui, enabled, "Apply Header").clicked()
            });
            (close, apply)
        });
        if response.inner.1
            && let Some(Copyright {
                path,
                preview: Some(Ok(text)),
                ..
            }) = self.code_menu.copyright.take()
        {
            let result = self
                .editor
                .stage_changes(&self.project.root, vec![path], |_, _| Ok(text.clone()));
            self.record_error("Couldn’t update the copyright header", result);
            self.editor.focus();
        } else if response.inner.0 || response.should_close() {
            self.code_menu.copyright = None;
            self.editor.focus();
        }
    }

    fn include_file_ui(&mut self, ctx: &egui::Context) {
        let Some(form) = &mut self.code_menu.include else {
            return;
        };
        let Some(doc) = self.editor.active_document().filter(|doc| {
            doc.path == form.path
                && doc.revision == form.revision
                && doc.selection == form.selection
        }) else {
            self.code_menu.include = None;
            return;
        };
        let response = dialog::show(ctx, egui::Id::new("include-rust-file"), 520.0, |ui| {
            let close = dialog::header(ui, "Include File");
            ui.label("Move the selected Rust items to a new file beside this source and replace them with include!.");
            ui.add(
                theme::text_field(&mut form.name)
                    .hint_text("New file name, e.g. items.rs")
                    .char_limit(200)
                    .desired_width(f32::INFINITY),
            );
            if let Some(error) = &form.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            let review = dialog::footer(ui, |ui| {
                theme::primary_action(ui, !form.name.trim().is_empty(), "Review Changes").clicked()
            });
            (close, review)
        });
        if response.inner.1 {
            let result = refactor::rust_include(doc, &self.project.root, form.name.trim())
                .map_err(str::to_owned)
                .and_then(|edit| {
                    self.intelligence
                        .review_local_edit(&self.project.root, &self.editor, &edit)
                });
            match result {
                Ok(()) => self.code_menu.include = None,
                Err(error) => form.error = Some(error),
            }
        } else if response.inner.0 || response.should_close() {
            self.code_menu.include = None;
            self.editor.focus();
        }
    }
}

fn copyright_style(path: &Path) -> Option<(&'static str, &'static str)> {
    match path.extension()?.to_str()? {
        "rs" | "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => Some(("// ", "")),
        "py" | "pyi" | "toml" | "yml" | "yaml" => Some(("# ", "")),
        "md" | "html" | "vue" => Some(("<!-- ", " -->")),
        _ => None,
    }
}
