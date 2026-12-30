use super::{install_downloads, kill, languages, terminate};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(super) enum Recipe {
    Npm {
        name: &'static str,
        packages: &'static [&'static str],
        programs: &'static [&'static str],
    },
    Download(&'static str, &'static str),
    Pug,
    Rustup,
}

impl Recipe {
    pub(super) fn for_server(key: &str) -> Option<Self> {
        let (name, packages, programs): (_, &[_], &[_]) = match key {
            "rust" => return Some(Self::Rustup),
            "toml" => return Some(Self::Download("Taplo", "taplo")),
            "markdown" => return Some(Self::Download("Marksman", "marksman")),
            "clangd" => return Some(Self::Download("clangd", "clangd")),
            "dart" => return Some(Self::Download("Dart language server", "dart")),
            "django" => return Some(Self::Download("Django language server", "djls")),
            "jinja" => return Some(Self::Download("Jinja language server", "jinja-lsp")),
            "xml" => return Some(Self::Download("LemMinX", "lemminx")),
            "pug" => return Some(Self::Pug),
            "python" => ("Pyright", &["pyright"], &["pyright-langserver"]),
            "typescript" => (
                "TypeScript language server",
                &["typescript-language-server@6", "typescript@6"],
                &["typescript-language-server"],
            ),
            "vue" => (
                "Vue and TypeScript language servers",
                &[
                    "@vue/language-server@3",
                    "typescript-language-server@6",
                    "typescript@6",
                ],
                &["vue-language-server", "typescript-language-server"],
            ),
            "svelte" => (
                "Svelte language server",
                &["svelte-language-server"],
                &["svelteserver"],
            ),
            "astro" => (
                "Astro language server",
                &["@astrojs/language-server", "typescript@6"],
                &["astro-ls"],
            ),
            "angular" => (
                "Angular language server",
                &["@angular/language-server"],
                &["ngserver"],
            ),
            "html" | "css" | "json" => (
                "HTML, CSS and JSON language servers",
                &["vscode-langservers-extracted"],
                &[
                    "vscode-html-language-server",
                    "vscode-css-language-server",
                    "vscode-json-language-server",
                ],
            ),
            "sass" => (
                "Sass language server",
                &["some-sass-language-server"],
                &["some-sass-language-server"],
            ),
            "yaml" => (
                "YAML language server",
                &["yaml-language-server"],
                &["yaml-language-server"],
            ),
            "shell" => (
                "Bash language server",
                &["bash-language-server"],
                &["bash-language-server"],
            ),
            "sql" => (
                "SQL language server",
                &["sql-language-server"],
                &["sql-language-server"],
            ),
            "graphql" => (
                "GraphQL language server",
                &["graphql-language-service-cli"],
                &["graphql-lsp"],
            ),
            "coffeescript" => (
                "CoffeeScript language server",
                &["coffeesense-language-server"],
                &["coffeesense-language-server"],
            ),
            "stylus" => (
                "Stylus language server",
                &["stylus-lsp"],
                &["stylus-language-server"],
            ),
            "liquid" => ("Liquid language server", &["@shopify/cli"], &["shopify"]),
            "dockerfile" => (
                "Dockerfile language server",
                &["dockerfile-language-server-nodejs"],
                &["docker-langserver"],
            ),
            _ => return None,
        };
        Some(Self::Npm {
            name,
            packages,
            programs,
        })
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Npm { name, .. } => name,
            Self::Download(name, _) => name,
            Self::Pug => "Pug language server",
            Self::Rustup => "rust-analyzer",
        }
    }

    fn run(self, directory: &Path, job: &Weak<Job>) -> Outcome {
        if matches!(self, Self::Rustup) {
            let mut command = languages::command("rustup");
            command.args(["component", "add", "rust-analyzer", "rust-src"]);
            run(&mut command, directory, job, "rustup")?;
            return Ok(Installed::Rustup);
        }
        let download = if let Self::Download(_, program) = self {
            Some(
                install_downloads::for_program(program)
                    .ok_or("This platform needs a language server on PATH")?,
            )
        } else {
            None
        };
        let pug = if cfg!(windows) {
            "pug-lsp.exe"
        } else {
            "pug-lsp"
        };
        let complete = |path: &Path| match self {
            Self::Npm { programs, .. } => programs
                .iter()
                .all(|program| npm_binary(path, program).is_file()),
            Self::Download(..) => path.join(&download.as_ref().unwrap().file).is_file(),
            Self::Pug => path.join(pug).is_file(),
            Self::Rustup => unreachable!(),
        };
        let installed = match self {
            Self::Npm { .. } => Installed::Npm(directory.into()),
            Self::Download(_, "lemminx") => {
                Installed::Jar(directory.join(&download.as_ref().unwrap().file))
            }
            Self::Download(..) => {
                Installed::Binary(directory.join(&download.as_ref().unwrap().file))
            }
            Self::Pug => Installed::Binary(directory.join(pug)),
            Self::Rustup => unreachable!(),
        };
        if complete(directory) {
            return Ok(installed);
        }
        let parent = directory.parent().expect("installation has a parent");
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let staging = tempfile::Builder::new()
            .prefix(".install-")
            .tempdir_in(parent)
            .map_err(|error| error.to_string())?;
        let stage = staging.path();
        match self {
            Self::Npm { packages, .. } => {
                let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
                let mut command = languages::command(npm);
                command
                    .args(["install", "--prefix"])
                    .arg(stage)
                    .args([
                        "--global=false",
                        "--ignore-scripts",
                        "--no-audit",
                        "--no-fund",
                        "--engine-strict",
                        "--fetch-retries=1",
                        "--",
                    ])
                    .args(packages);
                run(&mut command, stage, job, "npm (from Node.js)")?;
                // Published SQL server versions with sqlite3 need its native binding.
                if packages == ["sql-language-server"]
                    && stage.join("node_modules/sqlite3").is_dir()
                {
                    let mut rebuild = languages::command(npm);
                    rebuild.args([
                        "rebuild",
                        "--global=false",
                        "--ignore-scripts=false",
                        "sqlite3",
                    ]);
                    run(&mut rebuild, stage, job, "npm (from Node.js)")?;
                }
            }
            Self::Download(..) => {
                download_release(download.as_ref().expect("download recipe"), stage, job)?
            }
            Self::Pug => {
                let mut command = languages::command("go");
                command
                    .env("GOBIN", stage)
                    .args(["install", "github.com/opa-oz/pug-lsp@v0.1.0"]);
                run(&mut command, stage, job, "Go")?;
            }
            Self::Rustup => unreachable!(),
        }
        if !complete(stage) {
            return Err("The installation did not provide the expected files".into());
        }
        if job.strong_count() == 0 {
            return Err("Installation canceled".into());
        }
        // A separate Sill process may publish its complete copy first.
        if let Err(error) = fs::rename(stage, directory)
            && !complete(directory)
        {
            return Err(format!("Couldn’t publish {}: {error}", directory.display()));
        }
        Ok(installed)
    }

    fn directory(self, root: &Path) -> Result<PathBuf, String> {
        let slot = match self {
            Self::Npm { programs, .. } => programs[0],
            Self::Download(_, program) => program,
            Self::Pug => "pug-lsp",
            Self::Rustup => return Ok(root.into()),
        };
        Ok(std::env::var_os("SILL_LANGUAGE_SERVER_DIR")
            .map(PathBuf::from)
            .filter(|directory| directory.is_absolute())
            .or_else(|| {
                dirs::data_local_dir().map(|directory| directory.join("Sill/language-servers"))
            })
            .ok_or("Couldn’t find Sill’s language server directory")?
            .join(slot))
    }
}

