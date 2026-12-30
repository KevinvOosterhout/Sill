use super::{CodeStructure, EditorCommand, View, shifted, word_char};
use crate::{
    editor::{Syntax, TokenKind},
    lsp::Position,
};
use eframe::egui::{self, Event, Key};
use std::ops::Range;

const MAX_CARETS: usize = 1001;

#[derive(Clone, Copy)]
struct ColumnPoint {
    line: usize,
    column: u32,
}

impl ColumnPoint {
    fn at(text: &str, byte: usize) -> Self {
        let line = text[..byte].rfind('\n').map_or(0, |at| at + 1);
        let column = text[line..byte]
            .trim_end_matches('\r')
            .encode_utf16()
            .count() as u32;
        Self { line, column }
    }

    fn step(&mut self, text: &str, key: Key) {
        let row = &text[self.line..line_end(text, self.line)];
        match key {
            Key::ArrowUp => {
                if let Some(previous) = self.line.checked_sub(1) {
                    self.line = text[..previous].rfind('\n').map_or(0, |at| at + 1);
                }
            }
            Key::ArrowDown => {
                let end = self.line + row.len();
                if end < text.len() {
                    self.line = end + 1;
                }
            }
            Key::ArrowLeft => {
                let byte = column_byte(row, self.column);
                let clamped = row[..byte].encode_utf16().count() as u32;
                if self.column > clamped {
                    self.column -= 1;
                } else if let Some(previous) = row[..byte].chars().next_back() {
                    self.column -= previous.len_utf16() as u32;
                }
            }
            Key::ArrowRight => {
                let next = row[column_byte(row, self.column)..].chars().next();
                self.column = self
                    .column
                    .saturating_add(next.map_or(1, |ch| ch.len_utf16() as u32));
            }
            _ => {}
        }
    }
}

pub(super) struct ColumnSelection {
    anchor: ColumnPoint,
    point: ColumnPoint,
    primary: Range<usize>,
    rows: usize,
}

impl View {
    pub fn expand_to(&mut self, range: Range<usize>) {
        if let Some(old) = &self.selection
            && (range == *old || range.start > old.start || range.end < old.end)
        {
            return;
        }
        self.selection_stack.extend(self.selection.clone());
        self.select_visible(range);
    }

    fn select_visible(&mut self, range: Range<usize>) {
        self.folded
            .retain(|fold| fold.end <= range.start || fold.start >= range.end);
        self.selection = Some(range);
        self.selection_backwards = false;
        self.column_selection = None;
        self.extra.clear();
        self.needle.clear();
        self.reset_cursor = true;
    }

    pub fn apply_editor_command(
        &mut self,
        command: EditorCommand,
        text: &mut String,
        syntax: Syntax,
        structure: &CodeStructure,
    ) -> bool {
        let selection = self.selection.clone().unwrap_or_default();
        if matches!(
            command,
            EditorCommand::MoveStatementUp | EditorCommand::MoveStatementDown
        ) {
            return self.move_statement(
                text,
                syntax,
                selection,
                structure,
                command == EditorCommand::MoveStatementDown,
            );
        }
        if command.is_edit() {
            return self.edit(command, text, syntax, selection);
        }
        match command {
            EditorCommand::ExpandFoldDepth { .. }
            | EditorCommand::FoldDocumentation(_)
            | EditorCommand::FoldSelection
            | EditorCommand::FoldCodeBlock => self.folding_command(command, text, structure),
            EditorCommand::ToggleFold
            | EditorCommand::ExpandFold
            | EditorCommand::CollapseFold
            | EditorCommand::ExpandFoldRecursively
            | EditorCommand::CollapseFoldRecursively => {
                self.fold_at_caret(command, text, &selection, structure);
            }
            EditorCommand::MatchBrace => {
                if let Some((_, target)) = structure.matching_brackets(self.caret(&selection)) {
                    self.select_visible(target..target);
                }
            }
            EditorCommand::CodeBlockStart
            | EditorCommand::CodeBlockEnd
            | EditorCommand::SelectToCodeBlockStart
            | EditorCommand::SelectToCodeBlockEnd => {
                self.move_to_code_block(command, text, syntax, selection, structure);
            }
            EditorCommand::ExpandSelection => {
                if let Some(range) = enclosing_range(text, &selection, structure) {
                    self.expand_to(range);
                }
            }
            EditorCommand::ShrinkSelection => {
                if let Some(range) = self.selection_stack.pop() {
                    self.select_visible(range);
                }
            }
            EditorCommand::SelectLine => self.select_visible(line_bounds(text, &selection)),
            EditorCommand::CaretPerLine | EditorCommand::RectangleSelection => {
                self.carets_on_lines(text, selection, command);
            }
            EditorCommand::CloneCaretAbove | EditorCommand::CloneCaretBelow => {
                self.clone_caret(text, selection, command == EditorCommand::CloneCaretAbove);
            }
            EditorCommand::ToggleColumnMode => {
                if self.column_mode {
                    let caret = self.caret(&selection);
                    self.set_selection(Some(caret..caret));
                } else {
                    self.set_selection(self.selection.clone());
                }
                self.column_mode = !self.column_mode;
            }
            EditorCommand::RemoveCaret => {
                self.extra.pop();
                self.reset_cursor = true;
            }
            EditorCommand::NextWordOccurrence | EditorCommand::PreviousWordOccurrence => {
                if let Some(range) = word_occurrence(
                    text,
                    self.caret(&selection),
                    command == EditorCommand::PreviousWordOccurrence,
                ) {
                    self.select_visible(range);
                }
            }
            EditorCommand::NextTemplateParameter | EditorCommand::PreviousTemplateParameter => {
                self.step_template_parameter(command == EditorCommand::PreviousTemplateParameter);
            }
            _ => self.command(command, text, &structure.folds),
        }
        false
    }

