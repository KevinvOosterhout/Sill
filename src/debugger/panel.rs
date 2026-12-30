use super::launch::{self, Launch, Request};
use super::session::{Evaluation, Session, StepTargets};
use super::transport::Endpoint;
use super::{CargoStage, Command, Debugger};
use crate::editor::Editor;
use crate::python::{self, Python};
use crate::theme::quiet_button;
use crate::theme::{self, dialog};
use eframe::egui;
use serde_json::json;
use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Frames,
    Watches,
    Breakpoints,
    Output,
}

pub(super) struct EvaluationDialog {
    session: usize,
    frame: (u64, i64),
    expression: String,
    focus: bool,
    console: Option<Console>,
}

#[derive(Default)]
struct Console {
    pending: Option<String>,
    history: VecDeque<(String, Result<String, String>)>,
}

impl EvaluationDialog {
    pub fn new(session: usize, frame: (u64, i64), selection: Option<&str>) -> Self {
        Self {
            session,
            frame,
            expression: selection.unwrap_or_default().chars().take(4096).collect(),
            focus: true,
            console: None,
        }
    }

    pub fn console(session: usize, frame: (u64, i64)) -> Self {
        Self {
            console: Some(Console::default()),
            ..Self::new(session, frame, None)
        }
    }
}

fn bounded_repl_output(mut value: String) -> String {
    if let Some((end, _)) = value.char_indices().nth(8192) {
        value.truncate(end);
        value.push('…');
    }
    value
}

pub(super) struct StepTargetDialog {
    session: usize,
    frame: (u64, i64),
    selected: usize,
    pub jump: bool,
}

