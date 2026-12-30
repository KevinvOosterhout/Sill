use super::*;

// A path stays valid if another document closes during a drag.
struct TabDrag {
    viewport: egui::ViewportId,
    pane: usize,
    path: PathBuf,
}

impl Editor {
    fn file_tab(
        &self,
        ui: &mut egui::Ui,
        pane: usize,
        position: usize,
        root: &Path,
        hover: Color32,
        inactive_selection: Color32,
    ) -> egui::InnerResponse<(bool, Option<TabAction>)> {
        let tabs = &self.panes[pane].tabs;
        let index = tabs[position];
        let document = &self.documents[index];
        let palette = &self.palette;
        let selected = Some(index) == self.panes[pane].active;
        let pinned = self.convenience.pinned.contains(&document.path);
        let fill = selected.then_some(if pane == self.active_pane {
            palette.active_line
        } else {
            inactive_selection
        });
        let mut label = RichText::new(document.name()).color(if selected {
            palette.text
        } else {
            palette.muted
        });
        if self.convenience.preview[pane].as_ref() == Some(&document.path) {
            label = label.italics();
        }
        if selected || pinned {
            label = label.strong();
        }

        let tab = theme::tab(
            ui,
            fill,
            hover,
            palette.muted,
            document.dirty.then_some(palette.warning),
            |ui| {
                ui.scope(|ui| {
                    ui.set_max_width(196.0);
                    icons::file_label(ui, &document.path, document.syntax(), label)
                })
                .inner
                .on_hover_text(document.path.to_string_lossy())
            },
        );
        let (button, close) = tab.inner;
        if button.drag_started_by(egui::PointerButton::Primary) {
            button.dnd_set_drag_payload(TabDrag {
                viewport: ui.ctx().viewport_id(),
                pane,
                path: document.path.clone(),
            });
        }
        let mut action = if close.clicked() {
            Some(if ui.input(|input| input.modifiers.alt) {
                TabAction::CloseOthers
            } else {
                TabAction::Close
            })
        } else if button.double_clicked() {
            Some(TabAction::KeepPreview)
        } else {
            None
        };
        let select = button.clicked();
        let buttons = button.union(close);
        if buttons.middle_clicked() {
            action = Some(TabAction::Close);
        }
        theme::context_menu(&buttons).show(|ui| {
            if let Some(choice) = tab_menu(
                ui,
                document,
                root,
                self.split.is_some(),
                pinned,
                position,
                tabs.len(),
            ) {
                action = Some(choice);
            }
        });
        egui::InnerResponse::new((select, action), tab.response)
    }