    pub fn column_input(&mut self, text: &str, ui: &egui::Ui) -> bool {
        let Some(selection) = self.selection.clone().filter(|_| self.column_mode) else {
            return false;
        };
        let arrows = ui.input_mut(|input| {
            let mut arrows = Vec::new();
            input.events.retain(|event| {
                if let Event::Key {
                    key: key @ (Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight),
                    pressed: true,
                    modifiers: egui::Modifiers::SHIFT,
                    ..
                } = *event
                {
                    arrows.push(key);
                    false
                } else {
                    true
                }
            });
            arrows
        });
        if arrows.is_empty() {
            return false;
        }
        let (anchor, mut point, mut rows) = if let Some(column) = self
            .column_selection
            .take()
            .filter(|column| column.primary == selection)
        {
            (column.anchor, column.point, column.rows)
        } else {
            let (anchor, caret) = if self.selection_backwards {
                (selection.end, selection.start)
            } else {
                (selection.start, selection.end)
            };
            let point = ColumnPoint::at(text, caret);
            let newlines = text[selection]
                .bytes()
                .filter(|&byte| byte == b'\n')
                .take(MAX_CARETS)
                .count();
            if newlines < MAX_CARETS {
                (ColumnPoint::at(text, anchor), point, newlines + 1)
            } else {
                (point, point, 1)
            }
        };
        for key in arrows {
            let original = point;
            point.step(text, key);
            if original.line != point.line {
                let extended =
                    point.line.abs_diff(anchor.line) > original.line.abs_diff(anchor.line);
                if extended && rows == MAX_CARETS {
                    point = original;
                } else if extended {
                    rows += 1;
                } else {
                    rows -= 1;
                }
            }
        }
        let left = anchor.column.min(point.column);
        let right = anchor.column.max(point.column);
        let last = anchor.line.max(point.line);
        let mut line = anchor.line.min(point.line);
        let mut primary = None;
        let mut extra = Vec::with_capacity(rows - 1);
        for row in text[line..line_end(text, last)].split('\n') {
            let range = line + column_byte(row, left)..line + column_byte(row, right);
            if line == point.line {
                primary = Some(range);
            } else {
                extra.push(range);
            }
            line += row.len() + 1;
        }
        if let Some(primary) = primary {
            self.select_visible(primary.clone());
            self.unfold_secondary_ranges(&extra);
            self.selection_backwards = point.column < anchor.column;
            self.extra = extra;
            self.column_selection = Some(ColumnSelection {
                anchor,
                point,
                primary,
                rows,
            });
        }
        true
    }

    fn caret(&self, selection: &Range<usize>) -> usize {
        if self.selection_backwards {
            selection.start
        } else {
            selection.end
        }
    }

    fn unfold_secondary_ranges(&mut self, ranges: &[Range<usize>]) {
        self.folded.retain(|fold| {
            let first = ranges.partition_point(|range| range.end <= fold.start);
            ranges
                .get(first)
                .is_none_or(|range| range.start >= fold.end)
        });
    }

    fn fold_at_caret(
        &mut self,
        command: EditorCommand,
        text: &str,
        selection: &Range<usize>,
        structure: &CodeStructure,
    ) {
        let caret = self.caret(selection);
        let line = line_bounds(text, &(caret..caret));
        let expand = matches!(
            command,
            EditorCommand::ExpandFold | EditorCommand::ExpandFoldRecursively
        );
        let recursive = matches!(
            command,
            EditorCommand::ExpandFoldRecursively | EditorCommand::CollapseFoldRecursively
        );
        let candidates = if expand && !recursive {
            &self.folded
        } else {
            &structure.folds
        };
        let at = candidates.partition_point(|range| range.start <= line.end);
        let Some(range) = candidates[..at].iter().rev().find(|range| {
            range.start <= caret && caret <= range.end
                || line.contains(&range.start)
                || range.start == line.end
        }) else {
            return;
        };
        if command == EditorCommand::ToggleFold {
            self.toggle_fold(range.clone());
            return;
        }
        let first = structure
            .folds
            .partition_point(|fold| fold.start < range.start);
        let regions: Vec<_> = structure.folds[first..]
            .iter()
            .take_while(|fold| fold.start <= range.end)
            .filter(|fold| fold.end <= range.end && (recursive || fold.start == range.start))
            .cloned()
            .collect();
        self.set_folds(&regions, !expand);
    }

    fn move_to_code_block(
        &mut self,
        command: EditorCommand,
        text: &str,
        syntax: Syntax,
        selection: Range<usize>,
        structure: &CodeStructure,
    ) {
        let caret = self.caret(&selection);
        let to_start = matches!(
            command,
            EditorCommand::CodeBlockStart | EditorCommand::SelectToCodeBlockStart
        );
        let region = structure
            .brackets
            .iter()
            .rev()
            .find_map(|&(open, close)| {
                let close = close.filter(|&close| open < close)?;
                (text.as_bytes()[open] == b'{'
                    && open <= caret
                    && caret <= close
                    && if to_start {
                        open < caret
                    } else {
                        caret < close
                    })
                .then_some(open..close)
            })
            .or_else(|| {
                if matches!(syntax, Syntax::Python | Syntax::Yaml) {
                    structure
                        .folds
                        .iter()
                        .rev()
                        .find(|range| range.start <= caret && caret <= range.end)
                        .cloned()
                } else {
                    None
                }
            });
        if let Some(region) = region {
            let target = if to_start { region.start } else { region.end };
            if matches!(
                command,
                EditorCommand::SelectToCodeBlockStart | EditorCommand::SelectToCodeBlockEnd
            ) {
                let anchor = if self.selection_backwards {
                    selection.end
                } else {
                    selection.start
                };
                self.select_visible(target.min(anchor)..target.max(anchor));
                self.selection_backwards = target < anchor;
            } else {
                self.select_visible(target..target);
            }
        }
    }

    fn clone_caret(&mut self, text: &str, selection: Range<usize>, above: bool) {
        if self.extra.len() + 1 >= MAX_CARETS {
            return;
        }
        let start = ColumnPoint::at(text, selection.start);
        let end = ColumnPoint::at(text, selection.end);
        if start.line != end.line {
            return;
        }
        let line = line_bounds(text, &selection);
        let target = if above {
            line.start.checked_sub(1)
        } else {
            line.end.checked_add(1).filter(|&at| at <= text.len())
        };
        let Some(target) = target else {
            return;
        };
        let adjacent = line_bounds(text, &(target..target));
        let adjacent_text = &text[adjacent.clone()];
        let range = adjacent.start + column_byte(adjacent_text, start.column)
            ..adjacent.start + column_byte(adjacent_text, end.column);
        let mut extra = std::mem::take(&mut self.extra);
        extra.retain(|previous| *previous != range);
        extra.push(selection);
        let backwards = self.selection_backwards;
        self.select_visible(range);
        self.selection_backwards = backwards;
        self.extra = extra;
    }

