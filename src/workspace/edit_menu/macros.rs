use super::super::search_tools::Keymap;
use crate::{
    editing::EditorCommand,
    theme::{self, dialog},
};
use eframe::egui;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Edit,
    Play,
    Actions,
}

pub(super) struct Macros {
    pub mode: Mode,
    selected: Option<String>,
    name: String,
    commands: Vec<EditorCommand>,
    error: Option<&'static str>,
}

pub(super) enum Response {
    Keep,
    Close,
    Record,
    Replay(Vec<EditorCommand>),
}

impl Macros {
    pub(super) fn new(mode: Mode) -> Self {
        Self {
            mode,
            selected: None,
            name: String::new(),
            commands: Vec::new(),
            error: None,
        }
    }

    pub(super) fn ui(
        &mut self,
        ctx: &egui::Context,
        keymap: &mut Keymap,
        has_file: bool,
    ) -> Response {
        let mut outcome = Response::Keep;
        let response = dialog::show(ctx, egui::Id::new("named keyboard macros"), 630.0, |ui| {
            let title = match self.mode {
                Mode::Edit => "Edit Macros",
                Mode::Play => "Play Saved Macro",
                Mode::Actions => "Macro Actions",
            };
            if dialog::header(ui, title) {
                outcome = Response::Close;
            }
            if self.mode == Mode::Actions {
                ui.horizontal(|ui| {
                    if ui.button("Start or Stop Recording").clicked() {
                        outcome = Response::Record;
                    }
                    if ui
                        .add_enabled(
                            has_file && !keymap.macro_busy() && !keymap.last_macro().is_empty(),
                            egui::Button::new("Replay Last"),
                        )
                        .clicked()
                    {
                        outcome = Response::Replay(keymap.last_macro().to_vec());
                    }
                    if ui.button("Edit Macros…").clicked() {
                        self.mode = Mode::Edit;
                    }
                });
            }
            if let Some(error) = self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if keymap.saved_macros().is_empty() {
                ui.label("There are no saved macros.");
            }
            egui::ScrollArea::vertical()
                .id_salt("saved macros")
                .max_height(130.0)
                .show(ui, |ui| {
                    for (name, commands) in keymap.saved_macros() {
                        if ui
                            .selectable_label(self.selected.as_deref() == Some(name), name)
                            .clicked()
                        {
                            self.selected = Some(name.clone());
                            self.name = name.clone();
                            self.commands.clone_from(commands);
                            self.error = None;
                        }
                    }
                });
            if self.mode != Mode::Edit {
                if let Some(name) = &self.selected
                    && let Some(commands) = keymap.saved_macros().get(name)
                    && theme::primary_action(ui, has_file && !keymap.macro_busy(), "Play Macro")
                        .clicked()
                {
                    outcome = Response::Replay(commands.clone());
                }
                return;
            }
            if ui
                .add_enabled(
                    !keymap.last_macro().is_empty() && !keymap.macro_busy(),
                    egui::Button::new("Use Last Recording"),
                )
                .clicked()
            {
                self.selected = None;
                self.name.clear();
                self.commands = keymap.last_macro().to_vec();
                self.error = None;
            }
            ui.add(
                theme::text_field(&mut self.name)
                    .hint_text("Macro name")
                    .char_limit(80)
                    .desired_width(f32::INFINITY),
            );
            let mut operation = None;
            let len = self.commands.len();
            egui::ScrollArea::vertical()
                .id_salt("macro commands")
                .max_height(200.0)
                .show(ui, |ui| {
                    for (index, command) in self.commands.iter().enumerate() {
                        ui.push_id(index, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(command_name(*command));
                                if ui
                                    .add_enabled(index > 0, egui::Button::new("Up").small())
                                    .clicked()
                                {
                                    operation = Some((index, Some(index - 1)));
                                }
                                if ui
                                    .add_enabled(index + 1 < len, egui::Button::new("Down").small())
                                    .clicked()
                                {
                                    operation = Some((index, Some(index + 1)));
                                }
                                if ui.small_button("Remove").clicked() {
                                    operation = Some((index, None));
                                }
                            });
                        });
                    }
                });
            if let Some((index, destination)) = operation {
                if let Some(destination) = destination {
                    self.commands.swap(index, destination);
                } else {
                    self.commands.remove(index);
                }
            }
            dialog::footer(ui, |ui| {
                if ui
                    .add_enabled(
                        self.selected.is_some() && !keymap.macro_busy(),
                        theme::action_button("Delete Macro"),
                    )
                    .clicked()
                    && let Some(selected) = self.selected.take()
                {
                    keymap.delete_macro(&selected, ctx);
                    self.name.clear();
                    self.commands.clear();
                }
                if theme::primary_action(
                    ui,
                    !self.name.trim().is_empty()
                        && !self.commands.is_empty()
                        && !keymap.macro_busy(),
                    "Save Macro",
                )
                .clicked()
                {
                    match keymap.update_macro(
                        self.selected.as_deref(),
                        &self.name,
                        &self.commands,
                        ctx,
                    ) {
                        Ok(()) => {
                            self.selected = Some(self.name.trim().to_owned());
                            self.error = None;
                        }
                        Err(error) => self.error = Some(error),
                    }
                }
            });
        });
        if response.should_close() && matches!(outcome, Response::Keep) {
            Response::Close
        } else {
            outcome
        }
    }
}

fn command_name(command: EditorCommand) -> String {
    EditorCommand::ITEMS
        .iter()
        .find_map(|&(name, _, candidate)| (candidate == command).then_some(name.to_owned()))
        .unwrap_or_else(|| match command {
            EditorCommand::SelectAll => "Select All".into(),
            EditorCommand::SelectNext => "Select Next Occurrence".into(),
            EditorCommand::SelectAllMatches => "Select All Occurrences".into(),
            _ => serde_json::to_value(command)
                .map(|name| name.as_str().unwrap_or("Editor command").to_owned())
                .unwrap_or_default(),
        })
}
