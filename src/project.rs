mod files;
mod visibility;

pub(crate) use files::{
    EntryChange, EntryOperation, EntryStamp, change_entry, create_package, create_text_file,
    entry_destination, rename_exclusive,
};
pub(crate) use visibility::FileVisibility;

use crate::python::{self, Python};
use crate::runner::{RunConfig, RunKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const SETTINGS_DIR: &str = ".sill";
const CONFIG_FILE: &str = "configurations.json";
const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;

/// Match the path representation returned by canonicalize when a tool
/// returns a normal Windows drive path. The file may not exist yet.
pub(crate) fn from_tool_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if path.is_absolute()
        && let Some(std::path::Component::Prefix(prefix)) = path.components().next()
        && matches!(prefix.kind(), std::path::Prefix::Disk(_))
        && let Some(text) = path.to_str()
    {
        return PathBuf::from(format!(r"\\?\{}", text.replace('/', "\\")));
    }
    path
}

pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

pub struct Project {
    pub root: PathBuf,
    pub name: String,
    pub configs: Vec<RunConfig>,
    pub workflows: BTreeMap<String, LaunchSteps>,
    pub config_error: Option<String>,
    pub(crate) config_stamp: Option<EntryStamp>,
    pub python: Python,
    pub(crate) recommendations: Vec<(&'static str, &'static str)>,
}

