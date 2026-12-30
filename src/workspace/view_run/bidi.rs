use crate::editor::Document;
use eframe::egui;
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};
use unicode_bidi::{BidiInfo, Level};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::workspace) enum Direction {
    #[default]
    Content,
    Ltr,
    Rtl,
}

impl Direction {
    fn level(self) -> Option<Level> {
        match self {
            Self::Content => None,
            Self::Ltr => Some(Level::ltr()),
            Self::Rtl => Some(Level::rtl()),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Content => "Content-Based",
            Self::Ltr => "Left-to-Right",
            Self::Rtl => "Right-to-Left",
        }
    }
}

const LINES: usize = 8_000;
const LIMIT: usize = 512 * 1024;

#[derive(PartialEq, Eq)]
struct Source {
    path: PathBuf,
    revision: u64,
    direction: Direction,
}

struct ResultView {
    rows: Vec<(bool, String)>,
    truncated: bool,
    font: Option<Vec<u8>>,
}

#[derive(Default)]
pub(super) struct View {
    direction: Direction,
    source: Option<Source>,
    scheduled: Option<Instant>,
    pending: Option<Receiver<ResultView>>,
    result: Option<ResultView>,
    error: Option<String>,
    fonts_set: bool,
}

impl View {
    pub(super) fn set(&mut self, direction: Direction) {
        self.direction = direction;
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, active: Option<&Document>) {
        let Some(active) = active else {
            self.pending = None;
            self.source = None;
            self.scheduled = None;
            ui.label("Open a source file to preview bidirectional text.");
            return;
        };
        let direction = self.direction;
        if self.source.as_ref().is_none_or(|source| {
            source.path != active.path
                || source.revision != active.revision
                || source.direction != direction
        }) {
            let switched = self
                .source
                .as_ref()
                .is_none_or(|source| source.path != active.path || source.direction != direction);
            self.source = Some(Source {
                path: active.path.clone(),
                revision: active.revision,
                direction,
            });
            self.pending = None;
            self.result = None;
            self.error = None;
            self.scheduled = Some(
                Instant::now()
                    + if switched {
                        Duration::ZERO
                    } else {
                        Duration::from_millis(120)
                    },
            );
        }
        if let Some(deadline) = self.scheduled {
            let time = deadline.saturating_duration_since(Instant::now());
            if !time.is_zero() {
                ui.label("Updating bidirectional preview…");
                ui.ctx().request_repaint_after(time);
                return;
            }
            self.scheduled = None;
            let mut end = LIMIT.min(active.text.len());
            while !active.text.is_char_boundary(end) {
                end -= 1;
            }
            let truncated = end < active.text.len();
            let text = active.text[..end].to_owned();
            let (sender, receiver) = mpsc::sync_channel(1);
            let repaint = ui.ctx().clone();
            let viewport = repaint.viewport_id();
            let font = !self.fonts_set;
            self.result = None;
            self.error = std::thread::Builder::new()
                .name("sill-bidi-preview".into())
                .spawn(move || {
                    let mut rows = text
                        .split('\n')
                        .take(LINES)
                        .map(|line| visual_line(line, direction))
                        .collect::<Vec<_>>();
                    let truncated = truncated
                        || (rows.len() == LINES
                            && text.bytes().filter(|&ch| ch == b'\n').count() >= LINES);
                    if rows.is_empty() {
                        rows.push((direction == Direction::Rtl, String::new()));
                    }
                    let font = font.then(fallback_font).flatten();
                    let _ = sender.send(ResultView {
                        rows,
                        truncated,
                        font,
                    });
                    repaint.request_repaint_of(viewport);
                })
                .err()
                .map(|error| error.to_string());
            self.pending = self.error.is_none().then_some(receiver);
        }
        if let Some(result) = self
            .pending
            .as_ref()
            .and_then(|pending| match pending.try_recv() {
                Ok(result) => Some(Ok(result)),
                Err(TryRecvError::Disconnected) => {
                    Some(Err("The bidirectional preview stopped.".to_owned()))
                }
                Err(TryRecvError::Empty) => None,
            })
        {
            self.pending = None;
            match result {
                Ok(mut result) => {
                    if let Some(bytes) = result.font.take() {
                        use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
                        ui.ctx().add_font(FontInsert::new(
                            "sill-bidi-fallback",
                            egui::FontData::from_owned(bytes),
                            vec![InsertFontFamily {
                                family: egui::FontFamily::Monospace,
                                priority: FontPriority::Lowest,
                            }],
                        ));
                    }
                    self.fonts_set = true;
                    self.result = Some(result);
                }
                Err(error) => self.error = Some(error),
            }
        }
        ui.horizontal(|ui| {
            ui.label(format!("{} · Visual preview", direction.label()));
            if ui.button("Copy Source").clicked() {
                ui.ctx().copy_text(active.text.clone());
            }
        });
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            return;
        }
        if let Some(result) = &self.result {
            if result.truncated {
                ui.label("Preview limited to the first 8,000 lines and 512 KiB.");
            }
            let line_height = ui.text_style_height(&egui::TextStyle::Monospace);
            egui::ScrollArea::vertical().show_rows(
                ui,
                line_height,
                result.rows.len(),
                |ui, rows| {
                    for (rtl, line) in &result.rows[rows] {
                        let layout = if *rtl {
                            egui::Layout::right_to_left(egui::Align::Center)
                        } else {
                            egui::Layout::left_to_right(egui::Align::Center)
                        };
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), line_height),
                            layout,
                            |ui| {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(line).monospace())
                                        .selectable(false)
                                        .truncate(),
                                );
                            },
                        );
                    }
                },
            );
        } else if self.pending.is_some() {
            ui.spinner();
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

fn fallback_font() -> Option<Vec<u8>> {
    [
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "C:/Windows/Fonts/arial.ttf",
    ]
    .iter()
    .find_map(|path| {
        std::fs::metadata(path)
            .ok()
            .filter(|meta| meta.is_file() && meta.len() < 30 * 1024 * 1024)?;
        std::fs::read(path).ok()
    })
}

fn visual_line(line: &str, direction: Direction) -> (bool, String) {
    let info = BidiInfo::new(line, direction.level());
    let rtl = info
        .paragraphs
        .first()
        .is_some_and(|paragraph| paragraph.level.is_rtl())
        || (line.is_empty() && direction == Direction::Rtl);
    let mut result = String::new();
    for paragraph in &info.paragraphs {
        let levels = info.reordered_levels(paragraph, paragraph.range.clone());
        let clusters = line[paragraph.range.clone()]
            .grapheme_indices(true)
            .collect::<Vec<_>>();
        let cluster_levels = clusters
            .iter()
            .map(|(byte, _)| levels[paragraph.range.start + byte])
            .collect::<Vec<_>>();
        for index in BidiInfo::reorder_visual(&cluster_levels) {
            let cluster = clusters[index].1;
            for ch in cluster.chars().filter(|ch| !matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')) {
                result.push(if cluster_levels[index].is_rtl() { mirror(ch) } else { ch });
            }
        }
    }
    (rtl, result)
}

fn mirror(ch: char) -> char {
    match ch {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        '‹' => '›',
        '›' => '‹',
        _ => ch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reorders_mixed_runs_and_keeps_combining_marks_attached() {
        let source = "abc אבְג";
        let (rtl, ltr) = visual_line(source, Direction::Ltr);
        assert!(!rtl);
        assert_eq!(ltr, "abc גבְא");
        let (rtl, forced) = visual_line(source, Direction::Rtl);
        assert!(rtl);
        assert_eq!(forced, "גבְא abc");
        assert!(visual_line("אבג abc", Direction::Content).0);
        assert_eq!(source, "abc אבְג");
    }
}
