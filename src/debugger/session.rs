use super::advanced::{self, ReloadSource, Step, ThreadControl};
use super::launch::{Launch, Request};
use super::transport::{Endpoint, Transport};
use eframe::egui;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) type Breakpoints = BTreeMap<PathBuf, BTreeSet<usize>>;
pub(super) type BreakpointOptions = BTreeMap<PathBuf, BTreeMap<usize, BreakpointSettings>>;

#[derive(Clone, Default)]
pub(super) struct BreakpointSettings {
    pub disabled: bool,
    pub condition: String,
    pub hit_condition: String,
    pub log_message: String,
}

#[derive(Clone, Copy, Default)]
pub(super) struct BreakpointCapabilities {
    pub condition: bool,
    pub hit_condition: bool,
    pub log_message: bool,
}
const MAX_REQUESTS: usize = 192;
const MAX_OUTPUT: usize = 128 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Starting,
    Running,
    Paused,
    Stopping,
    Ended,
}

pub(super) enum Effect {
    Reveal,
    StartChild { request: i64, launch: Launch },
}

pub(super) struct Session {
    launch: Launch,
    wire: Option<Transport>,
    state: State,
    status: String,
    pub output: String,
    seq: i64,
    pending: HashMap<i64, Pending>,
    initialized: bool,
    configuration_done: Option<bool>,
    ready: bool,
    debugpy_client: Option<SocketAddr>,
    startup_deadline: Instant,
    stop_deadline: Option<Instant>,
    generation: u64,
    selected_thread: Option<i64>,
    pub threads: Vec<Thread>,
    pub frames: Vec<Frame>,
    pub selected_frame: Option<i64>,
    pub scopes: Vec<Scope>,
    pub variables: BTreeMap<i64, Option<Vec<Variable>>>,
    pub previous_watches: BTreeMap<String, String>,
    previous_locals: Option<Locals>,
    pub watch_values: BTreeMap<String, String>,
    pub breakpoint_options: BreakpointOptions,
    pub breakpoint_capabilities: BreakpointCapabilities,
    pub breakpoints_muted: bool,
    breakpoint_sync: BTreeSet<PathBuf>,
    temporary_breakpoint: Option<(PathBuf, usize)>,
    temporary_breakpoint_ready: bool,
    temporary_auto_continue: bool,
    stopped_for_breakpoint: bool,
    temporary_actual_line: Option<usize>,
    supports_step_targets: bool,
    supports_goto_targets: bool,
    supports_restart_frame: bool,
    supports_single_thread: bool,
    force_cursor: bool,
    advanced_step: Option<AdvancedStep>,
    restore_filter: Option<bool>,
    held_threads: BTreeSet<i64>,
    reload_revisions: BTreeMap<PathBuf, u64>,
    reload_editor_revision: Option<u64>,
    pub evaluation: Evaluation,
    pub step_targets: StepTargets,
}

struct Locals {
    thread: i64,
    path: PathBuf,
    frame: String,
    values: BTreeMap<String, BTreeMap<String, String>>,
}

enum Pending {
    Initialize,
    Launch,
    Configure,
    Disconnect,
    Resume(u64),
    Threads(u64),
    Stack(u64),
    Scopes(u64, i64),
    Variables(u64, i64, i64),
    Watch(u64, i64, String),
    Evaluate(u64, i64),
    StepTargets(u64, i64),
    RunToCursor(u64, usize),
    ForceMute(u64),
    AdvancedMute(u64),
    BeginFilter(u64),
    RestoreFilter(bool),
    ForcedStep(u64),
    NativeStep(u64),
    ThreadControl(ThreadControl),
    Natvis(usize, usize),
    Reload(Vec<(PathBuf, u64)>),
    Command,
}

struct AdvancedStep {
    mode: Step,
    generation: u64,
    old_filter: Option<bool>,
    awaiting_filter: bool,
    submitted: bool,
    paths: BTreeSet<PathBuf>,
    deadline: Instant,
}

#[derive(Default)]
pub(super) enum FrameRequest<T> {
    #[default]
    Idle,
    Pending(i64),
    Complete(Result<T, String>),
}

impl<T> FrameRequest<T> {
    fn pending(&self, sequence: i64) -> bool {
        matches!(*self, Self::Pending(request) if request == sequence)
    }
}

pub(super) type Evaluation = FrameRequest<String>;
pub(super) type StepTargets = FrameRequest<Vec<StepTarget>>;

#[derive(Deserialize)]
pub(super) struct StepTarget {
    pub id: i64,
    pub label: String,
}

#[derive(Deserialize)]
pub(super) struct Thread {
    pub id: i64,
    pub name: String,
}

#[derive(Deserialize)]
pub(super) struct Frame {
    pub id: i64,
    pub name: String,
    source: Option<Source>,
    line: usize,
    column: usize,
}

#[derive(Deserialize)]
struct Source {
    path: Option<PathBuf>,
}

