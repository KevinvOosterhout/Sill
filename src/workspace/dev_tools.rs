use crate::theme;
mod formatting;
mod formatting_settings;
mod http;
pub(super) use http::{curl_command, curl_config};
mod inspections;
mod notebook;
mod oxlint;
mod profiles;

use super::{Dock, Workspace, WorkspaceAction};
use crate::{
    editor::Editor,
    project::Project,
    runner::{RunConfig, RunKind, Runner, TaskState},
    theme::quiet_button,
};
use eframe::egui;
use formatting::{Formatter, Request, Style, python_file};
use formatting_settings::Settings;
use inspections::Finding;
pub(super) use inspections::Inspector;
use notebook::Notebook;
use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

const REPORT_LIMIT: usize = 12 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Inspect,
    Packages,
    Django,
    Notebook,
    Eslint,
    Prettier,
    Oxlint,
    Oxfmt,
    Rustfmt,
    Ruff,
    Black,
    Ty,
    FormatSettings,
    WebOptions,
    FormatOutput,
    Http,
}

pub(super) const ACTIONS: [(&str, &str, WorkspaceAction); 16] = [
    (
        "Inspect Project",
        "",
        WorkspaceAction::Developer(Action::Inspect),
    ),
    (
        "Python Packages",
        "",
        WorkspaceAction::Developer(Action::Packages),
    ),
    (
        "Django Management",
        "",
        WorkspaceAction::Developer(Action::Django),
    ),
    (
        "Open Notebook",
        "",
        WorkspaceAction::Developer(Action::Notebook),
    ),
    (
        "Fix File with ESLint",
        "",
        WorkspaceAction::Developer(Action::Eslint),
    ),
    (
        "Format File with Prettier",
        "",
        WorkspaceAction::Developer(Action::Prettier),
    ),
    (
        "Fix File with Oxlint",
        "",
        WorkspaceAction::Developer(Action::Oxlint),
    ),
    (
        "Format File with Oxfmt",
        "",
        WorkspaceAction::Developer(Action::Oxfmt),
    ),
    (
        "Reformat File with Rustfmt",
        "",
        WorkspaceAction::Developer(Action::Rustfmt),
    ),
    (
        "Format File with Ruff",
        "",
        WorkspaceAction::Developer(Action::Ruff),
    ),
    (
        "Format File with Black",
        "",
        WorkspaceAction::Developer(Action::Black),
    ),
    (
        "Check Python File with ty",
        "",
        WorkspaceAction::Developer(Action::Ty),
    ),
    (
        "File Formatting Settings…",
        "",
        WorkspaceAction::Developer(Action::FormatSettings),
    ),
    (
        "File Tool Output",
        "",
        WorkspaceAction::Developer(Action::FormatOutput),
    ),
    (
        "Web Tool Settings",
        "",
        WorkspaceAction::Developer(Action::WebOptions),
    ),
    (
        "Run HTTP Request",
        "",
        WorkspaceAction::Developer(Action::Http),
    ),
];

pub(super) struct DeveloperTools {
    pane: Action,
    runner: Runner,
    report: Option<Report>,
    reading_inspection: Option<InspectionRead>,
    status: Option<String>,
    response: String,
    packages: Vec<(String, String)>,
    package: String,
    package_interpreter: String,
    django: String,
    django_args: String,
    notebook: Option<Notebook>,
    notebook_open: bool,
    inspector_jobs: VecDeque<(Inspector, RunConfig)>,
    inspection_errors: Vec<String>,
    findings: Vec<Finding>,
    profiles: profiles::Settings,
    formatter: Formatter,
    settings: Settings,
}

enum Report {
    Packages(tempfile::TempDir),
    Inspector(Inspector, tempfile::TempDir),
    Http(tempfile::TempDir),
    RefreshPackages,
}

struct InspectionRead {
    tool: Inspector,
    succeeded: bool,
    console: String,
    results: Receiver<Result<Vec<Finding>, String>>,
}

impl Action {
    fn style(self) -> Option<Style> {
        match self {
            Self::Eslint => Some(Style::Eslint),
            Self::Prettier => Some(Style::Prettier),
            Self::Oxlint => Some(Style::Oxlint),
            Self::Oxfmt => Some(Style::Oxfmt),
            Self::Rustfmt => Some(Style::Rustfmt),
            Self::Ruff => Some(Style::Ruff),
            Self::Black => Some(Style::Black),
            _ => None,
        }
    }
}

