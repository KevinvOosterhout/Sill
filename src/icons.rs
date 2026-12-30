use crate::editor::Syntax;
use std::path::Path;

use eframe::egui::{
    self, Atom, Button, Color32, Id, InnerResponse, Painter, Pos2, Stroke, Ui, Widget, WidgetText,
    containers::menu::{MenuState, SubMenu, SubMenuButton},
    vec2,
};

#[derive(Clone, Copy)]
pub(crate) enum Icon {
    Project,
    Hide,
    Maximize,
    Restore,
    Collapse,
    Reveal,
    Cargo,
    Find,
    Replace,
    ChevronUp,
    ChevronDown,
    Back,
    Forward,
    Git,
    Commit,
    Fetch,
    Pull,
    Push,
    Merge,
    Rebase,
    Diff,
    Plus,
    Minus,
    StageAll,
    UnstageAll,
    Tag,
    Problems,
    Terminal,
    Run,
    Debug,
    Stop,
    Build,
    Test,
    Configure,
    File,
    Dockerfile,
    NewFile,
    NewFolder,
    Save,
    Close,
    Cut,
    Copy,
    Paste,
    Undo,
    Redo,
    Refresh,
    History,
    Edit,
    Split,
    Pin,
    Trash,
    Code,
    More,
    Select,
    Help,
}

const SLOT_ID: &str = "action-icon";

pub(crate) struct IconButton {
    icon: Option<Icon>,
    button: Button<'static>,
}

pub(crate) fn button(icon: impl Into<Option<Icon>>, label: impl Into<WidgetText>) -> IconButton {
    IconButton {
        icon: icon.into(),
        button: Button::new((Atom::custom(Id::new(SLOT_ID), [16.0, 16.0]), label.into())),
    }
}

pub(crate) fn action_button(icon: Icon, label: &str) -> IconButton {
    button(icon, label).style(|button| {
        button.min_size(vec2(
            crate::theme::ACTION_MIN_WIDTH,
            crate::theme::CONTROL_HEIGHT,
        ))
    })
}

pub(crate) fn primary_action(
    ui: &mut Ui,
    enabled: bool,
    icon: Icon,
    label: &str,
) -> egui::Response {
    crate::theme::primary_action_widget(ui, enabled, action_button(icon, label))
}

