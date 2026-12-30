use super::{Dock, Workspace, WorkspaceAction};
use crate::{
    app::{self, ProjectRequest},
    editor::{Decoration, EditorAction, Split},
    lsp::Position,
    theme::{self, dialog},
};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
};

#[derive(Clone, Copy)]
pub(super) enum Action {
    Zoom,
    Menu,
    Toolbar,
    ClassicToolbar,
    NavToggle,
    NavTop,
    NavStatus,
    NavHide,
    NavMembers,
    ToolBars,
    Status,
    StatusText,
    Decoration(Decoration),
    Layouts,
    Restore,
    Save,
    SaveAs,
    HideSide,
    HideBottom,
    MaximizeDock,
    NavigateBar,
    FilePath,
    OpenUri(bool),
    Occurrence(bool),
    EmmetPoint(bool),
    Regions,
    ToggleChanged,
    Stretch(Split, bool),
    SplitOrientation,
    MaximizeSplit,
    TabOptions,
    CloseReadonly,
    Notifications,
    CloseNotification(bool),
    CycleProject(bool),
    BuiltinDisplay,
    MergeWindows,
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
        ("Zoom IDE…", Self::Zoom),
        ("Toggle Main Menu", Self::Menu),
        ("Toggle Workspace Toolbar", Self::Toolbar),
        ("Toggle Classic Toolbar", Self::ClassicToolbar),
        ("Toggle Navigation Bar", Self::NavToggle),
        ("Move Navigation Bar to Top", Self::NavTop),
        ("Move Navigation Bar to Status Bar", Self::NavStatus),
        ("Hide Navigation Bar", Self::NavHide),
        ("Toggle Navigation Bar Members", Self::NavMembers),
        ("Toggle Tool Window Bars", Self::ToolBars),
        ("Toggle Status Bar", Self::Status),
        ("Toggle Status Text", Self::StatusText),
        (
            "Show Whitespaces",
            Self::Decoration(Decoration::Whitespaces),
        ),
        (
            "Show Line Numbers",
            Self::Decoration(Decoration::LineNumbers),
        ),
        (
            "Show Gutter Icons",
            Self::Decoration(Decoration::GutterIcons),
        ),
        (
            "Show Indent Guides",
            Self::Decoration(Decoration::IndentGuides),
        ),
        (
            "Toggle Rainbow Brackets",
            Self::Decoration(Decoration::Rainbow),
        ),
        (
            "Show Breadcrumbs",
            Self::Decoration(Decoration::Breadcrumbs),
        ),
        (
            "Highlight Only Current Declaration",
            Self::Decoration(Decoration::Declaration),
        ),
        ("Tool Window Layout List…", Self::Layouts),
        ("Restore Current Layout", Self::Restore),
        ("Save Changes in Current Layout", Self::Save),
        ("Save Current Layout as New…", Self::SaveAs),
        ("Hide Side Tool Windows", Self::HideSide),
        ("Hide Bottom Tool Windows", Self::HideBottom),
        ("Maximize Tool Window", Self::MaximizeDock),
        ("Jump to Navigation Bar", Self::NavigateBar),
        ("Show Active File Path…", Self::FilePath),
        ("Open File URI", Self::OpenUri(true)),
        ("Open URL", Self::OpenUri(false)),
        ("Previous Result Occurrence", Self::Occurrence(true)),
        ("Next Result Occurrence", Self::Occurrence(false)),
        ("Next Emmet Edit Point", Self::EmmetPoint(false)),
        ("Previous Emmet Edit Point", Self::EmmetPoint(true)),
        ("Custom Folding Regions…", Self::Regions),
        ("Toggle Changed Only Files", Self::ToggleChanged),
        ("Stretch Editor to Top", Self::Stretch(Split::Below, true)),
        ("Stretch Editor to Left", Self::Stretch(Split::Right, true)),
        (
            "Stretch Editor to Bottom",
            Self::Stretch(Split::Below, false),
        ),
        (
            "Stretch Editor to Right",
            Self::Stretch(Split::Right, false),
        ),
        ("Change Splitter Orientation", Self::SplitOrientation),
        ("Maximize Editor in Split", Self::MaximizeSplit),
        ("Configure Editor Tabs…", Self::TabOptions),
        ("Close All Read-Only Tabs", Self::CloseReadonly),
        ("Show Notifications", Self::Notifications),
        ("Close First Notification", Self::CloseNotification(false)),
        ("Close All Notifications", Self::CloseNotification(true)),
        ("Next Project Window", Self::CycleProject(true)),
        ("Previous Project Window", Self::CycleProject(false)),
        ("Move to Built-in Display", Self::BuiltinDisplay),
        ("Merge All Project Windows", Self::MergeWindows),
    ];
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
enum NavBar {
    #[default]
    Hidden,
    Top,
    Status,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Chrome {
    menu: bool,
    toolbar: bool,
    classic: bool,
    rail: bool,
    status: bool,
    status_text: bool,
    navigation: NavBar,
    members: bool,
}

impl Default for Chrome {
    fn default() -> Self {
        Self {
            menu: true,
            toolbar: true,
            classic: false,
            rail: true,
            status: true,
            status_text: true,
            navigation: NavBar::Hidden,
            members: true,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preferences {
    layouts: BTreeMap<String, Layout>,
    current_layout: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            layouts: BTreeMap::new(),
            current_layout: "Default".into(),
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Layout {
    project: bool,
    dock: Option<Dock>,
    dock_height: Option<f32>,
    #[serde(default)]
    dock_heights: [Option<f32>; 9],
    #[serde(default)]
    side_widths: [Option<f32>; 3],
    dock_maximized: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            project: true,
            dock: None,
            dock_height: None,
            dock_heights: [None; 9],
            side_widths: [None; 3],
            dock_maximized: false,
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) prefs: Preferences,
    pub(super) chrome: Chrome,
    pub(super) dock_maximized: bool,
    dialog: Option<Dialog>,
    focus_navigation: bool,
    pub(super) edited_only: bool,
    read_only: Option<Receiver<Vec<PathBuf>>>,
}

enum Dialog {
    Layouts,
    SaveAs(String),
    FilePath(PathBuf),
    Regions {
        path: PathBuf,
        revision: u64,
        labels: Vec<(usize, String)>,
    },
}

impl State {
    pub(super) fn preferences(&self) -> Preferences {
        self.prefs.clone()
    }
    pub(super) fn load_preferences(&mut self, mut prefs: Preferences) {
        while prefs.layouts.len() > 24 {
            prefs.layouts.pop_last();
        }
        self.prefs = prefs;
    }

    pub(super) fn toolbar(&self) -> bool {
        self.chrome.toolbar
    }
    pub(super) fn classic(&self) -> bool {
        self.chrome.classic
    }
    pub(super) fn status(&self) -> bool {
        self.chrome.status
    }
    pub(super) fn status_text(&self) -> bool {
        self.chrome.status_text
    }
    pub(super) fn rail(&self) -> bool {
        self.chrome.rail
    }
}

impl Workspace {
    pub(super) fn window_menu_open(&self) -> bool {
        self.window_menu.dialog.is_some()
    }

    pub(super) fn window_menu_enabled(&self, action: Action) -> bool {
        match action {
            Action::Menu => !cfg!(target_os = "macos"),
            Action::MaximizeDock | Action::HideBottom => self.dock.is_some(),
            Action::BuiltinDisplay | Action::MergeWindows => cfg!(target_os = "macos"),
            Action::HideSide => self.show_project || self.language_tools.cargo_visible(),
            Action::FilePath | Action::Regions | Action::EmmetPoint(_) => {
                self.editor.active_path().is_some()
            }
            Action::OpenUri(file) => self.selected_link(file).is_some(),
            Action::Occurrence(previous) => {
                self.search.can_step_pinned(previous)
                    || self.editor.action_available(if previous {
                        EditorAction::FindPrevious
                    } else {
                        EditorAction::FindNext
                    })
            }
            Action::Stretch(split, _) => self.editor.split_orientation() == Some(split),
            Action::SplitOrientation | Action::MaximizeSplit => self.editor.is_split(),
            Action::CloseReadonly => {
                self.editor.active_path().is_some() && self.window_menu.read_only.is_none()
            }
            Action::CloseNotification(_) => !self.notifications.is_empty() || self.error.is_some(),
            _ => true,
        }
    }

    pub(super) fn run_window_menu(&mut self, action: Action, ctx: &egui::Context) {
        use NavBar::{Hidden, Status, Top};
        let chrome = self.window_menu.chrome;
        let display = self.editor.display_preferences();
        match action {
            Action::Zoom => self.open_preferences(super::preferences::Page::Interface, ctx),
            Action::Menu => self.window_menu.chrome.menu ^= true,
            Action::Toolbar => self.window_menu.chrome.toolbar ^= true,
            Action::ClassicToolbar => {
                self.window_menu.chrome.toolbar = true;
                self.window_menu.chrome.classic ^= true;
            }
            Action::NavToggle => {
                let mode = &mut self.window_menu.chrome.navigation;
                *mode = if *mode == Hidden { Top } else { Hidden };
            }
            Action::NavTop => self.window_menu.chrome.navigation = Top,
            Action::NavStatus => {
                self.window_menu.chrome.status = true;
                self.window_menu.chrome.navigation = Status;
            }
            Action::NavHide => self.window_menu.chrome.navigation = Hidden,
            Action::NavMembers => self.window_menu.chrome.members ^= true,
            Action::ToolBars => self.window_menu.chrome.rail ^= true,
            Action::Status => self.window_menu.chrome.status ^= true,
            Action::StatusText => self.window_menu.chrome.status_text ^= true,
            Action::Decoration(decoration) => self.editor.toggle_decoration(decoration),
            Action::Layouts => self.window_menu.dialog = Some(Dialog::Layouts),
            Action::Restore => {
                let name = self.window_menu.prefs.current_layout.clone();
                self.restore_window_layout(&name);
            }
            Action::Save => {
                let name = self.window_menu.prefs.current_layout.clone();
                let layout = self.capture_window_layout();
                self.window_menu.prefs.layouts.insert(name, layout);
                self.save_navigation_state();
            }
            Action::SaveAs => self.window_menu.dialog = Some(Dialog::SaveAs(String::new())),
            Action::HideSide => {
                self.show_project = false;
                self.language_tools.hide_cargo();
                self.editor.focus();
            }
            Action::HideBottom => self.hide_dock(),
            Action::MaximizeDock => self.window_menu.dock_maximized ^= true,
            Action::NavigateBar => {
                if self.window_menu.chrome.navigation == Hidden
                    || self.window_menu.chrome.navigation == Status
                        && !self.window_menu.chrome.status
                {
                    self.window_menu.chrome.navigation = Top;
                }
                self.window_menu.focus_navigation = true;
            }
            Action::FilePath => {
                if let Some(path) = self.editor.active_path() {
                    self.window_menu.dialog = Some(Dialog::FilePath(path.to_path_buf()));
                }
            }
            Action::OpenUri(file) => {
                if let Some(url) = self.selected_link(file) {
                    if file {
                        if let Ok(path) = url.to_file_path() {
                            let result = self.editor.open(&path);
                            self.record_error("Couldn’t open file URI", result);
                        }
                    } else {
                        ctx.open_url(egui::OpenUrl::new_tab(url.to_string()));
                    }
                }
            }
            Action::Occurrence(previous) => {
                if let Some((path, span)) = self.search.step_pinned(previous) {
                    self.open_search_result(&path, span);
                } else {
                    self.run_action(
                        WorkspaceAction::EditorTool(if previous {
                            EditorAction::FindPrevious
                        } else {
                            EditorAction::FindNext
                        }),
                        ctx,
                    );
                }
            }
            Action::EmmetPoint(previous) => {
                if let Some(doc) = self.editor.active_document()
                    && let Some(byte) = doc.selection.end.offset(&doc.text)
                    && let Some(next) = edit_point(&doc.text, byte, previous)
                {
                    self.editor.jump_to_line(Position::at(&doc.text, next));
                } else {
                    self.error = Some(
                        "There are no more empty tags or attributes in this direction.".into(),
                    );
                }
            }
            Action::Regions => {
                if let Some(doc) = self.editor.active_document() {
                    let labels = doc
                        .text
                        .lines()
                        .enumerate()
                        .filter_map(|(index, line)| {
                            let line = line.trim();
                            [
                                "// region",
                                "//region",
                                "#region",
                                "# region",
                                "<!-- #region",
                                "<!-- region",
                            ]
                            .iter()
                            .find_map(|prefix| line.strip_prefix(prefix))
                            .map(|name| {
                                (index, name.trim().trim_end_matches("-->").trim().to_owned())
                            })
                        })
                        .take(256)
                        .collect();
                    self.window_menu.dialog = Some(Dialog::Regions {
                        path: doc.path.clone(),
                        revision: doc.revision,
                        labels,
                    });
                }
            }
            Action::ToggleChanged => {
                self.window_menu.edited_only ^= true;
                self.editor
                    .open_recent_files_filtered(self.window_menu.edited_only);
            }
            Action::Stretch(axis, toward_first) => self.editor.stretch_split(axis, toward_first),
            Action::SplitOrientation => self.editor.change_split_orientation(),
            Action::MaximizeSplit => self.editor.toggle_maximized_pane(),
            Action::TabOptions => self.open_preferences(super::preferences::Page::Tabs, ctx),
            Action::CloseReadonly => self.scan_readonly_tabs(ctx),
            Action::Notifications => {
                self.open_preferences(super::preferences::Page::Notifications, ctx)
            }
            Action::CloseNotification(all) => {
                self.notifications.dismiss(all);
                self.error = None;
            }
            Action::BuiltinDisplay => {
                let result = app::move_project_to_builtin_display();
                self.record_error("Couldn’t move project window", result);
            }
            Action::MergeWindows => {
                let result = app::merge_project_windows();
                self.record_error("Couldn’t merge project windows", result);
            }
            Action::CycleProject(forwards) => {
                if app::open_project_count(ctx) > 1 {
                    app::request_project(
                        ctx,
                        ProjectRequest::Cycle {
                            source: self.viewport_id(),
                            forwards,
                        },
                    );
                } else {
                    self.error = Some("Open a second project to switch windows.".into());
                }
            }
        }
        if chrome != self.window_menu.chrome {
            super::appearance_settings::edit(ctx, |prefs| prefs.chrome = self.window_menu.chrome);
        }
        if display != self.editor.display_preferences() {
            self.save_editor_display(ctx);
        }
        ctx.request_repaint();
    }

    pub(super) fn workspace_menu_bar(&mut self, ctx: &egui::Context, enabled: bool, inset: f32) {
        if self.window_menu.chrome.menu {
            self.main_menu(ctx, enabled, inset);
        } else {
            egui::TopBottomPanel::top("workspace-show-menu")
                .frame(
                    egui::Frame::new()
                        .fill(ctx.style().visuals.code_bg_color)
                        .inner_margin(egui::Margin::symmetric(10, 4)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if inset > 0.0 {
                            ui.add_space(inset);
                        }
                        if ui
                            .add_enabled(enabled, theme::quiet_button("Show Menu"))
                            .clicked()
                        {
                            self.window_menu.chrome.menu = true;
                            super::appearance_settings::edit(ctx, |prefs| {
                                prefs.chrome = self.window_menu.chrome;
                            });
                        }
                    });
                });
        }
    }

    pub(super) fn workspace_navigation_bar(&mut self, ctx: &egui::Context) {
        if self.window_menu.chrome.navigation != NavBar::Top {
            return;
        }
        egui::TopBottomPanel::top("workspace-navigation")
            .frame(
                egui::Frame::new()
                    .fill(ctx.style().visuals.code_bg_color)
                    .inner_margin(egui::Margin::symmetric(10, 2)),
            )
            .show(ctx, |ui| self.render_workspace_path(ui));
    }

    pub(super) fn workspace_status_navigation(&mut self, ui: &mut egui::Ui) {
        if self.window_menu.chrome.navigation == NavBar::Status {
            ui.scope(|ui| {
                ui.set_max_width(ui.available_width() * 0.43);
                self.render_workspace_path(ui);
            });
        }
    }

    fn render_workspace_path(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let root = ui.add(theme::quiet_button(&self.project.name).truncate());
            if std::mem::take(&mut self.window_menu.focus_navigation) {
                root.request_focus();
            }
            if root.clicked() {
                self.show_project = true;
                self.language_tools.hide_cargo();
                self.tree.focus_tree();
            }
            if let Some(path) = self.editor.active_path()
                && let Some(name) = path.file_name().and_then(|name| name.to_str())
                && ui
                    .add(theme::quiet_button(name).truncate())
                    .on_hover_text(path.display().to_string())
                    .clicked()
            {
                self.editor.focus();
            }
            if self.window_menu.chrome.members {
                let mut selected = None;
                for (name, span) in self.editor.navigation_symbols().iter().take(6) {
                    if ui.add(theme::quiet_button(name).truncate()).clicked() {
                        selected = Some(span.start);
                    }
                }
                if let Some(position) = selected {
                    self.editor.jump_to_line(position);
                }
            }
        });
    }

