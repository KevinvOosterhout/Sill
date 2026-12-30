use super::Workspace;
use crate::lsp::Position;
use crate::theme::{self, dialog};
use eframe::egui::{
    self, Key, Modifiers, RichText,
    text::{CCursor, CCursorRange},
};

pub(super) const LINE_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "⌘L"
} else {
    "Ctrl+G"
};
pub(super) const BACK_SHORTCUT: &str = "Cmd/Ctrl+[";
pub(super) const FORWARD_SHORTCUT: &str = "Cmd/Ctrl+]";

pub(super) struct LineDialog {
    query: String,
    focus: bool,
    error: Option<&'static str>,
}

impl Workspace {
    pub(super) fn open_line_dialog(&mut self) {
        if let Some((line, column)) = self.editor.cursor_position() {
            self.go_to_line = Some(LineDialog {
                query: format!("{line}:{column}"),
                focus: true,
                error: None,
            });
        }
    }

    pub(super) fn line_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.go_to_line else {
            return;
        };
        let mut cancel = false;
        let mut submit = false;
        let response = dialog::show(ctx, egui::Id::new("go-to-line"), 320.0, |ui| {
            dialog::heading(ui, "Go to Line");
            let label = ui.label(
                RichText::new("Line or line:column")
                    .small()
                    .color(ui.visuals().weak_text_color()),
            );
            let id = ui.make_persistent_id("line-position");
            if !ui.is_sizing_pass() && std::mem::take(&mut dialog.focus) {
                let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(dialog.query.chars().count()),
                )));
                state.store(ctx, id);
                ui.memory_mut(|memory| memory.request_focus(id));
            }
            let enter = ui.memory(|memory| memory.has_focus(id))
                && shortcut_pressed(ctx, Modifiers::NONE, Key::Enter);
            let input = ui
                .add(
                    theme::text_field(&mut dialog.query)
                        .id(id)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace)
                        .char_limit(24),
                )
                .labelled_by(label.id);
            if input.changed() {
                dialog.error = None;
            }
            if let Some(error) = dialog.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            dialog::footer(ui, |ui| {
                submit = theme::primary_action(ui, true, "Go").clicked() || enter;
                cancel = ui.add(theme::action_button("Cancel")).clicked();
            });
        });

        if cancel || response.should_close() {
            self.go_to_line = None;
            self.editor.focus();
            return;
        }
        if submit && let Some(document) = self.editor.active_document() {
            match target_position(&dialog.query, &document.text) {
                Ok(position) => {
                    self.go_to_line = None;
                    self.editor.jump_to_line(position);
                }
                Err(error) => dialog.error = Some(error),
            }
            ctx.request_repaint();
        }
    }
}

fn target_position(query: &str, text: &str) -> Result<Position, &'static str> {
    let (line, column) = query.trim().split_once(':').unwrap_or((query, "1"));
    let parse = |value: &str| value.trim().parse::<u32>().ok()?.checked_sub(1);
    let (Some(line), Some(column)) = (parse(line), parse(column)) else {
        return Err("Enter a positive line number and optional column.");
    };
    let content = text
        .split('\n')
        .nth(line as usize)
        .ok_or("That line is outside the file.")?;
    Ok(Position {
        line,
        character: Position::clamp_column(column, content),
    })
}

pub(super) fn shortcut_pressed(ctx: &egui::Context, modifiers: Modifiers, key: Key) -> bool {
    ctx.input_mut(|input| {
        let mut pressed = false;
        let option_digit = modifiers == Modifiers::ALT
            && matches!(key, Key::Num1 | Key::Num4 | Key::Num6 | Key::Num9);
        let mut skip_shortcut_text = false;
        input.events.retain(|event| {
            if std::mem::take(&mut skip_shortcut_text) && matches!(event, egui::Event::Text(_)) {
                return false;
            }
            if let egui::Event::Key {
                key: event_key,
                physical_key,
                modifiers: event_modifiers,
                pressed: true,
                repeat,
            } = event
                && (*event_key == key || (option_digit && *physical_key == Some(key)))
                && event_modifiers.matches_exact(modifiers)
            {
                pressed |= !repeat;
                // winit can emit the Option-modified character right after its key event.
                skip_shortcut_text = option_digit;
                return false;
            }
            true
        });
        pressed
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn option_digit_shortcut_consumes_its_generated_character() {
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![
                    egui::Event::Key {
                        key: Key::Slash,
                        physical_key: Some(Key::Num6),
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::ALT,
                    },
                    egui::Event::Text("§".into()),
                    egui::Event::Text("next".into()),
                ],
                ..Default::default()
            },
            |ctx| {
                assert!(shortcut_pressed(ctx, Modifiers::ALT, Key::Num6));
                ctx.input(|input| assert_eq!(input.events, [egui::Event::Text("next".into())]));
            },
        );
    }

    #[test]
    fn line_dialog_opens_with_selected_position_and_submits_with_enter() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("notes.txt");
        fs::write(&path, "first\nsecond\n")?;
        let mut workspace = Workspace::new(crate::project::Project::open(directory.path())?);
        workspace.editor.open(&path)?;
        workspace.open_line_dialog();
        let ctx = egui::Context::default();
        let mut artwork = crate::artwork::ArtworkCache::default();
        let mut render = |workspace: &mut Workspace, events| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.ui(ctx, &mut artwork);
                },
            );
        };
        render(&mut workspace, Vec::new());
        render(&mut workspace, vec![egui::Event::Text("2:2".into())]);
        assert_eq!(workspace.go_to_line.as_ref().unwrap().query, "2:2");
        render(
            &mut workspace,
            vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(workspace.go_to_line.is_none());
        assert!(workspace.editor.can_navigate_back());
        render(&mut workspace, Vec::new());
        render(&mut workspace, Vec::new());
        assert_eq!(workspace.editor.cursor_position(), Some((2, 2)));
        assert!(workspace.editor.active_document().unwrap().focused);
        Ok(())
    }

    #[test]
    fn line_target_handles_crlf_trailing_empty_lines_and_utf16_columns() {
        let text = "first\r\na😀b\r\n";
        assert_eq!(target_position("1", text), Ok(Position::default()));
        assert_eq!(
            target_position("2:4", text),
            Ok(Position {
                line: 1,
                character: 3,
            })
        );
        assert_eq!(
            target_position(" 2 : 99 ", text),
            Ok(Position {
                line: 1,
                character: 4,
            })
        );
        assert_eq!(
            target_position("3:2", text),
            Ok(Position {
                line: 2,
                character: 0,
            })
        );
        for invalid in ["0", "1:0", "4", "1:", "not a line", "1:2:3"] {
            assert!(target_position(invalid, text).is_err());
        }
    }
}
