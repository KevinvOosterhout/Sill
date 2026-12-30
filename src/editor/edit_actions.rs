use super::{Editor, Position, Span, check_source};
use eframe::egui::FontId;
use std::fmt::Write as _;
use std::{io, ops::Range, path::Path};

impl Editor {
    pub(crate) fn has_hidden_tabs(&self) -> bool {
        !self.panes[self.active_pane].hidden_tabs.is_empty()
    }

    pub(crate) fn hidden_tabs(&self) -> Vec<super::TabTarget> {
        self.panes[self.active_pane]
            .hidden_tabs
            .iter()
            .filter_map(|&index| self.documents.get(index))
            .map(|doc| super::TabTarget {
                path: doc.path.clone(),
                pane: self.active_pane,
            })
            .collect()
    }

    pub(crate) fn active_selection_range(&self) -> Option<Range<usize>> {
        self.active_document()?.views[self.active_pane]
            .selection
            .clone()
    }

    pub(crate) fn active_caret_offset(&self) -> usize {
        let Some(view) = self
            .active_document()
            .map(|doc| &doc.views[self.active_pane])
        else {
            return 0;
        };
        view.selection.as_ref().map_or(0, |range| {
            if view.selection_backwards {
                range.start
            } else {
                range.end
            }
        })
    }

    pub(crate) fn selected_source(&self) -> Option<&str> {
        self.active_document()?
            .text
            .get(self.active_selection_range()?)
            .filter(|text| !text.is_empty())
    }

    pub(crate) fn select_source_range(&mut self, range: Range<usize>) {
        let Some(document) = self.active_document() else {
            return;
        };
        if document.text.get(range.clone()).is_some() {
            let span = Span {
                start: Position::at(&document.text, range.start),
                end: Position::at(&document.text, range.end),
            };
            self.jump_to_line(span.start);
            self.jump = Some(span);
        }
    }

    pub(crate) fn rich_source(&self) -> Option<(String, String)> {
        let document = self.active_document()?;
        let text = if let Some(selection) = self.selected_source() {
            selection
        } else {
            let caret = self.active_caret_offset();
            let start = document.text[..caret]
                .rfind('\n')
                .map_or(0, |offset| offset + 1);
            let end = document.text[caret..]
                .find('\n')
                .map_or(document.text.len(), |offset| caret + offset);
            &document.text[start..end]
        };
        let job = document
            .syntax
            .highlight(text, &FontId::monospace(12.0), &self.palette);
        let color = self.palette.background;
        let mut html = format!(
            "<pre style=\"font-family:monospace;white-space:pre-wrap;background-color:#{:02x}{:02x}{:02x}\">",
            color.r(),
            color.g(),
            color.b()
        );
        for section in job.sections {
            let color = section.format.color;
            write!(
                html,
                "<span style=\"color:#{:02x}{:02x}{:02x}\">",
                color.r(),
                color.g(),
                color.b()
            )
            .ok()?;
            html.push_str(&crate::editing::escape_xml(&text[section.byte_range]));
            html.push_str("</span>");
        }
        html.push_str("</pre>");
        Some((text.to_owned(), html))
    }

    pub(crate) fn insert_at_selection(&mut self, text: String) -> io::Result<()> {
        let Some(document) = self.active_document() else {
            return Ok(());
        };
        let range = self.active_selection_range().unwrap_or_default();
        self.apply_completion(
            crate::lsp::TextEdit {
                range: Span {
                    start: Position::at(&document.text, range.start),
                    end: Position::at(&document.text, range.end),
                },
                new_text: text,
            },
            Vec::new(),
        )
    }

    pub(crate) fn replace_active_version(
        &mut self,
        path: &Path,
        revision: u64,
        text: String,
    ) -> io::Result<()> {
        if !self
            .active_document()
            .is_some_and(|doc| doc.path == path && doc.revision == revision)
        {
            return Err(io::Error::other(
                "The file changed. Reopen this action to review the latest contents.",
            ));
        }
        check_source(text.as_bytes())?;
        self.replace_active_text(text);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    #[test]
    fn hidden_editor_tabs_are_the_tabs_clipped_by_the_strip() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut editor = Editor::default();
        for index in 0..8 {
            let file = project
                .path()
                .join(format!("document-with-long-name-{index}.txt"));
            std::fs::write(&file, "notes")?;
            editor.open(&file)?;
        }
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(355.0, 330.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    editor.tab_bar(ui, 0, project.path());
                });
            },
        );
        let hidden = editor.hidden_tabs();
        assert!(editor.has_hidden_tabs());
        assert!(hidden.len() < 8);
        assert!(editor.activate_tab(&hidden[0]));
        assert_eq!(editor.active_path(), Some(hidden[0].path.as_path()));
        Ok(())
    }

    #[test]
    fn versioned_editor_replacement_preserves_existing_text_after_a_stale_review() -> io::Result<()>
    {
        let project = tempfile::tempdir()?;
        let path = project.path().join("notes.csv");
        std::fs::write(&path, "original")?;
        let path = path.canonicalize()?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let revision = editor.active_document().unwrap().revision;
        editor.replace_active_version(&path, revision, "working copy".into())?;
        assert!(
            editor
                .replace_active_version(&path, revision, "stale table".into())
                .is_err()
        );
        let document = editor.active_document().unwrap();
        assert_eq!(document.text, "working copy");
        assert!(document.history.has_undo(&document.text));
        assert_eq!(std::fs::read_to_string(path)?, "original");
        Ok(())
    }
}
