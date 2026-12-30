use super::*;

pub(super) enum Pane {
    Config {
        action: Action,
        value: Option<Settings>,
        selected: usize,
    },
    Transfer {
        action: Action,
        chosen: String,
        relative: String,
        files: Vec<PathBuf>,
        upload: bool,
    },
    Automatic,
    Output {
        browse: bool,
    },
    SyncReview(Plan),
    Review(SourceReview),
}

enum Submit {
    Save,
    Reload,
    Run(Plan),
    Review,
    Automatic,
    Stop,
    Jump(PathBuf, usize),
}

impl Pane {
    pub(super) fn config(action: Action, state: &State) -> Self {
        Self::Config {
            action,
            value: state
                .settings
                .as_ref()
                .map(|settings| settings.value.clone()),
            selected: 0,
        }
    }

    pub(super) fn transfer(action: Action, workspace: &Workspace) -> Self {
        let root = &workspace.project.root;
        let active = workspace
            .editor
            .active_path()
            .and_then(|path| path.strip_prefix(root).ok());
        let relative = match action {
            Action::Sync(_) | Action::Browse => {
                active.and_then(Path::parent).unwrap_or(Path::new(""))
            }
            _ => active.unwrap_or(Path::new("")),
        };
        let files = if matches!(action, Action::UploadOpen(_)) {
            workspace
                .editor
                .documents()
                .iter()
                .filter_map(|doc| {
                    let relative = doc.path.strip_prefix(root).ok()?;
                    transfer::checked_relative(relative, false)
                        .ok()
                        .map(Path::to_path_buf)
                })
                .collect()
        } else {
            Vec::new()
        };
        let chosen = workspace
            .deployment_menu
            .settings
            .as_ref()
            .and_then(|settings| {
                settings
                    .value
                    .default_target()
                    .or_else(|| settings.value.targets.first())
            })
            .map_or_else(String::new, |target| target.name.clone());
        Self::Transfer {
            action,
            chosen,
            relative: relative.display().to_string(),
            files,
            upload: true,
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Config {
                action: Action::Options,
                ..
            } => "Deployment Options",
            Self::Config { .. } => "Deployment Configuration",
            Self::Transfer {
                action: Action::Download(_),
                ..
            } => "Download Source File",
            Self::Transfer {
                action: Action::Compare(_),
                ..
            } => "Compare with Deployed Version",
            Self::Transfer {
                action: Action::Sync(_),
                ..
            } => "Sync Local Subtree",
            Self::Transfer {
                action: Action::Browse,
                ..
            } => "Browse Remote Host",
            Self::Transfer { .. } => "Upload Files",
            Self::Automatic => "Automatic Upload",
            Self::Output { browse: true } => "Remote Folder",
            Self::Output { .. } => "File Transfers",
            Self::SyncReview(_) => "Review Subtree Sync",
            Self::Review(review) if review.compare => "Compare Deployed Source",
            Self::Review(_) => "Review Downloaded Source",
        }
    }
}

