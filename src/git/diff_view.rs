use crate::theme;
use eframe::egui::{self, RichText};
use std::hash::Hash;
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Patch {
    text: String,
    rows: Vec<Row>,
    digits: usize,
    hunks: Vec<(usize, usize)>,
    identity: u64,
    pairs: Vec<(Option<usize>, Option<usize>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    text: Range<usize>,
    old: u32,
    new: u32,
    kind: Kind,
    no_newline: bool,
    block: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Metadata,
    Context,
    Removed,
    Added,
}

#[derive(Default)]
struct LineRange {
    next: u32,
    remaining: u32,
}

impl LineRange {
    fn parse(text: &str, prefix: char) -> Option<Self> {
        let text = text.strip_prefix(prefix)?;
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        let next: u32 = start.parse().ok()?;
        let remaining: u32 = count.parse().ok()?;
        next.checked_add(remaining)?;
        Some(Self { next, remaining })
    }

    fn take(&mut self) -> u32 {
        let number = self.next;
        self.next += 1;
        self.remaining -= 1;
        number
    }
}

impl Patch {
    pub fn new(text: String) -> Self {
        let mut rows = Vec::new();
        let mut removed: Vec<Row> = Vec::new();
        let mut added: Vec<Row> = Vec::new();
        let mut old = LineRange::default();
        let mut new = LineRange::default();
        let mut offset = 0;
        let mut next_block = 0;
        let mut last_kind = Kind::Metadata;
        for raw in text.split_inclusive('\n') {
            let line = raw
                .strip_suffix('\n')
                .map_or(raw, |line| line.strip_suffix('\r').unwrap_or(line));
            let mut row = Row {
                text: offset..offset + line.len(),
                old: 0,
                new: 0,
                kind: Kind::Metadata,
                no_newline: false,
                block: None,
            };
            offset += raw.len();

            if line == "\\ No newline at end of file" {
                let last = match last_kind {
                    Kind::Removed => removed.last_mut(),
                    Kind::Added => added.last_mut(),
                    _ => rows.last_mut(),
                };
                if let Some(last) = last {
                    last.no_newline = true;
                    continue;
                }
            }

            match line.as_bytes().first() {
                Some(b'-') if old.remaining > 0 => {
                    row.old = old.take();
                    row.kind = Kind::Removed;
                    row.text.start += 1;
                    last_kind = row.kind;
                    removed.push(row);
                    continue;
                }
                Some(b'+') if new.remaining > 0 => {
                    row.new = new.take();
                    row.kind = Kind::Added;
                    row.text.start += 1;
                    last_kind = row.kind;
                    added.push(row);
                    continue;
                }
                Some(b' ') if old.remaining > 0 && new.remaining > 0 => {
                    row.old = old.take();
                    row.new = new.take();
                    row.kind = Kind::Context;
                    row.text.start += 1;
                }
                _ => {
                    if let Some(ranges) = parse_header(line) {
                        (old, new) = ranges;
                        row.block = Some(next_block);
                        next_block += 1;
                    } else {
                        (old, new) = (LineRange::default(), LineRange::default());
                    }
                }
            }
            append_changes(&mut rows, &mut removed, &mut added);
            last_kind = row.kind;
            rows.push(row);
        }
        append_changes(&mut rows, &mut removed, &mut added);
        let max_number = rows
            .iter()
            .map(|row| row.old.max(row.new))
            .max()
            .unwrap_or(1)
            .max(1);
        let digits = (max_number.ilog10() + 1).max(3) as usize;
        let mut pairs = Vec::new();
        let mut hunks = Vec::with_capacity(next_block);
        let mut i = 0;
        while i < rows.len() {
            if rows[i].block.is_some() {
                hunks.push((i, pairs.len()));
            }
            let pair = match rows[i].kind {
                Kind::Removed if rows.get(i + 1).is_some_and(|row| row.kind == Kind::Added) => {
                    i += 1;
                    (Some(i - 1), Some(i))
                }
                Kind::Removed => (Some(i), None),
                Kind::Added => (None, Some(i)),
                _ => (Some(i), Some(i)),
            };
            pairs.push(pair);
            i += 1;
        }
        use std::hash::Hasher;
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut hash);
        Self {
            identity: hash.finish(),
            hunks,
            text,
            rows,
            digits,
            pairs,
        }
    }

    fn comment_menu(
        &self,
        response: egui::Response,
        row: &Row,
        comments: &mut Option<&mut Vec<super::workflows::LineComment>>,
    ) {
        if let Some(items) = comments
            && row.new > 0
        {
            theme::context_menu(&response).show(|ui| {
                if let Some(mut item) = self.comment(row) {
                    if ui
                        .add_enabled(items.len() < 30, egui::Button::new("Add review comment"))
                        .clicked()
                    {
                        items.push(item);
                        ui.close();
                    } else if ui
                        .add_enabled(items.len() < 30, egui::Button::new("Suggest replacement"))
                        .clicked()
                    {
                        item.body = format!(
                            "```suggestion\n{}\n```",
                            self.text[row.text.clone()]
                                .chars()
                                .take(3500)
                                .collect::<String>()
                        );
                        items.push(item);
                        ui.close();
                    }
                }
            });
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn ui(&self, ui: &mut egui::Ui, id: impl Hash) {
        self.ui_with_blocks(ui, id, None::<fn(&mut egui::Ui, usize)>);
    }

    pub fn ui_with_blocks(
        &self,
        ui: &mut egui::Ui,
        id: impl Hash,
        block_actions: Option<impl FnMut(&mut egui::Ui, usize)>,
    ) {
        self.display(ui, id, block_actions, None, false);
    }

    /// The caller owns inclusion flags. This view never writes or stages files.
    pub(crate) fn edit_review(&self, ui: &mut egui::Ui, id: impl Hash, included: &mut [bool]) {
        debug_assert_eq!(included.len(), self.hunks.len());
        let nav = ui.make_persistent_id(("diff-navigation", &id, self.identity));
        let current = ui.data(|d| d.get_temp::<usize>(nav)).unwrap_or(0);
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::Enter))
            && let Some(value) = included.get_mut(current)
        {
            *value = !*value;
        }
        let split = ui.make_persistent_id("side-by-side");
        self.display(
            ui,
            id,
            Some(|ui: &mut egui::Ui, index: usize| {
                let active = ui.data(|d| d.get_temp::<usize>(nav)).unwrap_or(0) == index;
                let label = format!("Change {}", index + 1);
                let text = if active {
                    RichText::new(label)
                        .strong()
                        .color(ui.visuals().hyperlink_color)
                } else {
                    RichText::new(label)
                };
                if ui.checkbox(&mut included[index], text).changed() {
                    ui.data_mut(|d| d.insert_temp(nav, index));
                }
                if ui.data(|d| d.get_temp::<bool>(split)).unwrap_or_default() {
                    let row = &self.rows[self.hunks[index].0];
                    ui.weak(&self.text[row.text.clone()]);
                }
            }),
            None,
            true,
        );
    }

    pub(super) fn review(
        &self,
        ui: &mut egui::Ui,
        url: &str,
        comments: &mut Vec<super::workflows::LineComment>,
    ) {
        self.display(
            ui,
            ("git-pr-diff", url),
            None::<fn(&mut egui::Ui, usize)>,
            Some(comments),
            false,
        );
    }

    fn comment(&self, row: &Row) -> Option<super::workflows::LineComment> {
        if row.new == 0 {
            return None;
        }
        let header = self.text[..row.text.start]
            .rsplit_once("\ndiff --git ")
            .map_or(&self.text[..row.text.start], |(_, s)| s);
        let path = header
            .lines()
            .find_map(|line| line.strip_prefix("+++ b/"))?
            .trim_end_matches('\t');
        if path.is_empty() || path.split('/').any(|part| matches!(part, ".." | "." | "")) {
            return None;
        }
        Some(super::workflows::LineComment {
            path: path.to_owned(),
            line: row.new,
            body: String::new(),
        })
    }

    fn display(
        &self,
        ui: &mut egui::Ui,
        id: impl Hash,
        mut block_actions: Option<impl FnMut(&mut egui::Ui, usize)>,
        mut comments: Option<&mut Vec<super::workflows::LineComment>>,
        editing: bool,
    ) {
        let nav = ui.make_persistent_id(("diff-navigation", &id, self.identity));
        let mut selected = ui.data(|d| d.get_temp::<usize>(nav));
        let mut jump = None;
        let key = ui.make_persistent_id("side-by-side");
        let mut split = ui.data(|d| d.get_temp::<bool>(key)).unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            if ui.checkbox(&mut split, "Side by side").changed() {
                ui.data_mut(|d| d.insert_temp(key, split));
                jump = selected;
            }
            if !self.hunks.is_empty() {
                let previous = ui.small_button("Previous hunk").clicked()
                    || editing
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F7));
                let next = ui.small_button("Next hunk").clicked()
                    || editing
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F7));
                let count = self.hunks.len();
                if previous || next {
                    let index = if previous {
                        selected.unwrap_or(0).checked_sub(1).unwrap_or(count - 1)
                    } else {
                        selected.map_or(usize::from(editing) % count, |i| (i + 1) % count)
                    };
                    selected = Some(index);
                    jump = selected;
                    ui.data_mut(|d| d.insert_temp(nav, index));
                }
                ui.weak(selected.map_or_else(
                    || format!("{count} hunks"),
                    |i| format!("{} / {count}", i + 1),
                ));
            }
            if comments.is_some() {
                ui.weak("Right-click a new or context line to comment");
            }
        });
        if split {
            let height = ui.text_style_height(&egui::TextStyle::Monospace).max(23.);
            let colors = theme::colors(ui.ctx());
            let mut scroll = egui::ScrollArea::vertical().id_salt(("split-patch", id));
            if let Some(i) = jump {
                scroll = scroll.vertical_scroll_offset(
                    self.hunks[i].1 as f32 * (height + ui.spacing().item_spacing.y),
                );
            }
            scroll.show_rows(ui, height, self.pairs.len(), |ui, range| {
                for (left, right) in &self.pairs[range] {
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), height),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            if let Some((index, actions)) = left
                                .and_then(|i| self.rows[i].block)
                                .zip(block_actions.as_mut())
                            {
                                actions(ui, index);
                                return;
                            }
                            let width = (ui.available_width() - ui.spacing().item_spacing.x) * 0.5;
                            for (old, index) in [(true, *left), (false, *right)] {
                                let Some(row) = index.map(|i| &self.rows[i]) else {
                                    ui.allocate_space(egui::vec2(width, height));
                                    continue;
                                };
                                let color = match row.kind {
                                    Kind::Removed => colors.error,
                                    Kind::Added => colors.success,
                                    _ => ui.visuals().text_color(),
                                };
                                let text = &self.text[row.text.clone()];
                                let label = format!(
                                    "{:>4} {}",
                                    line_number(if old { row.old } else { row.new }),
                                    text.chars().take(4000).collect::<String>()
                                );
                                let response = ui
                                    .add_sized(
                                        [width, height],
                                        egui::Label::new(
                                            RichText::new(&label).monospace().color(color),
                                        )
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                    )
                                    .on_hover_text(label);
                                if !old {
                                    self.comment_menu(response, row, &mut comments);
                                }
                            }
                        },
                    );
                }
            });
            return;
        }
        if self.is_empty() {
            ui.weak("No text changes.");
            return;
        }
        let line_height = ui.text_style_height(&egui::TextStyle::Monospace);
        let row_height = if block_actions.is_some() {
            line_height.max(22.0)
        } else {
            line_height
        };
        let width = ui.available_width();
        let colors = theme::colors(ui.ctx());
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.spacing_mut().interact_size.y = row_height;
            let mut scroll = egui::ScrollArea::both()
                .id_salt(("git-patch", id))
                .auto_shrink([false, false]);
            if let Some(i) = jump {
                scroll = scroll.vertical_scroll_offset(self.hunks[i].0 as f32 * row_height);
            }
            scroll.show_rows(ui, row_height, self.rows.len(), |ui, range| {
                for row in &self.rows[range] {
                    let tone = match row.kind {
                        Kind::Added => Some(colors.success),
                        Kind::Removed => Some(colors.error),
                        Kind::Metadata | Kind::Context => None,
                    };
                    let background = tone.map(|_| ui.painter().add(egui::Shape::Noop));
                    let response = ui
                        .horizontal(|ui| {
                            if let Some((index, actions)) = row.block.zip(block_actions.as_mut()) {
                                ui.spacing_mut().button_padding.y = 1.0;
                                actions(ui, index);
                            } else {
                                let old = line_number(row.old);
                                let new = line_number(row.new);
                                let digits = self.digits;
                                preview_label(
                                    ui,
                                    &format!(" {old:>digits$} {new:>digits$} "),
                                    ui.visuals().weak_text_color(),
                                )
                                .on_hover_text("Old and new line numbers");
                            }
                            let text = &self.text[row.text.clone()];
                            let end = text
                                .char_indices()
                                .nth(4_000)
                                .map_or(text.len(), |(end, _)| end);
                            let text_color = match row.kind {
                                Kind::Metadata => ui.visuals().weak_text_color(),
                                _ => tone.unwrap_or_else(|| ui.visuals().text_color()),
                            };
                            let response = preview_label(ui, &text[..end], text_color);
                            if comments.is_some() && row.new > 0 {
                                self.comment_menu(
                                    response.interact(egui::Sense::click()),
                                    row,
                                    &mut comments,
                                );
                            }
                            if row.no_newline {
                                preview_label(
                                    ui,
                                    "No newline at end of file",
                                    ui.visuals().weak_text_color(),
                                );
                            }
                        })
                        .response;
                    if let Some((background, tone)) = background.zip(tone) {
                        let mut rect = response.rect;
                        rect.set_width(rect.width().max(width));
                        ui.painter().set(
                            background,
                            egui::Shape::rect_filled(rect, 0.0, tone.gamma_multiply(0.13)),
                        );
                    }
                }
            });
        });
    }
}

