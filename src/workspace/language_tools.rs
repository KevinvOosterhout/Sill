use super::{ToolIcon, Workspace, icon_button, task_index, tool_sidebar};
use crate::theme::{self, dialog};
use crate::{
    cargo_tools::{CargoState, CargoTools, CargoWorkspace},
    project::Project,
    python::{Interpreter, PythonCreation},
    runner::{RunConfig, RunKind, Runner, TaskState},
    theme::{quiet_button, tool_window_header, tool_window_title},
    tool_window::{RowDetail, labeled_row},
};
use eframe::egui::{self, RichText};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) struct LanguageTools {
    cargo: CargoTools,
    show_cargo: bool,
    formatting: bool,
    python: Option<PythonDialog>,
}

impl LanguageTools {
    pub(super) fn new(root: &Path, trusted: bool) -> Self {
        Self {
            cargo: if trusted {
                CargoTools::new(root)
            } else {
                CargoTools::disabled()
            },
            show_cargo: false,
            formatting: false,
            python: None,
        }
    }

    pub(super) fn hide_cargo(&mut self) {
        self.show_cargo = false;
    }

    pub(super) fn cargo_visible(&self) -> bool {
        self.show_cargo
    }

    pub(super) fn cargo_workspace(&self) -> Option<&CargoWorkspace> {
        match self.cargo.state() {
            CargoState::Ready(workspace) => Some(workspace),
            _ => None,
        }
    }

    pub(super) fn reload_cargo(&mut self, root: &Path) {
        self.cargo.reload(root);
        if matches!(self.cargo.state(), CargoState::Unavailable) {
            self.hide_cargo();
        }
    }

    pub(super) fn python_open(&self) -> bool {
        self.python.is_some()
    }

    pub(super) fn creating_python(&self) -> bool {
        self.python
            .as_ref()
            .is_some_and(|dialog| dialog.creation.is_some())
    }
}

impl Workspace {
    pub(super) fn poll_language_tools(&mut self, ctx: &egui::Context) {
        self.language_tools.cargo.poll();
        if matches!(self.language_tools.cargo.state(), CargoState::Loading) {
            ctx.request_repaint_after(Duration::from_millis(45));
        }
        if self.language_tools.formatting && !self.tasks[task_index(RunKind::Build)].is_running() {
            self.language_tools.formatting = false;
            self.editor.refresh_from_disk(true);
        }
        if let Some(dialog) = &mut self.language_tools.python
            && let Some(path) = dialog.poll_creation(ctx)
        {
            self.choose_python(Some(&path));
            self.refresh();
        }
    }

    pub(super) fn cargo_available(&self) -> bool {
        !matches!(self.language_tools.cargo.state(), CargoState::Unavailable)
    }

    pub(super) fn toggle_cargo(&mut self) {
        self.language_tools.show_cargo = !self.language_tools.show_cargo;
        if self.language_tools.show_cargo {
            self.show_project = false;
        }
    }

    pub(super) fn cargo_rail_button(&mut self, ui: &mut egui::Ui) {
        if self.cargo_available()
            && icon_button(
                ui,
                ToolIcon::Cargo,
                "Cargo",
                self.language_tools.show_cargo,
                None,
            )
            .clicked()
        {
            self.toggle_cargo();
        }
    }