impl Project {
    pub fn open(path: &Path) -> io::Result<Self> {
        let root = path.canonicalize()?;
        if !root.metadata()?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "Choose a directory to open as a project.",
            ));
        }

        let name = root
            .file_name()
            .unwrap_or(root.as_os_str())
            .to_string_lossy()
            .into_owned();
        let config_path = root.join(SETTINGS_DIR).join(CONFIG_FILE);
        let snapshot = config_file_stamp(&config_path);
        let (config_stamp, loaded) = match snapshot {
            Ok(stamp) => {
                let loaded = if stamp.is_some() {
                    read_small_file(&config_path).and_then(|bytes| {
                        serde_json::from_slice::<Vec<StoredConfig>>(&bytes)
                            .map_err(io::Error::from)
                            .map(Some)
                    })
                } else {
                    Ok(None)
                };
                (stamp, loaded)
            }
            Err(error) => (None, Err(error)),
        };
        let (configs, workflows, config_error) = match loaded {
            Ok(Some(entries)) => {
                let workflows = entries
                    .iter()
                    .filter(|entry| !entry.steps.is_empty())
                    .map(|entry| (entry.config.name.clone(), entry.steps.clone()))
                    .collect();
                (
                    entries.into_iter().map(|entry| entry.config).collect(),
                    workflows,
                    None,
                )
            }
            Ok(None) => (detect_configs(&root), BTreeMap::new(), None),
            Err(error) => (
                detect_configs(&root),
                BTreeMap::new(),
                Some(format!("{SETTINGS_DIR}/{CONFIG_FILE}: {error}")),
            ),
        };
        let python_project = has_python_project(&root);
        let python = Python::load(&root, python_project);
        let mut recommendations = Vec::new();
        if project_file(&root, "Cargo.toml") {
            recommendations.push((
                "Toggle Cargo",
                "Explore Rust packages, targets, and Cargo tasks.",
            ));
        }
        if python_project {
            recommendations.push((
                "Python Interpreter…",
                "Choose the interpreter used for Python tasks and tools.",
            ));
        }
        if project_file(&root, "package.json") {
            recommendations.push((
                "Show npm Tasks",
                "Inspect scripts from package.json before running them.",
            ));
        }
        if ["nuxt.config.ts", "nuxt.config.js", "nuxt.config.mjs"]
            .iter()
            .any(|name| project_file(&root, name))
        {
            recommendations.push((
                "Go to Route or Endpoint…",
                "Find the Nuxt page or server handler for a URL.",
            ));
        }
        if configs.is_empty() {
            recommendations.push((
                "Configure Tasks…",
                "Add a run or test command for this project.",
            ));
        } else if configs.iter().any(|c| c.kind == RunKind::Test) {
            recommendations.push((
                "Run Tests",
                "Run the selected test configuration or the first available test task.",
            ));
        }
        Ok(Self {
            root,
            name,
            configs,
            workflows,
            config_error,
            config_stamp,
            python,
            recommendations,
        })
    }

    pub fn entries(
        &self,
        path: &Path,
        show_hidden: bool,
        visibility: Option<&FileVisibility>,
    ) -> io::Result<Vec<Entry>> {
        let path = path.canonicalize()?;
        if !path.starts_with(&self.root) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The directory is outside this project.",
            ));
        }

        let mut entries = Vec::new();
        for item in fs::read_dir(path)? {
            let item = item?;
            let name = item.file_name().to_string_lossy().into_owned();
            if !show_hidden && visibility.is_none() && name.starts_with('.') {
                continue;
            }

            let file_type = match item.file_type() {
                Ok(file_type) => file_type,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let is_dir = file_type.is_dir();
            if !show_hidden
                && (name.starts_with('.') || is_dir && generated_directory(&name))
                && !visibility.is_some_and(|visibility| {
                    visibility.shows(&self.root, &item.path(), &name, is_dir)
                })
            {
                continue;
            }
            if file_type.is_dir() || file_type.is_file() {
                entries.push(Entry {
                    path: item.path(),
                    name,
                    is_dir,
                });
            }
        }

        entries.sort_by_cached_key(|entry| {
            (!entry.is_dir, entry.name.to_lowercase(), entry.path.clone())
        });
        Ok(entries)
    }

    pub fn detected_configs(&self) -> Vec<RunConfig> {
        detect_configs(&self.root)
    }

    pub fn save_configs(
        &mut self,
        configs: &[RunConfig],
        workflows: &BTreeMap<String, LaunchSteps>,
    ) -> io::Result<()> {
        let directory = self.root.join(SETTINGS_DIR);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                ensure_settings_directory(&directory)?;
            }
            Err(error) => return Err(error),
        }
        let path = directory.join(CONFIG_FILE);
        let entries: Vec<_> = configs
            .iter()
            .map(|config| StoredConfig {
                config: config.clone(),
                steps: workflows.get(&config.name).cloned().unwrap_or_default(),
            })
            .collect();
        let mut content = serde_json::to_vec_pretty(&entries)?;
        content.push(b'\n');
        if content.len() as u64 > MAX_CONFIG_BYTES {
            return Err(config_too_large());
        }

        let mut pending = tempfile::NamedTempFile::new_in(&directory)?;
        pending.write_all(&content)?;
        pending.as_file().sync_all()?;
        let stamp = EntryStamp::from_metadata(&pending.as_file().metadata()?);
        if self.check_config_stamp(&path)?.is_some() {
            pending.persist(path)?;
        } else {
            pending.persist_noclobber(path)?;
        }
        self.config_stamp = Some(stamp);
        Ok(())
    }

    pub(crate) fn install_run_templates(&self, templates: &[RunConfig]) -> io::Result<()> {
        let directory = self.root.join(SETTINGS_DIR);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                ensure_settings_directory(&directory)?;
            }
            Err(error) => return Err(error),
        }
        let path = directory.join(CONFIG_FILE);
        if config_file_stamp(&path)?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "The project has run configurations.",
            ));
        }
        let mut configs = self.configs.clone();
        let mut names: BTreeSet<_> = configs.iter().map(|config| config.name.clone()).collect();
        configs.extend(
            templates
                .iter()
                .filter(|config| names.insert(config.name.clone()))
                .cloned(),
        );
        let entries: Vec<_> = configs
            .into_iter()
            .map(|config| StoredConfig {
                config,
                steps: LaunchSteps::default(),
            })
            .collect();
        let mut bytes = serde_json::to_vec_pretty(&entries)?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err(config_too_large());
        }
        let mut pending = tempfile::NamedTempFile::new_in(&directory)?;
        pending.write_all(&bytes)?;
        pending.as_file().sync_all()?;
        pending.persist_noclobber(path)?;
        Ok(())
    }

    pub fn reset_configs(&mut self) -> io::Result<()> {
        let path = self.root.join(SETTINGS_DIR).join(CONFIG_FILE);
        if self.check_config_stamp(&path)?.is_some() {
            fs::remove_file(path)?;
        }
        self.config_stamp = None;
        Ok(())
    }

    fn check_config_stamp(&self, path: &Path) -> io::Result<Option<EntryStamp>> {
        let current = config_file_stamp(path)?;
        if self.config_stamp.as_ref() != current.as_ref() {
            return Err(io::Error::other(
                "Configurations changed on disk. Reopen the project to load the latest version.",
            ));
        }
        Ok(current)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct LaunchSteps {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parallel: Vec<String>,
}

impl LaunchSteps {
    pub fn is_empty(&self) -> bool {
        self.before.is_empty() && self.parallel.is_empty()
    }
}

#[derive(Deserialize, Serialize)]
struct StoredConfig {
    #[serde(flatten)]
    config: RunConfig,
    #[serde(default, skip_serializing_if = "LaunchSteps::is_empty")]
    steps: LaunchSteps,
}

fn generated_directory(name: &str) -> bool {
    matches!(name, "__pycache__" | "node_modules" | "target")
}

fn ensure_settings_directory(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} must be a directory.", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn config_file_stamp(path: &Path) -> io::Result<Option<EntryStamp>> {
    if let Some(directory) = path.parent()
        && !ensure_settings_directory(directory)?
    {
        return Ok(None);
    }
    Ok(config_file_metadata(path)?
        .as_ref()
        .map(EntryStamp::from_metadata))
}

