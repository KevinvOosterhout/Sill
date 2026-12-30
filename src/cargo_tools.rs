use crate::runner::{RunConfig, RunKind};
use serde::Deserialize;
use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

const MANIFEST: &str = "Cargo.toml";

pub enum CargoState {
    Unavailable,
    Loading,
    Ready(CargoWorkspace),
    Failed(String),
}

pub struct CargoTools {
    state: CargoState,
    pending: Option<Receiver<Result<CargoWorkspace, String>>>,
}

impl CargoTools {
    pub fn disabled() -> Self {
        Self {
            state: CargoState::Unavailable,
            pending: None,
        }
    }

    pub fn new(root: &Path) -> Self {
        let mut tools = Self::disabled();
        tools.reload(root);
        tools
    }

    pub fn reload(&mut self, root: &Path) {
        if self.pending.is_some() {
            return;
        }
        if !root.join(MANIFEST).is_file() {
            self.state = CargoState::Unavailable;
            return;
        }

        let root = root.to_path_buf();
        let (sender, receiver) = mpsc::channel();
        match thread::Builder::new().spawn(move || {
            let _ = sender.send(load_metadata(&root));
        }) {
            Ok(_) => {
                self.pending = Some(receiver);
                self.state = CargoState::Loading;
            }
            Err(error) => self.state = CargoState::Failed(error.to_string()),
        }
    }

    pub fn poll(&mut self) {
        let Some(pending) = &self.pending else {
            return;
        };
        self.state = match pending.try_recv() {
            Ok(Ok(workspace)) => CargoState::Ready(workspace),
            Ok(Err(error)) => CargoState::Failed(error),
            Err(TryRecvError::Disconnected) => {
                CargoState::Failed("Cargo metadata process ended unexpectedly.".into())
            }
            Err(TryRecvError::Empty) => return,
        };
        self.pending = None;
    }

    pub fn state(&self) -> &CargoState {
        &self.state
    }
}

pub struct CargoWorkspace {
    pub root: PathBuf,
    pub members: Vec<CargoMember>,
}

impl CargoWorkspace {
    pub fn target_config(&self, member: &CargoMember, target: &CargoTarget) -> RunConfig {
        let (command, kind, selector) = match target.kind {
            CargoTargetKind::Library if target.test => ("test", RunKind::Test, Some("--lib")),
            CargoTargetKind::Library => ("check", RunKind::Build, Some("--lib")),
            CargoTargetKind::Binary => ("run", RunKind::Run, Some("--bin")),
            CargoTargetKind::Example if target.runnable_example => {
                ("run", RunKind::Run, Some("--example"))
            }
            CargoTargetKind::Example => ("check", RunKind::Build, Some("--example")),
            CargoTargetKind::Test => ("test", RunKind::Test, Some("--test")),
            CargoTargetKind::Benchmark => ("bench", RunKind::Test, Some("--bench")),
            CargoTargetKind::BuildScript | CargoTargetKind::Other => {
                ("check", RunKind::Build, None)
            }
        };
        let cwd = member.manifest_path.parent().unwrap_or(&self.root);
        let mut config = cargo_config(
            cwd,
            kind,
            format!("Cargo {command} · {} / {}", member.name, target.name),
            command,
        );
        config
            .args
            .extend(["--package".into(), member.name.clone()]);
        if let Some(selector) = selector {
            config.args.push(selector.into());
            if target.kind != CargoTargetKind::Library {
                config.args.push(target.name.clone());
            }
        }
        if !target.required_features.is_empty() {
            config
                .args
                .extend(["--features".into(), target.required_features.join(",")]);
        }
        config
    }

    pub fn format_config(&self) -> RunConfig {
        let mut config = cargo_config(&self.root, RunKind::Build, "Rustfmt", "fmt");
        config.args.push("--verbose".into());
        // Cargo fmt's --all also visits local path dependencies outside the workspace.
        for member in &self.members {
            config
                .args
                .extend(["--package".into(), member.name.clone()]);
        }
        config
    }

    pub fn check_config(&self) -> RunConfig {
        self.workspace_check("Cargo check", "check")
    }

    pub fn lint_config(&self) -> RunConfig {
        self.workspace_check("Clippy", "clippy")
    }

    fn workspace_check(&self, name: &str, command: &str) -> RunConfig {
        let mut config = cargo_config(&self.root, RunKind::Build, name, command);
        config
            .args
            .extend(["--workspace".into(), "--all-targets".into()]);
        config
    }
}

pub struct CargoMember {
    pub dependencies: Vec<Dependency>,
    pub features: std::collections::BTreeMap<String, Vec<String>>,
    pub name: String,
    pub manifest_path: PathBuf,
    pub targets: Vec<CargoTarget>,
}

