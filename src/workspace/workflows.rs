use super::{Dock, TASK_KINDS, Workspace, format_elapsed, task_index, task_output_text, task_tone};
use crate::{
    project::LaunchSteps,
    runner::{RunConfig, RunKind, Runner, TaskState},
    theme::{self, dialog, quiet_button},
};
use eframe::egui;
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::{Path, PathBuf},
};

const MAX_STAGES: usize = 64;
const MAX_COMMANDS: usize = 96;

pub(super) fn plan(
    configs: &[RunConfig],
    steps: &BTreeMap<String, LaunchSteps>,
    name: &str,
) -> Result<VecDeque<Vec<RunConfig>>, String> {
    let mut plan = Plan {
        configs: configs
            .iter()
            .map(|config| (config.name.as_str(), config))
            .collect(),
        steps,
        path: HashSet::new(),
        stages: VecDeque::new(),
        command_count: 0,
    };
    plan.stage(name)?;
    Ok(plan.stages)
}

struct Plan<'a> {
    configs: BTreeMap<&'a str, &'a RunConfig>,
    steps: &'a BTreeMap<String, LaunchSteps>,
    path: HashSet<String>,
    stages: VecDeque<Vec<RunConfig>>,
    command_count: usize,
}

impl Plan<'_> {
    fn stage(&mut self, name: &str) -> Result<(), String> {
        let mut jobs = Vec::new();
        self.add(name, &mut jobs)?;
        if self.stages.len() == MAX_STAGES {
            return Err("The workflow has too many launch steps.".into());
        }
        self.stages.push_back(jobs);
        Ok(())
    }

    fn add(&mut self, name: &str, jobs: &mut Vec<RunConfig>) -> Result<(), String> {
        if jobs.iter().any(|config| config.name == name) && !self.path.contains(name) {
            return Ok(());
        }
        let config = (*self
            .configs
            .get(name)
            .ok_or_else(|| format!("Unknown launch configuration: {name}."))?)
        .clone();
        if self.path.len() == MAX_STAGES || self.command_count == MAX_COMMANDS {
            return Err("The workflow has too many launch steps.".into());
        }
        if !self.path.insert(name.into()) {
            return Err(format!("Launch steps contain a cycle at {name}."));
        }
        self.command_count += 1;
        if let Some(steps) = self.steps.get(name) {
            for before in &steps.before {
                self.stage(before)?;
            }
            for parallel in &steps.parallel {
                self.add(parallel, jobs)?;
            }
        }
        self.path.remove(name);
        jobs.push(config);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Workflows(Option<Workflow>);

#[derive(Hash, Clone, Copy, PartialEq, Eq)]
pub(super) enum StopTarget {
    Debug,
    Output(RunKind),
    Run(super::run_sessions::RunId),
}

struct Workflow {
    name: String,
    kind: RunKind,
    root: PathBuf,
    queue: VecDeque<Vec<RunConfig>>,
    jobs: Vec<(String, Runner)>,
    active_start: usize,
    selected: usize,
    state: TaskState,
    error: Option<String>,
}

impl Workflows {
    pub(super) fn start(root: &Path, config: &RunConfig, queue: VecDeque<Vec<RunConfig>>) -> Self {
        Self(Some(Workflow::start(root, config, queue)))
    }

    pub(super) fn state(&self, kind: RunKind) -> Option<TaskState> {
        self.0
            .as_ref()
            .filter(|session| session.kind == kind)
            .map(|session| session.state)
    }

    pub(super) fn running(&self) -> bool {
        self.0.as_ref().is_some_and(|session| {
            matches!(session.state, TaskState::Running | TaskState::Stopping)
        })
    }

    pub(super) fn stop(&mut self) {
        if let Some(session) = self
            .0
            .as_mut()
            .filter(|session| session.state == TaskState::Running)
        {
            session.queue.clear();
            session.state = TaskState::Stopping;
            for (_, runner) in &mut session.jobs[session.active_start..] {
                runner.stop();
            }
        }
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        if !self.running() {
            return;
        }
        let session = self.0.as_mut().expect("active workflow");
        for (_, runner) in &mut session.jobs[session.active_start..] {
            runner.poll();
        }
        if session.error.is_none()
            && session.state == TaskState::Running
            && let Some((name, _)) = session.jobs[session.active_start..]
                .iter()
                .find(|(_, runner)| runner.state() == TaskState::Failed)
        {
            session.error = Some(format!("{} failed. Select its output for details.", name));
            session.queue.clear();
            for (_, runner) in &mut session.jobs[session.active_start..] {
                runner.stop();
            }
        }
        if session.jobs[session.active_start..]
            .iter()
            .any(|(_, runner)| runner.is_running())
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(45));
            return;
        }
        if session.error.is_some() {
            session.state = TaskState::Failed;
        } else if session.state == TaskState::Stopping {
            session.state = TaskState::Stopped;
        } else if session.jobs[session.active_start..]
            .iter()
            .any(|(_, runner)| runner.state() != TaskState::Succeeded)
        {
            session.state = TaskState::Failed;
            session.queue.clear();
        } else if session.queue.is_empty() {
            session.state = TaskState::Succeeded;
        } else {
            session.launch();
            ctx.request_repaint_after(std::time::Duration::from_millis(45));
        }
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui) {
        let Some(session) = &mut self.0 else { return };
        ui.horizontal_wrapped(|ui| {
            ui.strong(&session.name);
            ui.colored_label(task_tone(ui, session.state), format!("{:?}", session.state));
            if let Some(error) = &session.error {
                ui.label(error);
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (index, (name, runner)) in session.jobs.iter().enumerate() {
                if ui
                    .selectable_label(session.selected == index, name)
                    .on_hover_text(runner.status())
                    .clicked()
                {
                    session.selected = index;
                }
            }
        });
        if let Some((_, runner)) = session.jobs.get_mut(session.selected) {
            ui.horizontal(|ui| {
                ui.weak(runner.status());
                if let Some(elapsed) = runner.elapsed() {
                    ui.weak(format_elapsed(elapsed));
                }
                if ui
                    .add_enabled(!runner.output().is_empty(), quiet_button("Copy All"))
                    .clicked()
                {
                    ui.ctx().copy_text(runner.output().into());
                }
            });
            task_output_text(
                ui,
                egui::Id::new(("workflow-output", session.selected)),
                runner,
            );
        }
    }
}

