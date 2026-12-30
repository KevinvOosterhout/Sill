use crate::icons::{self, Icon};
mod input;
mod view;

pub(crate) use view::Palette as AnsiPalette;

use crate::{
    editor::Split,
    runner::{Environment, RunConfig},
    theme::{self, UiPalette, dialog, quiet_button},
    tool_window::preview_frame,
};
use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::{Dimensions, Scroll},
    selection::Selection,
    sync::FairMutex,
    term::{self, TermMode},
    tty,
    vte::ansi::Rgb,
};
use eframe::egui;
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, TryRecvError},
    },
    time::Duration,
};

#[derive(Default)]
pub struct Terminal {
    palette: UiPalette,
    tabs: Vec<ShellTab>,
    active: usize,
    tab_dialog: Option<TabDialog>,
    split: Option<TabSplit>,
    next_tab: u64,
    grouped_tabs: bool,
    split_ratio: Option<f32>,
}

const MAX_SHELL_TABS: usize = 12;
pub(crate) const ISOLATED_PROGRAM_ARG: &str = "--sill-isolated-terminal-program";

enum TabAction {
    Close(usize),
    TogglePin(usize),
    Rename(usize),
    NewInFolder(usize),
}

enum TabDialog {
    Close(Vec<usize>),
    List,
    Rename {
        index: usize,
        label: String,
        focus: bool,
    },
}

enum TabCommand {
    Shell(String),
    Program { project: PathBuf, config: RunConfig },
}

struct ShellTab {
    id: u64,
    root: PathBuf,
    label: String,
    command: Option<TabCommand>,
    pinned: bool,
    shell: ShellPane,
}

#[derive(Clone, Copy)]
struct TabSplit {
    direction: Split,
    tabs: [usize; 2],
}

#[derive(Default)]
struct ShellPane {
    session: Option<Session>,
    environment: Option<Receiver<io::Result<Environment>>>,
    focus_id: Option<egui::Id>,
    request_focus: bool,
    attempted_start: bool,
    error: Option<String>,
    pointer: input::PointerState,
    python_source: Option<PythonSource>,
}

struct PythonSource {
    file: tempfile::NamedTempFile,
    sent: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolTabAction {
    TogglePin,
    Next,
    Previous,
    Close,
    CloseOthers,
    CloseAll,
    Split { direction: Split, move_tab: bool },
    Unsplit,
    SwitchSplitter,
    Group,
    List,
}

impl Terminal {
    pub(crate) fn min_dock_height(&self) -> f32 {
        // Keep room for the header, tabs, session controls and two rows per shell.
        if self
            .split
            .is_some_and(|split| split.direction == Split::Below)
        {
            245.0
        } else {
            190.0
        }
    }

    pub(crate) fn set_palette(&mut self, palette: UiPalette) {
        if self.palette == palette {
            return;
        }
        self.palette = palette;
        for session in self
            .tabs
            .iter()
            .filter_map(|tab| tab.shell.session.as_ref())
        {
            *session.listener.0.palette.lock().unwrap() = view::Palette::new(palette);
        }
    }

    pub fn focus(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.shell.focus();
        }
    }

