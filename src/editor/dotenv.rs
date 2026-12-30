use super::{EditorPalette, FontId, LayoutJob, TokenKind, append_color, quoted_end};
use std::path::Path;

pub(super) fn matches_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == ".env" || name.starts_with(".env."))
        || path.extension().is_some_and(|extension| extension == "env")
}

pub(super) fn append_highlight(
    job: &mut LayoutJob,
    text: &str,
    font: &FontId,
    palette: &EditorPalette,
) {
    let mut offset = 0;
    let mut paint = |length, kind: TokenKind| {
        if length > 0 {
            let end = offset + length;
            append_color(job, offset..end, kind.color(palette), font);
            offset = end;
        }
    };
    let mut rest = text;
    while let Some(mut line) = rest.split_inclusive('\n').next() {
        let entry = line.trim_start();
        let (export, assignment) = entry
            .strip_prefix("export")
            .filter(|tail| tail.starts_with(char::is_whitespace))
            .map_or(("", entry), |tail| ("export", tail.trim_start()));

        if !entry.starts_with('#')
            && let Some((before, after)) = assignment
                .split_once('=')
                .filter(|(key, _)| valid_key(key.trim_end()))
        {
            let key = before.trim_end();
            paint(line.len() - entry.len(), TokenKind::Text);
            paint(export.len(), TokenKind::Keyword);
            paint(
                entry.len() - export.len() - assignment.len(),
                TokenKind::Text,
            );
            paint(key.len(), TokenKind::Key);
            paint(before.len() - key.len(), TokenKind::Text);
            paint(1, TokenKind::Operator);

            let value = after.trim_start_matches(|ch: char| ch != '\n' && ch.is_whitespace());
            paint(after.len() - value.len(), TokenKind::Text);
            let full_value = &rest[line.len() - value.len()..];
            let length = value_len(value, full_value);
            paint(length, TokenKind::String);
            rest = &full_value[length..];
            line = rest.split_inclusive('\n').next().unwrap_or_default();
        }

        let comment = line.trim_start();
        if comment.starts_with('#') {
            let body = comment.trim_end_matches(['\r', '\n']);
            paint(line.len() - comment.len(), TokenKind::Text);
            paint(body.len(), TokenKind::Comment);
            paint(comment.len() - body.len(), TokenKind::Text);
        } else {
            paint(line.len(), TokenKind::Text);
        }
        rest = &rest[line.len()..];
    }
}

fn valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

fn value_len(line: &str, full_value: &str) -> usize {
    match line.chars().next() {
        Some('"') => quoted_end(full_value, 1, true),
        Some(quote @ ('\'' | '`')) => full_value[1..]
            .find(quote)
            .map_or(full_value.len(), |end| end + 2),
        _ => line.split('#').next().unwrap_or_default().trim_end().len(),
    }
}
