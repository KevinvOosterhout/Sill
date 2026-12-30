use super::Workspace;
use crate::{
    terminal::Terminal,
    theme::{self, dialog},
};
use eframe::egui;
use std::path::PathBuf;

#[derive(Clone, Copy)]
pub(super) enum Action {
    WithContext,
    ChooseContext,
    Window,
    Source,
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
        ("Ask Agent with Context", Self::WithContext),
        ("Ask Agent Depending on Context", Self::ChooseContext),
        ("Open Agent Sessions Window", Self::Window),
        ("Switch Between Source and Agent Session View", Self::Source),
    ];
}

#[derive(Default)]
pub(super) struct State {
    terminal: Terminal,
    draft: Option<Draft>,
    view: View,
    started: bool,
}

#[derive(Default, PartialEq, Eq)]
enum View {
    #[default]
    Source,
    Session,
    Window,
}

struct Draft {
    prompt: String,
    path: Option<PathBuf>,
    lines: Option<(usize, usize)>,
    include_file: bool,
    focus: bool,
}

impl State {
    pub(super) fn set_palette(&mut self, palette: theme::UiPalette) {
        self.terminal.set_palette(palette);
    }

    pub(super) fn running(&self) -> bool {
        self.terminal.is_running()
    }
    pub(super) fn modal_open(&self) -> bool {
        self.draft.is_some()
    }
    pub(super) fn replaces_editor(&self) -> bool {
        self.view == View::Session
    }
    pub(super) fn has_focus(&self, ctx: &egui::Context) -> bool {
        self.view == View::Session && self.terminal.has_focus(ctx)
    }
}

impl Workspace {
    pub(super) fn run_agent_menu(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::WithContext | Action::ChooseContext => {
                let path = self.editor.active_path().map(PathBuf::from);
                let lines = if matches!(action, Action::ChooseContext) {
                    self.editor.selection_lines()
                } else {
                    None
                };
                self.agent_menu.draft = Some(Draft {
                    include_file: path.is_some(),
                    path,
                    lines,
                    prompt: String::new(),
                    focus: true,
                });
            }
            Action::Window => {
                self.agent_menu.view = View::Window;
                self.agent_menu.terminal.focus();
            }
            Action::Source => {
                if self.agent_menu.view == View::Source {
                    self.agent_menu.view = View::Session;
                    self.agent_menu.terminal.focus();
                } else {
                    self.agent_menu.view = View::Source;
                    self.editor.focus();
                }
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn agent_menu_ui(&mut self, ctx: &egui::Context) {
        if let Some(mut draft) = self.agent_menu.draft.take() {
            let mut start = false;
            let response =
                dialog::show(ctx, egui::Id::new("workspace-agent-review"), 610.0, |ui| {
                    let close = dialog::header(ui, "Ask Codex");
                    ui.label(format!("Project folder  {}", self.project.root.display()));
                    if let Some(path) = &draft.path {
                        ui.checkbox(&mut draft.include_file, "Include active file path");
                        if draft.include_file {
                            ui.label(path.display().to_string());
                            if let Some((first, last)) = draft.lines {
                                ui.label(format!("Selected lines {first}–{last}"));
                            }
                        }
                    }
                    let input = ui.add(
                        egui::TextEdit::multiline(&mut draft.prompt)
                            .desired_width(f32::INFINITY)
                            .desired_rows(5)
                            .char_limit(4096)
                            .hint_text("What should the agent do?"),
                    );
                    if std::mem::take(&mut draft.focus) {
                        input.request_focus();
                    }
                    dialog::footer(ui, |ui| {
                        start = theme::primary_action(
                            ui,
                            !draft.prompt.trim().is_empty(),
                            "Start Codex Session",
                        )
                        .clicked();
                    });
                    close
                });
            if start {
                let mut prompt = draft.prompt.trim().to_owned();
                if let Some(path) = draft.path.filter(|_| draft.include_file) {
                    prompt.push_str("\n\nActive file: ");
                    let relative = path.strip_prefix(&self.project.root).unwrap_or(&path);
                    prompt.push_str(&relative.to_string_lossy());
                    if let Some((first, last)) = draft.lines {
                        prompt.push_str(&format!(" (lines {first}–{last})"));
                    }
                }
                let command = format!("codex -- {}", shell_quote(&prompt));
                let result =
                    self.agent_menu
                        .terminal
                        .new_tab(self.project.root.clone(), Some(command), ctx);
                if self
                    .record_error("Couldn’t open the Codex session", result)
                    .is_some()
                {
                    self.agent_menu.started = true;
                    if self.agent_menu.view == View::Source {
                        self.agent_menu.view = View::Session;
                    }
                    self.agent_menu.terminal.focus();
                }
            } else if !(response.inner || response.should_close()) {
                self.agent_menu.draft = Some(draft);
            } else {
                self.editor.focus();
            }
        }
        if self.agent_menu.view == View::Window {
            let id = egui::ViewportId::from_hash_of((&self.project.root, "agent-sessions"));
            let builder = egui::ViewportBuilder::default()
                .with_title(format!("{} — Agent Sessions", self.project.name))
                .with_inner_size([850.0, 620.0])
                .with_min_inner_size([500.0, 350.0]);
            let close = ctx.show_viewport_immediate(id, builder, |ctx, class| {
                if class == egui::ViewportClass::Embedded {
                    let mut visible = true;
                    egui::Window::new("Agent Sessions")
                        .open(&mut visible)
                        .show(ctx, |ui| {
                            self.agent_session_panel(ui);
                        });
                    return !visible;
                }
                let close = ctx.input(|input| input.viewport().close_requested());
                if !close {
                    egui::CentralPanel::default().show(ctx, |ui| self.agent_session_panel(ui));
                }
                close
            });
            if close {
                self.agent_menu.view = View::Source;
            }
        }
    }

    pub(super) fn agent_editor(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| self.agent_session_panel(ui));
    }

    fn agent_session_panel(&mut self, ui: &mut egui::Ui) {
        theme::tool_window_header(ui, |ui| {
            theme::tool_window_title(ui, "Agent Sessions");
            if ui.button("Ask Agent…").clicked() {
                self.run_agent_menu(Action::ChooseContext, ui.ctx());
            }
            if ui.button("Back to Source").clicked() {
                self.agent_menu.view = View::Source;
                self.editor.focus();
            }
        });
        if self.agent_menu.started {
            if self.agent_menu.terminal.ui(ui, &self.project.root) {
                self.agent_menu.started = false;
            }
        } else {
            ui.weak("Start a Codex session for this project.");
        }
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}
