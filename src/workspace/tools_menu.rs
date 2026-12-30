use super::{Dock, Workspace};
use crate::{
    lsp::{Position, Span},
    runner::{RunConfig, RunKind, Runner, TaskState},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

mod containers;
mod jupyter;
mod mir;
mod openapi;
mod python_dependencies;
pub(super) mod python_tools;
mod templates;
mod uv;

const MAX_IMPORT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Launcher,
    Desktop,
    ImportWord,
    ExportMarkdown,
    Pandoc,
    Schema,
    ExternalTools,
    Ssh,
    NewRequest,
    Collection,
    Endpoints,
    SarifReport,
    History,
    Curl,
    Postman,
    Variable(bool),
    Auth,
    Dependencies,
    CompareDependencies,
    Containers(containers::Action),
    Jupyter(jupyter::Action),
    Python(python_tools::Action),
    SaveTemplate,
    ManageTemplates,
    Figma,
    OpenApi,
    MirLlvm,
    PythonPackages,
    PythonDependencies,
    UvProject,
    UvImport,
    DjangoTask,
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
        ("Create Command Line Launcher…", Self::Launcher),
        ("Create Desktop Entry…", Self::Desktop),
        ("Import Word Document…", Self::ImportWord),
        ("Export Markdown File To…", Self::ExportMarkdown),
        ("Configure Pandoc…", Self::Pandoc),
        ("Convert XML Schema…", Self::Schema),
        ("Configure External Tools…", Self::ExternalTools),
        ("Start SSH Session…", Self::Ssh),
        ("Create HTTP Request…", Self::NewRequest),
        ("Open HTTP Requests Collection", Self::Collection),
        ("Browse HTTP Endpoints…", Self::Endpoints),
        ("Open SARIF Report…", Self::SarifReport),
        ("Show HTTP Requests History", Self::History),
        ("Convert cURL to HTTP Request", Self::Curl),
        ("Import Postman Collection…", Self::Postman),
        ("Add HTTP Variable to Public File…", Self::Variable(false)),
        ("Add HTTP Variable to Private File…", Self::Variable(true)),
        ("Add HTTP Auth Configuration…", Self::Auth),
        ("Show Project Dependency Diagram", Self::Dependencies),
        (
            "Compare Project Dependencies with Saved…",
            Self::CompareDependencies,
        ),
        (
            "New Dev Container Configuration…",
            Self::Containers(containers::Action::NewDevContainer),
        ),
        (
            "Manage Dev Container Backends",
            Self::Containers(containers::Action::ManageBackends),
        ),
        (
            "Show Dev Containers",
            Self::Containers(containers::Action::ShowDevContainers),
        ),
        (
            "New Docker Registry",
            Self::Containers(containers::Action::NewRegistry),
        ),
        (
            "Docker Connection",
            Self::Containers(containers::Action::DockerConnection),
        ),
        (
            "Connections From Contexts",
            Self::Containers(containers::Action::ConnectionsFromContexts),
        ),
        (
            "Add Jupyter Connection…",
            Self::Jupyter(jupyter::Action::AddConnection),
        ),
        (
            "Connect to Jupyter Server…",
            Self::Jupyter(jupyter::Action::Connect),
        ),
        (
            "Open CProfile Snapshot…",
            Self::Jupyter(jupyter::Action::OpenCProfile),
        ),
        (
            "Python Console",
            Self::Python(python_tools::Action::Console),
        ),
        (
            "Debug Console",
            Self::Python(python_tools::Action::DebugConsole),
        ),
        (
            "Execute Selection or Line in Python Console",
            Self::Python(python_tools::Action::ExecuteSelection),
        ),
        (
            "Run Python Doctests in Current File",
            Self::Python(python_tools::Action::Doctest),
        ),
        (
            "Create setup.py",
            Self::Python(python_tools::Action::CreateSetup),
        ),
        (
            "Run setup.py Task",
            Self::Python(python_tools::Action::RunSetup),
        ),
        (
            "Sphinx Quickstart",
            Self::Python(python_tools::Action::SphinxQuickstart),
        ),
        ("Save Project as Template…", Self::SaveTemplate),
        ("Manage Project Templates…", Self::ManageTemplates),
        ("Open Figma", Self::Figma),
        ("OpenAPI/Swagger Specification…", Self::OpenApi),
        ("Show MIR For LLVM Evaluation", Self::MirLlvm),
        ("Manage Python Packages…", Self::PythonPackages),
        ("Check Python Dependencies…", Self::PythonDependencies),
        ("uv Project and Dependencies…", Self::UvProject),
        ("Add Python Import Dependency with uv…", Self::UvImport),
        ("Run manage.py Task…", Self::DjangoTask),
    ];
}

#[derive(Default)]
pub(super) struct State {
    dialog: Option<Dialog>,
    pending: Option<Receiver<io::Result<Outcome>>>,
    http: Option<PreparedRequest>,
    history: VecDeque<(PathBuf, usize)>,
    pandoc: PathBuf,
    containers: containers::State,
    jupyter: jupyter::State,
    python_tools: python_tools::State,
    python_dependencies: Option<python_dependencies::Dialog>,
    uv: uv::State,
    templates: templates::State,
    openapi: openapi::State,
    mir: mir::State,
    figma: String,
}

struct PreparedRequest {
    path: PathBuf,
    line: usize,
    revision: u64,
    result: Receiver<Result<String, String>>,
}

enum Outcome {
    Message(String),
    Open(PathBuf),
    Collection(Vec<PathBuf>),
    Findings(Vec<Finding>),
    Dependencies(BTreeMap<String, String>),
    Comparison(Vec<String>),
}

enum Dialog {
    Input(Form),
    Requests(Vec<(PathBuf, usize)>),
    Dependencies(BTreeMap<String, String>, String),
    Comparison(Vec<String>),
    Findings(Vec<Finding>, String),
}

struct Finding {
    caption: String,
    path: Option<PathBuf>,
    line: usize,
}

struct Form {
    action: Action,
    first: String,
    second: String,
    third: String,
}

impl State {
    pub(super) fn note_http_request(&mut self, path: &Path, line: usize) {
        if self
            .history
            .front()
            .is_none_or(|(last, row)| last != path || *row != line)
        {
            self.history.push_front((path.to_owned(), line));
            self.history.truncate(64);
        }
    }
}

impl Workspace {
    pub(super) fn figma_design_link(&self) -> &str {
        &self.tools_menu.figma
    }

