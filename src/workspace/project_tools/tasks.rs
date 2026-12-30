use super::{Dialog, Dock, Workspace, input, project_modal};
use crate::theme::{self, dialog};
use crate::workspace::{run_sessions::Session, workflows::StopTarget};
use crate::{
    cargo_tools::CargoTargetKind,
    editing::code_structure,
    editor::{Syntax, TestAction},
    runner::{RunConfig, RunKind, TaskState},
    test_discovery::{TestMarker, javascript_markers, python_markers, rust_markers},
    testing::{TestMode, TestSelector},
    tool_window::{DETAIL_ROW_HEIGHT, RowDetail, labeled_row},
};
use eframe::egui::{self, Key, Modifiers};
use regex::Regex;
use std::{
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        LazyLock,
        mpsc::{self, Receiver, TryRecvError},
    },
};

const RECENT_TASKS: usize = 20;
const MAX_LOCATIONS: usize = 128;
const PALETTE_RESULTS: usize = 200;

pub(super) enum Restart {
    Configuration(RunKind),
    RecentTask(Task),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Task {
    Config(RunConfig),
    Debug(RunConfig),
    Test(RunConfig, TestMode, Vec<TestSelector>),
    Terminal(RunConfig),
}

impl Task {
    fn config(&self) -> &RunConfig {
        match self {
            Self::Config(config)
            | Self::Debug(config)
            | Self::Test(config, _, _)
            | Self::Terminal(config) => config,
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Config(config) => config.name.clone(),
            Self::Debug(config) => format!("Debug {}", config.name),
            Self::Terminal(config) => format!("Terminal · {}", config.name),
            Self::Test(config, mode, selectors) => match (mode, selectors.len()) {
                (TestMode::Run, 0) => config.name.clone(),
                (TestMode::Run, count) => format!("{} · {count} selected", config.name),
                (TestMode::Debug, _) => format!("Debug {}", config.name),
                (TestMode::DebugFailure, _) => format!("Debug failures · {}", config.name),
                (TestMode::Coverage, _) => format!("{} with coverage", config.name),
            },
        }
    }
}

#[derive(Default)]
pub(super) struct RecentTasks(VecDeque<Task>);

impl RecentTasks {
    pub(super) fn remember(&mut self, task: Task) {
        self.0.retain(|entry| entry != &task);
        self.0.push_front(task);
        self.0.truncate(RECENT_TASKS);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

pub(super) struct RunPalette {
    mode: PickerMode,
    query: String,
    selected: usize,
    focus: bool,
    tasks: Vec<Task>,
    detected: Option<Receiver<Vec<RunConfig>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerMode {
    Anything,
    RunConfiguration,
    DebugConfiguration,
}

impl PickerMode {
    fn title(self) -> &'static str {
        match self {
            Self::Anything => "Run Anything",
            Self::RunConfiguration => "Select Configuration and Run",
            Self::DebugConfiguration => "Select Configuration and Debug",
        }
    }

    fn includes(self, config: &RunConfig) -> bool {
        self != Self::DebugConfiguration || config.kind != RunKind::Build
    }

    fn chosen_task(self, task: &Task) -> Task {
        if self == Self::DebugConfiguration {
            Task::Debug(task.config().clone())
        } else {
            task.clone()
        }
    }
}

impl Workspace {
    pub(crate) fn remember_project_task(&mut self, config: &RunConfig) {
        self.project_tools
            .tasks
            .remember(Task::Config(config.clone()));
    }

    pub(super) fn rerun_project_task(&mut self, ctx: &egui::Context) {
        let Some(task) = self.project_tools.tasks.0.front().cloned() else {
            return;
        };
        if let Task::Config(config) = &task
            && config.kind == RunKind::Run
            && let Some(index) = self.project_task_index(config)
            && let Some(run) = self
                .run_for_configuration(&self.project.configs[index])
                .filter(|run| run.running())
        {
            if self.can_restart_run(run.id) {
                self.restart_run(run.id, ctx);
            } else if run.state() == TaskState::Running {
                self.error = Some(
                    "Stop the remote configuration on its run target before relaunching it.".into(),
                );
            }
            return;
        }
        if !self.task_lane_running(&task) {
            self.launch_project_task(task, ctx);
            return;
        }
        if self.project_tools.restart.is_some() {
            return;
        }
        let config = task.config();
        match &task {
            Task::Debug(_)
                if self.debugger.configuration()
                    == Some(self.project.python.task(config).as_ref()) =>
            {
                self.debugger.stop();
            }
            Task::Config(_) | Task::Test(..)
                if self.output_task_name(config.kind) == Some(config.name.as_str()) =>
            {
                self.queue_output_restart(config.kind, Restart::RecentTask(task), ctx);
                return;
            }
            _ => {
                self.error = Some(
                    "Another task is running in this tool window. Stop it to rerun this task."
                        .into(),
                );
                return;
            }
        }
        self.project_tools.restart = Some(Restart::RecentTask(task));
        ctx.request_repaint();
    }

    fn viewed_test_task(&self) -> Option<&Task> {
        let name = self.output_task_name(RunKind::Test)?;
        self.project_tools
            .tasks
            .0
            .iter()
            .find(|task| matches!(task, Task::Test(config, _, _) if config.name == name))
    }

    pub(in crate::workspace) fn test_rerun_available(&self) -> bool {
        self.viewed_test_task().is_some()
    }

    pub(in crate::workspace) fn rerun_viewed_test(&mut self, ctx: &egui::Context) {
        if let Some(task) = self.viewed_test_task().cloned() {
            self.launch_project_task(task, ctx);
        }
    }

    fn active_configuration(&self, kind: RunKind) -> Option<&RunConfig> {
        let name = self.active_configurations[super::super::task_index(kind)].as_deref()?;
        self.project
            .configs
            .iter()
            .find(|config| config.kind == kind && config.name == name)
    }

    pub(in crate::workspace) fn can_restart_configuration(&self, kind: RunKind) -> bool {
        self.project_tools.restart.is_none()
            && self.output_state(kind) == TaskState::Running
            && self.active_configuration(kind).is_some()
    }

    pub(in crate::workspace) fn selected_running_target(&self) -> Option<StopTarget> {
        self.running_target_for(self.project.configs.get(self.selected_config)?)
    }

    pub(in crate::workspace) fn running_target_for(
        &self,
        config: &RunConfig,
    ) -> Option<StopTarget> {
        if config.kind == RunKind::Run {
            self.run_for_configuration(config)
                .filter(|run| run.running())
                .map(|run| StopTarget::Run(run.id))
        } else {
            self.output_running(config.kind)
                .then_some(StopTarget::Output(config.kind))
        }
    }

    pub(in crate::workspace) fn selected_restart_target(&self) -> Option<StopTarget> {
        let selected = self.project.configs.get(self.selected_config)?;
        let target = self.selected_running_target()?;
        if selected.kind != RunKind::Run
            && self.active_configuration(selected.kind) != Some(selected)
        {
            return None;
        }
        self.can_restart_target(target).then_some(target)
    }

    pub(in crate::workspace) fn restart_command_target(&self) -> Option<StopTarget> {
        let viewed = self.viewed_output();
        if self.dock == Some(Dock::Output) && self.can_restart_target(viewed) {
            Some(viewed)
        } else {
            self.selected_restart_target()
        }
    }

    pub(in crate::workspace) fn can_restart_target(&self, target: StopTarget) -> bool {
        match target {
            StopTarget::Run(id) => self.can_restart_run(id),
            StopTarget::Output(kind) => self.can_restart_configuration(kind),
            StopTarget::Debug => false,
        }
    }

    pub(in crate::workspace) fn restart_target(&mut self, target: StopTarget, ctx: &egui::Context) {
        match target {
            StopTarget::Run(id) => self.restart_run(id, ctx),
            StopTarget::Output(kind) => self.restart_configuration(kind, ctx),
            StopTarget::Debug => (),
        }
    }

    pub(in crate::workspace) fn restart_configuration(
        &mut self,
        kind: RunKind,
        ctx: &egui::Context,
    ) {
        if self.can_restart_configuration(kind) {
            self.show_dock(Dock::Output);
            self.output_kind = kind;
            self.queue_output_restart(kind, Restart::Configuration(kind), ctx);
        }
    }

    pub(in crate::workspace) fn clear_configuration_restart(&mut self, kind: RunKind) {
        if matches!(self.project_tools.restart, Some(Restart::Configuration(queued)) if kind == queued)
        {
            self.project_tools.restart = None;
        }
    }

    fn queue_output_restart(&mut self, kind: RunKind, restart: Restart, ctx: &egui::Context) {
        self.stop_output(kind);
        if self.output_state(kind) == TaskState::Running {
            self.error =
                Some("Couldn’t stop the running task. Review its output and try again.".into());
            return;
        }
        self.project_tools.restart = Some(restart);
        ctx.request_repaint();
    }

    fn task_lane_running(&self, task: &Task) -> bool {
        match task {
            Task::Debug(_) => self.debugger.active(),
            Task::Config(config) if config.kind == RunKind::Run => {
                self.project_task_index(config).map_or_else(
                    || self.output_running(config.kind),
                    |index| {
                        self.run_for_configuration(&self.project.configs[index])
                            .is_some_and(Session::running)
                    },
                )
            }
            Task::Config(config) | Task::Test(config, _, _) => self.output_running(config.kind),
            Task::Terminal(_) => false,
        }
    }

    fn project_task_index(&self, config: &RunConfig) -> Option<usize> {
        let current = if config.kind == RunKind::Run {
            self.runs
                .iter()
                .find(|run| &run.config == config)
                .and_then(|run| self.current_run_configuration(run))
                .unwrap_or(config)
        } else {
            config
        };
        self.project
            .configs
            .iter()
            .position(|candidate| candidate == current)
    }

    pub(in crate::workspace) fn poll_task_restart(&mut self, ctx: &egui::Context) {
        if self.close_confirmation
            || self.close_after_state
            || ctx.input(|input| input.viewport().close_requested())
        {
            self.project_tools.restart = None;
            return;
        }
        if self
            .project_tools
            .restart
            .as_ref()
            .is_some_and(|restart| match restart {
                Restart::Configuration(kind) => !self.output_running(*kind),
                Restart::RecentTask(task) => !self.task_lane_running(task),
            })
            && let Some(restart) = self.project_tools.restart.take()
        {
            match restart {
                Restart::Configuration(kind) => {
                    if let Some(config) = self.active_configuration(kind).cloned() {
                        self.remember_project_task(&config);
                        self.start_local_configuration(&config);
                    } else {
                        self.error =
                            Some("The run configuration changed before it could restart.".into());
                    }
                }
                Restart::RecentTask(task) => self.launch_project_task(task, ctx),
            }
        }
    }

    pub(super) fn open_run_anything(&mut self, ctx: &egui::Context) {
        let mut tasks: Vec<_> = self.project_tools.tasks.0.iter().cloned().collect();
        let candidates = self.project.configs.iter().cloned().chain(
            self.language_tools
                .cargo_workspace()
                .into_iter()
                .flat_map(|workspace| {
                    workspace.members.iter().flat_map(move |member| {
                        member
                            .targets
                            .iter()
                            .map(move |target| workspace.target_config(member, target))
                    })
                }),
        );
        for config in candidates {
            let task = Task::Config(config);
            if !tasks.contains(&task) {
                tasks.push(task);
            }
        }
        let root = self.project.root.clone();
        let viewport = ctx.viewport_id();
        let proxy = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        let detected = std::thread::Builder::new()
            .name("sill-task-discovery".into())
            .spawn(move || {
                if sender.send(crate::project::detect_configs(&root)).is_ok() {
                    proxy.request_repaint_of(viewport);
                }
            })
            .ok()
            .map(|_| receiver);
        self.project_tools.dialog = Some(Dialog::Run(RunPalette {
            mode: PickerMode::Anything,
            query: String::new(),
            selected: 0,
            focus: true,
            tasks,
            detected,
        }));
        ctx.request_repaint();
    }

    pub(super) fn open_configuration_picker(&mut self, debug: bool, ctx: &egui::Context) {
        let mode = if debug {
            PickerMode::DebugConfiguration
        } else {
            PickerMode::RunConfiguration
        };
        let mut selected = 0;
        let mut tasks = Vec::new();
        for (index, config) in self.project.configs.iter().enumerate() {
            if mode.includes(config) {
                if index == self.selected_config {
                    selected = tasks.len();
                }
                tasks.push(Task::Config(config.clone()));
            }
        }
        self.project_tools.dialog = Some(Dialog::Run(RunPalette {
            mode,
            query: String::new(),
            selected,
            focus: true,
            tasks,
            detected: None,
        }));
        ctx.request_repaint();
    }

    pub(in crate::workspace) fn debug_project_configuration(
        &mut self,
        index: usize,
        ctx: &egui::Context,
    ) {
        if let Some(config) = self.project.configs.get(index).cloned() {
            self.launch_project_task(Task::Debug(config), ctx);
        } else {
            self.dock = Some(Dock::Debug);
            self.debugger.open_configuration();
        }
    }

    pub(super) fn run_palette_ui(
        &mut self,
        ctx: &egui::Context,
        mut palette: RunPalette,
    ) -> Option<Dialog> {
        if let Some(discovery) = &palette.detected {
            match discovery.try_recv() {
                Ok(configs) => {
                    for config in configs {
                        let task = Task::Config(config);
                        if !palette.tasks.contains(&task) {
                            palette.tasks.push(task);
                        }
                    }
                    palette.detected = None;
                }
                Err(TryRecvError::Disconnected) => palette.detected = None,
                Err(TryRecvError::Empty) => (),
            }
        }
        let mut launch = None;
        let mut terminal = false;
        let anything = palette.mode == PickerMode::Anything;
        let can_launch = palette.mode != PickerMode::DebugConfiguration || !self.debugger.active();
        let close = project_modal(ctx, "run-anything", palette.mode.title(), 615.0, |ui| {
            let previous = palette.selected;
            let (query, enter) = input(
                ui,
                &mut palette.query,
                if anything {
                    "Configuration, script, target, or command"
                } else {
                    "Configuration"
                },
                &mut palette.focus,
            );
            let focus = query.has_focus();
            let (up, down, debug_enter) = ui.input_mut(|input| {
                (
                    focus && input.consume_key(Modifiers::NONE, Key::ArrowUp),
                    focus && input.consume_key(Modifiers::NONE, Key::ArrowDown),
                    anything && focus && input.consume_key(Modifiers::SHIFT, Key::Enter),
                )
            });
            let query_text = palette.query.trim().to_lowercase();
            let terms: Vec<_> = query_text.split_whitespace().collect();
            let matches: Vec<_> = palette
                .tasks
                .iter()
                .filter(|task| {
                    let config = task.config();
                    let description = format!(
                        "{} {} {}",
                        task.label(),
                        config.program,
                        config.args.join(" ")
                    )
                    .to_lowercase();
                    terms.iter().all(|term| description.contains(term))
                })
                .take(PALETTE_RESULTS)
                .collect();
            if query.changed() {
                palette.selected = 0;
            }
            palette.selected = palette
                .selected
                .saturating_add_signed(isize::from(down) - isize::from(up))
                .min(matches.len().saturating_sub(1));
            let mut scroll = egui::ScrollArea::vertical()
                .max_height(dialog::remaining_height(ui, 60.0).clamp(75.0, 290.0));
            if previous != palette.selected && (up || down) {
                let offset = (palette.selected as f32 * DETAIL_ROW_HEIGHT - 100.0).max(0.0);
                scroll = scroll.vertical_scroll_offset(offset);
            }
            scroll.show_rows(ui, DETAIL_ROW_HEIGHT, matches.len(), |ui, rows| {
                for index in rows {
                    let task = matches[index];
                    let config = task.config();
                    let cwd = self.project.root.join(&config.cwd);
                    let detail = format!("{} · {}", config.kind, cwd.display());
                    let label = task.label();
                    let row = labeled_row(
                        ui,
                        ("run-anything-task", index),
                        &label,
                        index == palette.selected,
                        None,
                        Some(RowDetail::Subtitle(&detail)),
                    );
                    if row.clicked() {
                        palette.selected = index;
                        query.request_focus();
                    }
                    if row.double_clicked() && can_launch {
                        launch = Some(palette.mode.chosen_task(task));
                    }
                }
            });
            if matches.is_empty() {
                if palette.detected.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Discovering project tasks…");
                    });
                } else if anything {
                    ui.label("No matching tasks.");
                } else {
                    ui.label("No matching project configurations.");
                }
            }
            let selected = matches.get(palette.selected).copied();
            dialog::footer(ui, |ui| {
                let label = if palette.mode == PickerMode::DebugConfiguration {
                    "Debug"
                } else {
                    "Run"
                };
                if (theme::primary_action(ui, selected.is_some() && can_launch, label).clicked()
                    || enter && can_launch)
                    && let Some(task) = selected
                {
                    launch = Some(palette.mode.chosen_task(task));
                }
                if !anything {
                    return;
                }
                let debug = selected.filter(|task| {
                    task.config().kind != RunKind::Build && !matches!(task, Task::Terminal(_))
                });
                if !self.debugger.active()
                    && (ui
                        .add_enabled(debug.is_some(), theme::action_button("Debug"))
                        .clicked()
                        || debug_enter)
                    && let Some(task) = debug
                {
                    launch = Some(match task {
                        Task::Test(config, _, selectors) => {
                            Task::Test(config.clone(), TestMode::Debug, selectors.clone())
                        }
                        _ => Task::Debug(task.config().clone()),
                    });
                }
                terminal = ui
                    .add_enabled(
                        !query_text.is_empty(),
                        theme::action_button("Run in New Terminal"),
                    )
                    .clicked();
            });
        });
        if let Some(task) = launch {
            if !anything
                && let Some(index) = self
                    .project
                    .configs
                    .iter()
                    .position(|config| config == task.config())
            {
                self.selected_config = index;
            }
            self.launch_project_task(task, ctx);
            return None;
        }
        if terminal {
            let command = palette.query.trim().to_owned();
            self.launch_project_task(
                Task::Terminal(RunConfig {
                    name: command.clone(),
                    program: "terminal".into(),
                    kind: RunKind::Run,
                    cwd: PathBuf::new(),
                    args: vec![command],
                    env: Default::default(),
                    env_files: Vec::new(),
                    inherit_env: true,
                }),
                ctx,
            );
            return None;
        }
        (!close).then_some(Dialog::Run(palette))
    }

