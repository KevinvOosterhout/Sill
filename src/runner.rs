use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

mod environment;
mod output;

pub(crate) use output::plain_output;
use output::{AnsiStream, Chunk, Output};

const READ_SIZE: usize = 4096;
const QUEUE_SIZE: usize = 32;

#[derive(Hash, Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunKind {
    Run,
    Build,
    Test,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TaskState {
    #[default]
    Ready,
    Running,
    Stopping,
    Succeeded,
    Failed,
    Stopped,
}

impl fmt::Display for RunKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Run => "Run",
            Self::Build => "Build",
            Self::Test => "Test",
        })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RunConfig {
    pub name: String,
    pub kind: RunKind,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: PathBuf,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_files: Vec<PathBuf>,
    #[serde(default = "inherit_env_by_default", skip_serializing_if = "is_true")]
    pub inherit_env: bool,
}

fn inherit_env_by_default() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

pub(crate) type Environment = BTreeMap<String, String>;
pub(crate) use environment::prepend_python_path;

impl RunConfig {
    pub(crate) fn resolved_env(&self, root: &Path) -> io::Result<Environment> {
        environment::resolve(root, &self.env_files, &self.env)
    }

    pub(crate) fn load_env(&self, root: &Path) -> io::Result<Receiver<io::Result<Environment>>> {
        let config = self.clone();
        let project = root.to_owned();
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("Run environment files".into())
            .spawn(move || {
                let _ = sender.send(config.resolved_env(&project));
            })?;
        Ok(receiver)
    }
}

struct PendingJob {
    environment: Receiver<io::Result<Environment>>,
    root: PathBuf,
    config: RunConfig,
    interactive: bool,
    recording: Option<(File, u64)>,
    stdin: Option<File>,
    python_path: Option<PathBuf>,
}

struct Job {
    child: Child,
    output: Receiver<Chunk>,
    input: Option<SyncSender<String>>,
    name: String,
    kind: RunKind,
    exit: Option<(ExitStatus, Instant)>,
    stopping: bool,
}

pub struct Runner {
    job: Option<Job>,
    pending: Option<PendingJob>,
    output: Output,
    color_output: bool,
    status: String,
    state: TaskState,
    task_name: Option<String>,
    started_at: Option<Instant>,
    finished_at: Option<Instant>,
    exit_code: Option<i32>,
    output_revision: u64,
    working_directory: PathBuf,
}

impl Default for Runner {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Runner {
    fn new(color_output: bool) -> Self {
        Self {
            job: None,
            pending: None,
            output: Output::default(),
            color_output,
            status: "Ready".into(),
            state: TaskState::Ready,
            task_name: None,
            started_at: None,
            finished_at: None,
            exit_code: None,
            output_revision: 0,
            working_directory: PathBuf::new(),
        }
    }

    pub(crate) fn for_output() -> Self {
        Self::new(true)
    }

    pub fn start(&mut self, root: &Path, config: &RunConfig) -> io::Result<()> {
        self.start_job(root, config, false, None, None, None)
    }

    pub fn start_interactive(&mut self, root: &Path, config: &RunConfig) -> io::Result<()> {
        self.start_job(root, config, true, None, None, None)
    }

    pub(crate) fn start_with_python_path(
        &mut self,
        root: &Path,
        config: &RunConfig,
        interactive: bool,
        directory: &Path,
    ) -> io::Result<()> {
        self.start_job(root, config, interactive, None, None, Some(directory))
    }

    pub fn start_recording(
        &mut self,
        root: &Path,
        config: &RunConfig,
        stdout: &Path,
        limit: u64,
    ) -> io::Result<()> {
        self.start_job(
            root,
            config,
            false,
            Some((File::create(stdout)?, limit)),
            None,
            None,
        )
    }