    pub(super) fn tools_menu_open(&self) -> bool {
        self.tools_menu.dialog.is_some()
            || self.tools_menu.containers.is_open()
            || self.jupyter_tools_open()
            || self.python_tools_open()
            || self.tools_menu.python_dependencies.is_some()
            || self.tools_menu.uv.is_open()
            || self.tools_menu.templates.is_open()
            || self.tools_menu.openapi.is_open()
            || self.tools_menu.mir.is_open()
    }

    pub(super) fn tools_menu_working(&self) -> bool {
        self.tools_menu.pending.is_some()
            || self.tools_menu.containers.working()
            || self.python_tools_working()
            || self.tools_menu.uv.working()
            || self.tools_menu.templates.working()
            || self.tools_menu.openapi.working()
    }

    pub(super) fn prepare_http_request(&mut self) {
        let Some(document) = self.editor.active_document() else {
            return;
        };
        let text = document.text.clone();
        let line = document.selection.end.line as usize;
        let root = self.project.root.clone();
        let (sender, receiver) = mpsc::channel();
        let result = std::thread::Builder::new()
            .name("sill-prepare-http".into())
            .spawn(move || {
                let options = read_http_environment(&root)
                    .map_err(|error| error.to_string())
                    .and_then(|env| super::dev_tools::curl_config(&text, line, &env));
                let _ = sender.send(options);
            });
        if let Err(error) = result {
            self.fail_prepared_http(format!("Couldn’t prepare HTTP request. {error}"));
        } else {
            self.tools_menu.http = Some(PreparedRequest {
                revision: document.revision,
                path: document.path.clone(),
                line,
                result: receiver,
            });
        }
    }

