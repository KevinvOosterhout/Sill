mod advanced;
mod launch;
mod panel;
mod session;
mod transport;

pub(crate) use session::Breakpoints;

use crate::editor::Editor;
use crate::lsp::{Position, Span};
use crate::python::Python;
use crate::runner::{RunConfig, Runner, TaskState};
use advanced::Step;
use eframe::egui;
use launch::{Launch, Plan};
use session::{BreakpointOptions, BreakpointSettings, Effect, Session};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;
use tempfile::NamedTempFile;

const MAX_SESSIONS: usize = 8;

#[derive(Clone, Copy)]
pub(crate) enum Command {
    Resume,
    Pause,
    StepOver,
    StepInto,
    StepOut,
    SmartStepInto,
    CompileReload,
    UpdateApplication,
    ForceStepOver,
    ForceStepInto,
    SuspendOtherThreads,
    SuspendThread,
    ReloadNatvis,
    StepIntoMyCode,
    ShowExecutionPoint,
    Evaluate,
    ViewBreakpoints,
    ToggleMuteBreakpoints,
}

impl Command {
    pub(crate) const ITEMS: &'static [(&'static str, &'static str, Self)] = &[
        ("Resume Program", "F9", Self::Resume),
        ("Pause Program", "", Self::Pause),
        ("Step Over", "F8", Self::StepOver),
        ("Step Into", "F7", Self::StepInto),
        ("Step Out", "Shift+F8", Self::StepOut),
        ("Smart Step Into", "", Self::SmartStepInto),
        ("Compile and Reload Modified Files", "", Self::CompileReload),
        ("Update Running Application", "", Self::UpdateApplication),
        ("Force Step Over", "", Self::ForceStepOver),
        ("Force Step Into", "", Self::ForceStepInto),
        ("Suspend Other Threads", "", Self::SuspendOtherThreads),
        ("Suspend Thread", "", Self::SuspendThread),
        ("Reload Natvis", "", Self::ReloadNatvis),
        ("Step Into My Code", "", Self::StepIntoMyCode),
        ("Show Execution Point", "", Self::ShowExecutionPoint),
        ("Evaluate Expression…", "", Self::Evaluate),
        ("View Breakpoints", "", Self::ViewBreakpoints),
        (
            "Mute or Unmute Breakpoints",
            "",
            Self::ToggleMuteBreakpoints,
        ),
    ];

    pub(crate) fn unavailable_reason(self) -> &'static str {
        match self {
            Self::Pause => "Start a debug target with a running thread to pause it.",
            Self::CompileReload | Self::UpdateApplication => {
                "Pause a local debugpy session in a Python stack frame."
            }
            Self::ForceStepInto => {
                "Pause in an LLDB or debugpy session to override its stepping rules."
            }
            Self::StepIntoMyCode => {
                "Pause in a debugpy stack frame to step using its project-only filter."
            }
            Self::SuspendOtherThreads | Self::SuspendThread => {
                "Pause a native LLDB session and select a thread. Choose a running thread to hold across the next resume."
            }
            Self::ReloadNatvis => "Open a project .natvis file and pause in an LLDB stack frame.",
            Self::SmartStepInto => {
                "Pause in a stack frame with a debug adapter that supports step targets."
            }
            Self::Evaluate => {
                "Pause the debugger and select a stack frame to evaluate expressions."
            }
            Self::ShowExecutionPoint => "Pause in a stack frame with an available source file.",
            _ => "Pause the debugger and wait for pending debug commands to finish.",
        }
    }
}

pub(crate) struct Debugger {
    sessions: Vec<Session>,
    project_root: PathBuf,
    selected: usize,
    notice: String,
    build: Runner,
    cargo: Option<CargoStage>,
    preparation: Option<Receiver<Result<Plan, String>>>,
    save_launch: Option<Launch>,
    selected_configuration: Option<RunConfig>,
    watches: Vec<String>,
    pinned_watches: std::collections::BTreeSet<String>,
    expression: String,
    target: panel::Target,
    process_id: String,
    target_port: String,
    adapter_port: String,
    browser_url: String,
    configure: bool,
    tab: panel::Tab,
    breakpoint_options: BreakpointOptions,
    edit_breakpoint: Option<(PathBuf, usize, BreakpointSettings)>,
    breakpoints_muted: bool,
    evaluation: Option<panel::EvaluationDialog>,
    step_targets: Option<panel::StepTargetDialog>,
}

enum CargoStage {
    Building {
        launch: Launch,
        output: NamedTempFile,
    },
    FindingExecutable(Receiver<Result<Launch, String>>),
}

impl Default for Debugger {
    fn default() -> Self {
        Self {
            sessions: Vec::new(),
            project_root: PathBuf::new(),
            selected: 0,
            notice: String::new(),
            build: Runner::default(),
            cargo: None,
            preparation: None,
            save_launch: None,
            selected_configuration: None,
            watches: Vec::new(),
            pinned_watches: Default::default(),
            expression: String::new(),
            target: panel::Target::BrowserLaunch,
            process_id: String::new(),
            target_port: String::new(),
            adapter_port: "8123".into(),
            browser_url: "http://localhost:3000".into(),
            configure: false,
            tab: panel::Tab::Frames,
            breakpoint_options: BreakpointOptions::new(),
            edit_breakpoint: None,
            breakpoints_muted: false,
            evaluation: None,
            step_targets: None,
        }
    }
}

