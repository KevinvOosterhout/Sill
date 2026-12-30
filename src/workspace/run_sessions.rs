use super::{
    Dock, Workspace, task_index, task_tone,
    workflows::{StopTarget, Workflows},
};
use crate::{
    runner::{RunConfig, RunKind, Runner, TaskState},
    theme::quiet_button,
};
use eframe::egui;
use std::time::Duration;

const FINISHED_OUTPUT_LIMIT: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct RunId(u64);

enum Output {
    Command(Box<Runner>),
    Workflow(Workflows),
}

pub(super) struct Session {
    pub(super) id: RunId,
    pub(super) config: RunConfig,
    local: bool,
    restarting: bool,
    output: Output,
}

impl Session {
    pub(super) fn name(&self) -> &str {
        &self.config.name
    }

    pub(super) fn state(&self) -> TaskState {
        if self.restarting {
            TaskState::Stopping
        } else {
            match &self.output {
                Output::Command(runner) => runner.state(),
                Output::Workflow(workflow) => workflow.state(RunKind::Run).unwrap_or_default(),
            }
        }
    }

    pub(super) fn running(&self) -> bool {
        self.restarting || self.process_running()
    }

    fn process_running(&self) -> bool {
        match &self.output {
            Output::Command(runner) => runner.is_running(),
            Output::Workflow(workflow) => workflow.running(),
        }
    }

    pub(super) fn runner(&self) -> Option<&Runner> {
        match &self.output {
            Output::Command(runner) => Some(runner),
            Output::Workflow(_) => None,
        }
    }

    pub(super) fn runner_mut(&mut self) -> Option<&mut Runner> {
        match &mut self.output {
            Output::Command(runner) => Some(runner),
            Output::Workflow(_) => None,
        }
    }

    pub(super) fn workflow(&self) -> Option<&Workflows> {
        match &self.output {
            Output::Workflow(workflow) => Some(workflow),
            Output::Command(_) => None,
        }
    }

    pub(super) fn workflow_mut(&mut self) -> Option<&mut Workflows> {
        match &mut self.output {
            Output::Workflow(workflow) => Some(workflow),
            Output::Command(_) => None,
        }
    }

    pub(super) fn stop(&mut self) {
        self.restarting = false;
        match &mut self.output {
            Output::Command(runner) => runner.stop(),
            Output::Workflow(workflow) => workflow.stop(),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        match &mut self.output {
            Output::Command(runner) => runner.poll(),
            Output::Workflow(workflow) => workflow.poll(ctx),
        }
    }
}

#[derive(Default)]
pub(super) struct Runs {
    sessions: Vec<Session>,
    pub(super) selected: Option<RunId>,
    next_id: u64,
}

impl Runs {
    pub(super) fn iter(&self) -> impl DoubleEndedIterator<Item = &Session> {
        self.sessions.iter()
    }

    #[cfg(all(test, unix))]
    pub(super) fn find(&self, name: &str) -> Option<&Session> {
        self.iter().find(|run| run.name() == name)
    }

    pub(super) fn get(&self, id: RunId) -> Option<&Session> {
        self.iter().find(|run| run.id == id)
    }

    pub(super) fn get_mut(&mut self, id: RunId) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|run| run.id == id)
    }

    pub(super) fn running(&self) -> bool {
        self.iter().any(Session::running)
    }

    fn store(
        &mut self,
        config: RunConfig,
        local: bool,
        output: Output,
        previous: Option<RunId>,
        activate: bool,
    ) {
        let id = RunId(self.next_id);
        self.next_id += 1;
        let run = Session {
            id,
            config,
            local,
            restarting: false,
            output,
        };
        if let Some(index) = self
            .sessions
            .iter()
            .position(|run| Some(run.id) == previous)
        {
            self.sessions.remove(index);
        }
        self.sessions.push(run);
        if activate || previous.is_some() && self.selected == previous {
            self.selected = Some(id);
        }
        self.trim_finished();
    }

    fn trim_finished(&mut self) {
        let selected = self.selected;
        let finished = |run: &Session| Some(run.id) != selected && !run.running();
        let mut excess = self
            .iter()
            .filter(|run| finished(run))
            .count()
            .saturating_sub(FINISHED_OUTPUT_LIMIT);
        if excess > 0 {
            self.sessions.retain(|run| {
                if excess > 0 && finished(run) {
                    excess -= 1;
                    false
                } else {
                    true
                }
            });
        }
    }

    pub(super) fn close(&mut self, id: RunId) {
        self.sessions.retain(|run| run.id != id || run.running());
        if self.selected == Some(id) && self.get(id).is_none() {
            self.selected = self.sessions.last().map(|run| run.id);
        }
    }
}

