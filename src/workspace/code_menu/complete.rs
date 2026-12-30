use crate::{
    editor::{Document, Editor},
    lsp::{Position, Span, TextEdit},
};
use std::{collections::HashSet, io, ops::Range, path::PathBuf};

const CONTEXT_BYTES: usize = 64 * 1024;
const MAX_CANDIDATES: usize = 256;
const MAX_PROPOSAL_BYTES: usize = 1024;

#[derive(Clone, Copy)]
pub(in crate::workspace) enum Part {
    All,
    Word,
    Line,
}

struct Anchor {
    path: PathBuf,
    revision: u64,
    caret: Position,
}

impl Anchor {
    fn new(document: &Document, offset: usize) -> Self {
        Self {
            path: document.path.clone(),
            revision: document.revision,
            caret: Position::at(&document.text, offset),
        }
    }

    fn current(&self, document: &Document) -> bool {
        self.path == document.path
            && self.revision == document.revision
            && document.selection.start == self.caret
            && document.selection.end == self.caret
    }
}

pub(super) struct Cycle {
    anchor: Anchor,
    start: usize,
    candidates: Vec<String>,
    selected: usize,
}

impl Cycle {
    pub(super) fn expand(
        previous: Option<Self>,
        editor: &mut Editor,
        backward: bool,
    ) -> io::Result<Option<Self>> {
        let Some(document) = editor.active_document() else {
            return Ok(None);
        };
        let Some(caret) = caret(document) else {
            return Ok(None);
        };
        let (start, end, candidates, selected) = match previous {
            Some(cycle) if cycle.anchor.current(document) => {
                let count = cycle.candidates.len();
                let next = if backward {
                    (cycle.selected + count - 1) % count
                } else {
                    (cycle.selected + 1) % count
                };
                (cycle.start, caret, cycle.candidates, next)
            }
            _ => {
                let word = word_range(&document.text, caret);
                let mut candidates = candidates(&document.text, word.clone(), caret);
                if candidates.is_empty() {
                    return Ok(None);
                }
                let selected = if backward { candidates.len() - 1 } else { 0 };
                candidates.push(document.text[word.clone()].to_owned());
                (word.start, word.end, candidates, selected)
            }
        };
        let replacement = candidates[selected].clone();
        let offset = start + replacement.len();
        replace(editor, start..end, replacement)?;
        let document = editor
            .active_document()
            .expect("completion retains its document");
        Ok(Some(Self {
            anchor: Anchor::new(document, offset),
            start,
            candidates,
            selected,
        }))
    }
}

pub(super) struct Proposal {
    anchor: Anchor,
    text: String,
}

impl Proposal {
    pub(super) fn at(document: &Document) -> Option<Self> {
        let offset = caret(document)?;
        let content = &document.text;
        let here = content[..offset].rfind('\n').map_or(0, |index| index + 1);
        let prefix = content[here..offset].trim_start();
        let suffix = content[offset..].split('\n').next().unwrap_or_default();
        let window = context(content, offset);
        let past = &content[window.start..here.max(window.start)];
        let future_start = offset + suffix.len();
        let future_end = window.end.max(future_start);
        let next_line = content[future_start..future_end]
            .strip_prefix('\n')
            .unwrap_or_default();
        let from_line = if prefix.chars().count() >= 3 && suffix.is_empty() {
            past.lines()
                .rev()
                .chain(next_line.lines())
                .find_map(|line| {
                    let replacement = line.trim_start().strip_prefix(prefix)?;
                    (!replacement.trim().is_empty() && replacement.len() <= MAX_PROPOSAL_BYTES)
                        .then(|| replacement.to_owned())
                })
        } else {
            None
        };
        let text = from_line.or_else(|| {
            let word = word_range(content, offset);
            if word.end != offset {
                return None;
            }
            let candidate = candidates(content, word.clone(), offset)
                .into_iter()
                .next()?;
            Some(candidate[content[word.start..offset].len()..].to_owned())
        })?;
        (!text.is_empty()).then(|| Self {
            anchor: Anchor::new(document, offset),
            text,
        })
    }

