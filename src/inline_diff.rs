use crate::editor::apply_editor_visuals;
use crate::git;
use crate::history::{LineChange, line_changes};
use crate::theme::EditorPalette;
use eframe::egui::{self, RichText, pos2, vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

const EDIT_DELAY: Duration = Duration::from_millis(120);
const HEAD_REFRESH: Duration = Duration::from_secs(3);

type VisibleFiles = Vec<(PathBuf, u64)>;
type DiffResults = HashMap<PathBuf, FileDiff>;

#[derive(Default)]
pub struct InlineDiff {
    visible: VisibleFiles,
    files: DiffResults,
    pending: Option<Receiver<DiffResults>>,
    refresh_at: Option<Instant>,
}

pub struct FileDiff {
    revision: u64,
    before: String,
    after: String,
    hunks: Vec<LineChange>,
}

impl InlineDiff {
    pub fn invalidate(&mut self) {
        self.pending = None;
        self.files.clear();
        self.refresh_at = None;
    }

    pub fn poll<'a>(
        &mut self,
        root: &Path,
        in_repository: bool,
        ctx: &egui::Context,
        visible: impl Iterator<Item = (&'a Path, u64, &'a str)>,
    ) {
        if !in_repository {
            self.invalidate();
            self.visible.clear();
            return;
        }
        if let Some(result) = self.pending.as_ref().map(Receiver::try_recv) {
            match result {
                Ok(files) => {
                    self.files = files;
                    self.pending = None;
                }
                Err(TryRecvError::Disconnected) => self.pending = None,
                Err(TryRecvError::Empty) => (),
            }
        }
        let visible: Vec<_> = visible.collect();
        let identity: VisibleFiles = visible
            .iter()
            .map(|(path, revision, _)| (path.to_path_buf(), *revision))
            .collect();
        if identity != self.visible {
            self.visible = identity;
            self.refresh_at = Some(Instant::now() + EDIT_DELAY);
        }
        if visible.is_empty() || self.pending.is_some() {
            return;
        }
        let remaining = self
            .refresh_at
            .map(|at| at.saturating_duration_since(Instant::now()))
            .unwrap_or_default();
        if !remaining.is_zero() {
            ctx.request_repaint_after(remaining);
            return;
        }

        let documents: HashMap<_, _> = visible
            .into_iter()
            .map(|(path, revision, text)| (path.to_path_buf(), (revision, text.to_owned())))
            .collect();
        let (sender, receiver) = mpsc::channel();
        let root = root.to_path_buf();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::spawn(move || {
            let files = documents
                .into_iter()
                .filter_map(|(path, (revision, after))| {
                    let before = git::head_text(&root, &path)?;
                    let hunks = line_changes(&before, &after);
                    Some((
                        path,
                        FileDiff {
                            revision,
                            before,
                            after,
                            hunks,
                        },
                    ))
                })
                .collect();
            if sender.send(files).is_ok() {
                ctx.request_repaint_of(viewport);
            }
        });
        self.pending = Some(receiver);
        self.refresh_at = Some(Instant::now() + HEAD_REFRESH);
    }

    pub fn file(&self, path: &Path, revision: u64) -> Option<&FileDiff> {
        self.files
            .get(path)
            .filter(|diff| diff.revision == revision)
    }
}

impl FileDiff {
    pub(crate) fn hunk_line(&self, forward: bool, current: usize) -> Option<usize> {
        let last = self.after.lines().count().saturating_sub(1);
        let line = |hunk: &LineChange| hunk.new.start.min(last);
        if forward {
            self.hunks
                .iter()
                .map(line)
                .find(|&line| line > current)
                .or_else(|| self.hunks.first().map(line))
        } else {
            self.hunks
                .iter()
                .rev()
                .map(line)
                .find(|&line| line < current)
                .or_else(|| self.hunks.last().map(line))
        }
    }