impl Debugger {
    pub fn active(&self) -> bool {
        self.save_launch.is_some()
            || self.preparation.is_some()
            || self.cargo.is_some()
            || self.sessions.iter().any(Session::active)
    }

    pub(crate) fn python_process_output(&self) -> Option<&str> {
        self.sessions
            .get(self.selected)
            .filter(|session| session.is_python())
            .or_else(|| {
                self.sessions
                    .iter()
                    .rev()
                    .find(|session| session.is_python())
            })
            .map(|session| session.output.as_str())
    }

    pub(crate) fn browser_debug_endpoint(&self) -> Option<std::net::SocketAddr> {
        self.sessions
            .get(self.selected)
            .and_then(Session::browser_debug_endpoint)
            .or_else(|| {
                self.sessions
                    .iter()
                    .find_map(Session::browser_debug_endpoint)
            })
    }

    pub(crate) fn can_run_to_cursor(&self) -> bool {
        self.sessions
            .get(self.selected)
            .is_some_and(Session::can_run_to_cursor)
    }

    pub fn configuring(&self) -> bool {
        self.configure
            || self.edit_breakpoint.is_some()
            || self.evaluation.is_some()
            || self.step_targets.is_some()
    }

    pub(crate) fn can_stop(&self) -> bool {
        matches!(self.cargo, Some(CargoStage::FindingExecutable(_)))
            || self.build.state() == TaskState::Running
            || self.sessions.iter().any(Session::can_stop)
    }

    pub(crate) fn configuration(&self) -> Option<&RunConfig> {
        self.active()
            .then_some(self.selected_configuration.as_ref())
            .flatten()
    }

    pub(crate) fn command_enabled(&self, command: Command) -> bool {
        let session = self.sessions.get(self.selected);
        match command {
            Command::Resume | Command::StepOver | Command::StepInto | Command::StepOut => {
                session.is_some_and(Session::can_step)
            }
            Command::Pause => session.is_some_and(Session::can_pause),
            Command::SmartStepInto => session.is_some_and(Session::can_select_step_target),
            Command::CompileReload | Command::UpdateApplication => {
                session.is_some_and(Session::can_reload_source)
            }
            Command::ForceStepOver => {
                session.is_some_and(|session| session.can_advanced_step(Step::Over))
            }
            Command::ForceStepInto => {
                session.is_some_and(|session| session.can_advanced_step(Step::Into))
            }
            Command::StepIntoMyCode => {
                session.is_some_and(|session| session.can_advanced_step(Step::MyCode))
            }
            Command::SuspendOtherThreads => {
                session.is_some_and(|session| session.can_suspend_thread(true))
            }
            Command::SuspendThread => {
                session.is_some_and(|session| session.can_suspend_thread(false))
            }
            Command::ReloadNatvis => session.is_some_and(Session::can_reload_natvis),
            Command::Evaluate => session.is_some_and(Session::can_evaluate),
            Command::ShowExecutionPoint => self.frame_location().is_some(),
            Command::ViewBreakpoints | Command::ToggleMuteBreakpoints => true,
        }
    }

    pub(crate) fn show_repl_console(&mut self) {
        let Some(session) = self.sessions.get_mut(self.selected) else {
            return;
        };
        let Some(frame) = session.frame_token() else {
            return;
        };
        session.evaluation = session::Evaluation::Idle;
        self.evaluation = Some(panel::EvaluationDialog::console(self.selected, frame));
    }