impl DeveloperTools {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            pane: Action::Inspect,
            runner: Runner::default(),
            report: None,
            reading_inspection: None,
            status: None,
            response: String::new(),
            packages: Vec::new(),
            package: String::new(),
            package_interpreter: String::new(),
            django: "check".into(),
            django_args: String::new(),
            notebook: None,
            notebook_open: false,
            inspector_jobs: VecDeque::new(),
            inspection_errors: Vec::new(),
            findings: Vec::new(),
            profiles: profiles::Settings::new(root),
            formatter: Formatter::default(),
            settings: Settings::new(root),
        }
    }

    pub(super) fn running(&self) -> bool {
        self.command_running()
            || self.formatter.running()
            || self.notebook.as_ref().is_some_and(Notebook::running)
    }

    pub(super) fn activity(&self) -> (bool, bool) {
        (self.formatter.running(), self.command_running())
    }
    pub(super) fn stop_formatter(&mut self) {
        self.formatter.cancel();
    }
    pub(super) fn stop_command(&mut self) {
        self.inspector_jobs.clear();
        self.runner.stop();
        self.reading_inspection = None;
    }
    fn command_running(&self) -> bool {
        self.runner.is_running() || self.reading_inspection.is_some()
    }

    pub(super) fn dirty(&self) -> bool {
        self.notebook.as_ref().is_some_and(Notebook::dirty)
    }

    pub(super) fn title(&self) -> &'static str {
        match self.pane {
            Action::Inspect => "Project Inspections",
            Action::Packages => "Python Packages",
            Action::Django => "Django Management",
            Action::Notebook => "Notebook",
            Action::Http => "HTTP Response",
            _ => "File Tool Output",
        }
    }

    fn start(&mut self, project: &Project, config: RunConfig) -> bool {
        self.response.clear();
        let result = self.runner.start(&project.root, &config);
        self.started(result)
    }

    fn record(
        &mut self,
        project: &Project,
        config: RunConfig,
        source: Option<&str>,
    ) -> Option<tempfile::TempDir> {
        self.response.clear();
        let result: io::Result<_> = (|| {
            let report = tempfile::tempdir()?;
            let output = report.path().join("stdout");
            let limit = REPORT_LIMIT as u64 + 1;
            if let Some(source) = source {
                self.runner.start_filter(
                    &project.root,
                    &config,
                    source_input(source)?,
                    &output,
                    limit,
                )?;
            } else {
                self.runner
                    .start_recording(&project.root, &config, &output, limit)?;
            }
            Ok(report)
        })();
        match result {
            Ok(report) => {
                self.status = None;
                Some(report)
            }
            Err(error) => {
                self.status = Some(format!(
                    "Couldn’t start {}. Check that the tool is installed. {error}",
                    config.name
                ));
                None
            }
        }
    }

    fn started(&mut self, result: io::Result<()>) -> bool {
        self.status = result
            .err()
            .map(|error| format!("Couldn’t start command. {error}"));
        self.status.is_none()
    }

    fn packages(&mut self, project: &Project) {
        let configuration = job(
            "List Python packages",
            &python_command(project),
            &["-m", "pip", "list", "--format=json"],
        );
        self.package_interpreter = configuration.program.clone();
        self.report = self
            .record(
                project,
                project.python.task(&configuration).into_owned(),
                None,
            )
            .map(Report::Packages);
    }

    fn python_packages_ui(&mut self, ui: &mut egui::Ui, project: &Project) {
        let running = self.runner.is_running();
        ui.weak(format!("Interpreter {}", self.package_interpreter));
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!running, quiet_button("Refresh")).clicked() {
                self.packages(project);
            }
            ui.add(
                theme::text_field(&mut self.package)
                    .desired_width(210.0)
                    .hint_text("Package or package==version")
                    .char_limit(180),
            );
            let spec = self.package.trim();
            let valid = !spec.is_empty()
                && spec
                    .bytes()
                    .next()
                    .is_some_and(|byte| byte.is_ascii_alphanumeric())
                && spec
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.[]=!~<>,*".contains(&byte));
            if ui
                .add_enabled(!running && valid, quiet_button("Install / Update"))
                .clicked()
            {
                let config = job(
                    "Install Python package",
                    &python_command(project),
                    &["-m", "pip", "install", "--upgrade", spec],
                );
                if self.start(project, project.python.task(&config).into_owned()) {
                    self.report = Some(Report::RefreshPackages);
                }
            }
        });
        let mut uninstall = None;
        egui::ScrollArea::vertical()
            .id_salt("python-packages")
            .show(ui, |ui| {
                for (name, version) in &self.packages {
                    ui.horizontal(|ui| {
                        if ui.selectable_label(self.package == *name, name).clicked() {
                            self.package.clone_from(name);
                        }
                        ui.weak(version);
                        if ui
                            .add_enabled(
                                !running && self.package == *name,
                                egui::Button::new("Uninstall"),
                            )
                            .clicked()
                        {
                            uninstall = Some(name.clone());
                        }
                    });
                }
            });
        if let Some(name) = uninstall {
            let config = job(
                "Uninstall Python package",
                &python_command(project),
                &["-m", "pip", "uninstall", "-y", "--", &name],
            );
            if self.start(project, project.python.task(&config).into_owned()) {
                self.report = Some(Report::RefreshPackages);
            }
        }
    }

    fn django_ui(&mut self, ui: &mut egui::Ui, project: &Project) {
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("django-command")
                .selected_text(&self.django)
                .show_ui(ui, |ui| {
                    for command in [
                        "check",
                        "showmigrations",
                        "makemigrations",
                        "migrate",
                        "runserver",
                        "collectstatic",
                        "test",
                        "custom",
                    ] {
                        ui.selectable_value(&mut self.django, command.into(), command);
                    }
                });
            if ui
                .add_enabled(
                    !self.runner.is_running(),
                    quiet_button("Run Management Command"),
                )
                .clicked()
            {
                let mut args = self
                    .django_args
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty());
                let name = if self.django == "custom" {
                    args.next().unwrap_or("")
                } else {
                    &self.django
                };
                if name.is_empty()
                    || !name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                {
                    self.status =
                        Some("Enter the management command name on the first line.".into());
                } else {
                    let mut config = job(
                        "Django management",
                        &python_command(project),
                        &["-u", "manage.py", name],
                    );
                    config.args.extend(args.map(str::to_owned));
                    self.start(project, project.python.task(&config).into_owned());
                }
            }
        });
        ui.add(
            theme::text_area(&mut self.django_args)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text("One argument per line")
                .char_limit(8192),
        );
    }

    fn inspect(&mut self, project: &Project) {
        self.inspect_with(project, None);
    }

    fn inspect_with(&mut self, project: &Project, selected: Option<Inspector>) {
        self.profiles.invalidate();
        self.findings.clear();
        self.inspection_errors.clear();
        self.inspector_jobs = Inspector::commands(project)
            .into_iter()
            .filter(|(inspector, _)| selected.is_none_or(|selected| selected == *inspector))
            .collect();
        if self.inspector_jobs.is_empty() {
            self.status = Some(selected.map_or_else(
                || "Project inspections support Cargo, Python, and JavaScript projects.".into(),
                |inspector| format!("{} doesn’t apply to this project.", inspector.name()),
            ));
        } else {
            self.next_inspector(project);
        }
    }

    fn next_inspector(&mut self, project: &Project) {
        while let Some((inspector, config)) = self.inspector_jobs.pop_front() {
            if let Some(report) = self.record(project, config, None) {
                self.report = Some(Report::Inspector(inspector, report));
                return;
            }
            if let Some(error) = self.status.take() {
                self.inspection_errors.push(error);
            }
        }
        self.status = Some(format!(
            "Project inspections finished with {} findings.",
            self.findings.len()
        ));
    }

    fn inspect_ui(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        editor: &mut Editor,
        git: &crate::git::GitPanel,
    ) {
        if ui
            .add_enabled(!self.command_running(), quiet_button("Run Inspections"))
            .clicked()
        {
            self.inspect(project);
        }
        for error in &self.inspection_errors {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        self.profiles.toolbar(ui);
        let visible = self.profiles.visible(&self.findings, git);
        ui.weak(format!(
            "{} visible · Right-click to hide a finding",
            visible.len()
        ));
        egui::ScrollArea::vertical()
            .id_salt("inspections")
            .show_rows(ui, theme::CONTROL_HEIGHT, visible.len(), |ui, rows| {
                for &(index, severity) in &visible[rows] {
                    let item = &self.findings[index];
                    let path = item.path.strip_prefix(&project.root).unwrap_or(&item.path);
                    let caption = format!(
                        "{} · {}:{} · {} {}",
                        severity,
                        path.display(),
                        u64::from(item.range.start.line) + 1,
                        item.rule,
                        item.message
                    );
                    let response = ui
                        .add(egui::Button::new(&caption).frame(false).truncate())
                        .on_hover_text(caption);
                    theme::context_menu(&response).show(|ui| {
                        if ui.button("Hide in this session").clicked() {
                            self.profiles.suppress(item);
                            ui.close();
                        }
                    });
                    if response.clicked()
                        && let Err(error) = item.path.canonicalize().and_then(|path| {
                            if !path.starts_with(&project.root) {
                                return Err(io::Error::other("The file is outside this project."));
                            }
                            editor.jump_to(&path, item.range)
                        })
                    {
                        self.status = Some(format!("Couldn’t open inspection location. {error}"));
                    }
                }
            });
    }

    fn file_tools_ui(&mut self, ui: &mut egui::Ui) {
        if let Some(status) = &self.formatter.status {
            ui.label(status);
        }
        if self.formatter.running() && ui.button("Stop file tools").clicked() {
            self.formatter.cancel();
        }
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        editor: &mut Editor,
        git: &crate::git::GitPanel,
    ) {
        if let Some(status) = &self.status {
            ui.weak(status);
        }
        let running = self.command_running();
        if running {
            ui.horizontal(|ui| {
                if self.reading_inspection.is_some() {
                    ui.label("Reading inspection results…");
                } else {
                    ui.label(self.runner.status());
                }
                if ui.button("Stop").clicked() {
                    self.inspector_jobs.clear();
                    if self.reading_inspection.take().is_some() {
                        self.status = Some("Project inspections stopped.".into());
                    } else {
                        self.runner.stop();
                    }
                }
            });
        }
        match self.pane {
            Action::Inspect => self.inspect_ui(ui, project, editor, git),
            Action::Packages => self.python_packages_ui(ui, project),
            Action::Django => self.django_ui(ui, project),
            Action::Notebook => {
                if let Some(notebook) = &mut self.notebook {
                    notebook.ui(ui, project, editor);
                }
            }
            Action::Http => (),
            _ => self.file_tools_ui(ui),
        }
        let output = match self.pane {
            Action::Django => self.runner.output(),
            Action::Http if running || self.response.is_empty() => self.runner.output(),
            Action::Http => &self.response,
            Action::FormatOutput => &self.formatter.check_output,
            _ => "",
        };
        if !output.is_empty() {
            let mut end = output.len().min(64 * 1024);
            while !output.is_char_boundary(end) {
                end -= 1;
            }
            if end < output.len() {
                ui.weak("Output preview limited to 64 KiB.");
            }
            ui.horizontal(|ui| {
                if ui.add(quiet_button("Copy Output")).clicked() {
                    ui.ctx().copy_text(output.into());
                }
            });
            egui::ScrollArea::both()
                .id_salt("developer-output")
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(&output[..end]).monospace())
                            .selectable(true)
                            .extend(),
                    );
                });
        }
    }

    fn poll(&mut self, project: &Project, ctx: &egui::Context) {
        self.settings.poll(ctx);
        if let Some(notebook) = &mut self.notebook {
            notebook.poll(ctx);
        }
        self.runner.poll();
        if self.runner.is_running() {
            ctx.request_repaint_after(Duration::from_millis(45));
            return;
        }
        if self.reading_inspection.is_some() {
            self.poll_inspection(project, ctx);
            return;
        }
        let Some(report) = self.report.take() else {
            return;
        };
        if self.runner.state() == TaskState::Stopped {
            self.status = Some("Command stopped.".into());
            return;
        }
        match report {
            Report::Packages(report) => {
                match read_report(&report, REPORT_LIMIT).and_then(|output| {
                    serde_json::from_str::<Vec<BTreeMap<String, String>>>(&output)
                        .map_err(|error| error.to_string())
                }) {
                    Ok(packages) => {
                        self.packages = packages
                            .into_iter()
                            .filter_map(|package| {
                                Some((
                                    package.get("name")?.clone(),
                                    package.get("version")?.clone(),
                                ))
                            })
                            .collect()
                    }
                    Err(error) => {
                        self.status = Some(format!(
                            "Couldn’t list packages. {error} {}",
                            short(self.runner.output())
                        ))
                    }
                }
            }
            Report::RefreshPackages => {
                if self.runner.state() == TaskState::Succeeded {
                    self.packages(project);
                    ctx.request_repaint_after(Duration::from_millis(45));
                } else {
                    self.status = Some(format!(
                        "Package change failed. {}",
                        short(self.runner.output())
                    ));
                }
            }
            Report::Http(report) => {
                match read_report(&report, 4 * 1024 * 1024) {
                    Ok(output) => self.response = output,
                    Err(error) => self.status = Some(error),
                }
                if self.runner.state() != TaskState::Succeeded {
                    self.status = Some(format!(
                        "HTTP request failed. {}",
                        short(self.runner.output())
                    ));
                }
            }
            Report::Inspector(inspector, report) => {
                let root = project.root.clone();
                let (sender, results) = mpsc::sync_channel(1);
                let spawn = std::thread::Builder::new()
                    .name("sill-project-inspection".into())
                    .spawn(move || {
                        let result = read_report(&report, REPORT_LIMIT)
                            .and_then(|output| inspector.parse(&root, &output));
                        let _ = sender.send(result);
                    });
                if let Err(error) = spawn {
                    self.inspection_errors.push(format!(
                        "Couldn’t read {} results. {error}",
                        inspector.name()
                    ));
                    self.next_inspector(project);
                } else {
                    self.reading_inspection = Some(InspectionRead {
                        tool: inspector,
                        succeeded: self.runner.state() == TaskState::Succeeded,
                        console: short(self.runner.output()),
                        results,
                    });
                }
                ctx.request_repaint_after(Duration::from_millis(45));
            }
        }
    }

    fn poll_inspection(&mut self, project: &Project, ctx: &egui::Context) {
        let Some(reading) = &self.reading_inspection else {
            return;
        };
        let result = match reading.results.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err("The report reader stopped.".into()),
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(45));
                return;
            }
        };
        match result {
            Ok(items) if !items.is_empty() || reading.succeeded => {
                self.profiles.invalidate();
                self.findings.extend(items);
            }
            Ok(_) => self.inspection_errors.push(format!(
                "{} failed. {}",
                reading.tool.name(),
                reading.console
            )),
            Err(error) => self.inspection_errors.push(format!(
                "Couldn’t read {} results. {error} {}",
                reading.tool.name(),
                reading.console
            )),
        }
        self.reading_inspection = None;
        self.next_inspector(project);
        ctx.request_repaint_after(Duration::from_millis(45));
    }
}

