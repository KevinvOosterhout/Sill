use super::Workspace;
use eframe::egui;

mod jobs;
pub(super) mod settings;
mod ui;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    NewProject,
    ExistingProject,
    AttachProject,
    CloseAll,
    CloseOthers,
    ScratchBuffer,
    Settings,
    NewProjectSettings,
    RunTemplates,
    SaveTemplate,
    Encoding,
    RemoveBom,
    AddBom,
    FileType,
    TemplateData,
    ReadOnly,
    CrLf,
    Lf,
    Cr,
    SelectionHistory,
    ExportHtml,
    Print,
    PowerSave,
    EssentialHighlighting,
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
        ("New Project…", Self::NewProject),
        ("New Project from Existing Files…", Self::ExistingProject),
        ("Attach Project Folder…", Self::AttachProject),
        ("Close All Projects", Self::CloseAll),
        ("Close Other Projects", Self::CloseOthers),
        ("New Scratch Buffer", Self::ScratchBuffer),
        ("Project Settings…", Self::Settings),
        ("Settings for New Projects…", Self::NewProjectSettings),
        ("Run Configuration Templates…", Self::RunTemplates),
        ("Save File as Template…", Self::SaveTemplate),
        ("Change File Encoding…", Self::Encoding),
        ("Remove Byte Order Mark", Self::RemoveBom),
        ("Add Byte Order Mark", Self::AddBom),
        ("Associate File Type…", Self::FileType),
        ("Change Template Data Language…", Self::TemplateData),
        ("Toggle File Read-Only Attribute", Self::ReadOnly),
        ("Convert Line Separators to CRLF", Self::CrLf),
        ("Convert Line Separators to LF", Self::Lf),
        ("Convert Line Separators to CR", Self::Cr),
        ("Show Local History for Selection…", Self::SelectionHistory),
        ("Export Files or Selection to HTML…", Self::ExportHtml),
        ("Print Source…", Self::Print),
        ("Toggle Power Save Mode", Self::PowerSave),
        ("Toggle Essential Highlighting", Self::EssentialHighlighting),
    ];
}

use crate::{
    app::{self, ProjectRequest},
    editor::{FileEncoding, LineEnding},
    file_browser::{FileBrowser, FileBrowserAction},
    project::Project,
};
use settings::{Kind, NewProjectSettings, ProjectSettings, Stored};
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct State {
    pane: Option<ui::Pane>,
    project_prefs: Option<ui::Pane>,
    defaults_prefs: Option<ui::Pane>,
    pending: Option<Pending>,
    settings: Option<Stored<ProjectSettings>>,
    load_attempted: bool,
    open_projects: usize,
    notice: Option<(String, Instant)>,
    attached: Vec<Attachment>,
    printouts: Vec<tempfile::TempPath>,
}

struct Attachment {
    project: Project,
    tree: FileBrowser,
}

struct Pending {
    result: Receiver<io::Result<ResultState>>,
    writing: bool,
}

enum ResultState {
    Loaded(Stored<ProjectSettings>, Vec<Project>),
    Settings(Stored<ProjectSettings>, Option<Box<Project>>),
    Project(PathBuf, Option<String>),
    Scratch(PathBuf),
    Defaults(Stored<NewProjectSettings>),
    SavedDefaults(Stored<NewProjectSettings>),
    Template(Option<String>),
    Message(String),
    Printed(tempfile::TempPath),
}

impl State {
    fn start(
        &mut self,
        ctx: &egui::Context,
        writing: bool,
        work: impl FnOnce() -> io::Result<ResultState> + Send + 'static,
    ) -> io::Result<()> {
        if self.pending.is_some() {
            return Err(io::Error::other(
                "A File menu operation is already in progress.",
            ));
        }
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::Builder::new()
            .name("sill-file-menu".into())
            .spawn(move || {
                if sender.send(work()).is_ok() {
                    ctx.request_repaint_of(viewport);
                }
            })?;
        self.pending = Some(Pending {
            result: receiver,
            writing,
        });
        Ok(())
    }