    pub(crate) fn run_command(&mut self, command: Command, editor: &mut Editor) {
        if !self.command_enabled(command) {
            return;
        }
        match command {
            Command::Resume => self.control("continue"),
            Command::Pause => self.control("pause"),
            Command::StepOver => self.control("next"),
            Command::StepInto => self.control("stepIn"),
            Command::StepOut => self.control("stepOut"),
            Command::CompileReload | Command::UpdateApplication => {
                let session = &mut self.sessions[self.selected];
                let changed_only = matches!(command, Command::CompileReload);
                let documents = editor
                    .documents()
                    .iter()
                    .filter(|document| {
                        document.path.starts_with(&self.project_root)
                            && document
                                .path
                                .extension()
                                .is_some_and(|extension| extension == "py")
                            && (!changed_only || session.source_modified(document))
                    })
                    .collect::<Vec<_>>();
                let total = documents
                    .iter()
                    .map(|document| document.text.len())
                    .sum::<usize>();
                if documents.is_empty() {
                    session.notify(if changed_only {
                        "Open the Python source you changed since this debug session started."
                    } else {
                        "Open Python project modules to update their loaded function bodies."
                    });
                } else if documents.len() > 32 || total > 512 * 1024 {
                    session.notify("Reload up to 32 open Python files totaling at most 512 KiB. Close unrelated files and retry.");
                } else {
                    session.reload_python(&documents);
                }
                self.tab = panel::Tab::Output;
            }
            Command::ForceStepOver | Command::ForceStepInto | Command::StepIntoMyCode => {
                let mode = match command {
                    Command::ForceStepOver => Step::Over,
                    Command::ForceStepInto => Step::Into,
                    _ => Step::MyCode,
                };
                self.sessions[self.selected].advanced_step(mode, editor.breakpoints());
            }
            Command::SuspendOtherThreads | Command::SuspendThread => {
                self.sessions[self.selected]
                    .suspend_thread(matches!(command, Command::SuspendOtherThreads));
                self.tab = panel::Tab::Output;
            }
            Command::ReloadNatvis => {
                let session = &mut self.sessions[self.selected];
                if let Some(document) = editor.active_document().filter(|document| {
                    document.path.starts_with(&self.project_root)
                        && document
                            .path
                            .extension()
                            .is_some_and(|extension| extension.eq_ignore_ascii_case("natvis"))
                }) {
                    session.reload_natvis(&document.text);
                } else {
                    session.notify("Open the Natvis file inside this project before reloading it.");
                }
                self.tab = panel::Tab::Output;
            }
            Command::ShowExecutionPoint => self.reveal_frame(editor),
            Command::ViewBreakpoints => self.tab = panel::Tab::Breakpoints,
            Command::Evaluate => {
                let session = &mut self.sessions[self.selected];
                if let Some(frame) = session.frame_token() {
                    session.evaluation = session::Evaluation::Idle;
                    let selection = editor.selected_text().filter(|text| !text.contains('\n'));
                    self.evaluation = Some(panel::EvaluationDialog::new(
                        self.selected,
                        frame,
                        selection,
                    ));
                }
            }
            Command::SmartStepInto => {
                let session = &mut self.sessions[self.selected];
                if let Some(frame) = session.frame_token() {
                    session.request_step_targets();
                    self.step_targets = Some(panel::StepTargetDialog::new(self.selected, frame));
                }
            }
            Command::ToggleMuteBreakpoints => {
                self.breakpoints_muted = !self.breakpoints_muted;
                for session in &mut self.sessions {
                    session.mute_breakpoints(self.breakpoints_muted, editor.breakpoints());
                }
            }
        }
    }

    pub fn start(
        &mut self,
        root: &Path,
        config: &RunConfig,
        editor: &mut Editor,
        ctx: &egui::Context,
    ) {
        if self.active() {
            return;
        }
        self.notice.clear();
        self.project_root = root.to_owned();
        self.sessions.clear();
        self.selected_configuration = None;
        self.tab = panel::Tab::Frames;
        self.build.clear();
        if config.env_files.is_empty() {
            self.start_plan(launch::plan(root, config, &self.adapter_port), editor, ctx);
        } else {
            if editor.has_dirty() {
                self.notice = "Save your edits and start debugging again.".into();
                return;
            }
            let root = root.to_owned();
            let mut config = config.clone();
            let port = self.adapter_port.clone();
            let viewport = ctx.viewport_id();
            let context = ctx.clone();
            let (send, receive) = mpsc::channel();
            match std::thread::Builder::new()
                .name("Debug environment files".into())
                .spawn(move || {
                    let result = config
                        .resolved_env(&root)
                        .map_err(|error| error.to_string())
                        .and_then(|environment| {
                            config.env = environment;
                            config.env_files.clear();
                            launch::plan(&root, &config, &port)
                        });
                    if send.send(result).is_ok() {
                        context.request_repaint_of(viewport);
                    }
                }) {
                Ok(_) => self.preparation = Some(receive),
                Err(error) => {
                    self.notice = format!("Couldn’t start reading environment files. {error}")
                }
            }
        }
        if self.active() {
            self.selected_configuration = Some(config.clone());
        }
    }

    fn start_plan(&mut self, plan: Result<Plan, String>, editor: &mut Editor, ctx: &egui::Context) {
        self.notice.clear();
        if editor.has_dirty() {
            self.notice = "Files changed during debug startup. Save your edits and retry.".into();
            return;
        }
        match plan {
            Ok(Plan::Immediate(launch)) => self.start_session(launch, ctx),
            Ok(Plan::Cargo { build, launch }) => {
                let result = NamedTempFile::new().and_then(|output| {
                    self.build.start_recording(
                        &self.project_root,
                        &build,
                        output.path(),
                        32 * 1024 * 1024,
                    )?;
                    Ok(output)
                });
                match result {
                    Ok(output) => self.cargo = Some(CargoStage::Building { launch, output }),
                    Err(error) => {
                        self.tab = panel::Tab::Output;
                        self.notice = format!("Couldn’t build for debugging. {error}");
                    }
                }
            }
            Err(error) => self.notice = error,
        }
    }