impl StepTargetDialog {
    pub fn new(session: usize, frame: (u64, i64)) -> Self {
        Self {
            session,
            frame,
            selected: 0,
            jump: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    BrowserLaunch,
    BrowserAttach,
    Node,
    PythonPort,
    PythonProcess,
    Native,
    NativeWait,
}

impl Target {
    const ITEMS: [(Self, &'static str); 7] = [
        (Self::BrowserLaunch, "Launch Chrome"),
        (Self::BrowserAttach, "Attach to Chrome"),
        (Self::Node, "Attach to Node.js"),
        (Self::PythonPort, "Attach to Python debug port"),
        (Self::PythonProcess, "Attach to Python process"),
        (Self::Native, "Attach to native process"),
        (Self::NativeWait, "Wait for a native process"),
    ];

    fn label(self) -> &'static str {
        Self::ITEMS
            .iter()
            .find(|(kind, _)| *kind == self)
            .map_or("", |(_, label)| label)
    }

    fn javascript(self) -> bool {
        matches!(self, Self::BrowserLaunch | Self::BrowserAttach | Self::Node)
    }

    fn default_port(self) -> &'static str {
        match self {
            Self::Node => "9229",
            Self::BrowserAttach => "9222",
            Self::PythonPort => "5678",
            _ => "",
        }
    }
}

impl Debugger {
    pub(crate) fn block_configuration(&mut self) {
        self.configure = false;
    }
    pub fn configuration_ui(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        python: &Python,
        editor: &mut Editor,
    ) {
        self.breakpoint_options_ui(ctx, editor);
        self.evaluation_ui(ctx, editor);
        self.step_target_ui(ctx, editor);
        if !self.configure {
            return;
        }
        let response = dialog::show(ctx, egui::Id::new("debug-target"), 425.0, |ui| {
            dialog::heading(ui, "Debug Target");
            egui::ComboBox::from_id_salt("debug-target-kind")
                .selected_text(self.target.label())
                .width(220.0)
                .truncate()
                .show_ui(ui, |ui| {
                    for (kind, label) in Target::ITEMS {
                        if ui.selectable_value(&mut self.target, kind, label).changed() {
                            self.target_port = kind.default_port().into();
                        }
                    }
                });
            if self.target.javascript() {
                field(ui, "Adapter port", &mut self.adapter_port, 5);
                ui.label(
                    egui::RichText::new("Start the standalone js-debug DAP server on 127.0.0.1.")
                        .color(ui.visuals().weak_text_color()),
                );
            }
            match self.target {
                Target::BrowserLaunch => {
                    field(ui, "Page URL", &mut self.browser_url, 1024);
                }
                Target::BrowserAttach | Target::Node | Target::PythonPort => {
                    field(ui, "Target port", &mut self.target_port, 5);
                    let instruction = match self.target {
                        Target::BrowserAttach => "Use Chrome’s local remote debugging port.",
                        Target::Node => "Start Node with --inspect or --inspect-brk.",
                        _ => "Start Python with -m debugpy --listen 127.0.0.1:5678.",
                    };
                    ui.label(
                        egui::RichText::new(instruction).color(ui.visuals().weak_text_color()),
                    );
                }
                Target::NativeWait => {
                    field(ui, "Executable", &mut self.process_id, 2048);
                    ui.label(
                        egui::RichText::new("LLDB waits for a process with this executable name.")
                            .color(ui.visuals().weak_text_color()),
                    );
                }
                Target::PythonProcess | Target::Native => {
                    field(ui, "Process ID", &mut self.process_id, 10);
                }
            }
            if !self.notice.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &self.notice);
            }
            dialog::footer(ui, |ui| {
                let action = if self.target == Target::BrowserLaunch {
                    "Launch"
                } else {
                    "Attach"
                };
                if theme::primary_action(ui, true, action).clicked() {
                    self.start_from_dialog(root, python, editor, ctx);
                }
                if ui.add(theme::action_button("Cancel")).clicked() {
                    self.configure = false;
                    self.notice.clear();
                    editor.focus();
                }
            });
        });
        if response.should_close() {
            self.configure = false;
            self.notice.clear();
            editor.focus();
        }
    }

    fn evaluation_ui(&mut self, ctx: &egui::Context, editor: &mut Editor) {
        let Some(mut state) = self.evaluation.take() else {
            return;
        };
        let Some(session) = self.sessions.get_mut(state.session) else {
            editor.focus();
            return;
        };
        if self.selected != state.session || session.frame_token() != Some(state.frame) {
            session.evaluation = Evaluation::Idle;
            editor.focus();
            return;
        }
        if let Some(console) = &mut state.console
            && matches!(session.evaluation, Evaluation::Complete(_))
            && let Some(expression) = console.pending.take()
            && let Evaluation::Complete(result) = std::mem::take(&mut session.evaluation)
        {
            console.history.push_back((
                expression,
                result.map(bounded_repl_output).map_err(bounded_repl_output),
            ));
            if console.history.len() > 32 {
                console.history.pop_front();
            }
        }
        let name = if state.console.is_some() {
            "Debug Console"
        } else {
            "Evaluate Expression"
        };
        let modal = dialog::show(ctx, egui::Id::new("debug-evaluation"), 500.0, |ui| {
            let close = dialog::header(ui, name);
            if let Some(console) = &state.console {
                if !console.history.is_empty() {
                    egui::ScrollArea::vertical()
                        .id_salt("debug-console-transcript")
                        .max_height(dialog::remaining_height(ui, 128.0).clamp(64.0, 220.0))
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for (expression, result) in &console.history {
                                ui.monospace(format!(">>> {expression}"));
                                match result {
                                    Ok(value) if !value.is_empty() => {
                                        ui.monospace(value);
                                    }
                                    Ok(_) => {}
                                    Err(error) => {
                                        ui.colored_label(ui.visuals().error_fg_color, error);
                                    }
                                }
                            }
                        });
                }
                if !session.output.is_empty() {
                    let start = session
                        .output
                        .match_indices('\n')
                        .rev()
                        .nth(59)
                        .map_or(0, |(index, _)| index + 1);
                    let start = session
                        .output
                        .char_indices()
                        .rev()
                        .nth(8191)
                        .map_or(start, |(index, _)| start.max(index));
                    ui.collapsing("Program Output", |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("debug-console-output")
                            .max_height(90.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| output(ui, &session.output[start..]));
                    });
                }
            }
            let id = ui.make_persistent_id("expression");
            let enter = ui.memory(|memory| memory.has_focus(id))
                && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            let input = ui.add(
                theme::text_field(&mut state.expression)
                    .id(id)
                    .hint_text(if state.console.is_some() {
                        "Command in the selected stack frame"
                    } else {
                        "Expression in the selected stack frame"
                    })
                    .desired_width(f32::INFINITY)
                    .char_limit(4096),
            );
            if std::mem::take(&mut state.focus) {
                input.request_focus();
            }
            match &session.evaluation {
                Evaluation::Idle => {}
                Evaluation::Pending(_) => {
                    ui.spinner().on_hover_text("Evaluating expression");
                }
                Evaluation::Complete(Ok(value)) => {
                    egui::ScrollArea::vertical()
                        .max_height(dialog::remaining_height(ui, 60.0).clamp(70.0, 220.0))
                        .show(ui, |ui| ui.monospace(value));
                }
                Evaluation::Complete(Err(error)) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            }
            dialog::footer(ui, |ui| {
                let expression = state.expression.trim();
                let enabled =
                    !expression.is_empty() && !matches!(session.evaluation, Evaluation::Pending(_));
                let label = if state.console.is_some() {
                    "Run Command"
                } else {
                    "Evaluate"
                };
                if theme::primary_action(ui, enabled, label).clicked() || enabled && enter {
                    session.evaluate_expression(expression);
                    if let Some(console) = &mut state.console {
                        console.pending = Some(expression.to_owned());
                        state.expression.clear();
                    }
                    input.request_focus();
                }
            });
            close
        });
        if modal.inner || modal.should_close() {
            session.evaluation = Evaluation::Idle;
            editor.focus();
        } else {
            self.evaluation = Some(state);
        }
    }

    fn step_target_ui(&mut self, ctx: &egui::Context, editor: &mut Editor) {
        let Some(mut state) = self.step_targets.take() else {
            return;
        };
        let Some(session) = self.sessions.get_mut(state.session) else {
            editor.focus();
            return;
        };
        if self.selected != state.session || session.frame_token() != Some(state.frame) {
            session.step_targets = StepTargets::Idle;
            editor.focus();
            return;
        }
        let mut target = None;
        let modal = dialog::show(ctx, egui::Id::new("debug-step-target"), 455.0, |ui| {
            let close = dialog::header(
                ui,
                if state.jump {
                    "Jump to Line"
                } else {
                    "Smart Step Into"
                },
            );
            match &session.step_targets {
                StepTargets::Idle => {
                    ui.label("Request execution targets again for the current stack frame.");
                }
                StepTargets::Pending(_) => {
                    ui.spinner().on_hover_text("Looking up execution targets");
                }
                StepTargets::Complete(Err(error)) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                StepTargets::Complete(Ok(targets)) if targets.is_empty() => {
                    ui.label("The debugger found no valid execution targets here.");
                }
                StepTargets::Complete(Ok(targets)) => {
                    let (step, enter) = ui.input_mut(|input| {
                        let down = input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
                        let up = input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
                        let enter = input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                        (isize::from(down) - isize::from(up), enter)
                    });
                    state.selected = state
                        .selected
                        .saturating_add_signed(step)
                        .min(targets.len() - 1);
                    egui::ScrollArea::vertical()
                        .max_height(dialog::remaining_height(ui, 60.0).clamp(70.0, 220.0))
                        .show(ui, |ui| {
                            for (index, option) in targets.iter().enumerate() {
                                let row =
                                    ui.selectable_label(index == state.selected, &option.label);
                                if step != 0 && index == state.selected {
                                    row.scroll_to_me(None);
                                }
                                if row.clicked() {
                                    state.selected = index;
                                }
                                if row.double_clicked() {
                                    target = Some(option.id);
                                }
                            }
                        });
                    if state.jump {
                        ui.label("The debugger moves the instruction pointer without executing skipped lines.");
                    }
                    dialog::footer(ui, |ui| {
                        let label = if state.jump { "Jump" } else { "Step Into" };
                        if theme::primary_action(ui, true, label).clicked() || enter {
                            target = Some(targets[state.selected].id);
                        }
                    });
                }
            }
            close
        });
        if let Some(target) = target {
            if state.jump {
                session.goto_target(target);
            } else {
                session.step_into_target(target);
            }
        }
        if target.is_some() || modal.inner || modal.should_close() {
            session.step_targets = StepTargets::Idle;
            editor.focus();
        } else {
            self.step_targets = Some(state);
        }
    }

    fn breakpoint_options_ui(&mut self, ctx: &egui::Context, editor: &mut Editor) {
        let Some((path, line, mut options)) = self.edit_breakpoint.take() else {
            return;
        };
        let capabilities = self
            .sessions
            .get(self.selected)
            .map_or_else(Default::default, |session| session.breakpoint_capabilities);
        let mut save = false;
        let mut cancel = false;
        let response = dialog::show(ctx, egui::Id::new("breakpoint-options"), 425.0, |ui| {
            dialog::heading(ui, "Edit Breakpoint");
            ui.label(format!("{}:{line}", path.display()));
            let mut enabled = !options.disabled;
            if ui.checkbox(&mut enabled, "Enabled").changed() {
                options.disabled = !enabled;
            }
            for (supported, name, value) in [
                (capabilities.condition, "Condition", &mut options.condition),
                (
                    capabilities.hit_condition,
                    "Hit condition",
                    &mut options.hit_condition,
                ),
                (
                    capabilities.log_message,
                    "Log message",
                    &mut options.log_message,
                ),
            ] {
                ui.add_enabled_ui(supported, |ui| field(ui, name, value, 1024))
                    .response
                    .on_disabled_hover_text(
                        "The current debug adapter does not support this breakpoint option.",
                    );
            }
            dialog::footer(ui, |ui| {
                save = theme::primary_action(ui, true, "Apply").clicked();
                cancel = ui.add(theme::action_button("Cancel")).clicked();
            });
        });
        if save {
            let exists = editor
                .breakpoints()
                .get(&path)
                .is_some_and(|lines| lines.contains(&line));
            if !exists && let Err(error) = editor.toggle_breakpoint(&path, line) {
                self.notice = error.to_string();
                return;
            }
            self.breakpoint_options
                .entry(path.clone())
                .or_default()
                .insert(line, options);
            self.update_breakpoints(editor, &path);
            editor.focus();
        } else if cancel || response.should_close() {
            editor.focus();
        } else {
            self.edit_breakpoint = Some((path, line, options));
        }
    }

    pub(super) fn dialog_launch(&self, root: &Path, python: &Python) -> Result<Launch, String> {
        if root.to_str().is_none() {
            return Err("The debug adapter requires a UTF-8 project path.".into());
        }
        let local_address = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let pid = || {
            self.process_id
                .trim()
                .parse::<i32>()
                .ok()
                .filter(|pid| *pid > 0)
                .ok_or_else(|| "Enter a positive process ID.".to_owned())
        };
        let target_port = || launch::parse_port(&self.target_port);
        match self.target {
            Target::NativeWait => {
                let program = self.process_id.trim();
                if program.is_empty() || program.chars().any(char::is_control) {
                    return Err("Enter the executable to wait for.".into());
                }
                let mut launch =
                    launch::native(root, Request::Attach, format!("Wait for {program}"));
                launch.arguments = json!({"program": program, "waitFor": true});
                Ok(launch)
            }
            Target::Native => {
                let pid = pid()?;
                let mut launch =
                    launch::native(root, Request::Attach, format!("Native process {pid}"));
                launch.arguments = json!({"pid": pid});
                Ok(launch)
            }
            Target::PythonProcess => {
                let interpreter = python
                    .selected()
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_else(|| python::automatic_program(root));
                let pid = pid()?;
                let mut launch = launch::python(root, &interpreter, Request::Attach);
                launch.label = format!("Python process {pid}");
                launch.arguments = json!({"processId": pid, "subProcess": false});
                Ok(launch)
            }
            Target::PythonPort => {
                let port = target_port()?;
                Ok(Launch {
                    endpoint: Endpoint::Tcp(SocketAddr::new(local_address, port)),
                    adapter_id: "debugpy",
                    request: Request::Attach,
                    terminate_debuggee: false,
                    arguments: json!({"subProcess": true, "justMyCode": true}),
                    label: format!("Python localhost:{port}"),
                    help: "Start Python with debugpy listening on the chosen local port.",
                })
            }
            Target::BrowserLaunch => {
                let url = url::Url::parse(self.browser_url.trim())
                    .ok()
                    .filter(|url| matches!(url.scheme(), "http" | "https"))
                    .ok_or("Enter an HTTP or HTTPS page URL.")?;
                let mut launch = launch::javascript(
                    &self.adapter_port,
                    Request::Launch,
                    "pwa-chrome",
                    "Chrome".into(),
                )?;
                launch.arguments = json!({
                    "name": launch.label, "type": "pwa-chrome", "request": "launch",
                    "url": url.as_str(), "webRoot": root, "cwd": root,
                    "userDataDir": true,
                });
                Ok(launch)
            }
            Target::BrowserAttach | Target::Node => {
                let browser = self.target == Target::BrowserAttach;
                let port = target_port()?;
                let kind = if browser { "pwa-chrome" } else { "pwa-node" };
                let description = if browser { "Chrome" } else { "Node.js" };
                let mut launch = launch::javascript(
                    &self.adapter_port,
                    Request::Attach,
                    kind,
                    format!("{description} localhost:{port}"),
                )?;
                launch.arguments = json!({
                    "name": launch.label, "type": kind, "request": "attach",
                    "port": port, "address": local_address, "webRoot": root, "cwd": root,
                });
                Ok(launch)
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, root: &Path, editor: &mut Editor) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!self.active(), quiet_button("Debug target…"))
                .clicked()
            {
                self.open_configuration();
            }
            if self.active() {
                let attached = self.sessions.first().is_some_and(Session::attached);
                if ui
                    .button(if attached { "Disconnect" } else { "Stop" })
                    .clicked()
                {
                    self.stop();
                }
            }
            if !self.sessions.is_empty() {
                for (label, command) in [
                    ("Continue", Command::Resume),
                    ("Pause", Command::Pause),
                    ("Step over", Command::StepOver),
                    ("Step in", Command::StepInto),
                    ("Step out", Command::StepOut),
                    ("Smart Step Into…", Command::SmartStepInto),
                    ("Evaluate…", Command::Evaluate),
                ] {
                    if ui
                        .add_enabled(self.command_enabled(command), quiet_button(label))
                        .on_disabled_hover_text(command.unavailable_reason())
                        .clicked()
                    {
                        self.run_command(command, editor);
                    }
                }
                if ui
                    .add_enabled(self.can_run_to_cursor(), quiet_button("Run to Cursor"))
                    .clicked()
                    && let (Some(path), Some((line, _))) =
                        (editor.active_path(), editor.cursor_position())
                {
                    if editor.resource_is_dirty(path) {
                        self.notice = "Save the active file before running to the cursor.".into();
                    } else {
                        self.run_to_cursor(editor, path, line);
                    }
                }
            }
            if ui
                .add(quiet_button(if self.breakpoints_muted {
                    "Unmute Breakpoints"
                } else {
                    "Mute Breakpoints"
                }))
                .clicked()
            {
                self.run_command(Command::ToggleMuteBreakpoints, editor);
            }
        });
        if !self.notice.is_empty() {
            ui.colored_label(ui.visuals().warn_fg_color, &self.notice);
        }
        ui.horizontal_wrapped(|ui| {
            if self.sessions.len() > 1 {
                egui::ComboBox::from_id_salt("debug-session")
                    .selected_text(self.sessions.get(self.selected).map_or("", Session::label))
                    .show_ui(ui, |ui| {
                        for (index, session) in self.sessions.iter().enumerate() {
                            ui.selectable_value(&mut self.selected, index, session.label());
                        }
                    });
            }
            let status = if self.preparation.is_some() {
                "Loading environment files…"
            } else if self.build.is_running() {
                self.build.status()
            } else if matches!(self.cargo, Some(CargoStage::FindingExecutable(_))) {
                "Finding Cargo executable…"
            } else {
                self.sessions
                    .get(self.selected)
                    .map_or("Ready", Session::status)
            };
            ui.label(egui::RichText::new(status).color(ui.visuals().weak_text_color()));
        });
        ui.horizontal(|ui| {
            for (tab, label) in [
                (Tab::Frames, "Call Stack & Variables"),
                (Tab::Watches, "Watches"),
                (Tab::Breakpoints, "Breakpoints"),
                (Tab::Output, "Output"),
            ] {
                ui.selectable_value(&mut self.tab, tab, label);
            }
        });
        ui.separator();
        match self.tab {
            Tab::Frames => self.frames_ui(ui, editor),
            Tab::Watches => self.watches_ui(ui),
            Tab::Breakpoints => self.breakpoints_ui(ui, root, editor),
            Tab::Output => {
                let session = self.sessions.get(self.selected);
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        if !self.build.output().is_empty() {
                            output(ui, self.build.output());
                        }
                        if let Some(session) = session {
                            output(ui, &session.output);
                        }
                    });
            }
        }
    }

    fn frames_ui(&mut self, ui: &mut egui::Ui, editor: &mut Editor) {
        let Some(session) = self.sessions.get_mut(self.selected) else {
            ui.label("Choose a launch configuration to start debugging.");
            return;
        };
        if !session.paused() {
            ui.label("Call frames and variables appear when execution pauses.");
            return;
        }
        let mut frame = None;
        ui.columns(2, |columns| {
            let [stack, variables] = columns else { return };
            let mut selected = session.thread();
            if session.threads.len() > 1 {
                egui::ComboBox::from_id_salt("debug-thread")
                    .selected_text(
                        session
                            .threads
                            .iter()
                            .find(|thread| Some(thread.id) == selected)
                            .map_or("Thread", |thread| thread.name.as_str()),
                    )
                    .show_ui(stack, |ui| {
                        for thread in &session.threads {
                            ui.selectable_value(&mut selected, Some(thread.id), &thread.name);
                        }
                    });
            }
            if let Some(id) = selected.filter(|id| Some(*id) != session.thread()) {
                session.select_thread(id);
            }
            egui::ScrollArea::vertical()
                .id_salt("debug-stack")
                .show(stack, |ui| {
                    for entry in &session.frames {
                        let location = entry
                            .location()
                            .map(|(path, line, _)| {
                                format!(
                                    " · {}:{line}",
                                    path.file_name().unwrap_or_default().to_string_lossy()
                                )
                            })
                            .unwrap_or_default();
                        if ui
                            .selectable_label(
                                Some(entry.id) == session.selected_frame,
                                format!("{}{location}", entry.name),
                            )
                            .clicked()
                        {
                            frame = Some(entry.id);
                        }
                    }
                });
            let mut load = Vec::new();
            egui::ScrollArea::vertical()
                .id_salt("debug-variables")
                .show(variables, |ui| {
                    for scope in &session.scopes {
                        egui::CollapsingHeader::new(&scope.name)
                            .id_salt((session.selected_frame, scope.variables_reference))
                            .default_open(!scope.expensive)
                            .show(ui, |ui| {
                                variable_rows(
                                    ui,
                                    session,
                                    scope.variables_reference,
                                    0,
                                    &mut load,
                                    session.previous_values(&scope.name),
                                )
                            });
                    }
                });
            for reference in load {
                session.load_variables(reference);
            }
        });
        if let Some(id) = frame {
            session.select_frame(id, &self.watches);
            self.reveal_frame(editor);
            self.update_execution_location(editor);
        }
    }

    fn watches_ui(&mut self, ui: &mut egui::Ui) {
        let session = self.sessions.get_mut(self.selected);
        let mut session = session;
        ui.horizontal_wrapped(|ui| {
            let response = ui.add(
                theme::text_field(&mut self.expression)
                    .hint_text("Expression")
                    .desired_width(240.0)
                    .char_limit(512),
            );
            let entered =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled(self.watches.len() < 24, quiet_button("Add Watch"))
                .clicked();
            if (entered || clicked) && self.watches.len() < 24 {
                let expression = self.expression.trim();
                if !expression.is_empty() && !self.watches.iter().any(|watch| watch == expression) {
                    self.watches.push(expression.to_owned());
                    if let Some(session) = session.as_deref_mut() {
                        session.evaluate_watch(expression);
                    }
                }
                self.expression.clear();
                response.request_focus();
            }
        });
        let mut remove = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut watches: Vec<_> = self.watches.iter().enumerate().collect();
            watches.sort_by_key(|(_, expr)| !self.pinned_watches.contains(*expr));
            for (index, expression) in watches {
                ui.push_id(index, |ui| {
                    ui.horizontal(|ui| {
                        if ui.small_button("Remove").clicked() {
                            remove = Some(index);
                        }
                        let pinned = self.pinned_watches.contains(expression);
                        if ui
                            .small_button(if pinned { "Unpin" } else { "Pin" })
                            .clicked()
                        {
                            if pinned {
                                self.pinned_watches.remove(expression);
                            } else {
                                self.pinned_watches.insert(expression.clone());
                            }
                        }
                        ui.monospace(expression);
                        if let Some(value) = session
                            .as_deref()
                            .and_then(|session| session.watch_values.get(expression))
                        {
                            if let Some(previous) = session
                                .as_deref()
                                .and_then(|s| s.previous_watches.get(expression))
                                .filter(|old| *old != value)
                            {
                                ui.colored_label(ui.visuals().warn_fg_color, "Changed")
                                    .on_hover_text(format!("Previously {previous}"));
                            }
                            ui.add(egui::Label::new(value).truncate())
                                .on_hover_text(value);
                        }
                    });
                });
            }
        });
        if let Some(index) = remove {
            let removed = self.watches.remove(index);
            self.pinned_watches.remove(&removed);
            for session in &mut self.sessions {
                session.watch_values.remove(&removed);
                session.previous_watches.remove(&removed);
            }
        }
    }

    fn breakpoints_ui(&mut self, ui: &mut egui::Ui, root: &Path, editor: &mut Editor) {
        let mut jump = None;
        let mut remove = None;
        let mut edit = None;
        let mut toggle = None;
        if editor.breakpoints().is_empty() {
            ui.label("Click a source gutter or press Cmd/Ctrl+F8 to add a breakpoint.");
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (path, lines) in editor.breakpoints() {
                let display = path.strip_prefix(root).unwrap_or(path).display();
                for &line in lines {
                    let mut enabled = self.breakpoint_enabled(path, line);
                    ui.push_id((path, line), |ui| {
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut enabled, "Enabled").changed() {
                                toggle = Some((path.clone(), line));
                            }
                            if ui.small_button("Remove").clicked() {
                                remove = Some((path.clone(), line));
                            }
                            if ui
                                .add_enabled(self.active(), egui::Button::new("Edit…").small())
                                .clicked()
                            {
                                edit = Some((path.clone(), line));
                            }
                            if ui
                                .selectable_label(false, format!("{display}:{line}"))
                                .clicked()
                            {
                                jump = Some((path.clone(), line));
                            }
                        });
                    });
                }
            }
        });
        if let Some((path, line)) = remove {
            match editor.toggle_breakpoint(&path, line) {
                Ok(()) => self.update_breakpoints(editor, &path),
                Err(error) => self.notice = format!("Couldn’t remove breakpoint. {error}"),
            }
        }
        if let Some((path, line)) = edit {
            self.edit_breakpoint(path, line);
        }
        if let Some((path, line)) = toggle {
            self.toggle_breakpoint_enabled(editor, &path, line);
        }
        if let Some((path, line)) = jump
            && let Err(error) = super::jump(editor, &path, line, 1)
        {
            self.notice = format!("Couldn’t open breakpoint. {error}");
        }
    }
}

