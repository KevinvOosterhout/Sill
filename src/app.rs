use crate::theme::{self, dialog};
use crate::{
    artwork::ArtworkCache,
    modifier_gesture::GestureEvents,
    project::Project,
    theme::{apply_style, quiet_button, tool_window_frame, tool_window_header, tool_window_title},
    workspace::{Workspace, appearance_settings},
};
use eframe::egui::{self, RichText};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::{fs, io};

#[cfg(target_os = "macos")]
mod display_refresh;
#[cfg(target_os = "macos")]
pub(crate) mod macos_windows;
#[cfg(all(target_os = "macos", feature = "renderer-bench"))]
pub(crate) mod renderer_bench;

pub(crate) fn move_project_to_builtin_display() -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    return macos_windows::move_to_builtin_display();
    #[cfg(not(target_os = "macos"))]
    Err(std::io::Error::other(
        "Moving to a built-in display is available on macOS.",
    ))
}

pub(crate) fn merge_project_windows() -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    return macos_windows::merge_project_windows();
    #[cfg(not(target_os = "macos"))]
    Err(std::io::Error::other(
        "Native project window tabs are available on macOS.",
    ))
}

const SPLIT_LAUNCHER_WIDTH: f32 = 660.0;
const FOLDER_PATH_ID: &str = "launcher-folder-path";

#[derive(Clone)]
pub(crate) enum ProjectRequest {
    Open(PathBuf),
    OpenRecent {
        path: PathBuf,
        source: egui::ViewportId,
    },
    Close {
        source: egui::ViewportId,
        include_source: bool,
    },
    Cycle {
        source: egui::ViewportId,
        forwards: bool,
    },
}

const PROJECT_REQUESTS: &str = "sill-project-requests";
const RECENT_PROJECTS: &str = "sill-recent-projects";

pub(crate) fn request_project(ctx: &egui::Context, request: ProjectRequest) {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Vec<ProjectRequest>>(egui::Id::new(PROJECT_REQUESTS))
            .push(request);
    });
    ctx.request_repaint_of(egui::ViewportId::ROOT);
}

const HIDDEN_LAUNCHER: &str = "sill-hidden-launcher";

pub(crate) fn show_projects(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<bool>(egui::Id::new(HIDDEN_LAUNCHER)));
    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
}

pub(crate) fn open_project_count(ctx: &egui::Context) -> usize {
    ctx.data(|data| {
        data.get_temp::<std::sync::Arc<Vec<PathBuf>>>(egui::Id::new("open-project-roots"))
            .map_or(0, |roots| roots.len())
    })
}

pub(crate) fn repaint_projects(ctx: &egui::Context) {
    let roots: Option<Arc<Vec<PathBuf>>> =
        ctx.data(|data| data.get_temp(egui::Id::new("open-project-roots")));
    if let Some(roots) = roots {
        for root in roots.iter() {
            ctx.request_repaint_of(egui::ViewportId::from_hash_of(root));
        }
    }
}

pub(crate) fn recent_projects(ctx: &egui::Context) -> Arc<[PathBuf]> {
    ctx.data(|data| {
        data.get_temp(egui::Id::new(RECENT_PROJECTS))
            .unwrap_or_default()
    })
}

pub(crate) fn recent_project_path(path: &Path, home: Option<&Path>) -> String {
    home.and_then(|home| path.strip_prefix(home).ok())
        .map_or_else(
            || path.display().to_string(),
            |relative| format!("~/{}", relative.display()),
        )
}

struct ProjectOpening {
    path: PathBuf,
    source: egui::ViewportId,
    result: mpsc::Receiver<io::Result<Workspace>>,
}

pub struct Sill {
    workspaces: Vec<Workspace>,
    opening: Option<ProjectOpening>,
    recents: Vec<PathBuf>,
    artwork: ArtworkCache,
    launcher_style: theme::WorkspaceStyle,
    history_file: Option<PathBuf>,
    path: String,
    error: Option<String>,
    quit_confirmation: bool,
    allow_quit: bool,
    quit_snapshot_started: bool,
    saving_to_quit: bool,
    gestures: GestureEvents,
    #[cfg(target_os = "macos")]
    display_refresh: display_refresh::DisplayRefresh,
    #[cfg(target_os = "macos")]
    picker: Option<std::sync::mpsc::Receiver<Option<PathBuf>>>,
}

