mod commands;
pub(crate) use commands::escape_xml;
mod folding;

use crate::editor::{Syntax, TokenKind};
use eframe::egui::{
    self, Event, Key, TextBuffer,
    text::{CCursor, LayoutJob},
};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EditorCommand {
    SelectAll,
    SelectNext,
    SelectAllMatches,
    FoldAll,
    UnfoldAll,
    ToggleFold,
    ExpandFold,
    CollapseFold,
    ExpandFoldRecursively,
    CollapseFoldRecursively,
    ExpandFoldDepth { depth: u8, all: bool },
    FoldDocumentation(bool),
    FoldSelection,
    FoldCodeBlock,
    MatchBrace,
    CenterCaret,
    CodeBlockStart,
    CodeBlockEnd,
    SelectToCodeBlockStart,
    SelectToCodeBlockEnd,
    ExpandSelection,
    ShrinkSelection,
    SelectLine,
    CaretPerLine,
    CloneCaretAbove,
    CloneCaretBelow,
    ToggleColumnMode,
    RectangleSelection,
    RemoveCaret,
    NextWordOccurrence,
    PreviousWordOccurrence,
    NextTemplateParameter,
    PreviousTemplateParameter,
    Delete,
    FillParagraph,
    SortLines,
    ReverseLines,
    Transpose,
    ConvertIndentToSpaces,
    ConvertIndentToTabs,
    EncodeXmlCharacters,
    Duplicate,
    DuplicateLines,
    MoveUp,
    MoveDown,
    MoveStatementUp,
    MoveStatementDown,
    DeleteLine,
    JoinLines,
    SplitLine,
    NewLineAbove,
    NewLineBelow,
    ToggleCase,
    AutoIndent,
    Indent,
    Outdent,
    CommentLine,
    CommentBlock,
}

impl EditorCommand {
    pub(crate) const ITEMS: &'static [(&'static str, &'static str, Self)] = &[
        ("Fold or Unfold Block", "", Self::ToggleFold),
        ("Expand Fold", "", Self::ExpandFold),
        ("Collapse Fold", "", Self::CollapseFold),
        ("Expand Fold Recursively", "", Self::ExpandFoldRecursively),
        (
            "Collapse Fold Recursively",
            "",
            Self::CollapseFoldRecursively,
        ),
        ("Go to Matching Brace", "", Self::MatchBrace),
        ("Center Caret in View", "", Self::CenterCaret),
        ("Go to Code Block Start", "", Self::CodeBlockStart),
        ("Go to Code Block End", "", Self::CodeBlockEnd),
        (
            "Select to Code Block Start",
            "",
            Self::SelectToCodeBlockStart,
        ),
        ("Select to Code Block End", "", Self::SelectToCodeBlockEnd),
        ("Expand Selection", "Alt+Up", Self::ExpandSelection),
        ("Shrink Selection", "Alt+Down", Self::ShrinkSelection),
        ("Select Line", "", Self::SelectLine),
        ("Add Caret on Each Selected Line", "", Self::CaretPerLine),
        ("Clone Caret Above", "", Self::CloneCaretAbove),
        ("Clone Caret Below", "", Self::CloneCaretBelow),
        ("Toggle Column Selection Mode", "", Self::ToggleColumnMode),
        ("Rectangular Selection", "", Self::RectangleSelection),
        ("Remove Last Caret", "", Self::RemoveCaret),
        (
            "Next Occurrence of the Word at Caret",
            "",
            Self::NextWordOccurrence,
        ),
        (
            "Previous Occurrence of the Word at Caret",
            "",
            Self::PreviousWordOccurrence,
        ),
        ("Fill Paragraph", "", Self::FillParagraph),
        ("Sort Lines", "", Self::SortLines),
        ("Reverse Lines", "", Self::ReverseLines),
        ("Transpose Characters", "", Self::Transpose),
        (
            "Convert Indentation to Spaces",
            "",
            Self::ConvertIndentToSpaces,
        ),
        ("Convert Indentation to Tabs", "", Self::ConvertIndentToTabs),
        (
            "Encode XML/HTML Special Characters",
            "",
            Self::EncodeXmlCharacters,
        ),
        ("Duplicate Line or Selection", "", Self::Duplicate),
        ("Duplicate Entire Lines", "", Self::DuplicateLines),
        ("Move Lines Up", "Alt+Shift+Up", Self::MoveUp),
        ("Move Lines Down", "Alt+Shift+Down", Self::MoveDown),
        ("Move Statement Up", "", Self::MoveStatementUp),
        ("Move Statement Down", "", Self::MoveStatementDown),
        ("Delete Line", "", Self::DeleteLine),
        ("Join Lines", "Cmd/Ctrl+Shift+J", Self::JoinLines),
        ("Split Line", "", Self::SplitLine),
        ("Start New Line Above", "", Self::NewLineAbove),
        ("Start New Line Below", "Shift+Enter", Self::NewLineBelow),
        ("Toggle Case", "", Self::ToggleCase),
        ("Auto-Indent Lines", "", Self::AutoIndent),
        ("Indent Selection", "", Self::Indent),
        ("Unindent Selection", "", Self::Outdent),
        ("Toggle Line Comment", "Cmd/Ctrl+/", Self::CommentLine),
        (
            "Toggle Block Comment",
            "Cmd/Ctrl+Shift+/",
            Self::CommentBlock,
        ),
    ];

    pub(crate) fn is_edit(self) -> bool {
        matches!(
            self,
            Self::Delete
                | Self::FillParagraph
                | Self::SortLines
                | Self::ReverseLines
                | Self::Transpose
                | Self::ConvertIndentToSpaces
                | Self::ConvertIndentToTabs
                | Self::EncodeXmlCharacters
                | Self::Duplicate
                | Self::DuplicateLines
                | Self::MoveUp
                | Self::MoveDown
                | Self::MoveStatementUp
                | Self::MoveStatementDown
                | Self::DeleteLine
                | Self::JoinLines
                | Self::SplitLine
                | Self::NewLineAbove
                | Self::NewLineBelow
                | Self::ToggleCase
                | Self::AutoIndent
                | Self::Indent
                | Self::Outdent
                | Self::CommentLine
                | Self::CommentBlock
        )
    }

    pub(crate) fn needs_structure(self) -> bool {
        matches!(
            self,
            Self::FoldAll
                | Self::UnfoldAll
                | Self::ToggleFold
                | Self::ExpandFold
                | Self::CollapseFold
                | Self::ExpandFoldRecursively
                | Self::CollapseFoldRecursively
                | Self::ExpandFoldDepth { .. }
                | Self::FoldDocumentation(_)
                | Self::FoldCodeBlock
                | Self::MatchBrace
                | Self::CodeBlockStart
                | Self::CodeBlockEnd
                | Self::SelectToCodeBlockStart
                | Self::SelectToCodeBlockEnd
                | Self::ExpandSelection
                | Self::MoveStatementUp
                | Self::MoveStatementDown
        )
    }

    pub(crate) fn scrolls_to_caret(self) -> bool {
        matches!(
            self,
            Self::MatchBrace
                | Self::CenterCaret
                | Self::CodeBlockStart
                | Self::CodeBlockEnd
                | Self::SelectToCodeBlockStart
                | Self::SelectToCodeBlockEnd
                | Self::CloneCaretAbove
                | Self::CloneCaretBelow
                | Self::NextWordOccurrence
                | Self::PreviousWordOccurrence
                | Self::NextTemplateParameter
                | Self::PreviousTemplateParameter
        )
    }
}

