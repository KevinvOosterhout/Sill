use super::{Dock, Workspace};
use crate::{
    debugger,
    project::{create_text_file, rename_exclusive},
    python,
    runner::{RunConfig, RunKind, Runner, TaskState},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

const MAX_GENERATED_ENTRIES: usize = 96;
const MAX_GENERATED_BYTES: usize = 512 * 1024;

#[derive(Clone, Copy)]
pub(in crate::workspace) enum Action {
    Console,
    ExecuteSelection,
    Doctest,
    DebugConsole,
    CreateSetup,
    RunSetup,
    SphinxQuickstart,
}

impl Action {
    fn title(self) -> &'static str {
        match self {
            Self::Console => "Python Console",
            Self::ExecuteSelection => "Execute Selection or Line in Python Console",
            Self::Doctest => "Run Python Doctests in Current File",
            Self::DebugConsole => "Debug Console",
            Self::CreateSetup => "Create setup.py",
            Self::RunSetup => "Run setup.py Task",
            Self::SphinxQuickstart => "Sphinx Quickstart",
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    dialog: Option<Form>,
}

struct Form {
    action: Action,
    folder: String,
    name: String,
    details: String,
    version: String,
    separate_dirs: bool,
    focus: bool,
    error: Option<String>,
    task_list: String,
    preview: Option<Arc<Preview>>,
    pending: Option<Pending>,
}

impl Form {
    fn new(action: Action, project_name: &str) -> Self {
        let name = match action {
            Action::CreateSetup => distribution_name(project_name),
            Action::RunSetup => String::new(),
            _ => project_name.to_owned(),
        };
        Self {
            action,
            folder: if matches!(action, Action::SphinxQuickstart) {
                "docs".into()
            } else {
                ".".into()
            },
            name,
            details: String::new(),
            version: "0.1.0".into(),
            separate_dirs: true,
            focus: true,
            error: None,
            task_list: String::new(),
            preview: None,
            pending: None,
        }
    }
}

struct Pending {
    result: Receiver<Result<Outcome, String>>,
    cancelled: Arc<AtomicBool>,
    committing: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.committing {
            self.cancelled.store(true, Ordering::Relaxed);
        }
    }
}

enum Preview {
    Setup {
        path: PathBuf,
        source: String,
    },
    Sphinx {
        folder: PathBuf,
        staging: tempfile::TempDir,
        files: Vec<(PathBuf, String)>,
    },
}

enum Outcome {
    Preview(Preview),
    TaskList(String),
    Run(RunConfig),
    Created {
        path: PathBuf,
        preferred: Option<PathBuf>,
    },
}

#[derive(Clone, Copy)]
enum Decision {
    Close,
    Back,
    Prepare,
    ListTasks,
    Apply,
}

impl Workspace {
    pub(super) fn python_tools_enabled(&self, action: Action) -> bool {
        !self.python_tools_working()
            && match action {
                Action::ExecuteSelection | Action::Doctest => {
                    self.editor.active_path().is_some_and(|path| {
                        path.starts_with(&self.project.root)
                            && path.extension().is_some_and(|ext| ext == "py")
                    })
                }
                Action::DebugConsole => self.debugger.command_enabled(debugger::Command::Evaluate),
                _ => true,
            }
    }

    pub(super) fn python_tools_open(&self) -> bool {
        self.tools_menu.python_tools.dialog.is_some()
    }

    pub(super) fn python_tools_working(&self) -> bool {
        self.tools_menu
            .python_tools
            .dialog
            .as_ref()
            .and_then(|form| form.pending.as_ref())
            .is_some_and(|job| job.committing)
    }

    pub(super) fn run_python_tools(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Console | Action::ExecuteSelection => {
                self.open_python_console(matches!(action, Action::ExecuteSelection), ctx);
            }
            Action::Doctest => {
                if let Some(path) = self.editor.active_path() {
                    let config = self.python_tool_config(
                        action.title(),
                        PathBuf::from("."),
                        vec![
                            "-u".into(),
                            "-m".into(),
                            "doctest".into(),
                            "-v".into(),
                            path.to_string_lossy().into(),
                        ],
                    );
                    let mut config = config;
                    config.kind = RunKind::Test;
                    self.start_tool_task(&config);
                }
            }
            Action::DebugConsole => {
                if self.python_tools_enabled(action) {
                    self.show_dock(Dock::Debug);
                    self.debugger.show_repl_console();
                }
            }
            _ => self.tools_menu.python_tools.dialog = Some(Form::new(action, &self.project.name)),
        }
        ctx.request_repaint();
    }

    fn open_python_console(&mut self, execute: bool, ctx: &egui::Context) {
        let source = if execute {
            let Some(document) = self.editor.active_document() else {
                return;
            };
            let selection = document.selection.bytes(&document.text);
            let line = document.selection.start.line as usize;
            let source = selection
                .filter(|range| !range.is_empty())
                .and_then(|range| document.text.get(range))
                .or_else(|| document.text.lines().nth(line));
            let Some(source) =
                source.filter(|text| !text.trim().is_empty() && text.len() <= 64 * 1024)
            else {
                self.error = Some(
                    "Select up to 64 KiB of Python code or place the caret on a nonempty line."
                        .into(),
                );
                return;
            };
            Some(serde_json::json!({"text": source, "path": document.path, "line": line + 1}))
        } else {
            None
        };
        let mut config = self.python_tool_config(
            Action::Console.title(),
            PathBuf::from("."),
            vec![
                "-u".into(),
                "-i".into(),
                "-c".into(),
                include_str!("python_console.py").into(),
            ],
        );
        config.env.insert("PYTHON_BASIC_REPL".into(), "1".into());
        let result = self
            .terminal
            .python_console(&self.project.root, &config, source, ctx);
        if self
            .record_error("Couldn’t open Python Console", result)
            .is_some()
        {
            self.show_dock(Dock::Terminal);
        }
    }

    pub(super) fn python_tools_ui(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.tools_menu.python_tools.dialog.take() else {
            return;
        };
        if let Some(result) = form.pending.as_ref().and_then(poll) {
            form.pending = None;
            match result {
                Ok(Outcome::Preview(preview)) => form.preview = Some(Arc::new(preview)),
                Ok(Outcome::TaskList(tasks)) => form.task_list = tasks,
                Ok(Outcome::Run(config)) => {
                    if self.start_tool_task(&config) {
                        return;
                    }
                    form.error = self.error.take();
                }
                Ok(Outcome::Created { path, preferred }) => {
                    self.tree.refresh();
                    self.git.refresh();
                    self.tree.reveal(&self.project.root, &path);
                    let result = self.editor.open(preferred.as_deref().unwrap_or(&path));
                    self.record_error("Couldn’t open the generated file", result);
                    self.intelligence.tell(format!(
                        "Created {}",
                        path.strip_prefix(&self.project.root)
                            .unwrap_or(&path)
                            .display()
                    ));
                    return;
                }
                Err(error) => form.error = Some(error),
            }
        }
        let committing = form.pending.as_ref().is_some_and(|job| job.committing);
        let modal = dialog::show(ctx, egui::Id::new("workspace-python-tools"), 620.0, |ui| {
            let close = dialog::header(ui, form.action.title());
            if let Some(error) = &form.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if form.pending.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if committing {
                        "Writing reviewed files…"
                    } else {
                        "Preparing…"
                    });
                });
            }
            let mut decision = None;
            ui.add_enabled_ui(form.pending.is_none(), |ui| {
                if let Some(preview) = &form.preview {
                    preview.ui(ui);
                    decision = dialog::footer(ui, |ui| {
                        if theme::primary_action(ui, true, "Create Files").clicked() {
                            Some(Decision::Apply)
                        } else if ui.add(theme::action_button("Back")).clicked() {
                            Some(Decision::Back)
                        } else {
                            None
                        }
                    });
                } else {
                    form.fields(ui);
                    decision = dialog::footer(ui, |ui| {
                        let run = matches!(form.action, Action::RunSetup);
                        let enabled = !form.name.trim().is_empty()
                            || matches!(form.action, Action::CreateSetup);
                        if theme::primary_action(
                            ui,
                            enabled,
                            if run { "Run Task" } else { "Review Files" },
                        )
                        .clicked()
                        {
                            Some(Decision::Prepare)
                        } else if run && ui.add(theme::action_button("List Tasks")).clicked() {
                            Some(Decision::ListTasks)
                        } else {
                            None
                        }
                    });
                }
            });
            if close {
                Some(Decision::Close)
            } else {
                decision
            }
        });
        if !committing && (matches!(modal.inner, Some(Decision::Close)) || modal.should_close()) {
            self.editor.focus();
            return;
        }
        match modal.inner {
            Some(Decision::Back) => {
                form.preview = None;
                form.error = None;
                form.focus = true;
            }
            Some(decision @ (Decision::Prepare | Decision::ListTasks | Decision::Apply))
                if form.pending.is_none() =>
            {
                form.error = None;
                match self.start_python_tools_job(&form, decision, ctx) {
                    Ok(pending) => form.pending = Some(pending),
                    Err(error) => form.error = Some(error),
                }
            }
            _ => {}
        }
        self.tools_menu.python_tools.dialog = Some(form);
    }

    fn python_tool_config(&self, name: &str, cwd: PathBuf, args: Vec<String>) -> RunConfig {
        let root = &self.project.root;
        let mut config = RunConfig {
            name: name.into(),
            kind: RunKind::Run,
            program: python::SYSTEM_PYTHON.into(),
            args,
            cwd,
            env: Default::default(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        if self.project.python.selected().is_some() {
            return self.project.python.task(&config).into_owned();
        }
        if let Some(path) = python::local_interpreter(root) {
            config.program = path.to_string_lossy().into_owned();
        }
        config
    }

    fn start_python_tools_job(
        &self,
        form: &Form,
        decision: Decision,
        ctx: &egui::Context,
    ) -> Result<Pending, String> {
        let root = self.project.root.clone();
        let folder = form.folder.trim().to_owned();
        let name = form.name.trim().to_owned();
        let version = form.version.trim().to_owned();
        let details = form.details.trim().to_owned();
        if matches!(decision, Decision::Apply) {
            let preview = form
                .preview
                .clone()
                .ok_or("Review the files before creating them.")?;
            return spawn(ctx, true, move |_| {
                preview
                    .apply(&root)
                    .map_err(|error| format!("Couldn’t create the reviewed files. {error}"))
            });
        }
        match form.action {
            Action::CreateSetup => spawn(ctx, false, move |_| {
                setup_preview(&root, &folder, &name, &version, &details)
                    .map(Outcome::Preview)
                    .map_err(|error| format!("Couldn’t prepare setup.py. {error}"))
            }),
            Action::SphinxQuickstart => {
                let config =
                    self.python_tool_config(form.action.title(), PathBuf::from("."), Vec::new());
                let separate_dirs = form.separate_dirs;
                spawn(ctx, false, move |cancel| {
                    sphinx_preview(
                        &root,
                        &folder,
                        config,
                        SphinxOptions {
                            name,
                            author: details,
                            version,
                            separate_dirs,
                        },
                        cancel,
                    )
                    .map(Outcome::Preview)
                })
            }
            Action::RunSetup => {
                let list = matches!(decision, Decision::ListTasks);
                let mut args = vec!["-u".into(), "setup.py".into()];
                if list {
                    args.push("--help-commands".into());
                } else {
                    validate_task(&name)?;
                    args.push(name);
                    args.extend(
                        details
                            .lines()
                            .map(str::trim)
                            .filter(|line| !line.is_empty())
                            .map(str::to_owned),
                    );
                }
                let cwd = relative_path(&folder, true).map_err(|error| error.to_string())?;
                let config = self.python_tool_config(form.action.title(), cwd, args);
                spawn(ctx, false, move |cancel| {
                    validate_setup(&root, &config.cwd).map_err(|error| error.to_string())?;
                    if list {
                        run_for_output(&root, &config, cancel)
                            .map(Outcome::TaskList)
                            .map_err(|error| format!("Couldn’t list setup.py tasks. {error}"))
                    } else {
                        Ok(Outcome::Run(config))
                    }
                })
            }
            _ => Err("Choose a Python tool that prepares an action.".into()),
        }
    }
}

impl Form {
    fn fields(&mut self, ui: &mut egui::Ui) {
        match self.action {
            Action::CreateSetup => {
                field(ui, "Folder", &mut self.folder);
                focus_field(ui, "Distribution name", &mut self.name, &mut self.focus);
                field(ui, "Version", &mut self.version);
                field(
                    ui,
                    "Standalone modules, comma-separated (optional)",
                    &mut self.details,
                );
                ui.label("An existing setuptools project keeps its declarative metadata.");
            }
            Action::RunSetup => {
                field(ui, "Folder containing setup.py", &mut self.folder);
                focus_field(ui, "Task name", &mut self.name, &mut self.focus);
                ui.horizontal_wrapped(|ui| {
                    for command in ["egg_info", "check", "sdist", "bdist_wheel"] {
                        if ui.add(theme::quiet_button(command)).clicked() {
                            self.name = command.into();
                        }
                    }
                });
                let label = ui.label("Arguments, one per line (optional)");
                ui.add(
                    egui::TextEdit::multiline(&mut self.details)
                        .desired_width(f32::INFINITY)
                        .desired_rows(3)
                        .char_limit(4096),
                )
                .labelled_by(label.id);
                if !self.task_list.is_empty() {
                    egui::ScrollArea::vertical()
                        .max_height(190.0)
                        .show(ui, |ui| ui.monospace(&self.task_list));
                }
            }
            Action::SphinxQuickstart => {
                field(ui, "New documentation folder", &mut self.folder);
                field(ui, "Project name", &mut self.name);
                focus_field(ui, "Author", &mut self.details, &mut self.focus);
                field(ui, "Version", &mut self.version);
                ui.checkbox(&mut self.separate_dirs, "Separate source and build folders");
                ui.label("Preview the scaffold generated by Sphinx in the project interpreter.");
            }
            Action::Console | Action::DebugConsole | Action::ExecuteSelection | Action::Doctest => {
            }
        }
    }
}

impl Preview {
    fn ui(&self, ui: &mut egui::Ui) {
        match self {
            Self::Setup { path, source } => {
                ui.label(path.display().to_string());
                egui::ScrollArea::both()
                    .max_height(250.0)
                    .show(ui, |ui| ui.monospace(source));
            }
            Self::Sphinx { folder, files, .. } => {
                ui.label(format!("New folder {}", folder.display()));
                egui::ScrollArea::vertical()
                    .max_height(270.0)
                    .show(ui, |ui| {
                        for (path, text) in files {
                            egui::CollapsingHeader::new(path.display().to_string())
                                .id_salt(path)
                                .show(ui, |ui| ui.monospace(text));
                        }
                    });
            }
        }
    }

    fn apply(&self, root: &Path) -> io::Result<Outcome> {
        match self {
            Self::Setup { path, source } => {
                let path = create_text_file(root, path, source)?;
                Ok(Outcome::Created {
                    path,
                    preferred: None,
                })
            }
            Self::Sphinx {
                folder,
                staging,
                files,
            } => {
                let target = new_destination(root, folder)?;
                let staged = staging.path().join("docs");
                if scaffold_files(&staged)? != *files {
                    return Err(io::Error::other(
                        "The staged documentation changed. Generate it again.",
                    ));
                }
                let preferred = files
                    .iter()
                    .find(|(path, _)| {
                        path == Path::new("source/index.rst") || path == Path::new("index.rst")
                    })
                    .map(|(path, _)| target.join(path));
                rename_exclusive(&staged, &target)?;
                Ok(Outcome::Created {
                    path: target,
                    preferred,
                })
            }
        }
    }
}

fn field(ui: &mut egui::Ui, caption: &str, value: &mut String) -> egui::Response {
    let label = ui.label(caption);
    ui.add(
        theme::text_field(value)
            .desired_width(f32::INFINITY)
            .char_limit(240),
    )
    .labelled_by(label.id)
}

fn focus_field(ui: &mut egui::Ui, caption: &str, value: &mut String, focus: &mut bool) {
    let response = field(ui, caption, value);
    if response.enabled() && std::mem::take(focus) {
        response.request_focus();
    }
}

fn spawn(
    ctx: &egui::Context,
    committing: bool,
    job: impl FnOnce(&AtomicBool) -> Result<Outcome, String> + Send + 'static,
) -> Result<Pending, String> {
    let (sender, result) = mpsc::sync_channel(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel = Arc::clone(&cancelled);
    let repaint = ctx.clone();
    let viewport = ctx.viewport_id();
    std::thread::Builder::new()
        .name("sill-python-tools".into())
        .spawn(move || {
            let outcome = job(&cancel);
            if sender.send(outcome).is_ok() {
                repaint.request_repaint_of(viewport);
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(Pending {
        result,
        cancelled,
        committing,
    })
}

fn poll(job: &Pending) -> Option<Result<Outcome, String>> {
    match job.result.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Disconnected) => Some(Err(
            "The Python tool stopped unexpectedly. Try again.".into(),
        )),
        Err(TryRecvError::Empty) => None,
    }
}

fn relative_path(value: &str, allow_root: bool) -> io::Result<PathBuf> {
    let path = Path::new(value.trim());
    if allow_root && matches!(path.to_str(), Some("" | ".")) {
        return Ok(PathBuf::new());
    }
    if path.as_os_str().is_empty()
        || !path.components().all(|component| {
            matches!(component, Component::Normal(name)
            if !name.eq_ignore_ascii_case(".git") && !name.eq_ignore_ascii_case(".sill"))
        })
    {
        return Err(io::Error::other(
            "Enter a relative path inside the project outside its metadata folders.",
        ));
    }
    Ok(path.to_owned())
}

fn directory(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let folder = root.join(relative);
    if folder.canonicalize()? != folder || !folder.is_dir() {
        return Err(io::Error::other(
            "Choose a project folder that does not resolve through symbolic links.",
        ));
    }
    Ok(folder)
}

fn new_destination(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let parent = relative
        .parent()
        .ok_or_else(|| io::Error::other("Choose a new project path."))?;
    let target = directory(root, parent)?.join(
        relative
            .file_name()
            .ok_or_else(|| io::Error::other("Choose a name for the new path."))?,
    );
    match fs::symlink_metadata(&target) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists.", target.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(target),
        Err(error) => Err(error),
    }
}

pub(super) fn distribution_name(name: &str) -> String {
    let normalized = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>();
    let trimmed = normalized.trim_matches(['-', '_', '.']);
    if trimmed.is_empty() {
        "project".into()
    } else {
        trimmed.into()
    }
}

fn setup_preview(
    root: &Path,
    folder: &str,
    name: &str,
    version: &str,
    modules: &str,
) -> io::Result<Preview> {
    let folder = relative_path(folder, true)?;
    let relative = folder.join("setup.py");
    let target = new_destination(root, &relative)?;
    let cwd = target.parent().expect("checked target parent");
    let declarative = declarative_setup(cwd)?;
    let source = if declarative {
        "from setuptools import setup\n\nsetup()\n".into()
    } else {
        let src_layout =
            fs::symlink_metadata(cwd.join("src")).is_ok_and(|metadata| metadata.is_dir());
        setup_source(name, version, modules, src_layout)?
    };
    Ok(Preview::Setup {
        path: relative,
        source,
    })
}

fn declarative_setup(folder: &Path) -> io::Result<bool> {
    let path = folder.join("pyproject.toml");
    if let Some(text) = bounded_manifest(&path)? {
        let config: toml::Value = toml::from_str(&text).map_err(|error| {
            io::Error::other(format!(
                "Fix pyproject.toml before creating a setup script. {error}"
            ))
        })?;
        let backend = config
            .get("build-system")
            .and_then(|system| system.get("build-backend"))
            .and_then(toml::Value::as_str);
        if backend.is_some_and(|backend| {
            !matches!(
                backend,
                "setuptools.build_meta" | "setuptools.build_meta:__legacy__"
            )
        }) {
            return Err(io::Error::other(
                "This project uses a different build backend. Keep the existing pyproject.toml build configuration.",
            ));
        }
        if config.get("project").is_some()
            || config
                .get("tool")
                .is_some_and(|tool| tool.get("setuptools").is_some())
        {
            return Ok(true);
        }
    }
    Ok(
        bounded_manifest(&folder.join("setup.cfg"))?.is_some_and(|text| {
            text.lines()
                .any(|line| matches!(line.trim(), "[metadata]" | "[options]"))
        }),
    )
}

fn bounded_manifest(path: &Path) -> io::Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_GENERATED_BYTES as u64 => {}
        Ok(_) => {
            return Err(io::Error::other(format!(
                "Read a regular, bounded project manifest at {}.",
                path.display()
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let mut text = String::new();
    File::open(path)?
        .take(MAX_GENERATED_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > MAX_GENERATED_BYTES {
        return Err(io::Error::other(
            "The project manifest exceeded the source limit.",
        ));
    }
    Ok(Some(text))
}

fn setup_source(name: &str, version: &str, modules: &str, src_layout: bool) -> io::Result<String> {
    let is_end = |byte: u8| byte.is_ascii_alphanumeric();
    if name.len() > 128
        || !name.as_bytes().first().copied().is_some_and(is_end)
        || !name.as_bytes().last().copied().is_some_and(is_end)
        || !name
            .bytes()
            .all(|byte| is_end(byte) || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(io::Error::other(
            "Enter a distribution name using letters, digits, hyphens, underscores, or dots.",
        ));
    }
    if version.is_empty()
        || version.len() > 64
        || !version.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'!' | b'+' | b'-' | b'_')
        })
    {
        return Err(io::Error::other(
            "Enter a Python package version such as 0.1.0 or 0.1.0rc1.",
        ));
    }
    let modules: Vec<&str> = modules
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    if modules.len() > 32
        || modules.iter().any(|name| {
            !name
                .as_bytes()
                .first()
                .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
    {
        return Err(io::Error::other(
            "Enter up to 32 simple Python module names without file extensions.",
        ));
    }
    let py_string =
        |value: &str| serde_json::to_string(value).expect("a string is JSON serializable");
    let mut result = format!(
        "from setuptools import find_packages, setup\n\nsetup(\n    name={},\n    version={},\n",
        py_string(name),
        py_string(version)
    );
    if src_layout {
        result.push_str(
            "    package_dir={\"\": \"src\"},\n    packages=find_packages(where=\"src\"),\n",
        );
    } else {
        result.push_str("    packages=find_packages(),\n");
    }
    if !modules.is_empty() {
        let modules = modules
            .into_iter()
            .map(py_string)
            .collect::<Vec<_>>()
            .join(", ");
        result.push_str(&format!("    py_modules=[{modules}],\n"));
    }
    result.push_str(")\n");
    Ok(result)
}

fn validate_task(name: &str) -> Result<(), String> {
    if name.len() > 120
        || !name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err("Enter a setup.py task name such as egg_info or sdist.".into());
    }
    Ok(())
}

fn validate_setup(root: &Path, relative: &Path) -> io::Result<()> {
    let path = directory(root, relative)?.join("setup.py");
    if !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return Err(io::Error::other(
            "Choose a folder with a regular setup.py file.",
        ));
    }
    Ok(())
}

struct SphinxOptions {
    name: String,
    author: String,
    version: String,
    separate_dirs: bool,
}

fn sphinx_preview(
    root: &Path,
    folder: &str,
    mut config: RunConfig,
    options: SphinxOptions,
    cancel: &AtomicBool,
) -> Result<Preview, String> {
    if [&options.name, &options.author, &options.version]
        .into_iter()
        .any(|value| value.is_empty() || value.chars().any(char::is_control))
    {
        return Err("Enter the project name, author, and version.".into());
    }
    let relative = relative_path(folder, false).map_err(|error| error.to_string())?;
    let target = new_destination(root, &relative).map_err(|error| error.to_string())?;
    let parent = target.parent().expect("checked destination");
    let staging = tempfile::Builder::new()
        .prefix(".sill-sphinx-")
        .tempdir_in(parent)
        .map_err(|error| error.to_string())?;
    let staged = staging.path().join("docs");
    config.args = vec![
        "-I".into(),
        "-m".into(),
        "sphinx.cmd.quickstart".into(),
        "--quiet".into(),
        if options.separate_dirs {
            "--sep".into()
        } else {
            "--no-sep".into()
        },
        format!("--project={}", options.name),
        format!("--author={}", options.author),
        format!("-v={}", options.version),
        staged
            .to_str()
            .ok_or("Sphinx needs a UTF-8 staging path.")?
            .into(),
    ];
    run_for_output(root, &config, cancel).map_err(|error| {
        format!("Couldn’t run Sphinx Quickstart. Use a project interpreter with Sphinx installed. {error}")
    })?;
    let files = scaffold_files(&staged).map_err(|error| error.to_string())?;
    if !files
        .iter()
        .any(|(path, _)| path == Path::new("source/index.rst") || path == Path::new("index.rst"))
    {
        return Err("Sphinx did not produce an index.rst document.".into());
    }
    Ok(Preview::Sphinx {
        folder: relative,
        staging,
        files,
    })
}

fn scaffold_files(staged: &Path) -> io::Result<Vec<(PathBuf, String)>> {
    if !fs::symlink_metadata(staged)?.is_dir() || staged.canonicalize()? != staged {
        return Err(io::Error::other(
            "Review a regular staged documentation folder.",
        ));
    }
    let mut remaining = MAX_GENERATED_ENTRIES;
    let mut bytes_remaining = MAX_GENERATED_BYTES;
    let mut pending = vec![staged.to_owned()];
    let mut files = Vec::new();
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder)? {
            remaining = remaining
                .checked_sub(1)
                .ok_or_else(|| io::Error::other("Sphinx generated too many entries to review."))?;
            let entry = entry?;
            if [".git", ".sill"]
                .into_iter()
                .any(|name| entry.file_name().eq_ignore_ascii_case(name))
            {
                return Err(io::Error::other(
                    "Sphinx generated a project metadata path.",
                ));
            }
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                let mut source = String::new();
                File::open(&path)?
                    .take(bytes_remaining as u64 + 1)
                    .read_to_string(&mut source)?;
                bytes_remaining = bytes_remaining.checked_sub(source.len()).ok_or_else(|| {
                    io::Error::other("Sphinx generated too much source to review.")
                })?;
                let relative = path
                    .strip_prefix(staged)
                    .map_err(io::Error::other)?
                    .to_owned();
                files.push((relative, source));
            } else {
                return Err(io::Error::other(
                    "Sphinx generated a link or other special file.",
                ));
            }
        }
    }
    files.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
    Ok(files)
}