impl Workflow {
    fn start(root: &Path, config: &RunConfig, queue: VecDeque<Vec<RunConfig>>) -> Self {
        let mut workflow = Self {
            name: config.name.clone(),
            kind: config.kind,
            root: root.into(),
            queue,
            jobs: Vec::new(),
            active_start: 0,
            selected: 0,
            state: TaskState::Running,
            error: None,
        };
        workflow.launch();
        workflow
    }

    fn launch(&mut self) {
        let Some(stage) = self.queue.pop_front() else {
            return;
        };
        self.active_start = self.jobs.len();
        self.selected = self.active_start;
        for config in stage {
            let mut runner = Runner::for_output();
            if let Err(error) = runner.start(&self.root, &config) {
                self.error = Some(format!("Couldn’t start {}. {error}", config.name));
                self.queue.clear();
                for (_, earlier) in &mut self.jobs[self.active_start..] {
                    earlier.stop();
                }
                if self.active_start == self.jobs.len() {
                    self.state = TaskState::Failed;
                }
                break;
            }
            if config.name == self.name {
                self.selected = self.jobs.len();
            }
            self.jobs.push((config.name, runner));
        }
    }
}

impl Workspace {
    pub(super) fn workflow_schedule(
        &self,
        config: &RunConfig,
    ) -> Result<VecDeque<Vec<RunConfig>>, String> {
        let mut schedule = plan(&self.project.configs, &self.project.workflows, &config.name)?;
        for task in schedule.iter_mut().flatten() {
            *task = self.project.python.task(task).into_owned();
        }
        Ok(schedule)
    }

    pub(super) fn launch_workflow(&mut self, config: &RunConfig) -> bool {
        if self.workflows.running() {
            self.error = Some("Stop the active workflow before starting another.".into());
            return false;
        }
        let schedule = match self.workflow_schedule(config) {
            Ok(schedule) => schedule,
            Err(error) => {
                self.error = Some(error);
                return false;
            }
        };
        if !self.prepare_task(config.kind) {
            return false;
        }
        if config.kind == RunKind::Test {
            self.feedback.target = None;
            self.feedback.pending = None;
            self.feedback.enabled = false;
        }
        self.workflows = Workflows::start(&self.project.root, config, schedule);
        self.workflows.running()
    }

    pub(super) fn launch_sequence(
        &mut self,
        task: &RunConfig,
        steps: impl IntoIterator<Item = RunConfig>,
    ) {
        if self.workflows.running() {
            self.error = Some("Stop the active workflow before starting another.".into());
            return;
        }
        if self.needs_launch_save() {
            let task = task.clone();
            let steps = steps.into_iter().collect::<Vec<_>>();
            self.defer_launch(move |workspace, _| workspace.launch_sequence(&task, steps));
            return;
        }
        if self.prepare_task(task.kind) {
            let steps = steps.into_iter().map(|step| vec![step]).collect();
            self.workflows.0 = Some(Workflow::start(&self.project.root, task, steps));
        }
    }