impl Frame {
    pub fn location(&self) -> Option<(&Path, usize, usize)> {
        let path = self.source.as_ref()?.path.as_deref()?;
        (self.line > 0 && path.is_absolute()).then_some((path, self.line, self.column.max(1)))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Scope {
    pub name: String,
    pub variables_reference: i64,
    #[serde(default)]
    pub expensive: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Variable {
    pub name: String,
    pub value: String,
    pub variables_reference: i64,
}

impl Session {
    pub fn start(launch: Launch, ctx: &egui::Context) -> Result<Self, String> {
        let wire =
            Transport::open(launch.endpoint.clone(), ctx).map_err(|error| error.to_string())?;
        Self::new(launch, wire)
    }

    fn new(launch: Launch, wire: Transport) -> Result<Self, String> {
        let mut session = Self {
            launch,
            wire: Some(wire),
            state: State::Starting,
            status: "Connecting to debug adapter…".into(),
            output: String::new(),
            seq: 0,
            pending: HashMap::new(),
            initialized: false,
            configuration_done: None,
            ready: false,
            debugpy_client: None,
            startup_deadline: Instant::now() + Duration::from_secs(30),
            stop_deadline: None,
            generation: 0,
            selected_thread: None,
            threads: Vec::new(),
            frames: Vec::new(),
            selected_frame: None,
            scopes: Vec::new(),
            variables: BTreeMap::new(),
            previous_watches: BTreeMap::new(),
            previous_locals: None,
            watch_values: BTreeMap::new(),
            breakpoint_options: BreakpointOptions::new(),
            breakpoint_capabilities: BreakpointCapabilities::default(),
            breakpoints_muted: false,
            breakpoint_sync: BTreeSet::new(),
            temporary_breakpoint: None,
            temporary_breakpoint_ready: false,
            temporary_auto_continue: false,
            stopped_for_breakpoint: false,
            temporary_actual_line: None,
            supports_step_targets: false,
            supports_goto_targets: false,
            supports_restart_frame: false,
            supports_single_thread: false,
            force_cursor: false,
            advanced_step: None,
            restore_filter: None,
            held_threads: BTreeSet::new(),
            reload_revisions: BTreeMap::new(),
            reload_editor_revision: None,
            evaluation: Evaluation::Idle,
            step_targets: StepTargets::Idle,
        };
        session.send(
            "initialize",
            json!({
                "adapterID": session.launch.adapter_id,
                "clientID": "sill",
                "clientName": "Sill",
                "pathFormat": "path",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "supportsVariableType": true,
                "supportsRunInTerminalRequest": false,
                "supportsStartDebuggingRequest": session.accepts_children(),
            }),
            Pending::Initialize,
        )?;
        Ok(session)
    }

    pub fn attached(&self) -> bool {
        !self.launch.terminate_debuggee
    }
    pub fn active(&self) -> bool {
        self.wire.is_some()
    }
    pub fn paused(&self) -> bool {
        self.state == State::Paused
    }
    pub fn running(&self) -> bool {
        self.state == State::Running
    }
    pub fn can_stop(&self) -> bool {
        self.active() && self.state != State::Stopping
    }
    pub fn can_step(&self) -> bool {
        self.paused()
            && self.selected_thread.is_some()
            && self.breakpoint_sync.is_empty()
            && self.advanced_step.is_none()
            && self.restore_filter.is_none()
            && !self.pending.values().any(|request| {
                matches!(request, Pending::Resume(generation) | Pending::RunToCursor(generation, _) | Pending::ForceMute(generation) if *generation == self.generation)
                    || matches!(request, Pending::BeginFilter(_) | Pending::RestoreFilter(_) | Pending::ThreadControl(_) | Pending::Reload(_) | Pending::Natvis(..))
            })
    }
    pub fn can_pause(&self) -> bool {
        self.running() && self.selected_thread.is_some()
    }
    pub fn can_run_to_cursor(&self) -> bool {
        self.can_step() && self.ready && self.temporary_breakpoint.is_none()
    }
    pub fn can_evaluate(&self) -> bool {
        self.frame_token().is_some()
    }
    pub fn frame_token(&self) -> Option<(u64, i64)> {
        self.selected_frame
            .filter(|_| self.paused())
            .map(|frame| (self.generation, frame))
    }
    pub fn can_select_step_target(&self) -> bool {
        self.supports_step_targets && self.can_evaluate() && self.can_step()
    }
    pub(super) fn is_python(&self) -> bool {
        self.launch.adapter_id == "debugpy"
    }

    pub(super) fn browser_debug_endpoint(&self) -> Option<std::net::SocketAddr> {
        if self.launch.adapter_id != "pwa-chrome"
            || !self.attached()
            || !self.ready
            || !self.can_stop()
        {
            return None;
        }
        let host: std::net::IpAddr = self.launch.arguments["address"].as_str()?.parse().ok()?;
        let port = u16::try_from(self.launch.arguments["port"].as_u64()?).ok()?;
        (host.is_loopback() && port != 0).then(|| (host, port).into())
    }

    pub fn label(&self) -> &str {
        &self.launch.label
    }
    pub fn status(&self) -> &str {
        &self.status
    }
    pub fn thread(&self) -> Option<i64> {
        self.selected_thread
    }

    fn accepts_children(&self) -> bool {
        (self.is_python() && self.launch.arguments["subProcess"] == true)
            || (matches!(self.launch.endpoint, Endpoint::Tcp(_))
                && self.launch.adapter_id.starts_with("pwa-"))
    }

    fn send(&mut self, command: &str, arguments: Value, pending: Pending) -> Result<(), String> {
        if self.pending.len() >= MAX_REQUESTS {
            return Err("The debug adapter has too many pending requests.".into());
        }
        let wire = self.wire.as_ref().ok_or("The debug adapter is closed.")?;
        let seq = self.seq + 1;
        wire.send(json!({
            "seq": seq, "type": "request", "command": command, "arguments": arguments,
        }))?;
        self.seq = seq;
        self.pending.insert(seq, pending);
        Ok(())
    }

    fn report(&mut self, result: Result<(), String>) {
        if let Err(message) = result {
            self.append(&format!("{message}\n"));
        }
    }

    pub fn poll(
        &mut self,
        breakpoints: &Breakpoints,
        watches: &[String],
        ctx: &egui::Context,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        let now = Instant::now();
        if self.state == State::Starting && now >= self.startup_deadline {
            self.failed("The debug adapter timed out while starting.");
        }
        if self.stop_deadline.is_some_and(|deadline| now >= deadline) {
            self.finish("Debugger disconnected.");
        }
        if let Some(deadline) = self
            .stop_deadline
            .or_else(|| (self.state == State::Starting).then_some(self.startup_deadline))
        {
            ctx.request_repaint_after(deadline.saturating_duration_since(now));
        }
        for index in 0..32 {
            let Some(message) = self.wire.as_ref().and_then(Transport::receive) else {
                break;
            };
            let message = match message {
                Ok(message) => message,
                Err(_) if self.state == State::Stopping => {
                    self.finish("Debugger disconnected.");
                    break;
                }
                Err(message) => {
                    self.failed(&message);
                    break;
                }
            };
            match message["type"].as_str() {
                Some("response") => {
                    self.handle_response(&message, breakpoints, watches, &mut effects)
                }
                Some("event") if self.state != State::Stopping || message["event"] == "output" => {
                    self.handle_event(&message, breakpoints);
                }
                Some("request") => {
                    if let Some(effect) = self.reverse_request(&message) {
                        effects.push(effect);
                    }
                }
                _ => {}
            }
            if index == 31 {
                ctx.request_repaint();
            }
        }
        if self
            .advanced_step
            .as_ref()
            .is_some_and(|step| !step.submitted && now >= step.deadline)
        {
            self.finish_advanced_step(breakpoints);
            self.append("Debugger step preparation timed out.\n");
        }
        if self.ready && self.can_stop() {
            for _ in 0..8 {
                if self.pending.len() >= MAX_REQUESTS - 8 {
                    break;
                }
                let Some(path) = self.breakpoint_sync.pop_first() else {
                    break;
                };
                let pending = self
                    .advanced_step
                    .as_ref()
                    .filter(|step| step.mode != Step::MyCode && !step.submitted)
                    .map_or(Pending::Command, |step| {
                        Pending::AdvancedMute(step.generation)
                    });
                let result = self.send_breakpoint_request(&path, breakpoints.get(&path), pending);
                if let Err(error) = &result
                    && self
                        .advanced_step
                        .as_ref()
                        .is_some_and(|step| !step.submitted)
                {
                    self.finish_advanced_step(breakpoints);
                    self.append(&format!("Couldn’t prepare the debugger step. {error}\n"));
                    break;
                }
                self.report(result);
            }
            if !self.breakpoint_sync.is_empty() && self.pending.len() < MAX_REQUESTS - 8 {
                ctx.request_repaint();
            }
        }
        self.poll_advanced_step(breakpoints, ctx);
        if self.temporary_breakpoint_ready && self.can_step() {
            self.temporary_breakpoint_ready = false;
            self.control("continue");
        }
        effects
    }

    fn handle_response(
        &mut self,
        message: &Value,
        breakpoints: &Breakpoints,
        watches: &[String],
        effects: &mut Vec<Effect>,
    ) {
        let Some(sequence) = message["request_seq"].as_i64() else {
            return;
        };
        let Some(pending) = self.pending.remove(&sequence) else {
            return;
        };
        let success = message["success"].as_bool() == Some(true);
        let body = &message["body"];
        if !success {
            let error = body["error"]["format"]
                .as_str()
                .filter(|message| !message.is_empty())
                .or_else(|| message["message"].as_str())
                .unwrap_or("The debug adapter rejected the request.");
            match pending {
                Pending::Initialize | Pending::Launch | Pending::Configure => self.failed(error),
                Pending::Disconnect => self.finish("Debugger disconnected."),
                Pending::Variables(generation, frame, reference)
                    if self.current_frame(generation, frame) =>
                {
                    self.variables.insert(reference, Some(Vec::new()));
                    self.append(&format!("{error}\n"));
                }
                Pending::Watch(generation, frame, expression)
                    if self.current_frame(generation, frame) && watches.contains(&expression) =>
                {
                    self.watch_values.insert(expression, error.to_owned());
                }
                Pending::Evaluate(generation, frame)
                    if self.current_frame(generation, frame)
                        && self.evaluation.pending(sequence) =>
                {
                    self.evaluation = Evaluation::Complete(Err(error.to_owned()));
                }
                Pending::StepTargets(generation, frame)
                    if self.current_frame(generation, frame)
                        && self.step_targets.pending(sequence) =>
                {
                    self.step_targets = StepTargets::Complete(Err(error.to_owned()));
                }
                Pending::Evaluate(..) | Pending::StepTargets(..) => {}
                Pending::BeginFilter(generation)
                | Pending::AdvancedMute(generation)
                | Pending::ForcedStep(generation)
                    if self
                        .advanced_step
                        .as_ref()
                        .is_some_and(|step| step.generation == generation) =>
                {
                    self.finish_advanced_step(breakpoints);
                    self.append(&format!("The debugger step could not run. {error}\n"));
                }
                Pending::NativeStep(generation)
                    if self
                        .advanced_step
                        .as_ref()
                        .is_some_and(|step| step.generation == generation) =>
                {
                    self.finish_advanced_step(breakpoints);
                    self.append(&format!(
                        "Couldn’t force step into the selected LLDB thread. {error}\n"
                    ));
                }
                Pending::RestoreFilter(_) => {
                    self.append(&format!(
                        "Couldn’t restore the previous Python stepping filter. {error}\n"
                    ));
                }
                Pending::ThreadControl(_) | Pending::Natvis(..) | Pending::Reload(_) => {
                    self.append(&format!(
                        "The debugger could not apply the command. {error}\n"
                    ));
                }

                Pending::ForceMute(generation)
                    if generation == self.generation && self.force_cursor =>
                {
                    self.clear_temporary_breakpoint(breakpoints);
                    self.append(&format!(
                        "Force Run to Cursor stopped before resuming. {error}\n"
                    ));
                }
                Pending::RunToCursor(..) | Pending::Resume(_)
                    if self.temporary_breakpoint.is_some() =>
                {
                    self.clear_temporary_breakpoint(breakpoints);
                    self.append(&format!("Run to Cursor failed. {error}\n"));
                }
                _ => self.append(&format!("{error}\n")),
            }
            return;
        }
        if self.state == State::Stopping && !matches!(pending, Pending::Disconnect) {
            return;
        }
        match pending {
            Pending::Initialize => {
                self.supports_step_targets = body["supportsStepInTargetsRequest"] == true;
                self.supports_goto_targets = body["supportsGotoTargetsRequest"] == true;
                self.supports_restart_frame = body["supportsRestartFrame"] == true;
                self.supports_single_thread = body["supportsSingleThreadExecutionRequests"] == true;
                self.breakpoint_capabilities = BreakpointCapabilities {
                    condition: body["supportsConditionalBreakpoints"]
                        .as_bool()
                        .unwrap_or(false),
                    hit_condition: body["supportsHitConditionalBreakpoints"]
                        .as_bool()
                        .unwrap_or(false),
                    log_message: body["supportsLogPoints"].as_bool().unwrap_or(false),
                };
                self.configuration_done = Some(
                    body["supportsConfigurationDoneRequest"]
                        .as_bool()
                        .unwrap_or(false),
                );
                let result = self.send(
                    self.launch.request.protocol(),
                    self.launch.arguments.clone(),
                    Pending::Launch,
                );
                if let Err(error) = result {
                    self.failed(&error);
                    return;
                }
                self.configure(breakpoints);
            }
            Pending::Launch => {
                if self.state == State::Starting {
                    self.state = State::Running;
                    self.status = format!("Debugging {}", self.launch.label);
                }
                let result = self.send("threads", json!({}), Pending::Threads(self.generation));
                self.report(result);
            }
            Pending::Disconnect => self.finish("Debugger disconnected."),
            Pending::Resume(generation) if generation == self.generation => self.resumed(),
            Pending::ForcedStep(generation) if generation == self.generation => self.resumed(),
            Pending::BeginFilter(generation) => {
                let previous = match body["result"].as_str() {
                    Some("True" | "true") => Some(true),
                    Some("False" | "false") => Some(false),
                    _ => None,
                };
                if let Some(step) = self
                    .advanced_step
                    .as_mut()
                    .filter(|step| step.generation == generation)
                {
                    if let Some(previous) = previous {
                        step.old_filter = Some(previous);
                        step.awaiting_filter = false;
                    } else {
                        self.finish_advanced_step(breakpoints);
                        self.append(
                            "The Python debugger did not report its previous stepping filter.\n",
                        );
                    }
                } else if let Some(previous) = previous {
                    self.restore_filter = Some(previous);
                }
            }
            Pending::NativeStep(generation) => {
                if self
                    .advanced_step
                    .as_ref()
                    .is_some_and(|step| step.generation == generation)
                    && !body["result"]
                        .as_str()
                        .is_some_and(|text| text.contains("SILL_STEP_OK"))
                {
                    self.finish_advanced_step(breakpoints);
                    self.append(&format!(
                        "LLDB did not start the requested source step. {}\n",
                        body["result"].as_str().unwrap_or_default()
                    ));
                }
            }
            Pending::RestoreFilter(expected) => {
                if body["result"]
                    .as_str()
                    .is_none_or(|value| !matches!(value, "True" | "False" | "true" | "false"))
                {
                    self.append(&format!("The Python debugger could not confirm restoring its project-only filter to {expected}.\n"));
                }
            }
            Pending::ThreadControl(control) => self.finish_thread_control(control, body),
            Pending::Natvis(types, omitted) => {
                if body["result"]
                    .as_str()
                    .is_some_and(|text| text.contains("SILL_NATVIS_OK"))
                {
                    self.append(&format!("Loaded {types} Natvis type summaries into LLDB. Skipped {omitted} unsupported entries.\n"));
                    if let Some(frame) = self.selected_frame {
                        self.select_frame(frame, watches);
                    }
                } else {
                    self.append(&format!(
                        "LLDB could not install the Natvis summaries. {}\n",
                        body["result"].as_str().unwrap_or_default()
                    ));
                }
            }
            Pending::Reload(revisions) => {
                let output = body["result"].as_str().unwrap_or_default();
                if let Ok([changed, loaded, missing, skipped]) =
                    serde_json::from_str::<[usize; 4]>(output)
                {
                    self.reload_revisions.extend(revisions);
                    self.append(&format!("Updated {changed} function bodies in {loaded} loaded Python files. Skipped {missing} unloaded files and {skipped} incompatible definitions.\n"));
                } else {
                    self.append(&format!(
                        "The Python debugger did not confirm reloading project code. {output}\n"
                    ));
                }
            }

            Pending::RunToCursor(generation, ordinal)
                if generation == self.generation
                    && self.paused()
                    && self.temporary_breakpoint.is_some() =>
            {
                if body["breakpoints"][ordinal]["verified"].as_bool() == Some(true) {
                    self.temporary_breakpoint_ready = self.temporary_auto_continue;
                    self.temporary_actual_line = body["breakpoints"][ordinal]["line"]
                        .as_u64()
                        .and_then(|line| usize::try_from(line).ok());
                } else {
                    self.clear_temporary_breakpoint(breakpoints);
                    self.append("Couldn’t place a temporary breakpoint at the cursor.\n");
                }
            }
            Pending::Threads(generation) if generation == self.generation => {
                self.threads = entries(&body["threads"], 100);
                if self.selected_thread.is_none()
                    && let Some(id) = self.threads.first().map(|thread| thread.id)
                {
                    self.selected_thread = Some(id);
                    if self.paused() {
                        self.request_stack(id);
                    }
                }
            }
            Pending::Stack(generation) if self.paused() && generation == self.generation => {
                self.frames = entries(&body["stackFrames"], 100);
                if self.stopped_for_breakpoint
                    && !self.temporary_auto_continue
                    && let Some((file, requested)) = &self.temporary_breakpoint
                    && self.frames.first().and_then(Frame::location).is_some_and(
                        |(path, line, _)| {
                            path == file && line == self.temporary_actual_line.unwrap_or(*requested)
                        },
                    )
                {
                    self.clear_temporary_breakpoint(breakpoints);
                }
                if let Some(id) = self.frames.first().map(|frame| frame.id) {
                    self.select_frame(id, watches);
                    effects.push(Effect::Reveal);
                }
            }
            Pending::Scopes(generation, frame) if self.current_frame(generation, frame) => {
                self.scopes = entries(&body["scopes"], 20);
            }
            Pending::Variables(generation, frame, reference)
                if self.current_frame(generation, frame) =>
            {
                self.variables
                    .insert(reference, Some(entries(&body["variables"], 200)));
            }
            Pending::Watch(generation, frame, expression)
                if self.current_frame(generation, frame) && watches.contains(&expression) =>
            {
                self.watch_values.insert(
                    expression,
                    body["result"].as_str().unwrap_or_default().into(),
                );
            }
            Pending::Evaluate(generation, frame)
                if self.current_frame(generation, frame) && self.evaluation.pending(sequence) =>
            {
                let value = body["result"]
                    .as_str()
                    .ok_or_else(|| "The adapter returned no evaluation result.".to_owned())
                    .map(|value| {
                        let mut end = value.len().min(MAX_OUTPUT);
                        while !value.is_char_boundary(end) {
                            end -= 1;
                        }
                        value[..end].to_owned()
                    });
                self.evaluation = Evaluation::Complete(value);
            }
            Pending::StepTargets(generation, frame)
                if self.current_frame(generation, frame) && self.step_targets.pending(sequence) =>
            {
                self.step_targets = StepTargets::Complete(Ok(entries(&body["targets"], 100)));
            }
            _ => {}
        }
    }

    fn handle_event(&mut self, message: &Value, breakpoints: &Breakpoints) {
        let body = &message["body"];
        match message["event"].as_str() {
            Some("debugpySockets") if self.is_python() => {
                self.debugpy_client = body["sockets"].as_array().and_then(|sockets| {
                    sockets
                        .iter()
                        .filter(|socket| socket["internal"] == false)
                        .find_map(loopback_address)
                });
            }
            Some("initialized") => {
                self.initialized = true;
                self.configure(breakpoints);
            }
            Some("stopped") => {
                self.finish_advanced_step(breakpoints);
                self.stopped_for_breakpoint = body["reason"] == "breakpoint";
                if self.temporary_auto_continue {
                    self.clear_temporary_breakpoint(breakpoints);
                }
                self.clear_pause();
                self.state = State::Paused;
                self.status = format!(
                    "Paused · {}",
                    body["reason"].as_str().unwrap_or("target stopped")
                );
                self.selected_thread = body["threadId"].as_i64();
                let result = self.send("threads", json!({}), Pending::Threads(self.generation));
                self.report(result);
                if let Some(thread) = self.selected_thread {
                    self.request_stack(thread);
                }
            }
            Some("continued") => self.resumed(),
            Some("terminated") => self.finish("Debug session ended."),
            Some("exited") => {
                let code = body["exitCode"].as_i64().unwrap_or_default();
                self.append(&format!("Process exited with status {code}.\n"));
            }
            Some("thread")
                if self.running()
                    && !self
                        .pending
                        .values()
                        .any(|request| matches!(request, Pending::Threads(_))) =>
            {
                let result = self.send("threads", json!({}), Pending::Threads(self.generation));
                self.report(result);
            }
            Some("output") if body["category"] != "telemetry" => {
                if let Some(output) = body["output"].as_str() {
                    self.append(output);
                }
            }
            _ => {}
        }
    }

    fn configure(&mut self, breakpoints: &Breakpoints) {
        let Some(configuration_done) = self.configuration_done else {
            return;
        };
        if !self.initialized || self.ready {
            return;
        }
        self.ready = true;
        self.status = format!("Starting {}…", self.launch.label);
        if !self.breakpoints_muted {
            for (path, lines) in breakpoints {
                if let Err(error) = self.send_breakpoints(path, Some(lines)) {
                    self.failed(&error);
                    return;
                }
            }
        }
        let result = self.send(
            "setExceptionBreakpoints",
            json!({"filters": []}),
            Pending::Command,
        );
        if let Err(error) = result {
            self.failed(&error);
            return;
        }
        if configuration_done
            && let Err(error) = self.send("configurationDone", json!({}), Pending::Configure)
        {
            self.failed(&error);
        }
    }

    pub fn update_breakpoints(&mut self, path: &Path, lines: Option<&BTreeSet<usize>>) {
        if let Some(step) = self
            .advanced_step
            .as_mut()
            .filter(|step| step.mode != Step::MyCode)
        {
            step.paths.insert(path.to_owned());
            self.breakpoint_sync.insert(path.to_owned());
        } else if self.ready && self.active() && self.state != State::Stopping {
            self.breakpoint_sync.remove(path);
            let result = self.send_breakpoints(path, lines);
            self.report(result);
        }
    }

    pub fn mute_breakpoints(&mut self, muted: bool, breakpoints: &Breakpoints) {
        self.breakpoints_muted = muted;
        if self.ready && self.can_stop() {
            self.breakpoint_sync.extend(breakpoints.keys().cloned());
        }
    }

    fn send_breakpoints(
        &mut self,
        path: &Path,
        lines: Option<&BTreeSet<usize>>,
    ) -> Result<(), String> {
        self.send_breakpoint_request(path, lines, Pending::Command)
    }

    fn send_breakpoint_request(
        &mut self,
        path: &Path,
        lines: Option<&BTreeSet<usize>>,
        pending: Pending,
    ) -> Result<(), String> {
        let forced = self
            .temporary_breakpoint
            .as_ref()
            .and_then(|(file, line)| (file == path).then_some(*line));
        let options = self.breakpoint_options.get(path);
        let capabilities = self.breakpoint_capabilities;
        let source = path.to_str().ok_or("Breakpoint path must be UTF-8.")?;
        let points: BTreeSet<_> = self.enabled_lines(path, lines).chain(forced).collect();
        let lines: Vec<_> = points
            .into_iter()
            .map(|line| {
                let mut point = json!({"line": line});
                if forced != Some(line)
                    && let Some(settings) = options.and_then(|options| options.get(&line))
                {
                    for (supported, name, value) in [
                        (capabilities.condition, "condition", &settings.condition),
                        (
                            capabilities.hit_condition,
                            "hitCondition",
                            &settings.hit_condition,
                        ),
                        (
                            capabilities.log_message,
                            "logMessage",
                            &settings.log_message,
                        ),
                    ] {
                        if supported && !value.is_empty() {
                            point[name] = json!(value);
                        }
                    }
                }
                point
            })
            .collect();
        self.send(
            "setBreakpoints",
            json!({"source": {"path": source}, "breakpoints": lines, "sourceModified": false}),
            pending,
        )
    }

    fn enabled_lines<'a>(
        &'a self,
        path: &Path,
        lines: Option<&'a BTreeSet<usize>>,
    ) -> impl Iterator<Item = usize> + 'a {
        let options = self.breakpoint_options.get(path);
        lines
            .filter(|_| {
                !self.breakpoints_muted
                    && !self.force_cursor
                    && self
                        .advanced_step
                        .as_ref()
                        .is_none_or(|step| step.mode == Step::MyCode)
            })
            .into_iter()
            .flatten()
            .copied()
            .filter(move |line| {
                !options
                    .and_then(|options| options.get(line))
                    .is_some_and(|settings| settings.disabled)
            })
    }

    pub(super) fn run_to_cursor(
        &mut self,
        path: &Path,
        line: usize,
        lines: Option<&BTreeSet<usize>>,
    ) {
        self.arm_temporary_breakpoint(path, line, lines, true);
    }

    pub(super) fn arm_temporary_breakpoint(
        &mut self,
        path: &Path,
        line: usize,
        lines: Option<&BTreeSet<usize>>,
        auto_continue: bool,
    ) {
        if !self.can_run_to_cursor() {
            return;
        }
        let ordinal = self
            .enabled_lines(path, lines)
            .take_while(|&current| current < line)
            .count();
        self.temporary_breakpoint = Some((path.to_owned(), line));
        self.temporary_auto_continue = auto_continue;
        self.temporary_actual_line = None;
        if let Err(error) = self.send_breakpoint_request(
            path,
            lines,
            Pending::RunToCursor(self.generation, ordinal),
        ) {
            self.temporary_breakpoint = None;
            self.append(&format!("Run to Cursor failed. {error}\n"));
        }
    }

    pub(super) fn force_run_to_cursor(
        &mut self,
        path: &Path,
        line: usize,
        breakpoints: &Breakpoints,
    ) {
        if !self.can_run_to_cursor() {
            return;
        }
        self.force_cursor = true;
        self.arm_temporary_breakpoint(path, line, breakpoints.get(path), true);
        if self.temporary_breakpoint.is_none() {
            self.force_cursor = false;
            return;
        }
        for file in breakpoints.keys().filter(|file| file.as_path() != path) {
            if let Err(error) =
                self.send_breakpoint_request(file, None, Pending::ForceMute(self.generation))
            {
                self.clear_temporary_breakpoint(breakpoints);
                self.append(&format!(
                    "Force Run to Cursor stopped before resuming. {error}\n"
                ));
                break;
            }
        }
    }

    pub(super) fn can_advanced_step(&self, mode: Step) -> bool {
        self.can_step()
            && self.ready
            && self.temporary_breakpoint.is_none()
            && self
                .selected_thread
                .is_none_or(|thread| !self.held_threads.contains(&thread))
            && match mode {
                Step::Over => true,
                Step::Into => {
                    matches!(self.launch.adapter_id, "lldb" | "debugpy") && self.can_evaluate()
                }
                Step::MyCode => self.launch.adapter_id == "debugpy" && self.can_evaluate(),
            }
    }

    pub(super) fn advanced_step(&mut self, mode: Step, breakpoints: &Breakpoints) {
        if !self.can_advanced_step(mode) {
            return;
        }
        let paths: BTreeSet<_> = if mode == Step::MyCode {
            BTreeSet::new()
        } else {
            breakpoints.keys().cloned().collect()
        };
        let awaiting_filter = mode != Step::Over && self.launch.adapter_id == "debugpy";
        self.advanced_step = Some(AdvancedStep {
            mode,
            generation: self.generation,
            old_filter: None,
            awaiting_filter,
            submitted: false,
            paths: paths.clone(),
            deadline: Instant::now() + Duration::from_secs(8),
        });
        if awaiting_filter
            && let Err(error) = self.evaluate_control(
                advanced::python_step_filter(mode == Step::MyCode),
                Pending::BeginFilter(self.generation),
            )
        {
            self.finish_advanced_step(breakpoints);
            self.append(&format!(
                "Couldn’t set the Python stepping scope. {error}\n"
            ));
            return;
        }
        self.breakpoint_sync.extend(paths);
    }

    fn poll_advanced_step(&mut self, breakpoints: &Breakpoints, ctx: &egui::Context) {
        if let Some(previous) = self.restore_filter
            && self.can_evaluate()
            && !self
                .pending
                .values()
                .any(|pending| matches!(pending, Pending::RestoreFilter(_)))
        {
            self.restore_filter = None;
            let result = self.evaluate_control(
                advanced::python_step_filter(previous),
                Pending::RestoreFilter(previous),
            );
            self.report(result);
        }
        let Some(step) = &self.advanced_step else {
            return;
        };
        if !step.submitted {
            ctx.request_repaint_after(step.deadline.saturating_duration_since(Instant::now()));
        }
        if step.submitted || step.awaiting_filter || !self.breakpoint_sync.is_empty() || self.restore_filter.is_some()
            || self.pending.values().any(|pending| matches!(pending, Pending::AdvancedMute(generation) if *generation == step.generation))
        {
            return;
        }
        let Some(thread) = self.selected_thread else {
            self.finish_advanced_step(breakpoints);
            return;
        };
        let mode = step.mode;
        let result = if mode == Step::Into && self.launch.adapter_id == "lldb" {
            self.evaluate_control(
                advanced::lldb_step_into(thread),
                Pending::NativeStep(self.generation),
            )
        } else {
            self.send(
                if mode == Step::Over { "next" } else { "stepIn" },
                json!({"threadId": thread}),
                Pending::ForcedStep(self.generation),
            )
        };
        match result {
            Ok(()) => {
                if let Some(step) = &mut self.advanced_step {
                    step.submitted = true;
                }
            }
            Err(error) => {
                self.finish_advanced_step(breakpoints);
                self.append(&format!("Couldn’t start the debugger step. {error}\n"));
            }
        }
    }

    fn finish_advanced_step(&mut self, breakpoints: &Breakpoints) {
        if let Some(step) = self.advanced_step.take() {
            if step.mode != Step::MyCode {
                self.breakpoint_sync.extend(step.paths);
                self.breakpoint_sync.extend(breakpoints.keys().cloned());
            }
            if let Some(previous) = step.old_filter {
                self.restore_filter = Some(previous);
            }
        }
    }

    fn evaluate_control(&mut self, expression: String, pending: Pending) -> Result<(), String> {
        let frame = self
            .frame_token()
            .map(|(_, frame)| frame)
            .ok_or("Pause in a stack frame before changing the debug target.")?;
        self.send(
            "evaluate",
            json!({"expression": expression, "frameId": frame, "context": "repl"}),
            pending,
        )
    }

    pub(super) fn can_suspend_thread(&self, others: bool) -> bool {
        self.launch.adapter_id == "lldb"
            && self.can_step()
            && self.can_evaluate()
            && self.selected_thread.is_some_and(|selected| {
                if others {
                    self.threads.iter().any(|thread| {
                        thread.id != selected && !self.held_threads.contains(&thread.id)
                    })
                } else {
                    !self.held_threads.contains(&selected)
                }
            })
    }

    pub(super) fn suspend_thread(&mut self, others: bool) {
        if self.can_suspend_thread(others) {
            self.thread_control(if others {
                ThreadControl::SuspendOthers
            } else {
                ThreadControl::Suspend
            });
        }
    }

    fn thread_control(&mut self, control: ThreadControl) {
        if let Some(thread) = self.selected_thread {
            let expression = advanced::lldb_thread_command(thread, control);
            let result = self.evaluate_control(expression, Pending::ThreadControl(control));
            self.report(result);
        }
    }

    fn finish_thread_control(&mut self, control: ThreadControl, body: &Value) {
        let text = body["result"].as_str().unwrap_or_default();
        let Some(ids) = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("SILL_THREAD_IDS="))
        else {
            self.append(&format!("LLDB could not apply thread suspension. {text}\n"));
            return;
        };
        let ids = ids
            .split(',')
            .filter_map(|id| id.trim().parse::<i64>().ok())
            .collect::<BTreeSet<_>>();
        let count = ids.len();
        match control {
            ThreadControl::Resume => {
                self.held_threads.retain(|thread| !ids.contains(thread));
                self.append(&format!(
                    "Released {count} LLDB thread holds. Resume Program to continue execution.\n"
                ));
            }
            ThreadControl::Suspend | ThreadControl::SuspendOthers => {
                self.held_threads.extend(ids);
                self.append(&format!(
                    "Suspended {count} LLDB threads. The holds persist across program resume.\n"
                ));
            }
        }
    }