    fn result(&mut self) -> Option<io::Result<ResultState>> {
        let pending = self.pending.as_ref()?;
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("The file operation stopped.")),
            Err(TryRecvError::Empty) => return None,
        };
        self.pending = None;
        Some(result)
    }

    fn project_settings(&self) -> ProjectSettings {
        self.settings
            .as_ref()
            .map(|settings| settings.value.clone())
            .unwrap_or_default()
    }

    fn notice(&mut self, message: impl Into<String>) {
        self.notice = Some((message.into(), Instant::now() + Duration::from_secs(5)));
    }
}

impl Workspace {
    pub(super) fn file_menu_enabled(&self, action: Action) -> bool {
        if self.file_menu_open() || self.file_menu.pending.is_some() {
            return false;
        }
        let active = self.editor.active_document();
        let project_file = active.is_some_and(|doc| {
            doc.path
                .strip_prefix(&self.project.root)
                .is_ok_and(settings::relative)
        });
        match action {
            Action::Encoding
            | Action::CrLf
            | Action::Lf
            | Action::Cr
            | Action::SaveTemplate
            | Action::ExportHtml
            | Action::Print => active.is_some(),
            Action::AddBom => self.editor.file_encoding() == Some(FileEncoding::Utf8),
            Action::RemoveBom => self.editor.file_encoding() == Some(FileEncoding::Utf8Bom),
            Action::FileType | Action::TemplateData => {
                project_file && self.file_menu.settings.is_some()
            }
            Action::ReadOnly => active.is_some_and(|doc| !self.editor.resource_is_dirty(&doc.path)),
            Action::SelectionHistory => project_file && self.editor.has_primary_selection(),
            Action::CloseAll => !self.project_operation_pending(),
            Action::CloseOthers => {
                self.file_menu.open_projects > 1 && !self.project_operation_pending()
            }
            Action::PowerSave | Action::EssentialHighlighting => self.file_menu.settings.is_some(),
            _ => true,
        }
    }

