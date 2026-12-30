use crate::{
    runner::{RunConfig, Runner, TaskState},
    theme::{self, dialog, quiet_button},
    workspace::file_menu::settings::Stored,
};
use eframe::egui;
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

mod model;

use model::{
    Connection, ContainerRow, ContextRow, Engine, Registry, Settings, Target, check_config_path,
    command, configuration_paths, configuration_text, container_list, container_rows, context_rows,
    create_configuration, engine_command, read_settings, save_settings, start_command,
    valid_registry,
};

#[derive(Clone, Copy)]
pub(in crate::workspace) enum Action {
    NewDevContainer,
    ManageBackends,
    ShowDevContainers,
    NewRegistry,
    DockerConnection,
    ConnectionsFromContexts,
}

impl Action {
    fn title(self) -> &'static str {
        match self {
            Self::NewDevContainer => "New Dev Container Configuration",
            Self::ManageBackends => "Manage Dev Container Backends",
            Self::ShowDevContainers => "Dev Containers",
            Self::NewRegistry => "Docker Registries",
            Self::DockerConnection => "Docker Connection",
            Self::ConnectionsFromContexts => "Connections From Contexts",
        }
    }
}

pub(super) enum Event {
    OpenFile(PathBuf),
    Terminal(RunConfig),
}

#[derive(Default)]
pub(super) struct State {
    form: Option<Form>,
    pending: Option<Pending>,
    command: Option<Process>,
    output: String,
    event: Option<Event>,
}

struct Form {
    action: Action,
    root: PathBuf,
    view: View,
    settings: Option<Stored<Settings>>,
    status: Option<Status>,
}

enum View {
    Configuration {
        name: String,
        image: String,
        existing: Vec<PathBuf>,
    },
    Backends {
        engine: Engine,
        connection: Option<String>,
    },
    Containers {
        paths: Vec<PathBuf>,
        selected: usize,
        rows: Vec<ContainerRow>,
        refreshed: bool,
    },
    Registries {
        name: String,
        server: String,
    },
    Connections {
        name: String,
        is_context: bool,
        address: String,
    },
    Contexts {
        rows: Vec<ContextRow>,
        selected: BTreeSet<String>,
        refreshed: bool,
    },
}

enum Status {
    Info(String),
    Error(String),
}

struct Pending {
    result: Receiver<io::Result<Outcome>>,
    writing: bool,
}

enum Outcome {
    Loaded(Stored<Settings>, Vec<PathBuf>),
    Saved(Stored<Settings>, &'static str),
    Opened(PathBuf),
    Started(Box<Process>),
}

enum Request {
    Reload,
    Save(Settings, &'static str),
    Create(String),
    Run(RunConfig, Purpose),
    Terminal(RunConfig),
    Open(PathBuf),
}

struct Process {
    runner: Runner,
    purpose: Purpose,
}

enum Purpose {
    Check,
    Contexts,
    Containers,
    Start(PathBuf),
}

impl Purpose {
    fn timeout(&self) -> Duration {
        Duration::from_secs(match self {
            Self::Start(_) => 900,
            _ => 45,
        })
    }

    fn program_help(&self) -> &'static str {
        match self {
            Self::Start(_) => {
                "Make sure the Dev Container CLI and selected container engine are installed."
            }
            Self::Contexts | Self::Containers | Self::Check => {
                "Check that the requested CLI is installed and available in Sill’s PATH."
            }
        }
    }
}

impl State {
    pub(super) fn open(&mut self, action: Action, root: &Path) {
        if self.working() {
            return;
        }
        let root = root.to_path_buf();
        let view = View::new(action, &root);
        self.form = Some(Form {
            action,
            root,
            view,
            settings: None,
            status: None,
        });
        self.output.clear();
        self.load();
    }

    pub(super) fn is_open(&self) -> bool {
        self.form.is_some()
    }

    pub(super) fn working(&self) -> bool {
        self.pending.is_some() || self.command.is_some()
    }

