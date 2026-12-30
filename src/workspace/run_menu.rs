use super::{Dock, Workspace, workflows::StopTarget};
use crate::{
    runner::{RunConfig, RunKind},
    testing::{self, FileCoverage, TestReport},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

#[derive(Clone, Copy)]
pub(super) enum Action {
    Rebuild,
    Profile,
    AttachProfiler,
    AttachWait,
    JumpExecution,
    RestartFrame,
    ResumeThreads,
    ResumeThread,
    ForceCursor,
    RestoreBreakpoint,
    TemporaryBreakpoint,
    ProfilerView,
    TypeScript,
    ImportValgrind,
    ImportTests,
    StopProcesses,
    Processes,
    AutoShow,
    PauseAll,
    ResumeAll,
    StopAll,
    ToggleBreakpoint,
    Coverage,
    CoverageManager,
    CoverageExport,
    HideCoverage,
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
        ("Rebuild Project", Self::Rebuild),
        ("Profile Selected Configuration…", Self::Profile),
        ("Attach Profiler to Process…", Self::AttachProfiler),
        ("Attach to an Unstarted Process…", Self::AttachWait),
        ("Jump Debug Execution to Line", Self::JumpExecution),
        ("Reset Debug Frame", Self::RestartFrame),
        ("Resume All Threads", Self::ResumeThreads),
        ("Resume Thread", Self::ResumeThread),
        ("Force Run to Cursor", Self::ForceCursor),
        ("Restore Breakpoint", Self::RestoreBreakpoint),
        ("Temporary Line Breakpoint", Self::TemporaryBreakpoint),
        ("Show Profiler", Self::ProfilerView),
        ("Show TypeScript Checks", Self::TypeScript),
        ("Import Valgrind XML Results", Self::ImportValgrind),
        ("Import Test Results…", Self::ImportTests),
        ("Stop Background Processes…", Self::StopProcesses),
        ("Show Running Processes", Self::Processes),
        ("Auto Show Running Processes", Self::AutoShow),
        ("Pause All Programs", Self::PauseAll),
        ("Resume All Programs", Self::ResumeAll),
        ("Stop All Debug Programs", Self::StopAll),
        ("Toggle Active Breakpoint Enabled", Self::ToggleBreakpoint),
        ("Show Coverage", Self::Coverage),
        ("Manage Coverage Reports…", Self::CoverageManager),
        ("Generate Coverage Report…", Self::CoverageExport),
        ("Hide Coverage", Self::HideCoverage),
    ];
}

#[derive(Default)]
pub(super) struct State {
    dialog: Option<Dialog>,
    pending: Option<Receiver<io::Result<ResultKind>>>,
    coverage_hidden: bool,
    auto_show: bool,
    saw_process: bool,
    last_profile: Option<PathBuf>,
}

impl State {
    pub(super) fn coverage_visible(&self) -> bool {
        !self.coverage_hidden
    }
    pub(super) fn show_coverage(&mut self) {
        self.coverage_hidden = false;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReportAction {
    Tests,
    Valgrind,
    ImportCoverage,
    ExportCoverage,
}

impl ReportAction {
    fn title(self) -> &'static str {
        match self {
            Self::Tests => "Import JUnit Test Results",
            Self::Valgrind => "Import Valgrind XML Results",
            Self::ImportCoverage => "Import LCOV Coverage",
            Self::ExportCoverage => "Export LCOV Coverage",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Tests | Self::Valgrind => "Path to an XML report",
            Self::ImportCoverage => "Path to an LCOV report",
            Self::ExportCoverage => "New LCOV output file",
        }
    }
}

enum Dialog {
    Rebuild,
    Profiler,
    Processes,
    Reports,
    Path { action: ReportAction, path: String },
    Profile { path: String, pid: Option<String> },
}

enum ResultKind {
    Tests(TestReport),
    Valgrind(TestReport),
    Coverage(Vec<FileCoverage>, std::time::SystemTime),
    Exported(PathBuf),
}

impl Workspace {
    pub(super) fn run_menu_open(&self) -> bool {
        self.run_menu.dialog.is_some()
    }