fn config_file_exists(path: &Path) -> io::Result<bool> {
    Ok(config_file_metadata(path)?.is_some())
}

fn config_file_metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata)),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} must be a regular file.", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_small_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(config_too_large());
    }
    Ok(bytes)
}

fn config_too_large() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "The file exceeds 4 MiB.")
}

fn project_path(root: &Path, relative_path: impl AsRef<Path>) -> Option<PathBuf> {
    let path = root.join(relative_path).canonicalize().ok()?;
    path.starts_with(root).then_some(path)
}

fn project_file(root: &Path, relative_path: &str) -> bool {
    project_path(root, relative_path).is_some_and(|path| path.is_file())
}

fn read_manifest(root: &Path, name: &str) -> Option<String> {
    let path = project_path(root, name)?;
    if !path.is_file() {
        return None;
    }
    String::from_utf8(read_small_file(&path).ok()?).ok()
}

fn config(kind: RunKind, name: impl Into<String>, program: &str, args: &[&str]) -> RunConfig {
    RunConfig {
        name: name.into(),
        kind,
        program: program.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        cwd: PathBuf::from("."),
        env: BTreeMap::new(),
        env_files: Vec::new(),
        inherit_env: true,
    }
}

pub(crate) fn detect_configs(root: &Path) -> Vec<RunConfig> {
    let mut configs = Vec::new();
    discover_cargo(root, &mut configs);
    discover_node(root, &mut configs);
    discover_python(root, &mut configs);
    configs
}

fn discover_cargo(root: &Path, configs: &mut Vec<RunConfig>) {
    if !project_file(root, "Cargo.toml") {
        return;
    }

    let manifest =
        read_manifest(root, "Cargo.toml").and_then(|text| text.parse::<toml::Table>().ok());
    let mut bins = BTreeSet::new();
    let mut default_bin = None;
    if let Some(manifest) = &manifest {
        if let Some(package) = manifest.get("package").and_then(toml::Value::as_table) {
            default_bin = package.get("default-run").and_then(toml::Value::as_str);
            if package.get("autobins").and_then(toml::Value::as_bool) != Some(false) {
                if project_file(root, "src/main.rs")
                    && let Some(name) = package.get("name").and_then(toml::Value::as_str)
                {
                    bins.insert(name.to_owned());
                }
                if let Some(directory) = project_path(root, "src/bin")
                    && let Ok(entries) = fs::read_dir(directory)
                {
                    bins.extend(entries.flatten().filter_map(|entry| cargo_bin(root, entry)));
                }
            }
        }
        if let Some(explicit_bins) = manifest.get("bin").and_then(toml::Value::as_array) {
            bins.extend(explicit_bins.iter().filter_map(|bin| {
                bin.get("name")
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned)
            }));
        }
    }

    if let Some(bin) = default_bin {
        configs.push(config(
            RunKind::Run,
            "Cargo run",
            "cargo",
            &["run", "--bin", bin],
        ));
    } else if manifest.is_none() || bins.len() == 1 {
        configs.push(config(RunKind::Run, "Cargo run", "cargo", &["run"]));
    }
    if bins.len() > 1 {
        for bin in bins.iter().filter(|bin| default_bin != Some(bin.as_str())) {
            configs.push(config(
                RunKind::Run,
                format!("Cargo run · {bin}"),
                "cargo",
                &["run", "--bin", bin],
            ));
        }
    }

    let mut build = config(RunKind::Build, "Cargo build", "cargo", &["build"]);
    let mut test = config(RunKind::Test, "Cargo test", "cargo", &["test"]);
    if manifest
        .as_ref()
        .is_some_and(|manifest| manifest.contains_key("workspace"))
    {
        build.args.push("--workspace".to_owned());
        test.args.push("--workspace".to_owned());
    }
    configs.extend([build, test]);
    if project_file(root, ".config/nextest.toml") || project_file(root, "nextest.toml") {
        configs.push(config(
            RunKind::Test,
            "Cargo · nextest",
            "cargo",
            &["nextest", "run"],
        ));
    }
}

