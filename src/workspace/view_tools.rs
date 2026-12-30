use super::{Dock, Workspace, run_sessions::RunId, workflows::StopTarget};
use crate::runner::{RunConfig, RunKind, Runner};
use eframe::egui;
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

mod database;
pub(super) mod jobs;
mod providers;

use database::{Change, Schema};
use providers::{MergeFilter, MergeRequest, SettingsChange, TaskKind};

#[derive(Clone, Copy)]
pub(super) enum Action {
    AiAssistant,
    SettingsHistory,
    Database,
    DatabaseChanges,
    DatabaseOutput,
    MergeRequests,
    RemoteHost,
    Npm,
    Gulp,
    Grunt,
    PythonConsole,
    PythonPackages,
    PythonProcessOutput,
}

pub(super) const ITEMS: &[(&str, Action)] = &[
    ("Show AI Assistant", Action::AiAssistant),
    ("Show Settings History", Action::SettingsHistory),
    ("Show Database", Action::Database),
    ("Show Database Changes", Action::DatabaseChanges),
    ("Show Database Output", Action::DatabaseOutput),
    ("Show Merge Requests", Action::MergeRequests),
    ("Show Remote Host", Action::RemoteHost),
    ("Show npm Tasks", Action::Npm),
    ("Show Gulp Tasks", Action::Gulp),
    ("Show Grunt Tasks", Action::Grunt),
    ("Show Python Console", Action::PythonConsole),
    ("Show Python Packages", Action::PythonPackages),
    ("Show Python Process Output", Action::PythonProcessOutput),
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Database,
    DatabaseChanges,
    DatabaseOutput,
    MergeRequests,
    Tasks(TaskKind),
    SettingsHistory,
    PythonProcessOutput,
}

#[derive(Default)]
pub(super) struct State {
    page: Page,
    work: Option<Work>,
    error: Option<String>,
    database: Database,
    merge: MergeRequests,
    tasks: Tasks,
    settings_history: Option<Vec<SettingsChange>>,
    python_mode: PythonMode,
    python_output: ProcessOutput,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PythonMode {
    #[default]
    Run,
    Tests,
    Debug,
}

struct Work {
    cancellation: Arc<AtomicBool>,
    receiver: Receiver<Result<Outcome, String>>,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.cancellation.store(true, Ordering::Release);
    }
}

enum Outcome {
    Schema(PathBuf, Schema),
    Changes(String, Vec<Change>),
    Query(PathBuf, Output),
    Merge(u32, Vec<MergeRequest>),
    Tasks(Vec<RunConfig>),
    SettingsHistory(Vec<SettingsChange>),
}

struct Database {
    path: String,
    comparison: String,
    schema: Option<(PathBuf, Schema)>,
    changes: Option<(String, Vec<Change>)>,
    output: Option<(PathBuf, Output)>,
    query: String,
}

impl Default for Database {
    fn default() -> Self {
        Self {
            path: String::new(),
            comparison: String::new(),
            schema: None,
            changes: None,
            output: None,
            query: "SELECT type, name, tbl_name FROM sqlite_schema LIMIT 50;".into(),
        }
    }
}

#[derive(Default)]
struct MergeRequests {
    filter: MergeFilter,
    page: u32,
    results: Option<Vec<MergeRequest>>,
}

#[derive(Default)]
struct Tasks {
    folder: String,
    filter: String,
    results: Option<Vec<RunConfig>>,
}

enum Effect {
    LocalHistory,
    RecentChanges,
    InspectSettingsChange(String),
    Run(RunConfig),
}

struct Output {
    text: String,
    lines: Vec<Range<usize>>,
}

impl Output {
    fn new(text: String) -> Self {
        let lines = output_lines(&text);
        Self { text, lines }
    }
}

#[derive(Default)]
struct ProcessOutput {
    key: Option<(StopTarget, u64)>,
    lines: Vec<Range<usize>>,
    debug: Option<Output>,
}

fn output_lines(text: &str) -> Vec<Range<usize>> {
    let mut position = 0;
    text.split_inclusive('\n')
        .map(|line| {
            let start = position;
            position += line.len();
            start..start + line.trim_end_matches(['\r', '\n']).len()
        })
        .collect()
}

