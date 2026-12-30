use super::formatting::{Preferences, Style};
use crate::theme::{self, dialog};
use crate::workspace::file_menu::settings::{Stored, read};
use eframe::egui;
use std::{
    io,
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

const SETTINGS: &str = ".sill/web-tools.json";

pub(super) struct Settings {
    applied: Preferences,
    draft: Preferences,
    snapshot: Option<Vec<u8>>,
    pending: Option<Receiver<io::Result<Stored<Preferences>>>>,
    status: Option<String>,
    can_apply: bool,
}

impl Settings {
    pub(super) fn new(root: &Path) -> Self {
        let mut settings = Self {
            applied: Preferences::default(),
            draft: Preferences::default(),
            snapshot: None,
            pending: None,
            status: None,
            can_apply: false,
        };
        settings.reload(root);
        settings
    }

    pub(super) fn applied(&self) -> &Preferences {
        &self.applied
    }

    pub(super) fn discard_draft(&mut self) {
        self.draft = self.applied.clone();
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, root: &Path) {
        ui.weak(
            root.file_name()
                .unwrap_or(root.as_os_str())
                .to_string_lossy(),
        );
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            egui::Grid::new("formatting-tools")
                .num_columns(3)
                .spacing([14.0, 7.0])
                .show(ui, |ui| {
                    ui.strong("Tool");
                    let reformat_label = ui.strong("Reformat Code");
                    let save_label = ui.strong("On Save");
                    ui.end_row();

                    for style in Style::ALL {
                        let tool_label = ui.label(style.name()).on_hover_text(style.file_types());
                        let mut reformat = self.draft.reformat.contains(&style);
                        if ui
                            .checkbox(&mut reformat, "")
                            .labelled_by(tool_label.id)
                            .labelled_by(reformat_label.id)
                            .on_hover_text(format!("Use {} for Reformat Code", style.name()))
                            .changed()
                        {
                            self.draft.reformat.retain(|candidate| *candidate != style);
                            if reformat {
                                self.draft.reformat.push(style);
                            }
                        }
                        ui.checkbox(self.draft.on_save(style), "")
                            .labelled_by(tool_label.id)
                            .labelled_by(save_label.id)
                            .on_hover_text(format!("Run {} on save", style.name()));
                        ui.end_row();
                    }
                });
            ui.separator();
            ui.checkbox(
                &mut self.draft.ty_on_save,
                "Type-check saved Python files with ty",
            );
            ui.weak("ESLint and Oxlint fixes run before formatting.");
        });
        if let Some(status) = &self.status {
            ui.label(status);
        }
        dialog::footer(ui, |ui| {
            let idle = self.pending.is_none();
            if theme::primary_action(
                ui,
                idle && self.can_apply && self.draft != self.applied,
                "Apply",
            )
            .clicked()
            {
                let draft = Stored {
                    value: self.draft.clone(),
                    previous: self.snapshot.clone(),
                };
                self.start(root, "Saving formatting settings…", move |root| {
                    draft.save(&root.join(SETTINGS))
                });
            }
            if ui
                .add_enabled(idle, theme::action_button("Reload"))
                .clicked()
            {
                self.reload(root);
            }
        });
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.pending else {
            return;
        };
        let result = match pending.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                Err(io::Error::other("The settings worker stopped."))
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(45));
                return;
            }
        };
        self.pending = None;
        match result {
            Ok(loaded) => {
                self.applied = loaded.value;
                self.draft = self.applied.clone();
                self.snapshot = loaded.previous;
                self.can_apply = true;
                self.status = None;
            }
            Err(error) => {
                self.status = Some(error.to_string());
            }
        }
    }

    fn reload(&mut self, root: &Path) {
        self.start(root, "Loading formatting settings…", |root| {
            read(&root.join(SETTINGS))
                .map_err(|error| io::Error::other(format!("Fix {SETTINGS} and reload. {error}")))
        });
    }

    fn start(
        &mut self,
        root: &Path,
        status: &str,
        work: impl FnOnce(&Path) -> io::Result<Stored<Preferences>> + Send + 'static,
    ) {
        let root = root.to_path_buf();
        let (send, receive) = mpsc::channel();
        match thread::Builder::new()
            .name("formatting-settings".into())
            .spawn(move || {
                let _ = send.send(work(&root));
            }) {
            Ok(_) => {
                self.pending = Some(receive);
                self.status = Some(status.into());
            }
            Err(error) => self.status = Some(format!("Couldn’t open formatting settings. {error}")),
        }
    }
}