    fn poll_prepared_http(&mut self, ctx: &egui::Context) {
        let Some(request) = &self.tools_menu.http else {
            return;
        };
        let result = match request.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err("The HTTP preparation task stopped.".to_owned()),
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(40));
                return;
            }
        };
        let request = self.tools_menu.http.take().expect("pending request");
        if !self
            .editor
            .active_document()
            .is_some_and(|doc| doc.path == request.path && doc.revision == request.revision)
        {
            self.fail_prepared_http("The HTTP source changed. Run the request again.".into());
            return;
        }
        match result {
            Ok(options) => {
                if self.start_prepared_http(&options) {
                    self.tools_menu
                        .note_http_request(&request.path, request.line);
                }
            }
            Err(error) => self.fail_prepared_http(error),
        }
    }

    pub(super) fn tools_menu_enabled(&self, action: Action) -> bool {
        if self.tools_menu_working() {
            return false;
        }
        let path = self.editor.active_path();
        match action {
            Action::UvImport => self.python_import_at_caret().is_some(),
            Action::Desktop => cfg!(target_os = "linux"),
            Action::Jupyter(action) => self.jupyter_tools_enabled(action),
            Action::PythonPackages => self.developer_enabled(super::dev_tools::Action::Packages),
            Action::DjangoTask => self.developer_enabled(super::dev_tools::Action::Django),
            Action::Python(action) => self.python_tools_enabled(action),
            Action::MirLlvm => {
                path.is_some_and(|path| path.extension().is_some_and(|ext| ext == "rs"))
                    && self.language_tools.cargo_workspace().is_some()
            }
            Action::ExportMarkdown => path.is_some_and(|path| {
                path.extension()
                    .is_some_and(|ext| ext == "md" || ext == "markdown")
            }),
            Action::History => !self.tools_menu.history.is_empty(),
            Action::Auth => path.is_some_and(is_http),
            _ => true,
        }
    }

    pub(super) fn run_tools_menu(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Containers(action) => {
                self.tools_menu.containers.open(action, &self.project.root)
            }
            Action::Jupyter(action) => self.run_jupyter_tools(action, ctx),
            Action::Python(action) => self.run_python_tools(action, ctx),
            Action::PythonDependencies => self.open_python_dependencies(),
            Action::UvProject => self
                .tools_menu
                .uv
                .open(&self.project.root, self.editor.active_path()),
            Action::UvImport => {
                if let Some(name) = self.python_import_at_caret().map(str::to_owned) {
                    self.tools_menu
                        .uv
                        .open(&self.project.root, self.editor.active_path());
                    self.tools_menu.uv.prefill_requirement(name);
                }
            }
            Action::PythonPackages => self.developer_action(super::dev_tools::Action::Packages),
            Action::DjangoTask => self.developer_action(super::dev_tools::Action::Django),
            Action::SaveTemplate => self.tools_menu.templates.open_save(&self.project.root),
            Action::ManageTemplates => self.tools_menu.templates.open_manage(ctx),
            Action::Figma => {
                let first = self
                    .editor
                    .selected_text()
                    .map(str::trim)
                    .filter(|selected| !selected.is_empty())
                    .and_then(|selected| figma_url(selected).ok())
                    .map_or_else(|| self.tools_menu.figma.clone(), |url| url.to_string());
                self.tools_menu.dialog = Some(Dialog::Input(Form {
                    action,
                    first,
                    second: String::new(),
                    third: String::new(),
                }));
            }
            Action::OpenApi => {
                self.tools_menu
                    .openapi
                    .open(&self.project.root, self.editor.active_document(), ctx)
            }
            Action::MirLlvm => {
                if let (Some(path), Some(cargo)) = (
                    self.editor.active_path(),
                    self.language_tools.cargo_workspace(),
                ) {
                    self.tools_menu.mir.open(cargo, path);
                }
            }
            Action::ExternalTools => self.open_task_configurations(),
            Action::Collection => {
                self.start_tool_file_job(ctx, |root| request_files(root).map(Outcome::Collection))
            }
            Action::Endpoints => {
                self.start_tool_file_job(ctx, |root| find_endpoints(root).map(Outcome::Findings))
            }
            Action::History => {
                self.tools_menu.dialog = Some(Dialog::Requests(
                    self.tools_menu.history.iter().cloned().collect(),
                ))
            }
            Action::Dependencies => self.start_tool_file_job(ctx, |root| {
                dependency_snapshot(root).map(Outcome::Dependencies)
            }),
            _ => {
                let first = match action {
                    Action::Pandoc => self.tools_menu.pandoc.display().to_string(),
                    Action::NewRequest | Action::Curl | Action::Postman => "requests.http".into(),
                    _ => String::new(),
                };
                self.tools_menu.dialog = Some(Dialog::Input(Form {
                    action,
                    first,
                    second: String::new(),
                    third: String::new(),
                }));
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn tools_menu_ui(&mut self, ctx: &egui::Context) {
        self.poll_prepared_http(ctx);
        let mut closed = false;
        if self.tools_menu.containers.is_open() {
            self.tools_menu.containers.ui(ctx);
            closed |= !self.tools_menu.containers.is_open();
        }
        match self.tools_menu.containers.take_event() {
            Some(containers::Event::OpenFile(path)) => self.open_tool_file(&path),
            Some(containers::Event::Terminal(config)) => {
                let result = self
                    .terminal
                    .new_program_tab(&self.project.root, &config, ctx);
                if self
                    .record_error("Couldn’t open the Services terminal", result)
                    .is_some()
                {
                    self.show_dock(Dock::Terminal);
                }
            }
            None => (),
        }
        self.jupyter_tools_ui(ctx);
        self.python_tools_ui(ctx);
        self.python_dependencies_ui(ctx);
        self.uv_ui(ctx);
        if self.tools_menu.templates.is_open() {
            self.tools_menu.templates.ui(
                ctx,
                &self.project.root,
                self.editor.has_dirty() || self.developer_tools.dirty(),
            );
            closed |= !self.tools_menu.templates.is_open();
        }
        if self.tools_menu.openapi.is_open() {
            self.tools_menu.openapi.ui(ctx);
            closed |= !self.tools_menu.openapi.is_open();
        }
        if let Some(path) = self.tools_menu.openapi.take_created() {
            self.open_tool_file(&path);
        }
        if self.tools_menu.mir.is_open() {
            let dirty = self.editor.documents().iter().any(|doc| {
                self.editor.resource_is_dirty(&doc.path)
                    && (doc.path.extension().is_some_and(|ext| ext == "rs")
                        || doc
                            .path
                            .file_name()
                            .is_some_and(|name| name == "Cargo.toml" || name == "Cargo.lock"))
            });
            self.tools_menu.mir.ui(ctx, &self.project.root, dirty);
            closed |= !self.tools_menu.mir.is_open();
        }
        if closed {
            self.editor.focus();
        }
        if let Some(receiver) = &self.tools_menu.pending {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err(io::Error::other("The tool stopped unexpectedly.")))
                }
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.tools_menu.pending = None;
                match self.record_error("Couldn’t complete tool action", result) {
                    Some(Outcome::Open(path)) => {
                        let result = self.editor.open(&path);
                        self.record_error("Couldn’t open tool output", result);
                    }
                    Some(Outcome::Message(message)) => self.error = Some(message),
                    Some(Outcome::Collection(paths)) => {
                        self.tools_menu.dialog = Some(Dialog::Requests(
                            paths.into_iter().map(|path| (path, 0)).collect(),
                        ))
                    }
                    Some(Outcome::Dependencies(graph)) => {
                        self.tools_menu.dialog = Some(Dialog::Dependencies(graph, String::new()))
                    }
                    Some(Outcome::Comparison(changes)) => {
                        self.tools_menu.dialog = Some(Dialog::Comparison(changes))
                    }
                    Some(Outcome::Findings(findings)) => {
                        self.tools_menu.dialog = Some(Dialog::Findings(findings, String::new()))
                    }
                    None => (),
                }
            }
        }
        let Some(mut page) = self.tools_menu.dialog.take() else {
            return;
        };
        let mut close = false;
        let mut submit = false;
        let response =
            dialog::show(
                ctx,
                egui::Id::new("workspace-tools-action"),
                660.0,
                |ui| match &mut page {
                    Dialog::Input(form) => {
                        let (title, first, second, third) = form.labels();
                        close |= dialog::header(ui, title);
                        if !first.is_empty() {
                            ui.add(
                                theme::text_field(&mut form.first)
                                    .hint_text(first)
                                    .char_limit(4096)
                                    .desired_width(f32::INFINITY),
                            );
                        }
                        if !second.is_empty() {
                            if matches!(form.action, Action::Curl) {
                                ui.add(
                                    egui::TextEdit::multiline(&mut form.second)
                                        .hint_text(second)
                                        .desired_rows(5)
                                        .desired_width(f32::INFINITY)
                                        .char_limit(65536),
                                );
                            } else {
                                let field = theme::text_field(&mut form.second)
                                    .hint_text(second)
                                    .char_limit(4096)
                                    .desired_width(f32::INFINITY);
                                ui.add(
                                    field.password(matches!(form.action, Action::Variable(true))),
                                );
                            }
                        }
                        if !third.is_empty() {
                            ui.add(
                                theme::text_field(&mut form.third)
                                    .hint_text(third)
                                    .char_limit(80)
                                    .desired_width(f32::INFINITY),
                            );
                        }
                        submit = theme::primary_action(
                            ui,
                            !form.first.trim().is_empty()
                                || matches!(form.action, Action::Pandoc | Action::Figma),
                            if matches!(form.action, Action::Figma) {
                                "Open in Browser"
                            } else {
                                "Apply"
                            },
                        )
                        .clicked();
                    }
                    Dialog::Requests(paths) => {
                        close |= dialog::header(ui, "HTTP Requests");
                        if paths.is_empty() {
                            ui.weak("No HTTP requests in this project.");
                        }
                        egui::ScrollArea::vertical()
                            .max_height(280.0)
                            .show(ui, |ui| {
                                for (path, line) in paths {
                                    let relative =
                                        path.strip_prefix(&self.project.root).unwrap_or(path);
                                    if ui
                                        .button(format!("{}:{}", relative.display(), *line + 1))
                                        .clicked()
                                    {
                                        let point = Position {
                                            line: *line as u32,
                                            character: 0,
                                        };
                                        self.open_search_result(
                                            path,
                                            Some(Span {
                                                start: point,
                                                end: point,
                                            }),
                                        );
                                        close = true;
                                    }
                                }
                            });
                    }
                    Dialog::Dependencies(graph, path) => {
                        close |= dialog::header(ui, "Project Dependencies");
                        ui.strong(&self.project.name);
                        if graph.is_empty() {
                            ui.weak("No dependencies found in the project manifests.");
                        }
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                for (name, version) in graph {
                                    ui.horizontal(|ui| {
                                        ui.label("├─");
                                        ui.strong(name.as_str());
                                        ui.label(version.as_str());
                                    });
                                }
                            });
                        ui.horizontal(|ui| {
                            ui.add(theme::text_field(path).hint_text("New JSON snapshot path"));
                            submit =
                                theme::primary_action(ui, !path.trim().is_empty(), "Save Snapshot")
                                    .clicked();
                        });
                    }
                    Dialog::Findings(findings, filter) => {
                        close |= dialog::header(ui, "Results");
                        ui.add(
                            theme::text_field(filter)
                                .hint_text("Filter results")
                                .char_limit(120),
                        );
                        let query = filter.to_lowercase();
                        let mut matches = 0;
                        egui::ScrollArea::vertical()
                            .max_height(280.0)
                            .show(ui, |ui| {
                                for finding in findings {
                                    if !query.is_empty()
                                        && !finding.caption.to_lowercase().contains(&query)
                                    {
                                        continue;
                                    }
                                    matches += 1;
                                    if let Some(path) = &finding.path {
                                        let label = format!(
                                            "{} · {}:{}",
                                            finding.caption,
                                            path.strip_prefix(&self.project.root)
                                                .unwrap_or(path)
                                                .display(),
                                            finding.line + 1
                                        );
                                        if ui.add(egui::Button::new(label).wrap()).clicked() {
                                            let point = Position {
                                                line: finding.line as u32,
                                                character: 0,
                                            };
                                            self.open_search_result(
                                                path,
                                                Some(Span {
                                                    start: point,
                                                    end: point,
                                                }),
                                            );
                                            close = true;
                                        }
                                    } else {
                                        ui.label(&finding.caption);
                                    }
                                }
                            });
                        if matches == 0 {
                            ui.label("No matching results.");
                        }
                    }
                    Dialog::Comparison(changes) => {
                        close |= dialog::header(ui, "Dependency Changes");
                        if changes.is_empty() {
                            ui.label("No dependency changes.");
                        }
                        egui::ScrollArea::vertical()
                            .max_height(300.0)
                            .show(ui, |ui| {
                                for change in changes {
                                    ui.label(change.as_str());
                                }
                            });
                    }
                },
            );
        if submit {
            match page {
                Dialog::Input(form) => self.submit_tool_form(form, ctx),
                Dialog::Dependencies(graph, path) => {
                    self.start_tool_file_job(ctx, move |root| {
                        let path = user_path(root, &path);
                        write_new(
                            &path,
                            &serde_json::to_vec_pretty(&graph).map_err(io::Error::other)?,
                        )?;
                        Ok(Outcome::Message(format!("Saved {}", path.display())))
                    });
                }
                _ => (),
            }
        } else if !(close || response.should_close()) {
            self.tools_menu.dialog = Some(page);
        } else {
            self.editor.focus();
        }
    }

    fn open_tool_file(&mut self, path: &Path) {
        let result = self.editor.open(path);
        if self
            .record_error("Couldn’t open tool output", result)
            .is_some()
        {
            self.tree.refresh();
            self.tree.reveal(&self.project.root, path);
        }
    }

    fn submit_tool_form(&mut self, form: Form, ctx: &egui::Context) {
        match form.action {
            Action::Pandoc => self.tools_menu.pandoc = PathBuf::from(form.first.trim()),
            Action::Figma => match figma_url(form.first.trim()) {
                Ok(url) => {
                    self.tools_menu.figma = url.to_string();
                    ctx.open_url(egui::OpenUrl::new_tab(url.to_string()));
                    self.editor.focus();
                }
                Err(error) => {
                    self.error = Some(error.to_string());
                    self.tools_menu.dialog = Some(Dialog::Input(form));
                }
            },
            Action::Ssh => {
                let host = form.first.trim();
                if host.starts_with('-')
                    || !host
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"@._-:[]".contains(&c))
                {
                    self.error = Some("Enter an SSH host or user@host.".into());
                    return;
                }
                let port = if form.second.trim().is_empty() {
                    Some(22)
                } else {
                    form.second
                        .trim()
                        .parse::<u16>()
                        .ok()
                        .filter(|port| *port > 0)
                };
                if let Some(port) = port {
                    let result = self.terminal.new_tab(
                        self.project.root.clone(),
                        Some(format!("ssh -p {port} -- '{host}'")),
                        ctx,
                    );
                    if self
                        .record_error("Couldn’t open SSH session", result)
                        .is_some()
                    {
                        self.show_dock(Dock::Terminal);
                    }
                } else {
                    self.error = Some("Enter a valid SSH port.".into());
                }
            }
            Action::Auth => {
                let variable = form.first.trim();
                if !valid_variable(variable) {
                    self.error = Some(
                        "Enter an HTTP variable name containing letters, digits, or underscores."
                            .into(),
                    );
                    return;
                }
                if let Some(doc) = self
                    .editor
                    .active_document()
                    .filter(|doc| is_http(&doc.path))
                {
                    let line = doc.selection.end.line as usize;
                    let method_line = http_method_line(&doc.text, line);
                    if let Some(method_line) = method_line {
                        let offset = doc
                            .text
                            .split_inclusive('\n')
                            .take(method_line)
                            .map(str::len)
                            .sum();
                        let insertion = Position::at(&doc.text, offset);
                        let leading = if offset == doc.text.len() && !doc.text.ends_with('\n') {
                            "\n"
                        } else {
                            ""
                        };
                        let edit = crate::lsp::TextEdit {
                            range: Span {
                                start: insertion,
                                end: insertion,
                            },
                            new_text: format!(
                                "{leading}Authorization: Bearer {{{{{variable}}}}}\n"
                            ),
                        };
                        let path = doc.path.clone();
                        let result = self
                            .editor
                            .apply_edits(&self.project.root, BTreeMap::from([(path, vec![edit])]));
                        self.record_error("Couldn’t add Authorization header", result);
                    }
                }
            }
            _ => {
                if matches!(form.action, Action::Variable(false))
                    && self
                        .editor
                        .resource_is_dirty(&self.project.root.join("http-client.env.json"))
                {
                    self.error = Some(
                        "Save changes in http-client.env.json before changing its variables."
                            .into(),
                    );
                    return;
                }
                let active = self
                    .editor
                    .active_document()
                    .map(|doc| (doc.path.clone(), doc.text.clone()));
                let pandoc = self.tools_menu.pandoc.clone();
                self.start_tool_file_job(ctx, move |root| file_tool(root, form, active, pandoc));
            }
        }
    }

    fn start_tool_file_job(
        &mut self,
        ctx: &egui::Context,
        job: impl FnOnce(&Path) -> io::Result<Outcome> + Send + 'static,
    ) {
        let root = self.project.root.clone();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let (sender, receiver) = mpsc::channel();
        let result = std::thread::Builder::new()
            .name("sill-menu-tool".into())
            .spawn(move || {
                let _ = sender.send(job(&root));
                ctx.request_repaint_of(viewport);
            });
        if self
            .record_error("Couldn’t start tool action", result)
            .is_some()
        {
            self.tools_menu.pending = Some(receiver);
        }
    }
}

