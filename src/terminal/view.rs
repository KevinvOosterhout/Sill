use super::Session;
use crate::theme::UiPalette;
use alacritty_terminal::{
    event::WindowSize,
    index::{Column, Point, Side},
    term::{self, cell::Flags, color::Colors},
    vte::ansi::{Color, CursorShape, NamedColor},
};
use eframe::egui::{self, Color32, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};

pub(super) struct Geometry {
    pub rect: Rect,
    pub window: WindowSize,
    cell: Vec2,
}

impl Geometry {
    pub fn new(rect: Rect, cell: Vec2) -> Self {
        Self {
            rect,
            cell,
            window: WindowSize {
                num_cols: (rect.width() / cell.x).floor().clamp(2.0, 512.0) as u16,
                num_lines: (rect.height() / cell.y).floor().clamp(1.0, 512.0) as u16,
                cell_width: cell.x.round().max(1.0) as u16,
                cell_height: cell.y.round().max(1.0) as u16,
            },
        }
    }

    pub fn at(&self, pos: Pos2) -> (Point<usize>, Side) {
        let local = (pos - self.rect.min) / self.cell;
        let row = (local.y as usize).min(self.window.num_lines as usize - 1);
        let col = (local.x as usize).min(self.window.num_cols as usize - 1);
        let edge = if local.x - (col as f32) < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        (Point::new(row, Column(col)), edge)
    }

    fn cell_rect(&self, point: Point<usize>, wide: bool) -> Rect {
        let pos = self.rect.min + self.cell * vec2(point.column.0 as f32, point.line as f32);
        let width = if wide { self.cell.x * 2.0 } else { self.cell.x };
        Rect::from_min_size(pos, vec2(width, self.cell.y))
    }
}