    fn move_statement(
        &mut self,
        text: &mut String,
        syntax: Syntax,
        selection: Range<usize>,
        structure: &CodeStructure,
        down: bool,
    ) -> bool {
        if !self.extra.is_empty()
            || !matches!(
                syntax,
                Syntax::JavaScript | Syntax::TypeScript | Syntax::Rust
            )
        {
            return false;
        }
        let line = line_bounds(text, &selection);
        let scope = structure
            .brackets
            .iter()
            .rev()
            .find_map(|&(open, close)| {
                let close = close.filter(|&close| open < close)?;
                (text.as_bytes()[open] == b'{' && open < line.start && line.end <= close)
                    .then_some(open + 1..close)
            })
            .unwrap_or(0..text.len());
        let statements = statement_ranges(text, syntax, structure, scope);
        let Some(current) = statements
            .iter()
            .position(|range| range.start <= line.start && line.end <= range.end)
        else {
            return false;
        };
        let Some(first) = current.checked_sub(usize::from(!down)) else {
            return false;
        };
        let Some((left, right)) = statements.get(first).zip(statements.get(first + 1)) else {
            return false;
        };
        let gap = &text[left.end..right.start];
        if !gap.contains('\n') || !gap.trim().is_empty() {
            return false;
        }
        let insert = format!("{}{gap}{}", &text[right.clone()], &text[left.clone()]);
        let moved = &statements[current];
        let shift = if down { right.len() + gap.len() } else { 0 };
        let range = left.start..right.end;
        if text[range.clone()] == insert {
            return false;
        }
        self.apply_edits(
            text,
            vec![Edit {
                range,
                text: insert,
                selection: selection.start - moved.start + shift
                    ..selection.end.min(moved.end) - moved.start + shift,
            }],
        )
    }

    fn carets_on_lines(&mut self, text: &str, selection: Range<usize>, command: EditorCommand) {
        let start = ColumnPoint::at(text, selection.start);
        let end = ColumnPoint::at(text, selection.end);
        let rectangular = matches!(command, EditorCommand::RectangleSelection);
        if start.line == end.line {
            return;
        }
        let first = start.column.min(end.column);
        let last = start.column.max(end.column);
        let line = line_bounds(text, &selection);
        let mut start = line.start;
        let mut ranges: Vec<_> = text[line]
            .split('\n')
            .take(MAX_CARETS)
            .map(|line| {
                let (left, right) = if rectangular {
                    (column_byte(line, first), column_byte(line, last))
                } else {
                    let end = line.trim_end_matches('\r').len();
                    (end, end)
                };
                let range = start + left..start + right;
                start += line.len() + 1;
                range
            })
            .collect();
        if let Some(primary) = ranges.pop() {
            self.select_visible(primary);
            self.unfold_secondary_ranges(&ranges);
            self.extra = ranges;
        }
    }

    fn edit(
        &mut self,
        command: EditorCommand,
        text: &mut String,
        syntax: Syntax,
        selection: Range<usize>,
    ) -> bool {
        let local = matches!(
            command,
            EditorCommand::ToggleCase
                | EditorCommand::SplitLine
                | EditorCommand::CommentBlock
                | EditorCommand::Delete
                | EditorCommand::Transpose
                | EditorCommand::EncodeXmlCharacters
        );
        let whole_file = self.extra.is_empty()
            && selection.is_empty()
            && matches!(
                command,
                EditorCommand::SortLines
                    | EditorCommand::ReverseLines
                    | EditorCommand::ConvertIndentToSpaces
                    | EditorCommand::ConvertIndentToTabs
            );
        let neighboring_lines = matches!(
            command,
            EditorCommand::MoveUp | EditorCommand::MoveDown | EditorCommand::DeleteLine
        );
        let mut targets: Vec<_> = std::iter::once(selection)
            .chain(self.extra.iter().cloned())
            .map(|selection| {
                let use_selection =
                    local || command == EditorCommand::Duplicate && !selection.is_empty();
                let range = if whole_file {
                    0..text.len().saturating_sub(usize::from(text.ends_with('\n')))
                } else if command == EditorCommand::FillParagraph && selection.is_empty() {
                    paragraph_bounds(text, &selection)
                } else if use_selection {
                    selection.clone()
                } else {
                    line_bounds(text, &selection)
                };
                EditTarget { range, selection }
            })
            .collect();
        targets.sort_unstable_by_key(|target| (target.range.start, target.range.end));
        let mut merged: Vec<EditTarget> = Vec::new();
        for target in targets {
            if let Some(previous) = merged.last_mut()
                && target.range.start <= previous.range.end + usize::from(neighboring_lines)
            {
                previous.range.end = previous.range.end.max(target.range.end);
                previous.selection.start = previous.selection.start.min(target.selection.start);
                previous.selection.end = previous.selection.end.max(target.selection.end);
            } else {
                merged.push(target);
            }
        }
        let indentation = if command == EditorCommand::AutoIndent
            && let (Some(first), Some(last)) = (merged.first(), merged.last())
        {
            indentation_levels(text, syntax, first.range.start..last.range.end)
        } else {
            Vec::new()
        };
        let mut edits: Vec<_> = merged
            .into_iter()
            .filter_map(|target| {
                if command == EditorCommand::AutoIndent {
                    auto_indent(text, target, &indentation)
                } else {
                    line_edit(command, text, syntax, target)
                }
            })
            .collect();
        edits.sort_unstable_by_key(|edit| (edit.range.start, edit.range.end));
        let mut end = 0;
        edits.retain(|edit| {
            if edit.range.start < end || text[edit.range.clone()] == edit.text {
                return false;
            }
            end = edit.range.end;
            true
        });
        let size = edits.iter().fold(text.len() as i64, |size, edit| {
            size + edit.text.len() as i64 - edit.range.len() as i64
        });
        if size > crate::editor::MAX_FILE_BYTES as i64 {
            return false;
        }
        self.apply_edits(text, edits)
    }

    fn apply_edits(&mut self, text: &mut String, edits: Vec<Edit>) -> bool {
        if edits.is_empty() {
            return false;
        }
        let mut delta = 0isize;
        let mut carets = Vec::new();
        for edit in edits {
            let start = edit.range.start.saturating_add_signed(delta);
            let stop = edit.range.end.saturating_add_signed(delta);
            text.replace_range(start..stop, &edit.text);
            self.rebase_active_folds(&(start..stop), edit.text.len());
            delta += edit.text.len() as isize - edit.range.len() as isize;
            carets.push(start + edit.selection.start..start + edit.selection.end);
        }
        if let Some(primary) = carets.first().cloned() {
            let backwards = self.selection_backwards && !primary.is_empty();
            self.select_visible(primary);
            self.selection_backwards = backwards;
            self.extra = carets.into_iter().skip(1).collect();
        }
        self.layout = None;
        self.selection_stack.clear();
        self.generated_closer = None;
        self.template_stops.clear();
        true
    }

    pub fn has_template_stops(&self) -> bool {
        !self.template_stops.is_empty()
    }

    pub fn can_step_template_parameter(&self, reverse: bool) -> bool {
        !self.template_stops.is_empty() && (!reverse || self.template_index > 0)
    }

