use crate::theme::{self, dialog};
pub(super) mod files;
mod tasks;

use super::{Dock, Workspace, workflows::StopTarget};
use crate::{
    lsp::{Position, Span},
    project::{EntryChange, EntryOperation},
    runner::RunConfig,
};
use eframe::egui::{self, RichText};
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    RunAnything,
    ChooseRunConfiguration,
    ChooseDebugConfiguration,
    RunContext,
    DebugContext,
    RerunLast,
    RerunFailed,
    DebugFailed,
    RunToCursor,
    EditBreakpoint,
    SelectIn,
    CopyReference,
    NewFile,
    NewStylesheet,
    NewTemplate(&'static str),
    NewFolder,
    Scratch,
    OpenScratch,
    Template,
    Rename,
    Move,
    Duplicate,
    Trash,
    CompareFile,
    CompareClipboard,
    CompareSaved,
    LocalCheckpoint,
    RecentChanges,
    GitActions,
    NextChange,
    PreviousChange,
}

impl Action {
    pub(super) const ITEMS: [(&'static str, &'static str, Self); 56] = [
        ("Run Anything…", "", Self::RunAnything),
        (
            "Select Configuration and Run…",
            "",
            Self::ChooseRunConfiguration,
        ),
        (
            "Select Configuration and Debug…",
            "",
            Self::ChooseDebugConfiguration,
        ),
        ("Run Current File or Test", "", Self::RunContext),
        ("Debug Current File or Test", "", Self::DebugContext),
        ("Rerun Last Task", "", Self::RerunLast),
        ("Rerun Failed Tests", "Alt+Shift+R", Self::RerunFailed),
        ("Debug Failed Pytest Tests", "", Self::DebugFailed),
        ("Run to Cursor", "Alt+F9", Self::RunToCursor),
        ("Edit Breakpoint…", "", Self::EditBreakpoint),
        ("Select In…", "Alt+F1", Self::SelectIn),
        ("Copy Reference", "", Self::CopyReference),
        ("New File Here…", "", Self::NewFile),
        ("New Stylesheet…", "", Self::NewStylesheet),
        ("New Python File…", "", Self::NewTemplate("py")),
        ("New Python Package…", "", Self::NewTemplate("package")),
        ("New Rust File…", "", Self::NewTemplate("rs")),
        ("New Rust Module…", "", Self::NewTemplate("module")),
        ("New JavaScript File…", "", Self::NewTemplate("js")),
        ("New JSX File…", "", Self::NewTemplate("jsx")),
        ("New TypeScript File…", "", Self::NewTemplate("ts")),
        ("New TSX File…", "", Self::NewTemplate("tsx")),
        ("New Vue Component…", "", Self::NewTemplate("vue")),
        ("New HTML File…", "", Self::NewTemplate("html")),
        ("New Markdown File…", "", Self::NewTemplate("md")),
        ("New Dockerfile…", "", Self::NewTemplate("Dockerfile")),
        (
            "New Docker Compose File…",
            "",
            Self::NewTemplate("compose.yaml"),
        ),
        (
            "New Dev Container Config…",
            "",
            Self::NewTemplate(".devcontainer/devcontainer.json"),
        ),
        (
            "New GitHub Workflow…",
            "",
            Self::NewTemplate(".github/workflows/ci.yml"),
        ),
        ("New GitLab CI…", "", Self::NewTemplate(".gitlab-ci.yml")),
        (
            "New Bitbucket Pipelines…",
            "",
            Self::NewTemplate("bitbucket-pipelines.yml"),
        ),
        (
            "New CircleCI Config…",
            "",
            Self::NewTemplate(".circleci/config.yml"),
        ),
        ("New package.json…", "", Self::NewTemplate("package.json")),
        ("New tsconfig.json…", "", Self::NewTemplate("tsconfig.json")),
        (
            "New EditorConfig File…",
            "",
            Self::NewTemplate(".editorconfig"),
        ),
        (
            "New Cargo Crate…",
            "",
            Self::NewTemplate("my_crate/Cargo.toml"),
        ),
        (
            "New Python Subproject…",
            "",
            Self::NewTemplate("my_project/pyproject.toml"),
        ),
        (
            "New Jupyter Notebook…",
            "",
            Self::NewTemplate("notebook.ipynb"),
        ),
        (
            "New OpenAPI Specification…",
            "",
            Self::NewTemplate("openapi.yaml"),
        ),
        ("New HTTP Request…", "", Self::NewTemplate("http")),
        ("New Folder Here…", "", Self::NewFolder),
        ("New Scratch File…", "", Self::Scratch),
        ("Open Scratch File…", "", Self::OpenScratch),
        ("New File from Template…", "", Self::Template),
        ("Rename Project Entry…", "", Self::Rename),
        ("Move Project Entry…", "", Self::Move),
        ("Duplicate Project Entry…", "", Self::Duplicate),
        (
            "Move Project Entry to Trash…",
            if cfg!(target_os = "macos") {
                "Cmd+Backspace | Backspace | Delete"
            } else {
                "Delete"
            },
            Self::Trash,
        ),
        ("Compare with File…", "", Self::CompareFile),
        ("Compare with Clipboard…", "", Self::CompareClipboard),
        ("Compare with Saved", "", Self::CompareSaved),
        ("Add Local History Checkpoint…", "", Self::LocalCheckpoint),
        ("Recent Project Changes…", "", Self::RecentChanges),
        ("Git Actions…", "", Self::GitActions),
        ("Next Changed Hunk", "", Self::NextChange),
        ("Previous Changed Hunk", "", Self::PreviousChange),
    ];
}