#[derive(Default)]
pub struct View {
    pub selection: Option<Range<usize>>,
    pub selection_backwards: bool,
    pub column_mode: bool,
    pub extra: Vec<Range<usize>>,
    pub folded: Vec<Range<usize>>,
    pub(crate) custom_folds: Vec<Range<usize>>,
    pub focused: bool,
    pub reset_cursor: bool,
    pub needle: String,
    pub layout: Option<std::sync::Arc<LayoutJob>>,
    pub scroll: Option<egui::Vec2>,
    pub restore_scroll: bool,
    selection_stack: Vec<Range<usize>>,
    column_selection: Option<commands::ColumnSelection>,
    generated_closer: Option<(usize, char)>,
    template_stops: Vec<Range<usize>>,
    template_index: usize,
}

impl View {
    pub fn set_selection(&mut self, selection: Option<Range<usize>>) {
        self.selection = selection;
        self.selection_backwards = false;
        self.column_selection = None;
        self.extra.clear();
        self.needle.clear();
        self.selection_stack.clear();
        self.generated_closer = None;
        self.template_stops.clear();
        self.reset_cursor = true;
    }

    pub fn toggle_fold(&mut self, range: Range<usize>) {
        let collapse = !self.folded.contains(&range);
        self.set_folds(&[range], collapse);
    }

    fn set_folds(&mut self, regions: &[Range<usize>], collapse: bool) {
        if collapse {
            self.folded.extend(regions.iter().cloned());
            self.folded
                .sort_unstable_by_key(|range| (range.start, range.end));
            self.folded.dedup();
            if let Some(selection) = &mut self.selection {
                selection.start = collapse_offset(selection.start, &self.folded);
                selection.end = collapse_offset(selection.end, &self.folded);
            }
        } else {
            self.folded.retain(|fold| {
                regions
                    .binary_search_by_key(&fold.start, |range| range.start)
                    .is_err()
            });
        }
        self.extra.clear();
        self.needle.clear();
        self.selection_stack.clear();
        self.column_selection = None;
        self.reset_cursor = true;
    }