    fn launch_project_task(&mut self, task: Task, ctx: &egui::Context) {
        if !self.tasks_allowed() {
            return;
        }
        match task {
            Task::Config(config) => {
                if let Some(index) = self.project_task_index(&config) {
                    self.start(index);
                } else if self.start_tool_task(&config) && config.kind != RunKind::Test {
                    self.remember_project_task(&config);
                }
            }
            Task::Debug(config) => {
                if self.debugger.active() {
                    self.error =
                        Some("Stop the active debug session before starting another.".into());
                    return;
                }
                if self.needs_launch_save() {
                    self.defer_launch(move |workspace, ctx| {
                        workspace.launch_project_task(Task::Debug(config), ctx)
                    });
                    return;
                }
                let prepared = self.project.python.task(&config);
                self.dock = Some(Dock::Debug);
                self.debugger
                    .start(&self.project.root, &prepared, &mut self.editor, ctx);
                if self.debugger.active() {
                    self.project_tools.tasks.remember(Task::Debug(config));
                }
            }
            Task::Test(config, mode, selectors) => {
                self.start_test(config, mode, &selectors);
            }
            Task::Terminal(config) => {
                let result = self.terminal.new_tab(
                    self.project.root.join(&config.cwd),
                    config.args.first().cloned(),
                    ctx,
                );
                if self
                    .record_error("Couldn’t open terminal", result)
                    .is_some()
                {
                    self.dock = Some(Dock::Terminal);
                    self.project_tools.tasks.remember(Task::Terminal(config));
                }
            }
        }
    }