    pub(super) fn run_menu_enabled(&self, action: Action) -> bool {
        match action {
            Action::Rebuild => {
                !self.output_running(RunKind::Build) && self.cargo_rebuild().is_some()
            }
            Action::Profile => {
                profiler_supported()
                    && !self.output_running(RunKind::Run)
                    && self.project.configs.get(self.selected_config).is_some()
            }
            Action::AttachWait => !self.debugger.active(),
            Action::JumpExecution => {
                self.debugger.can_jump_to_line()
                    && self.editor.active_path().is_some()
                    && !self.editor.has_dirty()
            }
            Action::RestartFrame => self.debugger.can_restart_frame(),
            Action::ResumeThreads => self.debugger.can_resume_threads(),
            Action::ResumeThread => self.debugger.can_resume_thread(),
            Action::ForceCursor => {
                self.debugger.can_run_to_cursor()
                    && self.editor.active_path().is_some()
                    && !self.editor.has_dirty()
            }
            Action::RestoreBreakpoint => self.editor.can_restore_breakpoint(),
            Action::TemporaryBreakpoint => {
                self.debugger.can_run_to_cursor()
                    && self.editor.active_path().is_some()
                    && !self.editor.has_dirty()
            }
            Action::TypeScript => !self.output_running(RunKind::Build),
            Action::AttachProfiler => profiler_supported() && !self.output_running(RunKind::Run),
            Action::ImportValgrind | Action::ImportTests => self.run_menu.pending.is_none(),
            Action::StopProcesses => self.can_stop_active_task(),
            Action::PauseAll => self.debugger.can_control_all(true),
            Action::ResumeAll => self.debugger.can_control_all(false),
            Action::StopAll => self.debugger.can_stop(),
            Action::ToggleBreakpoint => self.active_breakpoint().is_some(),
            Action::Coverage | Action::CoverageExport | Action::HideCoverage => self.has_coverage(),
            _ => true,
        }
    }

    pub(super) fn run_run_menu(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Rebuild => self.run_menu.dialog = Some(Dialog::Rebuild),
            Action::AttachWait => {
                self.show_dock(Dock::Debug);
                self.debugger.open_wait_for_process();
            }
            Action::JumpExecution => {
                if let Some(path) = self.editor.active_path().map(Path::to_owned)
                    && let Some((line, _)) = self.editor.cursor_position()
                {
                    self.show_dock(Dock::Debug);
                    self.debugger.jump_to_line(&path, line);
                }
            }
            Action::RestartFrame => self.debugger.restart_frame(),
            Action::ResumeThreads => self.debugger.control("continue"),
            Action::ResumeThread => self.debugger.resume_thread(),
            Action::ForceCursor => {
                if let Some(doc) = self.editor.active_document() {
                    let path = doc.path.clone();
                    let line = doc.selection.start.line as usize + 1;
                    self.debugger.force_run_to_cursor(&self.editor, &path, line);
                    self.show_dock(Dock::Debug);
                }
            }
            Action::RestoreBreakpoint => {
                let result = self.editor.restore_breakpoint();
                self.record_error("Couldn’t restore breakpoint", result);
            }
            Action::TemporaryBreakpoint => {
                if let Some(doc) = self.editor.active_document() {
                    let path = doc.path.clone();
                    let line = doc.selection.start.line as usize + 1;
                    self.debugger
                        .add_temporary_breakpoint(&self.editor, &path, line);
                    self.show_dock(Dock::Debug);
                }
            }
            Action::ProfilerView => self.run_menu.dialog = Some(Dialog::Profiler),
            Action::TypeScript => {
                let executable = self.project.root.join("node_modules/.bin/tsc");
                let program = if executable.is_file() {
                    executable.to_string_lossy().into_owned()
                } else {
                    "tsc".into()
                };
                self.start_tool_task(&RunConfig {
                    name: "TypeScript Checks".into(),
                    kind: RunKind::Build,
                    program,
                    args: vec!["--noEmit".into(), "--pretty".into(), "false".into()],
                    cwd: PathBuf::new(),
                    env: Default::default(),
                    env_files: Vec::new(),
                    inherit_env: true,
                });
            }
            Action::Profile | Action::AttachProfiler => {
                self.run_menu.dialog = Some(Dialog::Profile {
                    path: String::new(),
                    pid: matches!(action, Action::AttachProfiler).then(String::new),
                })
            }
            Action::ImportValgrind | Action::ImportTests => {
                self.run_menu.dialog = Some(Dialog::Path {
                    action: if matches!(action, Action::ImportValgrind) {
                        ReportAction::Valgrind
                    } else {
                        ReportAction::Tests
                    },
                    path: String::new(),
                });
            }
            Action::StopProcesses => {
                let first = self.stop_targets().next();
                if let Some(first) = first {
                    self.project_tools.open_stop_task_picker(first);
                }
            }
            Action::Processes => self.run_menu.dialog = Some(Dialog::Processes),
            Action::AutoShow => self.run_menu.auto_show ^= true,
            Action::PauseAll => {
                self.show_dock(Dock::Debug);
                self.debugger.control_all(true);
            }
            Action::ResumeAll => {
                self.show_dock(Dock::Debug);
                self.debugger.control_all(false);
            }
            Action::StopAll => self.debugger.stop(),
            Action::ToggleBreakpoint => {
                if let Some((path, line)) = self.active_breakpoint() {
                    let path = path.to_path_buf();
                    self.debugger
                        .toggle_breakpoint_enabled(&self.editor, &path, line);
                }
            }
            Action::Coverage => self.open_coverage(),
            Action::CoverageManager => self.run_menu.dialog = Some(Dialog::Reports),
            Action::CoverageExport => {
                self.run_menu.dialog = Some(Dialog::Path {
                    action: ReportAction::ExportCoverage,
                    path: String::new(),
                })
            }
            Action::HideCoverage => self.hide_coverage(),
        }
        ctx.request_repaint();
    }