    pub fn blur(&mut self, ctx: &egui::Context) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.shell.blur(ctx);
        }
    }

    pub fn has_focus(&self, ctx: &egui::Context) -> bool {
        self.tabs
            .get(self.active)
            .is_some_and(|tab| tab.shell.has_focus(ctx))
    }

    pub fn is_running(&self) -> bool {
        self.tabs.iter().any(|tab| tab.shell.is_running())
    }

    pub(crate) fn tab_action_enabled(&self, action: ToolTabAction) -> bool {
        self.tab_dialog.is_none()
            && match action {
                ToolTabAction::Next | ToolTabAction::Previous => self.tabs.len() >= 2,
                ToolTabAction::CloseOthers => self
                    .tabs
                    .iter()
                    .enumerate()
                    .any(|(index, tab)| index != self.active && !tab.pinned),
                ToolTabAction::Split { move_tab, .. } => {
                    self.split.is_none()
                        && !self.tabs.is_empty()
                        && (self.tabs.len() < MAX_SHELL_TABS || move_tab && self.tabs.len() > 1)
                }
                ToolTabAction::Unsplit | ToolTabAction::SwitchSplitter => self.split.is_some(),
                _ => !self.tabs.is_empty(),
            }
    }

    /// Returns true when the terminal dock has no tabs left to show.
    pub(crate) fn run_tab_action(&mut self, action: ToolTabAction, ctx: &egui::Context) -> bool {
        if !self.tab_action_enabled(action) {
            return false;
        }
        let length = self.tabs.len();
        match action {
            ToolTabAction::TogglePin => self.tabs[self.active].pinned ^= true,
            ToolTabAction::Next => self.select_tab((self.active + 1) % length, ctx),
            ToolTabAction::Previous => self.select_tab((self.active + length - 1) % length, ctx),
            ToolTabAction::Close => self.request_close_tabs(vec![self.active], ctx),
            ToolTabAction::CloseAll => self.request_close_tabs((0..length).collect(), ctx),
            ToolTabAction::CloseOthers => {
                let indexes = self
                    .tabs
                    .iter()
                    .enumerate()
                    .filter(|(index, tab)| *index != self.active && !tab.pinned)
                    .map(|(index, _)| index)
                    .collect();
                self.request_close_tabs(indexes, ctx);
            }
            ToolTabAction::Split {
                direction,
                move_tab,
            } => self.split_tab(direction, move_tab, ctx),
            ToolTabAction::Unsplit => {
                self.split = None;
                self.focus();
            }
            ToolTabAction::SwitchSplitter => {
                if let Some(split) = self.split {
                    let other = if split.tabs[0] == self.active {
                        split.tabs[1]
                    } else {
                        split.tabs[0]
                    };
                    self.select_tab(other, ctx);
                }
            }
            ToolTabAction::Group => self.grouped_tabs ^= true,
            ToolTabAction::List => self.tab_dialog = Some(TabDialog::List),
        }
        ctx.request_repaint();
        self.tabs.is_empty()
    }

    fn select_tab(&mut self, index: usize, ctx: &egui::Context) {
        self.blur(ctx);
        if let Some(split) = &mut self.split
            && !split.tabs.contains(&index)
            && let Some(tab) = split.tabs.iter_mut().find(|tab| **tab == self.active)
        {
            *tab = index;
        }
        self.active = index;
        self.focus();
    }

    fn split_tab(&mut self, direction: Split, move_tab: bool, ctx: &egui::Context) {
        let source = self.active;
        let sibling = if move_tab && self.tabs.len() > 1 {
            source.checked_sub(1).unwrap_or(1)
        } else {
            let root = self.tabs[source].root.clone();
            if self.new_tab(root, None, ctx).is_err() {
                return;
            }
            self.active
        };
        let tabs = if move_tab {
            [sibling, source]
        } else {
            [source, sibling]
        };
        if move_tab {
            self.select_tab(source, ctx);
        }
        self.split = Some(TabSplit { direction, tabs });
    }

    fn request_close_tabs(&mut self, indexes: Vec<usize>, ctx: &egui::Context) {
        if indexes
            .iter()
            .any(|&index| self.tabs[index].shell.is_running())
        {
            self.tab_dialog = Some(TabDialog::Close(indexes));
        } else {
            self.close_tabs(&indexes, ctx);
        }
    }

    pub(crate) fn new_tab(
        &mut self,
        root: PathBuf,
        command: Option<String>,
        ctx: &egui::Context,
    ) -> io::Result<()> {
        let label = command.as_ref().map_or_else(
            || {
                root.file_name()
                    .unwrap_or(root.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            },
            |_| "Command".into(),
        );
        self.add_tab(root, label, command.map(TabCommand::Shell), ctx)
    }

    pub(crate) fn new_program_tab(
        &mut self,
        project: &Path,
        config: &RunConfig,
        ctx: &egui::Context,
    ) -> io::Result<()> {
        let root = project.join(&config.cwd);
        let executable = Path::new(&config.program);
        let program = if executable.is_relative()
            && executable
                .parent()
                .is_some_and(|path| !path.as_os_str().is_empty())
        {
            root.join(executable)
                .into_os_string()
                .into_string()
                .map_err(|_| io::Error::other("The terminal executable path must be UTF-8."))?
        } else {
            config.program.clone()
        };
        let mut config = config.clone();
        config.program = program;
        let label = config.name.clone();
        let command = TabCommand::Program {
            project: project.to_owned(),
            config,
        };
        self.add_tab(root, label, Some(command), ctx)
    }

    pub(crate) fn python_console(
        &mut self,
        project: &Path,
        config: &RunConfig,
        source: Option<serde_json::Value>,
        ctx: &egui::Context,
    ) -> io::Result<()> {
        let existing = self.tabs.iter().position(|tab| {
            (!tab.shell.attempted_start || tab.shell.is_running())
                && matches!(&tab.command, Some(TabCommand::Program { project: root, config: program })
                    if root == project && program == config)
        });
        let file = source
            .map(|source| {
                let mut file = tempfile::NamedTempFile::new()?;
                serde_json::to_writer(file.as_file_mut(), &source).map_err(io::Error::other)?;
                Ok::<_, io::Error>(file)
            })
            .transpose()?;
        if let Some(index) = existing {
            let shell = &mut self.tabs[index].shell;
            if file.is_some()
                && (shell
                    .python_source
                    .as_ref()
                    .is_some_and(|request| request.file.path().exists())
                    || shell
                        .session
                        .as_ref()
                        .is_some_and(|session| !session.python_prompt()))
            {
                return Err(io::Error::other(
                    "Wait for an empty Python prompt, then retry.",
                ));
            }
            self.select_tab(index, ctx);
        } else {
            self.new_program_tab(project, config, ctx)?;
        }
        if let Some(file) = file {
            self.tabs[self.active].shell.python_source = Some(PythonSource { file, sent: false });
        }
        ctx.request_repaint();
        Ok(())
    }

    fn add_tab(
        &mut self,
        root: PathBuf,
        label: String,
        command: Option<TabCommand>,
        ctx: &egui::Context,
    ) -> io::Result<()> {
        if self.tabs.len() >= MAX_SHELL_TABS {
            return Err(io::Error::other(
                "Close a terminal tab before opening another.",
            ));
        }
        let index = self.tabs.len();
        self.tabs.push(ShellTab {
            id: self.next_tab,
            root,
            label,
            command,
            pinned: false,
            shell: ShellPane::default(),
        });
        self.next_tab = self.next_tab.wrapping_add(1);
        self.select_tab(index, ctx);
        ctx.request_repaint();
        Ok(())
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui, root: &Path) {
        let mut selected = None;
        let mut action = None;
        let can_add = self.tabs.len() < MAX_SHELL_TABS;
        let mut add_tab = false;
        let strip = egui::Frame::new()
            .fill(self.palette.panel)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                // Center the controls within one tab row, leaving the rest for the shell.
                let margin = theme::TAB_MARGIN;
                ui.set_max_height(ui.spacing().interact_size.y + margin.sum().y);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.grouped_tabs
                        && icons::toolbar(ui, true, Icon::Close, "Close Tab").clicked()
                    {
                        action = Some(TabAction::Close(self.active));
                    }
                    add_tab = icons::toolbar(ui, can_add, Icon::Plus, "New Tab").clicked();
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if self.grouped_tabs {
                            egui::ComboBox::from_id_salt("terminal tab group")
                                .selected_text(tab_label(&self.tabs[self.active]))
                                .truncate()
                                .width(ui.available_width().clamp(70.0, 226.0))
                                .show_ui(ui, |ui| {
                                    for (index, tab) in self.tabs.iter().enumerate() {
                                        if ui
                                            .selectable_label(index == self.active, tab_label(tab))
                                            .on_hover_text(tab.root.to_string_lossy())
                                            .clicked()
                                        {
                                            selected = Some(index);
                                        }
                                    }
                                });
                            return;
                        }
                        egui::ScrollArea::horizontal()
                            .id_salt("terminal-tabs")
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    for (index, tab) in self.tabs.iter().enumerate() {
                                        ui.push_id(tab.id, |ui| {
                                            let (label, close) =
                                                tab.tab_ui(ui, self.palette, index == self.active);
                                            if label.clicked() {
                                                selected = Some(index);
                                            }
                                            let clicked_close = close.clicked();
                                            let controls = label.union(close);
                                            if clicked_close || controls.middle_clicked() {
                                                action = Some(TabAction::Close(index));
                                            }
                                            theme::context_menu(&controls).show(|ui| {
                                                if let Some(choice) =
                                                    tab.context_menu(ui, index, can_add)
                                                {
                                                    action = Some(choice);
                                                    ui.close();
                                                }
                                            });
                                        });
                                    }
                                });
                            });
                    });
                });
            })
            .response
            .rect;
        ui.painter().line_segment(
            [strip.left_bottom(), strip.right_bottom()],
            egui::Stroke::new(1.0_f32, self.palette.line),
        );
        if add_tab {
            let _ = self.new_tab(root.to_owned(), None, ui.ctx());
        }
        if let Some(index) = selected {
            self.select_tab(index, ui.ctx());
        }
        match action {
            Some(TabAction::Close(index)) => self.request_close_tabs(vec![index], ui.ctx()),
            Some(TabAction::TogglePin(index)) => self.tabs[index].pinned ^= true,
            Some(TabAction::Rename(index)) => {
                self.tab_dialog = Some(TabDialog::Rename {
                    index,
                    label: self.tabs[index].label.clone(),
                    focus: true,
                });
            }
            Some(TabAction::NewInFolder(index)) => {
                let _ = self.new_tab(self.tabs[index].root.clone(), None, ui.ctx());
            }
            None => (),
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, root: &Path) -> bool {
        if self.tabs.is_empty() {
            let _ = self.new_tab(root.to_owned(), None, ui.ctx());
        }
        self.tab_bar(ui, root);
        self.tab_dialog_ui(ui);
        if self.tabs.is_empty() {
            return true;
        }
        ui.add_enabled_ui(self.tab_dialog.is_none(), |ui| {
            if let Some(split) = self.split {
                let (area, _) = ui.allocate_exact_size(
                    ui.available_size().max(egui::vec2(1.0, 1.0)),
                    egui::Sense::hover(),
                );
                let gap = 3.0;
                let horizontal = matches!(split.direction, Split::Right);
                let mut center = area.center();
                let axis = usize::from(!horizontal);
                let extent = area.size()[axis].max(1.);
                center[axis] = area.min[axis] + extent * self.split_ratio.unwrap_or(0.5);
                let mut divider = area;
                divider.min[axis] = center[axis] - gap;
                divider.max[axis] = center[axis] + gap;
                let drag = ui
                    .interact(
                        divider,
                        ui.id().with("terminal-split"),
                        egui::Sense::click_and_drag(),
                    )
                    .on_hover_and_drag_cursor(if horizontal {
                        egui::CursorIcon::ResizeHorizontal
                    } else {
                        egui::CursorIcon::ResizeVertical
                    })
                    .on_hover_text("Drag to resize. Double-click to balance.");
                if drag.double_clicked() {
                    self.split_ratio = None;
                } else if drag.dragged()
                    && let Some(pos) = drag.interact_pointer_pos()
                {
                    self.split_ratio =
                        Some(((pos[axis] - area.min[axis]) / extent).clamp(0.2, 0.8));
                }
                let line = if drag.hovered() || drag.dragged() {
                    self.palette.accent
                } else {
                    self.palette.line
                };
                ui.painter().rect_filled(
                    divider.shrink2(if horizontal {
                        egui::vec2(2., 0.)
                    } else {
                        egui::vec2(0., 2.)
                    }),
                    0.,
                    line,
                );
                center[axis] = area.min[axis] + extent * self.split_ratio.unwrap_or(0.5);
                let panes = match split.direction {
                    Split::Right => [
                        egui::Rect::from_min_max(
                            area.min,
                            egui::pos2((center.x - gap).max(area.min.x), area.max.y),
                        ),
                        egui::Rect::from_min_max(
                            egui::pos2((center.x + gap).min(area.max.x), area.min.y),
                            area.max,
                        ),
                    ],
                    Split::Below => [
                        egui::Rect::from_min_max(
                            area.min,
                            egui::pos2(area.max.x, (center.y - gap).max(area.min.y)),
                        ),
                        egui::Rect::from_min_max(
                            egui::pos2(area.min.x, (center.y + gap).min(area.max.y)),
                            area.max,
                        ),
                    ],
                };
                for (index, rect) in split.tabs.into_iter().zip(panes) {
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            ui.set_clip_rect(ui.clip_rect().intersect(rect));
                            self.render_tab(ui, index);
                        },
                    );
                }
                if let Some(focused) = split
                    .tabs
                    .into_iter()
                    .find(|&index| self.tabs[index].shell.has_focus(ui.ctx()))
                    && focused != self.active
                {
                    self.tabs[self.active].shell.blur(ui.ctx());
                    self.active = focused;
                    ui.ctx().request_repaint();
                }
            } else {
                self.render_tab(ui, self.active);
            }
        });
        false
    }

    fn render_tab(&mut self, ui: &mut egui::Ui, index: usize) {
        let tab = &mut self.tabs[index];
        ui.push_id(tab.id, |ui| {
            tab.shell.ui(ui, &tab.root, tab.command.as_ref())
        });
    }

    fn tab_dialog_ui(&mut self, ui: &egui::Ui) {
        let Some(mut pending) = self.tab_dialog.take() else {
            return;
        };
        let id = ui.make_persistent_id("terminal tab dialog");
        let result = match &mut pending {
            TabDialog::Close(indexes) => {
                let response = dialog::show(ui.ctx(), id, 370.0, |ui| {
                    dialog::heading(
                        ui,
                        if indexes.len() == 1 {
                            "End Terminal Session?"
                        } else {
                            "Close Terminal Tabs?"
                        },
                    );
                    for &index in indexes.iter() {
                        let tab = &self.tabs[index];
                        ui.label(if tab.shell.is_running() {
                            format!("{} · Running", tab.label)
                        } else {
                            tab.label.clone()
                        });
                    }
                    dialog::footer(ui, |ui| {
                        let confirm = theme::primary_action(ui, true, "End and Close").clicked();
                        let cancel = ui.add(theme::action_button("Cancel")).clicked();
                        (confirm, cancel)
                    })
                });
                if response.inner.0 {
                    self.close_tabs(indexes, ui.ctx());
                }
                response.inner.0 || response.inner.1 || response.should_close()
            }
            TabDialog::List => {
                let mut selected = None;
                let response = dialog::show(ui.ctx(), id, 465.0, |ui| {
                    let close = dialog::header(ui, "Terminal Tabs");
                    egui::ScrollArea::vertical()
                        .max_height(280.0)
                        .show(ui, |ui| {
                            for (index, tab) in self.tabs.iter().enumerate() {
                                let label = format!("{} · {}", tab_label(tab), tab.root.display());
                                if ui.selectable_label(self.active == index, label).clicked() {
                                    selected = Some(index);
                                }
                            }
                        });
                    close
                });
                if let Some(index) = selected {
                    self.select_tab(index, ui.ctx());
                }
                selected.is_some() || response.inner || response.should_close()
            }
            TabDialog::Rename {
                index,
                label,
                focus,
            } => {
                let response = dialog::show(ui.ctx(), id, 370.0, |ui| {
                    dialog::heading(ui, "Rename Terminal Session");
                    let name = ui.add(egui::TextEdit::singleline(label).char_limit(100));
                    if std::mem::take(focus) {
                        name.request_focus();
                    }
                    let entered =
                        name.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    dialog::footer(ui, |ui| {
                        let valid = !label.trim().is_empty();
                        let confirm = theme::primary_action(ui, valid, "Rename").clicked()
                            || (valid && entered);
                        let cancel = ui.add(theme::action_button("Cancel")).clicked();
                        (confirm, cancel)
                    })
                });
                if response.inner.0 {
                    self.tabs[*index].label = label.trim().to_owned();
                }
                response.inner.0 || response.inner.1 || response.should_close()
            }
        };
        if result {
            self.focus();
        } else {
            self.tab_dialog = Some(pending);
        }
    }

    fn close_tabs(&mut self, indexes: &[usize], ctx: &egui::Context) {
        self.blur(ctx);
        if let Some(split) = &mut self.split {
            if split.tabs.iter().any(|index| indexes.contains(index)) {
                if indexes.contains(&self.active)
                    && let Some(survivor) = split
                        .tabs
                        .into_iter()
                        .find(|index| !indexes.contains(index))
                {
                    self.active = survivor;
                }
                self.split = None;
            } else {
                for tab in &mut split.tabs {
                    *tab -= indexes.partition_point(|index| *index < *tab);
                }
            }
        }
        self.active -= indexes.partition_point(|index| *index < self.active);
        for &index in indexes.iter().rev() {
            self.tabs.remove(index);
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        self.focus();
    }
}