    pub(super) fn run_context(&mut self, debug: bool, ctx: &egui::Context) {
        let Some(document) = self.editor.active_document() else {
            return;
        };
        let path = &document.path;
        let syntax = Syntax::from_path(path);
        let text = &document.text;
        let structure = code_structure(syntax, text);
        let markers = match syntax {
            Syntax::Python => python_markers(path, text, true, true),
            Syntax::Rust => rust_markers(text, &structure),
            Syntax::JavaScript | Syntax::TypeScript => javascript_markers(text, &structure),
            _ => Vec::new(),
        };
        let line = self
            .editor
            .cursor_position()
            .map_or(0, |(line, _)| line.saturating_sub(1));
        if let Some(marker) = markers
            .into_iter()
            .rev()
            .find(|marker| in_test(marker, line, text, &structure, syntax))
        {
            self.start_gutter_test(TestAction {
                path: path.clone(),
                name: marker.name,
                suite: marker.suite,
                kind: marker.kind,
                debug,
            });
            return;
        }

        let binary = self.language_tools.cargo_workspace().and_then(|workspace| {
            workspace.members.iter().find_map(|member| {
                member
                    .targets
                    .iter()
                    .find(|target| {
                        target.source_path == *path
                            && matches!(
                                target.kind,
                                CargoTargetKind::Binary | CargoTargetKind::Example
                            )
                    })
                    .map(|target| workspace.target_config(member, target))
            })
        });
        let selected = self.project.configs.get(self.selected_config);
        let root = &self.project.root;
        let config = binary
            .or_else(|| web_source_config(root, path, text, selected, &self.project.configs))
            .or_else(|| source_config(root, path, selected));
        if let Some(config) = config {
            let task = if debug {
                Task::Debug(config)
            } else {
                Task::Config(config)
            };
            self.launch_project_task(task, ctx);
        } else {
            self.error = Some(
                "No runnable target for this file. Pick a configuration from Run Anything.".into(),
            );
        }
    }