    pub(super) fn run_menu_ui(&mut self, ctx: &egui::Context) {
        let first = self.stop_targets().next();
        let running = first.is_some();
        if self.run_menu.auto_show
            && !self.run_menu.saw_process
            && let Some(target) = first
        {
            self.select_process(target);
        }
        self.run_menu.saw_process = running;
        self.poll_imported_report();
        let Some(mut page) = self.run_menu.dialog.take() else {
            return;
        };
        let mut done = false;
        let mut next = None;
        let response = dialog::show(ctx, egui::Id::new("workspace-run-menu"), 570.0, |ui| {
            match &mut page {
                Dialog::Rebuild => {
                    done |= dialog::header(ui, "Rebuild Project");
                    ui.label("Clear Cargo build artifacts for the selected configuration, then build it again.");
                    if theme::primary_action(
                        ui,
                        self.run_menu_enabled(Action::Rebuild),
                        "Clean and Build",
                    )
                    .clicked()
                        && let Some((clean, build)) = self.cargo_rebuild()
                    {
                        let mut label = build.clone();
                        label.name = format!("Rebuild {}", build.name);
                        self.launch_sequence(&label, [clean, build]);
                        done = true;
                    }
                }
                Dialog::Profiler => {
                    done |= dialog::header(ui, "Profiler");
                    if let Some(path) = self.run_menu.last_profile.clone() {
                        ui.label(path.display().to_string());
                        if ui.button("Show Capture Output").clicked() {
                            self.select_process(StopTarget::Output(RunKind::Run));
                            done = true;
                        }
                        if cfg!(target_os = "macos") && ui.button("Open Trace").clicked() {
                            self.open_in_system(path, false, ctx);
                            done = true;
                        } else if cfg!(target_os = "linux")
                            && ui
                                .add_enabled(
                                    !self.output_running(RunKind::Run),
                                    egui::Button::new("Inspect Capture"),
                                )
                                .clicked()
                        {
                            self.start_tool_task(&RunConfig {
                                name: "Profile Report".into(),
                                kind: RunKind::Run,
                                program: "perf".into(),
                                args: vec![
                                    "report".into(),
                                    "--stdio".into(),
                                    "-i".into(),
                                    path.to_string_lossy().into_owned(),
                                ],
                                cwd: PathBuf::new(),
                                env: Default::default(),
                                env_files: Vec::new(),
                                inherit_env: true,
                            });
                            done = true;
                        }
                    } else {
                        ui.weak("Choose Profile or Attach Profiler to record a capture.");
                    }
                }
                Dialog::Processes => {
                    done |= dialog::header(ui, "Running Processes");
                    let mut selected = None;
                    let mut stop = None;
                    for target in self.stop_targets() {
                        ui.horizontal(|ui| {
                            let name = match target {
                                StopTarget::Debug => self
                                    .debugger
                                    .configuration()
                                    .map_or("Debugger", |task| task.name.as_str()),
                                StopTarget::Output(kind) => {
                                    self.output_task_name(kind).unwrap_or("Task")
                                }
                                StopTarget::Run(id) => self.runs.get(id).unwrap().name(),
                            };
                            ui.label(name);
                            if ui.button("Show Output").clicked() {
                                selected = Some(target);
                            }
                            if ui.button("Stop").clicked() {
                                stop = Some(target);
                            }
                        });
                    }
                    if !running {
                        ui.weak("No processes are running in this project.");
                    }
                    if let Some(target) = stop {
                        self.stop_target(target);
                    }
                    if let Some(target) = selected {
                        self.select_process(target);
                        done = true;
                    }
                }
                Dialog::Reports => {
                    done |= dialog::header(ui, "Coverage Reports");
                    let available = self.has_coverage();
                    ui.label(if available {
                        "A coverage report is loaded for this project."
                    } else {
                        "No coverage report loaded."
                    });
                    if ui
                        .add_enabled(available, egui::Button::new("Show Coverage"))
                        .clicked()
                    {
                        self.open_coverage();
                        done = true;
                    }
                    if ui
                        .add_enabled(available, egui::Button::new("Hide Coverage"))
                        .clicked()
                    {
                        self.hide_coverage();
                        done = true;
                    }
                    if ui
                        .add_enabled(available, egui::Button::new("Export LCOV…"))
                        .clicked()
                    {
                        next = Some(Dialog::Path {
                            action: ReportAction::ExportCoverage,
                            path: String::new(),
                        });
                    }
                    if ui
                        .add_enabled(
                            self.run_menu.pending.is_none(),
                            egui::Button::new("Import LCOV…"),
                        )
                        .clicked()
                    {
                        next = Some(Dialog::Path {
                            action: ReportAction::ImportCoverage,
                            path: String::new(),
                        });
                    }
                }
                Dialog::Path { action, path } => {
                    done |= dialog::header(ui, action.title());
                    ui.add(
                        theme::text_field(path)
                            .hint_text(action.hint())
                            .desired_width(f32::INFINITY)
                            .char_limit(4096),
                    );
                    let exporting = *action == ReportAction::ExportCoverage;
                    if theme::primary_action(
                        ui,
                        !path.trim().is_empty() && self.run_menu.pending.is_none(),
                        if exporting { "Export" } else { "Import" },
                    )
                    .clicked()
                    {
                        self.start_report_job(*action, path.trim(), ctx);
                        done = true;
                    }
                }
                Dialog::Profile { path, pid } => {
                    done |= dialog::header(
                        ui,
                        if pid.is_some() {
                            "Attach Profiler"
                        } else {
                            "Profile Configuration"
                        },
                    );
                    let process = if let Some(pid) = pid {
                        ui.add(
                            theme::text_field(pid)
                                .hint_text("Process ID")
                                .char_limit(12),
                        );
                        pid.trim().parse::<u32>().ok().filter(|id| *id != 0)
                    } else {
                        None
                    };
                    let hint = if cfg!(target_os = "macos") {
                        "New .trace output path"
                    } else {
                        "New perf data output path"
                    };
                    ui.add(
                        theme::text_field(path)
                            .hint_text(hint)
                            .char_limit(4096)
                            .desired_width(f32::INFINITY),
                    );
                    let available = !path.trim().is_empty()
                        && (pid.is_none() || process.is_some())
                        && !self.output_running(RunKind::Run);
                    if theme::primary_action(ui, available, "Start Profiling").clicked() {
                        self.launch_profiler(path.trim(), process);
                        done = true;
                    }
                }
            }
        });
        if let Some(next) = next {
            self.run_menu.dialog = Some(next);
        } else if !(done || response.should_close()) {
            self.run_menu.dialog = Some(page);
        }
    }