impl ShellTab {
    fn tab_ui(
        &self,
        ui: &mut egui::Ui,
        palette: UiPalette,
        active: bool,
    ) -> (egui::Response, egui::Response) {
        let color = if active { palette.text } else { palette.muted };
        let mut label = egui::RichText::new(self.label.as_str()).color(color);
        if self.pinned {
            label = label.strong();
        }
        let tab = theme::tab(
            ui,
            active.then_some(palette.active),
            palette.hover,
            palette.muted,
            None,
            |ui| {
                let label = ui
                    .scope(|ui| {
                        ui.set_max_width(160.0);
                        ui.add(icons::button(Icon::Terminal, label).style(|button| {
                            button
                                .truncate()
                                .frame_when_inactive(false)
                                .fill(egui::Color32::TRANSPARENT)
                                .stroke(egui::Stroke::NONE)
                        }))
                    })
                    .inner;
                label.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        label.enabled(),
                        active,
                        tab_label(self),
                    )
                });
                label.on_hover_text(self.root.to_string_lossy())
            },
        );
        let rect = tab.response.rect;
        if active
            && (self.shell.request_focus || !self.shell.attempted_start)
            && !ui.clip_rect().contains_rect(rect)
        {
            tab.response.scroll_to_me(Some(egui::Align::Center));
        }
        tab.inner
    }

    fn context_menu(&self, ui: &mut egui::Ui, index: usize, can_add: bool) -> Option<TabAction> {
        let pin = if self.pinned { "Unpin Tab" } else { "Pin Tab" };
        if ui.add(icons::button(Icon::Pin, pin)).clicked() {
            return Some(TabAction::TogglePin(index));
        }
        if ui
            .add(icons::button(Icon::Edit, "Rename Session…"))
            .clicked()
        {
            return Some(TabAction::Rename(index));
        }
        if ui
            .add(icons::button(Icon::Copy, "Copy Working Directory"))
            .clicked()
        {
            ui.ctx().copy_text(self.root.to_string_lossy().into_owned());
            ui.close();
        }
        if ui
            .add_enabled(
                can_add,
                icons::button(Icon::Terminal, "New Tab in This Folder"),
            )
            .clicked()
        {
            return Some(TabAction::NewInFolder(index));
        }
        if ui.add(icons::button(Icon::Close, "Close Tab")).clicked() {
            return Some(TabAction::Close(index));
        }
        None
    }
}