    pub(super) fn task_location_links_impl(&mut self, ui: &mut egui::Ui) {
        let target = self.viewed_output();
        let task = match target {
            StopTarget::Run(id) => self.runs.get(id).and_then(|run| run.runner()),
            StopTarget::Output(kind) => Some(&self.tasks[crate::workspace::task_index(kind)]),
            StopTarget::Debug => None,
        };
        let Some(task) = task else { return };
        let links = &mut self.project_tools.output_links;
        let key = (target, task.output_revision());
        if links.key != Some(key) {
            links.items = output_locations(task.output());
            links.key = Some(key);
        }
        if links.items.is_empty() {
            return;
        }
        let mut chosen = None;
        egui::CollapsingHeader::new(format!("Source locations ({})", links.items.len()))
            .id_salt(("task-sources", target))
            .default_open(task.state() == crate::runner::TaskState::Failed)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("output-source-locations")
                    .max_height(105.0)
                    .show(ui, |ui| {
                        for location in &links.items {
                            let label = format!(
                                "{}:{}:{}",
                                location.path.display(),
                                location.line,
                                location.column
                            );
                            if ui.link(label).clicked() {
                                chosen = Some(location.clone());
                            }
                        }
                    });
            });
        if let Some(location) = chosen {
            let path = [task.working_directory(), self.project.root.as_path()]
                .into_iter()
                .find_map(|directory| {
                    let path = directory.join(&location.path).canonicalize().ok()?;
                    (path.starts_with(&self.project.root) && path.is_file()).then_some(path)
                });
            if let Some(path) = path {
                self.jump_project_line(&path, location.line, location.column);
            } else {
                self.error = Some(format!(
                    "Couldn’t resolve {} in this project.",
                    location.path.display()
                ));
            }
        }
    }
}