    fn step_template_parameter(&mut self, reverse: bool) {
        if !self.can_step_template_parameter(reverse) {
            return;
        }
        self.template_index = if reverse {
            self.template_index - 1
        } else {
            (self.template_index + 1).min(self.template_stops.len() - 1)
        };
        self.select_visible(self.template_stops[self.template_index].clone());
        if self.template_index + 1 == self.template_stops.len() {
            self.template_stops.clear();
        }
    }

    pub fn smart_input(
        &mut self,
        text: &mut String,
        ui: &egui::Ui,
        syntax: Syntax,
        enabled: bool,
    ) -> Option<(Range<usize>, usize)> {
        if !self.extra.is_empty() {
            return None;
        }
        let range = self.selection.clone()?;
        let action = ui.input_mut(|input| {
            let mut candidates = input
                .events
                .iter()
                .enumerate()
                .filter_map(|(index, event)| {
                    let selection = range.clone();
                    let action = match event {
                        Event::Key {
                            key: Key::Escape,
                            pressed: true,
                            modifiers,
                            ..
                        } if !modifiers.any() && !self.template_stops.is_empty() => {
                            Some(SmartInput::EndTemplate)
                        }
                        Event::Key {
                            key: Key::Tab,
                            pressed: true,
                            modifiers,
                            ..
                        } if !(modifiers.alt || modifiers.ctrl || modifiers.command) => {
                            if !self.template_stops.is_empty() {
                                Some(SmartInput::TabStop {
                                    reverse: modifiers.shift,
                                })
                            } else if !enabled {
                                None
                            } else if modifiers.shift || text[selection.clone()].contains('\n') {
                                Some(SmartInput::Line(if modifiers.shift {
                                    EditorCommand::Outdent
                                } else {
                                    EditorCommand::Indent
                                }))
                            } else if matches!(
                                syntax,
                                Syntax::Plain
                                    | Syntax::Markdown
                                    | Syntax::Dotenv
                                    | Syntax::Dockerfile
                            ) {
                                None
                            } else {
                                Some(SmartInput::Insert {
                                    text: " ".repeat(syntax.indent_width()),
                                    caret: syntax.indent_width(),
                                    closer: None,
                                })
                            }
                        }
                        Event::Key {
                            key: Key::Enter,
                            pressed: true,
                            modifiers,
                            ..
                        } if enabled
                            && !matches!(
                                syntax,
                                Syntax::Plain
                                    | Syntax::Markdown
                                    | Syntax::Dotenv
                                    | Syntax::Dockerfile
                            )
                            && !modifiers.any() =>
                        {
                            newline_input(text, &selection, syntax)
                        }
                        Event::Text(value) if enabled => {
                            self.delimiter_input(text, selection, syntax, value)
                        }
                        _ => None,
                    };
                    action.map(|action| (index, action))
                });
            let (index, action) = candidates.next()?;
            if candidates.next().is_some() {
                return None;
            }
            input.events.remove(index);
            Some(action)
        });
        match action {
            Some(SmartInput::Line(command)) => {
                let before = text.clone();
                if self.edit(command, text, syntax, range) {
                    let (old, new) = super::changed_range(&before, text);
                    return Some((old, new.len()));
                }
            }
            Some(SmartInput::Insert {
                text: insertion,
                caret,
                closer,
            }) => {
                text.replace_range(range.clone(), &insertion);
                self.rebase_active_folds(&range, insertion.len());
                self.widget_edits(&[(range.clone(), insertion.len())]);
                let at = range.start + caret;
                self.selection = Some(at..at);
                self.generated_closer = closer.map(|value| (at, value));
                self.selection_stack.clear();
                self.layout = None;
                self.reset_cursor = true;
                return Some((range, insertion.len()));
            }
            Some(SmartInput::SkipCloser) => {
                self.select_visible(range.start + 1..range.start + 1);
                self.generated_closer = None;
            }
            Some(SmartInput::TabStop { reverse }) => {
                self.step_template_parameter(reverse);
            }
            Some(SmartInput::EndTemplate) => self.template_stops.clear(),
            None => {}
        }
        None
    }

    fn delimiter_input(
        &self,
        text: &str,
        selection: Range<usize>,
        syntax: Syntax,
        typed: &str,
    ) -> Option<SmartInput> {
        if matches!(
            syntax,
            Syntax::Plain | Syntax::Markdown | Syntax::Dotenv | Syntax::Dockerfile
        ) || typed.len() != 1
        {
            return None;
        }
        let typed = typed.chars().next()?;
        if selection.is_empty()
            && self.generated_closer == Some((selection.start, typed))
            && text[selection.start..].starts_with(typed)
        {
            return Some(SmartInput::SkipCloser);
        }
        let closer = match typed {
            '(' => ')',
            '[' => ']',
            '{' => '}',
            '"' => '"',
            '\'' if matches!(
                syntax,
                Syntax::Python
                    | Syntax::JavaScript
                    | Syntax::TypeScript
                    | Syntax::Vue
                    | Syntax::Toml
                    | Syntax::Yaml
            ) =>
            {
                '\''
            }
            '`' if matches!(
                syntax,
                Syntax::JavaScript | Syntax::TypeScript | Syntax::Vue
            ) =>
            {
                '`'
            }
            _ => return None,
        };
        if selection.is_empty() && inside_literal(text, selection.start, syntax) {
            return None;
        }
        let next = text[selection.end..].chars().next();
        let previous = text[..selection.start].chars().next_back();
        if selection.is_empty()
            && (next.is_some_and(|ch| {
                !ch.is_whitespace() && !matches!(ch, ',' | ';' | ')' | ']' | '}')
            }) || typed == closer && previous.is_some_and(|ch| word_char(ch) || ch == '\\'))
        {
            return None;
        }
        let value = &text[selection.clone()];
        Some(SmartInput::Insert {
            text: format!("{typed}{value}{closer}"),
            caret: typed.len_utf8() + value.len(),
            closer: Some(closer),
        })
    }

    pub fn widget_edits(&mut self, edits: &[(Range<usize>, usize)]) {
        if edits.is_empty() {
            return;
        }
        self.selection_stack.clear();
        self.column_selection = None;
        for (old, inserted) in edits {
            if let Some((at, closer)) = self.generated_closer {
                self.generated_closer = (!(old.start <= at && at < old.end))
                    .then_some((shifted(at, old, *inserted), closer));
            }
            let mut abandon = false;
            for (index, stop) in self.template_stops.iter_mut().enumerate() {
                if index == self.template_index && old.start >= stop.start && old.end <= stop.end {
                    stop.end = stop.end - old.len() + inserted;
                } else if old.end <= stop.start {
                    stop.start = shifted(stop.start, old, *inserted);
                    stop.end = shifted(stop.end, old, *inserted);
                } else if old.start < stop.end {
                    abandon = true;
                }
            }
            if abandon {
                self.template_stops.clear();
            }
        }
    }