    fn start_session(&mut self, launch: Launch, ctx: &egui::Context) {
        self.sessions.clear();
        self.selected = 0;
        match Session::start(launch, ctx) {
            Ok(mut session) => {
                session
                    .breakpoint_options
                    .clone_from(&self.breakpoint_options);
                session.breakpoints_muted = self.breakpoints_muted;
                self.sessions.push(session);
            }
            Err(error) => self.notice = format!("Couldn’t open the debug session. {error}"),
        }
    }

    pub fn poll(&mut self, editor: &mut Editor, ctx: &egui::Context) -> bool {
        if !editor.autosaving()
            && let Some(launch) = self.save_launch.take()
        {
            if editor.has_dirty() {
                self.notice = "Files remain unsaved. Review your edits and retry debugging.".into();
            } else {
                self.start_session(launch, ctx);
            }
        }
        if let Some(preparation) = self.preparation.take() {
            match preparation.try_recv() {
                Ok(plan) => self.start_plan(plan, editor, ctx),
                Err(TryRecvError::Disconnected) => {
                    self.notice = "The environment file reader stopped unexpectedly.".into();
                }
                Err(TryRecvError::Empty) => self.preparation = Some(preparation),
            }
        }
        self.poll_cargo(ctx);
        let mut stopped = None;
        for index in 0..self.sessions.len() {
            let session = &mut self.sessions[index];
            session.note_source_revisions(editor);
            let effects = session.poll(editor.breakpoints(), &self.watches, ctx);
            for effect in effects {
                match effect {
                    Effect::Reveal => stopped = Some(index),
                    Effect::StartChild { request, launch } => {
                        let slot =
                            (1..self.sessions.len()).find(|&index| !self.sessions[index].active());
                        let child = if slot.is_none() && self.sessions.len() >= MAX_SESSIONS {
                            Err("This debug session already has the maximum number of active targets.".into())
                        } else {
                            Session::start(launch, ctx).map(|mut session| {
                                session
                                    .breakpoint_options
                                    .clone_from(&self.breakpoint_options);
                                session.breakpoints_muted = self.breakpoints_muted;
                                session
                            })
                        };
                        self.sessions[index].answer(
                            request,
                            "startDebugging",
                            child.as_ref().err().map(String::as_str),
                        );
                        match (slot, child) {
                            (Some(slot), Ok(session)) => self.sessions[slot] = session,
                            (None, Ok(session)) => self.sessions.push(session),
                            _ => {}
                        }
                    }
                }
            }
        }

        if let Some(index) = stopped.filter(|&index| self.sessions[index].paused()) {
            self.selected = index;
            self.tab = panel::Tab::Frames;
            self.reveal_frame(editor);
        }
        self.update_execution_location(editor);
        stopped.is_some()
    }

    fn poll_cargo(&mut self, ctx: &egui::Context) {
        let Some(stage) = self.cargo.take() else {
            return;
        };
        match stage {
            CargoStage::Building { launch, output } => {
                self.build.poll();
                if self.build.is_running() {
                    self.cargo = Some(CargoStage::Building { launch, output });
                } else {
                    match self.build.state() {
                        TaskState::Succeeded => match find_cargo_executable(launch, output, ctx) {
                            Ok(result) => self.cargo = Some(CargoStage::FindingExecutable(result)),
                            Err(error) => {
                                self.cargo_error(format!("Couldn’t read Cargo output. {error}"))
                            }
                        },
                        TaskState::Stopped => self.notice = "Build for debugging stopped.".into(),
                        _ => {
                            self.cargo_error("Build for debugging failed. See Debug Output.".into())
                        }
                    }
                }
            }
            CargoStage::FindingExecutable(result) => match result.try_recv() {
                Ok(Ok(launch)) => self.start_session(launch, ctx),
                Ok(Err(message)) => self.cargo_error(message),
                Err(TryRecvError::Disconnected) => {
                    self.cargo_error("The Cargo output reader stopped unexpectedly.".into())
                }
                Err(TryRecvError::Empty) => {
                    self.cargo = Some(CargoStage::FindingExecutable(result))
                }
            },
        }
        if self.cargo.is_some() {
            ctx.request_repaint_after(Duration::from_millis(45));
        }
    }

    fn cargo_error(&mut self, message: String) {
        self.notice = message;
        self.tab = panel::Tab::Output;
    }

    pub fn update_breakpoints(&mut self, editor: &Editor, path: &Path) {
        let lines = editor.breakpoints().get(path);
        if let Some(options) = self.breakpoint_options.get_mut(path) {
            options.retain(|line, _| lines.is_some_and(|lines| lines.contains(line)));
            if options.is_empty() {
                self.breakpoint_options.remove(path);
            }
        }
        for session in &mut self.sessions {
            if let Some(options) = self.breakpoint_options.get(path) {
                session
                    .breakpoint_options
                    .insert(path.to_owned(), options.clone());
            } else {
                session.breakpoint_options.remove(path);
            }
            session.update_breakpoints(path, lines);
        }
    }

    pub(crate) fn run_to_cursor(&mut self, editor: &Editor, path: &Path, line: usize) {
        if let Some(session) = self.sessions.get_mut(self.selected) {
            session.run_to_cursor(path, line, editor.breakpoints().get(path));
            self.tab = panel::Tab::Output;
        }
    }