    pub(super) fn take_event(&mut self) -> Option<Event> {
        self.event.take()
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context) {
        self.poll(ctx);
        let busy = self.working();
        let writing = self.pending.as_ref().is_some_and(|job| job.writing);
        let Some(form) = &mut self.form else { return };
        let response = dialog::show(ctx, egui::Id::new("containers-services"), 580.0, |ui| {
            let close = ui
                .add_enabled_ui(!writing, |ui| dialog::header(ui, form.action.title()))
                .inner;
            if busy {
                let message = self.command.as_ref().map_or_else(
                    || if writing { "Saving…" } else { "Preparing…" },
                    |process| process.runner.status(),
                );
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(message);
                });
            }
            if let Some(status) = &form.status {
                match status {
                    Status::Info(message) => {
                        ui.label(message);
                    }
                    Status::Error(message) => {
                        ui.colored_label(ui.visuals().error_fg_color, message);
                    }
                }
            }

            let result = if let Some(stored) = &form.settings {
                ui.add_enabled_ui(!busy, |ui| form.view.ui(ui, &form.root, &stored.value))
                    .inner
            } else if !busy && ui.button("Reload").clicked() {
                Some(Ok(Request::Reload))
            } else {
                None
            };

            let output = self
                .command
                .as_ref()
                .map_or(self.output.as_str(), |job| job.runner.output());
            if !output.is_empty() {
                ui.collapsing("Command output", |ui| {
                    let mut start = output.len().saturating_sub(24 * 1024);
                    while !output.is_char_boundary(start) {
                        start += 1;
                    }
                    let display = &output[start..];
                    egui::ScrollArea::both()
                        .max_height(160.0)
                        .show(ui, |ui| ui.monospace(display));
                    if ui.button("Copy Command Output").clicked() {
                        ui.ctx().copy_text(output.to_owned());
                    }
                });
            }
            let stop = self.command.is_some() && ui.button("Stop Command").clicked();
            (close, result, stop)
        });
        if !writing && (response.inner.0 || response.should_close()) {
            self.close();
            return;
        }
        if response.inner.2
            && let Some(process) = &mut self.command
        {
            process.runner.stop();
        }
        match response.inner.1 {
            Some(Ok(request)) => self.submit(request),
            Some(Err(error)) => self.error(error.to_string()),
            None => (),
        }
        if self.working() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    fn close(&mut self) {
        self.form = None;
        self.pending = None;
        self.command = None;
        self.output.clear();
    }

    fn load(&mut self) {
        let Some(form) = &mut self.form else { return };
        form.status = None;
        let root = form.root.clone();
        let action = form.action;
        self.background(false, move || {
            let settings = if matches!(action, Action::NewDevContainer) {
                Stored {
                    previous: None,
                    value: Settings::default(),
                }
            } else {
                read_settings(&root)?
            };
            let configurations =
                if matches!(action, Action::NewDevContainer | Action::ShowDevContainers) {
                    configuration_paths(&root)?
                } else {
                    Vec::new()
                };
            Ok(Outcome::Loaded(settings, configurations))
        });
    }

    fn background(
        &mut self,
        writing: bool,
        work: impl FnOnce() -> io::Result<Outcome> + Send + 'static,
    ) {
        let (sender, result) = mpsc::sync_channel(1);
        match std::thread::Builder::new()
            .name("sill-containers".into())
            .spawn(move || {
                let _ = sender.send(work());
            }) {
            Ok(_) => self.pending = Some(Pending { result, writing }),
            Err(error) => self.error(format!("Couldn’t start a container task. {error}")),
        }
    }