    pub fn start_filter(
        &mut self,
        root: &Path,
        config: &RunConfig,
        stdin: File,
        stdout: &Path,
        limit: u64,
    ) -> io::Result<()> {
        self.start_job(
            root,
            config,
            false,
            Some((File::create(stdout)?, limit)),
            Some(stdin),
            None,
        )
    }

    fn start_job(
        &mut self,
        root: &Path,
        config: &RunConfig,
        interactive: bool,
        recording: Option<(File, u64)>,
        stdin: Option<File>,
        python_path: Option<&Path>,
    ) -> io::Result<()> {
        if self.is_running() {
            return Err(io::Error::other("A command is already running"));
        }

        self.clear();
        self.working_directory = root.join(&config.cwd);
        self.task_name = Some(config.name.clone());
        self.started_at = None;
        self.finished_at = None;
        self.exit_code = None;
        if config.env_files.is_empty() && python_path.is_none() {
            let result = spawn_job(
                root,
                config,
                &config.env,
                interactive,
                recording,
                stdin,
                self.color_output,
            );
            return self.finish_start(result);
        }
        match config.load_env(root) {
            Ok(environment) => {
                self.status = format!("Loading environment for {}…", config.name);
                self.state = TaskState::Running;
                self.pending = Some(PendingJob {
                    environment,
                    root: root.to_owned(),
                    config: config.clone(),
                    interactive,
                    recording,
                    stdin,
                    python_path: python_path.map(Path::to_owned),
                });
                Ok(())
            }
            Err(error) => self.finish_start(Err(error)),
        }
    }

    fn finish_start(&mut self, result: io::Result<Job>) -> io::Result<()> {
        match result {
            Ok(job) => {
                self.status = format!("Running {}…", job.name);
                self.state = TaskState::Running;
                self.started_at = Some(Instant::now());
                self.job = Some(job);
                Ok(())
            }
            Err(error) => {
                self.status = format!(
                    "Could not start {}",
                    self.task_name.as_deref().unwrap_or("task")
                );
                self.state = TaskState::Failed;
                self.output.append(format!("{error}\n").into());
                self.output_revision = self.output_revision.wrapping_add(1);
                Err(error)
            }
        }
    }