fn tab_label(tab: &ShellTab) -> std::borrow::Cow<'_, str> {
    if tab.pinned {
        std::borrow::Cow::Owned(format!("Pinned · {}", tab.label))
    } else {
        std::borrow::Cow::Borrowed(tab.label.as_str())
    }
}

impl ShellPane {
    pub fn focus(&mut self) {
        self.request_focus = true;
    }

    pub fn blur(&mut self, ctx: &egui::Context) {
        self.request_focus = false;
        if let Some(id) = self.focus_id {
            ctx.memory_mut(|memory| memory.surrender_focus(id));
        }
        if let Some(session) = &mut self.session {
            session.update_focus(false);
        }
    }

    pub fn has_focus(&self, ctx: &egui::Context) -> bool {
        self.focus_id
            .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
    }

    pub fn is_running(&self) -> bool {
        self.environment.is_some() || self.session.as_ref().is_some_and(Session::is_running)
    }

    fn ui(&mut self, ui: &mut egui::Ui, root: &Path, command: Option<&TabCommand>) {
        let start = !self.attempted_start;
        let running = self.is_running();
        let mut restart = false;
        ui.horizontal(|ui| {
            let status = if self.environment.is_some() {
                Some("Loading environment files…".into())
            } else {
                self.session.as_ref().map(Session::status)
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if running {
                    if ui.add(quiet_button("End Session")).clicked() {
                        self.python_source = None;
                        self.environment = None;
                        if let Some(session) = &mut self.session {
                            session.stop();
                        }
                    }
                } else if !start {
                    restart = ui
                        .add(quiet_button(if command.is_some() {
                            "Run Again"
                        } else {
                            "Start Shell"
                        }))
                        .clicked();
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let status = status.as_deref().unwrap_or("Shell");
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(status)
                                .small()
                                .color(ui.visuals().weak_text_color()),
                        )
                        .truncate(),
                    )
                    .on_hover_text(status);
                });
            });
        });

        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }

        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let cell = ui.fonts_mut(|fonts| {
            egui::vec2(fonts.glyph_width(&font, 'M'), fonts.row_height(&font) + 2.0)
        });
        let (outer, response) = ui.allocate_exact_size(
            ui.available_size().max(egui::vec2(1.0, 1.0)),
            egui::Sense::click_and_drag(),
        );
        let frame = preview_frame(ui.ctx());
        let rect = outer - frame.total_margin();
        let rect = egui::Rect::from_min_max(rect.min, rect.max.max(rect.min));
        let geometry = view::Geometry::new(rect, cell);
        ui.painter_at(outer).add(frame.paint(rect));

        let mut startup = None;
        if start || restart {
            self.attempted_start = true;
            self.error = None;
            self.pointer = input::PointerState::default();
            if let Some(TabCommand::Program { project, config }) = command
                && !config.env_files.is_empty()
            {
                match config.load_env(project) {
                    Ok(environment) => self.environment = Some(environment),
                    Err(error) => startup = Some(Err(error)),
                }
            } else {
                startup = Some(Ok(None));
            }
        }
        if let Some(environment) = self.environment.take() {
            match environment.try_recv() {
                Ok(result) => startup = Some(result.map(Some)),
                Err(TryRecvError::Disconnected) => {
                    startup = Some(Err(io::Error::other(
                        "The environment file reader stopped unexpectedly.",
                    )));
                }
                Err(TryRecvError::Empty) => {
                    self.environment = Some(environment);
                    ui.ctx().request_repaint_after(Duration::from_millis(45));
                }
            }
        }
        if let Some(result) = startup {
            let result = result.and_then(|environment| {
                Session::start_with(
                    root,
                    command,
                    environment.as_ref(),
                    ui.ctx(),
                    geometry.window,
                )
            });
            match result {
                Ok(session) => {
                    self.session = Some(session);
                    self.request_focus = true;
                }
                Err(error) => {
                    self.python_source = None;
                    self.error = Some(format!("Couldn’t open shell. {error}"));
                    // The error label is added on the next frame.
                    ui.ctx().request_repaint();
                }
            }
        }

        let Some(session) = &mut self.session else {
            return;
        };
        if let Some(request) = self.python_source.as_mut().filter(|request| !request.sent) {
            if session.python_prompt() {
                let path = serde_json::Value::String(request.file.path().to_string_lossy().into());
                session.send(format!("__sill_run({path})\r").into_bytes());
                request.sent = true;
            } else if session.is_running() {
                ui.ctx().request_repaint_after(Duration::from_millis(45));
            }
        }
        self.focus_id = Some(response.id);
        if response.enabled()
            && (std::mem::take(&mut self.request_focus) || response.is_pointer_button_down_on())
            && !response.has_focus()
        {
            response.request_focus();
        }
        let focused = response.enabled() && response.has_focus();
        if focused {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
        }
        session.update_focus(focused && ui.input(|input| input.focused));
        session.resize(geometry.window);
        self.pointer.handle(session, ui, &response, &geometry);
        if focused && !response.context_menu_opened() {
            input::handle_keyboard(session, ui);
        }
        view::paint(session, ui, &response, &geometry, &font, focused);
    }
}