impl Form {
    fn labels(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self.action {
            Action::Launcher => (
                "Create Command Line Launcher",
                "New executable path",
                "",
                "",
            ),
            Action::Desktop => ("Create Desktop Entry", "New .desktop file", "", ""),
            Action::ImportWord => (
                "Import Word Document",
                "Source .docx file",
                "New Markdown output path",
                "",
            ),
            Action::ExportMarkdown => (
                "Export Markdown File",
                "New output path",
                "",
                "Pandoc format, e.g. html or docx",
            ),
            Action::Pandoc => (
                "Configure Pandoc",
                "Pandoc executable (blank uses PATH)",
                "",
                "",
            ),
            Action::Schema => (
                "Convert XML Schema",
                "Source schema",
                "New output schema (.rng, .rnc, .xsd or .dtd)",
                "",
            ),
            Action::Ssh => ("SSH Session", "user@host", "Port (defaults to 22)", ""),
            Action::Figma => ("Open Figma", "Figma design URL (optional)", "", ""),
            Action::NewRequest => (
                "Create HTTP Request",
                "New .http file",
                "URL",
                "Method (defaults to GET)",
            ),
            Action::Curl => (
                "Convert cURL Command",
                "New .http file",
                "Paste a cURL command",
                "",
            ),
            Action::Postman => (
                "Import Postman Collection",
                "New .http file",
                "Postman collection JSON path",
                "",
            ),
            Action::Variable(false) => ("Add Public HTTP Variable", "Variable name", "Value", ""),
            Action::Variable(true) => ("Add Private HTTP Variable", "Variable name", "Value", ""),
            Action::Auth => (
                "Add Bearer Authentication",
                "HTTP variable containing a token",
                "",
                "",
            ),
            Action::SarifReport => (
                "Open SARIF Report",
                "SARIF report (.json or .sarif)",
                "",
                "",
            ),
            Action::CompareDependencies => (
                "Compare Dependencies",
                "Saved dependency snapshot (JSON)",
                "",
                "",
            ),
            _ => ("Tool", "", "", ""),
        }
    }
}