impl Sill {
    pub fn new(ctx: &egui::Context, paths: Vec<PathBuf>) -> Self {
        ctx.set_embed_viewports(false);
        crate::editor::layout::install(ctx);
        apply_style(ctx);
        let history_file = std::env::var_os("SILL_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| dirs::config_dir().map(|dir| dir.join("Sill")))
            .map(|dir| dir.join("recent-projects.json"));
        let mut app = Self::with_history(ctx, history_file);
        #[cfg(target_os = "macos")]
        app.display_refresh.observe(ctx);
        appearance_settings::init(ctx, paths.iter().chain(&app.recents).cloned().collect());
        for path in paths {
            app.open_project(&path, ctx);
        }
        app
    }

    fn with_history(ctx: &egui::Context, history_file: Option<PathBuf>) -> Self {
        let recents = history_file
            .as_ref()
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice::<Vec<PathBuf>>(&bytes).ok())
            .unwrap_or_default();
        let app = Self {
            workspaces: Vec::new(),
            opening: None,
            recents,
            artwork: ArtworkCache::default(),
            launcher_style: theme::WorkspaceStyle::default(),
            history_file,
            path: String::new(),
            error: None,
            quit_confirmation: false,
            allow_quit: false,
            quit_snapshot_started: false,
            saving_to_quit: false,
            gestures: GestureEvents::default(),
            #[cfg(target_os = "macos")]
            display_refresh: Default::default(),
            #[cfg(target_os = "macos")]
            picker: None,
        };
        app.publish_recents(ctx);
        app
    }

    pub(crate) fn set_gestures(&mut self, gestures: GestureEvents) {
        self.gestures = gestures;
    }