    pub(super) fn window_menu_ui(&mut self, ctx: &egui::Context) {
        if let Some(receiver) = &self.window_menu.read_only {
            match receiver.try_recv() {
                Ok(paths) => {
                    self.window_menu.read_only = None;
                    self.editor.close_matching_tabs(&paths);
                }
                Err(TryRecvError::Disconnected) => self.window_menu.read_only = None,
                Err(TryRecvError::Empty) => (),
            }
        }
        let Some(mut page) = self.window_menu.dialog.take() else {
            return;
        };
        let mut done = false;
        let response =
            dialog::show(
                ctx,
                egui::Id::new("workspace-window-action"),
                530.0,
                |ui| match &mut page {
                    Dialog::Layouts => {
                        done |= dialog::header(ui, "Tool Window Layouts");
                        let mut selected = None;
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                for name in std::iter::once("Default").chain(
                                    self.window_menu
                                        .prefs
                                        .layouts
                                        .keys()
                                        .map(String::as_str)
                                        .filter(|name| *name != "Default"),
                                ) {
                                    if ui
                                        .selectable_label(
                                            name == self.window_menu.prefs.current_layout,
                                            name,
                                        )
                                        .clicked()
                                    {
                                        selected = Some(name.to_owned());
                                    }
                                }
                            });
                        if let Some(name) = selected {
                            self.restore_window_layout(&name);
                            self.save_navigation_state();
                            done = true;
                        }
                    }
                    Dialog::SaveAs(name) => {
                        done |= dialog::header(ui, "Save Current Layout");
                        ui.add(
                            theme::text_field(name)
                                .hint_text("Layout name")
                                .char_limit(64),
                        );
                        let name = name.trim();
                        let valid = !name.is_empty()
                            && self.window_menu.prefs.layouts.len() < 24
                            && !self.window_menu.prefs.layouts.contains_key(name)
                            && name != "Default";
                        if theme::primary_action(ui, valid, "Save Layout").clicked() {
                            let layout = self.capture_window_layout();
                            self.window_menu
                                .prefs
                                .layouts
                                .insert(name.to_owned(), layout);
                            self.window_menu.prefs.current_layout = name.to_owned();
                            self.save_navigation_state();
                            done = true;
                        }
                    }
                    Dialog::FilePath(path) => {
                        done |= dialog::header(ui, "File Path");
                        ui.label(path.display().to_string());
                        if ui.button("Copy Path").clicked() {
                            ctx.copy_text(path.to_string_lossy().into_owned());
                        }
                    }
                    Dialog::Regions {
                        path,
                        revision,
                        labels,
                    } => {
                        done |= dialog::header(ui, "Custom Folding Regions");
                        if labels.is_empty() {
                            ui.weak("No named regions in the current file.");
                        }
                        egui::ScrollArea::vertical()
                            .max_height(255.0)
                            .show(ui, |ui| {
                                for (line, name) in labels {
                                    if ui.button(format!("{}  {name}", *line + 1)).clicked() {
                                        if let Some(doc) =
                                            self.editor.active_document().filter(|doc| {
                                                doc.path == *path && doc.revision == *revision
                                            })
                                        {
                                            let position = Position {
                                                line: *line as u32,
                                                character: 0,
                                            };
                                            if position.offset(&doc.text).is_some() {
                                                self.editor.jump_to_line(position);
                                            }
                                        }
                                        done = true;
                                    }
                                }
                            });
                    }
                },
            );
        if !done && !response.should_close() {
            self.window_menu.dialog = Some(page);
        } else {
            self.editor.focus();
        }
    }

    fn selected_link(&self, file: bool) -> Option<url::Url> {
        let selection = self.editor.selected_text()?;
        let url = url::Url::parse(selection.trim()).ok()?;
        if file {
            (url.scheme() == "file" && url.to_file_path().is_ok()).then_some(url)
        } else {
            (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then_some(url)
        }
    }

    fn capture_window_layout(&self) -> Layout {
        Layout {
            project: self.show_project,
            dock: self.dock,
            dock_height: self.dock_height,
            dock_heights: self.dock_menu.heights,
            side_widths: self.side_widths,
            dock_maximized: self.window_menu.dock_maximized,
        }
    }

    fn restore_window_layout(&mut self, name: &str) {
        let layout = self
            .window_menu
            .prefs
            .layouts
            .get(name)
            .copied()
            .unwrap_or_default();
        self.window_menu.prefs.current_layout = name.to_owned();
        self.show_project = layout.project;
        self.restore_side_widths(layout.side_widths);
        self.restore_dock_heights(layout.dock_heights, layout.dock_height, layout.dock);
        self.window_menu.dock_maximized = layout.dock_maximized;
        if let Some(dock) = layout.dock {
            self.show_dock(dock);
        } else {
            self.hide_dock();
        }
    }

    fn scan_readonly_tabs(&mut self, ctx: &egui::Context) {
        let paths = self.editor.open_tab_paths();
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let started = std::thread::Builder::new()
            .name("sill-read-only-tabs".into())
            .spawn(move || {
                let paths = paths
                    .into_iter()
                    .filter(|path| {
                        std::fs::symlink_metadata(path).is_ok_and(|metadata| {
                            metadata.is_file() && metadata.permissions().readonly()
                        })
                    })
                    .collect();
                let _ = sender.send(paths);
                ctx.request_repaint_of(viewport);
            });
        if self
            .record_error("Couldn’t check read-only files", started)
            .is_some()
        {
            self.window_menu.read_only = Some(receiver);
        }
    }
}

fn edit_point(source: &str, position: usize, previous: bool) -> Option<usize> {
    let offsets = ["><", "\"\"", "''"]
        .into_iter()
        .flat_map(|pattern| source.match_indices(pattern).map(|(index, _)| index + 1));
    if previous {
        offsets.filter(|&offset| offset < position).max()
    } else {
        offsets.filter(|&offset| offset > position).min()
    }
}