fn file_tool(
    root: &Path,
    form: Form,
    active: Option<(PathBuf, String)>,
    pandoc: PathBuf,
) -> io::Result<Outcome> {
    let path = user_path(root, form.first.trim());
    match form.action {
        Action::Launcher | Action::Desktop => {
            let executable = std::env::current_exe()?.to_string_lossy().into_owned();
            let shell = matches!(form.action, Action::Launcher);
            if executable.contains(['\n', '\r', '\0']) {
                return Err(io::Error::other(
                    "The executable path contains an unsupported character.",
                ));
            }
            if shell {
                let script = format!(
                    "#!/bin/sh\nexec '{}' \"$@\"\n",
                    executable.replace('\'', "'\"'\"'")
                );
                write_new_with_permissions(&path, script.as_bytes(), true)?;
            } else {
                let executable = executable
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('`', "\\`")
                    .replace('$', "\\$")
                    .replace('%', "%%");
                let entry = format!(
                    "[Desktop Entry]\nType=Application\nName=Sill\nExec=\"{executable}\" %F\nTerminal=false\nCategories=Development;TextEditor;\n"
                );
                write_new(&path, entry.as_bytes())?;
            }
            Ok(Outcome::Message(format!("Created {}", path.display())))
        }
        Action::ImportWord => {
            let destination = user_path(root, &form.second);
            let mut command = tool(
                root,
                if pandoc.as_os_str().is_empty() {
                    Path::new("pandoc")
                } else {
                    &pandoc
                },
            );
            command.args(["-f", "docx", "-t", "gfm"]).arg(&path);
            run_conversion(command, &destination, true)?;
            Ok(Outcome::Open(destination))
        }
        Action::ExportMarkdown => {
            let (_, text) =
                active.ok_or_else(|| io::Error::other("Open a Markdown file first."))?;
            let mut input = tempfile::Builder::new().suffix(".md").tempfile()?;
            input.write_all(text.as_bytes())?;
            let mut command = tool(
                root,
                if pandoc.as_os_str().is_empty() {
                    Path::new("pandoc")
                } else {
                    &pandoc
                },
            );
            command.args(["-f", "gfm"]).arg(input.path());
            if !form.third.trim().is_empty() {
                command.arg(format!("--to={}", form.third.trim()));
            }
            run_conversion(command, &path, true)?;
            Ok(Outcome::Message(format!("Exported {}", path.display())))
        }
        Action::Schema => {
            let destination = user_path(root, &form.second);
            let mut command = tool(root, Path::new("trang"));
            command.arg(path);
            run_conversion(command, &destination, false)?;
            Ok(Outcome::Open(destination))
        }
        Action::NewRequest => {
            let method = if form.third.trim().is_empty() {
                "GET"
            } else {
                form.third.trim()
            };
            let request = request_line(method, form.second.trim())?;
            write_new(&path, format!("{request}\n").as_bytes())?;
            Ok(Outcome::Open(path))
        }
        Action::Curl => {
            let request = curl_to_http(form.second.trim())?;
            write_new(&path, request.as_bytes())?;
            Ok(Outcome::Open(path))
        }
        Action::Postman => {
            let source = read_text(&user_path(root, &form.second))?;
            let collection = serde_json::from_str(&source).map_err(io::Error::other)?;
            let request = postman_to_http(&collection)?;
            write_new(&path, request.as_bytes())?;
            Ok(Outcome::Open(path))
        }
        Action::Variable(private) => {
            let name = form.first.trim();
            if !valid_variable(name) {
                return Err(io::Error::other(
                    "Use a variable name with letters, digits, or underscores.",
                ));
            }
            let path = environment_path(root, private)?;
            update_environment(&path, name, &form.second, private)?;
            Ok(Outcome::Message(format!("Saved HTTP variable {name}.")))
        }
        Action::SarifReport => read_sarif(root, &path).map(Outcome::Findings),
        Action::CompareDependencies => {
            let saved = serde_json::from_str::<BTreeMap<String, String>>(&read_text(&path)?)
                .map_err(io::Error::other)?;
            let current = dependency_snapshot(root)?;
            let mut changes = Vec::new();
            for (name, version) in &current {
                match saved.get(name) {
                    Some(previous) if previous != version => {
                        changes.push(format!("~ {name}  {previous} → {version}"))
                    }
                    None => changes.push(format!("+ {name}  {version}")),
                    _ => (),
                }
            }
            for (name, version) in &saved {
                if !current.contains_key(name) {
                    changes.push(format!("− {name}  {version}"));
                }
            }
            Ok(Outcome::Comparison(changes))
        }
        _ => Err(io::Error::other("The requested action is unavailable.")),
    }
}

