use super::{Dock, Workspace};
use crate::theme::tool_window_frame;
use eframe::egui;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Mode(Mode),
    Dock,
    StretchLeft,
    StretchRight,
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
        ("Dock Active Tool Window", Self::Dock),
        ("Pin Active Docked Tool Window", Self::Mode(Mode::Pinned)),
        (
            "Unpin Active Docked Tool Window",
            Self::Mode(Mode::Unpinned),
        ),
        ("Undock Active Tool Window", Self::Mode(Mode::Undocked)),
        ("Float Active Tool Window", Self::Mode(Mode::Floating)),
        (
            "Show Active Tool Window in Separate Window",
            Self::Mode(Mode::Window),
        ),
        ("Stretch Active Tool Window to Left", Self::StretchLeft),
        ("Stretch Active Tool Window to Right", Self::StretchRight),
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Pinned,
    Unpinned,
    Undocked,
    Floating,
    Window,
}

impl Mode {
    const ALL: [Self; 5] = [
        Self::Pinned,
        Self::Unpinned,
        Self::Undocked,
        Self::Floating,
        Self::Window,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Pinned => "Dock Pinned",
            Self::Unpinned => "Dock Unpinned",
            Self::Undocked => "Undock",
            Self::Floating => "Float",
            Self::Window => "Window",
        }
    }

    fn separate(self) -> bool {
        matches!(self, Self::Floating | Self::Window)
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) heights: [Option<f32>; 9],
    pub(super) rendered_slot: Option<usize>,
    modes: [Mode; 9],
    geometry: [Option<egui::Rect>; 9],
    popup_resize: Option<(Dock, egui::Rect)>,
}

impl State {
    pub(super) fn mode(&self, dock: Dock) -> Mode {
        self.modes[dock_index(dock)]
    }

    fn set_mode(&mut self, dock: Dock, mode: Mode) {
        let index = dock_index(dock);
        self.modes[index] = mode;
        self.geometry[index] = None;
        self.popup_resize = None;
    }
}

impl Workspace {
    pub(super) fn dock_menu_enabled(&self, action: Action) -> bool {
        let Some(dock) = self.dock else { return false };
        if self.notebook_replaces_dock() {
            return false;
        }
        let mode = self.dock_menu.mode(dock);
        match action {
            Action::Mode(next) => next != mode,
            Action::Dock => mode != Mode::Pinned,
            Action::StretchLeft | Action::StretchRight => {
                self.dock_menu.geometry[dock_index(dock)].is_some()
                    && (mode == Mode::Undocked || mode.separate())
            }
        }
    }