    pub fn source_changed(&mut self, old: &Range<usize>, inserted: usize) {
        self.rebase_active_folds(old, inserted);
        if let Some(selection) = &mut self.selection {
            selection.start = shifted(selection.start, old, inserted);
            selection.end = shifted(selection.end, old, inserted);
        }
        self.extra.clear();
        self.needle.clear();
        self.selection_stack.clear();
        self.column_selection = None;
        self.generated_closer = None;
        self.template_stops.clear();
        self.reset_cursor = true;
        self.layout = None;
    }

    pub fn command(&mut self, command: EditorCommand, text: &str, regions: &[Range<usize>]) {
        match command {
            EditorCommand::SelectAll => {
                self.set_selection(Some(0..text.len()));
            }
            EditorCommand::FoldAll | EditorCommand::UnfoldAll => {
                let collapse = command == EditorCommand::FoldAll;
                let selection = self.selection.clone().unwrap_or_default();
                if selection.is_empty() {
                    if collapse {
                        self.folded.clear();
                        self.set_folds(regions, true);
                    } else {
                        self.folded.clear();
                        self.set_selection(self.selection.clone());
                    }
                } else {
                    let start = regions.partition_point(|range| range.start < selection.start);
                    let selected: Vec<_> = regions[start..]
                        .iter()
                        .take_while(|range| range.start < selection.end)
                        .filter(|range| range.end <= selection.end)
                        .cloned()
                        .collect();
                    self.set_folds(&selected, collapse);
                }
            }
            EditorCommand::SelectNext | EditorCommand::SelectAllMatches => {
                let Some(selection) = &mut self.selection else {
                    return;
                };
                if self.needle.is_empty() {
                    if selection.start == selection.end {
                        let before = text[..selection.start].trim_end_matches(word_char).len();
                        let after = text[selection.end..]
                            .find(|ch| !word_char(ch))
                            .map_or(text.len(), |length| selection.end + length);
                        *selection = before..after;
                    }
                    self.needle = text[selection.clone()].to_owned();
                }
                if self.needle.is_empty() {
                    return;
                }
                let after = self.extra.last().map_or(selection.end, |range| range.end);
                let mut matches = text
                    .match_indices(&self.needle)
                    .map(|(start, value)| start..start + value.len())
                    .filter(|range| {
                        (range.end <= selection.start || range.start >= selection.end)
                            && !self.extra.contains(range)
                    })
                    .collect::<Vec<_>>();
                if matches!(command, EditorCommand::SelectNext) {
                    let index = matches.partition_point(|range| range.start < after);
                    matches = matches
                        .get(index)
                        .or_else(|| matches.first())
                        .cloned()
                        .into_iter()
                        .collect();
                }
                for range in &matches {
                    self.folded
                        .retain(|fold| fold.end <= range.start || fold.start >= range.end);
                }
                self.extra.extend(
                    matches
                        .into_iter()
                        .take(1000_usize.saturating_sub(self.extra.len())),
                );
                self.reset_cursor = true;
            }
            _ => {}
        }
    }

    pub fn needs_multi_input(&self, ui: &egui::Ui) -> bool {
        !self.extra.is_empty()
            && self.selection.is_some()
            && ui.input(|input| input.events.iter().any(multi_input_event))
    }

    pub fn multi_input(&mut self, text: &mut String, ui: &egui::Ui) {
        if self.extra.is_empty() || self.selection.is_none() {
            return;
        }
        let events = ui.input_mut(|input| {
            let mut events = Vec::new();
            input.events.retain(|event| {
                let handled = multi_input_event(event);
                if handled {
                    events.push(event.clone());
                }
                !handled
            });
            events
        });
        let mut primary = self.selection.clone().unwrap_or_default();
        for event in events {
            let replacement = match &event {
                Event::Text(value) | Event::Paste(value) if !value.is_empty() && value != "\r" => {
                    if matches!(event, Event::Text(_)) && value == "\n" {
                        continue;
                    }
                    value.as_str()
                }
                Event::Key {
                    key: Key::Escape, ..
                } => {
                    self.set_selection(Some(primary));
                    return;
                }
                Event::Key {
                    key: Key::Enter, ..
                } => "\n",
                Event::Key { key: Key::Tab, .. } => "\t",
                Event::Key {
                    key: Key::Backspace | Key::Delete,
                    ..
                } => "",
                Event::Copy | Event::Cut => {
                    let mut selections: Vec<_> = self
                        .extra
                        .iter()
                        .chain([&primary])
                        .filter(|r| !r.is_empty())
                        .collect();
                    selections.sort_by_key(|range| range.start);
                    if !selections.is_empty() {
                        ui.ctx().copy_text(
                            selections
                                .into_iter()
                                .map(|range| &text[range.clone()])
                                .collect::<Vec<_>>()
                                .join("\n"),
                        );
                    }
                    if matches!(event, Event::Copy) {
                        continue;
                    }
                    ""
                }
                _ => continue,
            };
            let mut ranges: Vec<_> = self
                .extra
                .iter()
                .chain([&primary])
                .enumerate()
                .map(|(i, range)| (deletion_range(text, range.clone(), &event), i))
                .collect();
            ranges.sort_by_key(|(range, _)| (range.start, range.end));
            let primary_index = self.extra.len();
            let mut carets = vec![0; ranges.len()];
            let mut merged: Vec<(Range<usize>, Vec<usize>)> = Vec::new();
            for (range, index) in ranges {
                if let Some((previous, indices)) = merged.last_mut()
                    && (range.start < previous.end || range.start == previous.start)
                {
                    previous.end = previous.end.max(range.end);
                    indices.push(index);
                } else {
                    merged.push((range, vec![index]));
                }
            }
            let mut output = String::new();
            let mut end = 0;
            let mut delta = 0;
            for (range, indices) in merged {
                output.push_str(&text[end..range.start]);
                output.push_str(replacement);
                for index in indices {
                    carets[index] = output.len();
                }
                let adjusted = range.start.saturating_add_signed(delta)
                    ..range.end.saturating_add_signed(delta);
                rebase_folds(&mut self.folded, &adjusted, replacement.len());
                delta += replacement.len() as isize - range.len() as isize;
                end = range.end;
            }
            output.push_str(&text[end..]);
            *text = output;
            let at = carets[primary_index];
            primary = at..at;
            let mut seen = std::collections::HashSet::from([at]);
            self.extra = carets[..primary_index]
                .iter()
                .copied()
                .filter(|at| seen.insert(*at))
                .map(|at| at..at)
                .collect();
            self.needle.clear();
        }
        if self.selection.as_ref() != Some(&primary) {
            self.selection = Some(primary);
            self.reset_cursor = true;
        }
    }
}