struct Session {
    term: Arc<FairMutex<Term<Listener>>>,
    listener: Listener,
    focused: bool,
    stopped: bool,
}

#[cfg(all(test, unix))]
pub(crate) fn benchmark_output(root: &Path, ctx: &egui::Context) -> io::Result<impl Fn() -> bool> {
    let command = TabCommand::Program {
        project: root.to_owned(),
        config: RunConfig {
            name: "Performance output".into(), kind: crate::runner::RunKind::Run,
            program: "python3".into(),
            args: vec!["-I".into(), "-c".into(),
                "import time\nfor i in range(6000):\n print('build output ' * 60,flush=True)\n time.sleep(.005)".into()],
            cwd: PathBuf::from("."), env: Default::default(), env_files: Vec::new(), inherit_env: true,
        }
    };
    let session = Session::start_with(
        root,
        Some(&command),
        None,
        ctx,
        WindowSize {
            num_lines: 24,
            num_cols: 100,
            cell_width: 8,
            cell_height: 16,
        },
    )?;
    Ok(move || {
        session.is_running()
            && session
                .term
                .lock()
                .grid()
                .display_iter()
                .any(|c| c.cell.c == 'b')
    })
}

impl Session {
    fn start_with(
        root: &Path,
        command: Option<&TabCommand>,
        environment: Option<&Environment>,
        ctx: &egui::Context,
        size: WindowSize,
    ) -> io::Result<Self> {
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Project folder is unavailable",
            ));
        }
        let mut options = shell_options(root);
        match command {
            Some(TabCommand::Program { config, .. }) => {
                let environment = environment.unwrap_or(&config.env);
                options.shell = Some(if config.inherit_env {
                    options.env.extend(environment.clone());
                    tty::Shell::new(config.program.clone(), config.args.clone())
                } else {
                    options.env.remove("PATH");
                    options.env.extend(environment.clone());
                    isolated_shell(config, &options)?
                });
            }
            Some(TabCommand::Shell(command)) => {
                #[cfg(unix)]
                {
                    let shell = std::env::var("SHELL")
                        .ok()
                        .filter(|shell| !shell.is_empty())
                        .unwrap_or_else(|| "/bin/sh".into());
                    options.shell = Some(tty::Shell::new(
                        shell,
                        vec!["-c".into(), command.to_owned()],
                    ));
                }
                #[cfg(windows)]
                {
                    let shell = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
                    options.shell = Some(tty::Shell::new(
                        shell,
                        vec!["/C".into(), command.to_owned()],
                    ));
                }
            }
            None => (),
        }
        Self::spawn(&options, ctx, size)
    }

    fn spawn(options: &tty::Options, ctx: &egui::Context, size: WindowSize) -> io::Result<Self> {
        let listener = Listener(Arc::new(Events {
            ctx: ctx.clone(),
            viewport: ctx.viewport_id(),
            sender: OnceLock::new(),
            size: Mutex::new(size),
            palette: Mutex::new(view::Palette::new(theme::colors(ctx))),
            exit: Mutex::new(None),
            finished: AtomicBool::new(false),
        }));
        let config = term::Config {
            osc52: term::Osc52::Disabled,
            ..Default::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(
            config,
            &GridSize(size),
            listener.clone(),
        )));
        let pty = tty::new(options, size, 0)?;
        let event_loop = EventLoop::new(term.clone(), listener.clone(), pty, true, false)?;
        let _ = listener.0.sender.set(event_loop.channel());
        let worker = event_loop.spawn();

        // Dropping the PTY can wait for the shell. Keep that work off the UI thread.
        let lifecycle = listener.clone();
        std::thread::spawn(move || {
            let result = worker.join();
            lifecycle.0.finished.store(true, Ordering::Release);
            lifecycle.repaint();
            drop(result);
        });
        Ok(Self {
            term,
            listener,
            focused: false,
            stopped: false,
        })
    }

    fn is_running(&self) -> bool {
        !self.stopped && !self.listener.0.finished.load(Ordering::Acquire)
    }

    fn status(&self) -> String {
        if self.stopped {
            "Session ended".into()
        } else if let Some(exit) = *self.listener.0.exit.lock().unwrap() {
            exit.code().map_or_else(
                || "Shell exited".into(),
                |code| format!("Shell exited ({code})"),
            )
        } else if self.is_running() {
            "Shell".into()
        } else {
            "Shell disconnected".into()
        }
    }

    fn stop(&mut self) {
        if self.is_running() {
            self.listener.send(Msg::Shutdown);
            self.stopped = true;
        }
    }

    fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    fn resize(&mut self, size: WindowSize) {
        {
            let mut last = self.listener.0.size.lock().unwrap();
            if last.num_cols == size.num_cols
                && last.num_lines == size.num_lines
                && last.cell_width == size.cell_width
                && last.cell_height == size.cell_height
            {
                return;
            }
            *last = size;
        }
        self.term.lock().resize(GridSize(size));
        self.listener.send(Msg::Resize(size));
    }

    fn update_focus(&mut self, focused: bool) {
        if focused != self.focused {
            self.focused = focused;
            if self.mode().contains(TermMode::FOCUS_IN_OUT) {
                self.send(if focused { b"\x1b[I" } else { b"\x1b[O" });
            }
        }
    }

    fn python_prompt(&self) -> bool {
        use alacritty_terminal::index::Column;
        let term = self.term.lock();
        let grid = term.grid();
        let cursor = grid.cursor.point;
        self.is_running()
            && cursor.column == Column(4)
            && grid.columns() >= 4
            && ">>> "
                .chars()
                .enumerate()
                .all(|(column, character)| grid[cursor.line][Column(column)].c == character)
            && (4..grid.columns()).all(|column| grid[cursor.line][Column(column)].c == ' ')
    }

    fn send(&self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() && self.is_running() {
            self.listener.send(Msg::Input(bytes.into()));
        }
    }

    fn type_bytes(&self, bytes: Vec<u8>) {
        if bytes.is_empty() || !self.is_running() {
            return;
        }
        {
            let mut term = self.term.lock();
            term.selection = None;
            if term.grid().display_offset() > 0 {
                term.scroll_display(Scroll::Bottom);
            }
        }
        self.send(bytes);
    }

    fn select(&self, selection: Option<Selection>) {
        self.term.lock().selection = selection;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

fn shell_options(root: &Path) -> tty::Options {
    let mut options = tty::Options {
        working_directory: Some(root.into()),
        drain_on_exit: true,
        ..Default::default()
    };
    options.env.insert("TERM".into(), "xterm-256color".into());
    options.env.insert("COLORTERM".into(), "truecolor".into());

    #[cfg(unix)]
    if let Ok(shell) = std::env::var("SHELL")
        && !shell.is_empty()
    {
        options.shell = Some(tty::Shell::new(shell, vec!["-l".into()]));
    }
    #[cfg(target_os = "macos")]
    if let Some(path) = crate::runner::macos_tool_path()
        && let Ok(path) = path.into_string()
    {
        options.env.insert("PATH".into(), path);
    }
    options
}

fn isolated_shell(config: &RunConfig, options: &tty::Options) -> io::Result<tty::Shell> {
    let executable = std::env::current_exe()?
        .into_os_string()
        .into_string()
        .map_err(|_| {
            io::Error::other(
                "Sill’s executable path must be UTF-8 to launch an isolated terminal task.",
            )
        })?;
    // The PTY API can add environment variables but cannot remove inherited
    // ones. Pass only the allowed names to our launcher to keep values out of argv.
    let mut args = vec![
        ISOLATED_PROGRAM_ARG.into(),
        config.program.clone(),
        options.env.len().to_string(),
    ];
    args.extend(options.env.keys().cloned());
    args.extend(config.args.iter().cloned());
    Ok(tty::Shell::new(executable, args))
}

pub(crate) fn run_isolated_program(mut args: impl Iterator<Item = OsString>) -> ! {
    let Some(program) = args.next() else {
        std::process::exit(2);
    };
    let Some(count) = args
        .next()
        .and_then(|value| value.to_str()?.parse::<usize>().ok())
    else {
        std::process::exit(2);
    };
    let mut command = std::process::Command::new(&program);
    command.env_clear();
    command.envs(
        args.by_ref()
            .take(count)
            .filter_map(|key| std::env::var_os(&key).map(|value| (key, value))),
    );
    command.args(args);
    #[cfg(unix)]
    let error = {
        use std::os::unix::process::CommandExt;
        command.exec()
    };
    #[cfg(windows)]
    let error = match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    };
    eprintln!("Could not start {}. {error}", program.to_string_lossy());
    std::process::exit(1)
}