fn cargo_bin(root: &Path, entry: fs::DirEntry) -> Option<String> {
    let file_type = entry.file_type().ok()?;
    let path = entry.path();
    if file_type.is_file() && path.extension()?.to_str()? == "rs" {
        return Some(path.file_stem()?.to_str()?.to_owned());
    }
    if file_type.is_dir()
        && project_path(root, path.join("main.rs")).is_some_and(|file| file.is_file())
    {
        return Some(entry.file_name().to_str()?.to_owned());
    }
    None
}

fn discover_node(root: &Path, configs: &mut Vec<RunConfig>) {
    let package = read_manifest(root, "package.json")
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .unwrap_or_default();
    if package.is_null() && !project_file(root, "pnpm-workspace.yaml") {
        return;
    }
    let manager = package_manager(root, &package);
    add_node_scripts(&package, manager, Path::new("."), configs);
    for folder in node_members(root, &package) {
        let Some(member) = folder
            .join("package.json")
            .to_str()
            .and_then(|path| read_manifest(root, path))
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        else {
            continue;
        };
        add_node_scripts(&member, manager, &folder, configs);
    }
}

fn add_node_scripts(
    package: &serde_json::Value,
    manager: &str,
    cwd: &Path,
    configs: &mut Vec<RunConfig>,
) {
    let Some(scripts) = package
        .get("scripts")
        .and_then(serde_json::Value::as_object)
    else {
        return;
    };
    let mut scripts: Vec<_> = scripts
        .iter()
        .filter(|(script, source)| {
            source.is_string() && !script.is_empty() && !script.starts_with('-')
        })
        .map(|(script, _)| script.as_str())
        .collect();
    scripts.sort_by_key(|script| match *script {
        "dev" => 0,
        "start" => 1,
        "serve" => 2,
        _ => 3,
    });
    for script in scripts {
        let prefix = script
            .split([':', '-', '_', '.'])
            .next()
            .unwrap_or(script)
            .to_ascii_lowercase();
        let kind = match prefix.as_str() {
            "build" | "bundle" | "compile" | "generate" => RunKind::Build,
            "test" | "tests" | "vitest" | "jest" | "e2e" => RunKind::Test,
            _ => RunKind::Run,
        };
        let name = if cwd == Path::new(".") {
            format!("{manager} · {script}")
        } else {
            format!("{manager} · {} · {script}", cwd.display())
        };
        let mut task = config(kind, name, manager, &["run", script]);
        task.cwd = cwd.to_owned();
        configs.push(task);
    }
}