fn multi_input_event(event: &Event) -> bool {
    match event {
        Event::Text(_) | Event::Paste(_) | Event::Copy | Event::Cut => true,
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => match key {
            Key::Escape | Key::Enter | Key::Tab => !modifiers.any(),
            Key::Backspace | Key::Delete => !modifiers.shift,
            _ => false,
        },
        _ => false,
    }
}

fn deletion_range(text: &str, range: Range<usize>, event: &Event) -> Range<usize> {
    if !range.is_empty() {
        return range;
    }
    let Event::Key { key, modifiers, .. } = event else {
        return range;
    };
    let cursor = CCursor::new(text[..range.start].chars().count());
    let by_word = modifiers.alt || modifiers.ctrl;
    match key {
        Key::Backspace => {
            let start = if by_word {
                let prefix = text[..range.start].trim_end();
                let word = prefix.trim_end_matches(word_char);
                if word.len() == range.start {
                    cursor.index.saturating_sub(1)
                } else {
                    word.chars().count()
                }
            } else {
                cursor.index.saturating_sub(1)
            };
            byte_at(text, start)..range.end
        }
        Key::Delete => {
            let end = if by_word {
                let suffix = &text[range.end..];
                let rest = suffix.trim_start().trim_start_matches(word_char);
                cursor.index + suffix[..suffix.len() - rest.len()].chars().count().max(1)
            } else {
                cursor.index + 1
            };
            range.start..byte_at(text, end)
        }
        _ => range,
    }
}

fn word_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '$')
}

pub fn byte_at(text: &str, character: usize) -> usize {
    text.char_indices()
        .nth(character)
        .map_or(text.len(), |(byte, _)| byte)
}

pub fn changed_range(before: &str, after: &str) -> (Range<usize>, Range<usize>) {
    // Compare long identical spans in bulk, then align byte boundaries to
    // Unicode scalar values. A changed scalar may share a prefix or suffix.
    let a = before.as_bytes();
    let b = after.as_bytes();
    let mut common = a
        .as_chunks::<128>()
        .0
        .iter()
        .zip(b.as_chunks::<128>().0)
        .take_while(|(l, r)| l == r)
        .count()
        * 128;
    while common < a.len().min(b.len()) && a[common] == b[common] {
        common += 1;
    }
    while !before.is_char_boundary(common) || !after.is_char_boundary(common) {
        common -= 1;
    }
    let mut suffix = a[common..]
        .rchunks_exact(128)
        .zip(b[common..].rchunks_exact(128))
        .take_while(|(l, r)| l == r)
        .count()
        * 128;
    while common + suffix < a.len().min(b.len())
        && a[a.len() - suffix - 1] == b[b.len() - suffix - 1]
    {
        suffix += 1;
    }
    while !before.is_char_boundary(a.len() - suffix) || !after.is_char_boundary(b.len() - suffix) {
        suffix -= 1;
    }
    (common..before.len() - suffix, common..after.len() - suffix)
}

fn shifted(offset: usize, old: &Range<usize>, inserted: usize) -> usize {
    if offset < old.start {
        offset
    } else if offset < old.end {
        old.start
    } else {
        offset - old.len() + inserted
    }
}

