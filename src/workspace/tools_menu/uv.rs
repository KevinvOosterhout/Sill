use super::Workspace;
use crate::{
    runner::{RunConfig, RunKind, Runner, TaskState},
    theme::{self, dialog},
};
use eframe::egui;
use serde::Deserialize;
use std::{
    fs::{self, File},
    io,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

#[derive(Default)]
pub(super) struct State {
    form: Option<Form>,
}

struct Form {
    input: Input,
    preparation: Option<(Operation, Receiver<io::Result<RunConfig>>)>,
    reading_members: bool,
    members: Vec<Member>,
    runner: Runner,
    error: Option<String>,
    changed: bool,
}

#[derive(Clone, Default)]
struct Input {
    directory: String,
    requirement: String,
    project_name: String,
    python: String,
    dev: bool,
    workspace_member: bool,
    all_members: bool,
}

#[derive(Clone, Copy)]
enum Operation {
    Initialize,
    Sync,
    SyncLocked,
    Tree,
    Members,
    Add,
    Remove,
}

impl Operation {
    fn config(self, root: &Path, input: &Input) -> io::Result<RunConfig> {
        let directory = if matches!(self, Self::Members) {
            Path::new(".")
        } else {
            Path::new(input.directory.trim())
        };
        let cwd = folder(root, directory, matches!(self, Self::Initialize))?;
        let initial_path = (!cwd.is_dir()).then_some(cwd.as_path());
        if !matches!(self, Self::Initialize) || input.workspace_member {
            check_workspace_boundaries(root, &cwd)?;
        }
        let manifest = cwd.join("pyproject.toml");
        match std::fs::symlink_metadata(&manifest) {
            Ok(_) if matches!(self, Self::Initialize) => {
                return Err(io::Error::other(
                    "This folder already contains pyproject.toml.",
                ));
            }
            Ok(metadata) if !metadata.is_file() || metadata.is_symlink() => {
                return Err(io::Error::other(
                    "Choose a project with a regular pyproject.toml.",
                ));
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && matches!(self, Self::Initialize) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(io::Error::other(
                    "Initialize this folder or choose a folder with pyproject.toml.",
                ));
            }
            Err(error) => return Err(error),
            Ok(_) => {}
        }

        let mut args = Vec::new();
        let name = match self {
            Self::Initialize => {
                args.extend(["init", "--bare", "--vcs", "none", "--name"].map(str::to_owned));
                let name = if input.project_name.trim().is_empty() {
                    super::python_tools::distribution_name(
                        cwd.file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("project"),
                    )
                } else {
                    input.project_name.trim().into()
                };
                args.push(name);
                if !input.workspace_member || cwd == root {
                    args.push("--no-workspace".into());
                } else if !root.join("pyproject.toml").is_file() {
                    return Err(io::Error::other(
                        "Initialize the project root before adding a workspace member.",
                    ));
                }
                if !input.python.trim().is_empty() {
                    args.extend(["--python".into(), input.python.trim().into()]);
                }
                if let Some(path) = initial_path {
                    args.push(
                        path.to_str()
                            .ok_or_else(|| io::Error::other("Choose a UTF-8 path."))?
                            .into(),
                    );
                }
                "Initialize uv project"
            }
            Self::Sync | Self::SyncLocked => {
                args.extend(["sync", "--inexact"].map(str::to_owned));
                if matches!(self, Self::SyncLocked) {
                    args.push("--locked".into());
                }
                if !input.python.trim().is_empty() {
                    args.extend(["--python".into(), input.python.trim().into()]);
                }
                if cwd == root && input.all_members {
                    args.push("--all-packages".into());
                } else if cwd != root
                    && let Some(name) = project_name(&manifest)?
                {
                    args.extend(["--package".into(), name]);
                }
                "Sync uv environment"
            }
            Self::Tree => {
                args.extend(["tree", "--frozen"].map(str::to_owned));
                if cwd != root
                    && let Some(name) = project_name(&manifest)?
                {
                    args.extend(["--package".into(), name]);
                }
                "Read locked dependencies"
            }
            Self::Members => {
                args.extend(["--quiet", "workspace", "metadata", "--frozen"].map(str::to_owned));
                "Read uv workspace members"
            }
            Self::Add | Self::Remove => {
                let requirement = input.requirement.trim();
                if requirement.is_empty()
                    || requirement.starts_with('-')
                    || requirement.chars().any(char::is_control)
                {
                    return Err(io::Error::other(
                        "Enter a package name or a PEP 508 requirement.",
                    ));
                }
                let (command, name) = if matches!(self, Self::Add) {
                    ("add", "Add uv dependency")
                } else {
                    ("remove", "Remove uv dependency")
                };
                args.push(command.into());
                if input.dev {
                    args.push("--dev".into());
                }
                args.extend(["--".into(), requirement.into()]);
                name
            }
        };
        Ok(RunConfig {
            name: name.into(),
            kind: RunKind::Run,
            program: "uv".into(),
            args,
            cwd: if initial_path.is_some() {
                root.to_owned()
            } else {
                cwd
            },
            env: Default::default(),
            env_files: Vec::new(),
            inherit_env: true,
        })
    }

    fn reads_only(self) -> bool {
        matches!(self, Self::Tree | Self::Members)
    }
}

impl State {
    pub(super) fn open(&mut self, root: &Path, active: Option<&Path>) {
        if self.form.is_some() {
            return;
        }
        let directory = active
            .and_then(Path::parent)
            .into_iter()
            .flat_map(Path::ancestors)
            .take_while(|path| path.starts_with(root))
            .find(|path| path.join("pyproject.toml").is_file())
            .and_then(|path| path.strip_prefix(root).ok())
            .filter(|path| !path.as_os_str().is_empty())
            .map_or_else(|| ".".into(), |path| path.display().to_string());
        self.form = Some(Form {
            input: Input {
                directory,
                ..Input::default()
            },
            preparation: None,
            reading_members: false,
            members: Vec::new(),
            runner: Runner::default(),
            error: None,
            changed: false,
        });
    }

    pub(super) fn prefill_requirement(&mut self, name: String) {
        if let Some(form) = self.form.as_mut().filter(|form| !form.working()) {
            form.input.requirement = name;
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.form.is_some()
    }

    pub(super) fn working(&self) -> bool {
        self.form.as_ref().is_some_and(Form::working)
    }
}

impl Form {
    fn working(&self) -> bool {
        self.preparation.is_some() || self.runner.is_running()
    }

    fn prepare(
        &mut self,
        root: &Path,
        operation: Operation,
        ctx: &egui::Context,
    ) -> io::Result<()> {
        let input = self.input.clone();
        let root = root.to_owned();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let (send, receive) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("prepare uv operation".into())
            .spawn(move || {
                if send.send(operation.config(&root, &input)).is_ok() {
                    ctx.request_repaint_of(viewport);
                }
            })?;
        self.preparation = Some((operation, receive));
        Ok(())
    }

    fn poll_start(&mut self, root: &Path) {
        let Some((action, result)) = &self.preparation else {
            return;
        };
        let result = match result.try_recv() {
            Ok(result) => result.and_then(|config| self.runner.start(root, &config)),
            Err(TryRecvError::Disconnected) => Err(io::Error::other("uv preparation stopped.")),
            Err(TryRecvError::Empty) => return,
        };
        self.error = result.as_ref().err().map(|error| {
            format!("Couldn’t start uv. {error} Verify the folder and that uv is on PATH.")
        });
        self.changed = result.is_ok() && !action.reads_only();
        self.reading_members = result.is_ok() && matches!(action, Operation::Members);
        self.preparation = None;
    }
}

impl Workspace {
    pub(super) fn python_import_at_caret(&self) -> Option<&str> {
        let doc = self.editor.active_document()?;
        if !doc.path.starts_with(&self.project.root)
            || doc.path.extension().is_none_or(|ext| ext != "py")
        {
            return None;
        }
        let caret = doc.selection.end.offset(&doc.text)?;
        let text = &doc.text[..caret];
        let start = text.rfind('\n').map_or(0, |offset| offset + 1);
        let end = doc.text[caret..]
            .find('\n')
            .map_or(doc.text.len(), |offset| caret + offset);
        let mut words = doc.text[start..end].split_whitespace();
        if !matches!(words.next()?, "import" | "from") {
            return None;
        }
        let name = words.next()?.split(['.', ',']).next()?;
        (name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
            && name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_'))
        .then_some(name)
    }

    pub(super) fn uv_ui(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.tools_menu.uv.form.take() else {
            return;
        };
        form.runner.poll();
        form.poll_start(&self.project.root);
        let running = form.working();
        if !running && std::mem::take(&mut form.reading_members) {
            match parse_members(&self.project.root, form.runner.output()) {
                Ok(members) if form.runner.state() == TaskState::Succeeded => form.members = members,
                _ => form.error = Some("Couldn’t load workspace members. Sync the workspace to create uv.lock and use a uv version that supports workspace metadata.".into()),
            }
        }
        if !running && std::mem::take(&mut form.changed) {
            if form.runner.state() != TaskState::Succeeded {
                form.error = Some("The command did not finish successfully. Review its output and inspect pyproject.toml and uv.lock before retrying.".into());
            }
            form.members.clear();
            self.refresh();
        }
        let title = "uv Project and Dependencies";
        let response = dialog::show(ctx, egui::Id::new("uv-project"), 625.0, |ui| {
            let close = dialog::header(ui, title);
            let mut action = None;
            ui.add_enabled_ui(!running, |ui| {
                field(ui, "Project or member folder", &mut form.input.directory);
                if !form.members.is_empty() {
                    egui::ComboBox::from_id_salt("uv-workspace-member")
                        .selected_text("Choose workspace member")
                        .show_ui(ui, |ui| {
                            for member in &form.members {
                                let path = member.path.to_string_lossy();
                                if ui
                                    .selectable_label(form.input.directory == path, &member.name)
                                    .clicked()
                                {
                                    form.input.directory = path.into_owned();
                                }
                            }
                        });
                }
                field(
                    ui,
                    "Name for initialization (optional)",
                    &mut form.input.project_name,
                );
                field(
                    ui,
                    "Python version or executable (optional)",
                    &mut form.input.python,
                );
                if form.input.directory.trim() != "." {
                    ui.checkbox(
                        &mut form.input.workspace_member,
                        "Initialize as a workspace member",
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    for (label, operation) in [
                        ("Initialize", Operation::Initialize),
                        ("Sync", Operation::Sync),
                        ("Sync Locked", Operation::SyncLocked),
                        ("Dependency Tree", Operation::Tree),
                        ("Workspace Members", Operation::Members),
                    ] {
                        if ui.add(theme::quiet_button(label)).clicked() {
                            action = Some(operation);
                        }
                    }
                });
                ui.separator();
                field(ui, "Dependency", &mut form.input.requirement);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut form.input.dev, "Development dependency");
                    if ui.add(theme::quiet_button("Add")).clicked() {
                        action = Some(Operation::Add);
                    }
                    if ui.add(theme::quiet_button("Remove")).clicked() {
                        action = Some(Operation::Remove);
                    }
                });
            });
            if running
                && ui.add(theme::quiet_button("Stop")).clicked()
                && form.preparation.take().is_none()
            {
                form.runner.stop();
            }
            if form.preparation.is_some() {
                ui.weak("Preparing uv operation…");
            } else {
                ui.weak(form.runner.status());
            }
            if let Some(error) = &form.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            egui::ScrollArea::both().max_height(225.0).show(ui, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(form.runner.output()).monospace())
                        .selectable(true),
                );
            });
            (close, action)
        });
        if !running && (response.inner.0 || response.should_close()) {
            self.editor.focus();
            return;
        }
        if let Some(action) = response.inner.1 {
            let root = &self.project.root;
            let result = if !action.reads_only()
                && self.editor.documents().iter().any(|document| {
                    document
                        .path
                        .file_name()
                        .is_some_and(|name| name == "pyproject.toml" || name == "uv.lock")
                        && self.editor.resource_is_dirty(&document.path)
                }) {
                Err(io::Error::other(
                    "Save Python manifests and lockfiles before applying uv changes.",
                ))
            } else {
                form.prepare(root, action, ctx)
            };
            form.error = result.as_ref().err().map(|error| {
                format!("Couldn’t start uv. {error} Verify the folder and that uv is on PATH.")
            });
        }
        if form.runner.is_running() {
            ctx.request_repaint_after(Duration::from_millis(45));
        }
        self.tools_menu.uv.form = Some(form);
    }
}