    pub fn send_line(&self, line: &str) -> io::Result<()> {
        let input = self
            .job
            .as_ref()
            .filter(|job| job.exit.is_none() && !job.stopping)
            .and_then(|job| job.input.as_ref())
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "The debugger has closed"))?;
        match input.try_send(format!("{line}\n")) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "The debugger is still reading earlier commands",
            )),
            Err(TrySendError::Disconnected(_)) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "The debugger has closed its input",
            )),
        }
    }

    pub fn stop(&mut self) {
        if self.pending.take().is_some() {
            self.status = format!("{} stopped", self.task_name.as_deref().unwrap_or("Task"));
            self.state = TaskState::Stopped;
        }
        if let Some(job) = &mut self.job
            && job.exit.is_none()
            && !job.stopping
        {
            match terminate(&mut job.child) {
                Ok(()) => {
                    job.stopping = true;
                    self.status = format!("Stopping {}…", job.name);
                    self.state = TaskState::Stopping;
                }
                Err(error) => {
                    self.status = format!("Could not stop {}", job.name);
                    self.output.append(format!("\n{error}\n").into());
                    self.output_revision = self.output_revision.wrapping_add(1);
                }
            }
        }
    }

    pub fn poll(&mut self) {
        if let Some(pending) = self.pending.take() {
            let environment = match pending.environment.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Disconnected) => Err(io::Error::other(
                    "The environment file reader stopped unexpectedly.",
                )),
                Err(TryRecvError::Empty) => {
                    self.pending = Some(pending);
                    return;
                }
            };
            let result = environment.and_then(|mut environment| {
                if let Some(directory) = &pending.python_path {
                    prepend_python_path(&mut environment, directory, pending.config.inherit_env)?;
                }
                spawn_job(
                    &pending.root,
                    &pending.config,
                    &environment,
                    pending.interactive,
                    pending.recording,
                    pending.stdin,
                    self.color_output,
                )
            });
            let _ = self.finish_start(result);
        }
        let Some(job) = &mut self.job else { return };
        let mut output_drained = false;
        // A noisy process cannot monopolize an entire UI frame.
        for _ in 0..QUEUE_SIZE {
            match job.output.try_recv() {
                Ok(chunk) => {
                    self.output.append(chunk);
                    self.output_revision = self.output_revision.wrapping_add(1);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    output_drained = true;
                    break;
                }
            }
        }

        if job.exit.is_none() {
            match observe_exit(&mut job.child) {
                Ok(Some(status)) => job.exit = Some((status, Instant::now())),
                Ok(None) => {}
                Err(error) => {
                    self.status = format!("Could not monitor {}", job.name);
                    self.state = TaskState::Failed;
                    self.finished_at = Some(Instant::now());
                    self.output.append(format!("\n{error}\n").into());
                    self.output_revision = self.output_revision.wrapping_add(1);
                    if cfg!(unix) && error.raw_os_error() == Some(libc::ECHILD) {
                        self.job = None;
                    } else {
                        self.dispose_job();
                    }
                    return;
                }
            }
        }

        if let Some((status, ended)) = job.exit {
            self.finished_at = Some(ended);
            // A detached descendant can keep an inherited pipe open after exit.
            if output_drained || ended.elapsed() > Duration::from_secs(1) {
                self.status = completion(job, status);
                self.exit_code = status.code();
                self.state = if job.stopping {
                    TaskState::Stopped
                } else if status.success() {
                    TaskState::Succeeded
                } else {
                    TaskState::Failed
                };
                self.job = None;
            }
        }
    }

    pub fn is_running(&self) -> bool {
        self.job.is_some() || self.pending.is_some()
    }

    pub fn output(&self) -> &str {
        &self.output.text
    }

    pub(crate) fn display_output(&mut self, ui: &mut eframe::egui::Ui) -> eframe::egui::Response {
        self.output.ui(ui)
    }

    pub(crate) fn selected_output(&self) -> Option<&str> {
        self.output.selected_text()
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn state(&self) -> TaskState {
        self.state
    }

    pub(crate) fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    pub fn task_name(&self) -> Option<&str> {
        self.task_name.as_deref()
    }

    pub fn elapsed(&self) -> Option<Duration> {
        let started = self.started_at?;
        Some(
            self.finished_at
                .unwrap_or_else(Instant::now)
                .duration_since(started),
        )
    }

    pub fn clear(&mut self) {
        self.output = Output::default();
        self.output_revision = self.output_revision.wrapping_add(1);
    }

    pub(crate) fn output_revision(&self) -> u64 {
        self.output_revision
    }

    pub(crate) fn working_directory(&self) -> &Path {
        &self.working_directory
    }

    fn dispose_job(&mut self) {
        if let Some(mut job) = self.job.take()
            && job.exit.is_none()
        {
            let _ = terminate(&mut job.child);
            let _ = thread::Builder::new().spawn(move || {
                let _ = job.child.wait();
            });
        }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.dispose_job();
    }
}

