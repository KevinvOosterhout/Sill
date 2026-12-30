use super::{EditorPalette, FontId, LayoutJob, TokenKind, append_color, block_comment_end};

pub(super) fn append_highlight(
    job: &mut LayoutJob,
    text: &str,
    offset: usize,
    font: &FontId,
    palette: &EditorPalette,
) {
    let (mut position, mut blocks, mut groups) = (0, 0usize, 0usize);
    let mut statement_start = true;
    let mut declaration = false;
    while position < text.len() {
        let rest = &text[position..];
        let (length, mut kind) = token(rest);
        let (part, next) = rest.split_at(length);
        if statement_start
            && blocks > 0
            && groups == 0
            && starts_identifier(part)
            && name_len(part) == part.len()
            && let Some(value) = without_trivia(next).strip_prefix(':')
            && (part.starts_with("--") || ends_in_declaration(value))
        {
            declaration = true;
            kind = TokenKind::Key;
        } else if declaration
            && let Some(hex) = part.strip_prefix('#')
            && matches!(hex.len(), 3 | 4 | 6 | 8)
            && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            kind = TokenKind::Number;
        }
        match part {
            "(" | "[" => groups += 1,
            ")" | "]" => groups = groups.saturating_sub(1),
            "{" | "}" | ";" if groups == 0 => {
                match part {
                    "{" => blocks += 1,
                    "}" => blocks = blocks.saturating_sub(1),
                    _ => {}
                }
                statement_start = true;
                declaration = false;
            }
            _ if kind != TokenKind::Comment && !space(part.as_bytes()[0]) => {
                statement_start = false;
            }
            _ => {}
        }
        append_color(
            job,
            offset + position..offset + position + length,
            kind.color(palette),
            font,
        );
        position += length;
    }
}

// A nested selector can start with an identifier and a colon, as in a:hover.
fn ends_in_declaration(mut text: &str) -> bool {
    let mut groups = 0usize;
    while !text.is_empty() {
        let (length, _) = token(text);
        let (part, next) = text.split_at(length);
        match part {
            "(" | "[" => groups += 1,
            ")" | "]" => groups = groups.saturating_sub(1),
            "{" if groups == 0 => return false,
            ";" | "}" if groups == 0 => return true,
            _ => {}
        }
        text = next;
    }
    true
}

pub(super) fn token(text: &str) -> (usize, TokenKind) {
    let bytes = text.as_bytes();
    let first = bytes[0];
    if space(first) {
        return (
            bytes.iter().take_while(|&&byte| space(byte)).count(),
            TokenKind::Text,
        );
    }
    if text.starts_with("/*") {
        return (block_comment_end(text, false), TokenKind::Comment);
    }
    if matches!(first, b'\'' | b'"') {
        return (string_len(text), TokenKind::String);
    }
    if let Some(length) = number_len(text) {
        return (length, TokenKind::Number);
    }
    if matches!(first, b'.' | b'#' | b'@') {
        let tail = &text[1..];
        let length = name_len(tail);
        if length > 0 && (first == b'#' || starts_identifier(tail)) {
            let kind = if first == b'@' {
                TokenKind::Keyword
            } else {
                TokenKind::Type
            };
            return (1 + length, kind);
        }
    }
    if first == b'!' {
        let tail = trim_space(&text[1..]);
        if tail[..name_len(tail)].eq_ignore_ascii_case("important") {
            return (
                text.len() - tail.len() + "important".len(),
                TokenKind::Keyword,
            );
        }
    }
    if starts_identifier(text) {
        let length = name_len(text);
        let (name, rest) = text.split_at(length);
        if let Some(arguments) = rest.strip_prefix('(') {
            if name.eq_ignore_ascii_case("url") && !trim_space(arguments).starts_with(['\'', '"']) {
                return (length + 1 + url_len(arguments), TokenKind::String);
            }
            return (length, TokenKind::Function);
        }
        let kind = if name.starts_with("--") {
            TokenKind::Type
        } else {
            TokenKind::Text
        };
        return (length, kind);
    }
    let kind = match first {
        b':' | b'=' | b'!' | b'+' | b'>' | b'~' | b'&' => TokenKind::Operator,
        _ => TokenKind::Text,
    };
    (1, kind)
}

fn without_trivia(mut text: &str) -> &str {
    loop {
        text = trim_space(text);
        if !text.starts_with("/*") {
            return text;
        }
        text = &text[block_comment_end(text, false)..];
    }
}

fn trim_space(text: &str) -> &str {
    text.trim_start_matches(|ch: char| ch.is_ascii() && space(ch as u8))
}

fn space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn newline(byte: u8) -> bool {
    matches!(byte, b'\n' | b'\r' | 0x0c)
}

