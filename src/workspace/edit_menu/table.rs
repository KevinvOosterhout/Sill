use crate::editor::Document;
use crate::theme::{self, dialog};
use eframe::egui;
use std::path::{Path, PathBuf};

const MAX_ROWS: usize = 6_000;
const MAX_COLUMNS: usize = 128;
const MAX_CELLS: usize = 30_000;
const PAGE: usize = 24;

pub(super) struct Table {
    pub path: PathBuf,
    pub revision: u64,
    delimiter: u8,
    final_newline: bool,
    rows: Vec<Vec<String>>,
    page: usize,
    editable: bool,
    pub dirty: bool,
    error: Option<String>,
}

pub(super) enum Response {
    Keep,
    Close,
    Apply(String),
}

impl Table {
    pub(super) fn supports(path: &Path) -> bool {
        delimiter(path).is_some()
    }

    pub(super) fn open(doc: &Document, editable: bool) -> Result<Self, &'static str> {
        let delimiter = delimiter(&doc.path).ok_or("Open a CSV or TSV file first.")?;
        let rows = parse(&doc.text, delimiter)?;
        Ok(Self {
            path: doc.path.clone(),
            revision: doc.revision,
            delimiter,
            final_newline: doc.text.ends_with('\n'),
            rows,
            page: 0,
            editable,
            dirty: false,
            error: None,
        })
    }

    pub(super) fn error(&mut self, message: String) {
        self.error = Some(message);
    }

    pub(super) fn draft_text(&self) -> Result<String, &'static str> {
        encode(&self.rows, self.delimiter, self.final_newline)
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context) -> Response {
        let mut outcome = Response::Keep;
        let response = dialog::show(ctx, egui::Id::new("source table"), 760.0, |ui| {
            let title = if self.editable {
                "Edit as Table"
            } else {
                "View as Table"
            };
            if dialog::header(ui, title) {
                outcome = Response::Close;
            }
            ui.label(self.path.file_name().unwrap_or_default().to_string_lossy());
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            let pages = self.rows.len().div_ceil(PAGE).max(1);
            self.page = self.page.min(pages - 1);
            ui.horizontal(|ui| {
                ui.label(format!("{} rows", self.rows.len()));
                if ui
                    .add_enabled(self.page > 0, egui::Button::new("Previous"))
                    .clicked()
                {
                    self.page -= 1;
                }
                ui.label(format!("Page {} of {pages}", self.page + 1));
                if ui
                    .add_enabled(self.page + 1 < pages, egui::Button::new("Next"))
                    .clicked()
                {
                    self.page += 1;
                }
            });
            let mut remove = None;
            let scroll_height = (ctx.content_rect().height() - 230.0).clamp(120.0, 420.0);
            egui::ScrollArea::both()
                .max_height(scroll_height)
                .show(ui, |ui| {
                    let first = self.page * PAGE;
                    for (offset, row) in self.rows.iter_mut().skip(first).take(PAGE).enumerate() {
                        let index = first + offset;
                        ui.push_id(index, |ui| {
                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    [32.0, 22.0],
                                    egui::Label::new((index + 1).to_string()),
                                );
                                for (column, field) in row.iter_mut().enumerate() {
                                    ui.push_id(column, |ui| {
                                        if self.editable {
                                            self.dirty |= ui
                                                .add(
                                                    egui::TextEdit::multiline(field)
                                                        .desired_width(140.0)
                                                        .desired_rows(1)
                                                        .char_limit(65_536),
                                                )
                                                .changed();
                                        } else {
                                            ui.add_sized(
                                                [140.0, 22.0],
                                                egui::Label::new(&*field).selectable(true),
                                            );
                                        }
                                    });
                                }
                                if self.editable && ui.small_button("Remove row").clicked() {
                                    remove = Some(index);
                                }
                            });
                        });
                    }
                });
            if let Some(index) = remove {
                self.rows.remove(index);
                self.dirty = true;
            }
            if self.editable {
                let width = self.rows.last().map_or(1, Vec::len);
                let can_add = self.rows.len() < MAX_ROWS
                    && self.rows.iter().map(Vec::len).sum::<usize>() + width <= MAX_CELLS;
                if ui
                    .add_enabled(can_add, egui::Button::new("Add row"))
                    .clicked()
                {
                    self.rows.push(vec![String::new(); width]);
                    self.page = (self.rows.len() - 1) / PAGE;
                    self.dirty = true;
                }
                dialog::footer(ui, |ui| {
                    if ui.add(theme::action_button("Cancel")).clicked() {
                        outcome = Response::Close;
                    }
                    if theme::primary_action(ui, self.dirty, "Apply to Editor").clicked() {
                        match self.draft_text() {
                            Ok(text) => outcome = Response::Apply(text),
                            Err(error) => self.error = Some(error.into()),
                        }
                    }
                });
            }
        });
        if response.should_close() && matches!(outcome, Response::Keep) {
            Response::Close
        } else {
            outcome
        }
    }
}