fn figma_url(input: &str) -> io::Result<url::Url> {
    let candidate = if input.is_empty() {
        "https://www.figma.com/files"
    } else {
        input
    };
    let url = url::Url::parse(candidate).map_err(io::Error::other)?;
    if url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|host| host == "figma.com" || host.ends_with(".figma.com"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err(io::Error::other("Enter an HTTPS figma.com design URL."));
    }
    Ok(url)
}

fn is_http(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| matches!(extension.to_str(), Some("http" | "rest")))
}

fn http_method_line(source: &str, position: usize) -> Option<usize> {
    let start = source
        .lines()
        .take(position + 1)
        .enumerate()
        .filter(|(_, row)| row.starts_with("###"))
        .map(|(index, _)| index + 1)
        .last()
        .unwrap_or(0);
    source
        .lines()
        .enumerate()
        .skip(start)
        .take_while(|(_, row)| !row.starts_with("###"))
        .find(|(_, row)| {
            let mut words = row.split_whitespace();
            words
                .next()
                .is_some_and(|method| method.bytes().all(|c| c.is_ascii_uppercase()))
                && words.next().is_some()
        })
        .map(|(line, _)| line + 1)
}

fn user_path(root: &Path, path: &str) -> PathBuf {
    root.join(crate::app::expand_path(path.trim()))
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_new_with_permissions(path, bytes, false)
}

fn write_new_with_permissions(path: &Path, bytes: &[u8], executable: bool) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Choose a destination file."))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    temporary
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    Ok(())
}

fn read_text(path: &Path) -> io::Result<String> {
    if !path.metadata()?.is_file() {
        return Err(io::Error::other("Choose a regular file."));
    }
    let mut value = String::new();
    File::open(path)?
        .take(MAX_IMPORT_BYTES as u64 + 1)
        .read_to_string(&mut value)?;
    if value.len() > MAX_IMPORT_BYTES {
        return Err(io::Error::other("The input exceeds 2 MiB."));
    }
    Ok(value)
}

fn request_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    files_for_http_tools(root, is_http)
}

fn files_for_http_tools(root: &Path, accepts: impl Fn(&Path) -> bool) -> io::Result<Vec<PathBuf>> {
    let mut folders = VecDeque::from([root.to_owned()]);
    let mut requests = Vec::new();
    let mut examined = 0;
    for _ in 0..256 {
        let Some(folder) = folders.pop_front() else {
            break;
        };
        for entry in fs::read_dir(folder)?.flatten() {
            examined += 1;
            if examined > 20_000 || requests.len() >= 512 {
                break;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_file() && accepts(&path) {
                requests.push(path);
            } else if kind.is_dir()
                && entry.file_name().to_str().is_some_and(|name| {
                    !name.starts_with('.')
                        && !matches!(name, "target" | "node_modules" | "vendor" | "dist")
                })
            {
                folders.push_back(path);
            }
        }
        if examined > 20_000 || requests.len() >= 512 {
            break;
        }
    }
    requests.sort_unstable();
    Ok(requests)
}

fn find_endpoints(root: &Path) -> io::Result<Vec<Finding>> {
    let mut found = Vec::new();
    let mut total = 0;
    for path in request_files(root)? {
        let Ok(source) = read_text(&path) else {
            continue;
        };
        total += source.len();
        if total > 12 * MAX_IMPORT_BYTES {
            break;
        }
        let mut start = true;
        for (line, row) in source.lines().enumerate() {
            if row.starts_with("###") {
                start = true;
                continue;
            }
            if !start
                || row.trim().is_empty()
                || row.trim_start().starts_with(['#', '@'])
                || row.starts_with("//")
            {
                continue;
            }
            start = false;
            let mut fields = row.split_whitespace();
            if let Some((method, url)) = fields.next().zip(fields.next())
                && let Ok(caption) = request_line(method, url)
            {
                found.push(Finding {
                    caption,
                    path: Some(path.clone()),
                    line,
                });
                if found.len() == 1024 {
                    return Ok(found);
                }
            }
        }
    }
    let mut total = 0;
    for path in files_for_http_tools(root, |path| path.extension().is_some_and(|ext| ext == "py"))?
    {
        let Ok(source) = read_text(&path) else {
            continue;
        };
        total += source.len();
        if total > 12 * MAX_IMPORT_BYTES {
            break;
        }
        for (line, caption) in crate::python::web::routes(&source) {
            found.push(Finding {
                caption,
                path: Some(path.clone()),
                line,
            });
            if found.len() == 1024 {
                return Ok(found);
            }
        }
    }
    Ok(found)
}

fn read_sarif(root: &Path, path: &Path) -> io::Result<Vec<Finding>> {
    let report: serde_json::Value =
        serde_json::from_str(&read_text(path)?).map_err(io::Error::other)?;
    let root_url = url::Url::from_directory_path(root)
        .map_err(|()| io::Error::other("The project path cannot be represented as a file URL."))?;
    let runs = report["runs"]
        .as_array()
        .ok_or_else(|| io::Error::other("Choose a SARIF report with a runs list."))?;
    let mut findings = Vec::new();
    for result in runs
        .iter()
        .filter_map(|run| run["results"].as_array())
        .flatten()
        .take(4096)
    {
        let location = &result["locations"][0]["physicalLocation"];
        let path = location["artifactLocation"]["uri"]
            .as_str()
            .and_then(|uri| root_url.join(uri).ok())
            .and_then(|url| url.to_file_path().ok())
            .and_then(|path| path.canonicalize().ok())
            .filter(|path| path.starts_with(root) && path.is_file());
        let line = location["region"]["startLine"]
            .as_u64()
            .unwrap_or(1)
            .clamp(1, u64::from(u32::MAX)) as usize
            - 1;
        let message = result["message"]["text"]
            .as_str()
            .unwrap_or("Inspection finding");
        let caption = message
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(500)
            .collect();
        findings.push(Finding {
            caption,
            path,
            line,
        });
    }
    Ok(findings)
}

fn tool(root: &Path, program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    #[cfg(target_os = "macos")]
    crate::runner::add_macos_tool_paths(&mut command);
    command
}

fn run_conversion(mut command: Command, destination: &Path, pandoc: bool) -> io::Result<()> {
    let extension = destination
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| {
            !extension.is_empty()
                && extension.len() < 12
                && extension.bytes().all(|c| c.is_ascii_alphanumeric())
        })
        .ok_or_else(|| io::Error::other("Choose an output path with a file extension."))?;
    let path = destination
        .parent()
        .ok_or_else(|| io::Error::other("Choose an output folder."))?;
    let output = tempfile::Builder::new()
        .suffix(&format!(".{extension}"))
        .tempfile_in(path)?;
    if pandoc {
        command.arg("--output");
    }
    let mut diagnostics = tempfile::tempfile()?;
    command
        .arg(output.path())
        .stderr(Stdio::from(diagnostics.try_clone()?));
    let mut child = command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(90);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("Conversion timed out."));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if !status.success() {
        use std::io::Seek;
        diagnostics.rewind()?;
        let mut message = Vec::new();
        diagnostics.take(8192).read_to_end(&mut message)?;
        return Err(io::Error::other(
            String::from_utf8_lossy(&message).into_owned(),
        ));
    }
    output
        .persist_noclobber(destination)
        .map_err(|error| error.error)?;
    Ok(())
}

