use crate::{
    terminal::AnsiPalette,
    theme::{self, UiPalette},
};
use alacritty_terminal::vte::ansi::{Attr, Color, Handler, NamedColor, Processor};
use eframe::egui::{
    self, Color32, FontId, RichText, TextFormat, TextStyle, WidgetText, text,
    text_selection::{CCursorRange, TextCursorState, visuals::paint_text_selection},
};
use std::{borrow::Cow, collections::VecDeque, ops::Range, sync::Arc};

const MAX_OUTPUT: usize = 256 * 1024;
const OUTPUT_TRUNCATED: &str = "[Earlier output omitted]\n";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Style {
    fg: Color,
    bg: Color,
    bold: bool,
    dim: bool,
    reverse: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            fg: Color::Named(NamedColor::Foreground),
            bg: Color::Named(NamedColor::Background),
            bold: false,
            dim: false,
            reverse: false,
        }
    }
}

impl Style {
    fn format(self, palette: &AnsiPalette, font: &FontId) -> TextFormat {
        let fg = match self.fg {
            Color::Named(color) if self.dim => Color::Named(color.to_dim()),
            Color::Named(color) if self.bold => Color::Named(color.to_bright()),
            color => color,
        };
        let mut color = palette.resolve(fg, None);
        let mut background = palette.resolve(self.bg, None);
        if self.reverse {
            std::mem::swap(&mut color, &mut background);
        } else if self.bg == Style::default().bg {
            background = Color32::TRANSPARENT;
        }
        TextFormat {
            font_id: font.clone(),
            color,
            background,
            ..Default::default()
        }
    }
}

struct Span {
    bytes: Range<usize>,
    style: Style,
}

#[derive(Default)]
pub(super) struct Chunk {
    pub text: String,
    spans: Vec<Span>,
}

impl From<String> for Chunk {
    fn from(text: String) -> Self {
        Self {
            text,
            spans: Vec::new(),
        }
    }
}

#[derive(Default)]
pub(super) struct AnsiStream {
    parser: Option<Processor>,
    style: Style,
}

impl AnsiStream {
    pub fn parse(&mut self, text: String) -> Chunk {
        if self.parser.is_none() && !text.as_bytes().contains(&0x1b) {
            return text.into();
        }
        let parser = self.parser.get_or_insert_with(Processor::new);
        let mut handler = Capture {
            chunk: Chunk::default(),
            style: Some(self.style),
        };
        handler.advance(parser, &text);
        self.style = handler.style.unwrap_or_default();
        handler.chunk
    }
}

pub(crate) fn plain_output<'a>(text: impl Into<Cow<'a, str>>) -> Cow<'a, str> {
    let text = text.into();
    if !text.as_bytes().contains(&0x1b) {
        return text;
    }
    let mut handler = Capture {
        chunk: Chunk::default(),
        style: None,
    };
    handler.advance(&mut Processor::new(), &text);
    Cow::Owned(handler.chunk.text)
}

struct Capture {
    chunk: Chunk,
    style: Option<Style>,
}

impl Capture {
    fn advance(&mut self, parser: &mut Processor, text: &str) {
        parser.advance(self, text.as_bytes());
        // A log can show synchronized screen updates immediately.
        if parser.sync_timeout().sync_timeout().is_some() {
            parser.stop_sync(self);
        }
    }
}

impl Handler for Capture {
    fn input(&mut self, ch: char) {
        let start = self.chunk.text.len();
        self.chunk.text.push(ch);
        let end = self.chunk.text.len();
        if let Some(style) = self.style
            && style != Style::default()
        {
            if let Some(span) = self.chunk.spans.last_mut()
                && span.bytes.end == start
                && span.style == style
            {
                span.bytes.end = end;
            } else {
                self.chunk.spans.push(Span {
                    bytes: start..end,
                    style,
                });
            }
        }
    }

    fn put_tab(&mut self, count: u16) {
        for _ in 0..count {
            self.input('\t');
        }
    }

    fn carriage_return(&mut self) {
        self.input('\r');
    }

    fn linefeed(&mut self) {
        self.input('\n');
    }