fn node_members(root: &Path, package: &serde_json::Value) -> Vec<PathBuf> {
    let workspaces = &package["workspaces"];
    let mut patterns: Vec<String> = workspaces
        .as_array()
        .or_else(|| workspaces["packages"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect();
    if let Some(yaml) = read_manifest(root, "pnpm-workspace.yaml") {
        let mut in_packages = false;
        for line in yaml
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        {
            if line == "packages:" {
                in_packages = true;
            } else if in_packages && let Some(entry) = line.trim_start().strip_prefix("- ") {
                let entry = entry.split(" #").next().unwrap_or(entry).trim();
                patterns.push(entry.trim_matches(['\'', '"']).to_owned());
            } else if in_packages && line.starts_with(|ch: char| !ch.is_whitespace()) {
                break;
            }
        }
    }
    let (excluded, included): (Vec<_>, Vec<_>) = patterns
        .iter()
        .partition(|pattern| pattern.starts_with('!'));
    let included: Vec<_> = included
        .into_iter()
        .filter_map(|pattern| {
            let pattern = pattern.trim_start_matches("./").trim_end_matches('/');
            let prefix: PathBuf = pattern
                .split('/')
                .take_while(|part| !part.contains(['*', '?']))
                .collect();
            let depth = if pattern.contains("**") {
                8
            } else {
                pattern.split('/').count().min(8)
            };
            Some((workspace_pattern(pattern)?, prefix, depth))
        })
        .collect();
    let excluded: Vec<_> = excluded
        .into_iter()
        .filter_map(|pattern| workspace_pattern(&pattern[1..]))
        .collect();
    if included.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut pending = vec![(PathBuf::new(), 0)];
    for _ in 0..512 {
        let Some((folder, depth)) = pending.pop() else {
            break;
        };
        if depth > 0 {
            let relative = folder
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            if included
                .iter()
                .any(|(pattern, _, _)| pattern.is_match(&relative))
                && !excluded.iter().any(|pattern| pattern.is_match(&relative))
                && project_path(root, folder.join("package.json"))
                    .is_some_and(|path| path.is_file())
            {
                found.push(folder.clone());
            }
        }
        if !included.iter().any(|(_, prefix, limit)| {
            depth < *limit && (prefix.starts_with(&folder) || folder.starts_with(prefix))
        }) {
            continue;
        }
        let Ok(entries) = fs::read_dir(root.join(&folder)) else {
            continue;
        };
        let mut children = Vec::new();
        for entry in entries.take(1024).flatten() {
            let name = entry.file_name();
            let text = name.to_string_lossy();
            if !text.starts_with('.')
                && !generated_directory(&text)
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
            {
                let path = folder.join(name);
                if included.iter().any(|(_, prefix, limit)| {
                    depth < *limit && (prefix.starts_with(&path) || path.starts_with(prefix))
                }) {
                    children.push(path);
                }
            }
        }
        children.sort_unstable_by(|a, b| b.cmp(a));
        pending.extend(children.into_iter().map(|child| (child, depth + 1)));
    }
    found.sort_unstable();
    found
}

fn workspace_pattern(pattern: &str) -> Option<regex::Regex> {
    let mut expression = String::from("^");
    let mut chars = pattern
        .trim_start_matches("./")
        .trim_end_matches('/')
        .chars()
        .peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' if chars.next_if_eq(&'*').is_some() => {
                if chars.next_if_eq(&'/').is_some() {
                    expression.push_str("(?:.*/)?");
                } else {
                    expression.push_str(".*");
                }
            }
            '*' => expression.push_str("[^/]*"),
            '?' => expression.push_str("[^/]"),
            _ => expression.push_str(&regex::escape(&ch.to_string())),
        }
    }
    expression.push('$');
    regex::Regex::new(&expression).ok()
}

pub(crate) fn package_manager(root: &Path, package: &serde_json::Value) -> &'static str {
    if let Some(manager) = package
        .get("packageManager")
        .and_then(serde_json::Value::as_str)
        .and_then(|declaration| declaration.split('@').next())
    {
        match manager {
            "npm" => return "npm",
            "pnpm" => return "pnpm",
            "yarn" => return "yarn",
            "bun" => return "bun",
            _ => {}
        }
    }

    for (lock, manager) in [
        ("pnpm-lock.yaml", "pnpm"),
        ("pnpm-workspace.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
    ] {
        if project_file(root, lock) {
            return manager;
        }
    }
    "npm"
}