#[derive(Default)]
pub(super) struct ProjectTools {
    tasks: tasks::RecentTasks,
    restart: Option<tasks::Restart>,
    dialog: Option<Dialog>,
    pending: Option<Receiver<io::Result<JobResult>>>,
    pub(super) inline_rename: bool,
    output_links: tasks::OutputLinks,
}

enum Dialog {
    Run(tasks::RunPalette),
    Select(PathBuf),
    Manage(files::ManageEntry),
    New(files::NewText),
    Scratches(files::ScratchFiles),
    CompareInput(files::CompareInput),
    Compare(crate::history::Comparison),
    Checkpoint(files::Checkpoint),
    Git,
    StopTask(StopTarget),
}

enum JobResult {
    Changed {
        path: PathBuf,
        change: EntryChange,
    },
    Open {
        path: PathBuf,
        project_file: bool,
        warning: Option<String>,
    },
    RetryCreate(super::NewEntry),
    Compared(crate::history::Comparison),
    ScratchFiles(Vec<PathBuf>),
    Notice(String),
}

impl ProjectTools {
    pub(super) fn open_stop_task_picker(&mut self, selected: StopTarget) {
        self.dialog = Some(Dialog::StopTask(selected));
    }

    pub(super) fn modal_open(&self) -> bool {
        self.dialog.is_some() || self.busy()
    }

    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn remember_test(
        &mut self,
        config: &RunConfig,
        mode: crate::testing::TestMode,
        selectors: &[crate::testing::TestSelector],
    ) {
        self.tasks
            .remember(tasks::Task::Test(config.clone(), mode, selectors.to_vec()));
    }

    fn start_job(
        &mut self,
        ctx: &egui::Context,
        job: impl FnOnce() -> io::Result<JobResult> + Send + 'static,
    ) -> io::Result<()> {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::Builder::new()
            .name("sill-project-action".into())
            .spawn(move || {
                if sender.send(job()).is_ok() {
                    ctx.request_repaint_of(viewport);
                }
            })?;
        self.pending = Some(receiver);
        Ok(())
    }
}

impl Workspace {
    pub(super) fn project_tools_enabled(&self, action: Action) -> bool {
        let active = self.editor.active_path();
        match action {
            Action::ChooseDebugConfiguration => !self.debugger.active(),
            Action::RunContext
            | Action::DebugContext
            | Action::CopyReference
            | Action::SelectIn
            | Action::CompareFile
            | Action::CompareClipboard
            | Action::CompareSaved
            | Action::LocalCheckpoint
            | Action::NextChange
            | Action::PreviousChange => active.is_some(),
            Action::Rename | Action::Move | Action::Duplicate | Action::Trash => {
                self.managed_path().is_some()
            }
            Action::RerunLast => !self.project_tools.tasks.is_empty(),
            Action::RerunFailed => self.tests.report.is_some(),
            Action::DebugFailed => self.can_debug_failed_tests(),
            Action::RunToCursor => active.is_some() && self.debugger.can_run_to_cursor(),
            Action::EditBreakpoint => active.is_some() && self.debugger.active(),
            _ => true,
        }
    }