    pub(super) fn cargo_panel(&mut self, ctx: &egui::Context) {
        if !self.language_tools.show_cargo {
            return;
        }
        let panel = tool_sidebar(ctx, "cargo", self.side_widths[2]).show(ctx, |ui| {
            let mut action = None;
            let state = self.language_tools.cargo.state();
            tool_window_header(ui, |ui| {
                tool_window_title(ui, "Cargo");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(quiet_button("Hide"))
                        .on_hover_text("Hide Cargo")
                        .clicked()
                    {
                        action = Some(CargoAction::Hide);
                    }
                    if ui
                        .add_enabled(
                            !matches!(state, CargoState::Loading),
                            quiet_button("Reload"),
                        )
                        .on_hover_text("Reload workspace members and targets")
                        .clicked()
                    {
                        action = Some(CargoAction::Reload);
                    }
                });
            });
            match state {
                CargoState::Loading => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Loading Cargo workspace…");
                    });
                }
                CargoState::Failed(error) => {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    });
                }
                CargoState::Ready(workspace) => {
                    if let Some(selected) = cargo_workspace(ui, workspace, &self.tasks) {
                        action = Some(selected);
                    }
                }
                CargoState::Unavailable => {}
            }
            action
        });
        self.record_sidebar_width(ctx, 2, panel.response.rect);
        match panel.inner {
            Some(CargoAction::Hide) => {
                self.language_tools.hide_cargo();
                self.editor.focus();
            }
            Some(CargoAction::Reload) => {
                if self.needs_launch_save() {
                    self.defer_launch(|workspace, _| {
                        workspace
                            .language_tools
                            .reload_cargo(&workspace.project.root)
                    });
                } else {
                    self.language_tools.reload_cargo(&self.project.root);
                }
            }
            Some(CargoAction::Open(path)) => {
                let result = self.editor.open(&path);
                self.record_error("Couldn’t open Cargo source", result);
            }
            Some(CargoAction::Run(config, format)) => {
                self.start_cargo_task(&config, format);
            }
            None => {}
        }
    }

    pub(super) fn start_cargo_task(&mut self, config: &RunConfig, format: bool) {
        if self.needs_launch_save() {
            let config = config.clone();
            self.defer_launch(move |workspace, _| workspace.start_cargo_task(&config, format));
            return;
        }
        let started = self.start_tool_task(config);
        self.language_tools.formatting |= started && format;
    }

    pub(super) fn open_python_dialog(&mut self) {
        if self.language_tools.python.is_none() {
            self.language_tools.python = Some(PythonDialog::new(&self.project));
        }
    }

    pub(super) fn python_status_button(&mut self, ui: &mut egui::Ui) {
        let selected = self.project.python.selected();
        let label = if selected.is_some() {
            "Python · Selected"
        } else {
            "Python · Auto"
        };
        let tooltip = selected.map_or_else(
            || "Python interpreter (automatic)".into(),
            |path| path.display().to_string(),
        );
        if ui.button(label).on_hover_text(tooltip).clicked() {
            self.open_python_dialog();
        }
    }

    pub(super) fn sync_python_interpreter(&mut self) {
        self.intelligence
            .set_python_interpreter(self.project.python.interpreter(&self.project.root));
    }

    fn choose_python(&mut self, path: Option<&Path>) {
        let result = self.project.python.select(&self.project.root, path);
        let Some(dialog) = &mut self.language_tools.python else {
            return;
        };
        match result {
            Ok(()) => {
                dialog.choices = self.project.python.choices(&self.project.root);
                dialog.error = None;
                self.sync_python_interpreter();
            }
            Err(error) => dialog.error = Some(error.to_string()),
        }
    }

    pub(super) fn python_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.language_tools.python else {
            return;
        };
        let response = dialog::show(ctx, egui::Id::new("python-interpreters"), 495.0, |ui| {
            dialog.ui(ui, &self.project)
        });
        match response.inner {
            Some(PythonAction::Use(path)) => self.choose_python(path.as_deref()),
            Some(PythonAction::Create) => {
                match self.project.python.create(
                    &self.project.root,
                    dialog.name.trim(),
                    dialog.base.as_deref(),
                ) {
                    Ok(job) => {
                        dialog.creation = Some(job);
                        dialog.error = None;
                        dialog.output.clear();
                    }
                    Err(error) => dialog.error = Some(error.to_string()),
                }
            }
            Some(PythonAction::Uv) => {
                self.language_tools.python = None;
                self.run_tools_menu(super::tools_menu::Action::UvProject, ctx);
            }
            Some(PythonAction::Close) => self.language_tools.python = None,
            None if response.should_close() && dialog.creation.is_none() => {
                self.language_tools.python = None;
            }
            None => {}
        }
    }
}

pub(super) fn is_python_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("py" | "pyi" | "pyw")
    )
}

enum CargoAction {
    Hide,
    Reload,
    Open(PathBuf),
    Run(RunConfig, bool),
}