fn discover_python(root: &Path, configs: &mut Vec<RunConfig>) {
    if !has_python_project(root) {
        return;
    }
    let pyproject =
        read_manifest(root, "pyproject.toml").and_then(|text| text.parse::<toml::Table>().ok());
    let python = python::automatic_program(root);
    let python = python.as_str();
    for path in [
        "main.py",
        "app.py",
        "server.py",
        "asgi.py",
        "wsgi.py",
        "app/main.py",
        "app/__init__.py",
    ] {
        let Some(source) = read_manifest(root, path) else {
            continue;
        };
        for (name, args) in python::web::configurations(Path::new(path), &source) {
            let mut web = config(RunKind::Run, name, python, &[]);
            web.args = args;
            configs.push(web);
        }
    }

    for source in ["main.py", "app.py", "__main__.py"] {
        if project_file(root, source) {
            configs.push(config(
                RunKind::Run,
                format!("Python · {source}"),
                python,
                &["-u", source],
            ));
        }
    }
    if project_file(root, "manage.py") {
        configs.push(config(
            RunKind::Run,
            "Django runserver",
            python,
            &["-u", "manage.py", "runserver"],
        ));
    }
    if project_file(root, "setup.py")
        || pyproject
            .as_ref()
            .is_some_and(|model| model.contains_key("build-system"))
    {
        configs.push(config(
            RunKind::Build,
            "Python build",
            python,
            &["-u", "-m", "build"],
        ));
    }

    let pytest = config(
        RunKind::Test,
        "Python · pytest",
        python,
        &["-u", "-m", "pytest"],
    );
    let mut unittest = config(
        RunKind::Test,
        "Python · unittest",
        python,
        &["-u", "-m", "unittest", "discover"],
    );
    if project_path(root, "tests").is_some_and(|path| path.is_dir()) {
        unittest.args.extend(["-s".to_owned(), "tests".to_owned()]);
    }
    let use_pytest = prefers_pytest(root, pyproject.as_ref());
    if use_pytest {
        configs.extend([pytest, unittest]);
    } else {
        configs.extend([unittest, pytest]);
    }
    if use_pytest {
        configs.push(config(
            RunKind::Test,
            "Python · pytest and doctest",
            python,
            &["-u", "-m", "pytest", "--doctest-modules"],
        ));
    }
    if project_file(root, "tox.ini")
        || project_file(root, "tox.toml")
        || pyproject
            .as_ref()
            .and_then(|manifest| manifest.get("tool"))
            .and_then(|tools| tools.get("tox"))
            .is_some()
    {
        configs.push(config(
            RunKind::Test,
            "Python · tox",
            python,
            &["-u", "-m", "tox"],
        ));
    }
}

fn has_python_project(root: &Path) -> bool {
    let markers = [
        "pyproject.toml",
        "setup.py",
        "setup.cfg",
        "requirements.txt",
        "Pipfile",
        "pytest.ini",
        "conftest.py",
        "tox.ini",
        "tox.toml",
    ];
    markers.iter().any(|name| project_file(root, name))
        || has_python_file(root)
        || project_path(root, "tests").is_some_and(|path| has_python_file(&path))
}

fn has_python_file(directory: &Path) -> bool {
    fs::read_dir(directory).ok().is_some_and(|entries| {
        entries.flatten().any(|entry| {
            entry.path().extension().is_some_and(|ext| ext == "py")
                && entry.file_type().is_ok_and(|kind| kind.is_file())
        })
    })
}

