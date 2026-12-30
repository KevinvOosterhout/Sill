use crate::{
    lsp::{self, Position},
    theme::{self, dialog},
};
use eframe::egui;
use regex::Regex;
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
};

const MAX_FRAMES: usize = 2_000;

#[derive(Default)]
pub(super) struct Stack {
    input: String,
    frames: Vec<Frame>,
    parsed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Frame {
    pub path: PathBuf,
    pub position: Position,
}

impl Stack {
    pub(super) fn show(&mut self, ctx: &egui::Context, root: &Path) -> (bool, Option<Frame>) {
        let response = dialog::show(ctx, egui::Id::new("analyze-stack"), 620.0, |ui| {
            let close = dialog::header(ui, "Analyze Stack Trace or Thread Dump");
            if ui
                .add(
                    theme::text_area(&mut self.input)
                        .desired_rows(7)
                        .desired_width(f32::INFINITY)
                        .char_limit(64 * 1024)
                        .hint_text("Paste a Python, Rust, or JavaScript stack trace"),
                )
                .changed()
            {
                self.parsed = false;
                self.frames.clear();
            }
            if theme::primary_action(ui, !self.input.is_empty(), "Analyze").clicked() {
                self.frames = frames(&self.input, root);
                self.parsed = true;
            }
            if self.frames.is_empty() && self.parsed {
                ui.label("The trace contains no project source locations.");
            }
            let mut selected = None;
            egui::ScrollArea::vertical()
                .max_height(dialog::remaining_height(ui, 0.0).clamp(0.0, 240.0))
                .show(ui, |ui| {
                    for frame in &self.frames {
                        let path = frame.path.strip_prefix(root).unwrap_or(&frame.path);
                        if ui
                            .button(format!(
                                "{}:{}:{}",
                                path.display(),
                                frame.position.line + 1,
                                frame.position.character + 1
                            ))
                            .clicked()
                        {
                            selected = Some(frame.clone());
                        }
                    }
                });
            (close, selected)
        });
        (
            response.inner.0 || response.should_close(),
            response.inner.1,
        )
    }
}

fn frames(text: &str, root: &Path) -> Vec<Frame> {
    static PYTHON: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^File ["']([^"']+)["'], line (\d+)"#).unwrap());
    static TRACE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(.+?):(\d+)(?::(\d+))?\)?$").unwrap());
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (file, line, column) = if let Some(matches) = PYTHON.captures(line) {
                (matches.get(1)?.as_str(), matches.get(2)?.as_str(), None)
            } else {
                let location = line.strip_prefix("at ")?;
                let location = location
                    .rsplit_once(" (")
                    .map_or(location, |(_, path)| path);
                let matches = TRACE.captures(location)?;
                (
                    matches.get(1)?.as_str(),
                    matches.get(2)?.as_str(),
                    matches.get(3).map(|value| value.as_str()),
                )
            };
            let path = if file.starts_with("file:") {
                lsp::file_path(file)?
            } else {
                root.join(file)
            };
            let normalized = path.strip_prefix(root).ok()?;
            if normalized.as_os_str().is_empty()
                || !normalized
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_)))
            {
                return None;
            }
            let line = line.parse::<u32>().ok()?.checked_sub(1)?;
            let character = column
                .and_then(|column| column.parse::<u32>().ok())
                .unwrap_or(1)
                .saturating_sub(1);
            Some(Frame {
                path,
                position: Position { line, character },
            })
        })
        .take(MAX_FRAMES)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stack_locations_for_the_active_project() {
        let trace = "    at allocate (/my/project/core.js:44:7)\n\
                     File \"tool.py\", line 8, in run\n\
                     1: sample::main\n\
                       at ./src/main.rs:11:6\n\
                       at /other/project/private.rs:1:1\n\
                       at ../outside.rs:1:1\n";
        let result = frames(trace, Path::new("/my/project"));
        let lines: Vec<_> = result
            .iter()
            .map(|frame| {
                (
                    frame.path.file_name().unwrap().to_string_lossy(),
                    frame.position.line,
                )
            })
            .collect();
        assert_eq!(
            lines,
            [
                ("core.js".into(), 43),
                ("tool.py".into(), 7),
                ("main.rs".into(), 10)
            ]
        );
    }
}