#[derive(Clone, Copy)]
pub(super) enum NotebookInspector {
    Variables,
    Plots,
    Data,
}

impl NotebookInspector {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Variables => "Jupyter Variables",
            Self::Plots => "Plots",
            Self::Data => "Data View",
        }
    }
}

impl Workspace {
    pub(super) fn run_named_inspection(&mut self, inspection: Inspector, ctx: &egui::Context) {
        let tools = &mut self.developer_tools;
        if tools.command_running() {
            self.error =
                Some("Stop the active developer command before running an inspection.".into());
            return;
        }
        self.dock = Some(Dock::Developer);
        tools.pane = Action::Inspect;
        if self.needs_launch_save() {
            self.defer_launch(move |workspace, ctx| {
                workspace.run_named_inspection(inspection, ctx)
            });
        } else {
            self.developer_tools
                .inspect_with(&self.project, Some(inspection));
        }
        ctx.request_repaint();
    }

    pub(super) fn import_inspection(
        &mut self,
        inspector: Inspector,
        path: PathBuf,
        ctx: &egui::Context,
    ) {
        let tools = &mut self.developer_tools;
        if tools.command_running() {
            self.error = Some(
                "Stop the active developer command before importing an inspection report.".into(),
            );
            return;
        }
        let (sender, results) = mpsc::channel();
        let root = self.project.root.clone();
        let repaint = ctx.clone();
        let viewport = ctx.viewport_id();
        let worker = std::thread::Builder::new()
            .name("sill-inspection-import".into())
            .spawn(move || {
                let result = (|| {
                    let info = fs::metadata(&path).map_err(|error| error.to_string())?;
                    if !info.is_file() || info.len() > REPORT_LIMIT as u64 {
                        return Err("Choose a regular inspection report under 12 MiB.".into());
                    }
                    let mut text = String::new();
                    File::open(&path)
                        .and_then(|file| {
                            file.take(REPORT_LIMIT as u64 + 1).read_to_string(&mut text)
                        })
                        .map_err(|error| error.to_string())?;
                    if text.len() > REPORT_LIMIT {
                        return Err("The inspection report exceeded 12 MiB.".into());
                    }
                    if matches!(inspector, Inspector::Cargo)
                        && !text.lines().any(|line| {
                            serde_json::from_str::<serde_json::Value>(line)
                                .is_ok_and(|value| value["reason"].is_string())
                        })
                    {
                        return Err("The report does not contain Cargo JSON messages.".into());
                    }
                    inspector.parse(&root, &text)
                })();
                let _ = sender.send(result);
                repaint.request_repaint_of(viewport);
            });
        if let Err(error) = worker {
            self.error = Some(format!(
                "Couldn’t start reading the inspection report. {error}"
            ));
            return;
        }
        tools.profiles.invalidate();
        tools.findings.clear();
        tools.inspection_errors.clear();
        tools.inspector_jobs.clear();
        tools.pane = Action::Inspect;
        tools.reading_inspection = Some(InspectionRead {
            tool: inspector,
            succeeded: true,
            console: String::new(),
            results,
        });
        self.dock = Some(Dock::Developer);
        ctx.request_repaint();
    }