fn rebase_folds(folds: &mut Vec<Range<usize>>, old: &Range<usize>, inserted: usize) {
    folds.retain_mut(|fold| {
        if old.end <= fold.start {
            fold.start = shifted(fold.start, old, inserted);
            fold.end = shifted(fold.end, old, inserted);
        } else if old.start < fold.end {
            return false;
        }
        true
    });
}

fn collapse_offset(offset: usize, folds: &[Range<usize>]) -> usize {
    folds
        .iter()
        .filter(|range| range.start < offset && offset <= range.end)
        .map(|range| range.start)
        .min()
        .unwrap_or(offset)
}

/// A widget buffer that projects folded text out of the layout while applying
/// every widget edit directly to the shared source.
pub struct SourceBuffer<'a> {
    pub source: &'a mut String,
    folds: &'a mut Vec<Range<usize>>,
    custom_folds: Option<&'a mut Vec<Range<usize>>>,
    hidden: Vec<Range<usize>>,
    visible: Option<String>,
    pub edits: Vec<(Range<usize>, usize)>,
}

impl<'a> SourceBuffer<'a> {
    pub fn new(source: &'a mut String, folds: &'a mut Vec<Range<usize>>) -> Self {
        let mut buffer = Self {
            source,
            folds,
            custom_folds: None,
            hidden: Vec::new(),
            visible: None,
            edits: Vec::new(),
        };
        buffer.project();
        buffer
    }

    pub(crate) fn track_manual_folds(mut self, custom_folds: &'a mut Vec<Range<usize>>) -> Self {
        self.custom_folds = Some(custom_folds);
        self
    }

    fn project(&mut self) {
        self.hidden.clear();
        self.hidden.extend(self.folds.iter().cloned());
        self.hidden
            .sort_by_key(|range| (range.start, std::cmp::Reverse(range.end)));
        let mut end = 0;
        self.hidden.retain(|range| {
            if range.start < end {
                false
            } else {
                end = range.end;
                true
            }
        });
        self.visible = (!self.hidden.is_empty()).then(|| {
            let mut text = String::new();
            let mut end = 0;
            for range in &self.hidden {
                text.push_str(&self.source[end..range.start]);
                end = range.end;
            }
            text.push_str(&self.source[end..]);
            text
        });
    }

    pub fn source_byte(&self, cursor: usize, after_seam: bool) -> usize {
        self.source_byte_at_visible_byte(byte_at(self.as_str(), cursor), after_seam)
    }

    pub(crate) fn source_byte_at_visible_byte(&self, mut byte: usize, after_seam: bool) -> usize {
        for range in &self.hidden {
            if byte > range.start || after_seam && byte == range.start {
                byte += range.len();
            } else {
                break;
            }
        }
        byte
    }

    pub fn cursor(&self, source: usize) -> CCursor {
        CCursor::new(self.as_str()[..self.visible_byte(source)].chars().count())
    }

    pub(crate) fn visible_byte(&self, source: usize) -> usize {
        let hidden: usize = self
            .hidden
            .iter()
            .take_while(|range| range.start < source)
            .map(|range| source.min(range.end) - range.start)
            .sum();
        source - hidden
    }

    pub fn hides_line(&self, start: usize) -> bool {
        let index = self.hidden.partition_point(|range| range.start < start);
        index > 0 && start <= self.hidden[index - 1].end
    }

    pub fn collapsed(&self, range: &Range<usize>) -> bool {
        self.folds.contains(range)
    }

    pub(crate) fn manual_fold_on_line(&self, start: usize, end: usize) -> Option<&Range<usize>> {
        self.custom_folds
            .as_ref()?
            .iter()
            .find(|range| start <= range.start && range.start <= end && self.folds.contains(range))
    }

    pub fn has_folds(&self) -> bool {
        self.visible.is_some()
    }

    pub fn hides_byte(&self, byte: usize) -> bool {
        let index = self.hidden.partition_point(|range| range.start <= byte);
        index > 0 && byte < self.hidden[index - 1].end
    }

    pub fn project_layout(&self, mut layout: LayoutJob) -> LayoutJob {
        let Some(visible) = &self.visible else {
            return layout;
        };
        let mut hidden = self.hidden.iter().peekable();
        let mut removed = 0;
        for section in std::mem::take(&mut layout.sections) {
            let end = section.byte_range.end;
            let mut start = section.byte_range.start;
            while let Some(&fold) = hidden.peek() {
                if fold.start >= end {
                    break;
                }
                if start < fold.start {
                    let mut visible_section = section.clone();
                    visible_section.byte_range = start - removed..fold.start - removed;
                    layout.sections.push(visible_section);
                }
                start = start.max(fold.end);
                if end < fold.end {
                    break;
                }
                removed += fold.len();
                hidden.next();
            }
            if start < end {
                let mut visible_section = section;
                visible_section.byte_range = start - removed..end - removed;
                layout.sections.push(visible_section);
            }
        }
        layout.text.clone_from(visible);
        layout
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        if self.source[range.clone()] == *text {
            return;
        }
        self.source.replace_range(range.clone(), text);
        self.edits.push((range.clone(), text.len()));
        rebase_folds(self.folds, &range, text.len());
        if let Some(custom) = &mut self.custom_folds {
            rebase_folds(custom, &range, text.len());
        }
        self.project();
    }
}