impl Workspace {
    pub(super) fn run_for_configuration(&self, config: &RunConfig) -> Option<&Session> {
        if let Some(run) = self.runs.iter().find(|run| &run.config == config) {
            return Some(run);
        }
        let mut previous = self.runs.iter().filter(|run| run.name() == config.name);
        let run = previous.next()?;
        // The configuration editor keeps names unique. For hand-edited files
        // with duplicate names, associate output only by the full configuration.
        (previous.next().is_none() && self.current_run_configuration(run) == Some(config))
            .then_some(run)
    }

    pub(super) fn current_run_configuration(&self, run: &Session) -> Option<&RunConfig> {
        let mut configs = self
            .project
            .configs
            .iter()
            .filter(|config| config.kind == RunKind::Run && config.name == run.name());
        let first = configs.next()?;
        let Some(second) = configs.next() else {
            return Some(first);
        };
        [first, second]
            .into_iter()
            .chain(configs)
            .find(|config| **config == run.config)
    }

    pub(super) fn start_run_configuration(&mut self, config: &RunConfig) {
        self.launch_named_run(config, None);
    }

    fn launch_named_run(&mut self, config: &RunConfig, restarting: Option<RunId>) {
        if !self.tasks_allowed() {
            return;
        }
        if self.needs_launch_save() {
            let config = config.clone();
            self.defer_launch(move |workspace, _| workspace.launch_named_run(&config, restarting));
            return;
        }
        let mut previous = restarting;
        if restarting.is_none() {
            self.output_kind = RunKind::Run;
            self.show_dock(Dock::Output);
            if let Some((id, running)) = self
                .run_for_configuration(config)
                .map(|run| (run.id, run.running()))
            {
                previous = Some(id);
                self.runs.selected = Some(id);
                if running {
                    self.error = Some(format!("{} is already running.", config.name));
                    return;
                }
            }
        }
        let prepared = self.project.python.task(config).into_owned();
        let invocation = if restarting.is_some() {
            None
        } else {
            match self.configured_run_target(&prepared) {
                Ok(invocation) => invocation,
                Err(error) => {
                    self.error = Some(error);
                    return;
                }
            }
        };
        let schedule = if self.project.workflows.contains_key(&config.name) {
            if invocation.is_some() {
                self.error = Some("Choose Local in Manage Run Targets for configurations with before-launch or parallel tasks.".into());
                return;
            }
            match self.workflow_schedule(config) {
                Ok(schedule) => Some(schedule),
                Err(error) => {
                    self.error = Some(error);
                    return;
                }
            }
        } else {
            None
        };
        self.error = None;
        let root = &self.project.root;
        if let Some(schedule) = schedule {
            let workflow = Workflows::start(root, config, schedule);
            self.runs.store(
                config.clone(),
                true,
                Output::Workflow(workflow),
                previous,
                restarting.is_none(),
            );
            return;
        }
        let mut runner = Runner::for_output();
        let local = invocation.is_none();
        let result = if let Some(invocation) = invocation {
            if let Some(script) = invocation.script {
                let result = runner
                    .start_interactive(root, &invocation.config)
                    .and_then(|()| runner.send_line(&script));
                if result.is_err() {
                    runner.stop();
                }
                result
            } else {
                runner.start(root, &invocation.config)
            }
        } else {
            runner.start(root, &prepared)
        };
        self.runs.store(
            config.clone(),
            local,
            Output::Command(Box::new(runner)),
            previous,
            restarting.is_none(),
        );
        self.record_error("Couldn’t start the task", result);
    }

    pub(super) fn viewed_output(&self) -> StopTarget {
        if self.output_kind == RunKind::Run
            && let Some(id) = self.runs.selected
        {
            StopTarget::Run(id)
        } else {
            StopTarget::Output(self.output_kind)
        }
    }

    pub(super) fn console_runner(&self, target: StopTarget) -> Option<&Runner> {
        match target {
            StopTarget::Run(id) => self.runs.get(id)?.runner(),
            StopTarget::Output(kind) => Some(&self.tasks[task_index(kind)]),
            StopTarget::Debug => None,
        }
    }