    pub(super) fn run_file_menu(&mut self, action: Action, ctx: &egui::Context) {
        use Action::*;
        let changed = match action {
            NewProject | ExistingProject | AttachProject => {
                self.file_menu.pane = Some(ui::Pane::project_path(action, &self.project.root));
                Ok(())
            }
            CloseAll | CloseOthers => {
                app::request_project(
                    ctx,
                    ProjectRequest::Close {
                        source: ctx.viewport_id(),
                        include_source: action == CloseAll,
                    },
                );
                Ok(())
            }
            ScratchBuffer => {
                let root = self.project.root.clone();
                self.file_menu.start(ctx, true, move || {
                    super::project_tools::files::create_scratch_buffer(&root)
                        .map(ResultState::Scratch)
                })
            }
            Settings => {
                self.open_preferences(super::preferences::Page::Project, ctx);
                Ok(())
            }
            NewProjectSettings | RunTemplates => {
                self.open_preferences(super::preferences::Page::NewProjects, ctx);
                Ok(())
            }
            SaveTemplate => {
                if let Some(doc) = self.editor.active_document() {
                    let mut kinds = super::project_tools::files::file_template_choices();
                    let kind = kinds
                        .find(|(suffix, _)| {
                            doc.path.extension().is_some_and(|value| value == *suffix)
                        })
                        .map(|(suffix, _)| suffix)
                        .unwrap_or("txt");
                    self.file_menu.pane = Some(ui::Pane::Template {
                        kind,
                        text: doc.text.clone(),
                        previous: None,
                    });
                    self.load_file_template(ctx, kind)
                } else {
                    Ok(())
                }
            }
            Encoding => {
                if let Some(encoding) = self.editor.file_encoding() {
                    self.file_menu.pane = Some(ui::Pane::Encoding(encoding));
                }
                Ok(())
            }
            AddBom => self.editor.change_file_encoding(FileEncoding::Utf8Bom),
            RemoveBom => self.editor.change_file_encoding(FileEncoding::Utf8),
            FileType | TemplateData => {
                if let Some(path) = self
                    .editor
                    .active_path()
                    .and_then(|path| path.strip_prefix(&self.project.root).ok())
                    .filter(|path| settings::relative(path))
                {
                    let choice = self.file_menu.settings.as_ref().and_then(|settings| {
                        if action == FileType {
                            settings.value.file_types.get(path).copied()
                        } else {
                            settings.value.template_data.get(path).copied()
                        }
                    });
                    self.file_menu.pane = Some(ui::Pane::Type {
                        action,
                        path: path.into(),
                        choice,
                    });
                }
                Ok(())
            }
            ReadOnly => {
                if let Some(path) = self.editor.active_path().map(Path::to_path_buf) {
                    self.file_menu
                        .start(ctx, true, move || jobs::toggle_read_only(&path))
                } else {
                    Ok(())
                }
            }
            CrLf => self.editor.change_line_ending(LineEnding::CrLf),
            Lf => self.editor.change_line_ending(LineEnding::Lf),
            Cr => self.editor.change_line_ending(LineEnding::Cr),
            SelectionHistory => {
                if let Some((path, (first, last))) =
                    self.editor.active_path().zip(self.editor.selection_lines())
                {
                    self.history.open_selection(path, first, last);
                }
                Ok(())
            }
            ExportHtml | Print => {
                if let Some(path) = self.editor.active_path() {
                    let mut paths: Vec<_> = self
                        .editor
                        .documents()
                        .iter()
                        .map(|doc| (doc.path.clone(), doc.path == path))
                        .collect();
                    paths.sort_unstable_by(|a, b| a.0.cmp(&b.0));
                    self.file_menu.pane = Some(ui::Pane::Export {
                        print: action == Print,
                        output: path.with_extension("html").display().to_string(),
                        paths,
                        selection: self.editor.has_primary_selection(),
                    });
                }
                Ok(())
            }
            PowerSave | EssentialHighlighting => {
                let mut value = self.file_menu.project_settings();
                if action == PowerSave {
                    value.power_save ^= true;
                } else {
                    value.essential_highlighting ^= true;
                }
                self.save_file_settings(ctx, value, None)
            }
        };
        if let Err(error) = changed {
            self.error = Some(format!("File action failed. {error}"));
        }
        ctx.request_repaint();
    }

    pub(super) fn clear_file_preference_drafts(&mut self) {
        self.file_menu.project_prefs = None;
        self.file_menu.defaults_prefs = None;
    }

    pub(super) fn file_menu_open(&self) -> bool {
        self.file_menu.pane.is_some()
    }

    pub(super) fn file_menu_working(&self) -> bool {
        self.file_menu
            .pending
            .as_ref()
            .is_some_and(|pending| pending.writing)
    }