    fn submit(&mut self, request: Request) {
        let Some(form) = &mut self.form else { return };
        form.status = None;
        let root = form.root.clone();
        match request {
            Request::Reload => self.load(),
            Request::Save(value, message) => {
                let previous = form
                    .settings
                    .as_ref()
                    .and_then(|stored| stored.previous.clone());
                self.background(true, move || {
                    let saved = save_settings(&root, Stored { previous, value })?;
                    Ok(Outcome::Saved(saved, message))
                });
            }
            Request::Create(text) => self.background(true, move || {
                create_configuration(&root, &text).map(Outcome::Opened)
            }),
            Request::Run(config, purpose) => {
                self.output.clear();
                self.background(false, move || {
                    if let Purpose::Start(path) = &purpose {
                        check_config_path(&root, path)?;
                    }
                    let mut runner = Runner::default();
                    runner.start(&root, &config).map_err(|error| {
                        io::Error::other(format!(
                            "Couldn’t run {}. {error} {}",
                            config.program,
                            purpose.program_help()
                        ))
                    })?;
                    Ok(Outcome::Started(Box::new(Process { runner, purpose })))
                });
            }
            Request::Terminal(command) => {
                self.event = Some(Event::Terminal(command));
                self.close();
            }
            Request::Open(path) => self.background(false, move || {
                check_config_path(&root, &path)?;
                Ok(Outcome::Opened(root.join(path)))
            }),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let pending = self
            .pending
            .as_ref()
            .and_then(|pending| match pending.result.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err(io::Error::other(
                    "The container task stopped unexpectedly.",
                ))),
                Err(TryRecvError::Empty) => None,
            });
        if let Some(pending) = pending {
            self.pending = None;
            match pending {
                Ok(Outcome::Loaded(stored, config)) => {
                    if let Some(form) = &mut self.form {
                        form.view.load(&stored.value, config);
                        form.settings = Some(stored);
                    }
                }
                Ok(Outcome::Saved(stored, message)) => {
                    if let Some(form) = &mut self.form {
                        form.settings = Some(stored);
                        form.status = Some(Status::Info(message.into()));
                    }
                }
                Ok(Outcome::Opened(path)) => {
                    self.event = Some(Event::OpenFile(path));
                    self.close();
                }
                Ok(Outcome::Started(process)) => self.command = Some(*process),
                Err(error) => self.error(error.to_string()),
            }
        }

        if let Some(process) = &mut self.command {
            process.runner.poll();
            if process.runner.state() == TaskState::Running
                && process
                    .runner
                    .elapsed()
                    .is_some_and(|elapsed| elapsed >= process.purpose.timeout())
            {
                process.runner.stop();
                self.error("The container command timed out.".into());
            }
        }

        if self
            .command
            .as_ref()
            .is_some_and(|process| !process.runner.is_running())
            && let Some(process) = self.command.take()
        {
            self.finish(process);
            ctx.request_repaint();
        }
    }

    fn finish(&mut self, process: Process) {
        self.output = process.runner.output().to_owned();
        let Some(form) = &mut self.form else { return };
        match process.runner.state() {
            TaskState::Succeeded => match (&mut form.view, process.purpose) {
                (
                    View::Contexts {
                        rows,
                        selected,
                        refreshed,
                    },
                    Purpose::Contexts,
                ) => match context_rows(&self.output) {
                    Ok(next) => {
                        *rows = next;
                        selected.retain(|name| rows.iter().any(|row| row.name == *name));
                        *refreshed = true;
                        self.output.clear();
                    }
                    Err(error) => form.status = Some(Status::Error(error.to_string())),
                },
                (
                    View::Containers {
                        rows, refreshed, ..
                    },
                    Purpose::Containers,
                ) => match container_rows(&self.output) {
                    Ok(next) => {
                        *rows = next;
                        *refreshed = true;
                        self.output.clear();
                    }
                    Err(error) => form.status = Some(Status::Error(error.to_string())),
                },
                (_, Purpose::Start(_)) => {
                    form.status = Some(Status::Info(
                        "Dev container started. Refresh to see it and open its shell.".into(),
                    ));
                }
                _ => form.status = Some(Status::Info("The command completed.".into())),
            },
            TaskState::Stopped if form.status.is_none() => {
                form.status = Some(Status::Info("The command was stopped.".into()));
            }
            TaskState::Stopped => (),
            _ => {
                form.status = Some(Status::Error(format!(
                    "{}. Open command output to review and retry.",
                    process.runner.status()
                )))
            }
        }
    }

    fn error(&mut self, message: String) {
        if let Some(form) = &mut self.form {
            form.status = Some(Status::Error(message));
        }
    }
}