fn output_ui(ui: &mut egui::Ui, id: &str, text: &str, lines: &[Range<usize>]) {
    let height = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::both()
        .id_salt(id)
        .auto_shrink([false, false])
        .show_rows(ui, height, lines.len(), |ui, range| {
            for index in range {
                ui.add(
                    egui::Label::new(egui::RichText::new(&text[lines[index].clone()]).monospace())
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
            }
        });
}

impl Workspace {
    pub(super) fn view_tools_enabled(&self, action: Action) -> bool {
        match action {
            Action::RemoteHost => {
                self.deployment_menu_enabled(super::deployment_menu::Action::Browse)
                    || self.deployment_menu_enabled(super::deployment_menu::Action::Config)
            }
            Action::PythonPackages => self.developer_enabled(super::dev_tools::Action::Packages),
            _ => true,
        }
    }

    pub(super) fn run_view_tools(&mut self, action: Action, ctx: &egui::Context) {
        let page = match action {
            Action::AiAssistant => {
                self.run_agent_menu(super::agent_menu::Action::Window, ctx);
                return;
            }
            Action::RemoteHost => {
                use super::deployment_menu::Action::{Browse, Config};
                let target = if self.deployment_menu_enabled(Browse) {
                    Browse
                } else {
                    Config
                };
                self.run_deployment_menu(target, ctx);
                return;
            }
            Action::PythonConsole => {
                self.run_tools_menu(
                    super::tools_menu::Action::Python(
                        super::tools_menu::python_tools::Action::Console,
                    ),
                    ctx,
                );
                return;
            }
            Action::PythonPackages => {
                self.developer_action(super::dev_tools::Action::Packages);
                return;
            }
            Action::SettingsHistory => Page::SettingsHistory,
            Action::Database => Page::Database,
            Action::DatabaseChanges => Page::DatabaseChanges,
            Action::DatabaseOutput => Page::DatabaseOutput,
            Action::MergeRequests => Page::MergeRequests,
            Action::Npm => Page::Tasks(TaskKind::Npm),
            Action::Gulp => Page::Tasks(TaskKind::Gulp),
            Action::Grunt => Page::Tasks(TaskKind::Grunt),
            Action::PythonProcessOutput => Page::PythonProcessOutput,
        };

        if self.view_tools.page != page {
            self.view_tools.work = None;
            self.view_tools.error = None;
            if matches!(page, Page::Tasks(_)) {
                self.view_tools.tasks = Tasks::default();
            }
            self.view_tools.page = page;
        }
        let root = &self.project.root;
        let active = self.editor.active_path();
        if self.view_tools.database.path.is_empty() {
            self.view_tools.database.path =
                database::default_path(root, self.tree.selected_path().or(active));
        }
        if matches!(page, Page::Tasks(TaskKind::Gulp | TaskKind::Grunt))
            && self.view_tools.tasks.folder.is_empty()
        {
            self.view_tools.tasks.folder = active
                .and_then(Path::parent)
                .and_then(|path| path.strip_prefix(root).ok())
                .map_or_else(|| ".".into(), |path| path.to_string_lossy().into_owned());
        }
        if page == Page::SettingsHistory
            && self.view_tools.settings_history.is_none()
            && self.view_tools.work.is_none()
        {
            self.view_tools.load_settings_history(root, ctx);
        }
        if page == Page::Tasks(TaskKind::Npm)
            && self.view_tools.tasks.results.is_none()
            && self.view_tools.work.is_none()
        {
            self.view_tools
                .load_tasks(root, &self.project.configs, TaskKind::Npm, ctx);
        }
        self.show_dock(Dock::ViewTools);
        ctx.request_repaint();
    }

    pub(super) fn view_tools_ui(&mut self, ctx: &egui::Context) {
        if self.view_tools.poll() {
            ctx.request_repaint();
        }
    }

    pub(super) fn view_tool_title(&self) -> &'static str {
        match self.view_tools.page {
            Page::Database => "Database",
            Page::DatabaseChanges => "Database Changes",
            Page::DatabaseOutput => "Database Output",
            Page::MergeRequests => "Merge Requests",
            Page::Tasks(kind) => kind.title(),
            Page::SettingsHistory => "Settings History",
            Page::PythonProcessOutput => "Python Process Output",
        }
    }

    pub(super) fn view_tool_panel(&mut self, ui: &mut egui::Ui) {
        let state = &mut self.view_tools;
        if let Some(error) = &state.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if state.work.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Cancel").clicked() {
                    state.work = None;
                }
            });
        }
        let root = &self.project.root;
        let effect = match state.page {
            Page::Database | Page::DatabaseChanges | Page::DatabaseOutput => {
                state.show_database(root, ui);
                None
            }
            Page::MergeRequests => {
                state.show_merge_requests(root, ui);
                None
            }
            Page::Tasks(kind) => state.show_tasks(root, &self.project.configs, kind, ui),
            Page::SettingsHistory => state.show_settings_history(root, ui),
            Page::PythonProcessOutput => {
                let configs = &self.project.configs;
                let named_run = self
                    .runs
                    .selected
                    .and_then(|id| self.runs.get(id))
                    .into_iter()
                    .chain(self.runs.iter().rev())
                    .filter(|run| is_python_task(run.name(), configs))
                    .find_map(|run| Some((run.id, run.runner()?)));
                state.show_python_output(
                    &self.tasks,
                    named_run,
                    configs,
                    self.debugger.python_process_output(),
                    ui,
                );
                None
            }
        };
        match effect {
            Some(Effect::LocalHistory) => self.history.open(None),
            Some(Effect::RecentChanges) => self.history.open_recent_changes(ui.ctx()),
            Some(Effect::InspectSettingsChange(commit)) => {
                self.show_dock(Dock::Git);
                self.git.reveal_reference(&commit);
                ui.ctx().request_repaint();
            }
            Some(Effect::Run(config)) => {
                if let Some(index) = self
                    .project
                    .configs
                    .iter()
                    .position(|saved| *saved == config)
                {
                    self.start(index);
                } else {
                    self.start_tool_task(&config);
                }
            }
            None => (),
        }
    }
}