    pub(super) fn developer_enabled(&self, action: Action) -> bool {
        let path = self.editor.active_path();
        match action {
            Action::Packages => self.project.python.applies_to(&self.project.root),
            Action::Django => self.project.root.join("manage.py").is_file(),
            Action::Notebook => {
                path.is_some_and(|path| path.extension().is_some_and(|ext| ext == "ipynb"))
            }
            Action::Ty => self
                .project_file()
                .is_some_and(|doc| python_file(&doc.path)),
            action if let Some(style) = action.style() => self
                .project_file()
                .is_some_and(|doc| style.supports(&doc.path)),
            Action::Http => path.is_some_and(|path| {
                path.extension()
                    .is_some_and(|ext| ext == "http" || ext == "rest")
            }),
            _ => true,
        }
    }

    pub(super) fn developer_action(&mut self, action: Action) {
        let tools = &mut self.developer_tools;
        if tools.command_running()
            && matches!(
                action,
                Action::Inspect | Action::Packages | Action::Django | Action::Http
            )
        {
            self.dock = Some(Dock::Developer);
            tools.status = Some("Stop the active command before starting another.".into());
            return;
        }
        self.dock = Some(Dock::Developer);
        tools.pane = action;
        tools.status = None;
        match action {
            Action::Inspect => {
                if self.needs_launch_save() {
                    self.defer_launch(|workspace, _| workspace.developer_action(Action::Inspect));
                } else {
                    self.developer_tools.inspect(&self.project);
                }
            }
            Action::Packages => tools.packages(&self.project),
            Action::Django => self.developer_tools.runner.clear(),
            Action::Notebook => {
                if tools
                    .notebook
                    .as_ref()
                    .is_some_and(|notebook| notebook.matches(&self.editor))
                {
                    tools.notebook_open = true;
                    return;
                }
                if tools.dirty() || tools.notebook.as_ref().is_some_and(Notebook::running) {
                    tools.status = Some(
                        "Save notebook changes and wait for execution before switching notebooks."
                            .into(),
                    );
                    return;
                }
                match Notebook::open(&self.editor) {
                    Ok(notebook) => {
                        tools.notebook = Some(notebook);
                        tools.notebook_open = true;
                    }
                    Err(error) => tools.status = Some(error),
                }
            }
            action if let Some(style) = action.style() => {
                self.run_file_tools(vec![style], false);
            }
            Action::Ty => self.run_file_tools(Vec::new(), true),
            Action::Http => self.prepare_http_request(),
            _ => (),
        }
    }