    fn newline(&mut self) {
        self.linefeed();
    }

    fn reset_state(&mut self) {
        if let Some(style) = self.style.as_mut() {
            *style = Style::default();
        }
    }

    fn terminal_attribute(&mut self, attr: Attr) {
        let Some(style) = self.style.as_mut() else {
            return;
        };
        match attr {
            Attr::Reset => *style = Style::default(),
            Attr::Foreground(color) => style.fg = color,
            Attr::Background(color) => style.bg = color,
            Attr::Bold => style.bold = true,
            Attr::Dim => style.dim = true,
            Attr::CancelBold => style.bold = false,
            Attr::CancelBoldDim => {
                style.bold = false;
                style.dim = false;
            }
            Attr::Reverse => style.reverse = true,
            Attr::CancelReverse => style.reverse = false,
            _ => {}
        }
    }
}

#[derive(Default)]
pub(super) struct Output {
    pub text: String,
    spans: VecDeque<Span>,
    // Span positions count bytes from the start of the task, even as the visible buffer is trimmed.
    omitted: usize,
    layout: Option<Layout>,
    selection: TextCursorState,
}

struct Layout {
    job: Arc<text::LayoutJob>,
    theme: UiPalette,
    font: FontId,
}

impl Output {
    fn prefix_len(&self) -> usize {
        if self.omitted == 0 {
            0
        } else {
            OUTPUT_TRUNCATED.len()
        }
    }

