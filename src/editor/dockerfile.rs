use super::{EditorPalette, FontId, LayoutJob, TokenKind, append_color};
use std::{collections::VecDeque, path::Path};

const INSTRUCTIONS: &[&str] = &[
    "ADD",
    "ARG",
    "CMD",
    "COPY",
    "ENTRYPOINT",
    "ENV",
    "EXPOSE",
    "FROM",
    "HEALTHCHECK",
    "LABEL",
    "MAINTAINER",
    "ONBUILD",
    "RUN",
    "SHELL",
    "STOPSIGNAL",
    "USER",
    "VOLUME",
    "WORKDIR",
];

pub(super) fn matches_path(path: &Path) -> bool {
    let stem = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.split_once('.').map_or(name, |(stem, _)| stem));
    [stem, path.extension().and_then(|ext| ext.to_str())]
        .into_iter()
        .flatten()
        .any(|part| {
            part.eq_ignore_ascii_case("dockerfile") || part.eq_ignore_ascii_case("containerfile")
        })
}

#[derive(Default)]
struct Arguments<'a> {
    instruction: &'static str,
    quote: Option<u8>,
    heredocs: VecDeque<(&'a str, bool)>,
}

pub(super) fn append_highlight(
    job: &mut LayoutJob,
    text: &str,
    font: &FontId,
    palette: &EditorPalette,
) {
    let mut offset = 0;
    let mut args = Arguments::default();
    let mut directives = true;
    let mut continuation = false;
    let mut escape = '\\';
    for line in text.split_inclusive('\n') {
        let line_start = offset;
        offset += line.len();
        let content = line.trim_end_matches(['\r', '\n']);
        let trimmed = content.trim_start_matches([' ', '\t']);
        if !continuation && let Some(&(delimiter, strip_tabs)) = args.heredocs.front() {
            let body = if strip_tabs {
                content.trim_start_matches('\t')
            } else {
                content
            };
            let kind = if body == delimiter {
                args.heredocs.pop_front();
                TokenKind::Operator
            } else {
                TokenKind::String
            };
            append_color(job, line_start..offset, kind.color(palette), font);
            continue;
        }

        let mut start = line_start + content.len() - trimmed.len();
        if line_start < start {
            append_color(job, line_start..start, palette.text, font);
        }
        if trimmed.starts_with('#') {
            if directives {
                directives = parser_directive(trimmed, &mut escape);
            }
            append_color(job, start..offset, palette.comment, font);
            continue;
        }
        directives = false;
        if trimmed.is_empty() {
            if start < offset {
                append_color(job, start..offset, palette.text, font);
            }
            continue;
        }

        let end = content.trim_end_matches([' ', '\t']);
        let marker = end
            .strip_suffix(escape)
            .filter(|prefix| !prefix.ends_with(escape));
        let end = line_start + marker.map_or(content.len(), str::len);
        if !continuation {
            args.instruction = "";
            args.quote = None;
            let word = text[start..end]
                .split_ascii_whitespace()
                .next()
                .unwrap_or("");
            if let Some(instruction) = instruction(word) {
                args.instruction = instruction;
                append_color(job, start..start + word.len(), palette.keyword, font);
                start += word.len();
            }
        }
        while start < end {
            let at_word_start =
                start == line_start || text.as_bytes()[start - 1].is_ascii_whitespace();
            let (len, kind) = args.token(&text[start..end], escape, at_word_start);
            append_color(job, start..start + len, kind.color(palette), font);
            start += len;
        }
        continuation = marker.is_some();
        if continuation {
            append_color(job, end..end + 1, palette.accent, font);
        }
        let tail = end + usize::from(continuation);
        if tail < offset {
            append_color(job, tail..offset, palette.text, font);
        }
    }
}

fn instruction(word: &str) -> Option<&'static str> {
    INSTRUCTIONS
        .iter()
        .copied()
        .find(|name| word.eq_ignore_ascii_case(name))
}