fn cargo_workspace(
    ui: &mut egui::Ui,
    workspace: &CargoWorkspace,
    tasks: &[Runner; 3],
) -> Option<CargoAction> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        let available = !tasks[task_index(RunKind::Build)].is_running();
        for (label, tooltip, config, format) in [
            (
                "Check",
                "Type-check the Cargo workspace",
                workspace.check_config(),
                false,
            ),
            (
                "Rustfmt",
                "Format workspace members",
                workspace.format_config(),
                true,
            ),
            (
                "Clippy",
                "Lint workspace members and targets",
                workspace.lint_config(),
                false,
            ),
        ] {
            if ui
                .add_enabled(available, egui::Button::new(label).small())
                .on_hover_text(tooltip)
                .clicked()
            {
                action = Some(CargoAction::Run(config, format));
            }
        }
    });
    ui.separator();
    egui::ScrollArea::vertical().show(ui, |ui| {
        if workspace.members.is_empty() {
            ui.weak("No workspace members");
        }
        for member in &workspace.members {
            let package = egui::CollapsingHeader::new(&member.name)
                .id_salt(&member.manifest_path)
                .default_open(true)
                .show(ui, |ui| {
                    let manifest =
                        labeled_row(ui, &member.manifest_path, "Cargo.toml", false, None, None)
                            .on_hover_text(member.manifest_path.display().to_string());
                    if manifest.clicked() {
                        action = Some(CargoAction::Open(member.manifest_path.clone()));
                    }
                    theme::context_menu(&manifest).show(|ui| {
                        manifest_menu(ui, &member.manifest_path, &mut action);
                    });
                    if !member.dependencies.is_empty() {
                        ui.collapsing(
                            format!("Dependencies ({})", member.dependencies.len()),
                            |ui| {
                                for dep in &member.dependencies {
                                    let destination = workspace.members.iter().find(|m| {
                                        dep.path.is_some()
                                            && m.manifest_path.parent() == dep.path.as_deref()
                                    });
                                    let title = format!(
                                        "{} {}{}",
                                        dep.name,
                                        dep.req,
                                        if dep.optional { " · optional" } else { "" }
                                    );
                                    let response = if let Some(local) = destination {
                                        let button = ui.link(title);
                                        if button.clicked() {
                                            action = Some(CargoAction::Open(
                                                local.manifest_path.clone(),
                                            ));
                                        }
                                        button
                                    } else {
                                        ui.label(title)
                                    };
                                    response.on_hover_ui(|ui| {
                                        ui.label(format!(
                                            "{} dependency · {}",
                                            dep.kind.as_deref().unwrap_or("normal"),
                                            dep.target.as_deref().unwrap_or("all targets")
                                        ));
                                        if !dep.features.is_empty() {
                                            ui.label(format!(
                                                "Features · {}",
                                                dep.features.join(", ")
                                            ));
                                        }
                                    });
                                }
                            },
                        );
                    }
                    if !member.features.is_empty() {
                        ui.collapsing(format!("Features ({})", member.features.len()), |ui| {
                            for (name, enabled) in &member.features {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(name).on_hover_text(enabled.join(", "));
                                    if ui
                                        .add_enabled(
                                            !tasks[task_index(RunKind::Build)].is_running(),
                                            egui::Button::new("Check").small(),
                                        )
                                        .on_hover_text(
                                            "Check this package with this feature and its defaults",
                                        )
                                        .clicked()
                                    {
                                        let mut config = workspace.check_config();
                                        config.name = format!("Check {} · {name}", member.name);
                                        config.args = vec![
                                            "check".into(),
                                            "-p".into(),
                                            member.name.clone(),
                                            "--features".into(),
                                            name.clone(),
                                        ];
                                        action = Some(CargoAction::Run(config, false));
                                    }
                                });
                            }
                        });
                    }
                    for target in &member.targets {
                        let config = workspace.target_config(member, target);
                        let available = !tasks[task_index(config.kind)].is_running();
                        let command =
                            config
                                .args
                                .first()
                                .map_or("Run", |command| match command.as_str() {
                                    "test" => "Test",
                                    "check" => "Check",
                                    "bench" => "Bench",
                                    _ => "Run",
                                });
                        ui.push_id(
                            (&target.name, &target.source_path, target.kind.to_string()),
                            |ui| {
                                ui.horizontal(|ui| {
                                    let title = format!("{} · {}", target.name, target.kind);
                                    let width = (ui.available_width() - 58.0).max(0.0);
                                    let mut run_from_menu = false;
                                    ui.scope(|ui| {
                                        ui.set_max_width(width);
                                        let row = labeled_row(
                                            ui,
                                            "source",
                                            &target.name,
                                            false,
                                            None,
                                            Some(RowDetail::Trailing(&target.kind.to_string())),
                                        )
                                        .on_hover_text(format!(
                                            "{title}\n{}",
                                            target.source_path.display()
                                        ));
                                        if row.clicked() {
                                            action =
                                                Some(CargoAction::Open(target.source_path.clone()));
                                        }
                                        theme::context_menu(&row).show(|ui| {
                                            if ui.button("Open source").clicked() {
                                                action = Some(CargoAction::Open(
                                                    target.source_path.clone(),
                                                ));
                                                ui.close();
                                            }
                                            if ui
                                                .add_enabled(available, egui::Button::new(command))
                                                .clicked()
                                            {
                                                run_from_menu = true;
                                                ui.close();
                                            }
                                            ui.separator();
                                            if ui.button("Copy Path").clicked() {
                                                ui.ctx().copy_text(
                                                    target
                                                        .source_path
                                                        .to_string_lossy()
                                                        .into_owned(),
                                                );
                                                ui.close();
                                            }
                                        });
                                    });
                                    if ui
                                        .add_enabled(available, egui::Button::new(command).small())
                                        .clicked()
                                        || run_from_menu
                                    {
                                        action = Some(CargoAction::Run(config, false));
                                    }
                                });
                            },
                        );
                    }
                });
            theme::context_menu(&package.header_response).show(|ui| {
                manifest_menu(ui, &member.manifest_path, &mut action);
            });
        }
    });
    action
}