    fn active_breakpoint(&self) -> Option<(&Path, usize)> {
        let document = self.editor.active_document()?;
        let line = document.selection.start.line as usize + 1;
        self.editor
            .breakpoints()
            .get(&document.path)
            .is_some_and(|lines| lines.contains(&line))
            .then_some((document.path.as_path(), line))
    }

    pub(super) fn select_process(&mut self, target: StopTarget) {
        match target {
            StopTarget::Debug => self.show_dock(Dock::Debug),
            StopTarget::Output(kind) => {
                self.output_kind = kind;
                if kind == RunKind::Run {
                    self.runs.selected = None;
                }
                self.show_dock(Dock::Output);
            }
            StopTarget::Run(id) => {
                self.runs.selected = Some(id);
                self.output_kind = RunKind::Run;
                self.show_dock(Dock::Output);
            }
        }
    }

    fn has_coverage(&self) -> bool {
        self.tests
            .report
            .as_ref()
            .is_some_and(|(_, report)| !report.coverage.is_empty())
    }

    fn open_coverage(&mut self) {
        self.run_menu.show_coverage();
        self.tests.view.show_coverage();
        self.select_process(StopTarget::Output(RunKind::Test));
    }

    fn hide_coverage(&mut self) {
        self.run_menu.coverage_hidden = true;
        self.tests.view.show_results();
    }