    pub fn gutter(
        &self,
        ui: &mut egui::Ui,
        id: egui::Id,
        row: egui::Rect,
        line: usize,
        last: bool,
        palette: &EditorPalette,
    ) {
        let first = self.hunks.partition_point(|hunk| {
            if hunk.new.is_empty() {
                hunk.new.start < line
            } else {
                hunk.new.end <= line
            }
        });
        for (index, hunk) in self.hunks.iter().enumerate().skip(first) {
            let removed = hunk.new.is_empty();
            if hunk.new.start > line && !(last && removed && hunk.new.start == line + 1) {
                break;
            }
            let (label, color, marker) = if removed {
                let top = if hunk.new.start > line {
                    row.bottom() - 3.0
                } else {
                    row.top()
                };
                (
                    "Removed lines",
                    palette.error,
                    egui::Rect::from_min_size(pos2(row.left(), top), vec2(5.0, 3.0)),
                )
            } else {
                let (label, color) = if hunk.old.is_empty() {
                    ("Added lines", palette.success)
                } else {
                    ("Modified lines", palette.number)
                };
                (
                    label,
                    color,
                    egui::Rect::from_min_size(row.min, vec2(3.0, row.height())),
                )
            };
            let response = ui.interact(
                marker.expand2(vec2(2.0, if removed { 2.0 } else { 0.0 })),
                id.with(("git change", self.revision, line, index)),
                egui::Sense::click(),
            );
            ui.painter().rect_filled(
                marker,
                1,
                if response.hovered() {
                    color.gamma_multiply(0.8)
                } else {
                    color
                },
            );
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
            let response = response.on_hover_text(format!("{label} · Compare with HEAD"));
            egui::Popup::menu(&response)
                .frame(egui::Frame::popup(ui.style()))
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| self.preview(ui, hunk, palette));
        }
    }

    fn preview(&self, ui: &mut egui::Ui, hunk: &LineChange, palette: &EditorPalette) {
        const PREVIEW_LINES: usize = 120;
        apply_editor_visuals(ui, palette);
        ui.set_width((ui.ctx().content_rect().width() * 0.57).clamp(240.0, 590.0));
        ui.label(RichText::new("Git change · HEAD → editor").strong());
        ui.separator();
        egui::ScrollArea::both().max_height(225.0).show(ui, |ui| {
            for (text, lines, sign, color) in [
                (&self.before, &hunk.old, '−', palette.error),
                (&self.after, &hunk.new, '+', palette.success),
            ] {
                for (line, text) in text
                    .split_inclusive('\n')
                    .enumerate()
                    .skip(lines.start)
                    .take(lines.len().min(PREVIEW_LINES))
                {
                    let text = text.trim_end_matches(['\r', '\n']);
                    let shortened = text.char_indices().nth(400).map(|(end, _)| &text[..end]);
                    let suffix = if shortened.is_some() { "…" } else { "" };
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{sign} {:>4}  {}{suffix}",
                                line + 1,
                                shortened.unwrap_or(text),
                            ))
                            .monospace()
                            .color(color),
                        )
                        .extend()
                        .selectable(true),
                    );
                }
                if lines.len() > PREVIEW_LINES {
                    ui.colored_label(
                        palette.muted,
                        format!("{} more lines", lines.len() - PREVIEW_LINES),
                    );
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::accesskit::{Action, ActionRequest, NodeId, TreeUpdate};

    #[test]
    fn gutter_opens_diff_for_unsaved_text() {
        fn frame(ctx: &egui::Context, diff: &FileDiff, click: Option<NodeId>) -> TreeUpdate {
            let input = egui::RawInput {
                events: click
                    .map(|target| {
                        egui::Event::AccessKitActionRequest(ActionRequest {
                            action: Action::Click,
                            target,
                            data: None,
                        })
                    })
                    .into_iter()
                    .collect(),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(760.0, 480.0),
                )),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (row, _) = ui.allocate_exact_size(vec2(10.0, 16.0), egui::Sense::hover());
                    diff.gutter(
                        ui,
                        ui.id(),
                        row,
                        0,
                        true,
                        &crate::theme::SILL_EDITOR_PALETTE,
                    );
                });
            })
            .platform_output
            .accesskit_update
            .unwrap()
        }

        let context = egui::Context::default();
        context.enable_accesskit();
        let before = "committed\n".to_owned();
        let after = "draft\n".to_owned();
        let diff = FileDiff {
            revision: 1,
            hunks: line_changes(&before, &after),
            before,
            after,
        };
        let marker = frame(&context, &diff, None)
            .nodes
            .into_iter()
            .find_map(|(id, node)| (node.label() == Some("Modified lines")).then_some(id))
            .expect("Git gutter marker");
        let popup = frame(&context, &diff, Some(marker));
        for expected in ["committed", "draft"] {
            assert!(
                popup.nodes.iter().any(|(_, node)| {
                    node.label()
                        .or_else(|| node.value())
                        .is_some_and(|text| text.contains(expected))
                }),
                "missing {expected} in the inline diff"
            );
        }
    }
}