fn dependency_snapshot(root: &Path) -> io::Result<BTreeMap<String, String>> {
    let mut entries = BTreeMap::new();
    for file in ["Cargo.toml", "package.json", "pyproject.toml"] {
        let path = root.join(file);
        if !path.is_file() {
            continue;
        }
        let contents = read_text(&path)?;
        if file == "package.json" {
            let data: serde_json::Value =
                serde_json::from_str(&contents).map_err(io::Error::other)?;
            for table in [
                "dependencies",
                "devDependencies",
                "peerDependencies",
                "optionalDependencies",
            ] {
                if let Some(dependencies) = data.get(table).and_then(serde_json::Value::as_object) {
                    entries.extend(
                        dependencies
                            .iter()
                            .take(1000)
                            .filter_map(|(name, version)| {
                                Some((
                                    format!("npm/{name} ({table})"),
                                    version.as_str()?.to_owned(),
                                ))
                            }),
                    );
                }
            }
        } else {
            let data: toml::Value = toml::from_str(&contents).map_err(io::Error::other)?;
            if file == "Cargo.toml" {
                for table in ["dependencies", "dev-dependencies", "build-dependencies"] {
                    if let Some(dependencies) = data.get(table).and_then(toml::Value::as_table) {
                        entries.extend(dependencies.iter().take(1000).map(|(name, version)| {
                            let spec = version
                                .as_str()
                                .map_or_else(|| version.to_string(), str::to_owned);
                            (format!("cargo/{name} ({table})"), spec)
                        }));
                    }
                }
            } else if let Some(python) = data
                .get("project")
                .and_then(|project| project.get("dependencies"))
                .and_then(toml::Value::as_array)
            {
                entries.extend(python.iter().take(1000).filter_map(|dependency| {
                    let dependency = dependency.as_str()?;
                    let index = dependency
                        .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_' | '.'))
                        .unwrap_or(dependency.len());
                    Some((
                        format!("python/{}", &dependency[..index]),
                        dependency[index..].trim().to_owned(),
                    ))
                }));
            }
        }
    }
    Ok(entries)
}