    pub(super) fn run_project_tool(&mut self, action: Action, ctx: &egui::Context) {
        if self.project_tools.busy() || !self.project_tools_enabled(action) {
            return;
        }
        let active = self.editor.active_path().map(Path::to_owned);
        match action {
            Action::RunAnything => self.open_run_anything(ctx),
            Action::ChooseRunConfiguration | Action::ChooseDebugConfiguration => {
                self.open_configuration_picker(action == Action::ChooseDebugConfiguration, ctx);
            }
            Action::RunContext | Action::DebugContext => {
                self.run_context(action == Action::DebugContext, ctx)
            }
            Action::RerunLast => self.rerun_project_task(ctx),
            Action::RerunFailed => self.rerun_failed_tests(crate::testing::TestMode::Run),
            Action::DebugFailed => self.rerun_failed_tests(crate::testing::TestMode::DebugFailure),
            Action::RunToCursor => {
                if let (Some(path), Some((line, _))) = (active, self.editor.cursor_position()) {
                    if self.editor.resource_is_dirty(&path) {
                        self.error =
                            Some("Save the active file before running to the cursor.".into());
                    } else {
                        self.debugger.run_to_cursor(&self.editor, &path, line);
                        self.dock = Some(Dock::Debug);
                    }
                }
            }
            Action::EditBreakpoint => {
                if let (Some(path), Some((line, _))) = (active, self.editor.cursor_position()) {
                    self.debugger.edit_breakpoint(path, line);
                    self.dock = Some(Dock::Debug);
                }
            }
            Action::SelectIn => {
                self.project_tools.dialog = active.map(Dialog::Select);
            }
            Action::CopyReference => {
                if let (Some(path), Some((line, _))) = (active, self.editor.cursor_position()) {
                    let path = path.strip_prefix(&self.project.root).unwrap_or(&path);
                    ctx.copy_text(format!("{}:{line}", path.display()));
                    if self.dock != Some(Dock::Terminal) {
                        self.editor.focus();
                    }
                }
            }
            Action::NewFile | Action::NewFolder => {
                let parent = self.tree.creation_parent(&self.project.root).to_path_buf();
                self.new_entry = Some(super::NewEntry::new(parent, action == Action::NewFolder));
            }
            Action::Scratch | Action::Template | Action::NewStylesheet | Action::NewTemplate(_) => {
                self.open_new_text(action, ctx)
            }
            Action::OpenScratch => self.open_scratch_list(ctx),
            Action::Rename | Action::Move | Action::Duplicate | Action::Trash => {
                let operation = match action {
                    Action::Rename => EntryOperation::Rename,
                    Action::Move => EntryOperation::Move,
                    Action::Duplicate => EntryOperation::Duplicate,
                    Action::Trash => EntryOperation::Trash,
                    _ => unreachable!(),
                };
                if let Some(path) = self.managed_path().map(Path::to_owned) {
                    self.manage_project_entry(path, operation, ctx);
                }
            }
            Action::CompareFile | Action::CompareClipboard | Action::CompareSaved => {
                self.open_comparison(action, ctx);
            }
            Action::LocalCheckpoint => self.open_checkpoint(),
            Action::RecentChanges => self.history.open_recent_changes(ctx),
            Action::GitActions => self.project_tools.dialog = Some(Dialog::Git),
            Action::NextChange | Action::PreviousChange => {
                self.jump_changed_hunk(action == Action::NextChange, ctx);
            }
        }
    }