fn run_for_output(root: &Path, config: &RunConfig, cancel: &AtomicBool) -> io::Result<String> {
    let mut runner = Runner::default();
    runner.start(root, config)?;
    let expires = Instant::now() + Duration::from_secs(30);
    while runner.is_running() {
        if cancel.load(Ordering::Relaxed) {
            runner.stop();
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "The command was cancelled.",
            ));
        }
        if Instant::now() >= expires {
            runner.stop();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The command timed out.",
            ));
        }
        runner.poll();
        if runner.is_running() {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    if runner.state() == TaskState::Succeeded {
        return Ok(runner.output().to_owned());
    }
    let output: String = runner.output().trim().chars().take(1800).collect();
    Err(io::Error::other(if output.is_empty() {
        runner.status().to_owned()
    } else {
        format!("{}\n{output}", runner.status())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_review_preserves_setuptools_metadata_and_refuses_existing_file() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        fs::write(
            root.join("pyproject.toml"),
            "[build-system]\nbuild-backend='setuptools.build_meta'\n[project]\nname='existing'\n",
        )?;
        let preview = setup_preview(&root, ".", "", "", "")?;
        assert!(!root.join("setup.py").exists());
        assert!(matches!(preview.apply(&root)?, Outcome::Created { .. }));
        assert_eq!(
            fs::read_to_string(root.join("setup.py"))?,
            "from setuptools import setup\n\nsetup()\n",
        );
        assert_eq!(
            preview.apply(&root).err().unwrap().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(setup_preview(&root, ".", "new-name", "1.0", "").is_err());
        Ok(())
    }

    #[test]
    fn setup_generation_scopes_paths_and_preserves_a_src_layout() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        fs::create_dir(root.join("src"))?;
        fs::write(root.join("setup.cfg"), "[flake8]\nmax-line-length = 100\n")?;
        let Preview::Setup { path, source } =
            setup_preview(&root, ".", "example", "1.0rc1", "helper, model")?
        else {
            panic!("expected setup.py preview");
        };
        assert_eq!(path, Path::new("setup.py"));
        assert!(source.contains(r#"    packages=find_packages(where="src"),"#));
        assert!(source.contains(r#"    py_modules=["helper", "model"],"#));
        assert!(setup_preview(&root, "../other", "example", "1.0", "").is_err());
        assert!(setup_preview(&root, ".", "invalid' name", "1.0", "").is_err());
        assert!(validate_task("--some-option").is_err());
        assert!(validate_task("bdist_wheel").is_ok());
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn sphinx_review_does_not_replace_a_directory_that_appears_before_apply() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let staging = tempfile::tempdir_in(&root)?;
        let staged = staging.path().join("docs");
        fs::create_dir_all(staged.join("source"))?;
        fs::write(staged.join("source/index.rst"), "Example\n=======\n")?;
        let preview = Preview::Sphinx {
            folder: PathBuf::from("docs"),
            files: scaffold_files(&staged)?,
            staging,
        };
        assert!(!root.join("docs").exists());

        fs::write(staged.join("source/index.rst"), "Changed")?;
        assert!(preview.apply(&root).is_err());
        assert!(!root.join("docs").exists());

        fs::write(staged.join("source/index.rst"), "Example\n=======\n")?;
        fs::create_dir(root.join("docs"))?;
        assert_eq!(
            preview.apply(&root).err().unwrap().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read_dir(root.join("docs"))?.count(), 0);

        fs::remove_dir(root.join("docs"))?;
        assert!(matches!(
            preview.apply(&root)?,
            Outcome::Created { preferred: Some(path), .. } if path == root.join("docs/source/index.rst")
        ));
        assert_eq!(
            fs::read_to_string(root.join("docs/source/index.rst"))?,
            "Example\n=======\n"
        );
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn quickstart_runs_the_project_interpreter_with_literal_scaffold_options()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let interpreter = root.join("python fixture");
        fs::write(
            &interpreter,
            r#"#!/bin/sh
set -eu
[ "$1" = '-I' ] && [ "$2" = '-m' ] && [ "$3" = 'sphinx.cmd.quickstart' ] || exit 2
[ "$4" = '--quiet' ] && [ "$5" = '--sep' ] || exit 3
[ "$6" = '--project=Example project' ] && [ "$7" = '--author=Example author' ] || exit 4
[ "$8" = '-v=2.0' ] || exit 5
mkdir -p "$9/source"
printf 'Example\n=======\n' > "$9/source/index.rst"
printf "version = '2.0'\n" > "$9/source/conf.py"
"#,
        )?;
        fs::set_permissions(&interpreter, fs::Permissions::from_mode(0o755))?;
        let config = RunConfig {
            name: "Sphinx Quickstart".into(),
            cwd: PathBuf::from("."),
            program: interpreter.to_str().unwrap().into(),
            args: vec![],
            env: Default::default(),
            kind: RunKind::Run,
            env_files: Vec::new(),
            inherit_env: true,
        };
        let preview = sphinx_preview(
            &root,
            "docs",
            config,
            SphinxOptions {
                name: "Example project".into(),
                author: "Example author".into(),
                version: "2.0".into(),
                separate_dirs: true,
            },
            &AtomicBool::new(false),
        )?;
        assert!(!root.join("docs").exists());
        preview.apply(&root)?;
        assert_eq!(
            fs::read_to_string(root.join("docs/source/conf.py"))?,
            "version = '2.0'\n"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires Python"]
    fn setup_task_runner_uses_working_directory_and_literal_arguments() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let package = root.join("app");
        fs::create_dir(&package)?;
        fs::write(
            package.join("setup.py"),
            "import os, sys\nprint(os.path.basename(os.getcwd()))\nprint(repr(sys.argv[1:]))\n",
        )?;
        let config = RunConfig {
            name: "Run setup.py Task".into(),
            kind: RunKind::Run,
            program: python::SYSTEM_PYTHON.into(),
            args: vec![
                "-u".into(),
                "setup.py".into(),
                "check".into(),
                "--sample=contains spaces".into(),
            ],
            cwd: PathBuf::from("app"),
            env: Default::default(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        validate_setup(&root, &config.cwd)?;
        let output = run_for_output(&root, &config, &AtomicBool::new(false))?;
        assert!(output.contains("app\n"));
        assert!(output.contains("['check', '--sample=contains spaces']"));
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "requires Sphinx in SILL_SPHINX_TEST_PYTHON or the default Python interpreter"]
    fn real_sphinx_generates_a_reviewed_scaffold() -> Result<(), Box<dyn std::error::Error>> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let config = RunConfig {
            name: "Sphinx Quickstart".into(),
            cwd: PathBuf::from("."),
            program: std::env::var("SILL_SPHINX_TEST_PYTHON")
                .unwrap_or_else(|_| python::SYSTEM_PYTHON.into()),
            args: vec![],
            env: Default::default(),
            kind: RunKind::Run,
            env_files: Vec::new(),
            inherit_env: true,
        };
        let preview = sphinx_preview(
            &root,
            "docs",
            config,
            SphinxOptions {
                name: "Example project".into(),
                author: "Example author".into(),
                version: "2.0".into(),
                separate_dirs: true,
            },
            &AtomicBool::new(false),
        )?;
        assert!(!root.join("docs").exists());
        preview.apply(&root)?;
        let config = fs::read_to_string(root.join("docs/source/conf.py"))?;
        assert!(config.contains("Example project"));
        assert!(config.contains("2.0"));
        Ok(())
    }
}