    pub fn append(&mut self, chunk: Chunk) {
        let prefix = self.prefix_len();
        let offset = self.omitted + self.text.len() - prefix;
        self.text.push_str(&chunk.text);
        for Span { bytes, style } in chunk.spans {
            let bytes = offset + bytes.start..offset + bytes.end;
            if let Some(previous) = self.spans.back_mut()
                && previous.bytes.end == bytes.start
                && previous.style == style
            {
                previous.bytes.end = bytes.end;
            } else {
                self.spans.push_back(Span { bytes, style });
            }
        }
        if self.text.len() > MAX_OUTPUT {
            let mut cutoff = self.text.len() - MAX_OUTPUT + OUTPUT_TRUNCATED.len();
            while !self.text.is_char_boundary(cutoff) {
                cutoff += 1;
            }
            self.text.replace_range(..cutoff, OUTPUT_TRUNCATED);
            self.omitted += cutoff - prefix;
            self.selection = TextCursorState::default();
            while self
                .spans
                .front()
                .is_some_and(|span| span.bytes.end <= self.omitted)
            {
                self.spans.pop_front();
            }
        }
        self.layout = None;
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) -> egui::Response {
        // Label selection is shared by egui's viewports. Keep this cursor with the log
        // so repainting another project or the Projects window cannot clear it.
        let (position, mut galley, response) = egui::Label::new(self.widget_text(ui))
            .selectable(false)
            .sense(egui::Sense::click_and_drag())
            .extend()
            .layout_in_ui(ui);
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        let primary = egui::PointerButton::Primary;
        let dragging = response.dragged_by(primary) || response.drag_stopped_by(primary);
        if let Some(pointer) = response.interact_pointer_pos()
            && (dragging
                || response.clicked_by(primary)
                || ui.input(|input| input.pointer.primary_pressed()))
        {
            self.selection.pointer_interaction(
                ui,
                &response,
                galley.cursor_from_pos(pointer - position),
                &galley,
                dragging,
            );
            response.request_focus();
        } else if response.clicked_elsewhere() && !egui::Popup::is_any_open(ui.ctx()) {
            self.selection = TextCursorState::default();
        }
        if response.has_focus() {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                );
            });
            let mut range = self
                .selection
                .range(&galley)
                .unwrap_or_else(|| CCursorRange::one(galley.begin()));
            let os = ui.ctx().os();
            let copied = ui.input(|input| {
                let mut copied = None;
                for event in &input.events {
                    if matches!(event, egui::Event::Copy) && !range.is_empty() {
                        copied = Some(range.slice_str(&self.text).to_owned());
                    } else {
                        range.on_event(os, event, &galley, response.id);
                    }
                }
                copied
            });
            if let Some(text) = copied {
                ui.ctx().copy_text(text);
            }
            self.selection.set_char_range(Some(range));
            if ui.is_rect_visible(response.rect) {
                paint_text_selection(&mut galley, ui.visuals(), &range, None);
            }
        }
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), galley.text())
        });
        if ui.is_rect_visible(response.rect) {
            ui.painter()
                .galley(position, galley, ui.visuals().text_color());
        }
        response
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.selection
            .char_range()
            .filter(|range| !range.is_empty())
            .map(|range| range.slice_str(&self.text))
    }

    fn widget_text(&mut self, ui: &egui::Ui) -> WidgetText {
        if self.spans.is_empty() {
            return RichText::new(&self.text).monospace().into();
        }
        let theme = theme::colors(ui.ctx());
        let font = TextStyle::Monospace.resolve(ui.style());
        if let Some(layout) = &self.layout
            && layout.theme == theme
            && layout.font == font
        {
            return layout.job.clone().into();
        }
        let job = Arc::new(self.layout_job(theme, &font));
        self.layout = Some(Layout {
            job: job.clone(),
            theme,
            font,
        });
        job.into()
    }

    fn layout_job(&self, theme: UiPalette, font: &FontId) -> text::LayoutJob {
        let palette = AnsiPalette::new(theme);
        let default = Style::default().format(&palette, font);
        let prefix = self.prefix_len();
        let mut job = text::LayoutJob::default();
        let mut cursor = 0;
        for span in &self.spans {
            let start = prefix + span.bytes.start.saturating_sub(self.omitted);
            let end = prefix + (span.bytes.end - self.omitted);
            if cursor < start {
                job.append(&self.text[cursor..start], 0.0, default.clone());
            }
            job.append(
                &self.text[start..end],
                0.0,
                span.style.format(&palette, font),
            );
            cursor = end;
        }
        if cursor < self.text.len() {
            job.append(&self.text[cursor..], 0.0, default);
        }
        job
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_color_for_split_sequences_and_drops_controls_from_the_log() {
        let mut stream = AnsiStream::default();
        let mut output = Output::default();
        output.append(stream.parse("plain \x1b[3".into()));
        output.append(stream.parse("1mred \x1b[38;5;196mindexed".into()));
        output.append(stream.parse("\x1b[38;2;1;2;3;48;2;4;5;6mRGB\x1b[0m\x1b[2K\t€\n".into()));

        assert_eq!(output.text, "plain red indexedRGB\t€\n");
        let theme = UiPalette::default();
        let job = output.layout_job(theme, &FontId::monospace(14.0));
        let styled: Vec<_> = job
            .sections
            .iter()
            .map(|section| (&job.text[section.byte_range.clone()], &section.format))
            .collect();
        assert_eq!(styled[1].0, "red ");
        assert_eq!(styled[1].1.color, theme.error);
        assert_eq!(styled[2].1.color, Color32::from_rgb(255, 0, 0));
        assert_eq!(styled[3].1.color, Color32::from_rgb(1, 2, 3));
        assert_eq!(styled[3].1.background, Color32::from_rgb(4, 5, 6));
        assert_eq!(styled[4].1.color, theme.text);
    }

    #[test]
    fn trims_text_and_color_ranges_at_a_character_boundary() {
        let mut stream = AnsiStream::default();
        let mut output = Output::default();
        output.append(stream.parse(format!("\x1b[31m{}", "é".repeat(MAX_OUTPUT))));
        output.append(stream.parse("red\x1b[0m plain".into()));

        assert!(output.text.len() <= MAX_OUTPUT);
        assert!(output.text.starts_with(OUTPUT_TRUNCATED));
        let theme = UiPalette::default();
        let job = output.layout_job(theme, &FontId::monospace(14.0));
        assert_eq!(job.text, output.text);
        assert_eq!(job.sections[1].byte_range.start, OUTPUT_TRUNCATED.len());
        assert_eq!(job.sections[1].format.color, theme.error);
        assert_eq!(job.sections[2].format.color, theme.text);
    }
}
