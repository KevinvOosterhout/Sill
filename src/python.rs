pub(crate) mod web;

use crate::runner::{RunConfig, RunKind, Runner, TaskState};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

#[cfg(windows)]
const VENV_EXECUTABLE: &str = "Scripts/python.exe";
#[cfg(not(windows))]
const VENV_EXECUTABLE: &str = "bin/python";
#[cfg(windows)]
pub const SYSTEM_PYTHON: &str = "python";
#[cfg(not(windows))]
pub const SYSTEM_PYTHON: &str = "python3";
const CREATION_MARKER: &str = ".sill-creating-venv";
const MAX_PREFERENCE_BYTES: u64 = 32 * 1024;

pub struct Python {
    root: PathBuf,
    preference: Option<PathBuf>,
    selected: Option<PathBuf>,
    is_python_project: bool,
    pub error: Option<String>,
}

pub struct Interpreter {
    pub path: PathBuf,
    pub label: String,
}

pub struct PythonCreation {
    pub runner: Runner,
    interpreter: PathBuf,
    directory: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Preference {
    root: PathBuf,
    interpreter: PathBuf,
}

impl Python {
    pub fn load(root: &Path, is_python_project: bool) -> Self {
        let preference = std::env::var_os("SILL_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| dirs::config_dir().map(|directory| directory.join("Sill")))
            .map(|directory| preference_path(&directory, root));
        Self::from_preference(root, preference, is_python_project)
    }

    fn from_preference(root: &Path, preference: Option<PathBuf>, is_python_project: bool) -> Self {
        let selection = preference
            .as_deref()
            .map_or(Ok(None), |path| read_preference(root, path));
        let (selected, error) = match selection {
            Ok(selected) => (selected, None),
            Err(error) => (
                None,
                Some(format!("Python interpreter preference: {error}")),
            ),
        };
        Self {
            root: root.to_owned(),
            preference,
            selected,
            is_python_project,
            error,
        }
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    pub fn interpreter(&self, directory: &Path) -> Option<PathBuf> {
        self.selected.clone().or_else(|| {
            let directory = directory.canonicalize().ok()?;
            directory
                .ancestors()
                .take_while(|folder| folder.starts_with(&self.root))
                .find_map(local_interpreter)
        })
    }

    pub fn applies_to(&self, root: &Path) -> bool {
        self.is_python_project
            || self.selected.is_some()
            || self.error.is_some()
            || local_interpreter(root).is_some()
    }

    pub fn select(&mut self, root: &Path, path: Option<&Path>) -> io::Result<()> {
        let selection = path.map(|path| interpreter_path(root, path)).transpose()?;
        if selection == self.selected && self.error.is_none() {
            return Ok(());
        }
        let preference = self.preference.as_deref().ok_or_else(|| {
            io::Error::other("Sill’s user configuration directory is unavailable.")
        })?;
        store_preference(root, preference, selection.as_deref())?;
        self.selected = selection;
        self.error = None;
        Ok(())
    }

    pub fn choices(&self, root: &Path) -> Vec<Interpreter> {
        let mut choices = Vec::new();
        let mut seen = HashSet::new();
        let mut add = |path: PathBuf, label| {
            if executable(&path) && seen.insert(path.clone()) {
                choices.push(Interpreter { path, label });
            }
        };
        if let Some(path) = local_interpreter(root) {
            add(path, ".venv".to_owned());
        }
        if let Ok(entries) = fs::read_dir(root) {
            let mut environments: Vec<_> = entries
                .flatten()
                .filter(|entry| entry.path().join("pyvenv.cfg").is_file())
                .collect();
            environments.sort_by_key(fs::DirEntry::file_name);
            for entry in environments {
                if let Some(path) = environment_interpreter(&entry.path()) {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    add(path, name);
                }
            }
        }
        for variable in ["VIRTUAL_ENV", "CONDA_PREFIX"] {
            if let Some(directory) = std::env::var_os(variable).map(PathBuf::from)
                && directory.is_absolute()
            {
                let path = environment_interpreter(&directory).or_else(|| {
                    let path = directory.join("python.exe");
                    (cfg!(windows) && executable(&path)).then_some(path)
                });
                if let Some(path) = path {
                    add(path, format!("Active shell environment ({variable})"));
                }
            }
        }
        let mut binaries = HashSet::new();
        for directory in search_directories() {
            let Ok(entries) = fs::read_dir(&directory) else {
                continue;
            };
            let mut candidates: Vec<_> = entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    python_binary(&name).then_some((name, entry.path()))
                })
                .collect();
            candidates.sort_by(|first, second| first.0.cmp(&second.0));
            for (name, path) in candidates {
                let Some(identity) = python_identity(&path) else {
                    continue;
                };
                if binaries.insert(identity) {
                    add(path, format!("{name} · {}", directory.display()));
                }
            }
        }
        if let Some(selected) = &self.selected {
            add(selected.clone(), "Selected interpreter".to_owned());
        }
        choices
    }