fn variable_rows(
    ui: &mut egui::Ui,
    session: &Session,
    reference: i64,
    depth: usize,
    load: &mut Vec<i64>,
    previous: Option<&std::collections::BTreeMap<String, String>>,
) {
    if depth >= 8 || reference <= 0 {
        return;
    }
    match session.variables.get(&reference) {
        None => {
            load.push(reference);
            ui.label("Loading…");
        }
        Some(None) => {
            ui.label("Loading…");
        }
        Some(Some(entries)) => {
            for (index, variable) in entries.iter().enumerate() {
                let name = format!("{} = {}", variable.name, variable.value);
                let name: String = name.chars().take(360).collect();
                let old = previous
                    .and_then(|values| values.get(&variable.name))
                    .filter(|value| **value != variable.value);
                let name = if old.is_some() {
                    egui::RichText::new(format!("● {name}")).color(ui.visuals().warn_fg_color)
                } else {
                    egui::RichText::new(name)
                };
                if variable.variables_reference > 0 {
                    egui::CollapsingHeader::new(name)
                        .id_salt((reference, index))
                        .show(ui, |ui| {
                            variable_rows(
                                ui,
                                session,
                                variable.variables_reference,
                                depth + 1,
                                load,
                                None,
                            )
                        });
                } else {
                    let response = ui.add(egui::Label::new(name.monospace()).truncate());
                    if let Some(old) = old {
                        response.on_hover_text(format!("{}\nPreviously {old}", variable.value));
                    } else {
                        response.on_hover_text(&variable.value);
                    }
                }
            }
        }
    }
}

fn field(ui: &mut egui::Ui, label: &str, value: &mut String, length: usize) {
    ui.horizontal(|ui| {
        let label = ui.add_sized([100.0, 0.0], egui::Label::new(label));
        let width = if length <= 10 { 90.0 } else { f32::INFINITY };
        ui.add(
            theme::text_field(value)
                .desired_width(width)
                .char_limit(length),
        )
        .labelled_by(label.id);
    });
}

fn output(ui: &mut egui::Ui, mut output: &str) {
    ui.add(
        theme::text_area(&mut output)
            .font(egui::TextStyle::Monospace)
            .desired_width(f32::INFINITY),
    );
}
