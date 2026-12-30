use super::*;

impl Workspace {
    pub(super) fn toolbar(&mut self, ctx: &egui::Context, artwork: &mut ArtworkCache, inset: f32) {
        let colors = theme::colors(ctx);
        let compact = ctx.style().spacing.interact_size.y < theme::CONTROL_HEIGHT;
        let height = if compact { 38.0 } else { theme::TOOLBAR_HEIGHT };
        egui::TopBottomPanel::top("workspace-toolbar")
            .exact_height(height)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(colors.header)
                    .inner_margin(egui::Margin::symmetric(theme::PANEL_INSET, 0)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().icon_spacing = ui.spacing().item_spacing.x;
                ui.horizontal_centered(|ui| {
                    ui.add_space(inset);
                    self.project_menu(ui, ctx, artwork);
                    if !self.view_appearance.interface.hide_branch
                        && let Some(branch) = self.git.branch()
                    {
                        let label = view_appearance::short_label(branch, false);
                        ui.scope(|ui| {
                            ui.set_max_width((ui.available_width() - 416.0).clamp(76.0, 180.0));
                            self.git.branch_widget(ui, &label, self.editor.has_dirty());
                        });
                    }
                    if self.window_menu.classic() || !self.editor.tab_preferences().0 {
                        for (icon, label, action) in [
                            (ToolIcon::Back, "Back", WorkspaceAction::NavigateBack),
                            (
                                ToolIcon::Forward,
                                "Forward",
                                WorkspaceAction::NavigateForward,
                            ),
                        ] {
                            let response = ui.add_enabled_ui(self.action_enabled(action), |ui| {
                                if self.window_menu.classic() && ui.available_width() > 420.0 {
                                    ui.add(quiet_button(label))
                                } else {
                                    icon_button(ui, icon, label, false, None)
                                }
                            });
                            if response.inner.clicked() {
                                self.run_action(action, ctx);
                            }
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let more =
                            icon_button(ui, ToolIcon::More, "More Task Actions", false, None);
                        theme::menu(&more).show(|ui| {
                            self.workspace_action_menu(
                                ui,
                                &[
                                    ("Build Project", "", WorkspaceAction::Run(RunKind::Build)),
                                    ("Run Tests", "", WorkspaceAction::Run(RunKind::Test)),
                                ],
                            );
                            ui.separator();
                            if ui.button("Configure Tasks…").clicked() {
                                self.open_task_configurations();
                                ui.close();
                            }
                        });
                        if !self.view_appearance.interface.hide_tasks {
                            self.task_controls(ui);
                        }
                        if !self.view_appearance.interface.hide_search_path {
                            self.search_path(ui);
                        }
                    });
                });
            });
    }

    fn task_controls(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let colors = theme::colors(&ctx);
        let running = self.selected_running_target();
        let restart = self.selected_restart_target();
        let wide = ui.available_width() >= 490.0;
        let width = (ui.available_width() * 0.19).clamp(108.0, 146.0);
        let edge = if running.is_some() {
            colors.success
        } else {
            colors.line
        };
        egui::Frame::new()
            .fill(colors.panel)
            .corner_radius(7)
            .stroke(Stroke::new(1.0_f32, edge))
            .inner_margin(egui::Margin::symmetric(5, 2))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if let Some(target) = running
                    && icon_button(ui, ToolIcon::Stop, "Stop selected task", false, None).clicked()
                {
                    self.select_process(target);
                    self.stop_target(target);
                }
                if ui
                    .add_enabled_ui(!self.debugger.active(), |ui| {
                        icon_button(
                            ui,
                            ToolIcon::Debug,
                            &self.keymap.tooltip(
                                "Debug selected configuration",
                                "Debug Selected Configuration",
                                "Shift+F9",
                            ),
                            false,
                            None,
                        )
                    })
                    .inner
                    .clicked()
                {
                    self.start_debug(&ctx);
                }

                if let Some(target) = restart {
                    if icon_button(
                        ui,
                        ToolIcon::Refresh,
                        "Restart running configuration",
                        false,
                        None,
                    )
                    .clicked()
                    {
                        self.restart_target(target, &ctx);
                    }
                } else {
                    let enabled = self.project.configs.get(self.selected_config).is_some()
                        && running.is_none();
                    let label =
                        self.keymap
                            .tooltip("Start selected configuration", "Run", "Shift+F10");
                    let run = ui
                        .add_enabled_ui(enabled, |ui| {
                            let width = if wide { 58.0 } else { 32.0 };
                            let response = ui.add_sized(
                                [width, theme::CONTROL_HEIGHT],
                                egui::Button::new("").frame_when_inactive(false),
                            );
                            let center = response.rect.center();
                            icons::paint(
                                ui.painter(),
                                ToolIcon::Run,
                                center - vec2((width - 32.0) / 2.0, 0.0),
                                colors.success,
                            );
                            if wide {
                                ui.painter().text(
                                    center + vec2(9.0, 0.0),
                                    egui::Align2::CENTER_CENTER,
                                    "Run",
                                    egui::TextStyle::Button.resolve(ui.style()),
                                    colors.text,
                                );
                            }
                            response.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, &label)
                            });
                            response.on_hover_text(label)
                        })
                        .inner;
                    if run.clicked() {
                        self.start(self.selected_config);
                    }
                }
                ui.scope(|ui| {
                    ui.set_max_width(width);
                    let inactive = &mut ui.visuals_mut().widgets.inactive;
                    inactive.weak_bg_fill = colors.panel;
                    inactive.bg_stroke = Stroke::NONE;
                    let config_exists = !self.project.configs.is_empty();
                    let selected_name = self
                        .project
                        .configs
                        .get(self.selected_config)
                        .map(|config| config.name.as_str())
                        .unwrap_or("No configurations");
                    let picker = egui::ComboBox::from_id_salt("launch-configuration")
                        .width(ui.available_width())
                        .truncate()
                        .selected_text(selected_name)
                        .show_ui(ui, |ui| {
                            for (index, config) in self.project.configs.iter().enumerate() {
                                if ui
                                    .selectable_value(
                                        &mut self.selected_config,
                                        index,
                                        &config.name,
                                    )
                                    .changed()
                                {
                                    self.output_kind = config.kind;
                                    if config.kind == RunKind::Run
                                        && let Some(id) =
                                            self.run_for_configuration(config).map(|run| run.id)
                                    {
                                        self.runs.selected = Some(id);
                                    }
                                }
                            }
                            if config_exists {
                                ui.separator();
                            }
                            let configure = ui.button("Configure Tasks…").clicked();
                            if configure {
                                ui.close();
                            }
                            configure
                        });
                    if let Some(selected) = self.project.configs.get(self.selected_config) {
                        picker.response.on_hover_text(&selected.name);
                    }
                    if picker.inner.unwrap_or(false) {
                        self.open_task_configurations();
                    }
                });
            });
    }

    fn search_path(&mut self, ui: &mut egui::Ui) {
        let space = ui.available_rect_before_wrap();
        let width = (space.width() - 12.0).clamp(0.0, 330.0);
        if width < 24.0 {
            return;
        }
        let half = width / 2.0;
        let x = ui
            .ctx()
            .content_rect()
            .center()
            .x
            .clamp(space.left() + half, space.right() - half);
        let rect = egui::Rect::from_center_size(pos2(x, space.center().y), vec2(width, 30.0));
        #[cfg(target_os = "macos")]
        for (i, area) in [
            space.with_max_x(rect.left()),
            space.with_min_x(rect.right()),
        ]
        .into_iter()
        .enumerate()
        {
            let drag = ui.interact(
                area,
                ui.id().with(("titlebar-drag", i)),
                egui::Sense::click_and_drag(),
            );
            if drag.drag_started() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            if drag.double_clicked() {
                let maximized = ui.input(|input| input.viewport().maximized == Some(true));
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
            }
        }
        // The path can occupy nearly all of the draggable title bar at narrow widths.
        let sense = if cfg!(target_os = "macos") {
            egui::Sense::click_and_drag()
        } else {
            egui::Sense::click()
        };
        let response = ui.interact(rect, ui.id().with("searchable-path"), sense);
        #[cfg(target_os = "macos")]
        if response.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Search Everywhere")
        });
        let colors = theme::colors(ui.ctx());
        let border = if response.hovered() || response.has_focus() {
            colors.accent
        } else {
            colors.line
        };
        let painter = ui.painter_at(rect);
        painter.rect(
            rect,
            8,
            colors.panel,
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        icons::paint(
            &painter,
            ToolIcon::Find,
            pos2(rect.left() + 16.0, rect.center().y),
            colors.muted,
        );
        let mut right = rect.right() - 8.0;
        if width >= 265.0 {
            let keys = self
                .keymap
                .shortcut_label("Search Everywhere…", "Cmd/Ctrl+Shift+P");
            let shortcut = keys.split(" / ").next().unwrap_or_default();
            let hint = painter.layout_no_wrap(
                search_tools::parse_shortcut(shortcut)
                    .map_or_else(|| shortcut.to_owned(), |key| ui.ctx().format_shortcut(&key)),
                egui::TextStyle::Small.resolve(ui.style()),
                colors.muted,
            );
            if !shortcut.is_empty() && hint.size().x < width * 0.4 {
                let pos = pos2(
                    right - hint.size().x - 4.0,
                    rect.center().y - hint.size().y / 2.0,
                );
                painter.rect_stroke(
                    egui::Rect::from_min_size(pos, hint.size()).expand2(vec2(4.0, 2.0)),
                    4,
                    Stroke::new(1.0_f32, colors.line),
                    egui::StrokeKind::Inside,
                );
                painter.galley(pos, hint, colors.muted);
                right = pos.x - 12.0;
            }
        }
        let text_rect = rect.with_min_x(rect.left() + 31.0).with_max_x(right);
        if text_rect.width() > 20.0 {
            self.editor
                .paint_toolbar_path(ui, text_rect, &self.project.root);
        }
        self.editor.path_menu(&response, &self.project.root);
        let response = response.on_hover_ui(|ui| {
            ui.label(self.keymap.tooltip(
                "Search Everywhere",
                "Search Everywhere…",
                "Cmd/Ctrl+Shift+P",
            ));
            if let Some(path) = self.editor.active_path() {
                ui.weak(path.display().to_string());
            }
        });
        if response.clicked() {
            self.search_gesture(ui.ctx());
        }
    }
}