    pub fn task<'a>(&self, config: &'a RunConfig) -> Cow<'a, RunConfig> {
        let is_pytest = matches!(
            config.program.as_str(),
            "pytest" | "py.test" | "pytest.exe" | "py.test.exe"
        );
        if !is_pytest
            && !matches!(
                config.program.as_str(),
                "python" | "python3" | "python.exe" | "python3.exe"
            )
            && Path::new(&config.program) != Path::new(".venv").join(VENV_EXECUTABLE)
        {
            return Cow::Borrowed(config);
        }
        let directory = self.root.join(&config.cwd);
        let Some(interpreter) = self.interpreter(&directory) else {
            return Cow::Borrowed(config);
        };
        let mut config = config.clone();
        config.program = interpreter.to_string_lossy().into_owned();
        if is_pytest {
            config.args.splice(0..0, ["-m".into(), "pytest".into()]);
        }
        if let Some(bin) = interpreter.parent()
            && let Some(environment) = bin.parent()
            && environment.join("pyvenv.cfg").is_file()
        {
            config
                .env
                .entry("VIRTUAL_ENV".into())
                .or_insert_with(|| environment.to_string_lossy().into_owned());
            let parent_path = config.inherit_env.then(tool_path).flatten();
            if let Ok(path) = std::env::join_paths(
                std::iter::once(bin.to_owned())
                    .chain(parent_path.iter().flat_map(std::env::split_paths)),
            ) && let Some(path) = path.to_str()
            {
                config
                    .env
                    .entry("PATH".into())
                    .or_insert_with(|| path.into());
            }
        }
        Cow::Owned(config)
    }

    pub fn create(
        &self,
        root: &Path,
        name: &str,
        base: Option<&Path>,
    ) -> io::Result<PythonCreation> {
        if Path::new(name).file_name() != Some(OsStr::new(name)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Enter a single folder name inside this project.",
            ));
        }
        let base = match base {
            Some(path) => interpreter_path(root, path)?,
            None => search_directories()
                .map(|directory| {
                    directory.join(if cfg!(windows) {
                        "python.exe"
                    } else {
                        SYSTEM_PYTHON
                    })
                })
                .find(|path| executable(path) && !creation_in_progress(path))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "Choose an installed Python interpreter.",
                    )
                })?,
        };
        let directory = root.join(name);
        let destination = directory.to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Use a UTF-8 environment path.")
        })?;
        fs::create_dir(&directory)?;
        let marker = directory.join(CREATION_MARKER);
        if let Err(error) = File::create_new(&marker) {
            let _ = fs::remove_dir(&directory);
            return Err(error);
        }
        let config = RunConfig {
            name: format!("Create {name}"),
            kind: RunKind::Run,
            program: base.to_string_lossy().into_owned(),
            args: ["-I", "-m", "venv", "--", destination]
                .map(str::to_owned)
                .into(),
            cwd: root.to_owned(),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        let mut runner = Runner::default();
        if let Err(error) = runner.start(root, &config) {
            let _ = remove_incomplete(&directory);
            return Err(error);
        }
        Ok(PythonCreation {
            runner,
            interpreter: directory.join(VENV_EXECUTABLE),
            directory,
        })
    }
}