    pub(crate) fn edit_breakpoint(&mut self, path: PathBuf, line: usize) {
        let settings = self
            .breakpoint_options
            .get(&path)
            .and_then(|options| options.get(&line))
            .cloned()
            .unwrap_or_default();
        self.edit_breakpoint = Some((path, line, settings));
    }

    pub(crate) fn toggle_breakpoint_enabled(&mut self, editor: &Editor, path: &Path, line: usize) {
        if !editor
            .breakpoints()
            .get(path)
            .is_some_and(|lines| lines.contains(&line))
        {
            return;
        }
        let settings = self
            .breakpoint_options
            .entry(path.to_owned())
            .or_default()
            .entry(line)
            .or_default();
        settings.disabled = !settings.disabled;
        self.update_breakpoints(editor, path);
    }

    pub(crate) fn breakpoint_enabled(&self, path: &Path, line: usize) -> bool {
        !self
            .breakpoint_options
            .get(path)
            .and_then(|options| options.get(&line))
            .is_some_and(|settings| settings.disabled)
    }

    pub fn stop(&mut self) {
        if self.preparation.take().is_some() || self.save_launch.take().is_some() {
            self.notice = "Debug startup stopped.".into();
        }
        if matches!(self.cargo, Some(CargoStage::FindingExecutable(_))) {
            self.cargo = None;
            self.notice = "Build for debugging stopped.".into();
        }
        self.build.stop();
        for session in self.sessions.iter_mut().rev() {
            session.stop();
        }
    }

    pub(crate) fn can_control_all(&self, pause: bool) -> bool {
        self.sessions.iter().any(|session| {
            if pause {
                session.can_pause()
            } else {
                session.can_step()
            }
        })
    }

    pub(crate) fn control_all(&mut self, pause: bool) {
        for session in &mut self.sessions {
            session.control(if pause { "pause" } else { "continue" });
        }
    }

    pub fn control(&mut self, command: &str) {
        if let Some(session) = self.sessions.get_mut(self.selected) {
            session.control(command);
        }
    }

    fn reveal_frame(&mut self, editor: &mut Editor) {
        if let Some((path, line, column)) = self.frame_location()
            && let Err(error) = jump(editor, path, line, column)
        {
            self.notice = format!("Couldn’t open debug source. {error}");
        }
    }

    pub(crate) fn hover_value(&self, path: &Path, name: &str) -> Option<String> {
        let session = self.sessions.get(self.selected)?;
        if !session.paused() || self.frame_location()?.0 != path || name.is_empty() {
            return None;
        }
        // Never evaluate hovered source. Only display data already returned for this frame.
        let variable = session
            .scopes
            .iter()
            .filter(|s| !s.expensive)
            .filter_map(|s| session.variables.get(&s.variables_reference)?.as_ref())
            .flatten()
            .find(|var| var.name == name)?;
        Some(format!(
            "{name} = {}",
            variable.value.chars().take(1000).collect::<String>()
        ))
    }

    pub(crate) fn inline_values(&self, path: &Path) -> Option<crate::editor::Hint> {
        let session = self.sessions.get(self.selected)?;
        let (source, line, _) = self.frame_location()?;
        if path != source || !session.paused() {
            return None;
        }
        let values = session
            .scopes
            .iter()
            .filter(|s| !s.expensive)
            .filter_map(|s| session.variables.get(&s.variables_reference)?.as_ref())
            .flatten()
            .take(4)
            .map(|v| {
                format!(
                    "{} = {}",
                    v.name.chars().take(24).collect::<String>(),
                    v.value
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(42)
                        .collect::<String>()
                )
            })
            .collect::<Vec<_>>();
        (!values.is_empty()).then(|| crate::editor::Hint {
            position: crate::lsp::Position {
                line: (line - 1) as u32,
                character: 0,
            },
            label: values.join("  ·  "),
        })
    }

    fn frame_location(&self) -> Option<(&Path, usize, usize)> {
        let session = self.sessions.get(self.selected)?;
        let frame = session
            .frames
            .iter()
            .find(|frame| Some(frame.id) == session.selected_frame)?;
        frame.location()
    }

    fn update_execution_location(&self, editor: &mut Editor) {
        editor.set_debug_location(self.frame_location().map(|(path, line, _)| (path, line)));
    }

    pub(crate) fn force_run_to_cursor(&mut self, editor: &Editor, path: &Path, line: usize) {
        if let Some(session) = self.sessions.get_mut(self.selected) {
            session.force_run_to_cursor(path, line, editor.breakpoints());
        }
    }

    pub(crate) fn can_resume_thread(&self) -> bool {
        self.sessions
            .get(self.selected)
            .is_some_and(Session::can_resume_thread)
    }

    pub(crate) fn resume_thread(&mut self) {
        if let Some(session) = self.sessions.get_mut(self.selected) {
            session.resume_thread();
        }
    }