impl State {
    fn start(
        &mut self,
        ctx: &egui::Context,
        action: impl FnOnce(&AtomicBool) -> Result<Outcome, String> + Send + 'static,
    ) {
        self.error = None;
        let (sender, receiver) = mpsc::sync_channel(1);
        let cancellation = Arc::new(AtomicBool::new(false));
        let worker_cancellation = cancellation.clone();
        let repaint = ctx.clone();
        let viewport = ctx.viewport_id();
        match std::thread::Builder::new()
            .name("sill-view-tool".into())
            .spawn(move || {
                let result = action(&worker_cancellation);
                if sender.send(result).is_ok() {
                    repaint.request_repaint_of(viewport);
                }
            }) {
            Ok(_) => {
                self.work = Some(Work {
                    cancellation,
                    receiver,
                })
            }
            Err(error) => self.error = Some(format!("Couldn’t start the tool. {error}")),
        }
    }

    fn poll(&mut self) -> bool {
        let Some(work) = &self.work else { return false };
        let outcome = match work.receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Disconnected) => Err("The tool stopped unexpectedly.".into()),
            Err(TryRecvError::Empty) => return false,
        };
        self.work = None;
        match outcome {
            Ok(Outcome::Schema(path, schema)) => self.database.schema = Some((path, schema)),
            Ok(Outcome::Changes(source, changes)) => {
                self.database.changes = Some((source, changes))
            }
            Ok(Outcome::Query(path, output)) => self.database.output = Some((path, output)),
            Ok(Outcome::Merge(page, items)) => {
                self.merge.page = page;
                self.merge.results = Some(items);
            }
            Ok(Outcome::Tasks(items)) => self.tasks.results = Some(items),
            Ok(Outcome::SettingsHistory(items)) => self.settings_history = Some(items),
            Err(error) => self.error = Some(error),
        }
        true
    }

    fn show_database(&mut self, root: &Path, ui: &mut egui::Ui) {
        let busy = self.work.is_some();
        let mut schema = false;
        let mut compare = None;
        let mut query = false;
        match self.page {
            Page::Database => {
                ui.horizontal(|ui| {
                    ui.label("SQLite file");
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut self.database.path)
                            .hint_text("project.sqlite")
                            .char_limit(4096),
                    );
                    schema = ui
                        .add_enabled(!busy, egui::Button::new("Load Schema"))
                        .clicked();
                    if ui.button("Query Output").clicked() {
                        self.page = Page::DatabaseOutput;
                        ui.ctx().request_repaint();
                    }
                });
                if let Some((path, schema)) = &self.database.schema {
                    ui.label(format!("Schema · {}", relative(root, path)));
                    let height = ui.text_style_height(&egui::TextStyle::Body) + 10.0;
                    egui::ScrollArea::vertical()
                        .id_salt("sqlite-schema")
                        .show_rows(ui, height, schema.objects.len(), |ui, rows| {
                            for object in schema.objects.values().skip(rows.start).take(rows.len())
                            {
                                ui.horizontal(|ui| {
                                    ui.monospace(&object.kind);
                                    ui.label(&object.name);
                                    if matches!(object.kind.as_str(), "view" | "table")
                                        && ui
                                            .add_enabled(!busy, egui::Button::new("Preview Rows"))
                                            .clicked()
                                    {
                                        self.database.path = path.to_string_lossy().into_owned();
                                        self.database.query = database::table_query(&object.name);
                                        query = true;
                                    }
                                })
                                .response
                                .on_hover_text(&object.sql);
                            }
                        });
                } else {
                    ui.label(
                        "Load a SQLite database to browse tables, views, indexes, and triggers.",
                    );
                }
            }
            Page::DatabaseChanges => {
                ui.horizontal(|ui| {
                    ui.label("Current");
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut self.database.path)
                            .hint_text("project.sqlite")
                            .char_limit(4096),
                    );
                    if ui
                        .add_enabled(!busy, egui::Button::new("Compare with Git HEAD"))
                        .clicked()
                    {
                        compare = Some(None);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Snapshot");
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut self.database.comparison)
                            .hint_text("saved.sqlite")
                            .char_limit(4096),
                    );
                    if ui
                        .add_enabled(!busy, egui::Button::new("Compare Files"))
                        .clicked()
                    {
                        compare = Some(Some(self.database.comparison.clone()));
                    }
                });
                if let Some((source, changes)) = &self.database.changes {
                    ui.label(source);
                    if changes.is_empty() {
                        ui.label("No schema changes.");
                    } else if changes.len() > 500 {
                        ui.weak(format!(
                            "Showing the first 500 of {} schema changes.",
                            changes.len()
                        ));
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("sqlite-schema-changes")
                        .show(ui, |ui| {
                            for change in changes.iter().take(500) {
                                let (verb, object) = match (&change.before, &change.after) {
                                    (Some(_), Some(after)) => ("Modified", after),
                                    (Some(before), None) => ("Removed", before),
                                    (None, Some(after)) => ("Added", after),
                                    (None, None) => continue,
                                };
                                ui.collapsing(
                                    format!("{verb} {} {}", object.kind, object.name),
                                    |ui| {
                                        if let Some(before) = &change.before {
                                            ui.label("Before");
                                            ui.monospace(&before.sql);
                                        }
                                        if let Some(after) = &change.after {
                                            ui.label("After");
                                            ui.monospace(&after.sql);
                                        }
                                    },
                                );
                            }
                        });
                } else {
                    ui.label("Compare schema objects with Git HEAD or another SQLite file.");
                }
            }
            Page::DatabaseOutput => {
                ui.horizontal(|ui| {
                    ui.label("SQLite file");
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut self.database.path)
                            .hint_text("project.sqlite")
                            .char_limit(4096),
                    );
                    query = ui
                        .add_enabled(!busy, egui::Button::new("Run Read-Only Query"))
                        .clicked();
                });
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::multiline(&mut self.database.query)
                        .hint_text("SELECT …")
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .code_editor()
                        .char_limit(32 * 1024),
                );
                if let Some((path, output)) = &self.database.output {
                    ui.horizontal(|ui| {
                        ui.label(format!("Output · {}", relative(root, path)));
                        if ui.button("Copy").clicked() {
                            ui.ctx().copy_text(output.text.clone());
                        }
                    });
                    output_ui(ui, "sqlite-output", &output.text, &output.lines);
                }
            }
            _ => unreachable!(),
        }

        if schema {
            let root = root.to_path_buf();
            let input = self.database.path.clone();
            self.start(ui.ctx(), move |canceled| {
                let path = database::resolve(&root, &input)?;
                let schema = database::schema(&root, &path, canceled)?;
                Ok(Outcome::Schema(path, schema))
            });
        } else if let Some(comparison) = compare {
            let root = root.to_path_buf();
            let input = self.database.path.clone();
            self.start(ui.ctx(), move |canceled| {
                let current = database::resolve(&root, &input)?;
                let current_schema = database::schema(&root, &current, canceled)?;
                let (label, baseline) = if let Some(comparison) = comparison {
                    let path = database::resolve(&root, &comparison)?;
                    (
                        relative(&root, &path),
                        database::schema(&root, &path, canceled)?,
                    )
                } else {
                    (
                        "Git HEAD".into(),
                        database::head_schema(&root, &current, canceled)?,
                    )
                };
                Ok(Outcome::Changes(
                    format!("{label} → {}", relative(&root, &current)),
                    database::differences(&baseline, &current_schema),
                ))
            });
        } else if query {
            self.page = Page::DatabaseOutput;
            let root = root.to_path_buf();
            let input = self.database.path.clone();
            let query = self.database.query.clone();
            self.start(ui.ctx(), move |canceled| {
                let path = database::resolve(&root, &input)?;
                let output = Output::new(database::query(&root, &path, &query, canceled)?);
                Ok(Outcome::Query(path, output))
            });
        }
    }

    fn show_merge_requests(&mut self, root: &Path, ui: &mut egui::Ui) {
        let busy = self.work.is_some();
        let mut page = None;
        let previous = self.merge.filter;
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!busy, |ui| {
                egui::ComboBox::from_id_salt("merge-request-filter")
                    .selected_text(previous.label())
                    .show_ui(ui, |ui| {
                        for item in MergeFilter::ITEMS {
                            ui.selectable_value(&mut self.merge.filter, item, item.label());
                        }
                    });
                if ui.button("Load Merge Requests").clicked() {
                    page = Some(1);
                }
                if self.merge.page > 1 && ui.button("Previous Page").clicked() {
                    page = Some(self.merge.page - 1);
                }
                if self
                    .merge
                    .results
                    .as_ref()
                    .is_some_and(|items| items.len() == providers::MERGE_PAGE_SIZE)
                    && ui.button("Next Page").clicked()
                {
                    page = Some(self.merge.page.saturating_add(1));
                }
            });
        });
        if previous != self.merge.filter {
            self.merge.page = 0;
            self.merge.results = None;
            self.error = None;
        }
        if let Some(page) = page {
            let filter = self.merge.filter;
            let root = root.to_path_buf();
            self.start(ui.ctx(), move |canceled| {
                Ok(Outcome::Merge(
                    page,
                    providers::merge_requests(&root, filter, page, canceled)?,
                ))
            });
        }
        if let Some(items) = &self.merge.results {
            ui.label(format!(
                "Page {} · {} merge requests",
                self.merge.page,
                items.len()
            ));
            egui::ScrollArea::vertical()
                .id_salt("gitlab-merge-requests")
                .show(ui, |ui| {
                    for item in items {
                        ui.horizontal_wrapped(|ui| {
                            let title = format!("!{} {}", item.iid, item.title);
                            if let Some(url) = item.url() {
                                if ui.link(title).clicked() {
                                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                                }
                            } else {
                                ui.label(title);
                            }
                            ui.weak(&item.state);
                            if !item.source_branch.is_empty() {
                                ui.monospace(format!(
                                    "{} → {}",
                                    item.source_branch, item.target_branch
                                ));
                            }
                        });
                    }
                });
        } else {
            ui.label("Load merge requests using the GitLab CLI authenticated for this repository.");
        }
    }

    fn show_tasks(
        &mut self,
        root: &Path,
        configs: &[RunConfig],
        kind: TaskKind,
        ui: &mut egui::Ui,
    ) -> Option<Effect> {
        let busy = self.work.is_some();
        let load = ui
            .horizontal(|ui| {
                if kind != TaskKind::Npm {
                    ui.label("Folder");
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut self.tasks.folder).char_limit(4096),
                    );
                }
                ui.add_enabled(!busy, egui::Button::new("Load Tasks"))
                    .clicked()
            })
            .inner;
        if load {
            self.load_tasks(root, configs, kind, ui.ctx());
        }
        if kind != TaskKind::Npm {
            ui.weak(
                "Loading tasks evaluates the taskfile with the project’s installed task runner.",
            );
        }
        let Some(items) = &self.tasks.results else {
            return None;
        };
        if items.is_empty() {
            ui.label("No tasks were found.");
            return None;
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.tasks.filter)
                .hint_text("Filter tasks")
                .char_limit(100),
        );
        let filter = self.tasks.filter.to_ascii_lowercase();
        let mut effect = None;
        egui::ScrollArea::vertical()
            .id_salt("javascript-task-list")
            .show(ui, |ui| {
                for item in items {
                    if !item.name.to_ascii_lowercase().contains(&filter) {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!busy, egui::Button::new("Run")).clicked() {
                            effect = Some(Effect::Run(item.clone()));
                        }
                        ui.label(&item.name);
                        ui.weak(relative(root, &root.join(&item.cwd)));
                    });
                }
            });
        effect
    }

    fn load_tasks(
        &mut self,
        root: &Path,
        configs: &[RunConfig],
        kind: TaskKind,
        ctx: &egui::Context,
    ) {
        let root = root.to_path_buf();
        let folder = self.tasks.folder.clone();
        let configured = if kind == TaskKind::Npm {
            configs.to_vec()
        } else {
            Vec::new()
        };
        self.start(ctx, move |canceled| {
            Ok(Outcome::Tasks(providers::discover_tasks(
                &root, &folder, kind, configured, canceled,
            )?))
        });
    }

    fn show_settings_history(&mut self, root: &Path, ui: &mut egui::Ui) -> Option<Effect> {
        let busy = self.work.is_some();
        ui.label("Local project history and Git commits for project settings in .sill.");
        let mut effect = None;
        let refresh = ui
            .horizontal(|ui| {
                if ui.button("Project History…").clicked() {
                    effect = Some(Effect::LocalHistory);
                }
                if ui.button("Recent Changes…").clicked() {
                    effect = Some(Effect::RecentChanges);
                }
                ui.add_enabled(!busy, egui::Button::new("Refresh Settings History"))
                    .clicked()
            })
            .inner;
        if refresh {
            self.load_settings_history(root, ui.ctx());
        }
        if let Some(items) = &self.settings_history {
            if items.is_empty() {
                ui.label("No project settings commits.");
            }
            egui::ScrollArea::vertical()
                .id_salt("settings-history")
                .show(ui, |ui| {
                    for item in items {
                        ui.horizontal_wrapped(|ui| {
                            let short = item.commit.get(..8).unwrap_or(&item.commit);
                            if ui
                                .link(short)
                                .on_hover_text("Open settings commit in Git")
                                .clicked()
                            {
                                effect = Some(Effect::InspectSettingsChange(item.commit.clone()));
                            }
                            ui.weak(&item.date);
                            ui.label(&item.subject);
                        });
                    }
                });
        }
        effect
    }

    fn load_settings_history(&mut self, root: &Path, ctx: &egui::Context) {
        let root = root.to_path_buf();
        self.start(ctx, move |canceled| {
            Ok(Outcome::SettingsHistory(providers::settings_history(
                &root, canceled,
            )?))
        });
    }

    fn show_python_output(
        &mut self,
        tasks: &[Runner; 3],
        named_run: Option<(RunId, &Runner)>,
        configs: &[RunConfig],
        debug: Option<&str>,
        ui: &mut egui::Ui,
    ) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.python_mode, PythonMode::Run, "Run");
            ui.selectable_value(&mut self.python_mode, PythonMode::Tests, "Tests");
            ui.selectable_value(&mut self.python_mode, PythonMode::Debug, "Debug");
        });
        let kind = match self.python_mode {
            PythonMode::Run => RunKind::Run,
            PythonMode::Tests => RunKind::Test,
            PythonMode::Debug => {
                if let Some(debug) = debug {
                    if self
                        .python_output
                        .debug
                        .as_ref()
                        .is_none_or(|output| output.text != debug)
                    {
                        self.python_output.debug = Some(Output::new(debug.to_owned()));
                    }
                    if let Some(output) = &self.python_output.debug {
                        if ui.button("Copy Output").clicked() {
                            ui.ctx().copy_text(output.text.clone());
                        }
                        output_ui(
                            ui,
                            "python-debug-process-output",
                            &output.text,
                            &output.lines,
                        );
                    }
                } else {
                    self.python_output.debug = None;
                    ui.label("Start a Python debug session to see its process output here.");
                }
                return;
            }
        };
        let (target, task) = match (kind, named_run) {
            (RunKind::Run, Some((id, task))) => (StopTarget::Run(id), task),
            _ => (StopTarget::Output(kind), &tasks[super::task_index(kind)]),
        };
        let Some(name) = task
            .task_name()
            .filter(|name| matches!(target, StopTarget::Run(_)) || is_python_task(name, configs))
        else {
            ui.label("Run a Python configuration to see its process output here.");
            return;
        };
        ui.horizontal(|ui| {
            ui.label(name);
            ui.weak(task.status());
            if ui.button("Copy Output").clicked() {
                ui.ctx().copy_text(task.output().to_owned());
            }
        });
        let key = Some((target, task.output_revision()));
        if self.python_output.key != key {
            self.python_output.key = key;
            self.python_output.lines = output_lines(task.output());
        }
        output_ui(
            ui,
            "python-process-output",
            task.output(),
            &self.python_output.lines,
        );
    }
}