const IMAGES: [(&str, &str); 4] = [
    ("Ubuntu base", "mcr.microsoft.com/devcontainers/base:ubuntu"),
    ("Rust", "mcr.microsoft.com/devcontainers/rust:1"),
    (
        "Python 3.12",
        "mcr.microsoft.com/devcontainers/python:3.12-bookworm",
    ),
    (
        "Node.js 22",
        "mcr.microsoft.com/devcontainers/javascript-node:22-bookworm",
    ),
];

impl View {
    fn new(action: Action, root: &Path) -> Self {
        match action {
            Action::NewDevContainer => Self::Configuration {
                name: root
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .chars()
                    .take(80)
                    .collect(),
                image: IMAGES[0].1.into(),
                existing: Vec::new(),
            },
            Action::ManageBackends => Self::Backends {
                engine: Engine::Docker,
                connection: None,
            },
            Action::ShowDevContainers => Self::Containers {
                paths: Vec::new(),
                selected: 0,
                rows: Vec::new(),
                refreshed: false,
            },
            Action::NewRegistry => Self::Registries {
                name: String::new(),
                server: String::new(),
            },
            Action::DockerConnection => Self::Connections {
                name: String::new(),
                is_context: true,
                address: "default".into(),
            },
            Action::ConnectionsFromContexts => Self::Contexts {
                rows: Vec::new(),
                selected: BTreeSet::new(),
                refreshed: false,
            },
        }
    }

    fn load(&mut self, settings: &Settings, configs: Vec<PathBuf>) {
        match self {
            Self::Configuration { existing, .. } => *existing = configs,
            Self::Backends { engine, connection } => {
                *engine = settings.engine;
                connection.clone_from(&settings.active);
            }
            Self::Containers {
                paths, selected, ..
            } => {
                *paths = configs;
                *selected = 0;
            }
            Self::Connections {
                name,
                is_context,
                address,
            } => {
                if let Some(active) = &settings.active
                    && let Some(target) = settings.selected()
                {
                    name.clone_from(active);
                    *is_context = matches!(target, Target::Context(_));
                    *address = target.value().into();
                }
            }
            _ => (),
        }
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        settings: &Settings,
    ) -> Option<io::Result<Request>> {
        match self {
            Self::Configuration {
                name,
                image,
                existing,
            } => configuration_ui(ui, name, image, existing),
            Self::Backends { engine, connection } => backend_ui(ui, settings, engine, connection),
            Self::Containers {
                paths,
                selected,
                rows,
                refreshed,
            } => containers_ui(ui, root, settings, paths, selected, rows, *refreshed),
            Self::Registries { name, server } => registry_ui(ui, settings, name, server),
            Self::Connections {
                name,
                is_context,
                address,
            } => connection_ui(ui, settings, name, is_context, address),
            Self::Contexts {
                rows,
                selected,
                refreshed,
            } => contexts_ui(ui, settings, rows, selected, *refreshed),
        }
    }
}

fn input(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str) {
    let lab = ui.label(label);
    ui.add(
        theme::text_field(value)
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    )
    .labelled_by(lab.id);
}

fn configuration_ui(
    ui: &mut egui::Ui,
    name: &mut String,
    image: &mut String,
    existing: &[PathBuf],
) -> Option<io::Result<Request>> {
    let existing_default = existing.iter().find(|p| {
        p.as_path() == Path::new(".devcontainer.json")
            || p.as_path() == Path::new(".devcontainer/devcontainer.json")
    });
    if let Some(path) = existing_default {
        ui.monospace(path.display().to_string());
        return dialog::footer(ui, |ui| {
            theme::primary_action(ui, true, "Open Configuration")
                .clicked()
                .then(|| Ok(Request::Open(path.clone())))
        });
    }
    input(ui, "Configuration Name", name, "Project name");
    egui::ComboBox::from_id_salt("dev-container-preset")
        .selected_text(
            IMAGES
                .iter()
                .find(|(_, value)| *value == image)
                .map_or("Custom Image", |(name, _)| *name),
        )
        .show_ui(ui, |ui| {
            for (name, value) in IMAGES {
                ui.selectable_value(image, value.into(), name);
            }
        });
    input(ui, "Image", image, "registry.example.com/image:tag");
    let preview = configuration_text(name, image);
    if let Ok(text) = &preview {
        ui.label("The configuration will be written to .devcontainer/devcontainer.json.");
        ui.monospace(text);
    }
    dialog::footer(ui, |ui| {
        theme::primary_action(
            ui,
            !name.trim().is_empty() && !image.trim().is_empty(),
            "Create Configuration",
        )
        .clicked()
        .then(|| preview.map(Request::Create))
    })
}