    fn publish_project_roots(&self, ctx: &egui::Context) {
        let roots = self
            .workspaces
            .iter()
            .map(|workspace| workspace.project.root.clone())
            .collect::<Vec<_>>();
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("open-project-roots"),
                std::sync::Arc::new(roots),
            )
        });
    }

    fn open_project(&mut self, path: &Path, ctx: &egui::Context) {
        let project = match Project::open(path) {
            Ok(project) => project,
            Err(error) => {
                self.error = Some(format!("Couldn’t open {}. {error}", path.display()));
                return;
            }
        };
        self.finish_open_project(
            project.root.clone(),
            || Workspace::open_project(project),
            ctx,
        );
    }

    fn finish_open_project(
        &mut self,
        root: PathBuf,
        create_workspace: impl FnOnce() -> Workspace,
        ctx: &egui::Context,
    ) {
        if !self.focus_project_window(&root, ctx) {
            self.workspaces.push(create_workspace());
            self.publish_project_roots(ctx);
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        self.remember_open_project(root, ctx);
    }

    fn focus_project_window(&self, root: &Path, ctx: &egui::Context) -> bool {
        let Some(workspace) = self
            .workspaces
            .iter()
            .find(|work| work.project.root == root)
        else {
            return false;
        };
        ctx.send_viewport_cmd_to(workspace.viewport_id(), egui::ViewportCommand::Focus);
        true
    }

    fn remember_open_project(&mut self, root: PathBuf, ctx: &egui::Context) {
        // The root viewport keeps the app and project windows alive.
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(HIDDEN_LAUNCHER), true));
        ctx.send_viewport_cmd_to(
            egui::ViewportId::ROOT,
            egui::ViewportCommand::Visible(false),
        );
        self.path.clear();
        self.error = None;
        self.recents.retain(|other| other != &root);
        self.recents.insert(0, root);
        self.recents.truncate(20);
        self.publish_recents(ctx);
        if let Err(error) = self.save_history() {
            self.error = Some(format!("Couldn’t save recent projects. {error}"));
        }
    }

    fn start_open_project(&mut self, path: PathBuf, source: egui::ViewportId, ctx: &egui::Context) {
        if self.focus_project_window(&path, ctx) {
            self.remember_open_project(path, ctx);
            return;
        }
        if self.opening.is_some() {
            self.project_open_error(
                source,
                "Another project is opening. Try again when it finishes.".into(),
                ctx,
            );
            return;
        }

        let (sender, result) = mpsc::channel();
        let worker_path = path.clone();
        let worker_ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("sill-open-project".into())
            .spawn(move || {
                let opened = Project::open(&worker_path).map(Workspace::open_project);
                let _ = sender.send(opened);
                worker_ctx.request_repaint_of(egui::ViewportId::ROOT);
            }) {
            Ok(_) => {
                self.opening = Some(ProjectOpening {
                    path,
                    source,
                    result,
                })
            }
            Err(error) => self.project_open_error(
                source,
                format!("Couldn’t open {}. {error}", path.display()),
                ctx,
            ),
        }
    }

    fn poll_open_project(&mut self, ctx: &egui::Context) {
        let Some(opening) = self.opening.take() else {
            return;
        };
        if !self
            .workspaces
            .iter()
            .any(|work| work.viewport_id() == opening.source)
        {
            return;
        }
        let result = match opening.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                self.opening = Some(opening);
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(io::Error::other("The project opening task stopped."))
            }
        };
        match result {
            Ok(workspace) => {
                self.finish_open_project(workspace.project.root.clone(), || workspace, ctx);
            }
            Err(error) => self.project_open_error(
                opening.source,
                format!("Couldn’t open {}. {error}", opening.path.display()),
                ctx,
            ),
        }
    }

    fn project_open_error(&mut self, source: egui::ViewportId, error: String, ctx: &egui::Context) {
        if let Some(workspace) = self
            .workspaces
            .iter_mut()
            .find(|work| work.viewport_id() == source)
        {
            workspace.show_project_open_error(error);
            ctx.request_repaint_of(source);
        }
    }

    fn process_project_requests(&mut self, ctx: &egui::Context) {
        let requests = ctx.data_mut(|data| {
            std::mem::take(
                data.get_temp_mut_or_default::<Vec<ProjectRequest>>(egui::Id::new(
                    PROJECT_REQUESTS,
                )),
            )
        });
        if self.allow_quit || self.quit_confirmation {
            return;
        }
        self.poll_open_project(ctx);
        for request in requests {
            match request {
                ProjectRequest::Open(path) => self.open_project(&path, ctx),
                ProjectRequest::OpenRecent { path, source } => {
                    if self
                        .workspaces
                        .iter()
                        .any(|work| work.viewport_id() == source)
                    {
                        self.start_open_project(path, source, ctx);
                    }
                }
                ProjectRequest::Close {
                    source,
                    include_source,
                } => {
                    let targets = self
                        .workspaces
                        .iter()
                        .map(Workspace::viewport_id)
                        .filter(|id| include_source || *id != source)
                        .collect::<Vec<_>>();
                    for id in targets {
                        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Close);
                    }
                }
                ProjectRequest::Cycle { source, forwards } => {
                    if self.workspaces.len() > 1
                        && let Some(index) = self
                            .workspaces
                            .iter()
                            .position(|workspace| workspace.viewport_id() == source)
                    {
                        let count = self.workspaces.len();
                        let next = if forwards {
                            (index + 1) % count
                        } else {
                            (index + count - 1) % count
                        };
                        ctx.send_viewport_cmd_to(
                            self.workspaces[next].viewport_id(),
                            egui::ViewportCommand::Focus,
                        );
                    }
                }
            }
        }
    }

    fn publish_recents(&self, ctx: &egui::Context) {
        let recents = Arc::<[PathBuf]>::from(self.recents.as_slice());
        ctx.data_mut(|data| data.insert_temp(egui::Id::new(RECENT_PROJECTS), recents));
    }

    fn save_history(&self) -> std::io::Result<()> {
        let Some(path) = &self.history_file else {
            return Ok(());
        };
        let parent = path.parent().expect("history always lives in a directory");
        fs::create_dir_all(parent)?;
        let file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(file.as_file(), &self.recents)?;
        file.persist(path)?;
        Ok(())
    }

    fn projects_ui(&mut self, ctx: &egui::Context) {
        let colors = theme::colors(ctx);
        let mut open = None;
        let mut forget = None;
        let width = ctx.content_rect().width();
        egui::TopBottomPanel::top("projects-toolbar")
            .exact_height(theme::TOOLBAR_HEIGHT)
            .frame(theme::toolbar_frame(ctx))
            .show(ctx, launcher_brand);
        if width >= SPLIT_LAUNCHER_WIDTH {
            egui::SidePanel::left("recent-projects-sidebar")
                .resizable(false)
                .exact_width((width * 0.37).clamp(250.0, 320.0))
                .frame(tool_window_frame(ctx))
                .show(ctx, |ui| {
                    tool_window_header(ui, |ui| tool_window_title(ui, "Recent Projects"));
                    self.recent_projects(ui, &mut open, &mut forget);
                });
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(colors.canvas)
                        .inner_margin(egui::Margin::same(20)),
                )
                .show(ctx, |ui| {
                    let panel_width = ui.available_width().min(430.0);
                    let top = ((ui.available_height() - 195.0) * 0.32).max(0.0);
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add_space(top);
                        ui.vertical_centered(|ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(panel_width, 0.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_width(panel_width);
                                    self.open_project_form(ui, ctx, &mut open);
                                },
                            );
                        });
                    });
                });
        } else {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(colors.canvas)
                        .inner_margin(egui::Margin::same(theme::PANEL_INSET)),
                )
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        self.open_project_form(ui, ctx, &mut open);
                        ui.add_space(theme::CONTROL_GAP);
                        tool_window_header(ui, |ui| tool_window_title(ui, "Recent Projects"));
                        self.recent_project_rows(ui, &mut open, &mut forget);
                    });
                });
        }

        if let Some(path) = forget {
            self.recents.retain(|item| item != &path);
            self.publish_recents(ctx);
            if let Err(error) = self.save_history() {
                self.error = Some(format!("Couldn’t save recent projects. {error}"));
            }
        }
        if let Some(path) = open {
            self.open_project(&path, ctx);
        }
    }

    fn open_project_form(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        open: &mut Option<PathBuf>,
    ) {
        let colors = theme::colors(ctx);
        let has_drop = ui.input(|input| !input.raw.hovered_files.is_empty());
        egui::Frame::new()
            .fill(colors.panel)
            .stroke(egui::Stroke::new(
                1.0_f32,
                if has_drop { colors.accent } else { colors.line },
            ))
            .inner_margin(egui::Margin::same(20))
            .corner_radius(6)
            .show(ui, |ui| {
                ui.take_available_width();
                dialog::heading(
                    ui,
                    if has_drop {
                        "Drop your project folder"
                    } else {
                        "Open a Project"
                    },
                );

                #[cfg(target_os = "macos")]
                ui.label(RichText::new("Browse for a folder or drop it here.").color(colors.muted));
                #[cfg(not(target_os = "macos"))]
                ui.label(
                    RichText::new("Drop a folder here or enter its path.").color(colors.muted),
                );

                #[cfg(target_os = "macos")]
                {
                    if theme::primary_action(ui, self.picker.is_none(), "Open Folder…").clicked()
                    {
                        self.picker = pick_path(ctx, true);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                let _ = ctx;

                ui.add_space(4.0);
                ui.separator();
                let label = ui.label("Project path");
                ui.horizontal(|ui| {
                    let field_width = (ui.available_width()
                        - theme::ACTION_MIN_WIDTH
                        - ui.spacing().item_spacing.x)
                        .max(0.0);
                    let typed = project_path_input(&mut self.path, field_width)
                        .show(ui)
                        .response
                        .labelled_by(label.id);
                    let pressed_enter = typed.lost_focus()
                        && ui.input_mut(|input| {
                            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                        });
                    let has_path = !self.path.trim().is_empty();
                    if (ui
                        .add_enabled(has_path, theme::action_button("Open"))
                        .clicked()
                        || pressed_enter)
                        && has_path
                    {
                        *open = Some(expand_path(self.path.trim()));
                    }
                });
                if let Some(error) = &self.error {
                    ui.colored_label(colors.error, error);
                }
            });
    }

    fn recent_projects(
        &mut self,
        ui: &mut egui::Ui,
        open: &mut Option<PathBuf>,
        forget: &mut Option<PathBuf>,
    ) {
        egui::ScrollArea::vertical()
            .id_salt("recent-projects")
            .auto_shrink([false, false])
            .show(ui, |ui| self.recent_project_rows(ui, open, forget));
    }

    fn recent_project_rows(
        &mut self,
        ui: &mut egui::Ui,
        open: &mut Option<PathBuf>,
        forget: &mut Option<PathBuf>,
    ) {
        let colors = theme::colors(ui.ctx());
        if self.recents.is_empty() {
            ui.label(RichText::new("Opened folders will appear here.").color(colors.muted));
            return;
        }

        let home = dirs::home_dir();
        for path in &self.recents {
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            let is_open = self
                .workspaces
                .iter()
                .any(|work| &work.project.root == path);
            let path_label = recent_project_path(path, home.as_deref());
            let removed = ui
                .push_id(path, |ui| {
                    let (rect, row) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 46.0),
                        egui::Sense::click(),
                    );
                    row.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name.as_ref())
                    });
                    if is_open || row.hovered() || row.has_focus() {
                        ui.painter().rect_filled(
                            rect,
                            4,
                            if is_open { colors.active } else { colors.hover },
                        );
                    }
                    if row.has_focus() {
                        ui.painter().rect_stroke(
                            rect,
                            4,
                            egui::Stroke::new(1.0_f32, colors.accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let right = rect.right() - 8.0;
                    let remove_rect = egui::Rect::from_center_size(
                        egui::pos2(right - 9.0, rect.center().y),
                        egui::vec2(20.0, 24.0),
                    );
                    let badge_pos = egui::pos2(rect.left() + 8.0, rect.center().y - 16.0);
                    let mut badge_ui = ui.new_child(egui::UiBuilder::new().max_rect(
                        egui::Rect::from_min_size(badge_pos, egui::Vec2::splat(32.0)),
                    ));
                    self.artwork.badge(&mut badge_ui, path, &name, 32.0);
                    let title_left = badge_pos.x + 43.0;
                    let title_right = remove_rect.left() - if is_open { 46.0 } else { 6.0 };
                    let title_width = (title_right - title_left).max(0.0);
                    let mut details = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(egui::Rect::from_min_size(
                                egui::pos2(title_left, rect.top() + 8.0),
                                egui::vec2(title_width, 33.0),
                            ))
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    details.spacing_mut().item_spacing.y = 1.0;
                    details.add(
                        egui::Label::new(RichText::new(name.as_ref()).strong().color(colors.text))
                            .truncate()
                            .selectable(false),
                    );
                    details.add(
                        egui::Label::new(
                            RichText::new(path_label.as_str())
                                .small()
                                .color(colors.muted),
                        )
                        .truncate()
                        .selectable(false),
                    );
                    if is_open {
                        ui.painter().circle_filled(
                            egui::pos2(remove_rect.left() - 40.0, rect.center().y),
                            2.5,
                            colors.accent,
                        );
                        ui.place(
                            egui::Rect::from_min_size(
                                egui::pos2(remove_rect.left() - 34.0, rect.center().y - 7.0),
                                egui::vec2(31.0, 14.0),
                            ),
                            egui::Label::new(RichText::new("Open").small().color(colors.accent))
                                .selectable(false),
                        );
                    }
                    let remove = ui
                        .place(remove_rect, quiet_button("×").small())
                        .on_hover_text("Remove from recent projects");
                    remove.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            format!("Remove {name} from recent projects"),
                        )
                    });
                    let row = row.on_hover_text(path.display().to_string());
                    if row.clicked() && !remove.clicked() {
                        *open = Some(path.clone());
                    }
                    theme::context_menu(&row).show(|ui| {
                        if ui
                            .button(if is_open {
                                "Switch to Project"
                            } else {
                                "Open Project"
                            })
                            .clicked()
                        {
                            *open = Some(path.clone());
                            ui.close();
                        }
                        if ui.button("Copy Project Path").clicked() {
                            ui.ctx().copy_text(path.to_string_lossy().into_owned());
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Remove from Recent Projects").clicked() {
                            *forget = Some(path.clone());
                            ui.close();
                        }
                    });
                    remove.clicked()
                })
                .inner;
            if removed {
                *forget = Some(path.clone());
            }
            ui.add_space(2.0);
        }
    }

    fn show_quit_confirmation(&mut self, ctx: &egui::Context, quit_requested: bool) {
        if (quit_requested || ctx.input(|input| input.viewport().close_requested()))
            && !self.allow_quit
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self
                .workspaces
                .iter()
                .any(Workspace::needs_close_confirmation)
            {
                if !self.quit_confirmation {
                    show_projects(ctx);
                }
                self.quit_confirmation = true;
            } else {
                self.allow_quit = true;
            }
        }
        if self.allow_quit {
            if !self.quit_snapshot_started {
                for workspace in &mut self.workspaces {
                    workspace.begin_persisting_session();
                }
                self.quit_snapshot_started = true;
            }
            let mut ready = !appearance_settings::persisting(ctx);
            for workspace in &mut self.workspaces {
                ready &= workspace.session_persisted(ctx);
            }
            if ready {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        if !self.quit_confirmation {
            return;
        }
        let project_operation = self
            .workspaces
            .iter()
            .any(Workspace::project_operation_pending);
        if self.saving_to_quit {
            ctx.request_repaint_after(std::time::Duration::from_millis(40));
        }
        if self.saving_to_quit && !project_operation {
            self.saving_to_quit = false;
            if let Some(workspace) = self.workspaces.iter().find(|work| work.unsaved_edits()) {
                self.error = Some(format!(
                    "{} still has unsaved files. Cancel and review them before quitting.",
                    workspace.project.name
                ));
            } else {
                self.allow_quit = true;
                ctx.request_repaint();
                return;
            }
        }
        let colors = theme::colors(ctx);
        let response = dialog::show(ctx, egui::Id::new("quit-sill"), 480.0, |ui| {
            dialog::heading(ui, "Quit Sill?");
            ui.label("Open projects have unsaved edits, active tasks, or terminal sessions.");
            if let Some(error) = &self.error {
                ui.colored_label(colors.error, error);
            }
            if project_operation {
                ui.label("A project file operation is still in progress.");
            }
            dialog::footer(ui, |ui| {
                if theme::primary_action(ui, !project_operation, "Save and Quit").clicked() {
                    self.error = None;
                    for workspace in &mut self.workspaces {
                        if let Err(error) = workspace.save_with_tools(ctx, true) {
                            self.error =
                                Some(format!("Couldn’t save {}. {error}", workspace.project.name));
                            break;
                        }
                    }
                    self.saving_to_quit = self.error.is_none();
                    ctx.request_repaint();
                }
                if ui.add(theme::action_button("Cancel")).clicked() {
                    self.quit_confirmation = false;
                    self.saving_to_quit = false;
                }
                if ui
                    .add_enabled(
                        !project_operation,
                        theme::action_button("Discard Edits and Quit"),
                    )
                    .clicked()
                {
                    self.allow_quit = true;
                }
            });
        });
        if response.should_close() {
            self.quit_confirmation = false;
            self.saving_to_quit = false;
        }
        if self.allow_quit {
            ctx.request_repaint();
        }
    }
}