pub struct CargoTarget {
    pub name: String,
    pub kind: CargoTargetKind,
    pub source_path: PathBuf,
    required_features: Vec<String>,
    runnable_example: bool,
    test: bool,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub enum CargoTargetKind {
    Binary,
    Library,
    Example,
    Test,
    Benchmark,
    BuildScript,
    Other,
}

impl fmt::Display for CargoTargetKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Binary => "Binary",
            Self::Library => "Library",
            Self::Example => "Example",
            Self::Test => "Integration test",
            Self::Benchmark => "Benchmark",
            Self::BuildScript => "Build script",
            Self::Other => "Target",
        })
    }
}

fn cargo_config(root: &Path, kind: RunKind, name: impl Into<String>, command: &str) -> RunConfig {
    RunConfig {
        name: name.into(),
        kind,
        program: "cargo".into(),
        args: vec![command.into(), "--manifest-path".into(), MANIFEST.into()],
        cwd: root.to_path_buf(),
        env: Default::default(),
        env_files: Vec::new(),
        inherit_env: true,
    }
}

fn load_metadata(root: &Path) -> Result<CargoWorkspace, String> {
    let mut command = Command::new("cargo");
    #[cfg(target_os = "macos")]
    crate::runner::add_macos_tool_paths(&mut command);
    let output = command
        .current_dir(root)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
            "--manifest-path",
            MANIFEST,
        ])
        .env("CARGO_TERM_COLOR", "never")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("Could not run Cargo metadata: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        return Err(if detail.is_empty() {
            format!("Cargo metadata exited with {}.", output.status)
        } else {
            detail.to_owned()
        });
    }

    serde_json::from_slice::<Metadata>(&output.stdout)
        .map(Metadata::into_workspace)
        .map_err(|error| format!("Could not read Cargo metadata: {error}"))
}

#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    workspace_members: HashSet<String>,
    packages: Vec<MetadataPackage>,
}

impl Metadata {
    fn into_workspace(self) -> CargoWorkspace {
        let mut members: Vec<_> = self
            .packages
            .into_iter()
            .filter(|package| self.workspace_members.contains(&package.id))
            .map(|package| {
                let mut targets: Vec<_> =
                    package.targets.into_iter().map(CargoTarget::from).collect();
                targets
                    .sort_by(|left, right| (left.kind, &left.name).cmp(&(right.kind, &right.name)));
                CargoMember {
                    dependencies: package.dependencies,
                    features: package.features,
                    name: package.name,
                    manifest_path: crate::project::from_tool_path(package.manifest_path),
                    targets,
                }
            })
            .collect();
        members.sort_by(|left, right| left.name.cmp(&right.name));
        CargoWorkspace {
            root: crate::project::from_tool_path(self.workspace_root),
            members,
        }
    }
}

#[derive(Deserialize)]
struct MetadataPackage {
    #[serde(default)]
    dependencies: Vec<Dependency>,
    #[serde(default)]
    features: std::collections::BTreeMap<String, Vec<String>>,
    id: String,
    name: String,
    manifest_path: PathBuf,
    targets: Vec<MetadataTarget>,
}

#[derive(Deserialize)]
pub struct Dependency {
    pub name: String,
    pub req: String,
    pub optional: bool,
    pub path: Option<PathBuf>,
    pub kind: Option<String>,
    pub target: Option<String>,
    pub features: Vec<String>,
}

#[derive(Deserialize)]
struct MetadataTarget {
    name: String,
    kind: Vec<String>,
    crate_types: Vec<String>,
    src_path: PathBuf,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
    test: bool,
}