fn backend_ui(
    ui: &mut egui::Ui,
    current: &Settings,
    engine: &mut Engine,
    connection: &mut Option<String>,
) -> Option<io::Result<Request>> {
    let label = ui.label("Container Engine");
    egui::ComboBox::from_id_salt("dev-container-engine")
        .selected_text(engine.label())
        .show_ui(ui, |ui| {
            ui.selectable_value(engine, Engine::Docker, "Docker");
            ui.selectable_value(engine, Engine::Podman, "Podman");
        })
        .response
        .labelled_by(label.id);
    if *engine == Engine::Docker {
        let label = ui.label("Docker Connection");
        egui::ComboBox::from_id_salt("backend-docker-connection")
            .selected_text(connection.as_deref().unwrap_or("Docker Default"))
            .show_ui(ui, |ui| {
                ui.selectable_value(connection, None, "Docker Default");
                for profile in &current.connections {
                    ui.selectable_value(connection, Some(profile.name.clone()), &profile.name);
                }
            })
            .response
            .labelled_by(label.id);
    }
    dialog::footer(ui, |ui| {
        let save = theme::primary_action(ui, true, "Save Backend").clicked();
        let check_engine = ui.button("Check Engine").clicked();
        let check_cli = ui.button("Check Dev Container CLI").clicked();
        if save {
            let mut model = current.clone();
            model.engine = *engine;
            model.active.clone_from(connection);
            Some(Ok(Request::Save(model, "Project container backend saved.")))
        } else if check_engine {
            let target = connection
                .as_ref()
                .and_then(|name| current.connections.iter().find(|item| item.name == *name))
                .map(|item| &item.target);
            Some(Ok(Request::Run(
                engine_command(*engine, target, "Check container engine", &["version"]),
                Purpose::Check,
            )))
        } else if check_cli {
            Some(Ok(Request::Run(
                command("devcontainer", "Check Dev Container CLI", &["--version"]),
                Purpose::Check,
            )))
        } else {
            None
        }
    })
}

fn containers_ui(
    ui: &mut egui::Ui,
    root: &Path,
    settings: &Settings,
    paths: &[PathBuf],
    selected: &mut usize,
    rows: &[ContainerRow],
    refreshed: bool,
) -> Option<io::Result<Request>> {
    let backend = if settings.engine == Engine::Docker {
        format!(
            "Docker · {}",
            settings.active.as_deref().unwrap_or("Default connection")
        )
    } else {
        settings.engine.label().into()
    };
    ui.label(backend);
    let mut request = None;
    if let Some(path) = paths.get(*selected) {
        let chosen = path.clone();
        egui::ComboBox::from_id_salt("dev-container-configuration")
            .selected_text(chosen.display().to_string())
            .show_ui(ui, |ui| {
                for (index, path) in paths.iter().enumerate() {
                    ui.selectable_value(selected, index, path.display().to_string());
                }
            });
        if ui.add(quiet_button("Open Configuration")).clicked() {
            request = paths
                .get(*selected)
                .cloned()
                .map(|path| Ok(Request::Open(path)));
        }
        ui.label(
            "Starting uses the saved configuration, mounts the project, and runs its lifecycle commands.",
        );
    } else {
        ui.label("No devcontainer.json configuration was found in the project.");
    }
    if rows.is_empty() && refreshed {
        ui.label("No containers matched this project.");
    }
    egui::ScrollArea::vertical()
        .max_height(190.0)
        .show(ui, |ui| {
            for row in rows.iter().take(100) {
                ui.horizontal_wrapped(|ui| {
                    let name = if row.names.is_empty() {
                        &row.id[..12]
                    } else {
                        &row.names
                    };
                    ui.label(egui::RichText::new(name).strong());
                    ui.label(&row.image);
                    ui.label(if row.status.is_empty() {
                        &row.state
                    } else {
                        &row.status
                    });
                    if ui
                        .add_enabled(row.running(), quiet_button("Open Shell"))
                        .clicked()
                    {
                        let command = engine_command(
                            settings.engine,
                            settings.selected(),
                            "Open dev container shell",
                            &["exec", "-it", &row.id, "/bin/sh"],
                        );
                        request = Some(Ok(Request::Terminal(command)));
                    }
                });
            }
        });
    dialog::footer(ui, |ui| {
        let start = theme::primary_action(ui, !paths.is_empty(), "Start Dev Container").clicked();
        let refresh = ui.button("Refresh Containers").clicked();
        if start && let Some(configuration) = paths.get(*selected) {
            return Some(
                start_command(root, configuration, settings)
                    .map(|config| Request::Run(config, Purpose::Start(configuration.clone()))),
            );
        }
        if refresh {
            return Some(
                container_list(root, settings)
                    .map(|config| Request::Run(config, Purpose::Containers)),
            );
        }
        request
    })
}