    pub(super) fn stop_output(&mut self, kind: RunKind) {
        if kind == RunKind::Test {
            self.feedback.pending = None;
            self.feedback.enabled = false;
        }
        self.clear_configuration_restart(kind);
        if matches!(
            self.workflows.state(kind),
            Some(TaskState::Running | TaskState::Stopping)
        ) {
            self.workflows.stop();
        } else {
            self.tasks[task_index(kind)].stop();
        }
    }

    pub(super) fn can_stop_active_task(&self) -> bool {
        self.stop_targets().next().is_some()
    }

    pub(super) fn stop_targets(&self) -> impl Iterator<Item = StopTarget> + '_ {
        self.debugger
            .can_stop()
            .then_some(StopTarget::Debug)
            .into_iter()
            .chain(
                TASK_KINDS
                    .into_iter()
                    .filter(|&kind| self.output_state(kind) == TaskState::Running)
                    .map(StopTarget::Output),
            )
            .chain(self.runs.iter().filter_map(|run| {
                (run.state() == TaskState::Running).then_some(StopTarget::Run(run.id))
            }))
    }

    pub(super) fn stop_active_task(&mut self, ctx: &egui::Context) {
        let targets: Vec<_> = self.stop_targets().collect();
        match targets.as_slice() {
            [] => return,
            [target] => self.stop_target(*target),
            _ => {
                let active = match self.dock {
                    Some(Dock::Debug) => StopTarget::Debug,
                    _ => self.viewed_output(),
                };
                let selected = if targets.contains(&active) {
                    active
                } else {
                    targets[0]
                };
                self.project_tools.open_stop_task_picker(selected);
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn stop_target(&mut self, target: StopTarget) {
        match target {
            StopTarget::Debug => self.debugger.stop(),
            StopTarget::Output(kind) => self.stop_output(kind),
            StopTarget::Run(id) => {
                if let Some(run) = self.runs.get_mut(id) {
                    run.stop();
                }
            }
        }
    }

    pub(super) fn stop_task_ui(
        &mut self,
        ctx: &egui::Context,
        selection: StopTarget,
    ) -> Option<StopTarget> {
        let targets: Vec<_> = self.stop_targets().collect();
        if targets.is_empty() {
            return None;
        }
        let previous = targets.iter().position(|&target| target == selection);
        let mut selected = previous.unwrap_or(0);
        let mut stop = None;
        let modal = dialog::show(ctx, egui::Id::new("stop-running-task"), 425.0, |ui| {
            let close = dialog::header(ui, "Stop Running Task");
            let (step, enter) = ui.input_mut(|input| {
                let up = input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
                let down = input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
                let enter = input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                (isize::from(down) - isize::from(up), enter)
            });
            selected = selected.saturating_add_signed(step).min(targets.len() - 1);
            for (index, &target) in targets.iter().enumerate() {
                let label = match target {
                    StopTarget::Debug => self.debugger.configuration().map_or_else(
                        || "Debug session".to_owned(),
                        |config| format!("Debug — {}", config.name),
                    ),
                    StopTarget::Output(kind) => {
                        let name = self.output_task_name(kind);
                        name.map_or_else(|| kind.to_string(), |name| format!("{kind} — {name}"))
                    }
                    StopTarget::Run(id) => format!("Run — {}", self.runs.get(id).unwrap().name()),
                };
                let response = ui.selectable_label(index == selected, label);
                if response.clicked() {
                    selected = index;
                }
                if response.double_clicked() {
                    stop = Some(target);
                }
            }
            dialog::footer(ui, |ui| {
                if theme::primary_action(ui, true, "Stop").clicked()
                    || enter && (previous.is_some() || step != 0)
                {
                    stop = Some(targets[selected]);
                }
            });
            close
        });
        if let Some(target) = stop {
            self.stop_target(target);
        }
        (stop.is_none() && !modal.inner && !modal.should_close()).then_some(targets[selected])
    }

    pub(super) fn output_state(&self, kind: RunKind) -> TaskState {
        self.workflows
            .state(kind)
            .unwrap_or_else(|| self.tasks[task_index(kind)].state())
    }

    pub(super) fn output_task_name(&self, kind: RunKind) -> Option<&str> {
        self.workflows
            .0
            .as_ref()
            .filter(|workflow| workflow.kind == kind)
            .map(|workflow| workflow.name.as_str())
            .or_else(|| self.tasks[task_index(kind)].task_name())
    }

    pub(super) fn output_running(&self, kind: RunKind) -> bool {
        matches!(
            self.output_state(kind),
            TaskState::Running | TaskState::Stopping
        )
    }

    pub(super) fn clear_finished_workflow(&mut self, kind: RunKind) {
        if self.workflows.state(kind).is_some() && !self.workflows.running() {
            self.workflows.0 = None;
        }
    }

    pub(super) fn show_workflow(&mut self, ui: &mut egui::Ui) -> bool {
        let target = self.viewed_output();
        let workflow = match target {
            StopTarget::Run(id) => self.runs.get(id).and_then(|run| run.workflow()),
            _ => self
                .workflows
                .state(self.output_kind)
                .map(|_| &self.workflows),
        };
        if self.dock == Some(Dock::Output)
            && let Some(workflow) = workflow
        {
            let running = workflow.running();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(running, quiet_button("Stop workflow"))
                    .clicked()
                {
                    self.stop_target(target);
                }
                self.output_session_actions(ui, target);
            });
            match target {
                StopTarget::Run(id) => {
                    if let Some(workflow) = self.runs.get_mut(id).and_then(|run| run.workflow_mut())
                    {
                        ui.push_id(id, |ui| workflow.ui(ui));
                    }
                }
                _ => self.workflows.ui(ui),
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn stop_task_chooser_stops_only_the_selected_lane() -> std::io::Result<()> {
        let directory = tempfile::tempdir()?;
        let project = crate::project::Project::open(directory.path())?;
        let mut workspace = Workspace::new(project);
        for kind in [RunKind::Run, RunKind::Build] {
            let config = RunConfig {
                name: format!("{kind} fixture"),
                kind,
                program: "/bin/sleep".into(),
                args: vec!["10".into()],
                cwd: PathBuf::new(),
                env: BTreeMap::new(),
                env_files: Vec::new(),
                inherit_env: true,
            };
            workspace.tasks[task_index(kind)].start(&workspace.project.root, &config)?;
        }
        workspace.output_kind = RunKind::Build;
        let ctx = egui::Context::default();
        assert!(workspace.can_stop_active_task());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            workspace.stop_active_task(ctx);
            workspace.project_tools_ui(ctx);
        });
        assert_eq!(workspace.output_state(RunKind::Run), TaskState::Running);
        assert_eq!(workspace.output_state(RunKind::Build), TaskState::Running);
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| workspace.project_tools_ui(ctx));
        assert_eq!(workspace.output_state(RunKind::Run), TaskState::Running);
        assert_eq!(workspace.output_state(RunKind::Build), TaskState::Stopping);
        workspace.stop_active_task(&ctx);
        assert_eq!(workspace.output_state(RunKind::Run), TaskState::Stopping);
        Ok(())
    }

    #[test]
    fn orders_prerequisites_and_detects_cycles_before_launch() {
        let configs: Vec<_> = ["web", "prepare", "api"]
            .into_iter()
            .map(|name| RunConfig {
                name: name.into(),
                kind: RunKind::Run,
                program: name.into(),
                args: Vec::new(),
                cwd: PathBuf::from("."),
                env: BTreeMap::new(),
                env_files: Vec::new(),
                inherit_env: true,
            })
            .collect();
        let mut steps = BTreeMap::from([(
            "web".into(),
            LaunchSteps {
                before: vec!["prepare".into()],
                parallel: vec!["api".into()],
            },
        )]);
        let schedule = plan(&configs, &steps, "web").unwrap();
        assert_eq!(schedule.len(), 2);
        assert_eq!(schedule[0][0].name, "prepare");
        assert_eq!(schedule[1].len(), 2);
        steps.insert(
            "api".into(),
            LaunchSteps {
                before: vec!["web".into()],
                parallel: vec![],
            },
        );
        assert!(plan(&configs, &steps, "web").unwrap_err().contains("cycle"));
    }

    #[test]
    #[cfg(unix)]
    fn runs_prerequisite_then_starts_parallel_commands() {
        let project = tempfile::tempdir().unwrap();
        let config = |name: &str, script: &str| RunConfig {
            name: name.into(),
            kind: RunKind::Run,
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: PathBuf::from("."),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        let prep = config("prep", "touch prepared");
        let left = config(
            "left",
            "test -f prepared || exit 1; touch left; for n in 1 2 3 4 5; do test -f right && exit 0; sleep 0.1; done; exit 1",
        );
        let right = config(
            "right",
            "test -f prepared || exit 1; touch right; for n in 1 2 3 4 5; do test -f left && exit 0; sleep 0.1; done; exit 1",
        );
        let mut workflows = Workflows(Some(Workflow::start(
            project.path(),
            &left,
            VecDeque::from([vec![prep], vec![left.clone(), right]]),
        )));
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while workflows.running() && std::time::Instant::now() < deadline {
            workflows.poll(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert_eq!(workflows.state(RunKind::Run), Some(TaskState::Succeeded));
    }
}
