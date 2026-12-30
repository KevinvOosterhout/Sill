use crate::{
    editing::{SourceBuffer, byte_at},
    intelligence::Action as CodeAction,
};
use eframe::egui::{
    self, PointerButton, Rect, Vec2,
    text::{CCursor, CCursorRange, Galley},
    text_edit::TextEditOutput,
};
use std::ops::Range;

#[cfg(target_os = "linux")]
mod primary;
#[cfg(target_os = "linux")]
pub(super) use primary::PrimaryPaste;

const MAX_RECTANGLE_ROWS: usize = 1000;

pub(super) enum SourceGesture {
    Preserve,
    Rectangle {
        cursor: CCursorRange,
        other_rows: Vec<Range<usize>>,
    },
    Navigate {
        cursor: CCursor,
        action: CodeAction,
    },
    #[cfg(target_os = "linux")]
    PrimaryPaste(CCursor),
}

pub(super) fn primary_rectangle(
    ui: &egui::Ui,
    output: &TextEditOutput,
    previous_cursor: Option<CCursorRange>,
    source: &SourceBuffer<'_>,
    column_mode: bool,
) -> Option<SourceGesture> {
    let response = &output.response;
    let button = PointerButton::Primary;
    let (pressed, released, down, modifiers) = ui.input(|input| {
        (
            input.pointer.button_pressed(button),
            input.pointer.button_released(button),
            input.pointer.button_down(button),
            input.modifiers,
        )
    });
    if !pressed && !released && !down {
        return None;
    }
    let id = response.id.with("primary rectangle");
    let anchor = ui.ctx().data_mut(|data| {
        let anchor = data.get_temp::<Vec2>(id);
        if released || pressed {
            data.remove::<Vec2>(id);
        }
        anchor
    });
    let pointer = response.interact_pointer_pos()? - output.galley_pos;
    if pressed && (response.hovered() || response.is_pointer_button_down_on()) {
        let column_drag = column_mode && !modifiers.ctrl && !modifiers.mac_cmd && !modifiers.alt;
        let alt_drag = modifiers.alt && modifiers.shift && !modifiers.ctrl && !modifiers.mac_cmd;
        if column_drag || alt_drag {
            let extend = column_drag && modifiers.shift;
            let corner = if extend {
                previous_cursor.map_or(pointer, |range| {
                    output
                        .galley
                        .pos_from_cursor(range.secondary)
                        .center()
                        .to_vec2()
                })
            } else {
                pointer
            };
            ui.ctx().data_mut(|data| data.insert_temp(id, corner));
            if extend {
                return rectangle(&output.galley, source, corner, pointer);
            }
            if alt_drag {
                return Some(SourceGesture::Preserve);
            }
        }
    }
    if response.dragged_by(button) || response.drag_stopped_by(button) {
        return anchor.and_then(|corner| rectangle(&output.galley, source, corner, pointer));
    }
    None
}

pub(super) fn middle_gesture(
    ui: &egui::Ui,
    output: &TextEditOutput,
    previous_cursor: Option<CCursorRange>,
    source: &SourceBuffer<'_>,
) -> Option<SourceGesture> {
    let response = &output.response;
    let button = PointerButton::Middle;
    let (pressed, released, down, modifiers) = ui.input(|input| {
        (
            input.pointer.button_pressed(button),
            input.pointer.button_released(button),
            input.pointer.button_down(button),
            input.modifiers,
        )
    });
    if !pressed && !released && !down {
        return None;
    }
    let id = response.id.with("middle rectangle");
    let anchor = ui.ctx().data_mut(|data| {
        let anchor = data.get_temp::<Vec2>(id);
        if released {
            data.remove::<Vec2>(id);
        }
        anchor
    });
    let pointer = response.interact_pointer_pos()? - output.galley_pos;
    if response.middle_clicked() {
        if modifiers.alt && modifiers.shift && !modifiers.ctrl && !modifiers.mac_cmd {
            let corner = previous_cursor?.primary;
            let corner = output.galley.pos_from_cursor(corner).center().to_vec2();
            return rectangle(&output.galley, source, corner, pointer);
        }
        let documentation = if cfg!(target_os = "macos") {
            modifiers.ctrl && !modifiers.alt
        } else {
            modifiers.alt && !modifiers.ctrl
        };
        let action = if documentation && !modifiers.shift && !modifiers.mac_cmd {
            Some(CodeAction::Documentation)
        } else if cfg!(target_os = "macos") && !modifiers.any() {
            Some(CodeAction::Definition)
        } else {
            None
        };
        if let Some(action) = action {
            let cursor = output.galley.cursor_from_pos(pointer);
            let caret = output.galley.pos_from_cursor(cursor);
            if (caret.left() - pointer.x).abs() <= 9.0
                && caret.expand(2.0).y_range().contains(pointer.y)
            {
                return Some(SourceGesture::Navigate { cursor, action });
            }
        }
        #[cfg(target_os = "linux")]
        if !modifiers.any() {
            return Some(SourceGesture::PrimaryPaste(
                output.galley.cursor_from_pos(pointer),
            ));
        }
        return Some(SourceGesture::Preserve);
    }
    if pressed && (response.hovered() || response.is_pointer_button_down_on()) {
        if !modifiers.any() {
            ui.ctx().data_mut(|data| data.insert_temp(id, pointer));
        }
        return Some(SourceGesture::Preserve);
    }
    if response.dragged_by(button) || response.drag_stopped_by(button) {
        return anchor
            .and_then(|corner| rectangle(&output.galley, source, corner, pointer))
            .or(Some(SourceGesture::Preserve));
    }
    None
}