fn valid_variable(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn environment_path(root: &Path, private: bool) -> io::Result<PathBuf> {
    if !private {
        return Ok(root.join("http-client.env.json"));
    }
    use std::hash::{Hash, Hasher};
    let mut id = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut id);
    let data = std::env::var_os("SILL_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|path| path.join("Sill")))
        .ok_or_else(|| io::Error::other("No application data folder is available."))?;
    Ok(data
        .join("http-private")
        .join(format!("{:016x}.json", id.finish())))
}

fn update_environment(path: &Path, name: &str, value: &str, private: bool) -> io::Result<()> {
    let original = match read_text(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut vars = original
        .as_ref()
        .map(|text| serde_json::from_str::<BTreeMap<String, String>>(text))
        .transpose()
        .map_err(io::Error::other)?
        .unwrap_or_default();
    if vars.len() >= 512 && !vars.contains_key(name) {
        return Err(io::Error::other(
            "This environment already contains 512 variables.",
        ));
    }
    vars.insert(name.to_owned(), value.to_owned());
    let bytes = serde_json::to_vec_pretty(&vars).map_err(io::Error::other)?;
    if original.is_none() {
        if private && let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        return write_new(path, &bytes);
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("The environment path has no parent."))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&bytes)?;
    if read_text(path).ok() != original {
        return Err(io::Error::other(
            "The environment changed on disk. Reopen this action and retry.",
        ));
    }
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(super) fn read_http_environment(root: &Path) -> io::Result<BTreeMap<String, String>> {
    let mut variables = BTreeMap::new();
    for private in [false, true] {
        let path = environment_path(root, private)?;
        let text = match read_text(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let parsed = serde_json::from_str::<BTreeMap<String, String>>(&text)
            .map_err(|_| io::Error::other("An HTTP environment file is malformed."))?;
        variables.extend(parsed);
    }
    Ok(variables)
}

fn request_line(method: &str, address: &str) -> io::Result<String> {
    if method.is_empty() || !method.bytes().all(|c| c.is_ascii_uppercase() || c == b'-') {
        return Err(io::Error::other("Enter an uppercase HTTP method."));
    }
    let url = url::Url::parse(address).ok();
    if address.chars().any(|c| c.is_whitespace() || c.is_control())
        || !(url.is_some_and(|url| {
            matches!(url.scheme(), "http" | "https") && url.host_str().is_some()
        }) || address.starts_with("{{") && address.contains("}}"))
    {
        return Err(io::Error::other("Enter an HTTP or HTTPS URL."));
    }
    Ok(format!("{method} {address}"))
}

fn curl_to_http(command: &str) -> io::Result<String> {
    let words = curl_words(command)?;
    let mut words = words.iter().map(String::as_str);
    if words.next() != Some("curl") {
        return Err(io::Error::other("Paste a command beginning with curl."));
    }
    let mut method = None;
    let mut address = None;
    let mut headers = Vec::new();
    let mut body = None;
    while let Some(word) = words.next() {
        match word {
            "-X" | "--request" => method = words.next(),
            "--url" => address = words.next(),
            "-H" | "--header" => {
                let value = words
                    .next()
                    .filter(|value| value.contains(':') && !value.contains(['\n', '\r']))
                    .ok_or_else(|| io::Error::other("Enter an HTTP header in Name: Value form."))?;
                headers.push(value);
            }
            "-d" | "--data" | "--data-raw" | "--data-binary" => {
                let value = words
                    .next()
                    .ok_or_else(|| io::Error::other("The data flag requires a value."))?;
                if value.starts_with('@') && word != "--data-raw" || body.is_some() {
                    return Err(io::Error::other("Convert a request with one inline body."));
                }
                body = Some(value);
            }
            "--globoff" | "-g" => (),
            "--head" | "-I" => method = Some("HEAD"),
            word if !word.starts_with('-') && address.is_none() => address = Some(word),
            _ => return Err(io::Error::other(format!("Unsupported cURL option {word}."))),
        }
    }
    let mut result = request_line(
        method.unwrap_or(if body.is_some() { "POST" } else { "GET" }),
        address.unwrap_or_default(),
    )?;
    result.push('\n');
    for header in headers {
        result.push_str(header);
        result.push('\n');
    }
    if let Some(body) = body {
        result.push('\n');
        result.push_str(body);
        result.push('\n');
    }
    Ok(result)
}

fn curl_words(command: &str) -> io::Result<Vec<String>> {
    let mut result = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = command.chars();
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(current), ch) if current == ch => quote = None,
            (None, '\'' | '"') => {
                quote = Some(ch);
                started = true;
            }
            (None | Some('"'), '\\') => {
                let value = chars
                    .next()
                    .ok_or_else(|| io::Error::other("Unfinished cURL escape."))?;
                if value != '\n' {
                    word.push(value);
                    started = true;
                }
            }
            (None, ch) if ch.is_whitespace() => {
                if started {
                    result.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (None, ';' | '|' | '&' | '`' | '>' | '<') => {
                return Err(io::Error::other("Convert one cURL request at a time."));
            }
            (_, ch) => {
                word.push(ch);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err(io::Error::other("Unfinished quote in cURL command."));
    }
    if started {
        result.push(word);
    }
    Ok(result)
}

fn postman_to_http(collection: &serde_json::Value) -> io::Result<String> {
    let mut result = String::new();
    let mut pending = VecDeque::from([collection]);
    let mut count = 0;
    while let Some(item) = pending.pop_front() {
        if let Some(items) = item.get("item").and_then(serde_json::Value::as_array) {
            pending.extend(items);
        }
        let Some(request) = item.get("request") else {
            continue;
        };
        let method = request
            .get("method")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("GET");
        let address = request
            .get("url")
            .and_then(|url| url.as_str().or_else(|| url.get("raw")?.as_str()))
            .unwrap_or_default();
        let Ok(line) = request_line(method, address) else {
            continue;
        };
        if let Some(name) = item.get("name").and_then(serde_json::Value::as_str) {
            result.push_str("### ");
            result.extend(name.chars().filter(|c| !c.is_control()).take(160));
        } else {
            result.push_str("###");
        }
        result.push('\n');
        result.push_str(&line);
        result.push('\n');
        if let Some(headers) = request.get("header").and_then(serde_json::Value::as_array) {
            for header in headers {
                if header.get("disabled").and_then(serde_json::Value::as_bool) == Some(true) {
                    continue;
                }
                if let Some((key, value)) = header
                    .get("key")
                    .and_then(serde_json::Value::as_str)
                    .zip(header.get("value").and_then(serde_json::Value::as_str))
                    && !key.contains(['\n', '\r', ':'])
                    && !value.contains(['\n', '\r'])
                {
                    result.push_str(&format!("{key}: {value}\n"));
                }
            }
        }
        if let Some(raw) = request
            .get("body")
            .and_then(|body| body.get("raw"))
            .and_then(serde_json::Value::as_str)
        {
            result.push('\n');
            result.push_str(raw);
            result.push('\n');
        }
        result.push('\n');
        count += 1;
        if count >= 512 || result.len() > MAX_IMPORT_BYTES {
            return Err(io::Error::other(
                "The collection exceeds the request import limit.",
            ));
        }
    }
    if count == 0 {
        return Err(io::Error::other(
            "No HTTP requests found in the collection.",
        ));
    }
    Ok(result)
}

// Pass sensitive input through stdin and bound the captured response.
// Runner owns the command lifecycle and drains output with a bounded buffer.
fn run_filter(
    root: &Path,
    program: &str,
    args: &[&str],
    input: &[u8],
    limit: u64,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> io::Result<Vec<u8>> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Request cancelled.",
        ));
    }
    let mut stdin = tempfile::tempfile()?;
    stdin.write_all(input)?;
    stdin.rewind()?;
    let temporary = tempfile::tempdir()?;
    let output = temporary.path().join("response");
    let config = RunConfig {
        name: "tool command".into(),
        kind: RunKind::Run,
        program: program.into(),
        args: args.iter().map(|arg| (*arg).into()).collect(),
        cwd: PathBuf::from("."),
        env: Default::default(),
        env_files: Vec::new(),
        inherit_env: true,
    };
    let mut runner = Runner::default();
    runner.start_filter(root, &config, stdin, &output, limit + 1)?;
    let deadline = Instant::now() + timeout;
    while runner.is_running() {
        runner.poll();
        if cancelled.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Request cancelled.",
            ));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The command timed out.",
            ));
        }
        if output
            .metadata()
            .is_ok_and(|metadata| metadata.len() > limit)
        {
            return Err(io::Error::other("The response exceeded its size limit."));
        }
        if runner.is_running() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if runner.state() != TaskState::Succeeded {
        return Err(io::Error::other(runner.status()));
    }
    let mut response = Vec::new();
    File::open(output)?
        .take(limit + 1)
        .read_to_end(&mut response)?;
    if response.len() as u64 > limit {
        return Err(io::Error::other("The response exceeded its size limit."));
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn figma_opens_a_real_design_host_or_the_file_browser() {
        assert_eq!(
            figma_url("").unwrap().as_str(),
            "https://www.figma.com/files"
        );
        assert!(figma_url("https://www.figma.com/design/example").is_ok());
        assert!(figma_url("https://figma.com.example.test/design/example").is_err());
        assert!(figma_url("https://www.figma.com@elsewhere.test/").is_err());
        assert!(figma_url("https://user:token@www.figma.com/design/example").is_err());
    }

    #[test]
    fn converts_inline_curl_request_without_executing_shell_syntax() {
        let request = curl_to_http(
            "curl -X POST -H 'Content-Type: text/plain' --data 'a b' https://example.test/",
        )
        .unwrap();
        assert_eq!(
            request,
            "POST https://example.test/\nContent-Type: text/plain\n\na b\n"
        );
        assert!(curl_to_http("curl https://example.test/ | sh").is_err());
        assert!(curl_to_http("curl -d @secrets https://example.test/").is_err());
    }
}