fn manifest_menu(ui: &mut egui::Ui, path: &Path, action: &mut Option<CargoAction>) {
    if ui.button("Open Cargo.toml").clicked() {
        *action = Some(CargoAction::Open(path.to_path_buf()));
        ui.close();
    }
    if ui.button("Copy Path").clicked() {
        ui.ctx().copy_text(path.to_string_lossy().into_owned());
        ui.close();
    }
}

struct PythonDialog {
    choices: Vec<Interpreter>,
    path: String,
    name: String,
    base: Option<PathBuf>,
    creation: Option<PythonCreation>,
    error: Option<String>,
    output: String,
}

enum PythonAction {
    Uv,
    Use(Option<PathBuf>),
    Create,
    Close,
}

impl PythonDialog {
    fn new(project: &Project) -> Self {
        Self {
            choices: project.python.choices(&project.root),
            path: String::new(),
            name: ".venv".into(),
            base: None,
            creation: None,
            error: None,
            output: String::new(),
        }
    }

    fn poll_creation(&mut self, ctx: &egui::Context) -> Option<PathBuf> {
        let job = self.creation.as_mut()?;
        job.runner.poll();
        if job.runner.is_running() {
            ctx.request_repaint_after(Duration::from_millis(45));
            return None;
        }
        let job = self.creation.take()?;
        let status = job.runner.status().to_owned();
        self.output = job.runner.output().to_owned();
        match job.finish() {
            Ok(Some(path)) => {
                self.output.clear();
                Some(path)
            }
            Ok(None) => {
                self.error = Some(status);
                None
            }
            Err(error) => {
                self.error = Some(error.to_string());
                None
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, project: &Project) -> Option<PythonAction> {
        dialog::heading(ui, "Python Interpreter");
        let mut action = None;
        ui.add_enabled_ui(self.creation.is_none(), |ui| {
            let selected = project.python.selected();
            let label = match selected {
                Some(path) => interpreter_label(&self.choices, path),
                None => "Automatic".to_owned(),
            };
            ui.label("Project interpreter");
            egui::ComboBox::from_id_salt("selected-python")
                .selected_text(label)
                .width(ui.available_width())
                .truncate()
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(selected.is_none(), "Automatic")
                        .clicked()
                    {
                        action = Some(PythonAction::Use(None));
                    }
                    for interpreter in &self.choices {
                        if ui
                            .selectable_label(
                                selected == Some(&interpreter.path),
                                &interpreter.label,
                            )
                            .on_hover_text(interpreter.path.display().to_string())
                            .clicked()
                        {
                            action = Some(PythonAction::Use(Some(interpreter.path.clone())));
                        }
                    }
                });
            let label = ui.label("Existing executable");
            dialog::trailing_row(ui, |ui| {
                if ui
                    .add_enabled(
                        !self.path.trim().is_empty(),
                        theme::action_button("Use Interpreter"),
                    )
                    .clicked()
                {
                    action = Some(PythonAction::Use(Some(PathBuf::from(self.path.trim()))));
                }
                ui.add(
                    theme::text_field(&mut self.path)
                        .desired_width(f32::INFINITY)
                        .hint_text("Path to Python"),
                )
                .labelled_by(label.id);
            });
            ui.separator();
            ui.label(RichText::new("New virtual environment").strong());
            egui::Grid::new("python-environment-fields")
                .spacing(ui.spacing().item_spacing)
                .show(ui, |ui| {
                    let folder = ui.label("Folder");
                    ui.add(theme::text_field(&mut self.name).desired_width(200.0))
                        .labelled_by(folder.id);
                    ui.end_row();
                    let base = ui.label("Base interpreter");
                    egui::ComboBox::from_id_salt("base-python")
                        .selected_text(self.base.as_deref().map_or_else(
                            || "Python on PATH".to_owned(),
                            |path| interpreter_label(&self.choices, path),
                        ))
                        .width(216.0)
                        .truncate()
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.base, None, "Python on PATH");
                            for interpreter in &self.choices {
                                ui.selectable_value(
                                    &mut self.base,
                                    Some(interpreter.path.clone()),
                                    &interpreter.label,
                                )
                                .on_hover_text(interpreter.path.display().to_string());
                            }
                        })
                        .response
                        .labelled_by(base.id);
                    ui.end_row();
                });
        });
        if let Some(error) = self.error.as_deref().or(project.python.error.as_deref()) {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if let Some(job) = &mut self.creation {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(job.runner.status());
                if ui
                    .add_enabled(
                        job.runner.state() == TaskState::Running,
                        egui::Button::new("Stop"),
                    )
                    .clicked()
                {
                    job.runner.stop();
                }
            });
        }
        let output = self
            .creation
            .as_ref()
            .map_or(self.output.as_str(), |job| job.runner.output());
        if !output.is_empty() {
            egui::ScrollArea::vertical()
                .max_height(dialog::remaining_height(ui, 55.0).clamp(42.0, 125.0))
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.label(RichText::new(output).monospace().small());
                });
        }
        dialog::footer(ui, |ui| {
            if theme::primary_action(
                ui,
                self.creation.is_none() && !self.name.trim().is_empty(),
                "Create and Select",
            )
            .clicked()
            {
                action = Some(PythonAction::Create);
            }
            if ui
                .add_enabled(
                    self.creation.is_none(),
                    theme::quiet_button("uv Project and Dependencies…"),
                )
                .clicked()
            {
                action = Some(PythonAction::Uv);
            }
            if ui
                .add_enabled(self.creation.is_none(), theme::action_button("Done"))
                .clicked()
            {
                action = Some(PythonAction::Close);
            }
        });
        action
    }
}