    pub fn clear_selection_history(&mut self) {
        self.selection_stack.clear();
        self.column_selection = None;
    }

    pub fn select_template(&mut self, mut stops: Vec<Range<usize>>, end: usize) {
        if stops.is_empty() {
            self.set_selection(Some(end..end));
        } else {
            let first = stops[0].clone();
            stops.push(end..end);
            self.select_visible(first);
            self.template_stops = stops;
            self.template_index = 0;
        }
    }
}

enum SmartInput {
    Line(EditorCommand),
    Insert {
        text: String,
        caret: usize,
        closer: Option<char>,
    },
    SkipCloser,
    TabStop {
        reverse: bool,
    },
    EndTemplate,
}

fn inside_literal(text: &str, caret: usize, syntax: Syntax) -> bool {
    let bounds = line_bounds(text, &(caret..caret));
    if bounds.len() > 4096 {
        return true;
    }
    let line = &text[bounds.clone()];
    let caret = caret - bounds.start;
    let mut at = 0;
    while at < caret {
        let (length, kind) = syntax.token(&line[at..]);
        let end = at + length;
        if kind == TokenKind::Comment && end >= caret || kind == TokenKind::String && end > caret {
            return true;
        }
        at = end;
    }
    false
}

fn newline_input(text: &str, range: &Range<usize>, syntax: Syntax) -> Option<SmartInput> {
    let line = line_bounds(text, range);
    let prefix = &text[line.start..range.start];
    let whitespace = indentation(prefix);
    let opener = prefix.trim_end().chars().next_back();
    let extra = opener
        .is_some_and(|ch| matches!(ch, '{' | '[' | '(') || syntax == Syntax::Python && ch == ':');
    let indent = if extra {
        " ".repeat(syntax.indent_width())
    } else {
        String::new()
    };
    let mut insertion = format!("\n{whitespace}{indent}");
    let caret = insertion.len();
    let suffix = &text[range.end..];
    if range.is_empty()
        && matches!(
            (opener, suffix.chars().next()),
            (Some('{'), Some('}')) | (Some('['), Some(']')) | (Some('('), Some(')'))
        )
    {
        insertion.push('\n');
        insertion.push_str(whitespace);
    }
    (caret > 1 || insertion.len() > 1).then_some(SmartInput::Insert {
        text: insertion,
        caret,
        closer: None,
    })
}

fn enclosing_range(
    text: &str,
    selection: &Range<usize>,
    structure: &CodeStructure,
) -> Option<Range<usize>> {
    let start = text[..selection.start].trim_end_matches(word_char).len();
    let end = text[selection.end..]
        .find(|ch| !word_char(ch))
        .map_or(text.len(), |length| selection.end + length);
    let mut options = vec![start..end, line_bounds(text, selection), 0..text.len()];
    for (open, close) in &structure.brackets {
        if let Some(close) = close.filter(|close| *close > *open)
            && *open < selection.start
            && selection.end <= close
        {
            options.push(open + 1..close);
            options.push(*open..close + 1);
        }
    }
    options
        .into_iter()
        .filter(|range| {
            range.start <= selection.start && selection.end <= range.end && range != selection
        })
        .min_by_key(Range::len)
}

fn line_bounds(text: &str, range: &Range<usize>) -> Range<usize> {
    let end_before_newline = if range.end > range.start && text.as_bytes()[range.end - 1] == b'\n' {
        range.end - 1
    } else {
        range.end
    };
    let start = text[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let end = line_end(text, end_before_newline);
    start..end
}

fn line_end(text: &str, offset: usize) -> usize {
    text[offset..]
        .find('\n')
        .map_or(text.len(), |at| offset + at)
}

fn word_occurrence(source: &str, caret: usize, previous: bool) -> Option<Range<usize>> {
    let start = source[..caret].trim_end_matches(word_char).len();
    let end = source[caret..]
        .find(|ch| !word_char(ch))
        .map_or(source.len(), |offset| caret + offset);
    if start == end {
        return None;
    }
    let needle = &source[start..end];
    let word_matches = || {
        source.match_indices(needle).filter_map(|(at, word)| {
            let stop = at + word.len();
            (!source[..at].chars().next_back().is_some_and(word_char)
                && !source[stop..].chars().next().is_some_and(word_char))
            .then_some(at..stop)
        })
    };
    if previous {
        word_matches()
            .filter(|range| range.end <= start)
            .last()
            .or_else(|| word_matches().filter(|range| range.start >= end).last())
    } else {
        word_matches()
            .find(|range| range.start >= end)
            .or_else(|| word_matches().find(|range| range.end <= start))
    }
}

fn paragraph_prefix(line: &str) -> &str {
    let indent = indentation(line);
    let body = &line[indent.len()..];
    for marker in ["/// ", "//! ", "// ", "# ", "* ", "> "] {
        if body.starts_with(marker) {
            return &line[..indent.len() + marker.len()];
        }
    }
    indent
}

fn paragraph_bounds(source: &str, selection: &Range<usize>) -> Range<usize> {
    let mut range = line_bounds(source, selection);
    let line = &source[range.clone()];
    let prefix = paragraph_prefix(line);
    if line[prefix.len()..].trim().is_empty() {
        return range;
    }
    for previous in source[..range.start].split_terminator('\n').rev() {
        if paragraph_prefix(previous) != prefix || previous[prefix.len()..].trim().is_empty() {
            break;
        }
        range.start -= previous.len() + 1;
    }
    if range.end < source.len() {
        for next in source[range.end + 1..].split('\n') {
            if paragraph_prefix(next) != prefix || next[prefix.len()..].trim().is_empty() {
                break;
            }
            range.end += next.len() + 1;
        }
    }
    range
}

fn fill_paragraph(source: &str) -> String {
    let mut result = String::new();
    let mut active = None;
    let mut column = 0;
    for (index, line) in source.split('\n').enumerate() {
        let prefix = paragraph_prefix(line);
        let body = &line[prefix.len()..];
        if body.trim().is_empty() {
            if index != 0 {
                result.push('\n');
            }
            result.push_str(line);
            active = None;
            continue;
        }
        if active != Some(prefix) {
            if index != 0 {
                result.push('\n');
            }
            result.push_str(prefix);
            active = Some(prefix);
            column = prefix.chars().count();
        }
        let indent = prefix.chars().count();
        for word in body.split_whitespace() {
            let width = word.chars().count();
            if column > indent {
                if column + 1 + width > 80 {
                    result.push('\n');
                    result.push_str(prefix);
                    column = indent;
                } else {
                    result.push(' ');
                    column += 1;
                }
            }
            result.push_str(word);
            column += width;
        }
    }
    result
}

fn convert_indentation(source: &str, width: usize, tabs: bool) -> String {
    let mut result = String::with_capacity(source.len());
    for (index, line) in source.split('\n').enumerate() {
        if index != 0 {
            result.push('\n');
        }
        let leading = indentation(line);
        let columns = leading.bytes().fold(0, |column, ch| {
            column
                + if ch == b'\t' {
                    width - column % width
                } else {
                    1
                }
        });
        if tabs {
            result.extend(std::iter::repeat_n('\t', columns / width));
            result.extend(std::iter::repeat_n(' ', columns % width));
        } else {
            result.extend(std::iter::repeat_n(' ', columns));
        }
        result.push_str(&line[leading.len()..]);
    }
    result
}

pub(crate) fn escape_xml(source: &str) -> String {
    let mut escaped = String::with_capacity(source.len());
    for ch in source.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            ch => escaped.push(ch),
        }
    }
    escaped
}