    pub(super) fn can_reload_natvis(&self) -> bool {
        self.launch.adapter_id == "lldb" && self.can_evaluate() && self.can_step()
    }

    pub(super) fn reload_natvis(&mut self, source: &str) {
        let result = advanced::natvis_to_lldb(source).and_then(|(command, types, skipped)| {
            self.evaluate_control(command, Pending::Natvis(types, skipped))
        });
        self.report(result);
    }

    pub(super) fn can_reload_source(&self) -> bool {
        self.launch.adapter_id == "debugpy" && self.can_evaluate() && self.can_step()
    }

    pub(super) fn source_modified(&self, document: &crate::editor::Document) -> bool {
        self.reload_revisions
            .get(&document.path)
            .map_or(document.revision != document.saved_revision, |revision| {
                *revision != document.revision
            })
    }

    pub(super) fn note_source_revisions(&mut self, editor: &crate::editor::Editor) {
        if self.launch.adapter_id != "debugpy"
            || self.reload_editor_revision == Some(editor.revision)
        {
            return;
        }
        self.reload_editor_revision = Some(editor.revision);
        let mut previous = std::mem::take(&mut self.reload_revisions);
        self.reload_revisions = editor
            .documents()
            .iter()
            .filter(|doc| doc.path.extension().is_some_and(|ext| ext == "py"))
            .map(|document| {
                let revision = previous
                    .remove(&document.path)
                    .unwrap_or(document.saved_revision);
                (document.path.clone(), revision)
            })
            .collect();
    }