impl From<MetadataTarget> for CargoTarget {
    fn from(target: MetadataTarget) -> Self {
        let kind = match target.kind.first().map(String::as_str) {
            Some("bin") => CargoTargetKind::Binary,
            Some("example") => CargoTargetKind::Example,
            Some("test") => CargoTargetKind::Test,
            Some("bench") => CargoTargetKind::Benchmark,
            Some("custom-build") => CargoTargetKind::BuildScript,
            Some("lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro") => {
                CargoTargetKind::Library
            }
            _ => CargoTargetKind::Other,
        };
        Self {
            name: target.name,
            kind,
            source_path: crate::project::from_tool_path(target.src_path),
            required_features: target.required_features,
            runnable_example: target.crate_types.iter().any(|kind| kind == "bin"),
            test: target.test,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io;
    use std::time::{Duration, Instant};

    #[test]
    fn loads_workspace_members_and_maps_target_commands() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let app = root.join("apps/app");
        let tools = root.join("apps/tools");
        let ignored = root.join("apps/ignored");
        for package in [&app, &tools, &ignored] {
            fs::create_dir_all(package.join("src"))?;
        }
        fs::write(
            root.join(MANIFEST),
            "[workspace]\nresolver = '2'\nmembers = ['apps/*']\nexclude = ['apps/ignored']\n",
        )?;
        fs::write(
            app.join(MANIFEST),
            "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2021'\n\
             [dependencies]\nignored = { path = '../ignored' }\n\
             [features]\ncli = []\n[[bin]]\nname = 'app'\nrequired-features = ['cli']\n\
             [[example]]\nname = 'helper'\ncrate-type = ['rlib']\n",
        )?;
        fs::write(app.join("src/main.rs"), "fn main() {}\n")?;
        fs::write(app.join("build.rs"), "fn main() {}\n")?;
        fs::create_dir(app.join("examples"))?;
        fs::write(app.join("examples/helper.rs"), "pub fn helper() {}\n")?;
        fs::create_dir(app.join("tests"))?;
        fs::write(app.join("tests/check.rs"), "#[test] fn check() {}\n")?;
        fs::write(
            tools.join(MANIFEST),
            "[package]\nname = 'tools'\nversion = '0.1.0'\nedition = '2021'\n\
             [lib]\ncrate-type = ['cdylib', 'rlib']\ntest = false\n",
        )?;
        fs::write(tools.join("src/lib.rs"), "pub fn helper() {}\n")?;
        fs::write(
            ignored.join(MANIFEST),
            "[package]\nname = 'ignored'\nversion = '0.1.0'\nedition = '2021'\n",
        )?;
        fs::write(ignored.join("src/lib.rs"), "pub fn ignored() {}\n")?;

        // Opening a member still discovers the virtual workspace and its siblings.
        let mut cargo = CargoTools::new(&app);
        let workspace = match wait_for_metadata(&mut cargo) {
            CargoState::Ready(workspace) => workspace,
            CargoState::Failed(error) => panic!("{error}"),
            _ => panic!("expected a Cargo workspace"),
        };
        assert_eq!(workspace.root, root);
        assert_eq!(workspace.members.len(), 2);
        let app_member = &workspace.members[0];
        let tools_member = &workspace.members[1];
        assert_eq!(app_member.manifest_path, app.join(MANIFEST));
        assert_eq!(tools_member.manifest_path, tools.join(MANIFEST));

        let target_config = |kind| {
            let target = app_member
                .targets
                .iter()
                .find(|target| target.kind == kind)
                .unwrap();
            workspace.target_config(app_member, target)
        };
        let binary = target_config(CargoTargetKind::Binary);
        assert_eq!(binary.cwd, app);
        assert_eq!(binary.kind, RunKind::Run);
        assert_eq!(
            binary.args,
            [
                "run",
                "--manifest-path",
                MANIFEST,
                "--package",
                "app",
                "--bin",
                "app",
                "--features",
                "cli",
            ]
        );
        let example = target_config(CargoTargetKind::Example);
        assert_eq!(example.args[0], "check");
        assert!(
            example
                .args
                .ends_with(&["--example".into(), "helper".into()])
        );
        let test = target_config(CargoTargetKind::Test);
        assert_eq!(test.kind, RunKind::Test);
        assert!(test.args.ends_with(&["--test".into(), "check".into()]));
        let build_script = target_config(CargoTargetKind::BuildScript);
        assert_eq!(build_script.args[0], "check");
        assert!(
            build_script
                .args
                .ends_with(&["--package".into(), "app".into()])
        );
        let library = &tools_member.targets[0];
        assert!(library.kind == CargoTargetKind::Library);
        assert_eq!(library.source_path, tools.join("src/lib.rs"));
        let library = workspace.target_config(tools_member, library);
        assert_eq!(library.args[0], "check");
        assert!(library.args.ends_with(&["--lib".into()]));

        let format = workspace.format_config();
        assert_eq!(format.cwd, root);
        assert_eq!(
            format.args,
            [
                "fmt",
                "--manifest-path",
                MANIFEST,
                "--verbose",
                "--package",
                "app",
                "--package",
                "tools",
            ]
        );
        assert_eq!(workspace.check_config().args[0], "check");
        assert_eq!(
            workspace.lint_config().args,
            [
                "clippy",
                "--manifest-path",
                MANIFEST,
                "--workspace",
                "--all-targets"
            ]
        );

        fs::remove_file(app.join(MANIFEST))?;
        cargo.reload(&app);
        assert!(matches!(cargo.state(), CargoState::Unavailable));
        Ok(())
    }

    fn wait_for_metadata(cargo: &mut CargoTools) -> &CargoState {
        let deadline = Instant::now() + Duration::from_secs(10);
        while matches!(cargo.state(), CargoState::Loading) && Instant::now() < deadline {
            cargo.poll();
            thread::sleep(Duration::from_millis(10));
        }
        cargo.state()
    }
}