impl eframe::App for Sill {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        self.display_refresh.refresh_if_needed(ctx);

        #[cfg(target_os = "macos")]
        use crate::workspace::native_menu::{self, AppAction};
        #[cfg(target_os = "macos")]
        let menu_action = native_menu::take_app_action();
        #[cfg(target_os = "macos")]
        let quit_requested = matches!(menu_action, Some(AppAction::Quit));
        #[cfg(not(target_os = "macos"))]
        let quit_requested = false;
        #[cfg(target_os = "macos")]
        if let Some(receiver) = &self.picker {
            match receiver.try_recv() {
                Ok(path) => {
                    self.picker = None;
                    if let Some(path) = path {
                        self.open_project(&path, ctx);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.picker = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => (),
            }
        }

        let dropped = ctx.input(|input| input.raw.dropped_files.clone());
        for path in dropped.into_iter().filter_map(|file| file.path) {
            self.open_project(&path, ctx);
        }
        #[cfg(target_os = "macos")]
        if self.picker.is_none()
            && (matches!(menu_action, Some(AppAction::Open))
                || ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::O)))
        {
            self.picker = pick_path(ctx, true);
        }
        #[cfg(not(target_os = "macos"))]
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::O)) {
            ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(FOLDER_PATH_ID)));
        }
        appearance_settings::observe_zoom(ctx);
        let appearance = appearance_settings::preferences(ctx);
        let (colors, style) =
            self.launcher_style
                .resolve(ctx, appearance.theme, appearance.high_contrast);
        theme::with_workspace_style(ctx, colors, style, || {
            appearance.apply_launcher_style(ctx);
            if self.workspaces.is_empty()
                || self.quit_confirmation
                || !ctx.data(|d| {
                    d.get_temp::<bool>(egui::Id::new(HIDDEN_LAUNCHER))
                        .unwrap_or(false)
                })
            {
                self.projects_ui(ctx);
            }
            self.show_quit_confirmation(ctx, quit_requested);
        });
        if self.allow_quit {
            return;
        }
        let allow_autosave = !self.quit_confirmation;
        let artwork = &mut self.artwork;
        let gestures = &self.gestures;
        if ctx.input(|input| input.viewport().focused.unwrap_or(input.focused)) {
            gestures.take();
        }
        let previous_count = self.workspaces.len();
        let mut git_projects = Vec::new();
        self.workspaces.retain_mut(|workspace| {
            let id = workspace.viewport_id();
            let builder = egui::ViewportBuilder::default()
                .with_title(format!("{} — Sill", workspace.project.name))
                .with_inner_size([1130.0, 750.0])
                .with_min_inner_size([710.0, 450.0]);
            #[cfg(target_os = "macos")]
            let builder = builder
                .with_fullsize_content_view(true)
                .with_title_shown(false)
                .with_titlebar_shown(false);
            #[cfg(all(target_os = "macos", feature = "renderer-bench"))]
            let builder = if ctx.plugin_opt::<renderer_bench::BenchInput>().is_some() {
                builder.with_active(false)
            } else {
                builder
            };
            #[cfg(target_os = "macos")]
            let existing_windows = workspace.window_controls.windows_before_creation();
            let closed = ctx.show_viewport_immediate(id, builder, |ctx, _| {
                #[cfg(target_os = "macos")]
                if let Some(existing_windows) = &existing_windows {
                    workspace.window_controls.attach(existing_windows);
                }
                if ctx.input(|input| input.viewport().focused.unwrap_or(input.focused))
                    && let Some(gesture) = gestures.take()
                {
                    workspace.modifier_gesture(gesture, ctx);
                }
                if previous_count > 1 && allow_autosave && workspace.defer_inactive_frame(ctx) {
                    eframe::retain_immediate_viewport(ctx);
                    return false;
                }
                let closed = workspace.ui(ctx, artwork);
                if closed {
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                } else {
                    workspace.autosave_on_blur(ctx, allow_autosave);
                }
                closed
            });
            if !closed {
                git_projects.extend(workspace.take_git_project());
            }
            !closed
        });
        if self.workspaces.len() != previous_count {
            self.publish_project_roots(ctx);
        }
        if !self.allow_quit && !self.quit_confirmation {
            for path in git_projects {
                self.open_project(&path, ctx);
            }
        }
        self.process_project_requests(ctx);
        if previous_count > 0 && self.workspaces.is_empty() && !self.allow_quit {
            show_projects(ctx);
        }
    }
}