fn is_python_task(name: &str, configs: &[RunConfig]) -> bool {
    if let Some(config) = configs.iter().find(|config| config.name == name) {
        let program = Path::new(&config.program)
            .file_stem()
            .and_then(|program| program.to_str())
            .unwrap_or_default();
        program.starts_with("python")
            || program == "pytest"
            || crate::testing::supports_pytest(config)
            || crate::testing::supports_unittest(config)
    } else {
        // Ad-hoc Python tools use explicit Python labels outside saved configurations.
        name.to_ascii_lowercase().contains("python")
    }
}

fn relative(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    if relative.as_os_str().is_empty() {
        ".".into()
    } else {
        relative.to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[test]
    fn npm_tool_window_loads_real_project_scripts_off_the_ui_thread() -> std::io::Result<()> {
        let directory = tempfile::tempdir()?;
        let project = crate::project::Project::open(directory.path())?;
        fs::write(
            project.root.join("package.json"),
            r#"{"scripts":{"check":"node --version"}}"#,
        )?;
        let ctx = egui::Context::default();
        let mut workspace = Workspace::new(project);
        workspace.run_view_tools(Action::Npm, &ctx);
        assert!(workspace.dock == Some(Dock::ViewTools));
        let deadline = Instant::now() + Duration::from_secs(3);
        while workspace.view_tools.work.is_some() && Instant::now() < deadline {
            workspace.view_tools_ui(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
        let tasks = workspace
            .view_tools
            .tasks
            .results
            .as_ref()
            .expect("project scripts");
        assert!(
            tasks
                .iter()
                .any(|task| task.program == "npm" && task.args == ["run", "check"])
        );
        Ok(())
    }

    #[test]
    fn query_output_preserves_unicode_rows_and_line_boundaries() {
        let output = Output::new("one\néén\n最後".into());
        let rows: Vec<_> = output
            .lines
            .iter()
            .map(|range| &output.text[range.clone()])
            .collect();
        assert_eq!(rows, ["one", "één", "最後"]);
    }
}