#[derive(Clone)]
struct Listener(Arc<Events>);

struct Events {
    ctx: egui::Context,
    viewport: egui::ViewportId,
    sender: OnceLock<EventLoopSender>,
    size: Mutex<WindowSize>,
    palette: Mutex<view::Palette>,
    exit: Mutex<Option<ExitStatus>>,
    finished: AtomicBool,
}

impl Listener {
    fn send(&self, message: Msg) {
        if let Some(sender) = self.0.sender.get() {
            let _ = sender.send(message);
        }
    }

    fn repaint(&self) {
        self.0.ctx.request_repaint_of(self.0.viewport);
    }
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup | Event::CursorBlinkingChange => self.repaint(),
            Event::PtyWrite(text) => self.send(Msg::Input(text.into_bytes().into())),
            Event::TextAreaSizeRequest(format) => {
                let size = *self.0.size.lock().unwrap();
                self.send(Msg::Input(format(size).into_bytes().into()));
            }
            Event::ColorRequest(index, format) => {
                let [r, g, b, _] = self.0.palette.lock().unwrap().color(index).to_array();
                self.send(Msg::Input(format(Rgb { r, g, b }).into_bytes().into()));
            }
            Event::ChildExit(status) => {
                *self.0.exit.lock().unwrap() = Some(status);
                self.repaint();
            }
            _ => {}
        }
    }
}