impl TextBuffer for SourceBuffer<'_> {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        self.visible.as_deref().unwrap_or(self.source)
    }

    fn insert_text(&mut self, text: &str, char_index: usize) -> usize {
        let byte = self.source_byte(char_index, false);
        self.replace(byte..byte, text);
        text.chars().count()
    }

    fn delete_char_range(&mut self, range: Range<usize>) {
        if !range.is_empty() {
            let start = self.source_byte(range.start, true);
            let end = self.source_byte(range.end, false);
            if start < end {
                // A deletion on either side of the fold seam keeps the folded body.
                self.replace(start..end, "");
            }
        }
    }

    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<SourceBuffer<'static>>()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CodeStructure {
    pub folds: Vec<Range<usize>>,
    pub line_count: usize,
    pub line_starts: Vec<usize>,
    documentation: Vec<Range<usize>>,
    literals: Vec<Range<usize>>,
    blocks: Vec<Range<usize>>,
    block_ends: Vec<usize>,
    brackets: Vec<(usize, Option<usize>)>,
}

impl CodeStructure {
    pub(crate) fn inside_literal_or_comment(&self, byte: usize) -> bool {
        let i = self.literals.partition_point(|r| r.end <= byte);
        self.literals.get(i).is_some_and(|r| r.contains(&byte))
    }

    // No newline, indentation, delimiter or lexical state changed. Rebase
    // byte offsets without parsing the suffix or rebuilding the fold tree.
    pub(crate) fn after_word_edit(&self, old_end: usize, new_end: usize) -> Self {
        let mut result = self.clone();
        if old_end == new_end {
            return result;
        }
        let shift = |offset: &mut usize| {
            if *offset >= old_end {
                *offset = *offset - old_end + new_end;
            }
        };
        // Inserting the first word on a line leaves its start in place.
        let first = result
            .line_starts
            .partition_point(|&offset| offset <= old_end);
        for offset in &mut result.line_starts[first..] {
            shift(offset);
        }
        for range in result
            .folds
            .iter_mut()
            .chain(&mut result.blocks)
            .chain(&mut result.documentation)
            .chain(&mut result.literals)
        {
            shift(&mut range.start);
            shift(&mut range.end);
        }
        for offset in &mut result.block_ends {
            shift(offset);
        }
        for (byte, partner) in &mut result.brackets {
            shift(byte);
            if let Some(other) = partner {
                shift(other);
            }
        }
        result
    }

    pub(crate) fn lines_only(text: &str) -> Self {
        let line_starts: Vec<_> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self {
            folds: vec![],
            line_count: line_starts.len(),
            line_starts,
            documentation: vec![],
            literals: vec![],
            blocks: vec![],
            block_ends: vec![],
            brackets: vec![],
        }
    }
    pub fn paired_brackets(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let mut depth = 0usize;
        self.brackets
            .iter()
            .filter_map(move |&(position, partner)| {
                if partner? > position {
                    depth += 1;
                    Some((position, depth - 1))
                } else {
                    depth = depth.saturating_sub(1);
                    Some((position, depth))
                }
            })
    }

    pub fn enclosing_block(&self, byte: usize) -> Option<&Range<usize>> {
        let limit = self.blocks.partition_point(|r| r.start <= byte);
        let first = self.block_ends[..limit].partition_point(|end| *end <= byte);
        self.blocks[first..limit]
            .iter()
            .rev()
            .find(|r| byte < r.end)
    }

    pub fn matching_brackets(&self, caret: usize) -> Option<(usize, usize)> {
        [Some(caret), caret.checked_sub(1)]
            .into_iter()
            .flatten()
            .find_map(|byte| {
                let index = self
                    .brackets
                    .binary_search_by_key(&byte, |&(offset, _)| offset)
                    .ok()?;
                self.brackets[index].1.map(|other| (byte, other))
            })
    }
}

pub fn code_structure(syntax: Syntax, text: &str) -> CodeStructure {
    structure_with_tokens(syntax, text, &[])
}

pub(crate) fn structure_with_tokens(
    syntax: Syntax,
    text: &str,
    cached: &[(u32, TokenKind)],
) -> CodeStructure {
    analyze_structure(syntax, text, cached, |_, _, _| {})
}

