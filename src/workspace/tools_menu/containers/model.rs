use crate::{
    runner::{RunConfig, RunKind},
    workspace::file_menu::settings::{self, Stored},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const CONFIG_NAME: &str = ".devcontainer/devcontainer.json";
const SETTINGS_NAME: &str = ".sill/containers.json";
const PROFILE_LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Engine {
    #[default]
    Docker,
    Podman,
}

impl Engine {
    pub(super) fn program(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Docker => "Docker",
            Self::Podman => "Podman",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub(super) enum Target {
    Context(String),
    Host(String),
}

impl Target {
    pub(super) fn validate(&self) -> io::Result<()> {
        match self {
            Self::Context(context) if !identifier(context) => {
                Err(io::Error::other("Enter a valid Docker context name."))
            }
            Self::Host(host) if !valid_host(host) => Err(io::Error::other(
                "Enter a Docker endpoint such as unix:///var/run/docker.sock, ssh://user@host, or tcp://host:2376.",
            )),
            _ => Ok(()),
        }
    }

    pub(super) fn value(&self) -> &str {
        match self {
            Self::Context(value) | Self::Host(value) => value,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Connection {
    pub(super) name: String,
    pub(super) target: Target,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Registry {
    pub(super) name: String,
    pub(super) server: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Settings {
    pub(super) engine: Engine,
    pub(super) active: Option<String>,
    pub(super) connections: Vec<Connection>,
    pub(super) registries: Vec<Registry>,
}

impl Settings {
    pub(super) fn selected(&self) -> Option<&Target> {
        let active = self.active.as_deref()?;
        self.connections
            .iter()
            .find(|entry| entry.name == active)
            .map(|entry| &entry.target)
    }

    pub(super) fn validate(&self) -> io::Result<()> {
        let mut names = BTreeSet::new();
        if self.connections.len() > PROFILE_LIMIT || self.registries.len() > PROFILE_LIMIT {
            return Err(io::Error::other(
                "Save up to 32 connections and 32 registries.",
            ));
        }
        for connection in &self.connections {
            if !identifier(&connection.name) || !names.insert(&connection.name) {
                return Err(io::Error::other(
                    "Use a unique connection name made of letters, numbers, dots, underscores or hyphens.",
                ));
            }
            connection.target.validate()?;
        }
        if self.active.is_some() && self.selected().is_none() {
            return Err(io::Error::other(
                "The selected Docker connection does not exist.",
            ));
        }
        names.clear();
        for registry in &self.registries {
            if !identifier(&registry.name) || !names.insert(&registry.name) {
                return Err(io::Error::other(
                    "Use a unique registry name made of letters, numbers, dots, underscores or hyphens.",
                ));
            }
            if !valid_registry(&registry.server) {
                return Err(io::Error::other(
                    "Enter a registry hostname with an optional port, such as registry.example.com:5000.",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn save_connection(&mut self, connection: Connection) -> io::Result<()> {
        if let Some(old) = self
            .connections
            .iter_mut()
            .find(|old| old.name == connection.name)
        {
            *old = connection.clone();
        } else {
            self.connections.push(connection.clone());
        }
        self.active = Some(connection.name);
        self.validate()
    }

    pub(super) fn save_registry(&mut self, registry: Registry) -> io::Result<()> {
        if let Some(old) = self
            .registries
            .iter_mut()
            .find(|old| old.name == registry.name)
        {
            *old = registry;
        } else {
            self.registries.push(registry);
        }
        self.validate()
    }

    pub(super) fn import_contexts(&mut self, names: &BTreeSet<String>) -> io::Result<()> {
        for name in names {
            let target = Target::Context(name.clone());
            if let Some(old) = self.connections.iter().find(|old| old.name == *name) {
                if old.target != target {
                    return Err(io::Error::other(format!(
                        "The connection {name} already uses a different endpoint."
                    )));
                }
            } else {
                self.connections.push(Connection {
                    name: name.clone(),
                    target,
                });
            }
        }
        self.validate()
    }
}

pub(super) fn read_settings(root: &Path) -> io::Result<Stored<Settings>> {
    let stored = settings::read::<Settings>(&root.join(SETTINGS_NAME))?;
    stored.value.validate()?;
    Ok(stored)
}

pub(super) fn save_settings(
    root: &Path,
    settings: Stored<Settings>,
) -> io::Result<Stored<Settings>> {
    check_root(root)?;
    settings.value.validate()?;
    settings.save(&root.join(SETTINGS_NAME))
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"._-".contains(&ch))
}

fn valid_host(value: &str) -> bool {
    if value.len() > 512
        || value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return false;
    }
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    if url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return false;
    }
    match url.scheme() {
        "unix" | "npipe" => {
            url.host().is_none() && url.username().is_empty() && url.path().starts_with('/')
        }
        "ssh" => url.host().is_some(),
        "tcp" => {
            url.host().is_some()
                && url.username().is_empty()
                && url.port().is_some()
                && matches!(url.path(), "" | "/")
        }
        _ => false,
    }
}

pub(super) fn valid_registry(address: &str) -> bool {
    if address.is_empty()
        || address.len() > 253
        || address.starts_with('-')
        || !address
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b".-:[]".contains(&ch))
    {
        return false;
    }
    url::Url::parse(&format!("https://{address}"))
        .is_ok_and(|url| url.host().is_some() && url.port() != Some(0))
}

pub(super) fn configuration_text(name: &str, image: &str) -> io::Result<String> {
    let name = name.trim();
    let image = image.trim();
    if name.is_empty() || name.len() > 100 || name.chars().any(char::is_control) {
        return Err(io::Error::other(
            "Enter a configuration name up to 100 bytes.",
        ));
    }
    if image.is_empty()
        || image.len() > 255
        || !image.as_bytes()[0].is_ascii_alphanumeric()
        || !image
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"/:._@-".contains(&ch))
    {
        return Err(io::Error::other(
            "Enter a container image reference, including its registry and tag if needed.",
        ));
    }
    let mut text =
        serde_json::to_string_pretty(&serde_json::json!({ "name": name, "image": image }))?;
    text.push('\n');
    Ok(text)
}

pub(super) fn create_configuration(root: &Path, text: &str) -> io::Result<PathBuf> {
    check_root(root)?;
    if let Some(found) = configuration_paths(root)?
        .into_iter()
        .find(|path| path == Path::new(".devcontainer.json") || path == Path::new(CONFIG_NAME))
    {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("The project already has {}.", found.display()),
        ));
    }
    let directory = root.join(".devcontainer");
    let new_directory = match fs::create_dir(&directory) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
        Err(error) => return Err(error),
    };
    let path = root.join(CONFIG_NAME);
    let write = (|| {
        check_directory(&directory)?;
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&path)?;
        Ok(())
    })();
    if new_directory && write.is_err() {
        let _ = fs::remove_dir(&directory);
    }
    write.map(|()| path)
}

pub(super) fn configuration_paths(root: &Path) -> io::Result<Vec<PathBuf>> {
    check_root(root)?;
    let mut paths = Vec::new();
    add_configuration(root, Path::new(CONFIG_NAME), &mut paths)?;
    add_configuration(root, Path::new(".devcontainer.json"), &mut paths)?;
    let directory = root.join(".devcontainer");
    if directory.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        check_directory(&directory)?;
        for entry in fs::read_dir(directory)?.take(64) {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let relative = Path::new(".devcontainer")
                .join(entry.file_name())
                .join("devcontainer.json");
            add_configuration(root, &relative, &mut paths)?;
        }
        paths.sort();
    }
    Ok(paths)
}

fn add_configuration(root: &Path, name: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    let path = root.join(name);
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && path.canonicalize()? == path => paths.push(name.to_owned()),
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{} must be a regular project file.",
                name.display()
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    Ok(())
}

pub(super) fn check_config_path(root: &Path, relative: &Path) -> io::Result<()> {
    if configuration_paths(root)?
        .iter()
        .any(|path| path == relative)
    {
        Ok(())
    } else {
        Err(io::Error::other(
            "The dev container configuration moved. Reopen this tool and retry.",
        ))
    }
}

fn check_root(root: &Path) -> io::Result<()> {
    check_directory(root)
}

fn check_directory(directory: &Path) -> io::Result<()> {
    if !directory.symlink_metadata()?.is_dir() || directory.canonicalize()? != directory {
        return Err(io::Error::other(
            "The directory must be a regular project directory.",
        ));
    }
    Ok(())
}

const CONTAINER_FORMAT: &str = r#"{"ID":{{json .ID}},"Names":{{json .Names}},"Image":{{json .Image}},"State":{{json .State}},"Status":{{json .Status}}}"#;

pub(super) fn container_list(root: &Path, settings: &Settings) -> io::Result<RunConfig> {
    let label = format!(
        "label=devcontainer.local_folder={}",
        root.to_str()
            .ok_or_else(|| io::Error::other("The container CLI needs a UTF-8 project path."))?,
    );
    let mut config = engine_command(
        settings.engine,
        settings.selected(),
        "Find project dev containers",
        &[
            "ps",
            "--all",
            "--no-trunc",
            "--format",
            CONTAINER_FORMAT,
            "--filter",
        ],
    );
    config.args.push(label);
    Ok(config)
}

pub(super) fn engine_command(
    engine: Engine,
    target: Option<&Target>,
    name: &str,
    args: &[&str],
) -> RunConfig {
    let mut call = command(engine.program(), name, args);
    if engine == Engine::Docker {
        match target {
            Some(Target::Context(context)) => {
                call.args
                    .splice(0..0, ["--context".into(), context.clone()]);
            }
            Some(Target::Host(host)) => {
                call.env.insert("DOCKER_CONTEXT".into(), String::new());
                call.args.splice(0..0, ["--host".into(), host.clone()]);
            }
            None => (),
        }
    }
    call
}

pub(super) fn start_command(
    root: &Path,
    configuration: &Path,
    settings: &Settings,
) -> io::Result<RunConfig> {
    let absolute = root.join(configuration);
    let root = root
        .to_str()
        .ok_or_else(|| io::Error::other("Use a UTF-8 project path."))?;
    let absolute = absolute
        .to_str()
        .ok_or_else(|| io::Error::other("Use a UTF-8 configuration path."))?;
    let mut call = command(
        "devcontainer",
        "Start project dev container",
        &[
            "up",
            "--workspace-folder",
            root,
            "--config",
            absolute,
            "--docker-path",
            settings.engine.program(),
        ],
    );
    if settings.engine == Engine::Docker {
        match settings.selected() {
            Some(Target::Context(context)) => {
                call.env.insert("DOCKER_CONTEXT".into(), context.clone());
                call.env.insert("DOCKER_HOST".into(), String::new());
            }
            Some(Target::Host(host)) => {
                call.env.insert("DOCKER_CONTEXT".into(), String::new());
                call.env.insert("DOCKER_HOST".into(), host.clone());
            }
            None => (),
        }
    }
    Ok(call)
}

pub(super) fn command(program: &str, name: &str, args: &[&str]) -> RunConfig {
    RunConfig {
        name: name.to_owned(),
        program: program.to_owned(),
        kind: RunKind::Run,
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        env: BTreeMap::new(),
        cwd: PathBuf::new(),
        env_files: Vec::new(),
        inherit_env: true,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct ContextRow {
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) docker_endpoint: String,
    #[serde(default)]
    pub(super) current: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct ContainerRow {
    #[serde(rename = "ID", alias = "Id")]
    pub(super) id: String,
    #[serde(default, deserialize_with = "container_name")]
    pub(super) names: String,
    #[serde(default)]
    pub(super) image: String,
    #[serde(default)]
    pub(super) state: String,
    #[serde(default)]
    pub(super) status: String,
}

fn container_name<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Names {
        Name(String),
        List(Vec<String>),
    }
    Ok(match Option::<Names>::deserialize(deserializer)? {
        Some(Names::Name(name)) => name,
        Some(Names::List(names)) => names.join(", "),
        None => String::new(),
    })
}

impl ContainerRow {
    pub(super) fn running(&self) -> bool {
        self.state.eq_ignore_ascii_case("running")
            || (self.state.is_empty() && self.status.starts_with("Up "))
    }
}

pub(super) fn context_rows(output: &str) -> io::Result<Vec<ContextRow>> {
    let mut contexts: Vec<ContextRow> = json_lines(output)?;
    contexts.retain(|entry| identifier(&entry.name));
    for entry in &mut contexts {
        if !valid_host(&entry.docker_endpoint) {
            entry.docker_endpoint.clear();
        }
    }
    contexts.sort_by(|first, second| first.name.cmp(&second.name));
    contexts.dedup_by(|first, second| first.name == second.name);
    Ok(contexts)
}

pub(super) fn container_rows(output: &str) -> io::Result<Vec<ContainerRow>> {
    let mut containers: Vec<ContainerRow> = json_lines(output)?;
    containers.retain(|entry| {
        (12..=64).contains(&entry.id.len()) && entry.id.bytes().all(|ch| ch.is_ascii_hexdigit())
    });
    Ok(containers)
}

fn json_lines<T: serde::de::DeserializeOwned>(output: &str) -> io::Result<Vec<T>> {
    // Docker emits one JSON object per line. Runner combines diagnostics with stdout.
    let mut rows = Vec::new();
    let mut invalid_count = 0;
    for line in output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(1024)
    {
        match serde_json::from_str(line) {
            Ok(row) => rows.push(row),
            Err(_) => invalid_count += 1,
        }
    }
    if rows.is_empty() && invalid_count != 0 {
        return Err(io::Error::other(
            "The CLI returned an unreadable listing. See its output.",
        ));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_is_written_once_and_is_discovered_from_project_root() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let root = folder.path().canonicalize()?;
        let json = configuration_text("Editor", "mcr.microsoft.com/devcontainers/base:ubuntu")?;
        let path = create_configuration(&root, &json)?;
        assert_eq!(path, root.join(CONFIG_NAME));
        assert_eq!(fs::read_to_string(path)?, json);
        assert_eq!(
            configuration_paths(&root)?,
            vec![PathBuf::from(CONFIG_NAME)]
        );
        assert_eq!(
            create_configuration(&root, "replacement")
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn configuration_creation_refuses_symlinked_destination() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let root = folder.path().canonicalize()?;
        std::os::unix::fs::symlink(outside.path(), root.join(".devcontainer"))?;
        assert!(create_configuration(&root, "{}").is_err());
        assert!(!outside.path().join("devcontainer.json").exists());
        Ok(())
    }

    #[test]
    fn imported_contexts_stay_project_local_and_checked_settings_do_not_overwrite_changes()
    -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let root = folder.path().canonicalize()?;
        let stale = read_settings(&root)?;
        let mut current = read_settings(&root)?;
        current
            .value
            .import_contexts(&BTreeSet::from(["desktop-linux".into(), "default".into()]))?;
        assert!(current.value.active.is_none());
        current.value.active = Some("desktop-linux".into());
        let current = save_settings(&root, current)?;
        let refresh = container_list(&root, &current.value)?;
        assert_eq!(&refresh.args[..2], &["--context", "desktop-linux"]);
        assert!(
            refresh
                .args
                .last()
                .unwrap()
                .ends_with(root.to_str().unwrap())
        );
        assert!(save_settings(&root, stale).is_err());
        let before = fs::read_to_string(root.join(SETTINGS_NAME))?;
        assert!(!before.contains("password"));
        Ok(())
    }

    #[test]
    fn parses_real_cli_row_shapes_and_refuses_credentials_in_endpoint_fields() -> io::Result<()> {
        let rows = context_rows(concat!(
            "{\"Current\":true,\"Name\":\"desktop-linux\",\"DockerEndpoint\":\"unix:///var/run/docker.sock\"}\n",
            "{\"Name\":\"remote\",\"DockerEndpoint\":\"ssh://user:secret@host\"}\n",
        ))?;
        assert_eq!(rows.len(), 2);
        assert!(rows[0].current);
        assert!(rows[1].docker_endpoint.is_empty());
        assert!(!valid_host("tcp://a:2376?password=secret"));
        assert!(!valid_registry("myregistry.example/path"));
        assert!(!valid_registry("user:password@registry.test"));
        assert!(valid_registry("[::1]:5000"));
        let containers = container_rows(
            "{\"ID\":\"aaabbb111ccc\",\"Image\":\"rust:1\",\"Names\":\"editor\",\"State\":\"running\",\"Status\":\"Up 3 hours\"}",
        )?;
        assert!(containers[0].running());
        let podman = container_rows(
            r#"{"ID":"aaabbb111ccc","Image":"rust:1","Names":["compiler","build"],"State":"Running"}"#,
        )?;
        assert_eq!(podman[0].names, "compiler, build");
        assert!(podman[0].running());
        assert!(container_rows("unreadable daemon output").is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires an installed Docker CLI and local context store"]
    fn lists_local_docker_contexts_without_connecting_to_a_daemon() -> io::Result<()> {
        let output = std::process::Command::new("docker")
            .args(["context", "ls", "--format", "{{json .}}"])
            .output()?;
        assert!(output.status.success());
        let rendered = String::from_utf8_lossy(&output.stdout);
        let contexts = context_rows(&rendered)?;
        assert!(!contexts.is_empty());
        assert!(contexts.iter().any(|entry| entry.current));
        Ok(())
    }

    #[test]
    fn preserve_literal_arguments_and_configure_devcontainer_backend() -> io::Result<()> {
        let root = Path::new("/work/my 'project'");
        let mut settings = Settings::default();
        settings.save_connection(Connection {
            name: "test".into(),
            target: Target::Context("desktop-linux".into()),
        })?;
        let call = start_command(root, Path::new(CONFIG_NAME), &settings)?;
        assert_eq!(call.args.last().unwrap(), "docker");
        assert_eq!(call.env.get("DOCKER_CONTEXT").unwrap(), "desktop-linux");
        assert_eq!(&call.args[2], root.to_str().unwrap());
        settings.engine = Engine::Podman;
        let call = start_command(root, Path::new(CONFIG_NAME), &settings)?;
        assert!(call.env.is_empty());
        assert_eq!(call.args.last().unwrap(), "podman");
        Ok(())
    }
}