fn spawn_job(
    root: &Path,
    config: &RunConfig,
    environment: &Environment,
    interactive: bool,
    recording: Option<(File, u64)>,
    stdin: Option<File>,
    color_output: bool,
) -> io::Result<Job> {
    if config.program.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Enter an executable for this configuration",
        ));
    }

    let cwd = root.join(&config.cwd).canonicalize()?;
    let program = Path::new(&config.program);
    let executable =
        if program.is_relative() && program.parent().is_some_and(|p| !p.as_os_str().is_empty()) {
            cwd.join(program)
        } else {
            program.to_owned()
        };
    let mut command = Command::new(executable);
    if !config.inherit_env {
        command.env_clear();
    }
    #[cfg(target_os = "macos")]
    if config.inherit_env {
        add_macos_tool_paths(&mut command);
    }
    command.args(&config.args);
    if color_output {
        configure_color(&mut command, config, environment);
    } else {
        command.env("NO_COLOR", "1");
    }
    command
        .current_dir(cwd)
        .envs(environment)
        .stdin(if let Some(stdin) = stdin {
            Stdio::from(stdin)
        } else if interactive {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn()?;

    let (sender, output) = mpsc::sync_channel(QUEUE_SIZE);
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let stdout_sender = sender.clone();
    let workers = thread::Builder::new()
        .spawn(move || read_output(stdout, stdout_sender, recording, color_output))
        .and_then(|_| {
            thread::Builder::new().spawn(move || read_output(stderr, sender, None, color_output))
        })
        .and_then(|_| child.stdin.take().map(start_input).transpose());
    let input = match workers {
        Ok(input) => input,
        Err(error) => {
            drop(output);
            let _ = terminate(&mut child);
            let _ = child.wait();
            return Err(error);
        }
    };
    Ok(Job {
        child,
        output,
        input,
        name: config.name.clone(),
        kind: config.kind,
        exit: None,
        stopping: false,
    })
}

fn configure_color(command: &mut Command, config: &RunConfig, environment: &Environment) {
    let configured = |key: &str| {
        let value = if cfg!(windows) {
            environment
                .iter()
                .find_map(|(name, value)| name.eq_ignore_ascii_case(key).then_some(value))
        } else {
            environment.get(key)
        };
        value
            .map(std::ffi::OsString::from)
            .or_else(|| config.inherit_env.then(|| std::env::var_os(key)).flatten())
    };
    if configured("NO_COLOR").is_some_and(|value| !value.is_empty())
        || ["FORCE_COLOR", "CLICOLOR_FORCE", "CLICOLOR"]
            .into_iter()
            .any(|key| configured(key).is_some())
    {
        return;
    }
    command.env("FORCE_COLOR", "1").env("CLICOLOR_FORCE", "1");

    let program = Path::new(&config.program)
        .file_name()
        .and_then(|name| name.to_str());
    if config.kind != RunKind::Run && matches!(program, Some("cargo" | "cargo.exe")) {
        let cargo_color = configured("CARGO_TERM_COLOR");
        if cargo_color.is_none() {
            command.env("CARGO_TERM_COLOR", "always");
        }
        if cargo_color.as_deref() != Some(std::ffi::OsStr::new("never"))
            && uses_default_libtest_color(config)
        {
            command.arg("--color=always");
            if configured("TERM").is_none_or(|term| term.is_empty() || term == "dumb") {
                command.env("TERM", "xterm-256color");
            }
        }
    }
}

fn uses_default_libtest_color(config: &RunConfig) -> bool {
    let Some(separator) = config.args.iter().position(|arg| arg == "--") else {
        return false;
    };
    let (cargo, harness) = config.args.split_at(separator);
    if config.kind != RunKind::Test
        || !cargo
            .iter()
            .find(|arg| !arg.starts_with('+'))
            .is_some_and(|arg| matches!(arg.as_str(), "test" | "t"))
    {
        return false;
    }
    // The structured Cargo runner selects libtest's pretty format. Leave other harnesses alone.
    let harness = &harness[1..];
    let pretty = harness.iter().any(|arg| arg == "--format=pretty")
        || harness
            .windows(2)
            .any(|args| args == ["--format", "pretty"]);
    pretty
        && !harness
            .iter()
            .any(|arg| matches!(arg.as_str(), "--" | "--color") || arg.starts_with("--color="))
}

fn start_input(mut stdin: impl Write + Send + 'static) -> io::Result<SyncSender<String>> {
    let (sender, receiver) = mpsc::sync_channel::<String>(4);
    thread::Builder::new().spawn(move || {
        for line in receiver {
            if stdin.write_all(line.as_bytes()).is_err() {
                break;
            }
        }
    })?;
    Ok(sender)
}

#[cfg(target_os = "macos")]
pub(crate) fn add_macos_tool_paths(command: &mut Command) {
    if let Some(path) = macos_tool_path() {
        command.env("PATH", path);
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn macos_tool_path() -> Option<std::ffi::OsString> {
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let mut paths: Vec<_> = std::env::split_paths(&inherited)
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    let mut add = |path| {
        if !paths.contains(&path) {
            paths.push(path);
        }
    };
    if let Some(home) = dirs::home_dir() {
        for directory in [".cargo/bin", ".local/bin", ".bun/bin", "Library/pnpm"] {
            add(home.join(directory));
        }
    }
    for directory in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ] {
        add(directory.into());
    }
    std::env::join_paths(paths).ok()
}

fn read_output(
    mut reader: impl Read,
    sender: SyncSender<Chunk>,
    mut recording: Option<(File, u64)>,
    color_output: bool,
) {
    let mut bytes = [0; READ_SIZE];
    let mut pending = Vec::with_capacity(READ_SIZE + 3);
    // Each pipe has independent ANSI state, even when the displayed text is interleaved.
    let mut ansi = color_output.then(AnsiStream::default);
    let mut send = |text: String| {
        if text.is_empty() {
            return true;
        }
        let chunk = match &mut ansi {
            Some(ansi) => ansi.parse(text),
            None => text.into(),
        };
        chunk.text.is_empty() || sender.send(chunk).is_ok()
    };
    loop {
        match reader.read(&mut bytes) {
            Ok(0) => {
                if !pending.is_empty() {
                    send(String::from_utf8_lossy(&pending).into_owned());
                }
                return;
            }
            Ok(count) => {
                if let Some((file, remaining)) = &mut recording {
                    let length = count.min(usize::try_from(*remaining).unwrap_or(usize::MAX));
                    if let Err(error) = file.write_all(&bytes[..length]) {
                        let _ = sender
                            .send(format!("\nCould not record task output: {error}\n").into());
                        recording = None;
                    } else {
                        *remaining -= length as u64;
                    }
                }
                pending.extend_from_slice(&bytes[..count]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                let _ = sender.send(format!("\nOutput read failed: {error}\n").into());
                return;
            }
        }
        if !send(decode_output(&mut pending)) {
            return;
        }
    }
}

fn decode_output(pending: &mut Vec<u8>) -> String {
    let mut text = String::new();
    let mut offset = 0;
    while offset < pending.len() {
        match std::str::from_utf8(&pending[offset..]) {
            Ok(valid) => {
                text.push_str(valid);
                offset = pending.len();
            }
            Err(error) => {
                let end = offset + error.valid_up_to();
                text.push_str(
                    std::str::from_utf8(&pending[offset..end]).expect("valid UTF-8 prefix"),
                );
                offset = end;
                let Some(length) = error.error_len() else {
                    break;
                };
                text.push(char::REPLACEMENT_CHARACTER);
                offset += length;
            }
        }
    }
    pending.drain(..offset);
    text
}

fn completion(job: &Job, status: ExitStatus) -> String {
    if job.stopping {
        return format!("{} stopped", job.name);
    }
    let outcome = match (job.kind, status.success()) {
        (RunKind::Run, true) => "Run completed",
        (RunKind::Run, false) => "Run failed",
        (RunKind::Build, true) => "Build succeeded",
        (RunKind::Build, false) => "Build failed",
        (RunKind::Test, true) => "Tests passed",
        (RunKind::Test, false) => "Tests failed",
    };
    if status.success() {
        outcome.into()
    } else {
        format!("{outcome} ({status})")
    }
}

#[cfg(unix)]
pub(crate) fn terminate(child: &mut Child) -> io::Result<()> {
    // The command starts a fresh process group. Its unreaped child PID is the
    // group ID, so a signal reaches shell scripts and their subprocesses.
    let result = unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    if result == 0 { Ok(()) } else { child.kill() }
}

#[cfg(not(unix))]
pub(crate) fn terminate(child: &mut Child) -> io::Result<()> {
    child.kill()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn observe_exit(child: &mut Child) -> io::Result<Option<ExitStatus>> {
    // Wait without reaping first so the PID cannot be reused before cleaning
    // up any group members left behind by a completed command.
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            child.id() as libc::id_t,
            info.as_mut_ptr(),
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result < 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            return Ok(None);
        }
        return Err(error);
    }
    if unsafe { info.assume_init().si_pid() } == 0 {
        return Ok(None);
    }
    let _ = terminate(child);
    child.wait().map(Some)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn observe_exit(child: &mut Child) -> io::Result<Option<ExitStatus>> {
    child.try_wait()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_output_requests_color_and_respects_explicit_settings() {
        let mut config = RunConfig {
            name: "Cargo test".into(),
            kind: RunKind::Test,
            program: "cargo".into(),
            args: ["+stable", "test", "--", "--format", "pretty"]
                .map(str::to_owned)
                .into(),
            cwd: PathBuf::new(),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: false,
        };
        let configure = |config: &RunConfig| {
            let mut command = Command::new(&config.program);
            configure_color(&mut command, config, &config.env);
            command
        };
        let command = configure(&config);
        assert!(command.get_envs().any(|(key, value)| {
            key == "CARGO_TERM_COLOR" && value.is_some_and(|value| value == "always")
        }));
        assert!(command.get_args().any(|arg| arg == "--color=always"));

        config.args.extend(["--color".into(), "never".into()]);
        assert_eq!(configure(&config).get_args().count(), 0);

        config.args.truncate(5);
        config.args.push("--".into());
        assert_eq!(configure(&config).get_args().count(), 0);

        config.args.pop();
        config.env.insert("CARGO_TERM_COLOR".into(), "never".into());
        let command = configure(&config);
        assert!(!command.get_envs().any(|(key, _)| key == "CARGO_TERM_COLOR"));
        assert_eq!(command.get_args().count(), 0);

        config.env.insert("NO_COLOR".into(), "1".into());
        let command = configure(&config);
        assert_eq!(command.get_envs().count(), 0);
        assert_eq!(command.get_args().count(), 0);
    }

    #[test]
    fn preserves_multibyte_text_across_read_boundaries() {
        let mut pending = b"ready \xe2\x82".to_vec();
        assert_eq!(decode_output(&mut pending), "ready ");
        pending.extend_from_slice(b"\xac \xff done");
        assert_eq!(decode_output(&mut pending), "€ � done");
        assert!(pending.is_empty());
    }

    #[cfg(unix)]
    fn shell_config(kind: RunKind, script: &str) -> RunConfig {
        RunConfig {
            name: "Fixture command".into(),
            kind,
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: PathBuf::new(),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: true,
        }
    }

    #[cfg(unix)]
    fn poll_until(runner: &mut Runner, test: impl Fn(&Runner) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            runner.poll();
            if test(runner) {
                return;
            }
            assert!(Instant::now() < deadline, "{}", runner.status());
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[test]
    fn streams_both_outputs_and_reports_exit_status() {
        let mut runner = Runner::default();
        let mut config = shell_config(
            RunKind::Test,
            "printf '%s' \"$SILL_TEST_ENV\"; printf 'test stderr' >&2; exit 7",
        );
        config
            .env
            .insert("SILL_TEST_ENV".into(), "test stdout".into());
        runner.start(Path::new("."), &config).unwrap();
        assert_eq!(runner.state(), TaskState::Running);
        poll_until(&mut runner, |runner| !runner.is_running());
        assert!(runner.output().contains("test stdout"));
        assert!(runner.output().contains("test stderr"));
        assert!(runner.status().contains("Tests failed"));
        assert!(runner.status().contains('7'));
        assert_eq!(runner.task_name(), Some("Fixture command"));
        assert_eq!(runner.state(), TaskState::Failed);
        assert!(runner.elapsed().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn interactive_task_receives_commands_while_output_is_polled() {
        let mut runner = Runner::default();
        let config = shell_config(
            RunKind::Test,
            "printf 'debug> '; IFS= read -r line && printf 'received %s\\n' \"$line\"",
        );
        runner.start_interactive(Path::new("."), &config).unwrap();
        poll_until(&mut runner, |runner| runner.output().contains("debug> "));
        runner.send_line("print(value)").unwrap();
        poll_until(&mut runner, |runner| !runner.is_running());
        assert!(runner.output().contains("received print(value)"));
        assert_eq!(runner.state(), TaskState::Succeeded);
        assert!(runner.send_line("continue").is_err());
    }

    #[test]
    fn existing_configuration_defaults_to_inheriting_the_environment() {
        let config: RunConfig =
            serde_json::from_str(r#"{"name":"Existing","kind":"run","program":"example"}"#)
                .unwrap();
        assert!(config.env_files.is_empty());
        assert!(config.inherit_env);
        let config = serde_json::to_value(config).unwrap();
        assert!(!config.as_object().unwrap().contains_key("env_files"));
        assert!(!config.as_object().unwrap().contains_key("inherit_env"));
    }

    #[cfg(unix)]
    #[test]
    fn captured_run_loads_ordered_files_and_isolates_the_environment() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path();
        std::fs::create_dir(root.join("app"))?;
        std::fs::write(root.join(".env"), "export COLOR=blue\nA=first\nB=first\n")?;
        std::fs::write(
            root.join(".env.local"),
            "COLOR='green # kept' # ignored\nA=second\nB=second\n",
        )?;
        let mut config = shell_config(
            RunKind::Run,
            "printf '%s|%s|%s|%s' \"$COLOR\" \"$A\" \"$B\" \"${HOME-unset}\"",
        );
        config.cwd = "app".into();
        config.env_files = vec![".env".into(), root.join(".env.local")];
        config.env.insert("B".into(), "explicit".into());
        config.inherit_env = false;
        let mut runner = Runner::default();
        runner.start(root, &config)?;
        assert!(runner.is_running());
        assert!(runner.status().contains("Loading environment"));
        poll_until(&mut runner, |runner| !runner.is_running());
        assert_eq!(runner.output(), "green # kept|second|explicit|unset");
        assert_eq!(runner.state(), TaskState::Succeeded);

        config.env_files[1] = "broken.env".into();
        std::fs::write(root.join("broken.env"), "A=second\nB=\"sensitive data\n")?;
        runner.start(root, &config)?;
        poll_until(&mut runner, |runner| !runner.is_running());
        assert_eq!(runner.state(), TaskState::Failed);
        assert!(runner.output().contains("broken.env"));
        assert!(runner.output().contains("Line 2"));
        assert!(!runner.output().contains("sensitive data"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn stopping_environment_loading_does_not_launch_the_task() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path();
        std::fs::write(root.join(".env"), "KEY=value\n")?;
        let mut config = shell_config(RunKind::Run, "touch launched");
        config.env_files = vec![".env".into()];
        let mut runner = Runner::default();
        runner.start(root, &config)?;
        runner.stop();
        runner.poll();
        assert_eq!(runner.state(), TaskState::Stopped);
        assert!(!runner.is_running());
        assert!(!root.join("launched").exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn stop_ends_the_process_group_and_unterminated_output_is_visible() {
        let mut runner = Runner::default();
        let config = shell_config(RunKind::Run, "sleep 30 & printf 'started'; wait");
        runner.start(Path::new("."), &config).unwrap();
        poll_until(&mut runner, |runner| runner.output().contains("started"));
        runner.stop();
        assert_eq!(runner.state(), TaskState::Stopping);
        poll_until(&mut runner, |runner| !runner.is_running());
        assert!(runner.status().contains("stopped"));
        assert_eq!(runner.state(), TaskState::Stopped);
    }
}