    pub(super) fn console_runner_mut(&mut self, target: StopTarget) -> Option<&mut Runner> {
        match target {
            StopTarget::Run(id) => self.runs.get_mut(id)?.runner_mut(),
            StopTarget::Output(kind) => Some(&mut self.tasks[task_index(kind)]),
            StopTarget::Debug => None,
        }
    }

    pub(super) fn output_lane_state(&self, kind: RunKind) -> TaskState {
        let state = self.output_state(kind);
        if kind != RunKind::Run {
            return state;
        }
        if state == TaskState::Running
            || self
                .runs
                .iter()
                .any(|run| run.state() == TaskState::Running)
        {
            return TaskState::Running;
        }
        if state == TaskState::Stopping || self.runs.running() {
            return TaskState::Stopping;
        }
        self.runs
            .selected
            .and_then(|id| self.runs.get(id))
            .map_or(state, Session::state)
    }

    pub(super) fn run_output_picker(&mut self, ui: &mut egui::Ui) {
        let generic = self.tasks[task_index(RunKind::Run)].task_name();
        if self.runs.selected.is_none() && generic.is_none() {
            self.runs.selected = self.runs.sessions.last().map(|run| run.id);
        }
        if self.runs.sessions.len() + usize::from(generic.is_some()) <= 1 {
            return;
        }
        let mut selected = self.runs.selected;
        let name = selected
            .and_then(|id| self.runs.get(id))
            .map(Session::name)
            .or(generic)
            .unwrap_or("Run output");
        egui::ComboBox::from_id_salt("run-output-session")
            .width(184.0)
            .truncate()
            .selected_text(name)
            .show_ui(ui, |ui| {
                for run in self.runs.iter() {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut selected, Some(run.id), run.name());
                        ui.colored_label(task_tone(ui, run.state()), format!("{:?}", run.state()));
                    });
                }
                if let Some(name) = generic {
                    ui.selectable_value(&mut selected, None, name);
                }
            });
        self.runs.selected = selected;
    }

    pub(super) fn can_restart_run(&self, id: RunId) -> bool {
        self.runs.get(id).is_some_and(|run| {
            run.local
                && run.state() == TaskState::Running
                && self.current_run_configuration(run).is_some()
        })
    }

    pub(super) fn restart_run(&mut self, id: RunId, ctx: &egui::Context) {
        if !self.can_restart_run(id) {
            return;
        }
        self.select_process(StopTarget::Run(id));
        let run = self.runs.get_mut(id).expect("running configuration");
        run.stop();
        if run.state() == TaskState::Running {
            self.error = Some(
                "Couldn’t stop the running configuration. Review its output and try again.".into(),
            );
            return;
        }
        run.restarting = true;
        ctx.request_repaint();
    }

    pub(super) fn poll_run_sessions(&mut self, ctx: &egui::Context) {
        let closing = self.close_confirmation
            || self.close_after_state
            || ctx.input(|input| input.viewport().close_requested());
        let mut restart = Vec::new();
        let mut finished = false;
        for run in &mut self.runs.sessions {
            if run.process_running() {
                run.poll(ctx);
                finished |= !run.process_running();
            }
            if run.restarting && closing {
                run.restarting = false;
                finished |= !run.process_running();
            } else if run.restarting && !run.process_running() {
                restart.push(run.id);
            }
        }
        for id in restart {
            self.runs.get_mut(id).expect("queued restart").restarting = false;
            let run = self.runs.get(id).expect("queued restart");
            if let Some(config) = self.current_run_configuration(run).cloned() {
                self.remember_project_task(&config);
                self.launch_named_run(&config, Some(id));
            } else {
                self.error = Some(format!(
                    "{} was removed or renamed before it could restart.",
                    run.name()
                ));
            }
        }
        if finished {
            self.runs.trim_finished();
        }
        if self.runs.running() {
            ctx.request_repaint_after(Duration::from_millis(45));
        }
    }

    pub(super) fn output_session_actions(&mut self, ui: &mut egui::Ui, target: StopTarget) {
        if self.can_restart_target(target) && ui.add(quiet_button("Restart")).clicked() {
            self.restart_target(target, ui.ctx());
        }
        if let StopTarget::Run(id) = target
            && self.runs.get(id).is_some_and(|run| !run.running())
            && ui.add(quiet_button("Close Output")).clicked()
        {
            self.runs.close(id);
        }
    }
}