fn download_release(
    spec: &install_downloads::Download,
    stage: &Path,
    job: &Weak<Job>,
) -> Result<(), String> {
    let output = stage.join(&spec.file);
    let archive = stage.join("download");
    let is_zip = spec.url.ends_with(".zip");
    let is_tar = spec.url.ends_with(".tar.gz");
    let is_gzip = !is_tar && spec.url.ends_with(".gz");
    let archived = is_zip || is_tar || is_gzip;
    let mut curl = languages::command("curl");
    curl.args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-filesize",
        "320000000",
        "--output",
    ])
    .arg(if archived { &archive } else { &output })
    .arg(&spec.url);
    run(&mut curl, stage, job, "curl")?;
    if archived {
        if is_gzip {
            let file = fs::File::create(&output).map_err(|error| error.to_string())?;
            let mut command = languages::command("gzip");
            command.arg("-dc").arg(&archive);
            run_with_stdout(&mut command, stage, job, "gzip", file.into())?;
        } else if is_zip && !cfg!(windows) {
            run(
                languages::command("unzip").arg("-q").arg(&archive),
                stage,
                job,
                "unzip",
            )?;
        } else {
            run(
                languages::command("tar").arg("-xf").arg(&archive),
                stage,
                job,
                "tar",
            )?;
        }
        fs::remove_file(archive).map_err(|error| error.to_string())?;
    }
    #[cfg(unix)]
    if !spec.file.ends_with(".jar") {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(output, fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub(super) fn npm_binary(directory: &Path, program: &str) -> PathBuf {
    let path = directory.join("node_modules/.bin").join(program);
    if cfg!(windows) {
        path.with_extension("cmd")
    } else {
        path
    }
}

#[derive(Clone)]
pub(super) enum Installed {
    Npm(PathBuf),
    Binary(PathBuf),
    Jar(PathBuf),
    Rustup,
}

impl Installed {
    pub(super) fn program(&self, name: &str) -> Option<PathBuf> {
        match self {
            Self::Npm(directory) => Some(npm_binary(directory, name)),
            Self::Binary(file) => Some(file.clone()),
            Self::Jar(_) | Self::Rustup => None,
        }
    }
}

type Outcome = Result<Installed, String>;

struct Job {
    outcome: Mutex<Option<Outcome>>,
    child: Mutex<Option<Arc<Mutex<Option<Child>>>>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(active) = self.child.get_mut().unwrap().take()
            && let Some(child) = active.lock().unwrap().as_mut()
            && !matches!(child.try_wait(), Ok(Some(_)))
        {
            terminate(child);
        }
    }
}

pub(super) struct Install {
    recipe: Recipe,
    job: Arc<Job>,
}

impl Install {
    pub(super) fn start(recipe: Recipe, root: &Path) -> Result<Self, String> {
        let directory = recipe.directory(root)?;
        static JOBS: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Job>>>> = OnceLock::new();
        let mut jobs = JOBS.get_or_init(Mutex::default).lock().unwrap();
        jobs.retain(|_, job| job.strong_count() > 0);
        if let Some(job) = jobs.get(&directory).and_then(Weak::upgrade)
            && job.outcome.lock().unwrap().is_none()
        {
            return Ok(Self { recipe, job });
        }
        let job = Arc::new(Job {
            outcome: Mutex::new(None),
            child: Mutex::new(None),
        });
        let worker = Arc::downgrade(&job);
        jobs.insert(directory.clone(), worker.clone());
        thread::Builder::new()
            .name("language server installer".into())
            .spawn(move || {
                let result = recipe.run(&directory, &worker);
                if let Some(job) = worker.upgrade() {
                    *job.outcome.lock().unwrap() = Some(result);
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self { recipe, job })
    }

    pub(super) fn name(&self) -> &'static str {
        self.recipe.name()
    }

    pub(super) fn outcome(&self) -> Option<Outcome> {
        self.job.outcome.lock().unwrap().clone()
    }
}

fn run(command: &mut Command, directory: &Path, job: &Weak<Job>, tool: &str) -> Result<(), String> {
    run_with_stdout(command, directory, job, tool, Stdio::null())
}

fn run_with_stdout(
    command: &mut Command,
    directory: &Path,
    job: &Weak<Job>,
    tool: &str,
    stdout: Stdio,
) -> Result<(), String> {
    let Some(owner) = job.upgrade() else {
        return Err("Installation canceled".into());
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                format!("Install {tool} and make it available on Sill’s PATH")
            } else {
                format!("Couldn’t run {tool}: {error}")
            }
        })?;
    let stderr = child.stderr.take().expect("piped stderr");
    let child = Arc::new(Mutex::new(Some(child)));
    *owner.child.lock().unwrap() = Some(child.clone());
    drop(owner);
    let (send, receive) = mpsc::channel();
    if let Err(error) = thread::Builder::new()
        .name("installer stderr".into())
        .spawn(move || {
            let _ = send.send(error_output(stderr));
        })
    {
        stop_child(&child);
        return Err(error.to_string());
    }

    let start = Instant::now();
    loop {
        if job.strong_count() == 0 || start.elapsed() >= Duration::from_secs(300) {
            stop_child(&child);
            return Err("Installation timed out or was canceled".into());
        }
        let status = child
            .lock()
            .unwrap()
            .as_mut()
            .expect("installer running")
            .try_wait();
        match status {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                let output = receive
                    .recv_timeout(Duration::from_millis(100))
                    .unwrap_or_default();
                return Err(output.unwrap_or_else(|| format!("{tool} exited with {status}")));
            }
            Ok(None) => thread::sleep(Duration::from_millis(75)),
            Err(error) => {
                stop_child(&child);
                return Err(error.to_string());
            }
        }
    }
}

fn stop_child(active: &Mutex<Option<Child>>) {
    let child = active.lock().unwrap().take();
    if let Some(mut child) = child
        && !matches!(child.try_wait(), Ok(Some(_)))
    {
        kill(&mut child);
    }
}

fn error_output(mut stderr: impl Read) -> Option<String> {
    const LIMIT: usize = 4096;
    let mut buffer = [0; 1024];
    let mut tail = Vec::new();
    while let Ok(size @ 1..) = stderr.read(&mut buffer) {
        let excess = (tail.len() + size).saturating_sub(LIMIT);
        tail.drain(..excess);
        tail.extend_from_slice(&buffer[..size]);
    }
    let output = String::from_utf8_lossy(&tail);
    let lines = || {
        output.lines().map(str::trim).filter(|line| {
            !line.is_empty()
                && *line != "npm error"
                && !line.starts_with("npm warn")
                && !line.starts_with("npm error A complete log")
        })
    };
    let line = lines()
        .find(|line| {
            line.starts_with("error:")
                || line.starts_with("npm error network request")
                || line.starts_with("npm error notsup")
        })
        .or_else(|| lines().next_back())?;
    Some(line.chars().take(240).collect())
}