impl Workspace {
    pub(super) fn render_deployment_menu(&mut self, ctx: &egui::Context) {
        let Some(mut pane) = self.deployment_menu.pane.take() else {
            return;
        };
        let busy = self.deployment_menu.busy();
        let mut submit = None;
        let mut cancel = false;
        let title = pane.title();
        let response = dialog::show(ctx, egui::Id::new(("deployment", title)), 680.0, |ui| {
            cancel = dialog::header(ui, title);
            if let Some(error) = &self.deployment_menu.status {
                ui.colored_label(
                    if self.deployment_menu.runner.state() == TaskState::Failed {
                        ui.visuals().error_fg_color
                    } else {
                        ui.visuals().weak_text_color()
                    },
                    error,
                );
            }
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    if self.deployment_menu.runner.is_running() {
                        ui.label(self.deployment_menu.runner.status());
                    } else {
                        ui.label("Preparing…");
                    }
                });
            }
            submit = self.render_deployment_form(ui, &mut pane, busy);
        });
        if cancel || response.should_close() {
            self.editor.focus();
            return;
        }
        let result = if let Some(submit) = submit {
            self.apply_deployment_form(ctx, &mut pane, submit)
        } else {
            Ok(false)
        };
        match result {
            Ok(true) => self.editor.focus(),
            Ok(false) => self.deployment_menu.pane = Some(pane),
            Err(error) => {
                self.deployment_menu.status = Some(error.to_string());
                self.deployment_menu.pane = Some(pane);
            }
        }
    }

    fn render_deployment_form(
        &self,
        ui: &mut egui::Ui,
        pane: &mut Pane,
        busy: bool,
    ) -> Option<Submit> {
        match pane {
            Pane::Config {
                action,
                value: Some(settings),
                selected,
            } => {
                ui.add_enabled_ui(!busy, |ui| {
                    if *action == Action::Options {
                        ui.checkbox(
                            &mut settings.preserve_times,
                            "Preserve file times during SFTP transfer",
                        );
                        ui.add(
                            egui::Slider::new(&mut settings.timeout_seconds, 10..=600)
                                .text("Timeout in seconds"),
                        );
                    } else {
                        config(ui, settings, selected);
                    }
                    primary(ui, "Save Configuration", true).then_some(Submit::Save)
                })
                .inner
            }
            Pane::Config { value: None, .. } => {
                primary(ui, "Reload Configuration", !busy).then_some(Submit::Reload)
            }
            Pane::Automatic => {
                if let Some(target) = self.deployment_menu.automatic.as_ref() {
                    ui.label(format!(
                        "Saved project files are uploaded to {} at {}.",
                        target.name, target.host
                    ));
                    primary(ui, "Disable Automatic Upload", true).then_some(Submit::Automatic)
                } else {
                    let settings = self.deployment_menu.settings.as_ref();
                    let target = settings.and_then(|settings| settings.value.default_target());
                    if let Some(target) = target {
                        ui.label(format!(
                            "Upload saved project files to {} at {}.",
                            target.name, target.host
                        ));
                        ui.label(format!("Remote root: {}", target.remote_root));
                        ui.weak("This applies only while this project window is open.");
                    } else {
                        ui.label("Choose a default deployment target in Deployment Configuration.");
                    }
                    primary(ui, "Enable Automatic Upload", target.is_some())
                        .then_some(Submit::Automatic)
                }
            }
            Pane::Transfer {
                action,
                chosen,
                relative,
                files,
                upload,
            } => {
                let settings = self.deployment_menu.settings.as_ref()?;
                let choose = matches!(
                    action,
                    Action::Upload(true)
                        | Action::UploadOpen(true)
                        | Action::Download(true)
                        | Action::Compare(true)
                        | Action::Sync(true)
                        | Action::Browse
                );
                let target = if choose {
                    egui::ComboBox::from_id_salt("deployment-target")
                        .selected_text(chosen.as_str())
                        .show_ui(ui, |ui| {
                            for target in &settings.value.targets {
                                ui.selectable_value(chosen, target.name.clone(), &target.name);
                            }
                        });
                    settings
                        .value
                        .targets
                        .iter()
                        .find(|target| &target.name == chosen)
                } else {
                    settings.value.default_target()
                };
                if let Some(target) = target {
                    ui.label(format!(
                        "{} at {} · {}",
                        target.name, target.host, target.remote_root
                    ));
                } else {
                    ui.weak("Choose a default deployment target in Configuration.");
                }
                let operation = match action {
                    Action::Upload(_) => {
                        field(ui, relative, "Project-relative file");
                        Operation::Upload
                    }
                    Action::UploadOpen(_) => {
                        egui::ScrollArea::vertical()
                            .max_height(165.0)
                            .show(ui, |ui| {
                                for path in files.iter() {
                                    ui.label(path.display().to_string());
                                }
                            });
                        Operation::Upload
                    }
                    Action::Download(_) | Action::Compare(_) => {
                        field(ui, relative, "Project-relative file");
                        if matches!(action, Action::Download(_)) {
                            ui.weak("Review the downloaded text before inserting it as an unsaved edit or creating a new file.");
                            Operation::Download
                        } else {
                            Operation::Compare
                        }
                    }
                    Action::Sync(_) => {
                        field(
                            ui,
                            relative,
                            "Project-relative folder or empty for project root",
                        );
                        ui.radio_value(upload, true, "Upload changed files");
                        ui.radio_value(upload, false, "Download missing files");
                        ui.weak("Sync uses rsync with SSH. Existing files are kept during download and remote files are never deleted.");
                        Operation::Sync {
                            upload: *upload,
                            preview: true,
                        }
                    }
                    Action::Browse => {
                        field(
                            ui,
                            relative,
                            "Remote subfolder relative to the configured root",
                        );
                        Operation::Browse
                    }
                    _ => return None,
                };
                let relative = PathBuf::from(relative.trim());
                let files = if matches!(action, Action::UploadOpen(_)) {
                    files.clone()
                } else if operation == Operation::Upload && !relative.as_os_str().is_empty() {
                    vec![relative.clone()]
                } else {
                    Vec::new()
                };
                let enabled = target.is_some()
                    && (operation != Operation::Upload || !files.is_empty())
                    && (!matches!(operation, Operation::Download | Operation::Compare)
                        || !relative.as_os_str().is_empty());
                if !primary(ui, operation.title(), enabled && !busy) {
                    return None;
                }
                target.map(|target| {
                    Submit::Run(Plan {
                        target: target.clone(),
                        operation,
                        path: relative,
                        files,
                    })
                })
            }
            Pane::Output { .. } => {
                output(ui, self);
                primary(
                    ui,
                    "Stop Transfer",
                    self.deployment_menu.runner.is_running(),
                )
                .then_some(Submit::Stop)
            }
            Pane::SyncReview(plan) => {
                ui.label(format!(
                    "Review changes for {} at {}.",
                    plan.target.name, plan.target.host
                ));
                output(ui, self);
                if primary(ui, "Apply Sync", !busy) {
                    let mut plan = plan.clone();
                    if let Operation::Sync { upload, .. } = plan.operation {
                        plan.operation = Operation::Sync {
                            upload,
                            preview: false,
                        };
                    }
                    Some(Submit::Run(plan))
                } else {
                    None
                }
            }
            Pane::Review(review) => {
                ui.label(review.local.display().to_string());
                if review.compare {
                    ui.weak("Comparing with the saved local file.");
                }
                let mut jump = None;
                if let Some(comparison) = &mut review.comparison {
                    ui.allocate_ui(egui::vec2(ui.available_width(), 240.0), |ui| {
                        jump = comparison.ui(ui).map(|row| row + 1);
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(210.0)
                        .show(ui, |ui| {
                            ui.monospace(&review.remote);
                        });
                }
                if let Some(line) = jump {
                    return Some(Submit::Jump(review.local.clone(), line));
                }
                if review.compare {
                    return None;
                }
                primary(
                    ui,
                    if review.expected.is_some() {
                        "Apply as Unsaved Edit"
                    } else {
                        "Create Local File"
                    },
                    !busy && !self.editor.resource_is_dirty(&review.local),
                )
                .then_some(Submit::Review)
            }
        }
    }

    fn apply_deployment_form(
        &mut self,
        ctx: &egui::Context,
        pane: &mut Pane,
        submit: Submit,
    ) -> io::Result<bool> {
        match submit {
            Submit::Reload => self.load_deployment_settings(ctx)?,
            Submit::Save => {
                let Pane::Config {
                    value: Some(value), ..
                } = pane
                else {
                    return Ok(false);
                };
                value.validate()?;
                let value = value.clone();
                let previous = self
                    .deployment_menu
                    .settings
                    .as_ref()
                    .and_then(|settings| settings.previous.clone());
                let path = settings_path(&self.project.root);
                let root = self.project.root.clone();
                self.deployment_menu.background(ctx, true, move || {
                    if root.canonicalize()? != root {
                        return Err(io::Error::other("The project folder moved."));
                    }
                    Stored { previous, value }
                        .save(&path)
                        .map(Outcome::SaveSettings)
                })?;
            }
            Submit::Run(plan) => {
                if plan.operation == Operation::Upload
                    && plan
                        .files
                        .iter()
                        .any(|path| self.editor.resource_is_dirty(&self.project.root.join(path)))
                {
                    return Err(io::Error::other(
                        "Save the selected files before uploading.",
                    ));
                }
                if matches!(plan.operation, Operation::Sync { upload: true, .. })
                    && self
                        .editor
                        .dirty_paths()
                        .iter()
                        .any(|path| path.starts_with(self.project.root.join(&plan.path)))
                {
                    return Err(io::Error::other(
                        "Save the files in the local subtree before uploading.",
                    ));
                }
                let browse = plan.operation == Operation::Browse;
                self.deployment_menu
                    .request(&self.project.root, plan, ctx)?;
                *pane = Pane::Output { browse };
            }
            Submit::Stop => {
                self.deployment_menu.runner.stop();
                self.deployment_menu.status = Some("Stopping transfer…".into());
            }
            Submit::Automatic => {
                if self.deployment_menu.automatic.take().is_some() {
                    self.deployment_menu.queued.clear();
                    self.deployment_menu.status = Some("Automatic Upload is off.".into());
                } else {
                    self.deployment_menu.automatic = self
                        .deployment_menu
                        .settings
                        .as_ref()
                        .and_then(|settings| settings.value.default_target().cloned());
                    self.deployment_menu.status =
                        Some("Automatic Upload is on for this project window.".into());
                }
                return Ok(true);
            }
            Submit::Review => {
                let Pane::Review(review) = pane else {
                    return Ok(false);
                };
                if self.editor.resource_is_dirty(&review.local) {
                    return Err(io::Error::other(
                        "Save the local changes and download the file again.",
                    ));
                }
                if let Some(expected) = &review.expected {
                    self.editor.stage_changes(
                        &self.project.root,
                        vec![review.local.clone()],
                        |_, current| {
                            if current != expected || read_source_text(&review.local)? != *expected
                            {
                                return Err(io::Error::other(
                                    "The local file changed. Download it again before applying.",
                                ));
                            }
                            Ok(review.remote.clone())
                        },
                    )?;
                    return Ok(true);
                }
                let root = self.project.root.clone();
                let path = review
                    .local
                    .strip_prefix(&root)
                    .map_err(io::Error::other)?
                    .to_path_buf();
                let text = review.remote.clone();
                self.deployment_menu.background(ctx, true, move || {
                    crate::project::create_text_file(&root, &path, &text).map(Outcome::Created)
                })?;
            }
            Submit::Jump(path, line) => {
                self.jump_project_line(&path, line, 1);
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn config(ui: &mut egui::Ui, settings: &mut Settings, selected: &mut usize) {
    ui.label("Use a known SSH host or an alias from your SSH configuration. Authentication uses your SSH keys or agent.");
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(settings.targets.len() < 16, egui::Button::new("Add Target"))
            .clicked()
        {
            settings.targets.push(Target::new());
            *selected = settings.targets.len() - 1;
        }
        if *selected < settings.targets.len() && ui.button("Remove Target").clicked() {
            let removed = settings.targets.remove(*selected);
            if settings.default.as_ref() == Some(&removed.name) {
                settings.default = None;
            }
            *selected = (*selected).min(settings.targets.len().saturating_sub(1));
        }
    });
    let display = settings
        .targets
        .get(*selected)
        .map(|target| target.name.as_str())
        .unwrap_or("Choose a target");
    egui::ComboBox::from_id_salt("configure-deployment-target")
        .selected_text(display)
        .show_ui(ui, |ui| {
            for (index, target) in settings.targets.iter().enumerate() {
                ui.selectable_value(
                    selected,
                    index,
                    if target.name.is_empty() {
                        "New target"
                    } else {
                        target.name.as_str()
                    },
                );
            }
        });
    let Some(target) = settings.targets.get_mut(*selected) else {
        return;
    };
    let was_default = settings.default.as_ref() == Some(&target.name);
    field(ui, &mut target.name, "Target name");
    field(ui, &mut target.host, "SSH host");
    field(ui, &mut target.user, "SSH username (optional)");
    ui.label("Port");
    ui.add(egui::DragValue::new(&mut target.port).range(1..=65535));
    field(ui, &mut target.remote_root, "Remote root directory");
    if was_default || ui.button("Set as Default Target").clicked() {
        settings.default = Some(target.name.clone());
    }
}

fn primary(ui: &mut egui::Ui, label: &str, enabled: bool) -> bool {
    theme::primary_action(ui, enabled, label).clicked()
}

fn field(ui: &mut egui::Ui, value: &mut String, hint: &str) {
    ui.add(
        theme::text_field(value)
            .desired_width(f32::INFINITY)
            .hint_text(hint)
            .char_limit(4096),
    );
}

fn output(ui: &mut egui::Ui, workspace: &Workspace) {
    egui::ScrollArea::both().max_height(260.0).show(ui, |ui| {
        ui.monospace(workspace.deployment_menu.runner.output());
    });
}