pub(crate) fn has_open_project_in(ctx: &egui::Context, directory: &Path) -> bool {
    ctx.data(|data| {
        data.get_temp::<std::sync::Arc<Vec<PathBuf>>>(egui::Id::new("open-project-roots"))
            .is_some_and(|roots| roots.iter().any(|root| root.starts_with(directory)))
    })
}

/// Overlapping project windows have independent tabs and recovery journals.
pub(crate) fn other_project_for_entry(
    ctx: &egui::Context,
    current: &Path,
    entry: &Path,
) -> Option<PathBuf> {
    ctx.data(|data| {
        data.get_temp::<Arc<Vec<PathBuf>>>(egui::Id::new("open-project-roots"))?
            .iter()
            .find(|root| {
                root.as_path() != current && (root.starts_with(entry) || entry.starts_with(root))
            })
            .cloned()
    })
}

fn project_path_input(path: &mut String, width: f32) -> egui::TextEdit<'_> {
    theme::text_field(path)
        .id(egui::Id::new(FOLDER_PATH_ID))
        .hint_text("/path/to/project")
        .desired_width((width - theme::INPUT_MARGIN.sum().x).max(0.0))
}

#[cfg(target_os = "macos")]
pub fn pick_path(
    ctx: &egui::Context,
    directories: bool,
) -> Option<std::sync::mpsc::Receiver<Option<PathBuf>>> {
    pick_path_in(ctx, directories, None, false)
}