fn in_test(
    marker: &TestMarker,
    line: usize,
    text: &str,
    structure: &crate::editing::CodeStructure,
    syntax: Syntax,
) -> bool {
    if marker.line == line {
        return true;
    }
    if marker.line > line {
        return false;
    }
    if matches!(syntax, Syntax::Python) {
        let mut source = text.lines().skip(marker.line);
        let Some(header) = source.next() else {
            return false;
        };
        let indent = header.len() - header.trim_start_matches([' ', '\t']).len();
        return source.take(line - marker.line).all(|row| {
            row.trim().is_empty() || row.len() - row.trim_start_matches([' ', '\t']).len() > indent
        });
    }
    let mut lines = std::iter::once(0).chain(text.match_indices('\n').map(|(byte, _)| byte + 1));
    let Some(header) = lines.nth(marker.line) else {
        return false;
    };
    let Some(next_line) = lines.next() else {
        return false;
    };
    let body = if line == marker.line + 1 {
        next_line
    } else {
        let Some(body) = lines.nth(line - marker.line - 2) else {
            return false;
        };
        body
    };
    structure
        .folds
        .iter()
        .any(|range| (header..next_line).contains(&range.start) && body <= range.end)
}

fn web_source_config(
    root: &Path,
    path: &Path,
    text: &str,
    selected: Option<&RunConfig>,
    configurations: &[RunConfig],
) -> Option<RunConfig> {
    if path.extension().is_none_or(|ext| ext != "py") || text.len() > 2 * 1024 * 1024 {
        return None;
    }
    let choices = crate::python::web::configurations(path.strip_prefix(root).ok()?, text);
    if let Some(selected) =
        selected.filter(|selected| choices.iter().any(|(name, _)| name == &selected.name))
    {
        return Some(selected.clone());
    }
    let (name, args) = choices.into_iter().next()?;
    if let Some(configuration) = configurations
        .iter()
        .find(|configuration| configuration.name == name)
    {
        return Some(configuration.clone());
    }
    let mut config = source_config(root, path, selected)?;
    config.name = name;
    config.args = args;
    config.cwd = root.to_owned();
    Some(config)
}