    pub(super) fn start_prepared_http(&mut self, options: &str) -> bool {
        let tools = &mut self.developer_tools;
        if tools.pane != Action::Http || tools.command_running() {
            return false;
        }
        let config = job("HTTP request", "curl", &["--disable", "--config", "-"]);
        tools.report = tools
            .record(&self.project, config, Some(options))
            .map(Report::Http);
        tools.report.is_some()
    }

    pub(super) fn fail_prepared_http(&mut self, error: String) {
        if self.developer_tools.pane == Action::Http {
            self.developer_tools.status = Some(error);
        }
    }

    pub(super) fn developer_dock(&mut self, ui: &mut egui::Ui) {
        self.developer_tools
            .ui(ui, &self.project, &mut self.editor, &self.git);
    }

    pub(super) fn stage_notebook_for_refactoring(&mut self) -> Result<(), String> {
        let Some(notebook) = self
            .developer_tools
            .notebook
            .as_mut()
            .filter(|notebook| self.editor.active_path() == Some(notebook.path()))
        else {
            return Ok(());
        };
        if notebook.running() {
            return Err(
                "Wait for the current notebook cell to finish before converting or exporting."
                    .into(),
            );
        }
        notebook.save(&self.project.root, &mut self.editor, None)
    }

    pub(super) fn prepare_notebook_inspector(&mut self) {
        if self
            .editor
            .active_path()
            .is_some_and(|path| path.extension().is_some_and(|ext| ext == "ipynb"))
            && self
                .developer_tools
                .notebook
                .as_ref()
                .is_none_or(|notebook| {
                    !notebook.matches(&self.editor) && !notebook.running() && !notebook.dirty()
                })
            && let Ok(notebook) = notebook::Notebook::open(&self.editor)
        {
            self.developer_tools.notebook = Some(notebook);
        }
    }

    pub(super) fn notebook_inspector_ui(&mut self, ui: &mut egui::Ui, kind: NotebookInspector) {
        let Some(notebook) = self
            .developer_tools
            .notebook
            .as_mut()
            .filter(|note| self.editor.active_path() == Some(note.path()))
        else {
            ui.label("Open a notebook in this editor to use this tool window.");
            return;
        };
        notebook.inspect_ui(ui, kind);
    }

    pub(super) fn notebook_visible(&self) -> bool {
        self.developer_tools.notebook_open
            && self
                .developer_tools
                .notebook
                .as_ref()
                .is_some_and(|notebook| Some(notebook.path()) == self.editor.active_path())
    }

    pub(super) fn notebook_replaces_dock(&self) -> bool {
        self.dock == Some(Dock::Developer)
            && self.developer_tools.pane == Action::Notebook
            && self.developer_tools.notebook_open
            && self.developer_tools.status.is_none()
    }