    pub(super) fn reload_python(&mut self, documents: &[&crate::editor::Document]) {
        let sources = documents
            .iter()
            .map(|document| ReloadSource {
                path: &document.path,
                source: &document.text,
            })
            .collect::<Vec<_>>();
        let revisions = documents
            .iter()
            .map(|document| (document.path.clone(), document.revision))
            .collect();
        let result = advanced::python_reload_expression(&sources)
            .and_then(|expression| self.evaluate_control(expression, Pending::Reload(revisions)));
        self.report(result);
    }

    pub(super) fn notify(&mut self, message: &str) {
        self.append(&format!("{message}\n"));
    }

    pub(super) fn can_resume_thread(&self) -> bool {
        self.can_step()
            && (self.supports_single_thread
                || self
                    .selected_thread
                    .is_some_and(|thread| self.held_threads.contains(&thread))
                    && self.can_evaluate())
    }

    pub(super) fn resume_thread(&mut self) {
        if self.can_resume_thread()
            && self
                .selected_thread
                .is_some_and(|thread| self.held_threads.contains(&thread))
        {
            self.thread_control(ThreadControl::Resume);
        } else if self.can_resume_thread()
            && let Some(thread) = self.selected_thread
        {
            let result = self.send(
                "continue",
                json!({"threadId": thread, "singleThread": true}),
                Pending::Resume(self.generation),
            );
            self.report(result);
        }
    }