    pub(crate) fn add_temporary_breakpoint(&mut self, editor: &Editor, path: &Path, line: usize) {
        if let Some(session) = self.sessions.get_mut(self.selected) {
            session.arm_temporary_breakpoint(path, line, editor.breakpoints().get(path), false);
        }
    }

    pub(crate) fn can_resume_threads(&self) -> bool {
        self.sessions
            .get(self.selected)
            .is_some_and(Session::can_step)
    }

    pub(crate) fn open_wait_for_process(&mut self) {
        if !self.active() {
            self.process_id.clear();
            self.target = panel::Target::NativeWait;
            self.open_configuration();
        }
    }

    pub(crate) fn can_jump_to_line(&self) -> bool {
        self.sessions
            .get(self.selected)
            .is_some_and(Session::can_goto)
    }

    pub(crate) fn jump_to_line(&mut self, path: &Path, line: usize) {
        if let Some(session) = self.sessions.get_mut(self.selected)
            && session.can_goto()
            && let Some(frame) = session.frame_token()
        {
            session.request_goto_targets(path, line);
            let mut dialog = panel::StepTargetDialog::new(self.selected, frame);
            dialog.jump = true;
            self.step_targets = Some(dialog);
        }
    }

    pub(crate) fn can_restart_frame(&self) -> bool {
        self.sessions
            .get(self.selected)
            .is_some_and(Session::can_restart_frame)
    }

    pub(crate) fn restart_frame(&mut self) {
        if let Some(session) = self.sessions.get_mut(self.selected) {
            session.restart_frame();
        }
    }

    pub fn open_process_configuration(&mut self) {
        if !self.active() {
            self.target = panel::Target::Native;
            self.open_configuration();
        }
    }

    pub fn open_configuration(&mut self) {
        if !self.active() {
            self.notice.clear();
            self.configure = true;
        }
    }

    fn start_from_dialog(
        &mut self,
        root: &Path,
        python: &Python,
        editor: &mut Editor,
        ctx: &egui::Context,
    ) {
        self.notice.clear();
        let launch = self.dialog_launch(root, python);
        match launch {
            Ok(launch) => {
                let waiting = launch.request == launch::Request::Launch && editor.has_dirty();
                if waiting && let Err(error) = editor.start_save(ctx, &editor.dirty_paths(), false)
                {
                    self.notice = format!("Couldn’t save files before debugging. {error}");
                    return;
                }
                self.project_root = root.to_owned();
                self.configure = false;
                self.tab = panel::Tab::Frames;
                self.build.clear();
                self.selected_configuration = None;
                if waiting {
                    self.save_launch = Some(launch);
                } else {
                    self.start_session(launch, ctx);
                }
            }
            Err(message) => self.notice = message,
        }
    }
}

impl Drop for Debugger {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) fn cargo_instrumentation(
    root: &Path,
    config: &RunConfig,
) -> Result<(RunConfig, Vec<String>), String> {
    let Plan::Cargo { build, launch } = launch::cargo_plan(root, config)? else {
        return Err("Choose a Cargo run or test configuration.".into());
    };
    let args = serde_json::from_value(launch.arguments["args"].clone())
        .map_err(|error| error.to_string())?;
    Ok((build, args))
}

pub(crate) fn cargo_executable(output: impl io::BufRead) -> Result<PathBuf, String> {
    launch::cargo_executable(output)
}

fn find_cargo_executable(
    mut launch: Launch,
    output: NamedTempFile,
    ctx: &egui::Context,
) -> io::Result<Receiver<Result<Launch, String>>> {
    let (send, receive) = mpsc::channel();
    let viewport = ctx.viewport_id();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("Cargo debug executable".into())
        .spawn(move || {
            let result = output
                .reopen()
                .map_err(|error| error.to_string())
                .and_then(|file| launch::cargo_executable(BufReader::new(file)))
                .map(|program| {
                    launch.arguments["program"] = serde_json::json!(program);
                    launch
                });
            if send.send(result).is_ok() {
                ctx.request_repaint_of(viewport);
            }
        })?;
    Ok(receive)
}

fn jump(editor: &mut Editor, path: &Path, line: usize, column: usize) -> io::Result<()> {
    let point = Position {
        line: u32::try_from(line.saturating_sub(1)).unwrap_or(u32::MAX),
        character: u32::try_from(column.saturating_sub(1)).unwrap_or(u32::MAX),
    };
    editor.jump_to(
        path,
        Span {
            start: point,
            end: point,
        },
    )
}

#[cfg(all(test, unix))]
mod integration_tests {
    use super::*;
    use crate::runner::RunKind;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use std::time::Instant;