    pub(super) fn notebook_editor(&mut self, ui: &mut egui::Ui, editing: bool) {
        self.editor.file_tabs(ui, &self.project.root);
        if !self.notebook_visible() {
            ui.ctx().request_repaint();
            return;
        }
        theme::toolbar_frame(ui.ctx()).show(ui, |ui| {
            ui.take_available_width();
            ui.horizontal(|ui| {
                ui.set_min_height(theme::CONTROL_HEIGHT);
                theme::tool_window_title(ui, "Notebook");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(quiet_button("Show Source")).clicked() {
                        if self.notebook_replaces_dock() {
                            self.hide_dock();
                        }
                        self.developer_tools.notebook_open = false;
                        self.editor.focus();
                    }
                });
            });
        });
        if self.notebook_visible() {
            egui::Frame::new()
                .inner_margin(egui::Margin::same(theme::PANEL_INSET))
                .show(ui, |ui| {
                    if let Some(notebook) = &mut self.developer_tools.notebook {
                        ui.add_enabled_ui(editing, |ui| {
                            notebook.ui(ui, &self.project, &mut self.editor)
                        });
                    }
                });
        }
    }

    pub(super) fn poll_developer_tools(&mut self, ctx: &egui::Context) {
        let tools = &mut self.developer_tools;
        tools.poll(&self.project, ctx);
        tools.profiles.poll(ctx);
        if let Some(error) = tools.formatter.poll(
            &self.project.root,
            self.project.python.selected(),
            &mut self.editor,
            ctx,
        ) {
            self.error = Some(error);
        }
    }

    pub(super) fn formatting_before_upload(&self) -> bool {
        self.developer_tools.formatter.saving()
    }

    pub(super) fn formatting_settings_ui(&mut self, ui: &mut egui::Ui) {
        self.developer_tools.settings.ui(ui, &self.project.root);
    }

    pub(super) fn discard_formatting_settings_draft(&mut self) {
        self.developer_tools.settings.discard_draft();
    }

    fn project_file(&self) -> Option<&crate::editor::Document> {
        self.editor
            .active_document()
            .filter(|doc| doc.path.starts_with(&self.project.root))
    }

    pub(super) fn has_configured_formatter(&self) -> bool {
        self.configured_styles().next().is_some()
    }

    fn configured_styles(&self) -> impl Iterator<Item = Style> + '_ {
        self.project_file().into_iter().flat_map(|doc| {
            self.developer_tools
                .settings
                .applied()
                .styles(&doc.path, false)
        })
    }

    pub(super) fn reformat_file(&mut self) {
        let styles: Vec<_> = self.configured_styles().collect();
        if styles.is_empty() {
            self.intelligence.run_action(
                super::CodeAction::Format,
                &mut self.editor,
                &self.project.root,
            );
        } else {
            self.run_file_tools(styles, false);
        }
    }

    fn run_file_tools(&mut self, mut styles: Vec<Style>, check: bool) {
        let Some(document) = self.project_file() else {
            return;
        };
        styles.retain(|style| style.supports(&document.path));
        if (check && !python_file(&document.path)) || (!check && styles.is_empty()) {
            return;
        }
        if check && self.editor.resource_is_dirty(&document.path) {
            self.error = Some("Save the Python file before checking it with ty.".into());
            return;
        }
        if self.developer_tools.formatter.queue(Request {
            path: document.path.clone(),
            revision: document.revision,
            styles,
            save: false,
            check,
        }) {
            self.developer_tools.pane = Action::FormatOutput;
            self.developer_tools.status = None;
            self.show_dock(Dock::Developer);
            self.editor.focus();
        } else {
            self.error = Some("The file tool queue is full. Retry after it completes.".into());
        }
    }

    pub(crate) fn save_with_tools(&mut self, ctx: &egui::Context, all: bool) -> io::Result<()> {
        self.apply_edit_menu_draft()?;
        let tools = &mut self.developer_tools;
        if let Some(notebook) = &mut tools.notebook
            && notebook.dirty()
            && (all || Some(notebook.path()) == self.editor.active_path())
        {
            notebook
                .save(&self.project.root, &mut self.editor, None)
                .map_err(io::Error::other)?;
        }
        let active = self.editor.active_path();
        let mut paths = self.editor.dirty_paths();
        paths.retain(|path| all || Some(path.as_path()) == active);
        self.editor.start_save(ctx, &paths, true)
    }

    pub(super) fn poll_saves(&mut self, ctx: &egui::Context) {
        if let Some((paths, error)) = self.editor.poll_autosave(ctx) {
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            self.tests.changed.saved(&paths);
            let tools = self.on_files_saved(paths);
            if let Some(error) = error {
                self.error = Some(format!(
                    "Save failed. {error} Review unsaved files or retry Save All."
                ));
            } else if let Err(error) = tools {
                self.error = Some(error.to_string());
            } else if !self.editor.has_dirty()
                && self
                    .error
                    .as_deref()
                    .is_some_and(|e| e.starts_with("Save failed."))
            {
                self.error = None;
            }
        }
    }

    pub(super) fn on_files_saved(&mut self, paths: Vec<PathBuf>) -> io::Result<()> {
        if !self.trust.enabled || paths.is_empty() {
            return Ok(());
        }
        let tools = &mut self.developer_tools;
        let settings = tools.settings.applied();
        let mut queued_all = true;
        for document in self.editor.documents().iter().filter(|doc| {
            doc.path.starts_with(&self.project.root)
                && paths.contains(&doc.path)
                && doc.revision == doc.saved_revision
        }) {
            let styles = settings.styles(&document.path, true);
            let check = settings.ty_on_save && python_file(&document.path);
            if !styles.is_empty() || check {
                queued_all &= tools.formatter.queue(Request {
                    path: document.path.clone(),
                    revision: document.revision,
                    save: !styles.is_empty(),
                    styles,
                    check,
                });
            }
        }
        self.feedback.schedule(&paths, &self.project.root);
        self.queue_deployment_uploads(paths);
        if !queued_all {
            return Err(io::Error::other(
                "Files were saved. The file tool queue was full, so some files were skipped.",
            ));
        }
        Ok(())
    }
}