    fn clear_temporary_breakpoint(&mut self, breakpoints: &Breakpoints) {
        self.temporary_breakpoint_ready = false;
        self.temporary_auto_continue = false;
        self.temporary_actual_line = None;
        if std::mem::take(&mut self.force_cursor) {
            self.breakpoint_sync.extend(breakpoints.keys().cloned());
        }
        if let Some((path, _)) = self.temporary_breakpoint.take() {
            self.breakpoint_sync.remove(&path);
            let result = self.send_breakpoints(&path, breakpoints.get(&path));
            self.report(result);
        }
    }

    fn reverse_request(&mut self, message: &Value) -> Option<Effect> {
        let sequence = message["seq"].as_i64()?;
        let command = message["command"].as_str()?;
        if command == "startDebugging"
            && self.accepts_children()
            && self.state != State::Stopping
            && let Some(launch) = self.child_launch(&message["arguments"])
        {
            return Some(Effect::StartChild {
                request: sequence,
                launch,
            });
        }
        self.answer(
            sequence,
            command,
            Some("Sill does not support this adapter request."),
        );
        None
    }

    fn child_launch(&self, args: &Value) -> Option<Launch> {
        let request = Request::parse(args["request"].as_str()?)?;
        let mut config = args["configuration"].as_object()?.clone();
        let (endpoint, label, terminate_debuggee) = if self.is_python() {
            let pid = config
                .get("subProcessId")?
                .as_i64()
                .filter(|pid| *pid > 0)?;
            let address = loopback_address(config.get("connect")?)?;
            let parent = match &self.launch.endpoint {
                Endpoint::Tcp(address) => Some(*address),
                Endpoint::Process { .. } => self.debugpy_client,
            };
            if request != Request::Attach || parent != Some(address) {
                return None;
            }
            // Only attach to the reported subprocess on the existing adapter.
            config = json!({
                "subProcessId": pid,
                "subProcess": true,
                "justMyCode": self.launch.arguments["justMyCode"],
                "redirectOutput": self.launch.arguments["redirectOutput"] == true,
            })
            .as_object()?
            .clone();
            (
                Endpoint::Tcp(address),
                format!("Python subprocess {pid}"),
                false,
            )
        } else {
            config.get("__pendingTargetId")?;
            let label = config
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("JavaScript target")
                .to_owned();
            (
                self.launch.endpoint.clone(),
                label,
                self.launch.terminate_debuggee,
            )
        };
        config.insert("request".into(), json!(request.protocol()));
        Some(Launch {
            endpoint,
            label,
            request,
            terminate_debuggee,
            arguments: Value::Object(config),
            ..self.launch.clone()
        })
    }

    pub fn answer(&mut self, request: i64, command: &str, error: Option<&str>) {
        let seq = self.seq + 1;
        let mut message = json!({
            "seq": seq, "type": "response", "request_seq": request, "command": command,
            "success": error.is_none(),
        });
        if let Some(error) = error {
            message["message"] = json!(error);
        }
        if let Some(wire) = &self.wire {
            let result = wire.send(message);
            self.report(result);
            self.seq = seq;
        }
    }

    pub fn select_thread(&mut self, id: i64) {
        if self.paused() {
            self.clear_pause();
            self.selected_thread = Some(id);
            self.request_stack(id);
        } else {
            self.selected_thread = Some(id);
        }
    }

    fn request_stack(&mut self, id: i64) {
        let result = self.send(
            "stackTrace",
            json!({"threadId": id, "levels": 100}),
            Pending::Stack(self.generation),
        );
        self.report(result);
    }

    pub fn select_frame(&mut self, id: i64, watches: &[String]) {
        if self.selected_frame != Some(id) {
            self.evaluation = Evaluation::Idle;
            self.step_targets = StepTargets::Idle;
        }
        self.selected_frame = Some(id);
        self.scopes.clear();
        self.variables.clear();
        self.watch_values.clear();
        let result = self.send(
            "scopes",
            json!({"frameId": id}),
            Pending::Scopes(self.generation, id),
        );
        self.report(result);
        for watch in watches {
            self.evaluate_watch(watch);
        }
    }

    fn current_frame(&self, generation: u64, frame: i64) -> bool {
        self.paused() && generation == self.generation && Some(frame) == self.selected_frame
    }