#[cfg(target_os = "macos")]
pub(crate) fn pick_path_in(
    ctx: &egui::Context,
    directories: bool,
    directory: Option<&Path>,
    show_hidden: bool,
) -> Option<std::sync::mpsc::Receiver<Option<PathBuf>>> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::{NSString, NSURL};

    let panel = NSOpenPanel::openPanel(MainThreadMarker::new()?);
    panel.setCanChooseDirectories(directories);
    panel.setCanChooseFiles(!directories);
    if show_hidden {
        panel.setShowsHiddenFiles(true);
    }
    if let Some(directory) = directory.and_then(Path::to_str) {
        let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(directory), true);
        panel.setDirectoryURL(Some(&url));
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    let callback_panel = panel.clone();
    let viewport = ctx.viewport_id();
    let ctx = ctx.clone();
    let callback = block2::RcBlock::new(move |response| {
        let path = if response == NSModalResponseOK {
            callback_panel.URL().and_then(|url| url.to_file_path())
        } else {
            None
        };
        let _ = sender.send(path);
        ctx.request_repaint_of(viewport);
    });
    panel.beginWithCompletionHandler(&callback);
    Some(receiver)
}

fn launcher_brand(ui: &mut egui::Ui) {
    let colors = theme::colors(ui.ctx());
    ui.horizontal(|ui| {
        let (square, _) = ui.allocate_exact_size(
            egui::Vec2::splat(theme::CONTROL_HEIGHT),
            egui::Sense::hover(),
        );
        let painter = ui.painter();
        painter.rect_filled(square, 5, colors.active);
        let base = square.left_bottom() + egui::vec2(5.5, -6.5);
        let peak = base + egui::vec2(6.0, -11.0);
        let end = peak + egui::vec2(8.0, 0.0);
        painter.add(egui::Shape::line(
            vec![end, peak, base, base + egui::vec2(14.0, 0.0)],
            egui::Stroke::new(1.7_f32, colors.accent),
        ));
        ui.label(RichText::new("Sill").size(15.0).strong().color(colors.text));
        ui.separator();
        ui.label(RichText::new("Projects").color(colors.muted));
    });
}