fn registry_ui(
    ui: &mut egui::Ui,
    current: &Settings,
    name: &mut String,
    server: &mut String,
) -> Option<io::Result<Request>> {
    if !current.registries.is_empty() {
        egui::ComboBox::from_id_salt("docker-registry-profiles")
            .selected_text("Saved Registries")
            .show_ui(ui, |ui| {
                for item in &current.registries {
                    if ui
                        .selectable_label(
                            *name == item.name,
                            format!("{} · {}", item.name, item.server),
                        )
                        .clicked()
                    {
                        name.clone_from(&item.name);
                        server.clone_from(&item.server);
                    }
                }
            });
    }
    input(ui, "Registry Name", name, "team-registry");
    input(ui, "Registry Server", server, "registry.example.com:5000");
    ui.label("Docker collects credentials in the terminal and manages them using its own credential settings.");
    dialog::footer(ui, |ui| {
        let save = theme::primary_action(
            ui,
            !name.trim().is_empty() && !server.trim().is_empty(),
            "Save Registry",
        )
        .clicked();
        let login = ui
            .add_enabled(
                valid_registry(server.trim()),
                egui::Button::new("Sign In in Terminal"),
            )
            .clicked();
        if save {
            let mut next = current.clone();
            let registry = Registry {
                name: name.trim().into(),
                server: server.trim().into(),
            };
            return Some(
                next.save_registry(registry)
                    .map(|()| Request::Save(next, "Docker registry saved.")),
            );
        }
        login.then(|| {
            let command = command(
                "docker",
                "Sign in to Docker registry",
                &["login", server.trim()],
            );
            Ok(Request::Terminal(command))
        })
    })
}

fn connection_ui(
    ui: &mut egui::Ui,
    current: &Settings,
    name: &mut String,
    is_context: &mut bool,
    address: &mut String,
) -> Option<io::Result<Request>> {
    let active = current.active.as_deref().unwrap_or("Docker Default");
    let mut request = None;
    egui::ComboBox::from_id_salt("docker-connection-profiles")
        .selected_text(format!("Active Connection · {active}"))
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(current.active.is_none(), "Use Docker Default")
                .clicked()
            {
                let mut next = current.clone();
                next.active = None;
                request = Some(Ok(Request::Save(
                    next,
                    "Using the Docker CLI’s default connection.",
                )));
            }
            for item in &current.connections {
                if ui
                    .selectable_label(*name == item.name, &item.name)
                    .clicked()
                {
                    name.clone_from(&item.name);
                    *is_context = matches!(item.target, Target::Context(_));
                    *address = item.target.value().into();
                }
            }
        });
    input(ui, "Connection Name", name, "local-docker");
    ui.horizontal_wrapped(|ui| {
        ui.radio_value(is_context, true, "Docker Context");
        ui.radio_value(is_context, false, "Daemon Endpoint");
    });
    let (label, hint) = if *is_context {
        ("Context Name", "default")
    } else {
        ("Endpoint", "unix:///var/run/docker.sock")
    };
    input(ui, label, address, hint);
    dialog::footer(ui, |ui| {
        let save = theme::primary_action(
            ui,
            !name.trim().is_empty() && !address.trim().is_empty(),
            "Save and Use Connection",
        )
        .clicked();
        let test = ui
            .add_enabled(
                !address.trim().is_empty(),
                egui::Button::new("Test Connection"),
            )
            .clicked();
        if save || test {
            let target = if *is_context {
                Target::Context(address.trim().into())
            } else {
                Target::Host(address.trim().into())
            };
            if test {
                return Some(target.validate().map(|()| {
                    Request::Run(
                        engine_command(
                            Engine::Docker,
                            Some(&target),
                            "Test Docker connection",
                            &["version"],
                        ),
                        Purpose::Check,
                    )
                }));
            }
            let mut next = current.clone();
            let connection = Connection {
                name: name.trim().into(),
                target,
            };
            return Some(
                next.save_connection(connection)
                    .map(|()| Request::Save(next, "The project Docker connection was saved.")),
            );
        }
        request
    })
}