fn prefers_pytest(root: &Path, pyproject: Option<&toml::Table>) -> bool {
    if project_file(root, "pytest.ini") || project_file(root, "conftest.py") {
        return true;
    }
    if pyproject.is_some_and(|manifest| {
        manifest.contains_key("pytest")
            || manifest
                .get("tool")
                .and_then(|tool| tool.get("pytest"))
                .is_some()
    }) {
        return true;
    }
    read_manifest(root, "requirements.txt").is_some_and(|requirements| {
        requirements.lines().any(|line| {
            line.trim_start()
                .strip_prefix("pytest")
                .is_some_and(|rest| {
                    rest.is_empty() || rest.starts_with([' ', '=', '>', '<', '~', '[', ';', '#'])
                })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_node_workspaces_and_round_trips_launch_steps() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path();
        for folder in ["apps/web", "apps/api", "apps/ignored"] {
            fs::create_dir_all(root.join(folder))?;
            fs::write(
                root.join(folder).join("package.json"),
                r#"{"scripts":{"dev":"node index.js"}}"#,
            )?;
        }
        fs::write(
            root.join("pnpm-workspace.yaml"),
            "packages:\n  - 'apps/*'\n  - '!apps/ignored'\n",
        )?;
        let mut project = Project::open(root)?;
        assert_eq!(project.configs.len(), 2);
        assert_eq!(project.configs[0].cwd, Path::new("apps/api"));
        assert_eq!(project.configs[0].program, "pnpm");
        let steps = BTreeMap::from([(
            project.configs[0].name.clone(),
            LaunchSteps {
                before: Vec::new(),
                parallel: vec![project.configs[1].name.clone()],
            },
        )]);
        let configs = project.configs.clone();
        project.save_configs(&configs, &steps)?;
        let reopened = Project::open(root)?;
        assert_eq!(reopened.configs, project.configs);
        assert_eq!(reopened.workflows, steps);
        Ok(())
    }

    #[test]
    fn handles_manifest_presets_for_each_project_type() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir_all(root.join("src/bin/cli"))?;
        fs::write(root.join("src/main.rs"), "")?;
        fs::write(root.join("src/bin/cli/main.rs"), "")?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = 'demo'\n[workspace]",
        )?;
        fs::write(root.join("pyproject.toml"), "[build-system]\n[tool.pytest]")?;
        fs::write(root.join("main.py"), "")?;
        fs::write(root.join("yarn.lock"), "")?;
        fs::write(
            root.join("package.json"),
            r#"{
                "packageManager": "pnpm@10.0.0",
                "scripts": {
                    "dev": "nuxt dev",
                    "build": "nuxt build",
                    "test:unit": "vitest run"
                }
            }"#,
        )?;

        let project = Project::open(root)?;
        let has_config = |program: &str, kind: RunKind, args: &[&str]| {
            project.configs.iter().any(|config| {
                config.program == program && config.kind == kind && config.args == args
            })
        };
        assert!(has_config("cargo", RunKind::Run, &["run", "--bin", "demo"]));
        assert!(has_config("cargo", RunKind::Run, &["run", "--bin", "cli"]));
        assert!(has_config("cargo", RunKind::Test, &["test", "--workspace"]));
        assert!(has_config("pnpm", RunKind::Run, &["run", "dev"]));
        assert!(has_config("pnpm", RunKind::Build, &["run", "build"]));
        assert!(has_config("pnpm", RunKind::Test, &["run", "test:unit"]));

        let python = python::automatic_program(root);
        let python = python.as_str();
        assert!(has_config(python, RunKind::Run, &["-u", "main.py"]));
        assert!(has_config(python, RunKind::Build, &["-u", "-m", "build"]));
        assert!(has_config(python, RunKind::Test, &["-u", "-m", "pytest"]));
        Ok(())
    }

    #[test]
    fn restores_detection_after_an_empty_or_invalid_override() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::write(root.join("main.py"), "")?;
        let mut project = Project::open(root)?;
        assert!(!project.configs.is_empty());

        project.save_configs(&[], &BTreeMap::new())?;
        assert!(Project::open(root)?.configs.is_empty());
        project.save_configs(&project.detected_configs(), &BTreeMap::new())?;
        assert_eq!(Project::open(root)?.configs, project.configs);

        fs::write(root.join(SETTINGS_DIR).join(CONFIG_FILE), "{invalid")?;
        let mut fallback = Project::open(root)?;
        assert_eq!(fallback.configs, project.configs);
        assert!(fallback.config_error.is_some());

        fallback.reset_configs()?;
        let restored = Project::open(root)?;
        assert_eq!(restored.configs, project.configs);
        assert!(restored.config_error.is_none());
        Ok(())
    }

    #[test]
    fn stale_configuration_writes_and_resets_preserve_external_changes() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let mut current = Project::open(root)?;
        let mut stale = Project::open(root)?;
        current.save_configs(&[], &BTreeMap::new())?;
        let path = root.join(SETTINGS_DIR).join(CONFIG_FILE);
        assert!(stale.save_configs(&[], &BTreeMap::new()).is_err());
        assert_eq!(fs::read_to_string(&path)?, "[]\n");

        fs::write(&path, "  []\n")?;
        assert!(current.reset_configs().is_err());
        assert!(current.save_configs(&[], &BTreeMap::new()).is_err());
        assert_eq!(fs::read_to_string(&path)?, "  []\n");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn project_listing_cannot_traverse_external_links() -> io::Result<()> {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let outside = tempfile::tempdir()?;
        for dir in ["src", "node_modules", ".git"] {
            fs::create_dir(root.join(dir))?;
        }
        fs::write(root.join("alpha.txt"), "")?;
        symlink(outside.path(), root.join("link"))?;
        symlink(outside.path(), root.join(SETTINGS_DIR))?;

        let mut project = Project::open(root)?;
        assert!(project.config_error.is_some());
        let entries = project.entries(&project.root, false, None)?;
        let names: Vec<_> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["src", "alpha.txt"]);
        let entries = project.entries(&project.root, true, None)?;
        let names: Vec<_> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, [".git", "node_modules", "src", "alpha.txt"]);
        match project.entries(&project.root.join("link"), true, None) {
            Err(error) => assert_eq!(error.kind(), io::ErrorKind::PermissionDenied),
            Ok(_) => panic!("Listed files outside the project"),
        }
        assert!(project.save_configs(&[], &BTreeMap::new()).is_err());
        assert!(!outside.path().join(CONFIG_FILE).exists());
        Ok(())
    }
}