fn parser_directive(line: &str, escape: &mut char) -> bool {
    let Some((key, value)) = line[1..].split_once('=') else {
        return false;
    };
    let key = key.trim();
    if key.eq_ignore_ascii_case("escape") {
        match value.trim() {
            "\\" => *escape = '\\',
            "`" => *escape = '`',
            _ => return false,
        }
        true
    } else {
        key.eq_ignore_ascii_case("syntax") || key.eq_ignore_ascii_case("check")
    }
}

impl<'a> Arguments<'a> {
    fn token(&mut self, text: &'a str, escape: char, at_word_start: bool) -> (usize, TokenKind) {
        let first = text.as_bytes()[0];
        if self.quote.is_some() || matches!(first, b'\'' | b'"') {
            return (self.string(text, escape as u8), TokenKind::String);
        }
        if let Some(tail) = text.strip_prefix(escape) {
            return (
                1 + tail.chars().next().map_or(0, char::len_utf8),
                TokenKind::Text,
            );
        }
        if let Some(name) = text.strip_prefix('$')
            && let Some(len) = variable_len(name)
        {
            return (1 + len, TokenKind::Number);
        }
        if at_word_start && let Some(flag) = text.strip_prefix("--") {
            let len = flag
                .bytes()
                .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
                .count();
            if len > 0 {
                return (2 + len, TokenKind::Key);
            }
        }
        if at_word_start
            && matches!(self.instruction, "RUN" | "COPY" | "ADD")
            && let Some((len, delimiter, strip_tabs)) = heredoc(text)
        {
            self.heredocs.push_back((delimiter, strip_tabs));
            return (len, TokenKind::Operator);
        }
        let len = text
            .find([' ', '\t', '\'', '"', '$', escape])
            .unwrap_or(text.len());
        if len == 0 {
            let len = if first.is_ascii_whitespace() {
                text.len() - text.trim_start_matches([' ', '\t']).len()
            } else {
                1
            };
            return (len, TokenKind::Text);
        }
        let word = &text[..len];
        let keyword = at_word_start
            && match self.instruction {
                "FROM" => word.eq_ignore_ascii_case("AS"),
                "HEALTHCHECK" => {
                    word.eq_ignore_ascii_case("CMD") || word.eq_ignore_ascii_case("NONE")
                }
                "ONBUILD" => {
                    self.instruction = instruction(word).unwrap_or("");
                    !self.instruction.is_empty()
                }
                _ => false,
            };
        (
            len,
            if keyword {
                TokenKind::Keyword
            } else {
                TokenKind::Text
            },
        )
    }

    fn string(&mut self, text: &str, escape: u8) -> usize {
        let (quote, start) = self
            .quote
            .map_or_else(|| (text.as_bytes()[0], 1), |quote| (quote, 0));
        let mut bytes = text.bytes().enumerate().skip(start);
        while let Some((index, byte)) = bytes.next() {
            if byte == escape {
                bytes.next();
            } else if byte == quote {
                self.quote = None;
                return index + 1;
            }
        }
        self.quote = Some(quote);
        text.len()
    }
}

fn variable_len(text: &str) -> Option<usize> {
    let name = text.strip_prefix('{').unwrap_or(text);
    if !name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_') {
        return None;
    }
    let len = name
        .bytes()
        .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        .count();
    if text.starts_with('{') {
        let end = name[len..].find(['}', '$', '{', ' ', '\t', '\'', '"']);
        if let Some(end) = end
            && name.as_bytes()[len + end] == b'}'
        {
            return Some(1 + len + end + 1);
        }
        return Some(1 + len);
    }
    Some(len)
}

fn heredoc(text: &str) -> Option<(usize, &str, bool)> {
    let marker = text.strip_prefix("<<")?;
    let word = marker.split([' ', '\t', ';', '|', '&', '<', '>']).next()?;
    let strip_tabs = word.starts_with('-');
    let delimiter = word.strip_prefix('-').unwrap_or(word);
    let delimiter = if delimiter.starts_with(['\'', '"']) {
        delimiter[1..].strip_suffix(&delimiter[..1])?
    } else {
        delimiter
    };
    (!delimiter.is_empty()
        && delimiter
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')))
    .then_some((2 + word.len(), delimiter, strip_tabs))
}