fn job(name: &str, program: &str, args: &[&str]) -> RunConfig {
    RunConfig {
        name: name.into(),
        kind: RunKind::Run,
        program: program.into(),
        args: args.iter().map(|arg| (*arg).into()).collect(),
        cwd: PathBuf::from("."),
        env: BTreeMap::new(),
        env_files: Vec::new(),
        inherit_env: true,
    }
}

fn python_command(project: &Project) -> String {
    project
        .python
        .selected()
        .map(Path::to_owned)
        .or_else(|| crate::python::local_interpreter(&project.root))
        .map_or_else(
            || crate::python::automatic_program(&project.root),
            |path| path.to_string_lossy().into_owned(),
        )
}

fn node_tool(root: &Path, folder: &Path, program: &str) -> String {
    let executable = if cfg!(windows) {
        format!("{program}.cmd")
    } else {
        program.into()
    };
    folder
        .ancestors()
        .take_while(|path| path.starts_with(root))
        .map(|path| path.join("node_modules").join(".bin").join(&executable))
        .find(|path| path.is_file())
        .map_or_else(
            || program.into(),
            |path| path.to_string_lossy().into_owned(),
        )
}

fn source_input(text: &str) -> io::Result<File> {
    let mut file = tempfile::tempfile()?;
    file.write_all(text.as_bytes())?;
    file.rewind()?;
    Ok(file)
}

fn read_report(report: &tempfile::TempDir, limit: usize) -> Result<String, String> {
    let path = report.path().join("stdout");
    let metadata = fs::metadata(&path).map_err(|error| error.to_string())?;
    if metadata.len() > limit as u64 {
        return Err("The tool output exceeded Sill’s size limit.".into());
    }
    String::from_utf8(fs::read(path).map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())
}

fn short(text: &str) -> String {
    text.trim().chars().take(1000).collect()
}

#[cfg(all(test, unix))]
mod formatting_workflow_tests {
    use super::*;
    use std::{os::unix::fs::PermissionsExt, thread, time::Instant};

    fn executable(path: &Path, script: &str) -> io::Result<()> {
        fs::create_dir_all(path.parent().expect("tool directory"))?;
        fs::write(path, format!("#!/bin/sh\nset -eu\n{script}\n"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
    }

    fn javascript_project(root: &Path, prettier: &str) -> io::Result<Workspace> {
        fs::write(root.join("package.json"), "{}")?;
        fs::create_dir_all(root.join(".sill"))?;
        fs::write(
            root.join(".sill/web-tools.json"),
            r#"{"fix_on_save":true,"prettier_on_save":true,"reformat":["prettier","eslint"]}"#,
        )?;
        let bin = root.join("node_modules/.bin");
        executable(
            &bin.join("eslint"),
            r#"[ "$1" = "--fix-dry-run" ]
cat >/dev/null
printf '[{"output":"const fixed=2;\\n"}]'
exit 1"#,
        )?;
        executable(&bin.join("prettier"), prettier)?;
        let file = root.join("example.js");
        fs::write(&file, "const original=1;\n")?;
        let mut workspace = Workspace::new(Project::open(root)?);
        workspace.editor.open(&file)?;
        Ok(workspace)
    }

    fn poll_until(
        workspace: &mut Workspace,
        ctx: &egui::Context,
        ready: impl Fn(&Workspace) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while workspace.editor.autosaving() || !ready(workspace) {
            workspace.poll_saves(ctx);
            workspace.poll_developer_tools(ctx);
            assert!(Instant::now() < deadline, "file tool workflow timed out");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn reformat_code_and_save_use_the_configured_tools_in_order() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = javascript_project(
            project.path(),
            r#"[ "$1" = "--stdin-filepath" ]
sed 's/fixed=2;/fixed = 2;/'"#,
        )?;
        let ctx = egui::Context::default();
        poll_until(&mut workspace, &ctx, |workspace| {
            workspace.has_configured_formatter()
        });

        let action = WorkspaceAction::Code(super::super::CodeAction::Format);
        assert!(workspace.action_enabled(action));
        workspace.run_action(action, &ctx);
        poll_until(&mut workspace, &ctx, |workspace| {
            !workspace.developer_tools.formatter.running()
        });
        let file = workspace.editor.active_path().unwrap().to_path_buf();
        assert_eq!(fs::read_to_string(&file)?, "const original=1;\n");
        assert_eq!(
            workspace.editor.active_document().unwrap().text,
            "const fixed = 2;\n"
        );

        let frame = |editor: &mut Editor, events| {
            let _ = ctx.run(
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
                        editor.ui(ui, project.path(), &[], &[], Default::default());
                    });
                },
            );
        };
        frame(&mut workspace.editor, Vec::new());
        frame(
            &mut workspace.editor,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        assert_eq!(
            workspace.editor.active_document().unwrap().text,
            "const original=1;\n"
        );
        let revision = workspace.editor.active_document().unwrap().revision;
        workspace
            .editor
            .stage_formatted_text(&file, revision, "let saved=3;\n".into())?;
        workspace.run_action(WorkspaceAction::Save, &ctx);
        poll_until(&mut workspace, &ctx, |workspace| {
            !workspace.developer_tools.formatter.running()
        });
        assert_eq!(fs::read_to_string(file)?, "const fixed = 2;\n");
        assert!(!workspace.editor.has_dirty());
        Ok(())
    }

    #[test]
    fn formatter_does_not_replace_a_newer_editor_revision() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace =
            javascript_project(project.path(), "sleep 1\nsed 's/fixed=2;/fixed = 2;/'")?;
        let ctx = egui::Context::default();
        poll_until(&mut workspace, &ctx, |workspace| {
            workspace.has_configured_formatter()
        });

        workspace.run_action(
            WorkspaceAction::Code(super::super::CodeAction::Format),
            &ctx,
        );
        workspace.poll_developer_tools(&ctx);
        let document = workspace.editor.active_document().unwrap();
        let file = document.path.clone();
        let revision = document.revision;
        workspace
            .editor
            .stage_formatted_text(&file, revision, "let later = 3;\n".into())?;
        poll_until(&mut workspace, &ctx, |workspace| {
            !workspace.developer_tools.formatter.running()
        });
        assert_eq!(
            workspace.editor.active_document().unwrap().text,
            "let later = 3;\n"
        );
        assert_eq!(fs::read_to_string(file)?, "const original=1;\n");
        Ok(())
    }