fn starts_identifier(text: &str) -> bool {
    let name = text.strip_prefix('-').unwrap_or(text).as_bytes();
    matches!(name, [byte, ..] if name_start(*byte) || text.starts_with("--"))
        || matches!(name, [b'\\', next, ..] if !newline(*next))
}

fn name_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || !byte.is_ascii()
}

fn name_len(text: &str) -> usize {
    let mut end = 0;
    let bytes = text.as_bytes();
    while let Some(&byte) = bytes.get(end) {
        if name_start(byte) || byte.is_ascii_digit() || byte == b'-' {
            end += 1;
        } else if byte == b'\\' && bytes.get(end + 1).is_some_and(|&next| !newline(next)) {
            end += escape_len(&text[end..]);
        } else {
            break;
        }
    }
    end
}

fn escape_len(text: &str) -> usize {
    let tail = &text[1..];
    let hex = tail
        .bytes()
        .take(6)
        .take_while(u8::is_ascii_hexdigit)
        .count();
    if hex == 0 {
        return 1
            + tail.chars().next().map_or(0, char::len_utf8)
            + usize::from(tail.starts_with("\r\n"));
    }
    let following = &tail[hex..];
    let whitespace = if following.starts_with("\r\n") {
        2
    } else {
        usize::from(
            following
                .as_bytes()
                .first()
                .is_some_and(|&byte| space(byte)),
        )
    };
    1 + hex + whitespace
}

fn string_len(text: &str) -> usize {
    let quote = text.as_bytes()[0];
    let mut end = 1;
    while let Some(&byte) = text.as_bytes().get(end) {
        match byte {
            _ if byte == quote => return end + 1,
            _ if newline(byte) => return end,
            b'\\' => end += escape_len(&text[end..]),
            _ => end += 1,
        }
    }
    end
}

fn url_len(text: &str) -> usize {
    let mut end = text.len() - trim_space(text).len();
    while let Some(&byte) = text.as_bytes().get(end) {
        match byte {
            b')' => return end + 1,
            _ if newline(byte) => return end,
            b'\\' => end += escape_len(&text[end..]),
            _ => end += 1,
        }
    }
    end
}

fn number_len(text: &str) -> Option<usize> {
    let digits = |bytes: &[u8]| {
        bytes
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    let bytes = text.as_bytes();
    let sign = usize::from(matches!(bytes[0], b'+' | b'-'));
    let whole = digits(&bytes[sign..]);
    let mut end = sign + whole;
    if bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
        end += 1 + digits(&bytes[end + 1..]);
    }
    if end == sign {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let start = end + 1 + usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits(&bytes[start..]);
        if exponent > 0 {
            end = start + exponent;
        }
    }
    let unit = &text[end..];
    if unit.starts_with('%') {
        end += 1;
    } else if starts_identifier(unit) {
        end += name_len(unit);
    }
    Some(end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{editing::code_structure, editor::Syntax, theme::SILL_EDITOR_PALETTE};

    #[test]
    fn highlights_declarations_and_keeps_css_literals_out_of_brace_matching() {
        let text = concat!(
            "@media (width > 30em) {\n",
            "  #abc, .café {\n",
            "    a:hover { color: #abc; }\n",
            "    --accent-color: rgb(0 10 20 / +.5e1%);\n",
            "    background: url(https://example.test/{image}.svg);\n",
            "    content: \"}\"; /* {\n",
            "      [ ] */\n",
            "    .escaped\\{id { color: var(--accent-color); }\n",
            "  }\n",
            "}\n",
        );
        let palette = &SILL_EDITOR_PALETTE;
        let job = Syntax::Css.highlight(text, &FontId::monospace(14.0), palette);
        for (needle, kind) in [
            ("@media", TokenKind::Keyword),
            ("#abc,", TokenKind::Type),
            (".café", TokenKind::Type),
            ("a:hover", TokenKind::Text),
            ("color:", TokenKind::Key),
            ("#abc;", TokenKind::Number),
            ("+.5e1%", TokenKind::Number),
            ("url(", TokenKind::String),
            ("/* {", TokenKind::Comment),
        ] {
            let byte = text.find(needle).unwrap();
            let style = job
                .sections
                .iter()
                .find(|section| section.byte_range.contains(&byte));
            assert_eq!(style.unwrap().format.color, kind.color(palette), "{needle}");
        }
        let structure = code_structure(Syntax::Css, text);
        let open = text.find("{\n").unwrap();
        let close = text.rfind('}').unwrap();
        assert_eq!(structure.matching_brackets(open), Some((open, close)));
        assert_eq!(
            structure.matching_brackets(text.find("{image}").unwrap()),
            None
        );
        assert_eq!(
            structure.matching_brackets(text.find("\\{").unwrap() + 1),
            None
        );
    }
}