fn source_config(root: &Path, path: &Path, selected: Option<&RunConfig>) -> Option<RunConfig> {
    let program = match path.extension()?.to_str()? {
        "py" => "python3",
        "js" | "mjs" | "cjs" | "ts" | "mts" | "cts" => "node",
        _ => return None,
    };
    let inherited = selected.filter(|config| path.starts_with(root.join(&config.cwd)));
    let cwd = inherited.map_or_else(
        || {
            path.parent()
                .filter(|parent| parent.starts_with(root))
                .unwrap_or(root)
                .to_owned()
        },
        |config| config.cwd.clone(),
    );
    let env = inherited.map_or_else(Default::default, |config| config.env.clone());
    Some(RunConfig {
        name: format!("Run {}", path.file_name()?.to_string_lossy()),
        cwd,
        env,
        kind: RunKind::Run,
        program: program.to_owned(),
        args: vec![path.to_str()?.to_owned()],
        env_files: inherited.map_or_else(Vec::new, |config| config.env_files.clone()),
        inherit_env: inherited.is_none_or(|config| config.inherit_env),
    })
}

#[derive(Default)]
pub(super) struct OutputLinks {
    key: Option<(StopTarget, u64)>,
    items: Vec<OutputLocation>,
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct OutputLocation {
    path: PathBuf,
    line: usize,
    column: usize,
}

static PAREN_LOCATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(.+?\.[A-Za-z0-9]+)\(([1-9][0-9]*),\s*([1-9][0-9]*)\):").unwrap()
});