struct GridSize(WindowSize);

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.0.num_lines.into()
    }

    fn columns(&self) -> usize {
        self.0.num_cols.into()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn dock_tab_actions_keep_pins_and_preserve_shells_when_unsplitting() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut terminal = Terminal::default();
        terminal.new_tab(project.path().to_owned(), None, &ctx)?;
        terminal.run_tab_action(ToolTabAction::TogglePin, &ctx);
        terminal.new_tab(project.path().to_owned(), None, &ctx)?;
        terminal.new_tab(project.path().to_owned(), None, &ctx)?;
        let third_id = terminal.tabs[2].id;
        terminal.run_tab_action(
            ToolTabAction::Split {
                direction: Split::Below,
                move_tab: true,
            },
            &ctx,
        );
        let split = terminal
            .split
            .expect("the shell was moved into a second pane");
        assert!(split.direction == Split::Below);
        assert_eq!(split.tabs, [1, 2]);
        assert_eq!(terminal.tabs[terminal.active].id, third_id);
        terminal.run_tab_action(ToolTabAction::SwitchSplitter, &ctx);
        assert_eq!(terminal.active, 1);
        terminal.run_tab_action(ToolTabAction::Unsplit, &ctx);
        assert!(terminal.split.is_none());
        assert_eq!(terminal.tabs.len(), 3);
        terminal.run_tab_action(ToolTabAction::CloseOthers, &ctx);
        assert_eq!(terminal.tabs.len(), 2);
        assert!(terminal.tabs[0].pinned);
        terminal.run_tab_action(ToolTabAction::Next, &ctx);
        assert_eq!(terminal.active, 0);
        assert!(terminal.run_tab_action(ToolTabAction::CloseAll, &ctx));
        Ok(())
    }

    #[test]
    fn terminal_program_tabs_keep_literal_arguments_and_task_environment() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let subproject = root.join("packages");
        std::fs::create_dir(&subproject)?;
        std::fs::write(root.join(".env"), "SILL_TEST_PTY=interpreter environment\n")?;
        let ctx = egui::Context::default();
        let mut terminal = Terminal::default();
        let literal = "value ' with \"quotes\" and $characters";
        let config = crate::runner::RunConfig {
            name: "Python Console".into(),
            kind: crate::runner::RunKind::Run,
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                r#"printf '%s|%s|%s\n' "${PWD##*/}" "$SILL_TEST_PTY" "$1""#.into(),
                "task".into(),
                literal.into(),
            ],
            cwd: PathBuf::from("packages"),
            env: Default::default(),
            env_files: vec![".env".into()],
            inherit_env: true,
        };
        terminal.new_program_tab(&root, &config, &ctx)?;
        let tab = &terminal.tabs[0];
        assert_eq!(tab.label, "Python Console");
        assert_eq!(tab.root, subproject);
        let environment = config.load_env(&root)?.recv().unwrap()?;
        let session = Session::start_with(
            &tab.root,
            tab.command.as_ref(),
            Some(&environment),
            &ctx,
            WindowSize {
                num_lines: 20,
                num_cols: 100,
                cell_width: 8,
                cell_height: 16,
            },
        )?;
        wait_for(|| !session.is_running());
        let screen = session
            .term
            .lock()
            .grid()
            .display_iter()
            .map(|indexed| indexed.cell.c)
            .collect::<String>();
        assert!(screen.contains(&format!("packages|interpreter environment|{literal}")));
        Ok(())
    }

    #[test]
    #[ignore = "requires Python and a working local PTY"]
    fn real_python_console_executes_editor_code_in_one_session() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let ctx = egui::Context::default();
        let mut terminal = Terminal::default();
        let config = crate::runner::RunConfig {
            name: "Python Console".into(),
            kind: crate::runner::RunKind::Run,
            program: std::env::var("SILL_PYTEST_PYTHON").unwrap_or_else(|_| "python3".into()),
            args: vec![
                "-u".into(),
                "-i".into(),
                "-c".into(),
                include_str!("workspace/tools_menu/python_console.py").into(),
            ],
            cwd: PathBuf::from("."),
            env: [("PYTHON_BASIC_REPL".into(), "1".into())].into(),
            env_files: Vec::new(),
            inherit_env: true,
        };
        let request =
            |text| serde_json::json!({"text": text, "path": root.join("active.py"), "line": 2});
        terminal.python_console(&root, &config, Some(request("value = 40")), &ctx)?;
        let ready = |terminal: &mut Terminal, expected: Option<&str>| {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| terminal.ui(ui, &root));
                });
                let shell = &terminal.tabs[0].shell;
                if let Some(session) = &shell.session
                    && shell
                        .python_source
                        .as_ref()
                        .is_some_and(|source| source.sent && !source.file.path().exists())
                    && session.python_prompt()
                {
                    let screen: String = session
                        .term
                        .lock()
                        .grid()
                        .display_iter()
                        .map(|indexed| indexed.cell.c)
                        .collect();
                    if expected.is_none_or(|value| screen.contains(value)) {
                        break;
                    }
                }
                assert!(
                    Instant::now() < deadline,
                    "Python console did not return to its prompt"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        ready(&mut terminal, None);
        terminal.python_console(&root, &config, Some(request("value + 2")), &ctx)?;
        ready(&mut terminal, Some("42"));
        assert_eq!(terminal.tabs.len(), 1);
        Ok(())
    }

    #[test]
    fn closing_running_terminal_tabs_waits_for_confirmation() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut terminal = Terminal::default();
        terminal.new_tab(project.path().to_owned(), None, &ctx)?;
        terminal.tabs[0].shell.session = Some(Session::start_with(
            project.path(),
            Some(&TabCommand::Shell("cat".into())),
            None,
            &ctx,
            WindowSize {
                num_lines: 20,
                num_cols: 80,
                cell_width: 8,
                cell_height: 16,
            },
        )?);
        terminal.new_tab(project.path().to_owned(), None, &ctx)?;
        assert!(!terminal.run_tab_action(ToolTabAction::CloseAll, &ctx));
        assert_eq!(terminal.tabs.len(), 2);
        assert!(
            matches!(terminal.tab_dialog, Some(TabDialog::Close(indexes)) if indexes == [0, 1])
        );
        Ok(())
    }

    #[test]
    fn finished_terminal_tabs_close_from_the_label_or_close_button() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let label = root.file_name().unwrap().to_string_lossy();
        for (target, button) in [
            (label.as_ref(), egui::PointerButton::Middle),
            ("×", egui::PointerButton::Primary),
        ] {
            let context = egui::Context::default();
            let mut terminal = Terminal::default();
            terminal
                .new_tab(root.to_path_buf(), None, &context)
                .unwrap();
            terminal.tabs[0].shell.attempted_start = true;
            let mut render = |events| {
                let mut closed = false;
                let output = context.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(760.0, 480.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            closed = terminal.ui(ui, root);
                        });
                    },
                );
                (output, closed)
            };
            let point = render(Vec::new())
                .0
                .shapes
                .iter()
                .find_map(|clipped| {
                    if let egui::Shape::Text(text) = &clipped.shape
                        && text.galley.text() == target
                    {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    } else {
                        None
                    }
                })
                .expect("terminal tab control");
            for pressed in [true, false] {
                let (_, closed) = render(vec![
                    egui::Event::PointerMoved(point),
                    egui::Event::PointerButton {
                        pos: point,
                        button,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
                assert_eq!(closed, !pressed, "clicking {target}");
            }
            assert!(terminal.tabs.is_empty());
        }
    }

    #[test]
    fn pty_runs_in_project_and_receives_input_and_resize() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let mut options = shell_options(&root);
        let script = r#"
            test -t 0 && test -t 1 || exit 2
            test "$(pwd -P)" = "$1" || exit 3
            printf 'ready\n'
            IFS= read -r line || exit 4
            printf 'received: %s\n' "$line"
            stty size
            exit 7
        "#;
        options.shell = Some(tty::Shell::new(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                script.into(),
                "sill-test".into(),
                root.to_str().unwrap().into(),
            ],
        ));

        let size = WindowSize {
            num_lines: 10,
            num_cols: 80,
            cell_width: 8,
            cell_height: 16,
        };
        let mut session = Session::spawn(&options, &egui::Context::default(), size).unwrap();
        let read_screen = || {
            session
                .term
                .lock()
                .grid()
                .display_iter()
                .map(|indexed| indexed.cell.c)
                .collect::<String>()
        };
        wait_for(|| read_screen().contains("ready"));

        session.resize(WindowSize {
            num_lines: 12,
            num_cols: 71,
            ..size
        });
        session.type_bytes(b"interactive shell\r".to_vec());
        wait_for(|| !session.is_running());

        let screen = session
            .term
            .lock()
            .grid()
            .display_iter()
            .map(|indexed| indexed.cell.c)
            .collect::<String>();
        assert!(screen.contains("received: interactive shell"));
        assert!(screen.contains("12 71"));
        assert_eq!(session.status(), "Shell exited (7)");
    }

    fn wait_for(condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "PTY operation timed out");
            thread::sleep(Duration::from_millis(10));
        }
    }
}