pub(crate) fn analyze_structure(
    syntax: Syntax,
    text: &str,
    cached: &[(u32, TokenKind)],
    mut highlight_web: impl FnMut(usize, &str, TokenKind),
) -> CodeStructure {
    let lines: Vec<_> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let line_of = |byte| lines.partition_point(|&start| start <= byte) - 1;
    let end_of = |line: usize| lines.get(line + 1).map_or(text.len(), |start| start - 1);
    let mut regions = Vec::new();
    if matches!(syntax, Syntax::Python | Syntax::Yaml) {
        let mut blocks = Vec::new();
        let mut prior: Option<(usize, usize)> = None;
        for (line, start) in lines.iter().copied().enumerate() {
            let content = &text[start..end_of(line)];
            let trimmed = content.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = content[..content.len() - trimmed.len()]
                .chars()
                .map(|ch| if ch == '\t' { 8 } else { 1 })
                .sum::<usize>();
            while blocks.last().is_some_and(|&(_, depth)| indent <= depth) {
                let (header, _) = blocks.pop().unwrap();
                regions.push(end_of(header)..end_of(prior.unwrap().0));
            }
            if let Some((header, depth)) = prior
                && indent > depth
            {
                blocks.push((header, depth));
            }
            prior = Some((line, indent));
        }
        if let Some((last, _)) = prior {
            for (header, _) in blocks {
                regions.push(end_of(header)..end_of(last));
            }
        }
    }
    let mut blocks = regions.clone();
    let mut documentation = Vec::new();
    let mut literals = Vec::new();
    let mut consecutive_docs: Option<(usize, usize)> = None;
    let mut brackets = Vec::new();
    let mut stack = Vec::new();
    let mut visit = |offset: usize, token: &str, kind: TokenKind| {
        let length = token.len();
        if matches!(
            kind,
            TokenKind::String | TokenKind::Comment | TokenKind::Lifetime | TokenKind::Key
        ) {
            literals.push(offset..offset + length);
        }
        if kind == TokenKind::Comment && token.contains('\n') {
            let range = end_of(line_of(offset))..end_of(line_of(offset + length - 1));
            if matches!(
                syntax,
                Syntax::Rust | Syntax::JavaScript | Syntax::TypeScript | Syntax::Vue
            ) && ((token.starts_with("/**") && !token.starts_with("/***"))
                || syntax == Syntax::Rust && token.starts_with("/*!"))
            {
                documentation.push(range.clone());
            }
            regions.push(range);
        } else if kind == TokenKind::Comment
            && syntax == Syntax::Rust
            && (token.starts_with("//!") || token.starts_with("///") && !token.starts_with("////"))
        {
            let line = line_of(offset);
            if let Some((first, last)) = consecutive_docs
                && line == last + 1
            {
                consecutive_docs = Some((first, line));
            } else {
                if let Some((first, last)) = consecutive_docs
                    && first != last
                {
                    documentation.push(end_of(first)..end_of(last));
                }
                consecutive_docs = Some((line, line));
            }
        } else if length == 1 && kind == TokenKind::Text {
            let byte = token.as_bytes()[0];
            match byte {
                b'{' | b'[' | b'(' => {
                    stack.push((byte, brackets.len()));
                    brackets.push((offset, None));
                }
                b'}' | b']' | b')' => {
                    let expected = match byte {
                        b'}' => b'{',
                        b']' => b'[',
                        _ => b'(',
                    };
                    if let Some((opening, index)) = stack.pop()
                        && opening == expected
                    {
                        let start = brackets[index].0;
                        brackets[index].1 = Some(offset);
                        brackets.push((offset, Some(start)));
                        if line_of(start) < line_of(offset) {
                            let range = end_of(line_of(start))..end_of(line_of(offset));
                            blocks.push(range.clone());
                            regions.push(range);
                        }
                    }
                }
                _ => {}
            }
        }
    };
    if matches!(syntax, Syntax::JavaScript | Syntax::TypeScript) {
        crate::editor::scan_web_tokens(syntax, text, |offset, token, kind| {
            visit(offset, token, kind);
            highlight_web(offset, token, kind);
        });
    } else {
        let mut tokens = cached.iter();
        let mut offset = 0;
        while offset < text.len() {
            let rest = &text[offset..];
            let (length, kind) = tokens
                .next()
                .map(|&(end, kind)| (end as usize - offset, kind))
                .unwrap_or_else(|| syntax.token(rest));
            visit(offset, &rest[..length], kind);
            offset += length;
        }
    }
    if let Some((first, last)) = consecutive_docs
        && first != last
    {
        documentation.push(end_of(first)..end_of(last));
    }
    documentation.sort_unstable_by_key(|range| range.start);
    regions.extend(documentation.iter().cloned());
    for ranges in [&mut regions, &mut documentation, &mut blocks] {
        ranges.sort_by_key(|range| (range.start, std::cmp::Reverse(range.end)));
        ranges.dedup_by_key(|range| range.start);
    }
    CodeStructure {
        folds: regions,
        line_count: lines.len(),
        line_starts: lines,
        documentation,
        literals,
        block_ends: blocks
            .iter()
            .scan(0, |furthest, block| {
                *furthest = block.end.max(*furthest);
                Some(*furthest)
            })
            .collect(),
        blocks,
        brackets,
    }
}