    pub(super) fn file_menu_ui(&mut self, ctx: &egui::Context) {
        self.file_menu.open_projects = app::open_project_count(ctx);
        if !self.file_menu.load_attempted && self.file_menu.pending.is_none() {
            self.file_menu.load_attempted = true;
            if let Err(error) = self.load_file_project(ctx) {
                self.error = Some(format!("Couldn’t load file settings. {error}"));
            }
        }
        if let Some(result) = self.file_menu.result() {
            self.finish_file_menu(ctx, result);
        }
        self.render_file_menu(ctx);
        if let Some((text, until)) = &self.file_menu.notice {
            let time = until.saturating_duration_since(Instant::now());
            if !time.is_zero() {
                let area = egui::Area::new(egui::Id::new("file-menu-notice"))
                    .order(egui::Order::Foreground)
                    .interactable(false)
                    .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-20.0, -38.0));
                area.show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(ui.visuals().window_fill)
                        .stroke(egui::Stroke::new(1.0_f32, ui.visuals().window_stroke.color))
                        .inner_margin(10)
                        .corner_radius(6)
                        .show(ui, |ui| {
                            ui.set_max_width(360.0);
                            ui.label(text);
                        });
                });
                ctx.request_repaint_after(time);
            }
        }
    }

    fn load_file_project(&mut self, ctx: &egui::Context) -> io::Result<()> {
        let root = self.project.root.clone();
        self.file_menu
            .start(ctx, false, move || jobs::load_project(&root))
    }

    fn load_file_defaults(&mut self, ctx: &egui::Context) -> io::Result<()> {
        self.file_menu.start(ctx, false, || {
            settings::read::<NewProjectSettings>(&settings::user_path()?).map(ResultState::Defaults)
        })
    }

    fn load_file_template(&mut self, ctx: &egui::Context, suffix: &'static str) -> io::Result<()> {
        let root = self.project.root.clone();
        self.file_menu.start(ctx, false, move || {
            super::project_tools::files::load_file_template(&root, suffix)
                .map(ResultState::Template)
        })
    }

    fn save_file_settings(
        &mut self,
        ctx: &egui::Context,
        value: ProjectSettings,
        attachment: Option<PathBuf>,
    ) -> io::Result<()> {
        let root = self.project.root.clone();
        let previous = self
            .file_menu
            .settings
            .as_ref()
            .ok_or_else(|| io::Error::other("Reload the project’s file settings before saving."))?
            .previous
            .clone();
        self.file_menu.start(ctx, true, move || {
            let mut value = value;
            let addition = if let Some(path) = attachment {
                let project = Project::open(&path)?;
                if project.root == root || value.attached_folders.contains(&project.root) {
                    return Err(io::Error::other("This folder is already in the project."));
                }
                if value.attached_folders.len() >= 16 {
                    return Err(io::Error::other("Detach a folder before adding another."));
                }
                value.attached_folders.push(project.root.clone());
                Some(Box::new(project))
            } else {
                None
            };
            let saved = jobs::save_project(&root, previous, value)?;
            Ok(ResultState::Settings(saved, addition))
        })
    }

    fn apply_file_settings(&mut self) {
        let Some(settings) = &self.file_menu.settings else {
            return;
        };
        self.intelligence.set_power_save(settings.value.power_save);
        self.intelligence
            .set_essential_highlighting(settings.value.essential_highlighting);
        self.intelligence.set_file_languages(
            settings
                .value
                .file_types
                .iter()
                .map(|(path, kind)| (self.project.root.join(path), kind.language()))
                .collect(),
        );
        self.editor.set_file_syntax(
            settings
                .value
                .file_types
                .iter()
                .chain(&settings.value.template_data)
                .map(|(path, kind)| (self.project.root.join(path), kind.syntax()))
                .collect(),
        );
    }

    fn finish_file_menu(&mut self, ctx: &egui::Context, result: io::Result<ResultState>) {
        match result {
            Ok(ResultState::Loaded(stored, attachments)) => {
                self.file_menu.settings = Some(stored);
                self.file_menu.project_prefs = None;
                self.file_menu.attached = attachments.into_iter().map(Attachment::new).collect();
                self.apply_file_settings();
            }
            Ok(ResultState::Settings(stored, addition)) => {
                self.file_menu.attached.retain(|project| {
                    stored
                        .value
                        .attached_folders
                        .contains(&project.project.root)
                });
                if let Some(project) = addition {
                    self.file_menu.attached.push(Attachment::new(*project));
                    self.show_project = true;
                    self.language_tools.hide_cargo();
                }
                self.file_menu.settings = Some(stored);
                self.apply_file_settings();
                self.file_menu.pane = None;
                if self.file_menu.project_prefs.take().is_none() {
                    self.editor.focus();
                } else {
                    self.file_menu.notice("Saved project settings");
                }
            }
            Ok(ResultState::Project(path, warning)) => {
                app::request_project(ctx, ProjectRequest::Open(path));
                self.file_menu.pane = None;
                if let Some(warning) = warning {
                    self.file_menu.notice(warning);
                }
            }
            Ok(ResultState::Scratch(path)) => {
                let result = self.editor.open(&path);
                self.record_error("Couldn’t open scratch buffer", result);
            }
            Ok(ResultState::SavedDefaults(stored)) => {
                if let Some(pane) = &mut self.file_menu.defaults_prefs {
                    pane.set_defaults(stored);
                }
                self.file_menu.notice("Saved defaults for new projects");
            }
            Ok(ResultState::Defaults(stored)) => {
                if let Some(pane) = &mut self.file_menu.defaults_prefs {
                    pane.set_defaults(stored);
                }
            }
            Ok(ResultState::Template(text)) => {
                if let Some(ui::Pane::Template { previous, .. }) = &mut self.file_menu.pane {
                    *previous = Some(text);
                }
            }
            Ok(ResultState::Message(text)) => {
                self.file_menu.notice(text);
                self.file_menu.pane = None;
                self.editor.focus();
            }
            Ok(ResultState::Printed(path)) => {
                self.file_menu.printouts.push(path);
                if self.file_menu.printouts.len() > 20 {
                    self.file_menu.printouts.remove(0);
                }
                self.file_menu.notice("Opened the print preview");
                self.file_menu.pane = None;
                self.editor.focus();
            }
            Err(error) => {
                self.error = Some(format!("File action failed. {error}"));
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn attached_project_folders_ui(&mut self, ui: &mut egui::Ui) {
        let mut action = None;
        let mut detach = None;
        for attachment in &mut self.file_menu.attached {
            let name = &attachment.project.name;
            ui.push_id(&attachment.project.root, |ui| {
                ui.collapsing(format!("{name} (attached)"), |ui| {
                    ui.weak(attachment.project.root.display().to_string());
                    crate::theme::menu_button(ui, "Project options", |ui| {
                        attachment
                            .tree
                            .visibility_options(ui, &attachment.project.root);
                    });
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            action = attachment
                                .tree
                                .ui(
                                    ui,
                                    &attachment.project,
                                    self.editor
                                        .active_path()
                                        .filter(|path| path.starts_with(&attachment.project.root)),
                                    |_| None,
                                )
                                .or(action.take());
                        });
                    if ui
                        .add_enabled(
                            self.file_menu.pending.is_none(),
                            egui::Button::new("Detach Folder"),
                        )
                        .clicked()
                    {
                        detach = Some(attachment.project.root.clone());
                    }
                });
            });
        }
        if let Some(path) = detach {
            let mut value = self.file_menu.project_settings();
            value.attached_folders.retain(|folder| folder != &path);
            if let Err(error) = self.save_file_settings(ui.ctx(), value, None) {
                self.error = Some(format!("Couldn’t detach folder. {error}"));
            }
        }
        match action {
            Some(FileBrowserAction::Open(path)) => {
                let result = self.editor.open(&path);
                self.record_error("Couldn’t open attached file", result);
            }
            Some(FileBrowserAction::Preview(path)) => {
                let result = self.editor.preview(&path);
                self.record_error("Couldn’t preview attached file", result);
            }
            Some(FileBrowserAction::OpenInRightSplit(path)) => {
                let result = self.editor.open_right(&path, None);
                self.record_error("Couldn’t open attached file", result);
            }
            Some(FileBrowserAction::RevealInFileManager(path)) => {
                self.open_in_system(path, true, ui.ctx())
            }
            Some(FileBrowserAction::OpenTerminal(path)) => {
                self.open_terminal_in_folder(path, ui.ctx())
            }
            Some(FileBrowserAction::Refresh) => {
                for attachment in &mut self.file_menu.attached {
                    attachment.tree.refresh();
                    attachment.tree.reload_visibility();
                }
            }
            Some(_) => self
                .file_menu
                .notice("Open this folder as its own project to manage its files."),
            None => (),
        }
    }
}

impl Attachment {
    fn new(project: Project) -> Self {
        Self {
            project,
            tree: FileBrowser::default(),
        }
    }
}