fn interpreter_label(choices: &[Interpreter], path: &Path) -> String {
    choices
        .iter()
        .find(|interpreter| interpreter.path == path)
        .map_or_else(
            || path.display().to_string(),
            |interpreter| interpreter.label.clone(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{artwork::ArtworkCache, theme::apply_style};
    use std::{fs, io, thread, time::Instant};

    #[test]
    fn project_window_opens_cargo_targets_and_python_settings() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir(root.join("src"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"tools_fixture\"\nversion = \"0.1.0\"\n",
        )?;
        fs::write(root.join("src/main.rs"), "fn main() {}\n")?;
        fs::write(root.join("main.py"), "print('hello')\n")?;
        let mut workspace = Workspace::new(Project::open(root)?);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        apply_style(&ctx);
        let mut artwork = ArtworkCache::default();
        let mut render = |workspace: &mut Workspace, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(710.0, 450.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.ui(ctx, &mut artwork);
                },
            )
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while matches!(workspace.language_tools.cargo.state(), CargoState::Loading) {
            assert!(Instant::now() < deadline, "Cargo metadata did not finish");
            render(&mut workspace, Vec::new());
            thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(
            workspace.language_tools.cargo.state(),
            CargoState::Ready(_)
        ));

        for label in ["Cargo", "tools_fixture, Binary", "Python · Auto", "Done"] {
            let frame = render(&mut workspace, Vec::new());
            if label == "Done" {
                let bounds = ctx
                    .memory(|memory| memory.area_rect(egui::Id::new("python-interpreters")))
                    .expect("Python interpreter dialog");
                assert!(
                    ctx.content_rect().shrink(8.0).contains_rect(bounds),
                    "{bounds:?}"
                );
            }
            let bounds = frame
                .platform_output
                .accesskit_update
                .expect("accessibility tree")
                .nodes
                .into_iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(label))
                        .then(|| node.bounds())
                        .flatten()
                })
                .unwrap_or_else(|| panic!("missing button {label}"));
            let pos = egui::pos2(
                ((bounds.x0 + bounds.x1) * 0.5) as f32,
                ((bounds.y0 + bounds.y1) * 0.5) as f32,
            );
            for pressed in [true, false] {
                render(
                    &mut workspace,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
        }
        let opened = workspace.editor.active_path().expect("opened Rust source");
        assert_eq!(opened, root.join("src/main.rs").canonicalize()?);
        assert!(!workspace.language_tools.python_open());
        Ok(())
    }
}