    pub(super) fn run_dock_menu(&mut self, action: Action, ctx: &egui::Context) {
        let Some(dock) = self.dock else { return };
        match action {
            Action::Mode(mode) => self.dock_menu.set_mode(dock, mode),
            Action::Dock => self.dock_menu.set_mode(dock, Mode::Pinned),
            Action::StretchLeft | Action::StretchRight => {
                let mode = self.dock_menu.mode(dock);
                let Some(rect) = self.dock_menu.geometry[dock_index(dock)] else {
                    return;
                };
                let stretching_left = action == Action::StretchLeft;
                if mode.separate() {
                    let child = self.dock_viewport_id(dock);
                    let width = (rect.width() + 40.0).min(1800.0);
                    if stretching_left {
                        ctx.send_viewport_cmd_to(
                            child,
                            egui::ViewportCommand::OuterPosition(egui::pos2(
                                rect.right() - width,
                                rect.top(),
                            )),
                        );
                    }
                    ctx.send_viewport_cmd_to(
                        child,
                        egui::ViewportCommand::InnerSize(egui::vec2(width, rect.height())),
                    );
                } else if mode == Mode::Undocked {
                    let bounds = ctx.content_rect().shrink(4.0);
                    self.dock_menu.popup_resize =
                        Some((dock, stretch(rect, bounds, stretching_left)));
                }
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn show_detached_dock(
        &mut self,
        ctx: &egui::Context,
        enabled: bool,
        dock: Dock,
        mode: Mode,
    ) {
        // Detached tools have an extra row for the mode menu and Dock button.
        let terminal_min_height = (dock == Dock::Terminal).then(|| {
            self.terminal.min_dock_height()
                + crate::theme::CONTROL_HEIGHT
                + ctx.style().spacing.item_spacing.y
        });
        if mode == Mode::Undocked {
            let parent = self.viewport_id();
            let screen = ctx.content_rect();
            let width = (screen.width() * 0.62).clamp(300.0, 620.0);
            let mut shown = true;
            let mut builder = egui::Window::new(self.detached_dock_title(dock))
                .id(egui::Id::new((parent, "undocked", dock_index(dock))))
                .open(&mut shown)
                .default_pos(egui::pos2(
                    screen.right() - width - 18.0,
                    screen.bottom() - 355.0,
                ))
                .default_size(egui::vec2(width, 290.0))
                .max_size(egui::vec2(screen.width() - 16.0, screen.height() - 70.0))
                .frame(tool_window_frame(ctx));
            if let Some(height) = terminal_min_height {
                builder = builder.min_height(height);
            }
            if let Some((selected, geometry)) = self.dock_menu.popup_resize.take()
                && selected == dock
            {
                builder = builder
                    .current_pos(geometry.min)
                    .fixed_size(geometry.size());
            }
            if let Some(result) = builder.show(ctx, |ui| {
                self.detached_dock_modes(ui, dock, parent);
                self.dock_content(ui, dock, enabled);
            }) {
                self.dock_menu.geometry[dock_index(dock)] = Some(result.response.rect);
                if self.dock_menu.mode(dock) == Mode::Undocked {
                    self.handle_unpinned_dock(ctx, result.response.rect);
                }
            }
            if !shown {
                self.hide_dock();
            }
            return;
        }

        let child = self.dock_viewport_id(dock);
        let parent = self.viewport_id();
        let builder = egui::ViewportBuilder::default()
            .with_title(format!(
                "{} — {} tool",
                self.detached_dock_title(dock),
                self.project.name
            ))
            .with_inner_size([660.0, 390.0])
            .with_min_inner_size([320.0, terminal_min_height.unwrap_or(195.0)])
            .with_window_level(if mode == Mode::Floating {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            });
        ctx.show_viewport_immediate(child, builder, |ctx, class| {
            if class == egui::ViewportClass::Embedded {
                self.show_detached_dock(ctx, enabled, dock, Mode::Undocked);
                return;
            }
            let (closed, rect) = ctx.input(|input| {
                let info = input.viewport();
                (info.close_requested(), info.inner_rect)
            });
            if closed {
                self.hide_dock();
                ctx.send_viewport_cmd_to(parent, egui::ViewportCommand::Focus);
                ctx.request_repaint_of(parent);
                return;
            }
            self.dock_menu.geometry[dock_index(dock)] = rect;
            egui::CentralPanel::default()
                .frame(tool_window_frame(ctx))
                .show(ctx, |ui| {
                    self.detached_dock_modes(ui, dock, parent);
                    self.dock_content(ui, dock, enabled);
                });
        });
    }

    pub(super) fn handle_unpinned_dock(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        if !egui::Popup::is_any_open(ctx)
            && ctx.input(|input| {
                input.pointer.any_pressed()
                    && input
                        .pointer
                        .interact_pos()
                        .is_some_and(|position| !rect.contains(position))
            })
        {
            self.hide_dock();
        }
    }

    pub(super) fn dock_modes(&mut self, ui: &mut egui::Ui, dock: Dock, parent: egui::ViewportId) {
        let mode = self.dock_menu.mode(dock);
        for candidate in Mode::ALL {
            if ui
                .selectable_label(candidate == mode, candidate.title())
                .clicked()
            {
                self.dock_menu.set_mode(dock, candidate);
                ui.ctx().request_repaint_of(parent);
                if !candidate.separate() {
                    ui.ctx()
                        .send_viewport_cmd_to(parent, egui::ViewportCommand::Focus);
                }
                ui.close();
            }
        }
    }

    fn detached_dock_modes(&mut self, ui: &mut egui::Ui, dock: Dock, parent: egui::ViewportId) {
        let mode = self.dock_menu.mode(dock);
        ui.horizontal(|ui| {
            crate::theme::menu_button(ui, mode.title(), |ui| {
                self.dock_modes(ui, dock, parent);
            });
            if ui.button("Dock").clicked() {
                self.dock_menu.set_mode(dock, Mode::Pinned);
                ui.ctx().request_repaint_of(parent);
                ui.ctx()
                    .send_viewport_cmd_to(parent, egui::ViewportCommand::Focus);
            }
        });
    }

    fn dock_viewport_id(&self, dock: Dock) -> egui::ViewportId {
        egui::ViewportId::from_hash_of((self.viewport_id(), "tool-window", dock_index(dock)))
    }

    fn detached_dock_title(&self, dock: Dock) -> &'static str {
        match dock {
            Dock::Output => "Task Output",
            Dock::Debug => "Debug",
            Dock::Developer => "Developer Tools",
            Dock::Terminal => "Terminal",
            Dock::Git => "Git",
            Dock::Commit => "Commit",
            Dock::Code => "Code Results",
            Dock::Find => "Find",
            Dock::ViewTools => "View Tools",
        }
    }
}

pub(super) fn dock_index(dock: Dock) -> usize {
    match dock {
        Dock::Output => 0,
        Dock::Debug => 1,
        Dock::Developer => 2,
        Dock::Terminal => 3,
        Dock::Git => 4,
        Dock::Code => 5,
        Dock::Find => 6,
        Dock::ViewTools => 7,
        Dock::Commit => 8,
    }
}

fn stretch(mut rect: egui::Rect, bounds: egui::Rect, left: bool) -> egui::Rect {
    if left {
        rect.min.x = (rect.min.x - 40.0).max(bounds.min.x);
    } else {
        rect.max.x = (rect.max.x + 40.0).min(bounds.max.x);
    }
    rect
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docking_mode_is_local_to_each_tool_in_each_workspace() {
        let mut state = State::default();
        state.set_mode(Dock::Git, Mode::Floating);
        assert_eq!(state.mode(Dock::Git), Mode::Floating);
        assert_eq!(state.mode(Dock::Find), Mode::Pinned);
        assert_eq!(State::default().mode(Dock::Git), Mode::Pinned);
    }

    #[test]
    fn stretching_an_undocked_tool_keeps_the_opposite_edge() {
        let pane = egui::Rect::from_min_max(egui::pos2(16.0, 40.0), egui::pos2(400.0, 350.0));
        let bounds = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(420.0, 400.0));
        let left = stretch(pane, bounds, true);
        let right = stretch(pane, bounds, false);
        assert_eq!(left.min, egui::pos2(0.0, pane.top()));
        assert_eq!(left.max, pane.max);
        assert_eq!(right.min, pane.min);
        assert_eq!(right.max, egui::pos2(420.0, pane.bottom()));
    }
}
