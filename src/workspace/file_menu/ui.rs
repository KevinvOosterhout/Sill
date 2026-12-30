use super::{Action, Kind, NewProjectSettings, ResultState, Stored, Workspace, jobs, settings};
use crate::{
    editor::FileEncoding,
    runner::RunConfig,
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) enum Pane {
    ProjectPath {
        action: Action,
        path: String,
        use_defaults: bool,
        focus: bool,
        #[cfg(target_os = "macos")]
        picker: Option<std::sync::mpsc::Receiver<Option<PathBuf>>>,
    },
    Encoding(FileEncoding),
    Type {
        action: Action,
        path: PathBuf,
        choice: Option<Kind>,
    },
    Settings {
        power_save: bool,
        essential: bool,
    },
    Defaults(Option<Draft>),
    Template {
        kind: &'static str,
        text: String,
        previous: Option<Option<String>>,
    },
    Export {
        print: bool,
        output: String,
        paths: Vec<(PathBuf, bool)>,
        selection: bool,
    },
}

pub(super) struct Draft {
    stored: Stored<NewProjectSettings>,
    json: String,
}

impl Pane {
    pub(super) fn project_path(action: Action, root: &Path) -> Self {
        let path = if action == Action::NewProject {
            root.with_file_name("new-project").display().to_string()
        } else {
            String::new()
        };
        Self::ProjectPath {
            action,
            path,
            use_defaults: action == Action::NewProject,
            focus: true,
            #[cfg(target_os = "macos")]
            picker: None,
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::ProjectPath {
                action: Action::NewProject,
                ..
            } => "New Project",
            Self::ProjectPath {
                action: Action::ExistingProject,
                ..
            } => "New Project from Existing Files",
            Self::ProjectPath { .. } => "Attach Project",
            Self::Encoding(_) => "File Encoding",
            Self::Type {
                action: Action::TemplateData,
                ..
            } => "Template Data Language",
            Self::Type { .. } => "Associate with File Type",
            Self::Settings { .. } => "Project Settings",
            Self::Defaults(_) => "Settings for New Projects",
            Self::Template { .. } => "Save File as Template",
            Self::Export { print: true, .. } => "Print Source",
            Self::Export { .. } => "Export HTML",
        }
    }

    pub(super) fn set_defaults(&mut self, stored: Stored<NewProjectSettings>) {
        if let Self::Defaults(draft) = self {
            let json = serde_json::to_string_pretty(&stored.value.run_templates)
                .unwrap_or_else(|_| "[]".into());
            *draft = Some(Draft { stored, json });
        }
    }
}