    pub(super) fn visible<'a>(&'a self, editor: &Editor) -> Option<&'a str> {
        self.anchor
            .current(editor.active_document()?)
            .then(|| self.text.lines().next())
            .flatten()
    }

    pub(super) fn insert(self, editor: &mut Editor, part: Part) -> io::Result<Option<Self>> {
        let Some(document) = editor
            .active_document()
            .filter(|doc| self.anchor.current(doc))
        else {
            return Ok(None);
        };
        let Some(offset) = caret(document) else {
            return Ok(None);
        };
        let end = match part {
            Part::All => self.text.len(),
            Part::Line => self.text.find('\n').unwrap_or(self.text.len()),
            Part::Word => first_word_end(&self.text),
        };
        if end == 0 {
            return Ok(None);
        }
        let (prefix, remainder) = self.text.split_at(end);
        replace(editor, offset..offset, prefix.into())?;
        let document = editor
            .active_document()
            .expect("completion retains its document");
        Ok((!remainder.is_empty()).then(|| Self {
            anchor: Anchor::new(document, offset + end),
            text: remainder.into(),
        }))
    }
}

fn first_word_end(text: &str) -> usize {
    let leading = text.len() - text.trim_start_matches([' ', '\t']).len();
    let rest = &text[leading..];
    let word = rest.find(|ch: char| !is_word(ch)).unwrap_or(rest.len());
    leading
        + if word > 0 {
            word
        } else {
            rest.chars().next().map_or(0, char::len_utf8)
        }
}

fn replace(editor: &mut Editor, range: Range<usize>, text: String) -> io::Result<()> {
    let Some(document) = editor.active_document() else {
        return Ok(());
    };
    let range = Span {
        start: Position::at(&document.text, range.start),
        end: Position::at(&document.text, range.end),
    };
    editor.apply_completion(
        TextEdit {
            range,
            new_text: text,
        },
        Vec::new(),
    )
}

fn caret(document: &Document) -> Option<usize> {
    (document.selection.start == document.selection.end)
        .then(|| document.selection.end.offset(&document.text))
        .flatten()
}

fn candidates(text: &str, word: Range<usize>, caret: usize) -> Vec<String> {
    let prefix = &text[word.start..caret];
    if prefix.is_empty() {
        return Vec::new();
    }
    let full = &text[word.clone()];
    let window = context(text, caret);
    let prior = &text[window.start.min(word.start)..word.start];
    let next = &text[word.end..window.end.max(word.end)];
    let prior = prior.rsplit(|ch| !is_word(ch));
    let next = next.split(|ch| !is_word(ch));
    let mut seen = HashSet::new();
    prior
        .chain(next)
        .filter(|candidate| {
            candidate.len() > prefix.len()
                && candidate.len() <= MAX_PROPOSAL_BYTES
                && *candidate != full
                && candidate.starts_with(prefix)
                && seen.insert(*candidate)
        })
        .take(MAX_CANDIDATES)
        .map(str::to_owned)
        .collect()
}

fn context(text: &str, caret: usize) -> Range<usize> {
    let mut start = caret.saturating_sub(CONTEXT_BYTES / 2);
    let mut end = (caret + CONTEXT_BYTES / 2).min(text.len());
    while !text.is_char_boundary(start) {
        start += 1;
    }
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    start..end
}

fn word_range(text: &str, caret: usize) -> Range<usize> {
    let start = text[..caret].trim_end_matches(is_word).len();
    let end = text[caret..]
        .find(|ch| !is_word(ch))
        .map_or(text.len(), |offset| caret + offset);
    start..end
}

fn is_word(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_candidates_are_unique_and_ordered_around_the_caret() {
        let content = "track_item track_inner\ntrack_i\ntrack_index track_inner";
        let caret = content.find("\ntrack_i\n").unwrap() + "\ntrack_i".len();
        assert_eq!(
            candidates(content, word_range(content, caret), caret),
            ["track_inner", "track_item", "track_index"]
        );
        assert_eq!(first_word_end("  λtwo next"), "  λtwo".len());
    }
}