    pub fn load_variables(&mut self, reference: i64) {
        let Some(frame) = self.selected_frame else {
            return;
        };
        if reference <= 0
            || !self.paused()
            || self.variables.contains_key(&reference)
            || self.variables.len() >= 128
        {
            return;
        }
        let result = self.send(
            "variables",
            json!({"variablesReference": reference}),
            Pending::Variables(self.generation, frame, reference),
        );
        if result.is_ok() {
            self.variables.insert(reference, None);
        }
        self.report(result);
    }

    pub fn evaluate_watch(&mut self, expression: &str) {
        let Some(frame) = self.selected_frame else {
            return;
        };
        let result = self.send(
            "evaluate",
            json!({"expression": expression, "frameId": frame, "context": "watch"}),
            Pending::Watch(self.generation, frame, expression.to_owned()),
        );
        self.report(result);
    }

    pub fn evaluate_expression(&mut self, expression: &str) {
        let Some(frame) = self.selected_frame.filter(|_| self.can_evaluate()) else {
            return;
        };
        let result = self.send(
            "evaluate",
            json!({"expression": expression, "frameId": frame, "context": "repl"}),
            Pending::Evaluate(self.generation, frame),
        );
        self.evaluation = match result {
            Ok(()) => Evaluation::Pending(self.seq),
            Err(error) => Evaluation::Complete(Err(error)),
        };
    }

    pub fn can_goto(&self) -> bool {
        self.supports_goto_targets && self.can_evaluate() && self.can_step()
    }

    pub fn can_restart_frame(&self) -> bool {
        self.supports_restart_frame && self.can_evaluate() && self.can_step()
    }

    pub fn request_goto_targets(&mut self, path: &Path, line: usize) {
        if !self.can_goto() {
            return;
        }
        let Some((generation, frame)) = self.frame_token() else {
            return;
        };
        let result = self.send(
            "gotoTargets",
            json!({"source": {"path": path}, "line": line}),
            Pending::StepTargets(generation, frame),
        );
        self.step_targets = match result {
            Ok(()) => StepTargets::Pending(self.seq),
            Err(error) => StepTargets::Complete(Err(error)),
        };
    }

    pub fn goto_target(&mut self, target: i64) {
        if self.can_goto()
            && matches!(&self.step_targets, StepTargets::Complete(Ok(targets)) if targets.iter().any(|entry| entry.id == target))
            && let Some(thread) = self.selected_thread
        {
            let result = self.send(
                "goto",
                json!({"threadId": thread, "targetId": target}),
                Pending::Resume(self.generation),
            );
            self.report(result);
        }
    }

    pub fn restart_frame(&mut self) {
        if self.can_restart_frame()
            && let Some((generation, frame)) = self.frame_token()
        {
            let result = self.send(
                "restartFrame",
                json!({"frameId": frame}),
                Pending::Resume(generation),
            );
            self.report(result);
        }
    }

    pub fn request_step_targets(&mut self) {
        let Some(frame) = self
            .selected_frame
            .filter(|_| self.can_select_step_target())
        else {
            return;
        };
        let result = self.send(
            "stepInTargets",
            json!({"frameId": frame}),
            Pending::StepTargets(self.generation, frame),
        );
        self.step_targets = match result {
            Ok(()) => StepTargets::Pending(self.seq),
            Err(error) => StepTargets::Complete(Err(error)),
        };
    }

    pub fn step_into_target(&mut self, target: i64) {
        if matches!(&self.step_targets, StepTargets::Complete(Ok(targets))
            if targets.iter().any(|candidate| candidate.id == target))
        {
            self.control_with_target("stepIn", Some(target));
        }
    }

    pub fn control(&mut self, command: &str) {
        self.control_with_target(command, None);
    }

    fn control_with_target(&mut self, command: &str, target: Option<i64>) {
        let Some(id) = self.selected_thread else {
            if self.running() && command == "pause" {
                let result = self.send("threads", json!({}), Pending::Threads(self.generation));
                self.report(result);
            }
            return;
        };
        if command == "pause" && !self.running() || command != "pause" && !self.paused() {
            return;
        }
        let request = if command == "pause" {
            Pending::Command
        } else {
            if !self.can_step() {
                return;
            }
            Pending::Resume(self.generation)
        };
        let mut arguments = json!({"threadId": id});
        if let Some(target) = target {
            arguments["targetId"] = json!(target);
        }
        let result = self.send(command, arguments, request);
        self.report(result);
    }

    pub fn stop(&mut self) {
        if !self.active() || self.state == State::Stopping {
            return;
        }
        self.state = State::Stopping;
        self.status = "Disconnecting debugger…".into();
        self.clear_pause();
        self.stop_deadline = Some(Instant::now() + Duration::from_millis(900));
        let result = self.send(
            "disconnect",
            json!({"terminateDebuggee": !self.attached()}),
            Pending::Disconnect,
        );
        if result.is_err() {
            self.finish("Debugger disconnected.");
        }
    }

    fn resumed(&mut self) {
        if self.paused() {
            self.clear_pause();
        }
        self.state = State::Running;
        self.status = format!("Debugging {}", self.launch.label);
    }

    fn selected_location(&self) -> Option<(i64, &Path, &str)> {
        let id = self.selected_frame?;
        let frame = self.frames.iter().find(|frame| frame.id == id)?;
        Some((self.selected_thread?, frame.location()?.0, &frame.name))
    }

    fn snapshot_locals(&self) -> Option<Locals> {
        let (thread, path, frame) = self.selected_location()?;
        let mut values = BTreeMap::new();
        for scope in self.scopes.iter().filter(|s| !s.expensive).take(8) {
            let Some(Some(items)) = self.variables.get(&scope.variables_reference) else {
                continue;
            };
            let entries = items
                .iter()
                .take(128)
                .filter(|v| v.name.len() <= 256 && v.value.len() <= 512)
                .map(|v| (v.name.clone(), v.value.clone()))
                .collect();
            values.insert(scope.name.clone(), entries);
        }
        Some(Locals {
            thread,
            path: path.into(),
            frame: frame.into(),
            values,
        })
    }

    pub(super) fn previous_values(&self, scope: &str) -> Option<&BTreeMap<String, String>> {
        let old = self.previous_locals.as_ref()?;
        let (thread, path, frame) = self.selected_location()?;
        if old.thread != thread || old.path != path || old.frame != frame {
            return None;
        }
        old.values.get(scope)
    }

    fn clear_pause(&mut self) {
        if self.selected_frame.is_some() {
            self.previous_locals = self.snapshot_locals();
        }
        self.generation += 1;
        self.frames.clear();
        self.selected_frame = None;
        self.scopes.clear();
        self.variables.clear();
        if !self.watch_values.is_empty() {
            self.previous_watches = std::mem::take(&mut self.watch_values);
        }
        self.evaluation = Evaluation::Idle;
        self.step_targets = StepTargets::Idle;
    }

    fn failed(&mut self, message: &str) {
        let detail = self.wire.as_ref().and_then(Transport::diagnostic);
        self.append(&format!("{message}\n"));
        if let Some(detail) = detail
            && detail != message
        {
            self.append(&format!("{detail}\n"));
        }
        if self.configuration_done.is_none() {
            self.append(&format!("{}\n", self.launch.help));
        }
        self.finish("Debug session failed. See Debug Output.");
    }

    fn finish(&mut self, status: &str) {
        self.state = State::Ended;
        self.status = status.into();
        self.wire = None;
        self.pending.clear();
        self.breakpoint_sync.clear();
        self.stop_deadline = None;
        self.clear_pause();
        self.threads.clear();
        self.held_threads.clear();
        self.selected_thread = None;
    }

    fn append(&mut self, text: &str) {
        let start = next_boundary(text, text.len().saturating_sub(MAX_OUTPUT));
        let text = &text[start..];
        let excess = (self.output.len() + text.len()).saturating_sub(MAX_OUTPUT);
        let excess = next_boundary(&self.output, excess);
        self.output.drain(..excess);
        self.output.push_str(text);
    }
}

