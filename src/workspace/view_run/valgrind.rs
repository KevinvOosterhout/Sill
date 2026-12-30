use crate::{
    debugger::{cargo_executable, cargo_instrumentation},
    runner::{RunConfig, RunKind, Runner, TaskState},
    testing::{self, TestCase},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    io::BufReader,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

enum Phase {
    Build {
        artifact: tempfile::NamedTempFile,
        arguments: Vec<String>,
    },
    Resolving(Receiver<Result<(PathBuf, Vec<String>), String>>),
    Memcheck,
    Reading(Receiver<Result<Vec<TestCase>, String>>),
}

#[derive(Default)]
pub(super) struct State {
    config: Option<RunConfig>,
    runner: Runner,
    tmp: Option<tempfile::TempDir>,
    phase: Option<Phase>,
    error: Option<String>,
    results: Option<Vec<TestCase>>,
}

impl State {
    pub(super) fn is_open(&self) -> bool {
        self.config.is_some()
    }

    pub(super) fn open(&mut self, config: RunConfig) {
        *self = Self {
            config: Some(config),
            ..Self::default()
        };
    }

    pub(super) fn take_results(&mut self) -> Option<Vec<TestCase>> {
        self.results.take()
    }

    fn start(&mut self, root: &Path) -> Result<(), String> {
        let config = self.config.clone().ok_or("Select a Run configuration.")?;
        self.error = None;
        self.tmp = Some(tempfile::tempdir().map_err(|error| error.to_string())?);
        if is_cargo(&config.program) {
            let (build, arguments) = cargo_instrumentation(root, &config)?;
            let artifact = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
            self.runner
                .start_recording(root, &build, artifact.path(), 24 * 1024 * 1024)
                .map_err(|error| format!("Couldn’t build for Valgrind. {error}"))?;
            self.phase = Some(Phase::Build {
                artifact,
                arguments,
            });
            Ok(())
        } else {
            self.start_memcheck(root, config)
        }
    }

    fn start_memcheck(&mut self, root: &Path, config: RunConfig) -> Result<(), String> {
        let temporary = self
            .tmp
            .as_ref()
            .ok_or("The Valgrind output folder is unavailable.")?;
        let wrapped = memcheck(config, &temporary.path().join("memcheck.xml"));
        self.runner.start(root, &wrapped).map_err(|error| {
            format!("Couldn’t start Valgrind. Install Memcheck for this environment. {error}")
        })?;
        self.phase = Some(Phase::Memcheck);
        Ok(())
    }

    fn poll(&mut self, root: &Path, ctx: &egui::Context) {
        self.runner.poll();
        if self.runner.is_running() {
            ctx.request_repaint_after(Duration::from_millis(75));
            return;
        }
        let Some(phase) = self.phase.take() else {
            return;
        };
        match phase {
            Phase::Build {
                artifact,
                arguments,
            } if self.runner.state() == TaskState::Succeeded => {
                let (sender, receiver) = mpsc::sync_channel(1);
                let repaint = ctx.clone();
                let viewport = ctx.viewport_id();
                match std::thread::Builder::new()
                    .name("sill-valgrind-target".into())
                    .spawn(move || {
                        let result = artifact
                            .reopen()
                            .map_err(|error| error.to_string())
                            .and_then(|file| cargo_executable(BufReader::new(file)))
                            .map(|path| (path, arguments));
                        let _ = sender.send(result);
                        repaint.request_repaint_of(viewport);
                    }) {
                    Ok(_) => self.phase = Some(Phase::Resolving(receiver)),
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
            Phase::Resolving(receiver) => match receiver.try_recv() {
                Ok(Ok((executable, arguments))) => {
                    let mut config = self.config.clone().expect("Valgrind configuration");
                    config.program = executable.to_string_lossy().into();
                    config.args = arguments;
                    self.error = self.start_memcheck(root, config).err();
                }
                Ok(Err(error)) => self.error = Some(error),
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("The Valgrind executable reader stopped.".into())
                }
                Err(TryRecvError::Empty) => self.phase = Some(Phase::Resolving(receiver)),
            },
            Phase::Build { .. } => {
                self.error =
                    Some("The Cargo build did not complete. Review the build output.".into())
            }
            Phase::Memcheck if self.runner.state() == TaskState::Stopped => {
                self.error = Some("Valgrind was stopped.".into())
            }
            Phase::Memcheck => {
                let Some(directory) = self.tmp.take() else {
                    return;
                };
                let (sender, receiver) = mpsc::sync_channel(1);
                let root = root.to_owned();
                let successful = self.runner.state() == TaskState::Succeeded;
                let repaint = ctx.clone();
                let viewport = ctx.viewport_id();
                match std::thread::Builder::new()
                    .name("sill-valgrind-results".into())
                    .spawn(move || {
                        let path = directory.path().join("memcheck.xml");
                        let result = match testing::import_valgrind(&path, &root) {
                            Err(error)
                                if successful
                                    && error.to_string()
                                        == "No Valgrind error records were found." =>
                            {
                                Ok(Vec::new())
                            }
                            Err(error) => {
                                Err(format!("Couldn’t read the Valgrind report. {error}"))
                            }
                            Ok(cases) => Ok(cases),
                        };
                        let _ = sender.send(result);
                        repaint.request_repaint_of(viewport);
                    }) {
                    Ok(_) => self.phase = Some(Phase::Reading(receiver)),
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
            Phase::Reading(receiver) => match receiver.try_recv() {
                Ok(Ok(results)) => {
                    self.results = Some(results);
                    self.config = None;
                }
                Ok(Err(error)) => self.error = Some(error),
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("The Valgrind report worker stopped.".into())
                }
                Err(TryRecvError::Empty) => self.phase = Some(Phase::Reading(receiver)),
            },
        }
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context, root: &Path, dirty: bool) {
        if self.config.is_none() {
            return;
        }
        self.poll(root, ctx);
        let Some(config) = &self.config else { return };
        let busy = self.phase.is_some();
        let response = dialog::show(ctx, egui::Id::new("workspace-memcheck"), 640.0, |ui| {
            let close = dialog::header(ui, "Run with Valgrind Memcheck");
            ui.strong(&config.name);
            if dirty {
                ui.label("Save open files before checking the application.");
            }
            if busy {
                ui.label(self.runner.status());
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if !self.runner.output().is_empty() {
                egui::ScrollArea::both().max_height(280.0).show(ui, |ui| {
                    ui.monospace(self.runner.output());
                });
            }
            let (run, stop) = dialog::footer(ui, |ui| {
                let run = theme::primary_action(ui, !busy && !dirty, "Run Memcheck").clicked();
                let stop = self.runner.is_running() && ui.button("Stop").clicked();
                (run, stop)
            });
            (close, run, stop)
        });
        if response.inner.0 || response.should_close() {
            *self = Self::default();
        } else if response.inner.2 {
            self.runner.stop();
        } else if response.inner.1 {
            self.error = self.start(root).err();
        }
    }
}

fn is_cargo(program: &str) -> bool {
    Path::new(program)
        .file_stem()
        .and_then(|name| name.to_str())
        == Some("cargo")
}

fn memcheck(config: RunConfig, report: &Path) -> RunConfig {
    let mut args = vec![
        "--tool=memcheck".into(),
        "--leak-check=full".into(),
        "--xml=yes".into(),
        format!("--xml-file={}", report.display()),
        "--".into(),
        config.program,
    ];
    args.extend(config.args);
    RunConfig {
        name: format!("Valgrind · {}", config.name),
        program: "valgrind".into(),
        kind: RunKind::Run,
        args,
        ..config
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_argv_environment_and_working_directory() {
        let config = RunConfig {
            name: "Run".into(),
            program: "app path".into(),
            kind: RunKind::Run,
            args: vec!["argument;literal".into()],
            cwd: "dir path".into(),
            env: [("COLOR".into(), "true".into())].into(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        let wrapped = memcheck(config.clone(), Path::new("/tmp/sill-valgrind.xml"));
        assert_eq!(&wrapped.args[4..], ["--", "app path", "argument;literal"]);
        assert_eq!(wrapped.cwd, config.cwd);
        assert_eq!(wrapped.env, config.env);
    }
}