fn statement_ranges(
    source: &str,
    syntax: Syntax,
    structure: &CodeStructure,
    scope: Range<usize>,
) -> Vec<Range<usize>> {
    let mut statements = Vec::new();
    let mut start = None;
    let mut offset = scope.start;
    while offset < scope.end {
        let (length, kind) = syntax.token(&source[offset..scope.end]);
        let token = &source[offset..offset + length];
        if token == "\n"
            && matches!(syntax, Syntax::JavaScript | Syntax::TypeScript)
            && let Some(first) = start
            && !javascript_line_continues(&source[first..offset], &source[offset + 1..scope.end])
        {
            start = None;
        }
        if token.trim().is_empty() || kind == TokenKind::Comment {
            offset += length;
            continue;
        }
        let first = *start.get_or_insert(offset);
        let mut end = offset + length;
        let mut complete = token == ";";
        if matches!(token, "(" | "[" | "{")
            && let Ok(index) = structure
                .brackets
                .binary_search_by_key(&offset, |&(at, _)| at)
            && let Some(close) = structure.brackets[index].1.filter(|&close| close > offset)
            && close < scope.end
        {
            end = close + 1;
            complete = token == "{"
                && source[first..offset].split_ascii_whitespace().any(|word| {
                    word == if syntax == Syntax::Rust {
                        "fn"
                    } else {
                        "function"
                    }
                });
            complete &= !source[end..line_end(source, end)]
                .trim_start()
                .starts_with(';');
        }
        if complete {
            let bounds = line_bounds(source, &(first..end));
            if source[bounds.start..first].trim().is_empty()
                && source[end..bounds.end].trim().is_empty()
            {
                statements.push(bounds);
            }
            start = None;
        }
        offset = end;
    }
    statements
}

fn javascript_line_continues(before: &str, after: &str) -> bool {
    let before = before.trim_end();
    let after = after.trim_start();
    let operator = |ch| {
        matches!(
            ch,
            '=' | ',' | '.' | ':' | '?' | '+' | '-' | '*' | '/' | '%' | '&' | '|' | '^' | '<' | '>'
        )
    };
    before.ends_with(operator)
        || after.starts_with(operator)
        || after.starts_with(['(', '[', '{', '`', ';'])
        || after.starts_with("in ")
        || after.starts_with("instanceof ")
}

fn column_byte(line: &str, column: u32) -> usize {
    let position = Position {
        line: 0,
        character: Position::clamp_column(column, line),
    };
    position.offset(line).unwrap_or(line.len())
}