fn next_boundary(text: &str, mut index: usize) -> usize {
    while !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

fn loopback_address(value: &Value) -> Option<SocketAddr> {
    let host = value["host"].as_str()?;
    let ip: IpAddr = if host.eq_ignore_ascii_case("localhost") {
        std::net::Ipv4Addr::LOCALHOST.into()
    } else {
        host.parse().ok()?
    };
    let port = u16::try_from(value["port"].as_u64()?).ok()?;
    (ip.is_loopback() && port != 0).then(|| (ip, port).into())
}

fn entries<T: serde::de::DeserializeOwned>(array: &Value, count: usize) -> Vec<T> {
    array
        .as_array()
        .into_iter()
        .flatten()
        .take(count)
        .filter_map(|value| T::deserialize(value).ok())
        .collect()
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
        if let Some(wire) = self.wire.take() {
            // Allow graceful detach even when the project window closes immediately.
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                drop(wire);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, SyncSender};

    struct Adapter {
        session: Session,
        request: Receiver<Value>,
        message: SyncSender<Result<Value, String>>,
        context: egui::Context,
        breakpoints: Breakpoints,
        watches: Vec<String>,
    }

    impl Adapter {
        fn new() -> Self {
            let launch = Launch {
                endpoint: Endpoint::Tcp("127.0.0.1:8123".parse().unwrap()),
                adapter_id: "pwa-node",
                request: Request::Attach,
                terminate_debuggee: false,
                arguments: json!({"port": 9229}),
                label: "Target".into(),
                help: "Test adapter setup",
            };
            let (wire, request, message) = Transport::mock();
            Self {
                session: Session::new(launch, wire).unwrap(),
                request,
                message,
                context: egui::Context::default(),
                breakpoints: [(PathBuf::from("/project/main.js"), BTreeSet::from([5]))].into(),
                watches: vec!["answer".into()],
            }
        }

        fn poll(&mut self) -> Vec<Effect> {
            self.session
                .poll(&self.breakpoints, &self.watches, &self.context)
        }

        fn request(&self, command: &str) -> Value {
            let request = self.request.try_recv().expect("expected debugger request");
            assert_eq!(request["command"], command);
            request
        }

        fn reply(&self, request: &Value, body: Value) {
            self.message.send(Ok(json!({
                "type": "response", "request_seq": request["seq"], "success": true, "body": body,
            }))).unwrap();
        }

        fn event(&self, event: &str, body: Value) {
            self.message
                .send(Ok(json!({"type": "event", "event": event, "body": body})))
                .unwrap();
        }

        fn connect(&mut self) {
            let initialize = self.request("initialize");
            assert_eq!(
                initialize["arguments"]["supportsStartDebuggingRequest"],
                true
            );
            self.reply(
                &initialize,
                json!({"supportsConfigurationDoneRequest": true, "supportsStepInTargetsRequest": true}),
            );
            self.poll();
            let attach = self.request("attach");
            assert_eq!(attach["arguments"]["port"], 9229);
            self.event("initialized", json!({}));
            self.poll();
            let breakpoints = self.request("setBreakpoints");
            assert_eq!(
                breakpoints["arguments"]["breakpoints"],
                json!([{"line": 5}])
            );
            self.reply(&breakpoints, json!({}));
            self.reply(&self.request("setExceptionBreakpoints"), json!({}));
            self.reply(&self.request("configurationDone"), json!({}));
            self.reply(&attach, json!({}));
            self.poll();
            self.reply(
                &self.request("threads"),
                json!({"threads": [{"id": 3, "name": "main"}]}),
            );
            self.poll();
        }

        fn stop_with_frame(&mut self) {
            self.event("stopped", json!({"reason": "breakpoint", "threadId": 3}));
            self.poll();
            let threads = self.request("threads");
            let stack = self.request("stackTrace");
            self.reply(&threads, json!({"threads": [{"id": 3, "name": "main"}]}));
            self.reply(&stack, json!({"stackFrames": [
                {"id": 7, "name": "main", "source": {"path": "/project/main.js"}, "line": 5, "column": 1},
            ]}));
            self.poll();
            self.reply(&self.request("scopes"), json!({"scopes": []}));
            self.reply(&self.request("evaluate"), json!({"result": "42"}));
            self.poll();
        }
    }

    #[test]
    fn mute_updates_the_adapter_without_removing_saved_breakpoints() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.stop_with_frame();
        let path = Path::new("/project/main.js");
        adapter.session.mute_breakpoints(true, &adapter.breakpoints);
        adapter.poll();
        let muted = adapter.request("setBreakpoints");
        assert_eq!(muted["arguments"]["breakpoints"], json!([]));
        assert_eq!(adapter.breakpoints[path], BTreeSet::from([5]));
        adapter.reply(&muted, json!({}));
        adapter
            .session
            .run_to_cursor(path, 8, adapter.breakpoints.get(path));
        let temporary = adapter.request("setBreakpoints");
        assert_eq!(temporary["arguments"]["breakpoints"], json!([{"line": 8}]));
        adapter.reply(&temporary, json!({"breakpoints": [{"verified": true}]}));
        adapter.poll();
        let resume = adapter.request("continue");
        adapter.reply(&resume, json!({}));
        adapter.poll();
        adapter.event("stopped", json!({"reason": "breakpoint", "threadId": 3}));
        adapter.poll();
        let cleared = adapter.request("setBreakpoints");
        assert_eq!(cleared["arguments"]["breakpoints"], json!([]));
        adapter.request("threads");
        adapter.request("stackTrace");
        adapter
            .session
            .mute_breakpoints(false, &adapter.breakpoints);
        adapter.poll();
        let restored = adapter.request("setBreakpoints");
        assert_eq!(restored["arguments"]["breakpoints"], json!([{"line": 5}]));
    }

    #[test]
    fn disabled_breakpoint_keeps_its_condition_and_is_skipped_during_run_to_cursor() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.stop_with_frame();
        let path = PathBuf::from("/project/main.js");
        adapter.session.breakpoint_capabilities.condition = true;
        let saved = BreakpointSettings {
            condition: "answer == 42".into(),
            disabled: true,
            ..Default::default()
        };
        adapter
            .session
            .breakpoint_options
            .insert(path.clone(), [(5, saved)].into());
        adapter
            .session
            .update_breakpoints(&path, adapter.breakpoints.get(&path));
        let disabled = adapter.request("setBreakpoints");
        assert_eq!(disabled["arguments"]["breakpoints"], json!([]));
        adapter
            .session
            .run_to_cursor(&path, 8, adapter.breakpoints.get(&path));
        let temporary = adapter.request("setBreakpoints");
        assert_eq!(temporary["arguments"]["breakpoints"], json!([{"line": 8}]));
        adapter.reply(&temporary, json!({"breakpoints": [{"verified": true}]}));
        adapter.poll();
        adapter.request("continue");
        adapter
            .session
            .breakpoint_options
            .get_mut(&path)
            .unwrap()
            .get_mut(&5)
            .unwrap()
            .disabled = false;
        adapter
            .session
            .update_breakpoints(&path, adapter.breakpoints.get(&path));
        let enabled = adapter.request("setBreakpoints");
        assert_eq!(
            enabled["arguments"]["breakpoints"],
            json!([{"line": 5, "condition": "answer == 42"}, {"line": 8}])
        );
    }

    #[test]
    fn evaluation_uses_the_current_frame_and_discards_obsolete_results() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.stop_with_frame();
        adapter.session.evaluate_expression("answer + 1");
        let first = adapter.request("evaluate");
        assert_eq!(
            first["arguments"],
            json!({"expression": "answer + 1", "frameId": 7, "context": "repl"})
        );
        adapter.session.evaluation = Evaluation::Idle;
        adapter.session.evaluate_expression("answer + 2");
        let second = adapter.request("evaluate");
        adapter.reply(&second, json!({"result": "44"}));
        adapter.reply(&first, json!({"result": "43"}));
        adapter.poll();
        assert!(
            matches!(&adapter.session.evaluation, Evaluation::Complete(Ok(value)) if value == "44")
        );
        assert_eq!(adapter.session.watch_values["answer"], "42");
    }

    #[test]
    fn smart_step_into_sends_the_selected_adapter_target() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.stop_with_frame();
        assert!(adapter.session.can_select_step_target());
        adapter.session.request_step_targets();
        let request = adapter.request("stepInTargets");
        assert_eq!(request["arguments"]["frameId"], 7);
        adapter.reply(
            &request,
            json!({"targets": [{"id": 15, "label": "call()"}]}),
        );
        adapter.poll();
        adapter.session.step_into_target(20);
        assert!(adapter.request.try_recv().is_err());
        adapter.session.step_into_target(15);
        let step = adapter.request("stepIn");
        assert_eq!(step["arguments"], json!({"threadId": 3, "targetId": 15}));
    }

    #[test]
    fn force_step_waits_for_mute_acknowledgment_then_restores_on_the_next_stop() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.stop_with_frame();
        adapter
            .session
            .advanced_step(Step::Over, &adapter.breakpoints);
        adapter.poll();
        let cleared = adapter.request("setBreakpoints");
        assert_eq!(cleared["arguments"]["breakpoints"], json!([]));
        assert!(adapter.request.try_recv().is_err());
        assert!(!adapter.session.can_step());
        adapter.reply(&cleared, json!({"breakpoints": []}));
        adapter.poll();
        let step = adapter.request("next");
        assert_eq!(step["arguments"], json!({"threadId": 3}));
        adapter.reply(&step, json!({}));
        adapter.poll();
        adapter.event("stopped", json!({"reason":"step","threadId":3}));
        adapter.poll();
        adapter.request("threads");
        adapter.request("stackTrace");
        let restored = adapter.request("setBreakpoints");
        assert_eq!(restored["arguments"]["breakpoints"], json!([{"line":5}]));
    }

    #[test]
    fn rejected_advanced_mute_never_executes_the_debuggee() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.stop_with_frame();
        adapter
            .session
            .advanced_step(Step::Over, &adapter.breakpoints);
        adapter.poll();
        let cleared = adapter.request("setBreakpoints");
        adapter.message.send(Ok(json!({
            "type":"response", "request_seq":cleared["seq"], "success":false, "message":"fixture refused"
        }))).unwrap();
        adapter.poll();
        let restored = adapter.request("setBreakpoints");
        assert_eq!(restored["arguments"]["breakpoints"], json!([{"line":5}]));
        assert!(adapter.request.try_recv().is_err());
        assert!(adapter.session.paused());
    }

    #[test]
    fn project_only_python_step_applies_and_restores_the_debugger_filter() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.stop_with_frame();
        adapter.session.launch.adapter_id = "debugpy";
        adapter
            .session
            .advanced_step(Step::MyCode, &adapter.breakpoints);
        let filter = adapter.request("evaluate");
        assert!(
            filter["arguments"]["expression"]
                .as_str()
                .unwrap()
                .contains("set_use_libraries_filter(True)")
        );
        assert!(adapter.request.try_recv().is_err());
        adapter.reply(&filter, json!({"result":"False"}));
        adapter.poll();
        let step = adapter.request("stepIn");
        assert_eq!(step["arguments"], json!({"threadId":3}));
        adapter.reply(&step, json!({}));
        adapter.poll();
        adapter.event("stopped", json!({"reason":"step","threadId":3}));
        adapter.poll();
        let threads = adapter.request("threads");
        let stack = adapter.request("stackTrace");
        adapter.reply(&threads, json!({"threads":[{"id":3,"name":"main"}]}));
        adapter.reply(
            &stack,
            json!({"stackFrames":[{"id":11,"name":"fixture","line":2,"column":1}]}),
        );
        adapter.poll();
        adapter.request("scopes");
        adapter.request("evaluate");
        let restore = adapter.request("evaluate");
        assert_eq!(restore["arguments"]["frameId"], 11);
        assert!(
            restore["arguments"]["expression"]
                .as_str()
                .unwrap()
                .contains("set_use_libraries_filter(False)")
        );
        assert!(!adapter.session.can_step());
        adapter.reply(&restore, json!({"result":"True"}));
        adapter.poll();
        assert!(adapter.session.can_step());
    }

    #[test]
    fn native_thread_holds_do_not_substitute_a_global_pause_or_continue() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.stop_with_frame();
        adapter.session.launch.adapter_id = "lldb";
        adapter.session.threads.push(Thread {
            id: 8,
            name: "worker".into(),
        });
        adapter.session.suspend_thread(true);
        let hold = adapter.request("evaluate");
        assert!(
            hold["arguments"]["expression"]
                .as_str()
                .unwrap()
                .contains(r#"\"thread\":3"#)
        );
        adapter.reply(&hold, json!({"result":"SILL_THREAD_IDS=8"}));
        adapter.poll();
        assert_eq!(adapter.session.held_threads, BTreeSet::from([8]));
        assert!(adapter.request.try_recv().is_err());
        assert!(!adapter.session.can_suspend_thread(true));
        adapter.session.selected_thread = Some(8);
        adapter.session.resume_thread();
        let release = adapter.request("evaluate");
        assert!(
            release["arguments"]["expression"]
                .as_str()
                .unwrap()
                .contains(r#"\"thread\":8"#)
        );
        adapter.reply(&release, json!({"result":"SILL_THREAD_IDS=8"}));
        adapter.poll();
        assert!(adapter.session.held_threads.is_empty());
    }

    #[test]
    fn force_run_suppresses_existing_breakpoints_until_the_next_stop() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.stop_with_frame();
        let path = Path::new("/project/main.js");
        let other = PathBuf::from("/project/other.js");
        adapter.breakpoints.insert(other, [22].into());
        adapter
            .session
            .force_run_to_cursor(path, 8, &adapter.breakpoints);
        let cursor = adapter.request("setBreakpoints");
        assert_eq!(cursor["arguments"]["breakpoints"], json!([{"line":8}]));
        let muted = adapter.request("setBreakpoints");
        assert_eq!(muted["arguments"]["breakpoints"], json!([]));
        adapter.reply(&cursor, json!({"breakpoints": [{"verified": true}]}));
        adapter.poll();
        assert!(adapter.request.try_recv().is_err());
        adapter.reply(&muted, json!({"breakpoints": []}));
        adapter.poll();
        adapter.request("continue");
        adapter.event("stopped", json!({"reason":"breakpoint","threadId":3}));
        adapter.poll();
        let restored = adapter.request("setBreakpoints");
        assert_eq!(restored["arguments"]["breakpoints"], json!([{"line":5}]));
    }

    #[test]
    fn run_to_cursor_keeps_existing_breakpoints_and_clears_the_temporary_one() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.event("stopped", json!({"reason": "breakpoint", "threadId": 3}));
        adapter.poll();
        adapter.request("threads");
        adapter.request("stackTrace");
        let path = Path::new("/project/main.js");
        adapter
            .session
            .run_to_cursor(path, 8, adapter.breakpoints.get(path));
        let temporary = adapter.request("setBreakpoints");
        assert_eq!(
            temporary["arguments"]["breakpoints"],
            json!([{"line": 5}, {"line": 8}])
        );
        assert!(adapter.request.try_recv().is_err());
        adapter.reply(
            &temporary,
            json!({"breakpoints": [{"verified": true}, {"verified": true}]}),
        );
        adapter.poll();
        let resume = adapter.request("continue");
        adapter.reply(&resume, json!({}));
        adapter.poll();
        adapter.event("stopped", json!({"reason": "breakpoint", "threadId": 3}));
        adapter.poll();
        let restored = adapter.request("setBreakpoints");
        assert_eq!(restored["arguments"]["breakpoints"], json!([{"line": 5}]));
    }

    #[test]
    fn attach_sets_breakpoints_and_inspects_the_paused_frame() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.event("stopped", json!({"reason": "breakpoint", "threadId": 3}));
        adapter.poll();
        let threads = adapter.request("threads");
        let stack = adapter.request("stackTrace");
        assert_eq!(stack["arguments"]["threadId"], 3);
        let file = std::env::current_dir().unwrap().join("main.js");
        adapter.reply(
            &stack,
            json!({"stackFrames": [
                {"id": 7, "name": "main", "source": {"path": file}, "line": 5, "column": 1},
                {"id": 8, "name": "parent", "line": 0, "column": 0},
            ]}),
        );
        adapter.reply(&threads, json!({"threads": [{"id": 3, "name": "main"}]}));
        assert!(matches!(adapter.poll().as_slice(), [Effect::Reveal]));
        assert_eq!(
            adapter.session.frames[0].location(),
            Some((file.as_path(), 5, 1))
        );
        assert_eq!(adapter.session.selected_frame, Some(7));
        let scopes = adapter.request("scopes");
        let watch = adapter.request("evaluate");
        assert_eq!(watch["arguments"]["frameId"], 7);
        adapter.reply(
            &scopes,
            json!({"scopes": [{"name": "Local", "variablesReference": 12}]}),
        );
        adapter.reply(&watch, json!({"result": "42"}));
        adapter.poll();
        assert_eq!(adapter.session.watch_values["answer"], "42");
        adapter.session.load_variables(12);
        let variables = adapter.request("variables");
        assert_eq!(variables["arguments"]["variablesReference"], 12);
        adapter.reply(
            &variables,
            json!({"variables": [{"name": "answer", "value": "42", "variablesReference": 0}]}),
        );
        adapter.poll();
        assert_eq!(
            adapter.session.variables[&12].as_ref().unwrap()[0].value,
            "42"
        );

        adapter.session.select_frame(8, &adapter.watches);
        adapter.reply(&adapter.request("scopes"), json!({"scopes": []}));
        let old_watch = adapter.request("evaluate");
        adapter.session.control("next");
        let step = adapter.request("next");
        adapter.event("stopped", json!({"reason": "step", "threadId": 3}));
        adapter.reply(&step, json!({}));
        adapter.reply(&old_watch, json!({"result": "obsolete"}));
        adapter.poll();
        assert!(adapter.session.paused());
        assert!(adapter.session.watch_values.is_empty());
        adapter.session.stop();
        adapter.request("threads");
        adapter.request("stackTrace");
        let disconnect = adapter.request("disconnect");
        assert_eq!(disconnect["arguments"]["terminateDebuggee"], false);
        adapter.reply(&disconnect, json!({}));
        adapter.poll();
        assert!(!adapter.session.active());
    }

    #[test]
    fn javascript_children_reuse_the_local_adapter_transport() {
        let mut adapter = Adapter::new();
        adapter.connect();
        adapter.message.send(Ok(json!({
            "type": "request", "seq": 25, "command": "startDebugging",
            "arguments": {
                "request": "attach",
                "configuration": {"type": "pwa-node", "name": "Child", "__pendingTargetId": "child"},
            },
        }))).unwrap();
        let effects = adapter.poll();
        let [Effect::StartChild { request, launch }] = effects.as_slice() else {
            panic!("expected a child debugging session");
        };
        assert_eq!(*request, 25);
        assert_eq!(launch.label, "Child");
        assert_eq!(launch.arguments["__pendingTargetId"], "child");
        assert!(matches!(launch.endpoint, Endpoint::Tcp(address) if address.port() == 8123));
    }
}