    #[test]
    fn format_on_save_preserves_an_external_disk_change() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = javascript_project(project.path(), "sed 's/fixed=2;/fixed = 2;/'")?;
        let ctx = egui::Context::default();
        poll_until(&mut workspace, &ctx, |workspace| {
            workspace.has_configured_formatter()
        });
        let document = workspace.editor.active_document().unwrap();
        let file = document.path.clone();
        let revision = document.revision;
        workspace
            .editor
            .stage_formatted_text(&file, revision, "let saved=3;\n".into())?;
        workspace.run_action(WorkspaceAction::Save, &ctx);
        while workspace.editor.autosaving() {
            workspace.poll_saves(&ctx);
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(fs::read_to_string(&file)?, "let saved=3;\n");
        fs::write(&file, "let external = true;\n")?;
        poll_until(&mut workspace, &ctx, |workspace| {
            !workspace.developer_tools.formatter.running()
        });
        assert_eq!(fs::read_to_string(file)?, "let external = true;\n");
        assert!(workspace.editor.has_dirty());
        assert!(
            workspace
                .error
                .as_deref()
                .is_some_and(|error| error.contains("changed on disk"))
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires oxlint and oxfmt on PATH"]
    fn real_oxc_tools_fix_and_format_the_editor_buffer() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path();
        fs::create_dir(root.join(".sill"))?;
        fs::write(
            root.join(".sill/web-tools.json"),
            r#"{"oxlint_on_save":true,"oxfmt_on_save":true,"reformat":["oxfmt","oxlint"]}"#,
        )?;
        fs::write(
            root.join(".oxlintrc.json"),
            r#"{"rules":{"no-var":"warn","unicorn/prefer-node-protocol":"warn"}}"#,
        )?;
        fs::write(root.join(".oxfmtrc.json"), r#"{"singleQuote":true}"#)?;
        let file = root.join("example.js");
        let original = "export const disk = 1;\n";
        fs::write(&file, original)?;
        let mut workspace = Workspace::new(Project::open(root)?);
        workspace.editor.open(&file)?;
        let ctx = egui::Context::default();
        poll_until(&mut workspace, &ctx, Workspace::has_configured_formatter);

        let document = workspace.editor.active_document().unwrap();
        let file = document.path.clone();
        workspace.editor.stage_formatted_text(
            &file,
            document.revision,
            "import * as fs from \"fs\"; var name=\"🧪\"; export {fs,name};\n".into(),
        )?;
        workspace.run_action(
            WorkspaceAction::Code(super::super::CodeAction::Format),
            &ctx,
        );
        poll_until(&mut workspace, &ctx, |workspace| {
            !workspace.developer_tools.formatter.running()
        });
        assert!(workspace.error.is_none(), "{:?}", workspace.error);
        assert_eq!(fs::read_to_string(&file)?, original);
        assert_eq!(
            workspace.editor.active_document().unwrap().text,
            "import * as fs from 'node:fs';\nconst name = '🧪';\nexport { fs, name };\n"
        );

        let revision = workspace.editor.active_document().unwrap().revision;
        workspace.editor.stage_formatted_text(
            &file,
            revision,
            "var saved=2; export {saved};\n".into(),
        )?;
        workspace.run_action(WorkspaceAction::Save, &ctx);
        poll_until(&mut workspace, &ctx, |workspace| {
            !workspace.developer_tools.formatter.running()
        });
        assert!(workspace.error.is_none(), "{:?}", workspace.error);
        assert_eq!(
            fs::read_to_string(file)?,
            "const saved = 2;\nexport { saved };\n"
        );
        assert!(!workspace.editor.has_dirty());
        Ok(())
    }

    #[test]
    fn ty_checks_the_saved_python_file_without_editing_it() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path();
        executable(&root.join(".venv/bin/python"), "exit 0")?;
        executable(
            &root.join(".venv/bin/ty"),
            r#"[ "$1" = "check" ]
[ "$5" = "--python" ]
grep -q 'wrong' "$7"
printf '%s\n' 'example.py:1:1: error[incompatible-assignment] fixture diagnostic'
exit 1"#,
        )?;
        let file = root.join("example.py");
        fs::write(&file, "value: int = 'wrong'\n")?;
        let mut workspace = Workspace::new(Project::open(root)?);
        workspace.editor.open(&file)?;
        let action = WorkspaceAction::Developer(Action::Ty);
        let ctx = egui::Context::default();
        assert!(workspace.action_enabled(action));
        workspace.run_action(action, &ctx);
        poll_until(&mut workspace, &ctx, |workspace| {
            !workspace.developer_tools.formatter.running()
        });
        assert!(
            workspace
                .developer_tools
                .formatter
                .check_output
                .contains("fixture diagnostic")
        );
        assert!(
            workspace
                .error
                .as_deref()
                .is_some_and(|error| error.contains("ty found problems"))
        );
        assert_eq!(fs::read_to_string(file)?, "value: int = 'wrong'\n");
        assert!(!workspace.editor.has_dirty());
        Ok(())
    }
}