pub fn format_json(text: &str) -> std::io::Result<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(text)?;
    let mut formatted = String::new();
    let mut depth = 0;
    let mut string = false;
    let mut escape = false;
    let mut prior = None;
    for ch in text.chars() {
        if string {
            formatted.push(ch);
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                string = false;
                prior = Some(ch);
            }
            continue;
        }
        if ch.is_ascii_whitespace() {
            continue;
        }
        if matches!(ch, ']' | '}') {
            depth -= 1;
        }
        let empty = matches!((prior, ch), (Some('{'), '}') | (Some('['), ']'));
        if !empty && (matches!(prior, Some('[' | '{' | ',')) || matches!(ch, ']' | '}')) {
            if formatted.len() + depth * 2 > crate::editor::MAX_FILE_BYTES {
                return Err(std::io::Error::other(
                    "Formatted JSON would exceed the 2 MiB editor limit",
                ));
            }
            formatted.push('\n');
            formatted.extend(std::iter::repeat_n(' ', depth * 2));
        } else if prior == Some(':') {
            formatted.push(' ');
        }
        formatted.push(ch);
        match ch {
            '"' => string = true,
            '{' | '[' => depth += 1,
            _ => (),
        }
        prior = Some(ch);
    }
    formatted.push('\n');
    Ok(formatted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_formatting_preserves_object_order_and_value_spelling() {
        let input = r#"{ "z": [1.50e0,{}],"a":"a\"b","a":false}"#;
        let output = r#"{
  "z": [
    1.50e0,
    {}
  ],
  "a": "a\"b",
  "a": false
}
"#;
        assert_eq!(format_json(input).unwrap(), output);
        assert!(format_json(r#"{ "unclosed": [1"#).is_err());
    }

    #[test]
    fn folding_keeps_hidden_text_during_edits() {
        let mut text = "fn first() {\n    hidden();\n}\nfn second() {}".to_owned();
        let mut folds = code_structure(Syntax::Rust, &text).folds;
        let mut buffer = SourceBuffer::new(&mut text, &mut folds);
        assert_eq!(buffer.as_str(), "fn first() {\nfn second() {}");
        buffer.insert_text(" é", "fn first() {".chars().count());
        assert_eq!(buffer.as_str(), "fn first() { é\nfn second() {}");
        buffer.insert_text("pub ", "fn first() { é\n".chars().count());
        assert_eq!(
            buffer.source,
            "fn first() { é\n    hidden();\n}\npub fn second() {}"
        );
    }

    #[test]
    fn matching_brackets_follow_source_offsets_and_skip_quoted_text() {
        let text = "fn main() {\n    let café = [\"[(\" ]; // ]\n}\n";
        let structure = code_structure(Syntax::Rust, text);
        let open = text.find('[').unwrap();
        let close = text.find("];").unwrap();
        let quoted = text.find("\"[(\"").unwrap() + 1;
        assert_eq!(structure.matching_brackets(open), Some((open, close)));
        assert_eq!(structure.matching_brackets(close + 1), Some((close, open)));
        assert_eq!(structure.matching_brackets(quoted), None);
        assert_eq!(structure.matching_brackets(text.rfind(']').unwrap()), None);
    }
}

#[test]
#[ignore = "generated large Rust file performance check"]
fn measure_large_file_structure() {
    use std::{
        hint::black_box,
        time::{Duration, Instant},
    };
    let source = "pub fn add(a: usize, b: usize) -> usize { a + b }\n".repeat(30000);
    let mut full = vec![];
    let mut light = vec![];
    for _ in 0..3 {
        let start = Instant::now();
        let normal = black_box(code_structure(crate::editor::Syntax::Rust, &source));
        full.push(start.elapsed());
        let start = Instant::now();
        let simple = black_box(CodeStructure::lines_only(&source));
        light.push(start.elapsed());
        assert_eq!(simple.line_starts, normal.line_starts);
    }
    full.sort();
    light.sort();
    eprintln!(
        "{} bytes, 30000 lines, structure {:?}, lines only {:?}",
        source.len(),
        full[1],
        light[1]
    );
    assert!(light[1] < Duration::from_millis(100));
}

#[cfg(test)]
#[test]
fn changed_bytes_match_the_scalar_diff_across_chunk_edges() {
    for n in 123..132 {
        let pad = "a".repeat(n);
        for (x, y) in [("🪴", "🪵"), ("λ", "μ"), ("a", ""), ("", "b"), ("α", "α")] {
            let a = format!("{pad}{x}{pad}");
            let b = format!("{pad}{y}{pad}");
            let (old, new) = changed_range(&a, &b);
            let mut applied = a.clone();
            applied.replace_range(old.clone(), &b[new.clone()]);
            assert_eq!(applied, b);
            if x != y {
                assert_eq!(old.len(), x.len());
                assert_eq!(new.len(), y.len());
            }
        }
    }
}