fn delimiter(path: &Path) -> Option<u8> {
    let extension = path.extension()?.to_str()?;
    if extension.eq_ignore_ascii_case("csv") {
        Some(b',')
    } else if extension.eq_ignore_ascii_case("tsv") || extension.eq_ignore_ascii_case("tab") {
        Some(b'\t')
    } else {
        None
    }
}

fn parse(source: &str, delimiter: u8) -> Result<Vec<Vec<String>>, &'static str> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cells = 0;
    let mut text = source.as_bytes();
    loop {
        if row.len() >= MAX_COLUMNS || rows.len() >= MAX_ROWS || cells >= MAX_CELLS {
            return Err("This table exceeds the row or column limit.");
        }
        let mut field = Vec::new();
        if let Some(rest) = text.strip_prefix(b"\"") {
            text = rest;
            loop {
                let quote = text
                    .iter()
                    .position(|&byte| byte == b'"')
                    .ok_or("Unterminated quoted field.")?;
                field.extend_from_slice(&text[..quote]);
                text = &text[quote + 1..];
                if let Some(rest) = text.strip_prefix(b"\"") {
                    field.push(b'"');
                    text = rest;
                } else {
                    break;
                }
            }
        } else {
            let end = text
                .iter()
                .position(|&byte| byte == delimiter || byte == b'\n')
                .unwrap_or(text.len());
            if text[..end].contains(&b'"') {
                return Err("A quote inside an unquoted field must be escaped.");
            }
            field.extend_from_slice(&text[..end]);
            text = &text[end..];
        }
        row.push(String::from_utf8(field).map_err(|_| "The table must be UTF-8.")?);
        cells += 1;
        match text.first() {
            Some(&byte) if byte == delimiter => text = &text[1..],
            Some(b'\n') => {
                text = &text[1..];
                rows.push(std::mem::take(&mut row));
                if text.is_empty() {
                    break;
                }
            }
            None => {
                rows.push(row);
                break;
            }
            _ => return Err("Expected a delimiter or a line break after the quoted field."),
        }
    }
    Ok(rows)
}

fn encode(
    rows: &[Vec<String>],
    delimiter: u8,
    final_newline: bool,
) -> Result<String, &'static str> {
    let separator = char::from(delimiter);
    let mut text = String::new();
    for (row_index, row) in rows.iter().enumerate() {
        if row_index > 0 {
            text.push('\n');
        }
        for (index, field) in row.iter().enumerate() {
            if index > 0 {
                text.push(separator);
            }
            if field.contains([separator, '"', '\n', '\r']) {
                text.push('"');
                for ch in field.chars() {
                    if ch == '"' {
                        text.push('"');
                    }
                    text.push(ch);
                }
                text.push('"');
            } else {
                text.push_str(field);
            }
            if text.len() >= crate::editor::MAX_FILE_BYTES {
                return Err("The edited table exceeds the editor file size limit.");
            }
        }
    }
    if final_newline && !rows.is_empty() {
        text.push('\n');
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_preserve_empty_cells_and_quoted_unicode_multiline_fields() {
        let source = "name,description,\n0,\"X, \"\"🫧\"\"\nsecond\",end\n";
        let rows = parse(source, b',').unwrap();
        assert_eq!(rows[0], ["name", "description", ""]);
        assert_eq!(rows[1], ["0", "X, \"🫧\"\nsecond", "end"]);
        assert_eq!(encode(&rows, b',', true).unwrap(), source);
        assert!(parse("a,\"unterminated", b',').is_err());
    }
}