fn line_number(number: u32) -> String {
    if number == 0 {
        String::new()
    } else {
        number.to_string()
    }
}

fn preview_label(ui: &mut egui::Ui, text: &str, color: egui::Color32) -> egui::Response {
    ui.add(
        egui::Label::new(RichText::new(text).monospace().color(color))
            .wrap_mode(egui::TextWrapMode::Extend),
    )
}

fn parse_header(line: &str) -> Option<(LineRange, LineRange)> {
    let (ranges, _) = line.strip_prefix("@@ ")?.split_once(" @@")?;
    let (old, new) = ranges.split_once(' ')?;
    Some((LineRange::parse(old, '-')?, LineRange::parse(new, '+')?))
}

fn append_changes(rows: &mut Vec<Row>, removed: &mut Vec<Row>, added: &mut Vec<Row>) {
    let mut before = removed.drain(..);
    let mut after = added.drain(..);
    for _ in 0..before.len().max(after.len()) {
        rows.extend(before.next());
        rows.extend(after.next());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_replacements_and_numbers_each_side_across_hunks_and_files() {
        let patch = Patch::new(concat!(
            "diff --git a/a b/a\n--- a/a\n+++ b/a\n",
            "@@ -8,4 +10,5 @@\n keep\n--- before\n-old second\n+++ after\n+new second\n+extra\n end\n",
            "@@ -37 +40 @@\n-last\n\\ No newline at end of file\n+final\n",
            "diff --git a/b b/b\n--- /dev/null\n+++ b/b\n@@ -0,0 +1 @@\n+created\n",
        ).into());
        assert_eq!(patch.hunks.len(), 3);
        for (number, &(row, pair)) in patch.hunks.iter().enumerate() {
            assert_eq!(patch.rows[row].block, Some(number));
            assert_eq!(patch.pairs[pair], (Some(row), Some(row)));
        }
        let shown: Vec<_> = patch
            .rows
            .iter()
            .filter(|row| row.kind != Kind::Metadata)
            .map(|row| {
                (
                    row.old,
                    row.new,
                    &patch.text()[row.text.clone()],
                    row.no_newline,
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (8, 10, "keep", false),
                (9, 0, "-- before", false),
                (0, 11, "++ after", false),
                (10, 0, "old second", false),
                (0, 12, "new second", false),
                (0, 13, "extra", false),
                (11, 14, "end", false),
                (37, 0, "last", true),
                (0, 40, "final", false),
                (0, 1, "created", false),
            ]
        );
    }
}

#[test]
fn inline_comments_target_the_right_revision_and_file() {
    let patch=Patch::new("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-first\n+second\ndiff --git a/b b/b\n--- a/b\n+++ b/b\n@@ -2 +7 @@\n-old\n+new\n".into());
    let last = patch.rows.last().unwrap();
    let item = patch.comment(last).unwrap();
    assert_eq!((item.path.as_str(), item.line), ("b", 7));
    assert!(patch.comment(&patch.rows[patch.rows.len() - 2]).is_none());
    assert_eq!(patch.pairs.last(), Some(&(Some(10), Some(11))));
}
