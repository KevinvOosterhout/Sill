use crate::{
    runner::RunConfig,
    theme::{self, dialog},
};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

const MAX_TARGETS: usize = 32;
const MAX_BYTES: u64 = 128 * 1024;

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
enum Kind {
    #[default]
    Ssh,
    Docker,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Ssh => "SSH",
            Self::Docker => "Docker",
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Target {
    name: String,
    kind: Kind,
    host: String,
    context: String,
    directory: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Stored {
    targets: Vec<Target>,
    active: Option<String>,
}

struct Snapshot {
    settings: Stored,
    bytes: Option<Vec<u8>>,
}

struct Dialog {
    settings: Stored,
    selection: Option<usize>,
}

pub(super) struct State {
    root: PathBuf,
    loaded: Option<Snapshot>,
    pending: Option<Receiver<Result<Snapshot, String>>>,
    dialog: Option<Dialog>,
    writing: bool,
    error: Option<String>,
}

pub(in crate::workspace) struct Invocation {
    pub(in crate::workspace) config: RunConfig,
    pub(in crate::workspace) script: Option<String>,
}

impl State {
    pub(super) fn new(root: &Path) -> Self {
        let mut state = Self {
            root: root.into(),
            loaded: None,
            pending: None,
            dialog: None,
            writing: false,
            error: None,
        };
        if settings_path(root).is_ok_and(|path| {
            fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        }) {
            state.loaded = Some(Snapshot {
                settings: Stored::default(),
                bytes: None,
            });
        } else {
            state.load();
        }
        state
    }

    fn load(&mut self) {
        let root = self.root.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        match std::thread::Builder::new()
            .name("sill-run-targets-load".into())
            .spawn(move || {
                let _ = sender.send(read(&root).map_err(|error| error.to_string()));
            }) {
            Ok(_) => self.pending = Some(receiver),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    pub(super) fn open(&mut self) {
        self.poll();
        self.dialog = Some(Dialog {
            settings: self
                .loaded
                .as_ref()
                .map(|loaded| loaded.settings.clone())
                .unwrap_or_default(),
            selection: None,
        });
    }

    pub(super) fn is_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub(super) fn committing(&self) -> bool {
        self.writing
    }

    fn poll(&mut self) {
        let Some(result) = self
            .pending
            .as_ref()
            .and_then(|pending| match pending.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err("The run-target settings worker stopped.".into()))
                }
                Err(TryRecvError::Empty) => None,
            })
        else {
            return;
        };
        self.pending = None;
        let writing = std::mem::take(&mut self.writing);
        match result {
            Ok(loaded) => {
                if writing {
                    self.dialog = None;
                } else if let Some(dialog) = &mut self.dialog {
                    dialog.settings = loaded.settings.clone();
                    dialog.selection = None;
                }
                self.loaded = Some(loaded);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub(super) fn for_run(&mut self, config: &RunConfig) -> Result<Option<Invocation>, String> {
        self.poll();
        let loaded = self.loaded.as_ref().ok_or_else(|| {
            self.error
                .clone()
                .unwrap_or_else(|| "Run targets are loading. Try the configuration again.".into())
        })?;
        let Some(name) = &loaded.settings.active else {
            return Ok(None);
        };
        loaded
            .settings
            .targets
            .iter()
            .find(|target| &target.name == name)
            .ok_or_else(|| "The selected run target no longer exists.".into())
            .and_then(|target| invocation(&self.root, config, target).map(Some))
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context) {
        self.poll();
        let Some(form) = &mut self.dialog else { return };
        let busy = self.pending.is_some();
        if busy {
            ctx.request_repaint_after(Duration::from_millis(45));
        }
        let response = dialog::show(ctx, egui::Id::new("workspace-run-targets"), 610.0, |ui| {
            let close = ui
                .add_enabled_ui(!self.writing, |ui| dialog::header(ui, "Manage Run Targets"))
                .inner;
            if busy {
                ui.spinner();
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            let mut save = false;
            let mut reload = false;
            ui.add_enabled_ui(!busy, |ui| {
                ui.label("The selected target is used by standalone Run configurations. Project files and dependencies must already be present on the target.");
                let active = form.settings.active.as_deref().unwrap_or("Local");
                egui::ComboBox::from_id_salt("active-run-target").selected_text(active).show_ui(ui, |ui| {
                    ui.selectable_value(&mut form.settings.active, None, "Local");
                    for target in &form.settings.targets {
                        if !target.name.trim().is_empty() {
                            ui.selectable_value(&mut form.settings.active, Some(target.name.clone()), &target.name);
                        }
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                    for (index, target) in form.settings.targets.iter().enumerate() {
                        ui.selectable_value(&mut form.selection, Some(index), format!("{} · {}", target.kind.label(), target.name));
                    }
                });
                ui.horizontal(|ui| {
                    if ui.add_enabled(form.settings.targets.len() < MAX_TARGETS, egui::Button::new("Add Target")).clicked() {
                        form.settings.targets.push(Target::default());
                        form.selection = Some(form.settings.targets.len() - 1);
                    }
                    if ui.add_enabled(form.selection.is_some(), egui::Button::new("Remove")).clicked()
                        && let Some(index) = form.selection.take()
                    {
                        let removed = form.settings.targets.remove(index);
                        if form.settings.active.as_deref() == Some(&removed.name) { form.settings.active = None; }
                    }
                });
                if let Some(target) = form.selection.and_then(|index| form.settings.targets.get_mut(index)) {
                    let before = target.name.clone();
                    ui.add(theme::text_field(&mut target.name).hint_text("Name").char_limit(80).desired_width(f32::INFINITY));
                    if form.settings.active.as_deref() == Some(before.as_str()) { form.settings.active = Some(target.name.clone()); }
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut target.kind, Kind::Ssh, "SSH");
                        ui.selectable_value(&mut target.kind, Kind::Docker, "Docker");
                    });
                    let label = if target.kind == Kind::Ssh { "SSH host or user@host" } else { "Running container name or ID" };
                    ui.add(theme::text_field(&mut target.host).hint_text(label).char_limit(200).desired_width(f32::INFINITY));
                    if target.kind == Kind::Docker {
                        ui.add(theme::text_field(&mut target.context).hint_text("Docker context (optional)").char_limit(100).desired_width(f32::INFINITY));
                    }
                    ui.add(theme::text_field(&mut target.directory).hint_text("Absolute project directory on target").char_limit(2048).desired_width(f32::INFINITY));
                }
                dialog::footer(ui, |ui| {
                    save = theme::primary_action(ui, self.loaded.is_some(), "Save Targets").clicked();
                    reload = ui.button("Reload Targets").clicked();
                });
            });
            (close, save, reload)
        });
        if !self.writing && (response.inner.0 || response.should_close()) {
            self.dialog = None;
        } else if response.inner.2 {
            self.load();
        } else if response.inner.1
            && let Some(loaded) = &self.loaded
        {
            let settings = form.settings.clone();
            let bytes = loaded.bytes.clone();
            if let Err(error) = validate(&settings) {
                self.error = Some(error);
                return;
            }
            let root = self.root.clone();
            let repaint = ctx.clone();
            let viewport = ctx.viewport_id();
            let (sender, receiver) = mpsc::sync_channel(1);
            let worker = std::thread::Builder::new()
                .name("sill-run-targets-save".into())
                .spawn(move || {
                    let _ = sender.send(
                        persist(&root, settings, bytes.as_deref())
                            .map_err(|error| error.to_string()),
                    );
                    repaint.request_repaint_of(viewport);
                });
            match worker {
                Ok(_) => {
                    self.writing = true;
                    self.pending = Some(receiver);
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }
}

fn settings_path(root: &Path) -> io::Result<PathBuf> {
    let dir = root.join(".sill");
    match fs::symlink_metadata(&dir) {
        Ok(info) if info.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::other(
                "The .sill settings folder must be a regular directory.",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(dir.join("run-targets.json"))
}

fn current(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() && info.len() <= MAX_BYTES => {
            let mut contents = Vec::new();
            File::open(path)?
                .take(MAX_BYTES + 1)
                .read_to_end(&mut contents)?;
            if contents.len() as u64 > MAX_BYTES {
                return Err(io::Error::other("The run target file is too large."));
            }
            Ok(Some(contents))
        }
        Ok(_) => Err(io::Error::other(
            "The run target file is not a regular settings file.",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read(root: &Path) -> io::Result<Snapshot> {
    let bytes = current(&settings_path(root)?)?;
    let settings = bytes
        .as_deref()
        .map(serde_json::from_slice)
        .transpose()
        .map_err(io::Error::other)?
        .unwrap_or_default();
    validate(&settings).map_err(io::Error::other)?;
    Ok(Snapshot { settings, bytes })
}

fn persist(root: &Path, settings: Stored, expected: Option<&[u8]>) -> io::Result<Snapshot> {
    let path = settings_path(root)?;
    let parent = path.parent().expect("settings parent");
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let mut bytes = serde_json::to_vec_pretty(&settings).map_err(io::Error::other)?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::other("The run target settings exceed 128 KiB."));
    }
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    if current(&settings_path(root)?)?.as_deref() != expected {
        return Err(io::Error::other(
            "Run targets changed on disk. Reload targets before saving.",
        ));
    }
    if expected.is_some() {
        temporary.persist(&path).map_err(|error| error.error)?;
    } else {
        temporary
            .persist_noclobber(&path)
            .map_err(|error| error.error)?;
    }
    Ok(Snapshot {
        settings,
        bytes: Some(bytes),
    })
}

fn validate(settings: &Stored) -> Result<(), String> {
    if settings.targets.len() > MAX_TARGETS {
        return Err("Use at most 32 run targets.".into());
    }
    let mut names = BTreeSet::new();
    for target in &settings.targets {
        if target.name.trim().is_empty()
            || target.name.trim() != target.name
            || target.name.chars().any(char::is_control)
            || target.name.eq_ignore_ascii_case("local")
            || !names.insert(&target.name)
        {
            return Err("Use distinct nonempty target names. Local is reserved.".into());
        }
        let punct = if target.kind == Kind::Ssh {
            "@._-:[]"
        } else {
            "._-"
        };
        if !identifier(&target.host, punct)
            || (!target.context.is_empty() && !identifier(&target.context, "._-"))
        {
            return Err(format!(
                "Check the host, container identifier, or context for {}.",
                target.name
            ));
        }
        if !target.directory.starts_with('/')
            || target.directory.contains('\\')
            || target.directory.chars().any(char::is_control)
            || target
                .directory
                .split('/')
                .any(|part| matches!(part, ".." | "."))
        {
            return Err(format!(
                "Enter an absolute Linux project path for {}.",
                target.name
            ));
        }
    }
    if settings
        .active
        .as_ref()
        .is_some_and(|active| !names.contains(active))
    {
        return Err("Choose an existing active target.".into());
    }
    Ok(())
}

fn identifier(value: &str, punctuation: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.len() <= 240
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || punctuation.contains(ch))
}

fn map_path(root: &Path, target: &Target, location: &Path) -> Result<String, String> {
    let relative = if location.is_absolute() {
        location.strip_prefix(root).map_err(
            |_| "Use paths relative to this project or executables on the target’s PATH.",
        )?
    } else {
        location
    };
    let mut path = target.directory.trim_end_matches('/').to_owned();
    for element in relative.components() {
        match element {
            Component::CurDir => (),
            Component::Normal(element) => {
                let element = element
                    .to_str()
                    .filter(|name| !name.contains('\\') && !name.chars().any(char::is_control))
                    .ok_or("This project path is not representable on the target.")?;
                path.push('/');
                path.push_str(element);
            }
            _ => return Err("Choose paths inside the project root for a remote run.".into()),
        }
    }
    if path.is_empty() {
        path.push('/');
    }
    Ok(path)
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn invocation(root: &Path, base: &RunConfig, target: &Target) -> Result<Invocation, String> {
    if !base.env_files.is_empty() || !base.inherit_env {
        return Err("Choose Local in Manage Run Targets to use environment files or disable parent environment variables.".into());
    }
    let cwd = map_path(root, target, &base.cwd)?;
    if base.program.trim().is_empty() || base.program.starts_with('-') {
        return Err("Set a program for this run configuration.".into());
    }
    let program_path = Path::new(&base.program);
    let program = if program_path.is_absolute() {
        map_path(root, target, program_path)?
    } else {
        base.program.clone()
    };
    let args = base
        .args
        .iter()
        .map(|arg| {
            let path = Path::new(arg);
            if path.is_absolute() && path.starts_with(root) {
                map_path(root, target, path)
            } else {
                Ok(arg.clone())
            }
        })
        .collect::<Result<Vec<_>, String>>()?;
    if base.env.keys().any(|key| {
        key.is_empty()
            || !key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    }) || [&program]
        .into_iter()
        .chain(&args)
        .chain(base.env.values())
        .any(|value| value.contains('\0'))
    {
        return Err(
            "The configuration contains invalid remote arguments or environment variable names."
                .into(),
        );
    }
    let mut config = base.clone();
    config.name = format!("{} · {}", base.name, target.name);
    config.cwd = root.to_owned();
    match target.kind {
        Kind::Ssh => {
            config.program = "ssh".into();
            config.args = vec![
                "-T".into(),
                "--".into(),
                target.host.clone(),
                "sh -s".into(),
            ];
            config.env.clear();
            let environment = base
                .env
                .iter()
                .map(|(key, value)| quote(&format!("{key}={value}")))
                .collect::<Vec<_>>()
                .join(" ");
            let arguments = args
                .iter()
                .map(|arg| quote(arg))
                .collect::<Vec<_>>()
                .join(" ");
            let script = format!(
                "cd {} || exit $?\nexec env {environment} {} {arguments} </dev/null",
                quote(&cwd),
                quote(&program)
            );
            Ok(Invocation {
                config,
                script: Some(script),
            })
        }
        Kind::Docker => {
            config.program = "docker".into();
            let mut wrapped = Vec::new();
            if !target.context.is_empty() {
                wrapped.extend(["--context".into(), target.context.clone()]);
            }
            wrapped.extend(["exec".into(), "--workdir".into(), cwd]);
            for name in base.env.keys() {
                wrapped.extend(["--env".into(), name.clone()]);
            }
            wrapped.extend(["--".into(), target.host.clone(), program]);
            wrapped.extend(args);
            config.args = wrapped;
            Ok(Invocation {
                config,
                script: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::RunKind;

    #[test]
    fn ssh_sends_secrets_and_quoted_project_arguments_only_on_standard_input() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let target = Target {
            name: "Remote".into(),
            kind: Kind::Ssh,
            host: "user@machine".into(),
            directory: "/workspace/sill example".into(),
            ..Target::default()
        };
        let base = RunConfig {
            name: "Run".into(),
            kind: RunKind::Run,
            program: root.join("bin/app").to_string_lossy().into_owned(),
            cwd: "nested".into(),
            args: vec!["argument';xx".into()],
            env: [("TOKEN".into(), "secret".into())].into(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        let remote = invocation(root, &base, &target).unwrap();
        assert_eq!(remote.config.args, ["-T", "--", "user@machine", "sh -s"]);
        assert!(remote.config.env.is_empty());
        let script = remote.script.unwrap();
        assert!(
            script.contains("'TOKEN=secret'")
                && script.contains("'/workspace/sill example/bin/app'")
        );
        assert!(script.contains("'argument'\\'';xx'"));
    }

    #[test]
    fn refuses_writes_when_the_saved_targets_change_externally() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let first = persist(root, Stored::default(), None)?;
        assert_eq!(
            persist(root, Stored::default(), None).err().unwrap().kind(),
            io::ErrorKind::Other
        );
        fs::write(root.join(".sill/run-targets.json"), "{}")?;
        assert!(persist(root, Stored::default(), first.bytes.as_deref()).is_err());
        assert_eq!(
            fs::read_to_string(root.join(".sill/run-targets.json"))?,
            "{}"
        );
        Ok(())
    }
}