    pub(super) fn project_tools_ui(&mut self, ctx: &egui::Context) {
        if let Some(pending) = &self.project_tools.pending {
            match pending.try_recv() {
                Ok(result) => {
                    self.project_tools.pending = None;
                    if let Some(result) = self.record_error("Project action failed", result) {
                        self.finish_project_job(result);
                    }
                    self.editor.focus();
                }
                Err(TryRecvError::Disconnected) => {
                    self.project_tools.pending = None;
                    self.error =
                        Some("The project action ended unexpectedly. Try again.".to_owned());
                }
                Err(TryRecvError::Empty) => {
                    dialog::show(
                        ctx,
                        egui::Id::new("workspace-project-action-progress"),
                        250.0,
                        |ui| {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Working…");
                            });
                        },
                    );
                    ctx.request_repaint_after(Duration::from_millis(100));
                    return;
                }
            }
        }
        if std::mem::take(&mut self.project_tools.inline_rename) {
            return;
        }
        let Some(dialog) = self.project_tools.dialog.take() else {
            return;
        };
        let next = match dialog {
            Dialog::Run(dialog) => self.run_palette_ui(ctx, dialog),
            Dialog::Select(path) => self.select_in_ui(ctx, path),
            Dialog::Manage(dialog) => self.manage_entry_ui(ctx, dialog),
            Dialog::New(dialog) => self.new_text_ui(ctx, dialog),
            Dialog::Scratches(dialog) => self.scratch_list_ui(ctx, dialog),
            Dialog::CompareInput(dialog) => self.compare_input_ui(ctx, dialog),
            Dialog::Compare(dialog) => self.comparison_ui(ctx, dialog),
            Dialog::Checkpoint(dialog) => self.checkpoint_ui(ctx, dialog),
            Dialog::Git => self.git_actions_ui(ctx),
            Dialog::StopTask(selected) => self.stop_task_ui(ctx, selected).map(Dialog::StopTask),
        };
        self.project_tools.dialog = next;
        if self.project_tools.dialog.is_none() && self.dock != Some(Dock::Terminal) {
            self.editor.focus();
        }
    }

    pub(super) fn project_terminal_ui(&mut self, ui: &mut egui::Ui) {
        if self.terminal.ui(ui, &self.project.root) {
            self.hide_dock();
        }
    }

    pub(super) fn task_location_links(&mut self, ui: &mut egui::Ui) {
        self.task_location_links_impl(ui);
    }

    pub(super) fn jump_project_line(&mut self, path: &Path, line: usize, column: usize) {
        let position = Position {
            line: line.saturating_sub(1).try_into().unwrap_or(u32::MAX),
            character: column.saturating_sub(1).try_into().unwrap_or(u32::MAX),
        };
        let result = self.editor.jump_to(
            path,
            Span {
                start: position,
                end: position,
            },
        );
        self.record_error("Couldn’t open source location", result);
    }

    fn git_actions_ui(&mut self, ctx: &egui::Context) -> Option<Dialog> {
        let mut selected = None;
        let response = project_modal(ctx, "git-actions", "Git Actions", 330.0, |ui| {
            for name in [
                "Open Commit",
                "Refresh Git",
                "Stashes and shelves",
                "Change groups",
                "Next changed hunk",
                "Previous changed hunk",
                "Recent project changes",
            ] {
                if ui
                    .add_sized([ui.available_width(), 28.0], egui::Button::new(name))
                    .clicked()
                {
                    selected = Some(name);
                }
            }
        });
        match selected {
            Some("Open Commit") => self.show_dock(Dock::Commit),
            Some("Refresh Git") => self.git.refresh(),
            Some("Stashes and shelves") => {
                self.git.show_stashes();
                self.dock = Some(Dock::Git);
            }
            Some("Change groups") => {
                self.git.show_change_groups();
                self.show_dock(Dock::Commit);
            }
            Some("Next changed hunk") => self.jump_changed_hunk(true, ctx),
            Some("Previous changed hunk") => self.jump_changed_hunk(false, ctx),
            Some("Recent project changes") => self.history.open_recent_changes(ctx),
            _ if !response => return Some(Dialog::Git),
            _ => (),
        }
        None
    }

    fn jump_changed_hunk(&mut self, forward: bool, ctx: &egui::Context) {
        let Some(document) = self.editor.active_document() else {
            return;
        };
        let line = self
            .editor
            .cursor_position()
            .map_or(0, |(line, _)| line.saturating_sub(1));
        if let Some(destination) = self.editor.changed_hunk_line(forward, line) {
            let path = document.path.clone();
            self.jump_project_line(&path, destination + 1, 1);
        } else {
            self.error = Some("No changed hunks in the active file.".into());
        }
        ctx.request_repaint();
    }
}

fn project_modal(
    ctx: &egui::Context,
    id: &'static str,
    title: &str,
    width: f32,
    contents: impl FnOnce(&mut egui::Ui),
) -> bool {
    let modal = dialog::show(ctx, egui::Id::new(("project-tools", id)), width, |ui| {
        let close = dialog::header(ui, title);
        contents(ui);
        close
    });
    modal.inner || modal.should_close()
}

fn project_form(
    ctx: &egui::Context,
    id: &'static str,
    title: &str,
    width: f32,
    contents: impl FnOnce(&mut egui::Ui) -> bool,
) -> bool {
    let modal = dialog::show(ctx, egui::Id::new(("project-tools", id)), width, |ui| {
        dialog::heading(ui, title);
        contents(ui)
    });
    modal.inner || modal.should_close()
}

fn path_label(ui: &mut egui::Ui, path: &Path) {
    let value = path.to_string_lossy();
    ui.add(
        egui::Label::new(
            RichText::new(value.as_ref())
                .small()
                .monospace()
                .color(ui.visuals().weak_text_color()),
        )
        .truncate(),
    )
    .on_hover_text(value);
}

fn input(
    ui: &mut egui::Ui,
    value: &mut String,
    hint: &str,
    focus: &mut bool,
) -> (egui::Response, bool) {
    let id = ui.make_persistent_id(hint);
    let enter = ui.memory(|memory| memory.has_focus(id))
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let response = ui.add(
        theme::text_field(value)
            .id(id)
            .hint_text(hint)
            .desired_width(f32::INFINITY)
            .char_limit(4096),
    );
    if std::mem::take(focus) {
        response.request_focus();
    }
    (response, enter)
}

fn error_notice(ui: &mut egui::Ui, error: Option<&str>) {
    if let Some(error) = error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
}