impl PythonCreation {
    pub fn finish(&self) -> io::Result<Option<PathBuf>> {
        if self.runner.is_running() {
            return Err(io::Error::other(
                "Python is still creating the environment.",
            ));
        }
        let marker = self.directory.join(CREATION_MARKER);
        if self.directory.canonicalize()? != self.directory || !marker.is_file() {
            return Err(io::Error::other(
                "The environment folder changed during creation.",
            ));
        }
        if self.runner.state() == TaskState::Succeeded && executable(&self.interpreter) {
            fs::remove_file(marker)?;
            return Ok(Some(self.interpreter.clone()));
        }
        remove_incomplete(&self.directory)?;
        if self.runner.state() == TaskState::Succeeded {
            return Err(io::Error::other(
                "The environment has no Python executable.",
            ));
        }
        Ok(None)
    }
}

fn remove_incomplete(directory: &Path) -> io::Result<()> {
    if directory.canonicalize()? != directory || !directory.join(CREATION_MARKER).is_file() {
        return Err(io::Error::other(
            "The environment folder changed during creation.",
        ));
    }
    fs::remove_dir_all(directory)
}

pub fn local_interpreter(root: &Path) -> Option<PathBuf> {
    environment_interpreter(&root.join(".venv"))
}

pub fn automatic_program(root: &Path) -> String {
    if local_interpreter(root).is_some() {
        Path::new(".venv")
            .join(VENV_EXECUTABLE)
            .to_string_lossy()
            .into_owned()
    } else {
        SYSTEM_PYTHON.into()
    }
}

fn environment_interpreter(directory: &Path) -> Option<PathBuf> {
    let path = directory.join(VENV_EXECUTABLE);
    (!directory.join(CREATION_MARKER).exists() && executable(&path)).then_some(path)
}

fn executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    metadata.is_file() && path.to_str().is_some()
}

fn interpreter_path(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let path = if let Ok(relative) = path.strip_prefix("~")
        && let Some(home) = dirs::home_dir()
    {
        home.join(relative)
    } else {
        root.join(path)
    };
    if executable(&path) && !creation_in_progress(&path) {
        // A venv's executable often points to the base Python. Keep the venv path.
        return Ok(path);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "Choose an executable Python interpreter. {} is unavailable.",
            path.display()
        ),
    ))
}

fn tool_path() -> Option<OsString> {
    #[cfg(target_os = "macos")]
    if let Some(path) = crate::runner::macos_tool_path() {
        return Some(path);
    }
    std::env::var_os("PATH")
}

fn search_directories() -> impl Iterator<Item = PathBuf> {
    tool_path()
        .map(|path| {
            std::env::split_paths(&path)
                .filter(|path| path.is_absolute())
                .collect::<Vec<_>>()
        })
        .into_iter()
        .flatten()
}

fn python_binary(name: &str) -> bool {
    #[cfg(windows)]
    let Some(name) = name.strip_suffix(".exe") else {
        return false;
    };
    if matches!(name, "python" | "python3") {
        return true;
    }
    name.strip_prefix("python3.").is_some_and(|version| {
        let version = version.strip_suffix('t').unwrap_or(version);
        !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn python_identity(path: &Path) -> Option<PathBuf> {
    if !executable(path) || creation_in_progress(path) {
        return None;
    }
    let parent = path.parent()?;
    if parent.join("conda-meta").is_dir()
        || parent.parent().is_some_and(|parent| {
            parent.join("pyvenv.cfg").is_file() || parent.join("conda-meta").is_dir()
        })
    {
        return Some(parent.to_owned());
    }
    path.canonicalize().ok()
}

fn creation_in_progress(path: &Path) -> bool {
    path.parent()
        .and_then(Path::parent)
        .is_some_and(|directory| directory.join(CREATION_MARKER).is_file())
}

fn preference_path(directory: &Path, root: &Path) -> PathBuf {
    let key = root
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
    directory.join("python").join(format!("{key:016x}.json"))
}

fn read_preference(root: &Path, path: &Path) -> io::Result<Option<PathBuf>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_PREFERENCE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_PREFERENCE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The file exceeds 32 KiB.",
        ));
    }
    let preference: Preference = serde_json::from_slice(&bytes)?;
    if preference.root != root || !preference.interpreter.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid project interpreter preference.",
        ));
    }
    interpreter_path(root, &preference.interpreter).map(Some)
}