pub(crate) fn expand_path(path: &str) -> PathBuf {
    if path == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(path));
    }
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn button_position(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
        let bounds = output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.role() == egui::accesskit::Role::Button && node.label() == Some(label))
                    .then(|| node.bounds())
                    .flatten()
            })
            .unwrap_or_else(|| panic!("Missing button: {label}"));
        egui::pos2(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        )
    }

    #[test]
    fn project_path_text_is_vertically_centered() {
        let ctx = egui::Context::default();
        apply_style(&ctx);
        let mut path = String::from("/Users/example/Example Project");

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let field = project_path_input(&mut path, 250.0).show(ui);
                let text_center = field.galley_pos.y + field.galley.size().y / 2.0;
                assert!((text_center - field.response.rect.center().y).abs() <= 1.0);
                assert!((field.response.rect.height() - theme::CONTROL_HEIGHT).abs() <= 1.0);
            });
        });
    }

    #[test]
    fn recent_project_buttons_open_and_remove_separately_at_both_widths() -> std::io::Result<()> {
        let parent = tempfile::tempdir()?;
        let project = parent.path().join("Sample workspace");
        fs::create_dir(&project)?;
        let project = project.canonicalize()?;

        for width in [510.0, 840.0] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            apply_style(&ctx);
            let mut app = Sill {
                workspaces: Vec::new(),
                opening: None,
                recents: vec![project.clone()],
                artwork: ArtworkCache::default(),
                launcher_style: theme::WorkspaceStyle::default(),
                history_file: None,
                path: String::new(),
                error: None,
                quit_confirmation: false,
                allow_quit: false,
                quit_snapshot_started: false,
                saving_to_quit: false,
                gestures: GestureEvents::default(),
                #[cfg(target_os = "macos")]
                display_refresh: Default::default(),
                #[cfg(target_os = "macos")]
                picker: None,
            };
            let render = |app: &mut Sill, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 510.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| app.projects_ui(ctx),
                )
            };
            let click = |app: &mut Sill, pos, button| {
                [true, false]
                    .into_iter()
                    .map(|pressed| {
                        render(
                            app,
                            vec![
                                egui::Event::PointerMoved(pos),
                                egui::Event::PointerButton {
                                    pos,
                                    button,
                                    pressed,
                                    modifiers: egui::Modifiers::NONE,
                                },
                            ],
                        )
                    })
                    .last()
                    .unwrap()
            };

            let first = render(&mut app, Vec::new());
            let project_row = button_position(&first, "Sample workspace");
            click(&mut app, project_row, egui::PointerButton::Secondary);
            assert!(app.workspaces.is_empty());
            let menu = render(&mut app, Vec::new());
            let copied = click(
                &mut app,
                button_position(&menu, "Copy Project Path"),
                egui::PointerButton::Primary,
            );
            assert!(
                copied
                    .platform_output
                    .commands
                    .contains(&egui::OutputCommand::CopyText(
                        project.to_string_lossy().into_owned(),
                    ))
            );

            let after_menu = render(&mut app, Vec::new());
            assert!(!egui::Popup::is_any_open(&ctx));
            let opened = click(
                &mut app,
                button_position(&after_menu, "Sample workspace"),
                egui::PointerButton::Primary,
            );
            assert_eq!(app.workspaces.len(), 1, "launcher width {width}");
            assert_eq!(app.workspaces[0].project.root, project);
            assert!(
                opened.viewport_output[&egui::ViewportId::ROOT]
                    .commands
                    .contains(&egui::ViewportCommand::Visible(false))
            );

            let shown = ctx.run(egui::RawInput::default(), show_projects);
            assert_eq!(
                shown.viewport_output[&egui::ViewportId::ROOT].commands,
                [
                    egui::ViewportCommand::Visible(true),
                    egui::ViewportCommand::Focus
                ]
            );

            let second = render(&mut app, Vec::new());
            let switched = click(
                &mut app,
                button_position(&second, "Sample workspace"),
                egui::PointerButton::Primary,
            );
            assert_eq!(app.workspaces.len(), 1);
            assert!(
                switched.viewport_output[&egui::ViewportId::ROOT]
                    .commands
                    .contains(&egui::ViewportCommand::Visible(false))
            );
            let third = render(&mut app, Vec::new());
            click(
                &mut app,
                button_position(&third, "Remove Sample workspace from recent projects"),
                egui::PointerButton::Primary,
            );
            assert!(app.recents.is_empty());
            assert_eq!(app.workspaces.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn project_dropdown_opens_a_recent_project_and_refocuses_it_on_repeat() -> io::Result<()> {
        let parent = tempfile::tempdir()?;
        let current = parent.path().join("Current workspace");
        let recent = parent.path().join("client/Recent workspace");
        let other = parent.path().join("personal/Recent workspace");
        fs::create_dir(&current)?;
        fs::create_dir_all(&recent)?;
        fs::create_dir_all(&other)?;
        let recent = recent.canonicalize()?;
        let other = other.canonicalize()?;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        apply_style(&ctx);
        let mut app = Sill::with_history(&ctx, None);
        app.recents = vec![other.clone(), recent.clone()];
        app.recents
            .extend((1..=17).map(|number| parent.path().join(format!("Other workspace {number}"))));
        app.open_project(&current, &ctx);
        let source = app.workspaces[0].viewport_id();
        let height = std::cell::Cell::new(650.0);
        let render = |app: &mut Sill, events| {
            let mut input = egui::RawInput {
                viewport_id: source,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(710.0, height.get()),
                )),
                events,
                ..Default::default()
            };
            input
                .viewports
                .insert(source, egui::ViewportInfo::default());
            ctx.run(input, |ctx| {
                app.workspaces[0].ui(ctx, &mut app.artwork);
                app.process_project_requests(ctx);
            })
        };
        let click = |app: &mut Sill, pos| {
            let mut output = egui::FullOutput::default();
            for pressed in [true, false] {
                output = render(
                    app,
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
            output
        };
        let select_recent = |app: &mut Sill| {
            let output = render(app, Vec::new());
            click(
                app,
                button_position(&output, "Project menu for Current workspace"),
            );
            let menu = render(app, Vec::new());
            assert!(button_position(&menu, "Save All").y < height.get());
            let label = |path: &Path| {
                format!(
                    "Recent workspace\n{}",
                    recent_project_path(path, dirs::home_dir().as_deref())
                )
            };
            if app.workspaces.len() == 1 {
                for path in [&other, &recent] {
                    let expected = label(path);
                    assert!(menu.shapes.iter().any(|shape| matches!(&shape.shape,
                        egui::Shape::Text(text) if text.galley.text() == expected && !text.galley.elided
                    )));
                }
            }
            click(app, button_position(&menu, &label(&recent)))
        };

        select_recent(&mut app);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.opening.is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
            render(&mut app, Vec::new());
        }
        assert_eq!(app.workspaces.len(), 2);
        assert_eq!(app.workspaces[0].viewport_id(), source);
        assert_eq!(app.workspaces[1].project.root, recent);
        assert_eq!(recent_projects(&ctx)[0], recent);

        height.set(450.0);
        let switched = select_recent(&mut app);
        assert_eq!(app.workspaces.len(), 2);
        assert!(
            switched.viewport_output[&app.workspaces[1].viewport_id()]
                .commands
                .contains(&egui::ViewportCommand::Focus)
        );
        Ok(())
    }
}