    fn start_report_job(&mut self, action: ReportAction, path: &str, ctx: &egui::Context) {
        let path = self.project.root.join(crate::app::expand_path(path));
        let root = self.project.root.clone();
        let coverage = if action == ReportAction::ExportCoverage {
            self.tests.report.as_ref().map(|(_, report)| {
                report
                    .coverage
                    .iter()
                    .map(|record| FileCoverage {
                        path: record.path.clone(),
                        covered: record.covered.clone(),
                        missed: record.missed.clone(),
                    })
                    .collect::<Vec<_>>()
            })
        } else {
            None
        };
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let started = std::thread::Builder::new()
            .name("sill-import-report".into())
            .spawn(move || {
                let result = match action {
                    ReportAction::Tests => {
                        testing::import_junit(&path, &root).map(ResultKind::Tests)
                    }
                    ReportAction::Valgrind => testing::import_valgrind(&path, &root).map(|cases| {
                        ResultKind::Valgrind(TestReport {
                            cases,
                            ..Default::default()
                        })
                    }),
                    ReportAction::ImportCoverage => {
                        testing::import_coverage(&path, &root).map(|coverage| {
                            ResultKind::Coverage(
                                coverage,
                                std::fs::metadata(&path)
                                    .and_then(|m| m.modified())
                                    .unwrap_or(std::time::UNIX_EPOCH),
                            )
                        })
                    }
                    ReportAction::ExportCoverage => {
                        testing::write_coverage(&path, &root, coverage.as_deref().unwrap_or(&[]))
                            .map(|()| ResultKind::Exported(path))
                    }
                };
                let _ = sender.send(result);
                ctx.request_repaint_of(viewport);
            });
        if self
            .record_error("Couldn’t start report task", started)
            .is_some()
        {
            self.run_menu.pending = Some(receiver);
        }
    }

    pub(super) fn show_valgrind_results(&mut self, cases: Vec<testing::TestCase>) {
        if cases.is_empty() {
            self.intelligence
                .tell("Valgrind completed with no Memcheck errors.".into());
        }
        self.tests.impact = Default::default();
        self.tests.report = Some((
            import_config(),
            TestReport {
                cases,
                ..Default::default()
            },
        ));
        self.tests.view.show_results();
        self.select_process(StopTarget::Output(RunKind::Test));
    }