fn store_preference(root: &Path, path: &Path, selected: Option<&Path>) -> io::Result<()> {
    let Some(selected) = selected else {
        return match fs::remove_file(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    };
    let directory = path.parent().expect("interpreter preference directory");
    fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    let preference = Preference {
        root: root.to_owned(),
        interpreter: selected.to_owned(),
    };
    serde_json::to_writer(&mut temporary, &preference)?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::{Duration, Instant};

    fn script(path: &Path, body: &str) -> io::Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, format!("#!/bin/sh\n{body}\n"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
    }

    #[test]
    fn persisted_selection_keeps_virtual_environment_path_and_applies_to_python_tasks()
    -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let settings = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let preference = preference_path(settings.path(), &root);
        let relative = Path::new("other-env").join(VENV_EXECUTABLE);
        let interpreter = root.join(&relative);
        let base = root.join("system/python3");
        script(&base, "exit 0")?;
        fs::create_dir_all(interpreter.parent().unwrap())?;
        fs::write(root.join("other-env/pyvenv.cfg"), "")?;
        symlink(base, &interpreter)?;

        let mut python = Python::from_preference(&root, Some(preference.clone()), true);
        assert!(
            python
                .choices(&root)
                .iter()
                .any(|entry| entry.path == interpreter)
        );
        python.select(&root, Some(&relative))?;
        let mut python = Python::from_preference(&root, Some(preference), true);
        assert_eq!(python.selected(), Some(interpreter.as_path()));

        let mut config = RunConfig {
            name: "Test".into(),
            kind: RunKind::Test,
            program: SYSTEM_PYTHON.into(),
            args: ["-m".into(), "unittest".into()].into(),
            cwd: PathBuf::from("."),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        assert_eq!(Path::new(&python.task(&config).program), interpreter);
        config.program = "pytest".into();
        config.args = vec!["-q".into()];
        assert_eq!(python.task(&config).args, ["-m", "pytest", "-q"]);
        config.program = "/custom/bin/python3".into();
        assert_eq!(*python.task(&config), config);

        python.select(&root, None)?;
        assert_eq!(python.selected(), None);
        assert_eq!(*python.task(&config), config);
        Ok(())
    }

    #[test]
    fn failed_creation_does_not_replace_an_existing_environment_or_leave_a_partial_one()
    -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let python = Python::from_preference(&root, None, true);
        let interpreter = root.join("base-python");
        script(
            &interpreter,
            "mkdir -p \"$5/bin\"; touch \"$5/bin/python\"; chmod +x \"$5/bin/python\"; exit 1",
        )?;
        fs::create_dir(root.join("existing"))?;
        fs::write(root.join("existing/data"), "keep")?;
        let result = python.create(&root, "existing", Some(&interpreter));
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(root.join("existing/data"))?, "keep");

        let mut job = python.create(&root, ".venv", Some(&interpreter))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while job.runner.is_running() && Instant::now() < deadline {
            job.runner.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(job.runner.state(), TaskState::Failed);
        assert!(local_interpreter(&root).is_none());
        assert_eq!(job.finish()?, None);
        assert!(!root.join(".venv").exists());
        Ok(())
    }
}