enum Submit {
    Apply,
    Reload,
    LoadTemplate(&'static str),
}

impl Workspace {
    pub(super) fn render_file_menu(&mut self, ctx: &egui::Context) {
        let Some(mut pane) = self.file_menu.pane.take() else {
            return;
        };
        let busy = self.file_menu.pending.is_some();
        let title = pane.title();
        let mut submit = None;
        let mut cancel = false;
        let response = dialog::show(ctx, egui::Id::new(("file-menu", title)), 600.0, |ui| {
            cancel = dialog::header(ui, title);
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.add_enabled_ui(!busy, |ui| {
                submit = self.render_file_form(ui, &mut pane);
            });
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Working…");
                });
            }
        });
        if !busy && (cancel || response.should_close()) {
            self.editor.focus();
            return;
        }
        let result = if let Some(submit) = submit {
            self.error = None;
            self.apply_file_form(ctx, &mut pane, submit)
        } else {
            Ok(false)
        };
        match result {
            Ok(true) => (),
            Ok(false) => self.file_menu.pane = Some(pane),
            Err(error) => {
                self.error = Some(format!("File action failed. {error}"));
                self.file_menu.pane = Some(pane);
            }
        }
    }

    pub(in crate::workspace) fn project_preferences_ui(
        &mut self,
        ui: &mut egui::Ui,
        defaults: bool,
    ) {
        let ctx = ui.ctx().clone();
        let awaiting_worker =
            defaults && self.file_menu.defaults_prefs.is_none() && self.file_menu.pending.is_some();
        let mut pane = if awaiting_worker {
            Pane::Defaults(None)
        } else if defaults {
            self.file_menu.defaults_prefs.take().unwrap_or_else(|| {
                if let Err(error) = self.load_file_defaults(&ctx) {
                    self.error = Some(error.to_string());
                }
                Pane::Defaults(None)
            })
        } else {
            self.file_menu.project_prefs.take().unwrap_or_else(|| {
                let settings = self.file_menu.project_settings();
                Pane::Settings {
                    power_save: settings.power_save,
                    essential: settings.essential_highlighting,
                }
            })
        };
        let busy = self.file_menu.pending.is_some();
        if busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Working…");
            });
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let submit = ui
            .add_enabled_ui(!busy, |ui| {
                let retry = self.error.is_some()
                    && matches!(pane, Pane::Defaults(Some(_)) | Pane::Settings { .. })
                    && ui.button("Reload from Disk").clicked();
                if retry {
                    Some(Submit::Reload)
                } else {
                    self.render_file_form(ui, &mut pane)
                }
            })
            .inner;
        if let Some(submit) = submit {
            self.error = self
                .apply_file_form(&ctx, &mut pane, submit)
                .err()
                .map(|error| format!("Couldn’t update preferences. {error}"));
        }
        if defaults {
            if !awaiting_worker {
                self.file_menu.defaults_prefs = Some(pane);
            }
        } else if self.file_menu.settings.is_some() {
            self.file_menu.project_prefs = Some(pane);
        }
    }

    fn render_file_form(&self, ui: &mut egui::Ui, pane: &mut Pane) -> Option<Submit> {
        use Pane::*;
        match pane {
            ProjectPath {
                action,
                path,
                use_defaults,
                focus,
                #[cfg(target_os = "macos")]
                picker,
            } => {
                let attach = *action == Action::AttachProject;
                let existing = *action != Action::NewProject;
                ui.label(if attach {
                    "Browse and edit files in another folder from this workspace’s Project pane."
                } else if existing {
                    "Open a folder in its own project and detect its run configurations."
                } else {
                    "Choose a new folder for the project."
                });
                #[cfg(target_os = "macos")]
                if let Some(receiver) = picker {
                    use std::sync::mpsc::TryRecvError;
                    match receiver.try_recv() {
                        Ok(result) => {
                            if let Some(result) = result {
                                *path = if existing {
                                    result.display().to_string()
                                } else {
                                    result.join("new-project").display().to_string()
                                };
                            }
                            *picker = None;
                        }
                        Err(TryRecvError::Disconnected) => *picker = None,
                        Err(TryRecvError::Empty) => (),
                    }
                }
                field(ui, path, "Folder path", std::mem::take(focus));
                #[cfg(target_os = "macos")]
                if ui
                    .add_enabled(picker.is_none(), egui::Button::new("Browse…"))
                    .clicked()
                {
                    *picker = crate::app::pick_path(ui.ctx(), true);
                }
                if !attach {
                    ui.checkbox(
                        use_defaults,
                        "Apply settings and task templates for new projects",
                    );
                }
                let enabled =
                    !path.trim().is_empty() && (!attach || self.file_menu.settings.is_some());
                primary(
                    ui,
                    if attach {
                        "Attach"
                    } else if existing {
                        "Open Project"
                    } else {
                        "Create Project"
                    },
                    enabled,
                )
            }
            Encoding(encoding) => {
                ui.label("Convert this document on its next save.");
                for choice in FileEncoding::ALL {
                    ui.radio_value(encoding, choice, choice.label());
                }
                ui.weak("UTF-16 includes a byte order mark so the file can be reopened correctly.");
                primary(ui, "Apply Encoding", true)
            }
            Type {
                action,
                path,
                choice,
            } => {
                ui.label(path.display().to_string());
                if *action == Action::TemplateData {
                    ui.label(
                        "Highlight the template’s embedded data using the selected file type.",
                    );
                } else {
                    ui.label("Set the highlighting and language services for this project file.");
                }
                egui::ComboBox::from_id_salt("file-type")
                    .selected_text(choice.map_or("Automatic", Kind::label))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(choice, None, "Automatic");
                        for kind in Kind::ALL {
                            ui.selectable_value(choice, Some(kind), kind.label());
                        }
                    });
                primary(ui, "Apply", self.file_menu.settings.is_some())
            }
            Settings {
                power_save,
                essential,
            } => {
                ui.checkbox(power_save, "Power Save Mode");
                ui.checkbox(essential, "Essential Highlighting");
                ui.weak("Power Save suspends language-server work. Essential Highlighting keeps syntax colors and errors.");
                if self.file_menu.settings.is_none() {
                    return ui
                        .button("Reload Project Settings")
                        .clicked()
                        .then_some(Submit::Reload);
                }
                primary(
                    ui,
                    "Apply",
                    self.file_menu.settings.as_ref().is_some_and(|settings| {
                        settings.value.power_save != *power_save
                            || settings.value.essential_highlighting != *essential
                    }),
                )
            }
            Defaults(draft) => {
                let Some(draft) = draft else {
                    return ui
                        .button("Reload Defaults")
                        .clicked()
                        .then_some(Submit::Reload);
                };
                ui.checkbox(
                    &mut draft.stored.value.power_save,
                    "Enable Power Save Mode in new projects",
                );
                ui.checkbox(
                    &mut draft.stored.value.essential_highlighting,
                    "Use Essential Highlighting in new projects",
                );
                ui.separator();
                ui.label(egui::RichText::new("Run Configuration Templates").strong());
                ui.weak("Use relative working directories for tasks created in new projects.");
                if ui.button("Use Current Project’s Tasks").clicked()
                    && let Ok(json) = serde_json::to_string_pretty(&self.project.configs)
                {
                    draft.json = json;
                }
                egui::ScrollArea::vertical()
                    .max_height(dialog::remaining_height(ui, 110.0).clamp(72.0, 214.0))
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut draft.json)
                                .code_editor()
                                .desired_rows(7)
                                .desired_width(f32::INFINITY)
                                .char_limit(96 * 1024),
                        );
                    });
                primary(ui, "Save Defaults", true)
            }
            Template {
                kind,
                text,
                previous,
            } => {
                let mut selected = *kind;
                egui::ComboBox::from_id_salt("save-template-type")
                    .selected_text(
                        super::super::project_tools::files::file_template_choices()
                            .find(|(suffix, _)| suffix == kind)
                            .map_or("Plain text", |(_, name)| name),
                    )
                    .show_ui(ui, |ui| {
                        for (suffix, name) in
                            super::super::project_tools::files::file_template_choices()
                        {
                            ui.selectable_value(&mut selected, suffix, name);
                        }
                    });
                if selected != *kind {
                    *kind = selected;
                    *previous = None;
                    return Some(Submit::LoadTemplate(selected));
                }
                if previous.is_none() && ui.button("Reload Template").clicked() {
                    return Some(Submit::LoadTemplate(kind));
                }
                if previous.as_ref().is_some_and(Option::is_some) {
                    ui.label("Saving replaces the existing template for this file type.");
                }
                egui::ScrollArea::vertical()
                    .max_height(235.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(text)
                                .code_editor()
                                .desired_rows(8)
                                .desired_width(f32::INFINITY)
                                .char_limit(64 * 1024),
                        );
                    });
                primary(ui, "Save Template", previous.is_some())
            }
            Export {
                print,
                output,
                paths,
                selection,
            } => {
                if self.editor.has_primary_selection() {
                    ui.checkbox(selection, "Selected text only");
                }
                if !*selection {
                    egui::ScrollArea::vertical()
                        .max_height(155.0)
                        .show(ui, |ui| {
                            for (path, checked) in paths.iter_mut() {
                                let name = path
                                    .strip_prefix(&self.project.root)
                                    .unwrap_or(path)
                                    .display()
                                    .to_string();
                                ui.checkbox(checked, name);
                            }
                        });
                }
                if !*print {
                    field(ui, output, "Output HTML file", false);
                }
                let source = *selection || paths.iter().any(|(_, checked)| *checked);
                primary(
                    ui,
                    if *print {
                        "Open Print Preview"
                    } else {
                        "Export"
                    },
                    source && (*print || !output.trim().is_empty()),
                )
            }
        }
    }

    fn apply_file_form(
        &mut self,
        ctx: &egui::Context,
        pane: &mut Pane,
        submit: Submit,
    ) -> io::Result<bool> {
        match submit {
            Submit::LoadTemplate(suffix) => {
                self.load_file_template(ctx, suffix)?;
                return Ok(false);
            }
            Submit::Reload => {
                if matches!(pane, Pane::Defaults(_)) {
                    self.load_file_defaults(ctx)?;
                } else {
                    self.load_file_project(ctx)?;
                }
                return Ok(false);
            }
            Submit::Apply => (),
        }
        match pane {
            Pane::ProjectPath {
                action,
                path,
                use_defaults,
                ..
            } => {
                let path = resolve_path(&self.project.root, path);
                if *action == Action::AttachProject {
                    self.save_file_settings(ctx, self.file_menu.project_settings(), Some(path))?;
                } else {
                    let existing = *action == Action::ExistingProject;
                    let use_defaults = *use_defaults;
                    self.file_menu
                        .start(ctx, !existing || use_defaults, move || {
                            jobs::create_project(&path, existing, use_defaults)
                        })?;
                }
            }
            Pane::Encoding(encoding) => {
                self.editor.change_file_encoding(*encoding)?;
                self.editor.focus();
                return Ok(true);
            }
            Pane::Type {
                action,
                path,
                choice,
            } => {
                let mut value = self.file_menu.project_settings();
                let table = if *action == Action::TemplateData {
                    &mut value.template_data
                } else {
                    &mut value.file_types
                };
                if let Some(kind) = choice {
                    table.insert(path.clone(), *kind);
                } else {
                    table.remove(path);
                }
                self.save_file_settings(ctx, value, None)?;
            }
            Pane::Settings {
                power_save,
                essential,
            } => {
                let mut value = self.file_menu.project_settings();
                value.power_save = *power_save;
                value.essential_highlighting = *essential;
                self.save_file_settings(ctx, value, None)?;
            }
            Pane::Defaults(Some(draft)) => {
                let mut value = draft.stored.value.clone();
                value.run_templates = validate_templates(&draft.json)?;
                let previous = draft.stored.previous.clone();
                self.file_menu.start(ctx, true, move || {
                    Stored { previous, value }
                        .save(&settings::user_path()?)
                        .map(ResultState::SavedDefaults)
                })?;
            }
            Pane::Defaults(None) => return Ok(false),
            Pane::Template {
                kind,
                text,
                previous,
            } => {
                let Some(previous) = previous.clone() else {
                    return Ok(false);
                };
                let text = text.clone();
                let root = self.project.root.clone();
                let kind = *kind;
                self.file_menu.start(ctx, true, move || {
                    super::super::project_tools::files::write_file_template(
                        &root,
                        kind,
                        &text,
                        previous.as_deref(),
                    )?;
                    Ok(ResultState::Message("Saved the file template".into()))
                })?;
            }
            Pane::Export {
                print,
                output,
                paths,
                selection,
            } => {
                let sources = if *selection {
                    let (doc, selection) = self
                        .editor
                        .active_document()
                        .zip(self.editor.primary_selection_range())
                        .ok_or_else(|| io::Error::other("Select source text first."))?;
                    let text = doc
                        .text
                        .get(selection)
                        .ok_or_else(|| io::Error::other("The selection changed."))?;
                    vec![(doc.path.clone(), text.to_owned())]
                } else {
                    let mut size = 0usize;
                    let mut sources = Vec::new();
                    for doc in self.editor.documents() {
                        if paths
                            .iter()
                            .any(|(path, checked)| *checked && path == &doc.path)
                        {
                            size += doc.text.len();
                            if size > 8 * 1024 * 1024 {
                                return Err(io::Error::other(
                                    "Select up to 8 MiB of source to export.",
                                ));
                            }
                            sources.push((doc.path.clone(), doc.text.clone()));
                        }
                    }
                    sources
                };
                let output = (!*print).then(|| resolve_path(&self.project.root, output));
                self.file_menu
                    .start(ctx, true, move || jobs::export(sources, output))?;
            }
        }
        Ok(false)
    }
}