    pub(super) fn tab_bar(&mut self, ui: &mut egui::Ui, pane: usize, root: &Path) {
        let hover = hover_fill(&self.palette);
        let mut select = None;
        let mut drop_at = None;
        let mut action = None;
        let mut hidden_tabs = std::mem::take(&mut self.panes[pane].hidden_tabs);
        hidden_tabs.clear();
        let colors = theme::colors(ui.ctx());
        let compact = self.display.appearance.compact_tabs;
        egui::Frame::new()
            .fill(colors.panel)
            .inner_margin(egui::Margin::symmetric(6, if compact { 2 } else { 5 }))
            .corner_radius(egui::CornerRadius {
                nw: theme::PANEL_RADIUS,
                ne: theme::PANEL_RADIUS,
                ..Default::default()
            })
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.x = 3.0;
                ui.spacing_mut().button_padding.x = 4.0;
                ui.horizontal(|ui| {
                    if self.tab_history
                        && pane == self.appearance_maximized_pane.unwrap_or(0)
                        && ui.available_width() >= 218.0
                    {
                        if icons::toolbar(ui, self.can_navigate_back(), Icon::Back, "Back")
                            .clicked()
                        {
                            self.context_action = Some(EditorContextAction::Back);
                        }
                        if icons::toolbar(ui, self.can_navigate_forward(), Icon::Forward, "Forward")
                            .clicked()
                        {
                            self.context_action = Some(EditorContextAction::Forward);
                        }
                    }
                    let split_button = self.split.is_none() && ui.available_width() >= 185.0;
                    let width = ui.available_width() - if split_button { 28.0 } else { 0.0 };
                    let strip = egui::ScrollArea::horizontal()
                        .max_width(width.max(1.0))
                        .auto_shrink([false, true])
                        .id_salt("editor tabs")
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                let tabs = &self.panes[pane].tabs;
                                let drag = egui::DragAndDrop::payload::<TabDrag>(ui.ctx()).filter(
                                    |drag| {
                                        drag.viewport == ui.ctx().viewport_id() && drag.pane == pane
                                    },
                                );
                                let pointer = drag
                                    .as_ref()
                                    .and_then(|_| ui.input(|i| i.pointer.interact_pos()))
                                    .filter(|pos| ui.clip_rect().contains(*pos));
                                let mut insertion = None;
                                for (position, &index) in tabs.iter().enumerate() {
                                    let document = &self.documents[index];
                                    ui.push_id(&document.path, |ui| {
                                        let selected = Some(index) == self.panes[pane].active;
                                        let result = self.file_tab(
                                            ui,
                                            pane,
                                            position,
                                            root,
                                            hover,
                                            colors.hover,
                                        );
                                        let (clicked, choice) = result.inner;
                                        if clicked {
                                            select = Some(index);
                                        }
                                        if let Some(choice) = choice {
                                            action = Some((index, choice));
                                        }
                                        let response = result.response;
                                        let tab = response.rect;
                                        let visible = ui.clip_rect();
                                        if let Some(pos) = pointer
                                            && tab.y_range().contains(pos.y)
                                            && insertion.is_none()
                                        {
                                            if pos.x < tab.center().x {
                                                insertion = Some((
                                                    position,
                                                    tab.left() - 1.5,
                                                    tab.y_range(),
                                                ));
                                            } else if position + 1 == tabs.len() {
                                                insertion = Some((
                                                    tabs.len(),
                                                    tab.right() + 1.5,
                                                    tab.y_range(),
                                                ));
                                            }
                                        }
                                        if tab.left() < visible.left()
                                            || tab.right() > visible.right()
                                        {
                                            hidden_tabs.push(index);
                                        }
                                        let active_pane = pane == self.active_pane;
                                        if selected
                                            && active_pane
                                            && self.focus_active
                                            && !visible.contains_rect(tab)
                                        {
                                            response.scroll_to_me(Some(egui::Align::Center));
                                        }
                                    });
                                }
                                if let (Some(drag), Some(pos), Some((at, x, y))) =
                                    (drag, pointer, insertion)
                                {
                                    let bounds = ui.clip_rect();
                                    let edge = (bounds.width() * 0.1).min(18.0);
                                    if pos.x < bounds.left() + edge || pos.x > bounds.right() - edge
                                    {
                                        let speed = ui.input(|i| i.stable_dt.min(0.05)) * 320.0;
                                        ui.scroll_with_delta(egui::vec2(
                                            if pos.x < bounds.center().x {
                                                speed
                                            } else {
                                                -speed
                                            },
                                            0.0,
                                        ));
                                    }
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                                    ui.painter().vline(
                                        x.clamp(
                                            bounds.left() + 1.0,
                                            bounds.right().max(bounds.left() + 2.0) - 1.0,
                                        ),
                                        y,
                                        egui::Stroke::new(2.0_f32, colors.accent),
                                    );
                                    if ui.input(|i| i.pointer.primary_released()) {
                                        drop_at = Some((drag, at));
                                    }
                                }
                            });
                        });
                    if !egui::DragAndDrop::has_payload_of_type::<TabDrag>(ui.ctx()) {
                        paint_overflow(
                            ui,
                            strip.inner_rect,
                            strip.state.offset.x,
                            strip.content_size.x,
                            colors.panel,
                        );
                    }
                    if split_button
                        && icons::toolbar(ui, true, Icon::Split, "Split Right").clicked()
                        && let Some(index) = self.panes[pane].active
                    {
                        action = Some((index, TabAction::Split(Split::Right)));
                    }
                });
            });
        self.panes[pane].hidden_tabs = hidden_tabs;
        if let Some((drag, at)) = drop_at {
            let tabs = &mut self.panes[pane].tabs;
            if let Some(from) = tabs
                .iter()
                .position(|&i| self.documents[i].path == drag.path)
            {
                let to = at - usize::from(from < at);
                let index = tabs.remove(from);
                tabs.insert(to, index);
                ui.ctx().request_repaint();
            }
        }
        if let Some(index) = select {
            self.select_tab(pane, index);
            ui.ctx().request_repaint();
        }
        if let Some((index, action)) = action {
            match action {
                TabAction::Close => self.close_tab(pane, index),
                TabAction::CloseAll => self.close_all_tabs(pane),
                TabAction::CloseOthers => self.queue_close_tabs(pane, Some(index), false),
                TabAction::CloseToLeft => self.close_tabs_on_side(pane, index, true),
                TabAction::CloseToRight => self.close_tabs_on_side(pane, index, false),
                TabAction::CloseUnchanged => self.queue_close_tabs(pane, None, true),
                TabAction::Reopen => {
                    if let Err(error) = self.perform(EditorAction::Reopen, ui.ctx()) {
                        self.error = Some(error.to_string());
                    }
                }
                TabAction::Pin => self.toggle_pin(pane, index),
                TabAction::MoveLeft => self.reorder_tab(pane, index, true),
                TabAction::MoveRight => self.reorder_tab(pane, index, false),
                TabAction::MoveToSplit => self.move_tab_other(pane, index),
                TabAction::KeepPreview => self.convenience.preview[pane] = None,
                TabAction::Save => {
                    let path = self.documents[index].path.clone();
                    self.error = self
                        .start_save(ui.ctx(), &[path], true)
                        .err()
                        .map(|error| error.to_string());
                }
                TabAction::Split(split) => {
                    self.select_tab(pane, index);
                    self.split(split);
                }
                TabAction::Unsplit => {
                    self.select_tab(pane, index);
                    self.unsplit();
                }
                TabAction::Context(action) => self.context_action = Some(action),
            }
            ui.ctx().request_repaint();
        }
    }
}

fn paint_overflow(ui: &egui::Ui, rect: egui::Rect, offset: f32, width: f32, color: Color32) {
    for (hidden, x, direction) in [
        (offset, rect.left(), 1.0),
        (width - offset - rect.width(), rect.right(), -1.0),
    ] {
        if hidden <= 0.5 {
            continue;
        }
        let inner = x + direction * hidden.min(16.0).min(rect.width() * 0.3);
        let mut mesh = egui::Mesh::default();
        for (x, color) in [(x, color), (inner, Color32::TRANSPARENT)] {
            mesh.colored_vertex(egui::pos2(x, rect.top()), color);
            mesh.colored_vertex(egui::pos2(x, rect.bottom()), color);
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(2, 1, 3);
        ui.painter().add(mesh);
    }
}