pub(super) fn paint(
    session: &Session,
    ui: &egui::Ui,
    response: &egui::Response,
    geometry: &Geometry,
    font: &FontId,
    focused: bool,
) {
    // The PTY reads the next frame while egui shapes and paints this one.
    let (cells, colors, selection, cursor, offset, blinking) = {
        let term = session.term.lock();
        let content = term.renderable_content();
        let cells = content
            .display_iter
            .map(|indexed| (indexed.point, indexed.cell.clone()))
            .collect::<Vec<_>>();
        (
            cells,
            *content.colors,
            content.selection,
            content.cursor,
            content.display_offset,
            term.cursor_style().blinking,
        )
    };
    let palette = *session.listener.0.palette.lock().unwrap();
    let painter = ui.painter_at(response.rect);
    let cursor_color = palette.resolve(Color::Named(NamedColor::Cursor), Some(&colors));
    let running = session.is_running();
    let mut draw_cursor = running && offset == 0 && cursor.shape != CursorShape::Hidden;
    if draw_cursor && focused && blinking {
        let time = ui.input(|input| input.time);
        let half_seconds = time * 2.0;
        draw_cursor = (half_seconds.floor() as u64).is_multiple_of(2);
        ui.ctx()
            .request_repaint_after_secs(((1.0 - half_seconds.fract()) / 2.0) as f32);
    }
    let mut ime_cursor = geometry.rect.min;
    // Paint a wide cell after the trailing spacer so its background covers both columns.
    for (point, cell) in cells.into_iter().rev() {
        let Some(viewport_point) = term::point_to_viewport(offset, point) else {
            continue;
        };
        let wide = cell.flags.contains(Flags::WIDE_CHAR);
        let cell_rect = geometry.cell_rect(viewport_point, wide);

        let selected = selection.is_some_and(|range| range.contains(point));
        let fg = match cell.fg {
            Color::Named(color) if cell.flags.contains(Flags::DIM) => Color::Named(color.to_dim()),
            Color::Named(color) if cell.flags.contains(Flags::BOLD) => {
                Color::Named(color.to_bright())
            }
            color => color,
        };
        let mut fg = palette.resolve(fg, Some(&colors));
        let mut bg = palette.resolve(cell.bg, Some(&colors));
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let at_cursor = cursor.point == point && offset == 0;
        if at_cursor {
            ime_cursor = cell_rect.min;
        }

        let cursor_shape = if focused {
            cursor.shape
        } else {
            CursorShape::HollowBlock
        };
        if draw_cursor && at_cursor && cursor_shape == CursorShape::Block {
            fg = palette.background;
            bg = cursor_color;
        } else if selected {
            bg = palette.selection;
        }
        if bg != palette.background {
            painter.rect_filled(cell_rect, 0.0, bg);
        }
        if !cell
            .flags
            .intersects(Flags::HIDDEN | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            && (cell.c != ' ' || cell.zerowidth().is_some())
        {
            let mut glyphs = String::new();
            glyphs.push(cell.c);
            if let Some(extra) = cell.zerowidth() {
                glyphs.extend(extra.iter().copied());
            }
            painter.text(
                cell_rect.min + vec2(0.0, 1.0),
                egui::Align2::LEFT_TOP,
                glyphs,
                font.clone(),
                fg,
            );
        }
        if cell
            .flags
            .intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
        {
            let y = if cell.flags.contains(Flags::STRIKEOUT) {
                cell_rect.center().y
            } else {
                cell_rect.bottom() - 2.0
            };
            let color = cell
                .underline_color()
                .map_or(fg, |color| palette.resolve(color, Some(&colors)));
            painter.hline(cell_rect.x_range(), y, Stroke::new(1.0_f32, color));
        }
        if draw_cursor && at_cursor {
            match cursor_shape {
                CursorShape::HollowBlock => {
                    painter.rect_stroke(
                        cell_rect,
                        0.0,
                        Stroke::new(1.0_f32, cursor_color),
                        StrokeKind::Inside,
                    );
                }
                CursorShape::Beam => {
                    painter.vline(
                        cell_rect.left(),
                        cell_rect.y_range(),
                        Stroke::new(1.5_f32, cursor_color),
                    );
                }
                CursorShape::Underline => {
                    painter.hline(
                        cell_rect.x_range(),
                        cell_rect.bottom() - 1.0,
                        Stroke::new(1.5_f32, cursor_color),
                    );
                }
                CursorShape::Block | CursorShape::Hidden => {}
            }
        }
    }
    if focused && running {
        let cursor_rect =
            Rect::from_min_size(pos2(ime_cursor.x, ime_cursor.y), vec2(1.0, geometry.cell.y));
        let to_global = ui
            .ctx()
            .layer_transform_to_global(ui.layer_id())
            .unwrap_or_default();
        ui.output_mut(|output| {
            output.ime = Some(egui::output::IMEOutput {
                rect: to_global * geometry.rect,
                cursor_rect: to_global * cursor_rect,
            });
        });
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Palette {
    ansi: [Color32; 16],
    foreground: Color32,
    background: Color32,
    selection: Color32,
    cursor: Color32,
}

impl Palette {
    pub fn new(theme: UiPalette) -> Self {
        let ansi = if theme == UiPalette::default() {
            [
                theme.canvas,
                theme.error,
                theme.success,
                theme.warning,
                theme.muted,
                theme.accent,
                theme.number,
                theme.text,
                theme.comment,
                Color32::LIGHT_RED,
                Color32::LIGHT_GREEN,
                theme.string,
                Color32::LIGHT_BLUE,
                theme.accent,
                Color32::LIGHT_GRAY,
                Color32::WHITE,
            ]
        } else {
            let bright = |color: Color32| color.lerp_to_gamma(theme.text, 0.3);
            [
                if theme.canvas.intensity() < 0.5 {
                    theme.canvas
                } else {
                    Color32::BLACK
                },
                theme.error,
                theme.success,
                theme.warning,
                theme.function,
                theme.keyword,
                theme.type_name,
                theme.muted,
                theme.comment,
                bright(theme.error),
                bright(theme.success),
                theme.string,
                bright(theme.function),
                bright(theme.keyword),
                bright(theme.type_name),
                theme.text,
            ]
        };
        Self {
            ansi,
            foreground: theme.text,
            background: theme.inset,
            selection: theme.active,
            cursor: theme.accent,
        }
    }

    pub(crate) fn resolve(&self, color: Color, overrides: Option<&Colors>) -> Color32 {
        let index = match color {
            Color::Spec(rgb) => return Color32::from_rgb(rgb.r, rgb.g, rgb.b),
            Color::Named(named) => named as usize,
            Color::Indexed(index) => index.into(),
        };
        overrides.and_then(|colors| colors[index]).map_or_else(
            || self.color(index),
            |rgb| Color32::from_rgb(rgb.r, rgb.g, rgb.b),
        )
    }

    pub fn color(&self, index: usize) -> Color32 {
        match index {
            0..=15 => self.ansi[index],
            16..=231 => {
                let shade = |level| if level == 0 { 0 } else { 55 + 40 * level };
                let index = (index - 16) as u8;
                Color32::from_rgb(shade(index / 36), shade((index / 6) % 6), shade(index % 6))
            }
            232..=255 => Color32::from_gray(8 + ((index - 232) as u8) * 10),
            257 => self.background,
            258 => self.cursor,
            259..=266 => self.ansi[index - 259].lerp_to_gamma(self.background, 0.3),
            267 => self.ansi[15],
            268 => self.foreground.lerp_to_gamma(self.background, 0.3),
            _ => self.foreground,
        }
    }
}