pub(crate) fn toolbar(ui: &mut Ui, enabled: bool, icon: Icon, label: &str) -> egui::Response {
    let response = ui.add_enabled(
        enabled,
        IconButton {
            icon: Some(icon),
            button: Button::new(Atom::custom(Id::new(SLOT_ID), [16.0, 16.0]))
                .frame_when_inactive(false)
                .min_size(vec2(24.0, 24.0)),
        },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response.on_hover_text(label).on_disabled_hover_text(label)
}

pub(crate) fn file_label(
    ui: &mut Ui,
    path: &Path,
    syntax: Syntax,
    label: impl Into<WidgetText>,
) -> egui::Response {
    let output = Button::new((Atom::custom(Id::new(SLOT_ID), [18.0, 16.0]), label.into()))
        .truncate()
        .sense(egui::Sense::click_and_drag())
        .frame_when_inactive(false)
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .atom_ui(ui);
    if let Some(rect) = output.rect(Id::new(SLOT_ID)) {
        paint_file_icon(
            ui.painter(),
            rect.center(),
            path,
            syntax,
            crate::theme::colors(ui.ctx()),
        );
    }
    output.response
}

pub(crate) fn paint_file_type(
    painter: &Painter,
    center: Pos2,
    path: &Path,
    colors: crate::theme::UiPalette,
) {
    paint_file_icon(painter, center, path, Syntax::from_path(path), colors);
}

fn paint_file_icon(
    painter: &Painter,
    center: Pos2,
    path: &Path,
    syntax: Syntax,
    colors: crate::theme::UiPalette,
) {
    if syntax == Syntax::Dockerfile {
        paint(painter, Icon::Dockerfile, center, colors.number);
        return;
    }
    match syntax {
        Syntax::Rust => {
            // Reuse the same outline across the file tree, search results and tabs.
            static GEAR: std::sync::LazyLock<[egui::Vec2; 24]> = std::sync::LazyLock::new(|| {
                std::array::from_fn(|i| {
                    let radius = if i % 2 == 0 { 7.3 } else { 5.5 };
                    egui::Vec2::angled(std::f32::consts::TAU * i as f32 / 24.0) * radius
                })
            });
            painter.add(egui::Shape::closed_line(
                GEAR.iter().map(|offset| center + *offset).collect(),
                Stroke::new(1.15_f32, colors.warning),
            ));
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                "R",
                egui::FontId::monospace(10.0),
                colors.warning,
            );
            return;
        }
        Syntax::Python => {
            for (sign, color) in [(1.0, colors.accent), (-1.0, colors.warning)] {
                let block = |x, y, w, h| {
                    egui::Rect::from_center_size(center + vec2(x, y) * sign, vec2(w, h))
                };
                painter.rect_filled(block(0.0, -3.8, 8.5, 6.4), 2, color);
                painter.rect_filled(block(-5.3, 0.1, 3.6, 7.2), 2, color);
                painter.circle_filled(center + vec2(-1.9, -5.0) * sign, 0.85, colors.canvas);
            }
            return;
        }
        Syntax::JavaScript | Syntax::TypeScript => {
            let (letters, fill) = if syntax == Syntax::JavaScript {
                ("JS", Color32::from_rgb(240, 207, 90))
            } else {
                ("TS", Color32::from_rgb(107, 171, 241))
            };
            painter.rect_filled(
                egui::Rect::from_center_size(center, vec2(15.0, 15.0)),
                3,
                fill,
            );
            painter.text(
                center + vec2(0.5, 0.5),
                egui::Align2::CENTER_CENTER,
                letters,
                egui::FontId::monospace(10.0),
                Color32::from_rgb(28, 32, 40),
            );
            return;
        }
        _ => {}
    }
    let (glyph, color) = match path.extension().and_then(|ext| ext.to_str()) {
        Some("vue") => ("V", colors.success),
        Some("css" | "scss" | "less") => ("#", colors.success),
        Some("json" | "jsonc") => ("{}", colors.warning),
        Some("toml" | "yml" | "yaml") => ("≡", colors.accent),
        Some("sql") => ("DB", colors.number),
        Some("sh" | "zsh" | "bash") => (">_", colors.success),
        Some("png" | "jpg" | "jpeg" | "svg" | "webp" | "gif") => ("img", colors.keyword),
        Some("md" | "markdown") => ("M", colors.accent),
        Some("html" | "htm" | "xml") => ("<>", colors.keyword),
        _ => {
            paint(painter, Icon::File, center, colors.muted);
            return;
        }
    };
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        glyph,
        egui::FontId::monospace(if glyph.len() > 2 { 9. } else { 11. }),
        color,
    );
}