fn contexts_ui(
    ui: &mut egui::Ui,
    current: &Settings,
    rows: &[ContextRow],
    selected: &mut BTreeSet<String>,
    refreshed: bool,
) -> Option<io::Result<Request>> {
    if rows.is_empty() && refreshed {
        ui.label("The Docker CLI returned no contexts.");
    }
    egui::ScrollArea::vertical()
        .max_height(240.0)
        .show(ui, |ui| {
            for row in rows.iter().take(100) {
                let mut checked = selected.contains(&row.name);
                let name = if row.current {
                    format!("{} · Current Context", row.name)
                } else {
                    row.name.clone()
                };
                let response = ui.checkbox(&mut checked, name);
                if response.changed() {
                    if checked {
                        selected.insert(row.name.clone());
                    } else {
                        selected.remove(&row.name);
                    }
                }
                if !row.description.is_empty() {
                    ui.label(&row.description);
                }
                if !row.docker_endpoint.is_empty() {
                    ui.monospace(&row.docker_endpoint);
                }
            }
        });
    dialog::footer(ui, |ui| {
        let save = theme::primary_action(ui, !selected.is_empty(), "Import Selected").clicked();
        let refresh = ui.button("Refresh Contexts").clicked();
        if save {
            let mut next = current.clone();
            return Some(next.import_contexts(selected).map(|()| {
                Request::Save(next, "Selected contexts were imported into this project.")
            }));
        }
        refresh.then(|| {
            Ok(Request::Run(
                command(
                    "docker",
                    "List Docker contexts",
                    &["context", "ls", "--format", "{{json .}}"],
                ),
                Purpose::Contexts,
            ))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Instant};

    fn frame(state: &mut State, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1150.0, 800.0),
                )),
                events,
                ..egui::RawInput::default()
            },
            |ctx| state.ui(ctx),
        )
    }

    #[test]
    fn new_configuration_action_reviews_json_and_returns_a_project_file() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let expected = root.join(".devcontainer/devcontainer.json");
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = State::default();
        state.open(Action::NewDevContainer, &root);

        let deadline = Instant::now() + Duration::from_secs(8);
        let create = loop {
            let output = frame(&mut state, &ctx, Vec::new());
            if let Some(node) =
                output
                    .platform_output
                    .accesskit_update
                    .as_ref()
                    .and_then(|update| {
                        update.nodes.iter().find_map(|(id, node)| {
                            (!node.is_disabled() && node.label() == Some("Create Configuration"))
                                .then_some(*id)
                        })
                    })
            {
                break node;
            }
            assert!(
                Instant::now() < deadline,
                "Missing configuration review action"
            );
            std::thread::sleep(Duration::from_millis(5));
        };

        assert!(!expected.exists());
        frame(
            &mut state,
            &ctx,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target: create,
                    data: None,
                },
            )],
        );
        let path = loop {
            frame(&mut state, &ctx, Vec::new());
            if let Some(Event::OpenFile(path)) = state.take_event() {
                break path;
            }
            assert!(Instant::now() < deadline, "The configuration did not open");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(path, expected);
        assert!(fs::read_to_string(path)?.contains("mcr.microsoft.com/devcontainers/base:ubuntu"));
        assert!(!state.is_open());
        Ok(())
    }
}