static PYTHON_LOCATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"File "([^"]+)", line ([1-9][0-9]*)"#).unwrap());
static COLON_LOCATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?x) ^\s*(?:-->|:::)\s+([^:\r\n]+):([1-9][0-9]*)(?::([1-9][0-9]*))?|(?:^|[(\s])([^()\s:]+\.[A-Za-z0-9]+):([1-9][0-9]*)(?::([1-9][0-9]*))?"
).unwrap()
});

fn output_locations(output: &str) -> Vec<OutputLocation> {
    let mut seen = HashSet::new();
    output
        .lines()
        .rev()
        .take(1000)
        .filter_map(|line| {
            let location = if let Some(parts) = PAREN_LOCATION.captures(line) {
                OutputLocation {
                    path: PathBuf::from(&parts[1]),
                    line: parts[2].parse().ok()?,
                    column: parts[3].parse().ok()?,
                }
            } else if let Some(parts) = PYTHON_LOCATION.captures(line) {
                OutputLocation {
                    path: PathBuf::from(&parts[1]),
                    line: parts[2].parse().ok()?,
                    column: 1,
                }
            } else {
                let parts = COLON_LOCATION.captures(line)?;
                let first = if parts.get(1).is_some() { 1 } else { 4 };
                OutputLocation {
                    path: PathBuf::from(parts[first].trim()),
                    line: parts[first + 1].parse().ok()?,
                    column: parts
                        .get(first + 2)
                        .and_then(|part| part.as_str().parse().ok())
                        .unwrap_or(1),
                }
            };
            seen.insert(location.clone()).then_some(location)
        })
        .take(MAX_LOCATIONS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn rerun_waits_for_the_running_configuration_to_stop() -> std::io::Result<()> {
        use crate::runner::TaskState;
        use std::{
            thread,
            time::{Duration, Instant},
        };

        let directory = tempfile::tempdir()?;
        let mut project = crate::project::Project::open(directory.path())?;
        project.configs = vec![RunConfig {
            name: "Restart fixture".into(),
            kind: RunKind::Run,
            program: "/bin/sleep".into(),
            args: vec!["10".into()],
            cwd: PathBuf::new(),
            env: Default::default(),
            env_files: Vec::new(),
            inherit_env: true,
        }];
        let mut workspace = Workspace::new(project);
        let ctx = egui::Context::default();
        workspace.start(0);
        let id = workspace.runs.selected.unwrap();
        assert_eq!(workspace.runs.get(id).unwrap().state(), TaskState::Running);
        workspace.rerun_project_task(&ctx);
        assert_eq!(workspace.runs.get(id).unwrap().state(), TaskState::Stopping);
        assert!(workspace.runs.selected == Some(id));

        let task = workspace.runs.get_mut(id).unwrap().runner_mut().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while task.is_running() && Instant::now() < deadline {
            task.poll();
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(task.state(), TaskState::Stopped);
        workspace.poll_run_sessions(&ctx);
        let restarted = workspace.runs.find("Restart fixture").unwrap();
        assert!(restarted.id != id);
        assert_eq!(restarted.state(), TaskState::Running);
        Ok(())
    }

    #[test]
    fn configuration_picker_selects_the_current_configuration_and_filters_builds_for_debug()
    -> std::io::Result<()> {
        let directory = tempfile::tempdir()?;
        let mut project = crate::project::Project::open(directory.path())?;
        project.configs = [RunKind::Build, RunKind::Run, RunKind::Test]
            .into_iter()
            .map(|kind| RunConfig {
                name: kind.to_string(),
                kind,
                program: "fixture".into(),
                args: Vec::new(),
                cwd: PathBuf::new(),
                env: Default::default(),
                env_files: Vec::new(),
                inherit_env: true,
            })
            .collect();
        let mut workspace = Workspace::new(project);
        workspace.selected_config = 2;
        let ctx = egui::Context::default();
        workspace.open_configuration_picker(true, &ctx);
        let Some(Dialog::Run(palette)) = workspace.project_tools.dialog.as_ref() else {
            panic!("expected a configuration picker");
        };
        assert_eq!(palette.tasks.len(), 2);
        assert_eq!(palette.selected, 1);
        assert!(
            matches!(palette.mode.chosen_task(&palette.tasks[palette.selected]),
            Task::Debug(config) if config.kind == RunKind::Test)
        );
        workspace.open_configuration_picker(false, &ctx);
        let Some(Dialog::Run(palette)) = workspace.project_tools.dialog.as_ref() else {
            panic!("expected a configuration picker");
        };
        assert_eq!(palette.tasks.len(), 3);
        assert_eq!(palette.selected, 2);
        assert!(
            matches!(palette.mode.chosen_task(&palette.tasks[palette.selected]),
            Task::Config(config) if config.kind == RunKind::Test)
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn run_anything_launches_a_saved_configuration_on_enter() -> std::io::Result<()> {
        let directory = tempfile::tempdir()?;
        let mut project = crate::project::Project::open(directory.path())?;
        project.configs = vec![RunConfig {
            name: "Run palette fixture".into(),
            kind: RunKind::Run,
            program: "/usr/bin/printf".into(),
            args: vec!["run-palette-ok".into()],
            cwd: PathBuf::new(),
            env: Default::default(),
            env_files: Vec::new(),
            inherit_env: true,
        }];
        let mut workspace = Workspace::new(project);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            workspace.run_project_tool(super::super::Action::RunAnything, ctx);
            workspace.project_tools_ui(ctx);
        });
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| workspace.project_tools_ui(ctx));
        let task = workspace
            .console_runner_mut(workspace.viewed_output())
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while task.is_running() && std::time::Instant::now() < deadline {
            task.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(task.state(), crate::runner::TaskState::Succeeded);
        assert_eq!(task.output(), "run-palette-ok");
        Ok(())
    }

    #[test]
    fn links_point_to_rust_python_and_node_sources() {
        let input = "  --> src/with space.rs:12:8\n  File \"tests/test_feature.py\", line 7\n  at test (src/entry.ts:30:3)\n";
        let diagnostics = output_locations("src/my app.ts(13,5): error TS1234");
        assert_eq!(diagnostics[0].path, Path::new("src/my app.ts"));
        assert_eq!((diagnostics[0].line, diagnostics[0].column), (13, 5));
        let sites = output_locations(input);
        assert_eq!(sites.len(), 3);
        assert_eq!(sites[0].path, Path::new("src/entry.ts"));
        assert_eq!((sites[1].line, sites[1].column), (7, 1));
        assert_eq!((sites[2].line, sites[2].column), (12, 8));
    }
}