fn primary(ui: &mut egui::Ui, label: &str, enabled: bool) -> Option<Submit> {
    let mut action = None;
    dialog::footer(ui, |ui| {
        if theme::primary_action(ui, enabled, label).clicked() {
            action = Some(Submit::Apply);
        }
    });
    action
}

fn field(ui: &mut egui::Ui, value: &mut String, hint: &str, focus: bool) {
    let input = ui.add(
        theme::text_field(value)
            .desired_width(f32::INFINITY)
            .hint_text(hint),
    );
    if focus {
        input.request_focus();
    }
}

fn resolve_path(root: &Path, path: &str) -> PathBuf {
    let path = crate::app::expand_path(path.trim());
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

fn validate_templates(json: &str) -> io::Result<Vec<RunConfig>> {
    let mut names = std::collections::BTreeSet::new();
    let configs: Vec<RunConfig> = serde_json::from_str(json)?;
    if configs.len() > 64
        || configs.iter().any(|config| {
            config.name.trim().is_empty()
                || !names.insert(&config.name)
                || config.program.trim().is_empty()
                || config.cwd.is_absolute()
                || config.cwd.components().any(|component| {
                    matches!(
                        component,
                        std::path::Component::ParentDir | std::path::Component::Prefix(_)
                    )
                })
        })
    {
        return Err(io::Error::other(
            "Use at most 64 named tasks with unique names, a program, and a working directory inside the project.",
        ));
    }
    Ok(configs)
}