    #[test]
    #[ignore = "requires Cargo, lldb-dap, and OS permission to debug child processes"]
    fn real_lldb_builds_and_debugs_a_cargo_binary() -> Result<(), Box<dyn std::error::Error>> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"sill_debug_fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )?;
        fs::create_dir(root.join("src"))?;
        fs::write(root.join(".env"), "SILL_DEBUG_ANSWER=42\n")?;
        let source = root.join("src/main.rs");
        fs::write(
            &source,
            "fn main() {\n    let answer = std::env::var(\"SILL_DEBUG_ANSWER\").unwrap();\n    println!(\"answer={answer}\");\n}\n",
        )?;
        let config = RunConfig {
            name: "Cargo Rust fixture".into(),
            kind: RunKind::Run,
            program: "cargo".into(),
            args: vec!["run".into(), "--offline".into()],
            cwd: PathBuf::from("."),
            env: BTreeMap::from([(
                "CARGO_TARGET_DIR".into(),
                root.join("target").to_string_lossy().into_owned(),
            )]),
            env_files: vec![".env".into()],
            inherit_env: true,
        };
        let mut editor = Editor::default();
        editor.open(&source)?;
        editor.toggle_breakpoint(&source, 3)?;
        let context = egui::Context::default();
        let mut debugger = Debugger::default();
        debugger.start(&root, &config, &mut editor, &context);
        wait_until(
            &mut debugger,
            &mut editor,
            &context,
            "Rust breakpoint",
            |debugger| debugger.frame_location().is_some(),
        );
        assert_eq!(
            debugger
                .frame_location()
                .map(|(path, line, _)| (path, line)),
            Some((source.as_path(), 3))
        );