fn rectangle(
    galley: &Galley,
    source: &SourceBuffer<'_>,
    anchor: Vec2,
    head: Vec2,
) -> Option<SourceGesture> {
    let last = galley.rows.len().checked_sub(1)?;
    let row_at = |y| {
        galley
            .rows
            .partition_point(|row| row.pos.y + row.size.y < y)
            .min(last)
    };
    let first = row_at(anchor.y);
    let primary = row_at(head.y);
    let selected = if first <= primary {
        first.max((primary + 1).saturating_sub(MAX_RECTANGLE_ROWS))..=primary
    } else {
        primary..=first.min(primary + MAX_RECTANGLE_ROWS - 1)
    };

    let mut remaining = galley.text();
    let mut row_char = 0;
    let mut other_rows = Vec::with_capacity(selected.end() - selected.start());
    let mut primary_cursor = None;
    let mut primary_source = None;
    for (index, row) in galley.rows[..=*selected.end()].iter().enumerate() {
        let count = row.char_count_including_newline();
        let row_byte = galley.text().len() - remaining.len();
        let width_bytes = byte_at(remaining, count);
        let text = &remaining[..width_bytes];
        remaining = &remaining[width_bytes..];
        if selected.contains(&index) {
            let from = row.char_at(anchor.x - row.pos.x);
            let to = row.char_at(head.x - row.pos.x);
            let lo = row_byte + byte_at(text, from.min(to));
            let hi = row_byte + byte_at(text, from.max(to));
            let end = source.source_byte_at_visible_byte(hi, false);
            let start = source.source_byte_at_visible_byte(lo, lo != hi).min(end);
            if index == primary {
                let ccursor = |column| CCursor {
                    index: row_char + column,
                    prefer_next_row: column < row.char_count_excluding_newline(),
                };
                primary_cursor = Some(CCursorRange::two(ccursor(from), ccursor(to)));
                primary_source = Some(start..end);
            } else if other_rows.last() != Some(&(start..end)) {
                other_rows.push(start..end);
            }
        }
        row_char += count;
    }
    let primary_source = primary_source?;
    other_rows.retain(|range| *range != primary_source);
    Some(SourceGesture::Rectangle {
        cursor: primary_cursor?,
        other_rows,
    })
}

pub(super) fn selection_rects(
    galley: &Galley,
    source: &SourceBuffer<'_>,
    ranges: &[Range<usize>],
) -> Vec<[Rect; 2]> {
    if ranges.is_empty() || galley.rows.is_empty() {
        return Vec::new();
    }
    let mut endpoints: Vec<_> = ranges
        .iter()
        .enumerate()
        .flat_map(|(index, range)| {
            [range.start, range.end]
                .into_iter()
                .enumerate()
                .map(move |(side, offset)| (source.visible_byte(offset), index, side))
        })
        .collect();
    endpoints.sort_unstable_by_key(|&(byte, _, _)| byte);
    // Both cursors of every selection share a single walk over displayed text.
    let mut chars = galley.text().char_indices().peekable();
    let mut cursor = 0;
    let mut row_number = 0;
    let mut row_start = 0;
    let mut rects = vec![[Rect::NOTHING; 2]; ranges.len()];
    for (byte, index, side) in endpoints {
        while chars.next_if(|&(at, _)| at < byte).is_some() {
            cursor += 1;
        }
        let row = loop {
            let row = &galley.rows[row_number];
            if cursor <= row_start + row.char_count_excluding_newline()
                || row_number + 1 == galley.rows.len()
            {
                break row;
            }
            row_start += row.char_count_including_newline();
            row_number += 1;
        };
        let x = row.x_offset(cursor - row_start);
        rects[index][side] =
            Rect::from_min_max(egui::pos2(x, row.min_y()), egui::pos2(x, row.max_y()));
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::TextBuffer;

    #[test]
    fn secondary_selection_geometry_matches_text_cursor_geometry() {
        let context = egui::Context::default();
        let mut text = "first\nαβγ bracket text\nthird line\nlast row\n".to_owned();
        let mut folds =
            std::iter::once(text.find('\n').unwrap()..text.find("\nthird").unwrap()).collect();
        let source = SourceBuffer::new(&mut text, &mut folds);
        let last = source.source.find("last").unwrap();
        let ranges = [last + 1..last + 4, 0..5, 6..6, last - 5..last];
        let _ = context.run(egui::RawInput::default(), |ctx| {
            let galley = ctx.fonts_mut(|fonts| {
                fonts.layout(
                    source.as_str().to_owned(),
                    egui::FontId::monospace(13.0),
                    egui::Color32::WHITE,
                    55.0,
                )
            });
            let expected: Vec<_> = ranges
                .iter()
                .map(|range| {
                    [range.start, range.end].map(|byte| galley.pos_from_cursor(source.cursor(byte)))
                })
                .collect();
            assert_eq!(selection_rects(&galley, &source, &ranges), expected);
        });
    }
}