impl IconButton {
    pub(crate) fn style(mut self, apply: impl FnOnce(Button<'static>) -> Button<'static>) -> Self {
        self.button = apply(self.button);
        self
    }
}

impl Widget for IconButton {
    fn ui(self, ui: &mut Ui) -> egui::Response {
        let output = self.button.atom_ui(ui);
        if let Some(icon) = self.icon
            && let Some(rect) = output.rect(Id::new(SLOT_ID))
        {
            let color = ui.style().interact(&output.response).fg_stroke.color;
            paint(ui.painter(), icon, rect.center(), color);
        }
        output.response
    }
}

pub(crate) fn submenu<R>(
    ui: &mut Ui,
    icon: impl Into<Option<Icon>>,
    label: &str,
    content: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<Option<R>> {
    let open = MenuState::from_ui(ui, |state, _| {
        state.open_item == Some(SubMenu::id_from_widget_id(ui.next_auto_id()))
    });
    let inactive = ui.visuals().widgets.inactive;
    if open {
        ui.visuals_mut().widgets.inactive = ui.visuals().widgets.open;
    }
    let response =
        ui.add(button(icon, label).style(|button| button.right_text(SubMenuButton::RIGHT_ARROW)));
    ui.visuals_mut().widgets.inactive = inactive;
    let inner = SubMenu::new().show(ui, &response, content);
    InnerResponse::new(inner.map(|popup| popup.inner), response)
}

pub(crate) fn paint_disclosure(painter: &Painter, center: Pos2, expanded: bool, color: Color32) {
    let vertices = if expanded {
        [vec2(-3.0, -1.5), vec2(0.0, 2.0), vec2(3.0, -1.5)]
    } else {
        [vec2(-1.5, -3.0), vec2(2.0, 0.0), vec2(-1.5, 3.0)]
    };
    painter.add(egui::Shape::line(
        vertices.map(|point| center + point).into(),
        Stroke::new(1.2_f32, color),
    ));
}

pub(crate) fn paint(painter: &Painter, icon: Icon, center: Pos2, color: Color32) {
    let line = |points: &[(f32, f32)], closed| {
        let points = points.iter().map(|&(x, y)| center + vec2(x, y)).collect();
        let stroke = Stroke::new(1.5_f32, color);
        painter.add(if closed {
            egui::Shape::closed_line(points, stroke)
        } else {
            egui::Shape::line(points, stroke)
        });
    };
    let point = |x, y| center + vec2(x, y);
    let stroke = Stroke::new(1.5_f32, color);
    match icon {
        Icon::Maximize | Icon::Restore => {
            let offset = if matches!(icon, Icon::Restore) {
                line(
                    &[
                        (-3.0, -5.0),
                        (-3.0, -6.0),
                        (6.0, -6.0),
                        (6.0, 3.0),
                        (5.0, 3.0),
                    ],
                    false,
                );
                1.0
            } else {
                0.0
            };
            painter.rect_stroke(
                egui::Rect::from_center_size(
                    point(-offset, offset),
                    vec2(11.0 - offset, 11.0 - offset),
                ),
                1,
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        Icon::Commit => {
            line(&[(-6.0, 0.0), (-2.0, 4.0), (6.0, -4.0)], false);
        }
        Icon::Fetch | Icon::Pull | Icon::Push => {
            let direction = if matches!(icon, Icon::Push) {
                -1.0
            } else {
                1.0
            };
            line(&[(0.0, -6.0 * direction), (0.0, 2.5 * direction)], false);
            line(
                &[
                    (-3.5, -direction),
                    (0.0, 2.5 * direction),
                    (3.5, -direction),
                ],
                false,
            );
            if matches!(icon, Icon::Fetch) {
                line(&[(-6.0, 2.0), (-6.0, 6.0), (6.0, 6.0), (6.0, 2.0)], false);
            } else {
                line(&[(-5.0, 6.0), (5.0, 6.0)], false);
            }
        }
        Icon::Merge | Icon::Rebase => {
            let x = if matches!(icon, Icon::Merge) {
                -3.5
            } else {
                3.5
            };
            line(&[(x, -4.5), (x, 4.5)], false);
            line(&[(-x, 3.5), (-x, 0.0), (x, -4.5)], false);
            line(&[(x - 3.0, -2.0), (x, -5.0), (x + 3.0, -2.0)], false);
            painter.circle_stroke(point(-x, 5.0), 1.2, stroke);
        }
        Icon::Diff => {
            line(&[(-6.0, -5.5), (6.0, -5.5), (6.0, 5.5), (-6.0, 5.5)], true);
            line(&[(0.0, -5.5), (0.0, 5.5)], false);
            line(&[(-4.2, -1.5), (-1.8, -1.5)], false);
            line(&[(1.8, 1.5), (4.2, 1.5)], false);
        }
        Icon::Plus | Icon::Minus | Icon::StageAll | Icon::UnstageAll => {
            let stacked = matches!(icon, Icon::StageAll | Icon::UnstageAll);
            let y = if stacked { -2.0 } else { 0.0 };
            line(&[(-5.0, y), (5.0, y)], false);
            if matches!(icon, Icon::Plus | Icon::StageAll) {
                line(&[(0.0, y - 4.0), (0.0, y + 4.0)], false);
            }
            if stacked {
                line(&[(-5.0, 5.5), (5.0, 5.5)], false);
            }
        }
        Icon::Tag => {
            line(
                &[
                    (-6.0, -6.0),
                    (0.0, -6.0),
                    (6.0, 0.0),
                    (0.0, 6.0),
                    (-6.0, 0.0),
                ],
                true,
            );
            painter.circle_filled(point(-3.0, -3.0), 1.15, color);
        }
        Icon::Hide => {
            painter.line_segment([point(-5.0, 0.0), point(5.0, 0.0)], stroke);
        }
        Icon::Collapse => {
            for direction in [-1.0, 1.0] {
                painter.add(egui::Shape::line(
                    vec![
                        point(-4.0, 5.0 * direction),
                        point(0.0, 2.0 * direction),
                        point(4.0, 5.0 * direction),
                    ],
                    stroke,
                ));
            }
        }
        Icon::Reveal => {
            painter.circle_stroke(center, 4.3, stroke);
            painter.circle_filled(center, 1.25, color);
            for axis in [vec2(1.0, 0.0), vec2(0.0, 1.0)] {
                for direction in [-1.0, 1.0] {
                    painter.line_segment(
                        [
                            center + axis * (4.4 * direction),
                            center + axis * (6.4 * direction),
                        ],
                        stroke,
                    );
                }
            }
        }
        Icon::Project => {
            painter.add(egui::Shape::closed_line(
                vec![
                    point(-7.0, -5.0),
                    point(-2.0, -5.0),
                    point(0.0, -3.0),
                    point(7.0, -3.0),
                    point(7.0, 5.0),
                    point(-7.0, 5.0),
                ],
                stroke,
            ));
        }
        Icon::Find => {
            painter.circle_stroke(point(-1.0, -1.0), 4.2, stroke);
            painter.line_segment([point(2.0, 2.0), point(5.5, 5.5)], stroke);
        }
        Icon::Replace => {
            line(&[(-5.0, -3.0), (5.0, -3.0), (2.5, -5.5)], false);
            line(&[(5.0, -3.0), (2.5, -0.5)], false);
            line(&[(5.0, 3.0), (-5.0, 3.0), (-2.5, 0.5)], false);
            line(&[(-5.0, 3.0), (-2.5, 5.5)], false);
        }
        Icon::ChevronUp | Icon::ChevronDown => {
            let y = if matches!(icon, Icon::ChevronUp) {
                1.0
            } else {
                -1.0
            };
            line(&[(-4.0, 2.0 * y), (0.0, -2.0 * y), (4.0, 2.0 * y)], false);
        }
        Icon::Back | Icon::Forward => {
            let direction = if matches!(icon, Icon::Back) {
                -1.0
            } else {
                1.0
            };
            painter.line_segment([point(-5.0, 0.0), point(5.0, 0.0)], stroke);
            painter.add(egui::Shape::line(
                vec![
                    point(direction * 1.0, -4.0),
                    point(direction * 5.0, 0.0),
                    point(direction * 1.0, 4.0),
                ],
                stroke,
            ));
        }
        Icon::Git => {
            painter.line_segment([point(-4.0, -3.0), point(-4.0, 3.0)], stroke);
            painter.add(egui::Shape::line(
                vec![point(-4.0, 1.0), point(3.0, -0.5), point(4.0, -3.0)],
                stroke,
            ));
            for center in [point(-4.0, -5.0), point(-4.0, 5.0), point(4.0, -5.0)] {
                painter.circle_stroke(center, 1.8, stroke);
            }
        }
        Icon::Problems => {
            painter.circle_stroke(center, 6.3, stroke);
            painter.line_segment([point(0.0, -3.2), point(0.0, 0.5)], stroke);
            painter.circle_filled(point(0.0, 2.9), 0.86, color);
        }
        Icon::Terminal => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, vec2(16.0, 12.0)),
                2,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.add(egui::Shape::line(
                vec![point(-5.0, -2.0), point(-2.0, 0.0), point(-5.0, 2.0)],
                stroke,
            ));
            painter.line_segment([point(0.0, 2.0), point(4.0, 2.0)], stroke);
        }
        Icon::Cargo => {
            painter.add(egui::Shape::closed_line(
                vec![
                    point(0.0, -6.5),
                    point(6.5, -3.2),
                    point(6.5, 3.2),
                    point(0.0, 6.5),
                    point(-6.5, 3.2),
                    point(-6.5, -3.2),
                ],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![point(-6.5, -3.2), point(0.0, 0.0), point(6.5, -3.2)],
                stroke,
            ));
            painter.line_segment([point(0.0, 0.0), point(0.0, 6.5)], stroke);
        }
        Icon::Run => {
            painter.add(egui::Shape::convex_polygon(
                vec![point(-4.0, -6.0), point(6.0, 0.0), point(-4.0, 6.0)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Debug => {
            painter.circle_stroke(point(0.0, 0.0), 4.5, stroke);
            painter.line_segment([point(0.0, -4.5), point(0.0, 4.5)], stroke);
            for x in [-1.0, 1.0] {
                painter.line_segment([point(2.4 * x, -4.0), point(5.2 * x, -7.0)], stroke);
                painter.line_segment([point(4.0 * x, -1.5), point(7.0 * x, -2.0)], stroke);
                painter.line_segment([point(4.0 * x, 1.5), point(7.0 * x, 3.2)], stroke);
            }
        }
        Icon::Stop => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, vec2(10.0, 10.0)),
                1,
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        Icon::Configure => {
            let outer = [
                point(6.0, 0.0),
                point(3.0, 5.2),
                point(-3.0, 5.2),
                point(-6.0, 0.0),
                point(-3.0, -5.2),
                point(3.0, -5.2),
            ];
            painter.add(egui::Shape::closed_line(outer.to_vec(), stroke));
            painter.circle_stroke(center, 2.0, stroke);
        }
        Icon::Build => {
            painter.line_segment(
                [point(-5.0, 6.0), point(3.0, -2.0)],
                Stroke::new(2.0_f32, color),
            );
            painter.add(egui::Shape::closed_line(
                vec![
                    point(-1.0, -6.0),
                    point(0.0, -7.0),
                    point(6.0, -1.0),
                    point(5.0, 0.0),
                ],
                stroke,
            ));
        }
        Icon::Test => {
            painter.add(egui::Shape::line(
                vec![
                    point(-3.0, -6.0),
                    point(3.0, -6.0),
                    point(2.0, -6.0),
                    point(2.0, -1.0),
                    point(6.0, 5.0),
                    point(-6.0, 5.0),
                    point(-2.0, -1.0),
                    point(-2.0, -6.0),
                ],
                stroke,
            ));
            painter.line_segment([point(-3.0, 1.0), point(3.0, 1.0)], stroke);
        }

        Icon::Dockerfile => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    point(-7.0, 0.0),
                    point(4.0, 0.0),
                    point(2.6, 2.8),
                    point(0.5, 4.5),
                    point(-2.8, 4.5),
                    point(-5.4, 3.2),
                ],
                color,
                Stroke::NONE,
            ));
            line(&[(3.2, 1.0), (5.0, -0.5), (7.0, -2.0)], false);
            line(&[(5.0, -0.5), (4.8, -3.2)], false);
            for (x, y) in [(-5.2, -1.7), (-2.4, -1.7), (0.4, -1.7), (-2.4, -4.5)] {
                painter.rect_filled(
                    egui::Rect::from_center_size(point(x, y), vec2(2.1, 2.1)),
                    0.0,
                    color,
                );
            }
        }
        Icon::File | Icon::NewFile => {
            line(
                &[
                    (-5.0, -6.5),
                    (1.0, -6.5),
                    (5.0, -2.5),
                    (5.0, 6.5),
                    (-5.0, 6.5),
                ],
                true,
            );
            line(&[(1.0, -6.5), (1.0, -2.5), (5.0, -2.5)], false);
            if matches!(icon, Icon::NewFile) {
                line(&[(-2.5, 2.0), (2.5, 2.0)], false);
                line(&[(0.0, -0.5), (0.0, 4.5)], false);
            }
        }
        Icon::NewFolder => {
            paint(painter, Icon::Project, center, color);
            line(&[(-2.5, 1.0), (2.5, 1.0)], false);
            line(&[(0.0, -1.5), (0.0, 3.5)], false);
        }
        Icon::Save => {
            line(
                &[
                    (-6.0, -6.0),
                    (3.0, -6.0),
                    (6.0, -3.0),
                    (6.0, 6.0),
                    (-6.0, 6.0),
                ],
                true,
            );
            line(
                &[(-3.0, -6.0), (-3.0, -1.0), (2.0, -1.0), (2.0, -6.0)],
                false,
            );
            line(&[(-3.0, 6.0), (-3.0, 2.0), (3.0, 2.0), (3.0, 6.0)], false);
        }
        Icon::Close => {
            line(&[(-4.5, -4.5), (4.5, 4.5)], false);
            line(&[(-4.5, 4.5), (4.5, -4.5)], false);
        }
        Icon::Cut => {
            painter.circle_stroke(point(-4.0, -3.5), 2.1, stroke);
            painter.circle_stroke(point(-4.0, 3.5), 2.1, stroke);
            line(&[(-2.3, -2.3), (6.0, 4.5)], false);
            line(&[(-2.3, 2.3), (6.0, -4.5)], false);
        }
        Icon::Copy => {
            line(&[(-5.5, 3.0), (-5.5, -6.5), (2.0, -6.5)], false);
            line(&[(-2.5, -3.5), (5.5, -3.5), (5.5, 6.5), (-2.5, 6.5)], true);
        }
        Icon::Paste => {
            line(
                &[
                    (-2.5, -5.0),
                    (-5.0, -5.0),
                    (-5.0, 6.0),
                    (5.0, 6.0),
                    (5.0, -5.0),
                    (2.5, -5.0),
                ],
                false,
            );
            line(
                &[(-2.5, -6.0), (2.5, -6.0), (2.5, -3.0), (-2.5, -3.0)],
                true,
            );
        }
        Icon::Undo | Icon::Redo => {
            let x = if matches!(icon, Icon::Undo) {
                1.0
            } else {
                -1.0
            };
            line(
                &[(-2.0 * x, -6.0), (-6.0 * x, -2.0), (-2.0 * x, 2.0)],
                false,
            );
            line(
                &[
                    (-6.0 * x, -2.0),
                    (2.0 * x, -2.0),
                    (5.0 * x, -0.5),
                    (6.0 * x, 2.0),
                    (6.0 * x, 5.0),
                ],
                false,
            );
        }
        Icon::History | Icon::Refresh => {
            painter.circle_stroke(center, 5.6, stroke);
            if matches!(icon, Icon::History) {
                line(&[(0.0, -3.4), (0.0, 0.0), (2.8, 1.4)], false);
            } else {
                line(&[(2.0, -5.0), (5.8, -3.0), (6.4, -7.0)], false);
                line(&[(-2.0, 5.0), (-5.8, 3.0), (-6.4, 7.0)], false);
            }
        }
        Icon::Edit => {
            line(
                &[
                    (-5.5, 5.5),
                    (-4.2, 1.5),
                    (3.8, -6.5),
                    (6.5, -3.8),
                    (-1.5, 4.2),
                ],
                true,
            );
            line(&[(1.8, -4.5), (4.5, -1.8)], false);
        }
        Icon::Split => {
            line(&[(-6.0, -5.5), (6.0, -5.5), (6.0, 5.5), (-6.0, 5.5)], true);
            line(&[(0.0, -5.5), (0.0, 5.5)], false);
        }
        Icon::Pin => {
            line(
                &[
                    (-3.0, -6.0),
                    (3.0, -6.0),
                    (2.0, -2.0),
                    (4.0, 1.5),
                    (-4.0, 1.5),
                    (-2.0, -2.0),
                ],
                true,
            );
            line(&[(0.0, 1.5), (0.0, 6.5)], false);
        }
        Icon::Trash => {
            line(&[(-6.0, -4.0), (6.0, -4.0)], false);
            line(
                &[(-2.0, -4.0), (-2.0, -6.0), (2.0, -6.0), (2.0, -4.0)],
                false,
            );
            line(&[(-4.5, -4.0), (-3.5, 6.0), (3.5, 6.0), (4.5, -4.0)], false);
        }
        Icon::Code => {
            line(&[(-3.2, -3.7), (-6.3, 0.0), (-3.2, 3.7)], false);
            line(&[(3.2, -3.7), (6.3, 0.0), (3.2, 3.7)], false);
            line(&[(1.3, -5.5), (-1.3, 5.5)], false);
        }
        Icon::More => {
            for x in [-4.5, 0.0, 4.5] {
                painter.circle_filled(point(x, 0.0), 1.1, color);
            }
        }
        Icon::Select => {
            for x in [-5.5, 5.5] {
                for y in [-5.5, 5.5] {
                    line(&[(x, y * 0.45), (x, y), (x * 0.45, y)], false);
                }
            }
        }
        Icon::Help => {
            painter.circle_stroke(center, 6.3, stroke);
            line(
                &[
                    (-2.2, -2.3),
                    (-1.4, -3.6),
                    (0.8, -3.6),
                    (2.0, -2.1),
                    (1.4, -0.8),
                    (0.0, 0.0),
                    (0.0, 1.0),
                ],
                false,
            );
            painter.circle_filled(point(0.0, 3.2), 0.85, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dockerfiles_and_associated_tabs_use_the_container_icon() {
        let ctx = egui::Context::default();
        let render = |name, syntax| {
            ctx.run(egui::RawInput::default(), |ctx| {
                let painter = ctx.layer_painter(egui::LayerId::background());
                let path = Path::new(name);
                let colors = crate::theme::colors(ctx);
                let center = Pos2::new(12.0, 12.0);
                if let Some(syntax) = syntax {
                    paint_file_icon(&painter, center, path, syntax, colors);
                } else {
                    paint_file_type(&painter, center, path, colors);
                }
            })
            .shapes
            .into_iter()
            .map(|shape| shape.shape)
            .collect::<Vec<_>>()
        };

        let dockerfile = render("Dockerfile", None);
        assert_eq!(dockerfile, render("Dockerfile.dev", None));
        assert_eq!(dockerfile, render("build.DOCKERFILE", None));
        assert_eq!(dockerfile, render("Containerfile", None));
        assert_eq!(dockerfile, render("custom", Some(Syntax::Dockerfile)));
        assert_ne!(dockerfile, render(".dockerignore", None));
    }
}