        editor.toggle_breakpoint(&source, 3)?;
        debugger.update_breakpoints(&editor, &source);
        debugger.control("continue");
        wait_until(
            &mut debugger,
            &mut editor,
            &context,
            "Rust exit",
            |debugger| !debugger.active(),
        );
        assert!(debugger.sessions[0].output.contains("answer=42"));
        Ok(())
    }

    #[test]
    #[ignore = "requires a Python interpreter with debugpy installed"]
    fn real_debugpy_hits_breakpoint_and_shows_watch() -> Result<(), Box<dyn std::error::Error>> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let source = root.join("main.py");
        fs::write(&source, "answer = 42\nprint(f'answer={answer}')\n")?;
        let config = RunConfig {
            name: "Python fixture".into(),
            kind: RunKind::Run,
            program: std::env::var("SILL_DEBUGPY_PYTHON").unwrap_or_else(|_| "python3".into()),
            args: vec!["-u".into(), "main.py".into()],
            cwd: PathBuf::from("."),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        let mut editor = Editor::default();
        editor.open(&source)?;
        editor.toggle_breakpoint(&source, 2)?;
        let context = egui::Context::default();
        let mut debugger = Debugger::default();
        debugger.watches.push("answer".into());
        debugger.start(&root, &config, &mut editor, &context);
        wait_until(
            &mut debugger,
            &mut editor,
            &context,
            "Python watch",
            |debugger| {
                debugger.sessions[0]
                    .watch_values
                    .get("answer")
                    .is_some_and(|value| value == "42")
            },
        );
        assert_eq!(
            debugger
                .frame_location()
                .map(|(path, line, _)| (path, line)),
            Some((source.as_path(), 2))
        );
        debugger.control("continue");
        wait_until(
            &mut debugger,
            &mut editor,
            &context,
            "Python exit",
            |debugger| !debugger.active(),
        );
        assert!(debugger.sessions[0].output.contains("answer=42"));
        Ok(())
    }

    #[test]
    #[ignore = "requires debugpy and local loopback access"]
    fn real_debugpy_follows_a_python_subprocess() -> Result<(), Box<dyn std::error::Error>> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let child = root.join("child.py");
        fs::write(&child, "value = 42\nprint(f'child={value}')\n")?;
        fs::write(
            root.join("main.py"),
            "import subprocess, sys\nsubprocess.run([sys.executable, 'child.py'], check=True)\n",
        )?;
        let config = RunConfig {
            name: "Python parent".into(),
            kind: RunKind::Run,
            program: std::env::var("SILL_DEBUGPY_PYTHON").unwrap_or_else(|_| "python3".into()),
            args: vec!["-u".into(), "main.py".into()],
            cwd: PathBuf::from("."),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        let mut editor = Editor::default();
        editor.open(&child)?;
        editor.toggle_breakpoint(&child, 2)?;
        let ctx = egui::Context::default();
        let mut debugger = Debugger::default();
        debugger.start(&root, &config, &mut editor, &ctx);
        wait_until(
            &mut debugger,
            &mut editor,
            &ctx,
            "Python child breakpoint",
            |debugger| {
                debugger.selected != 0
                    && debugger
                        .frame_location()
                        .is_some_and(|(path, line, _)| path == child && line == 2)
            },
        );
        debugger.control("continue");
        wait_until(
            &mut debugger,
            &mut editor,
            &ctx,
            "Python parent and child exit",
            |debugger| !debugger.active(),
        );
        assert!(
            debugger
                .sessions
                .iter()
                .any(|session| session.output.contains("child=42"))
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires a Python interpreter with debugpy installed and local loopback access"]
    fn real_debugpy_reloads_modified_function_without_restarting()
    -> Result<(), Box<dyn std::error::Error>> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let source = root.join("main.py");
        let original = "def answer():\n    return 40\nprint(f'answer={answer()}')\n";
        fs::write(&source, original)?;
        let config = RunConfig {
            name: "Python reload fixture".into(),
            kind: RunKind::Run,
            program: std::env::var("SILL_DEBUGPY_PYTHON").unwrap_or_else(|_| "python3".into()),
            args: vec!["-u".into(), "main.py".into()],
            cwd: PathBuf::from("."),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        let mut editor = Editor::default();
        editor.open(&source)?;
        editor.toggle_breakpoint(&source, 3)?;
        let context = egui::Context::default();
        let mut debugger = Debugger::default();
        debugger.start(&root, &config, &mut editor, &context);
        wait_until(
            &mut debugger,
            &mut editor,
            &context,
            "Python reload fixture breakpoint",
            |debugger| debugger.command_enabled(Command::CompileReload),
        );
        editor.restore_revision(&root, &source, original.replace("return 40", "return 42"))?;
        debugger.run_command(Command::CompileReload, &mut editor);
        wait_until(
            &mut debugger,
            &mut editor,
            &context,
            "Python hot reload response",
            |debugger| {
                debugger.sessions[0]
                    .output
                    .contains("Updated 1 function bodies")
            },
        );
        assert_eq!(fs::read_to_string(&source)?, original);
        debugger.run_command(Command::StepIntoMyCode, &mut editor);
        wait_until(
            &mut debugger,
            &mut editor,
            &context,
            "Python project-only step",
            |debugger| {
                debugger.command_enabled(Command::StepIntoMyCode)
                    && debugger
                        .frame_location()
                        .is_some_and(|(_, line, _)| line == 2)
            },
        );
        debugger.control("continue");
        wait_until(
            &mut debugger,
            &mut editor,
            &context,
            "Python reload fixture exit",
            |debugger| !debugger.active(),
        );
        assert!(debugger.sessions[0].output.contains("answer=42"));
        Ok(())
    }

    #[test]
    #[ignore = "requires Node, the standalone js-debug release, and loopback socket access"]
    fn real_js_debug_hits_node_breakpoint_and_shows_watch() -> Result<(), Box<dyn std::error::Error>>
    {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let source = root.join("main.js");
        fs::write(
            &source,
            "const answer = 42;\nconsole.log('answer=' + answer);\n",
        )?;
        let adapter_path = std::env::var("SILL_JS_DEBUG_ADAPTER")?;
        let mut adapter = Runner::default();
        adapter.start(
            &root,
            &RunConfig {
                name: "js-debug server".into(),
                kind: RunKind::Run,
                program: "node".into(),
                args: vec![adapter_path, "0".into(), "127.0.0.1".into()],
                cwd: PathBuf::from("."),
                env: BTreeMap::new(),
                env_files: Vec::new(),
                inherit_env: true,
            },
        )?;
        let deadline = Instant::now() + Duration::from_secs(8);
        let port = loop {
            adapter.poll();
            if let Some(port) = adapter
                .output()
                .lines()
                .find_map(|line| line.strip_prefix("Debug server listening at 127.0.0.1:"))
                && port.parse::<u16>().is_ok()
            {
                break port.to_owned();
            }
            assert!(
                adapter.is_running() && Instant::now() < deadline,
                "{}",
                adapter.output()
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let config = RunConfig {
            name: "Node Fixture".into(),
            kind: RunKind::Run,
            program: "node".into(),
            args: vec!["main.js".into()],
            cwd: PathBuf::from("."),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        let mut editor = Editor::default();
        editor.open(&source)?;
        editor.toggle_breakpoint(&source, 2)?;
        let context = egui::Context::default();
        let mut debugger = Debugger::default();
        debugger.adapter_port = port;
        debugger.watches.push("answer".into());
        debugger.start(&root, &config, &mut editor, &context);
        wait_until(
            &mut debugger,
            &mut editor,
            &context,
            "Node watch",
            |debugger| {
                debugger
                    .sessions
                    .get(debugger.selected)
                    .and_then(|session| session.watch_values.get("answer"))
                    .is_some_and(|value| value == "42")
            },
        );
        assert_eq!(
            debugger
                .frame_location()
                .map(|(path, line, _)| (path, line)),
            Some((source.as_path(), 2))
        );
        debugger.control("continue");
        wait_until(
            &mut debugger,
            &mut editor,
            &context,
            "Node exit",
            |debugger| !debugger.active(),
        );
        assert!(
            debugger
                .sessions
                .iter()
                .any(|session| session.output.contains("answer=42"))
        );
        Ok(())
    }

    fn wait_until(
        debugger: &mut Debugger,
        editor: &mut Editor,
        context: &egui::Context,
        stage: &str,
        ready: impl Fn(&Debugger) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            debugger.poll(editor, context);
            if ready(debugger) {
                return;
            }
            if !debugger.active() || Instant::now() >= deadline {
                panic!(
                    "{stage} timed out\n{}\n{}\n{}\n{}",
                    debugger.notice,
                    debugger.build.output(),
                    debugger
                        .sessions
                        .get(debugger.selected)
                        .map_or("", Session::status),
                    debugger
                        .sessions
                        .get(debugger.selected)
                        .map_or("", |session| &session.output)
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