fn folder(root: &Path, relative: &Path, create: bool) -> io::Result<PathBuf> {
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return Err(io::Error::other("Enter a folder inside this project."));
    }
    let path = root.join(relative.components().collect::<PathBuf>());
    let path = if relative == Path::new(".") {
        root.to_owned()
    } else {
        path
    };
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(resolved) if resolved == ancestor && ancestor.is_dir() => return Ok(path),
            Ok(_) => {
                return Err(io::Error::other(
                    "Choose a regular folder inside this project.",
                ));
            }
            Err(error)
                if create
                    && error.kind() == io::ErrorKind::NotFound
                    && fs::symlink_metadata(ancestor)
                        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound) => {}
            Err(error) => return Err(error),
        }
        if ancestor == root {
            break;
        }
    }
    Err(io::Error::other("Choose a folder inside this project."))
}

fn read_project(path: &Path) -> io::Result<Option<toml::Table>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut text = String::new();
    let limit = 512 * 1024;
    (&mut file).take(limit + 1).read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(io::Error::other("The Python manifest exceeds 512 KiB."));
    }
    text.parse().map(Some).map_err(io::Error::other)
}

fn project_name(path: &Path) -> io::Result<Option<String>> {
    Ok(read_project(path)?
        .as_ref()
        .and_then(|manifest| manifest.get("project"))
        .and_then(|project| project.get("name"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned))
}

fn check_workspace_boundaries(root: &Path, directory: &Path) -> io::Result<()> {
    for parent in directory
        .ancestors()
        .take_while(|path| path.starts_with(root))
    {
        if ["pyproject.toml", "uv.lock"].iter().any(|name| {
            fs::symlink_metadata(parent.join(name)).is_ok_and(|metadata| metadata.is_symlink())
        }) {
            return Err(io::Error::other(
                "A Python manifest or lockfile is a symbolic link. Open the owning project to edit it.",
            ));
        }
        if parent.join("uv.lock").is_file() {
            return Ok(());
        }
    }
    for parent in root.ancestors().skip(1) {
        if let Ok(Some(manifest)) = read_project(&parent.join("pyproject.toml"))
            && manifest
                .get("tool")
                .and_then(|tool| tool.get("uv"))
                .and_then(|uv| uv.get("workspace"))
                .is_some()
        {
            return Err(io::Error::other(
                "This folder is inside an enclosing uv workspace. Open that workspace folder in Sill to manage its dependencies.",
            ));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Member {
    name: String,
    path: PathBuf,
}

fn parse_members(root: &Path, output: &str) -> io::Result<Vec<Member>> {
    #[derive(Deserialize)]
    struct Metadata {
        workspace_root: PathBuf,
        members: Vec<Member>,
    }
    let metadata: Metadata = serde_json::from_str(output).map_err(io::Error::other)?;
    if metadata.workspace_root != root {
        return Err(io::Error::other(
            "The uv workspace root differs from this project.",
        ));
    }
    Ok(metadata
        .members
        .into_iter()
        .filter_map(|member| {
            let path = member.path.strip_prefix(root).ok()?;
            let path = if path.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                path.to_owned()
            };
            Some(Member {
                name: member.name,
                path,
            })
        })
        .collect())
}

fn field(ui: &mut egui::Ui, caption: &str, value: &mut String) {
    let label = ui.label(caption);
    ui.add(
        theme::text_field(value)
            .desired_width(f32::INFINITY)
            .char_limit(320),
    )
    .labelled_by(label.id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires uv, Python 3.13, and pytest in the configured uv cache"]
    fn real_uv_initializes_a_workspace_and_manages_member_dependencies() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let mut state = State::default();
        state.open(&root, None);
        let mut input = state.form.expect("opened uv form").input;
        input.python = "3.13".into();
        let run = |operation: Operation, input: &Input| -> io::Result<String> {
            let config = operation.config(&root, input)?;
            let mut command = std::process::Command::new(config.program);
            #[cfg(target_os = "macos")]
            crate::runner::add_macos_tool_paths(&mut command);
            let output = command
                .current_dir(config.cwd)
                .env("UV_OFFLINE", "1")
                .args(config.args)
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        };
        run(Operation::Initialize, &input)?;
        input.directory = "packages/member".into();
        input.workspace_member = true;
        run(Operation::Initialize, &input)?;
        input.requirement = "pytest".into();
        input.dev = true;
        run(Operation::Add, &input)?;
        assert!(
            fs::read_to_string(root.join("packages/member/pyproject.toml"))?.contains("pytest")
        );
        assert!(fs::read_to_string(root.join("uv.lock"))?.contains("pytest"));
        run(Operation::SyncLocked, &input)?;
        let metadata = run(Operation::Members, &input)?;
        let members = parse_members(&root, &metadata)?;
        assert!(
            members
                .iter()
                .any(|member| member.path == Path::new("packages/member"))
        );
        run(Operation::Remove, &input)?;
        assert!(
            !fs::read_to_string(root.join("packages/member/pyproject.toml"))?.contains("pytest")
        );
        Ok(())
    }
}