    fn poll_imported_report(&mut self) {
        let Some(receiver) = &self.run_menu.pending else {
            return;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("The report task stopped.")),
            Err(TryRecvError::Empty) => return,
        };
        self.run_menu.pending = None;
        let Some(result) = self.record_error("Couldn’t process report", result) else {
            return;
        };
        self.tests.impact = Default::default();
        match result {
            ResultKind::Tests(report) | ResultKind::Valgrind(report) => {
                self.tests.report = Some((import_config(), report));
                self.tests.view.show_results();
                self.select_process(StopTarget::Output(RunKind::Test));
            }
            ResultKind::Coverage(coverage, started) => {
                self.tests.changed = Default::default();
                self.tests.changed.started = Some(started);
                if let Some((_, report)) = &mut self.tests.report {
                    report.coverage = coverage;
                } else {
                    self.tests.report = Some((
                        import_config(),
                        TestReport {
                            coverage,
                            ..Default::default()
                        },
                    ));
                }
                self.open_coverage();
            }
            ResultKind::Exported(path) => {
                self.error = Some(format!("Saved coverage to {}.", path.display()));
            }
        }
    }

    fn cargo_rebuild(&self) -> Option<(RunConfig, RunConfig)> {
        let build = self.project.configs.get(self.index_for(RunKind::Build)?)?;
        let program = Path::new(&build.program).file_name()?.to_str()?;
        if !matches!(program, "cargo" | "cargo.exe") || !build.args.iter().any(|arg| arg == "build")
        {
            return None;
        }
        let mut clean = build.clone();
        clean.name = "Clean Cargo artifacts".into();
        clean.args.clear();
        if let Some(toolchain) = build.args.first().filter(|arg| arg.starts_with('+')) {
            clean.args.push(toolchain.clone());
        }
        clean.args.push("clean".into());
        let mut args = build.args.iter();
        while let Some(arg) = args.next() {
            if matches!(
                arg.as_str(),
                "--manifest-path" | "--target-dir" | "--target"
            ) {
                clean.args.push(arg.clone());
                clean.args.push(args.next()?.clone());
            } else if ["--manifest-path=", "--target-dir=", "--target="]
                .iter()
                .any(|prefix| arg.starts_with(prefix))
            {
                clean.args.push(arg.clone());
            }
        }
        Some((clean, build.clone()))
    }

    fn launch_profiler(&mut self, path: &str, pid: Option<u32>) {
        let path = self.project.root.join(crate::app::expand_path(path));
        let task = self.project.configs.get(self.selected_config);
        if pid.is_none() && task.is_none() {
            return;
        }
        let mut configuration = RunConfig {
            name: "CPU Profile".into(),
            kind: RunKind::Run,
            program: if cfg!(target_os = "macos") {
                "xcrun"
            } else {
                "perf"
            }
            .into(),
            args: Vec::new(),
            cwd: PathBuf::new(),
            env: Default::default(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        let output = path.clone();
        let path = path.to_string_lossy().into_owned();
        if cfg!(target_os = "macos") {
            configuration.args.extend(
                [
                    "xctrace",
                    "record",
                    "--template",
                    "Time Profiler",
                    "--output",
                ]
                .map(str::to_owned),
            );
            configuration.args.push(path);
            if let Some(pid) = pid {
                configuration.args.extend([
                    "--time-limit".into(),
                    "15s".into(),
                    "--attach".into(),
                    pid.to_string(),
                ]);
            } else if let Some(task) = task {
                configuration
                    .args
                    .extend(["--launch", "--"].map(str::to_owned));
                configuration.args.push(task.program.clone());
            }
        } else {
            configuration
                .args
                .extend(["record", "-g", "-o"].map(str::to_owned));
            configuration.args.push(path);
            if let Some(pid) = pid {
                configuration.args.extend([
                    "--pid".into(),
                    pid.to_string(),
                    "--".into(),
                    "sleep".into(),
                    "15".into(),
                ]);
            } else if let Some(task) = task {
                configuration
                    .args
                    .extend(["--".into(), task.program.clone()]);
            }
        }
        if pid.is_none()
            && let Some(task) = task
        {
            configuration.args.extend(task.args.iter().cloned());
            configuration.cwd = task.cwd.clone();
            configuration.env = task.env.clone();
            configuration.env_files = task.env_files.clone();
            configuration.inherit_env = task.inherit_env;
        }
        if self.start_tool_task(&configuration) {
            self.run_menu.last_profile = Some(output);
        }
    }
}

fn profiler_supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
}

pub(super) fn import_config() -> RunConfig {
    RunConfig {
        name: "Imported report".into(),
        kind: RunKind::Test,
        program: String::new(),
        args: Vec::new(),
        cwd: PathBuf::new(),
        env: Default::default(),
        env_files: Vec::new(),
        inherit_env: true,
    }
}