fn indentation(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

struct Edit {
    range: Range<usize>,
    text: String,
    selection: Range<usize>,
}

struct EditTarget {
    range: Range<usize>,
    selection: Range<usize>,
}

fn indentation_levels(source: &str, syntax: Syntax, scope: Range<usize>) -> Vec<(usize, usize)> {
    if !matches!(
        syntax,
        Syntax::JavaScript | Syntax::TypeScript | Syntax::Json | Syntax::Rust
    ) {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut depth = 0usize;
    let mut line_start = 0;
    let mut offset = 0;
    let mut budget = crate::editor::MAX_FILE_BYTES.saturating_sub(source.len());
    while offset < source.len() && offset <= scope.end {
        if offset == line_start && offset >= scope.start {
            let content = source[offset..].trim_start_matches([' ', '\t']);
            if !content.is_empty() && !content.starts_with('\n') {
                let closers = content
                    .bytes()
                    .take_while(|byte| matches!(byte, b'}' | b']' | b')'))
                    .count();
                let width = depth.saturating_sub(closers) * syntax.indent_width();
                let original = source[offset..].len() - content.len();
                let Some(remaining) = budget.checked_sub(width.saturating_sub(original)) else {
                    return Vec::new();
                };
                budget = remaining;
                result.push((offset, width));
            }
        }
        let (length, _) = syntax.token(&source[offset..]);
        let token = &source[offset..offset + length];
        match token {
            "{" | "[" | "(" => depth += 1,
            "}" | "]" | ")" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if let Some(last) = token.rfind('\n') {
            line_start = offset + last + 1;
        }
        offset += length;
    }
    result
}

fn auto_indent(
    source: &str,
    EditTarget { range, selection }: EditTarget,
    levels: &[(usize, usize)],
) -> Option<Edit> {
    let from = levels.partition_point(|(at, _)| *at < range.start);
    if levels.get(from).is_none_or(|(at, _)| *at > range.end) {
        return None;
    }
    let mut offsets = [selection.start, selection.end].map(|at| at.min(range.end) - range.start);
    let mut text = String::new();
    let mut start = range.start;
    let mut levels = levels[from..].iter().peekable();
    for (index, line) in source[range.clone()].split('\n').enumerate() {
        if index != 0 {
            text.push('\n');
        }
        if let Some(&&(at, width)) = levels.peek()
            && at == start
        {
            levels.next();
            let original = indentation(line).len();
            let end = text.len() + original;
            for offset in &mut offsets {
                if *offset >= end {
                    *offset = offset.saturating_add_signed(width as isize - original as isize);
                } else if *offset >= text.len() {
                    *offset = (*offset).min(text.len() + width);
                }
            }
            text.push_str(&" ".repeat(width));
            text.push_str(&line[original..]);
        } else {
            text.push_str(line);
        }
        start += line.len() + 1;
    }
    Some(Edit {
        range,
        text,
        selection: offsets[0]..offsets[1],
    })
}

fn line_edit(
    command: EditorCommand,
    source: &str,
    syntax: Syntax,
    EditTarget {
        mut range,
        selection,
    }: EditTarget,
) -> Option<Edit> {
    let input = &source[range.clone()];
    let indent = indentation(input);
    let mut caret = None;
    let mut new_selection = None;
    let mut preserve_selection = false;
    let relative = selection.start - range.start..selection.end.min(range.end) - range.start;
    let text = match command {
        EditorCommand::Delete => {
            if range.is_empty() {
                range.end += source[range.end..].chars().next()?.len_utf8();
            }
            String::new()
        }
        EditorCommand::FillParagraph => {
            preserve_selection = !selection.is_empty();
            fill_paragraph(input)
        }
        EditorCommand::SortLines | EditorCommand::ReverseLines => {
            preserve_selection = !selection.is_empty();
            let mut rows = input.split('\n').collect::<Vec<_>>();
            if command == EditorCommand::SortLines {
                rows.sort_unstable();
            } else {
                rows.reverse();
            }
            rows.join("\n")
        }
        EditorCommand::Transpose => {
            let mut boundary = range.start;
            if source[boundary..].starts_with('\n') || boundary == source.len() {
                boundary = source[..boundary].char_indices().next_back()?.0;
            }
            let (start, left) = source[..boundary].char_indices().next_back()?;
            let right = source[boundary..].chars().next()?;
            if left == '\n' || right == '\n' {
                return None;
            }
            range = start..boundary + right.len_utf8();
            format!("{right}{left}")
        }
        EditorCommand::ConvertIndentToSpaces | EditorCommand::ConvertIndentToTabs => {
            preserve_selection = !selection.is_empty();
            convert_indentation(
                input,
                syntax.indent_width(),
                command == EditorCommand::ConvertIndentToTabs,
            )
        }
        EditorCommand::EncodeXmlCharacters => {
            preserve_selection = !selection.is_empty();
            if range.is_empty() {
                return None;
            }
            escape_xml(input)
        }
        EditorCommand::Duplicate | EditorCommand::DuplicateLines => {
            let lines = command == EditorCommand::DuplicateLines || selection.is_empty();
            let separator = if lines { "\n" } else { "" };
            new_selection = Some(relative.start + separator.len()..relative.end + separator.len());
            range = range.end..range.end;
            format!("{separator}{input}")
        }
        EditorCommand::MoveUp => {
            let previous_end = range.start.checked_sub(1)?;
            let previous_start = source[..previous_end].rfind('\n').map_or(0, |at| at + 1);
            range.start = previous_start;
            new_selection = Some(relative);
            format!("{input}\n{}", &source[previous_start..previous_end])
        }
        EditorCommand::MoveDown => {
            let next_start = range.end.checked_add(1).filter(|at| *at <= source.len())?;
            range.end = source[next_start..]
                .find('\n')
                .map_or(source.len(), |at| next_start + at);
            let shift = range.end - next_start + 1;
            new_selection = Some(relative.start + shift..relative.end + shift);
            format!("{}\n{input}", &source[next_start..range.end])
        }
        EditorCommand::DeleteLine => {
            if range.end < source.len() {
                range.end += 1;
            } else {
                range.start = range.start.saturating_sub(1);
            }
            String::new()
        }
        EditorCommand::JoinLines => {
            if !input.contains('\n') && range.end < source.len() {
                range.end = line_bounds(source, &(range.end + 1..range.end + 1)).end;
            }
            let mut parts = source[range.clone()].split('\n');
            let mut joined = parts.next()?.trim_end().to_owned();
            caret = Some(joined.len());
            for part in parts {
                let part = part.trim();
                if !part.is_empty() {
                    if !joined.is_empty() {
                        joined.push(' ');
                    }
                    joined.push_str(part);
                }
            }
            joined
        }
        EditorCommand::SplitLine => {
            let indent = indentation(&source[line_bounds(source, &range)]);
            caret = Some(indent.len() + 1);
            range = range.end..range.end;
            format!("\n{indent}")
        }
        EditorCommand::NewLineAbove => {
            range = range.start..range.start;
            caret = Some(indent.len());
            format!("{indent}\n")
        }
        EditorCommand::NewLineBelow => {
            range = range.end..range.end;
            format!("\n{indent}")
        }
        EditorCommand::ToggleCase => {
            preserve_selection = !range.is_empty();
            if range.is_empty() {
                range.start = source[..range.start].trim_end_matches(word_char).len();
                range.end = source[range.end..]
                    .find(|ch| !word_char(ch))
                    .map_or(source.len(), |at| range.end + at);
            }
            let text = &source[range.clone()];
            if text.chars().any(char::is_lowercase) {
                text.to_uppercase()
            } else {
                text.to_lowercase()
            }
        }
        EditorCommand::Indent => {
            let indent = " ".repeat(syntax.indent_width());
            input
                .split('\n')
                .map(|line| format!("{indent}{line}"))
                .collect::<Vec<_>>()
                .join("\n")
        }
        EditorCommand::Outdent => input
            .split('\n')
            .map(|line| {
                if let Some(line) = line.strip_prefix('\t') {
                    line
                } else {
                    let spaces = indentation(line)
                        .bytes()
                        .take_while(|byte| *byte == b' ')
                        .count();
                    &line[spaces.min(syntax.indent_width())..]
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        EditorCommand::CommentLine => {
            if matches!(syntax, Syntax::Css | Syntax::Xml)
                || syntax == Syntax::Vue && !in_vue_script(source, range.start)
            {
                return line_edit(
                    EditorCommand::CommentBlock,
                    source,
                    syntax,
                    EditTarget { range, selection },
                );
            }
            let prefix = match syntax {
                Syntax::Python | Syntax::Toml | Syntax::Yaml => "#",
                Syntax::Rust | Syntax::JavaScript | Syntax::TypeScript => "//",
                Syntax::Vue => "//",
                Syntax::Css
                | Syntax::Xml
                | Syntax::Json
                | Syntax::Plain
                | Syntax::Markdown
                | Syntax::Dotenv
                | Syntax::Dockerfile => return None,
            };
            let uncomment = input
                .lines()
                .all(|line| line.trim().is_empty() || line.trim_start().starts_with(prefix));
            input
                .split('\n')
                .map(|line| {
                    if line.trim().is_empty() {
                        return line.to_owned();
                    }
                    let indent = indentation(line);
                    let text = &line[indent.len()..];
                    if uncomment {
                        let text = text.strip_prefix(prefix).unwrap_or(text);
                        format!("{indent}{}", text.strip_prefix(' ').unwrap_or(text))
                    } else {
                        format!("{indent}{prefix} {text}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        EditorCommand::CommentBlock => {
            preserve_selection = !range.is_empty();
            if range.is_empty() {
                range = line_bounds(source, &range);
            }
            let input = &source[range.clone()];
            let (open, close) = match syntax {
                Syntax::Rust | Syntax::JavaScript | Syntax::TypeScript | Syntax::Css => {
                    ("/*", "*/")
                }
                Syntax::Vue if in_vue_script(source, range.start) => ("/*", "*/"),
                Syntax::Vue | Syntax::Xml => ("<!--", "-->"),
                _ => return None,
            };
            if let Some(text) = input
                .strip_prefix(open)
                .and_then(|text| text.strip_suffix(close))
            {
                text.to_owned()
            } else if !input.contains(close) {
                format!("{open}{input}{close}")
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let caret = caret.unwrap_or(text.len());
    let selection = new_selection.unwrap_or({
        if preserve_selection {
            0..text.len()
        } else {
            caret..caret
        }
    });
    Some(Edit {
        range,
        text,
        selection,
    })
}

fn in_vue_script(source: &str, at: usize) -> bool {
    source[..at].rfind("<script").is_some_and(|open| {
        source[..at]
            .rfind("</script")
            .is_none_or(|close| close < open)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structural_shrink_retraces_word_growth_without_edits() {
        let mut text = "fn sample() { name }".to_owned();
        let caret = text.find("name").unwrap() + 2;
        let structure = super::super::code_structure(Syntax::Rust, &text);
        let mut view = View::default();
        view.set_selection(Some(caret..caret));
        view.apply_editor_command(
            EditorCommand::ExpandSelection,
            &mut text,
            Syntax::Rust,
            &structure,
        );
        assert_eq!(&text[view.selection.clone().unwrap()], "name");
        view.widget_edits(&[]);
        view.apply_editor_command(
            EditorCommand::ShrinkSelection,
            &mut text,
            Syntax::Rust,
            &structure,
        );
        assert_eq!(view.selection, Some(caret..caret));
    }

    #[test]
    fn block_comment_toggles_the_same_unicode_selection() {
        let original = "fn main() { π }";
        let mut text = original.to_owned();
        let at = text.find('π').unwrap();
        let mut view = View::default();
        view.set_selection(Some(at..at + 'π'.len_utf8()));
        for expected in ["fn main() { /*π*/ }", original] {
            let structure = super::super::code_structure(Syntax::Rust, &text);
            assert!(view.apply_editor_command(
                EditorCommand::CommentBlock,
                &mut text,
                Syntax::Rust,
                &structure
            ));
            assert_eq!(text, expected);
        }
    }

    #[test]
    fn duplicate_copies_the_exact_selection_across_lines() {
        let mut text = "one two\nthree four".to_owned();
        let mut view = View::default();
        view.set_selection(Some(4..11));
        let structure = super::super::code_structure(Syntax::Plain, &text);
        assert!(view.apply_editor_command(
            EditorCommand::Duplicate,
            &mut text,
            Syntax::Plain,
            &structure,
        ));
        assert_eq!(text, "one two\nthrtwo\nthree four");
        assert_eq!(&text[view.selection.unwrap()], "two\nthr");
    }

    #[test]
    fn moving_lines_preserves_the_selected_utf8_text() {
        let mut text = "one\n  π = 3;\nthree".to_owned();
        let mut view = View::default();
        let start = text.find('π').unwrap();
        view.set_selection(Some(start..start + 'π'.len_utf8()));
        for (command, expected) in [
            (EditorCommand::MoveDown, "one\nthree\n  π = 3;"),
            (EditorCommand::MoveUp, "one\n  π = 3;\nthree"),
        ] {
            let structure = super::super::code_structure(Syntax::Rust, &text);
            assert!(view.apply_editor_command(command, &mut text, Syntax::Rust, &structure));
            assert_eq!(text, expected);
            assert_eq!(&text[view.selection.clone().unwrap()], "π");
        }
    }

    #[test]
    fn moving_a_statement_swaps_whole_siblings_and_preserves_the_caret() {
        let mut text =
            "function run() {\n  const a = call(\n    1,\n  );\n  const b = 2;\n}\n".to_owned();
        let caret = text.find("1,").unwrap();
        let mut view = View::default();
        view.set_selection(Some(caret..caret + 1));
        let structure = super::super::code_structure(Syntax::TypeScript, &text);
        assert!(view.apply_editor_command(
            EditorCommand::MoveStatementDown,
            &mut text,
            Syntax::TypeScript,
            &structure,
        ));
        assert_eq!(
            text,
            "function run() {\n  const b = 2;\n  const a = call(\n    1,\n  );\n}\n"
        );
        assert_eq!(&text[view.selection.clone().unwrap()], "1");
        let structure = super::super::code_structure(Syntax::TypeScript, &text);
        assert!(!view.apply_editor_command(
            EditorCommand::MoveStatementDown,
            &mut text,
            Syntax::TypeScript,
            &structure,
        ));
    }

    #[test]
    fn moving_a_statement_leaves_prior_semicolon_free_code_in_place() {
        let mut text = "const prefix = 0\nfirst();\nsecond();\n".to_owned();
        let mut view = View::default();
        let caret = text.find("first").unwrap();
        view.set_selection(Some(caret..caret));
        let structure = super::super::code_structure(Syntax::TypeScript, &text);
        assert!(view.apply_editor_command(
            EditorCommand::MoveStatementDown,
            &mut text,
            Syntax::TypeScript,
            &structure,
        ));
        assert_eq!(text, "const prefix = 0\nsecond();\nfirst();\n");
    }

    #[test]
    fn recursive_folds_apply_to_the_region_at_the_caret() {
        let mut text =
            "fn one() {\n    if true {\n        first();\n    }\n}\nfn two() {\n    second();\n}\n"
                .to_owned();
        let mut view = View::default();
        view.set_selection(Some(0..0));
        let structure = super::super::code_structure(Syntax::Rust, &text);
        view.apply_editor_command(
            EditorCommand::CollapseFoldRecursively,
            &mut text,
            Syntax::Rust,
            &structure,
        );
        assert_eq!(view.folded, structure.folds[..2]);
        view.apply_editor_command(
            EditorCommand::ExpandFold,
            &mut text,
            Syntax::Rust,
            &structure,
        );
        assert_eq!(view.folded, structure.folds[1..2]);
    }

    #[test]
    fn auto_indent_reindents_code_and_preserves_template_literal_contents() {
        let mut text =
            "function run() {\nconst value = `begin\n   literal\nend`;\nuse(value);\n}\n"
                .to_owned();
        let mut view = View::default();
        view.set_selection(Some(0..text.len()));
        let structure = super::super::code_structure(Syntax::TypeScript, &text);
        assert!(view.apply_editor_command(
            EditorCommand::AutoIndent,
            &mut text,
            Syntax::TypeScript,
            &structure,
        ));
        assert_eq!(
            text,
            "function run() {\n  const value = `begin\n   literal\nend`;\n  use(value);\n}\n"
        );
    }
}
