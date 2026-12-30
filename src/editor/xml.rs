use super::{EditorPalette, FontId, LayoutJob, TokenKind, append_color};

pub(super) fn matches_extension(extension: &str) -> bool {
    [
        "xml", "xhtml", "xsd", "xsl", "xslt", "dtd", "svg", "plist", "fxml", "rss", "atom",
    ]
    .iter()
    .any(|candidate| extension.eq_ignore_ascii_case(candidate))
}

pub(super) fn append_highlight(
    job: &mut LayoutJob,
    mut text: &str,
    font: &FontId,
    palette: &EditorPalette,
) {
    let mut offset = 0;
    let mut emit = |length, kind: TokenKind| {
        if length > 0 {
            append_color(job, offset..offset + length, kind.color(palette), font);
            offset += length;
        }
    };

    while !text.is_empty() {
        let (length, kind) = if text.starts_with("<!--") {
            (delimited_len(text, 4, "-->"), TokenKind::Comment)
        } else if text.starts_with("<![CDATA[") {
            (delimited_len(text, 9, "]]>"), TokenKind::String)
        } else if let Some(instruction) = text.strip_prefix("<?") {
            let target = &instruction[..name_len(instruction)];
            if target == "xml" {
                text = append_tag(text, 2, &mut emit);
                continue;
            }
            (delimited_len(text, 2, "?>"), TokenKind::Keyword)
        } else if text.starts_with("<!") {
            text = append_declaration(text, &mut emit);
            continue;
        } else if let Some(tag) = text.strip_prefix('<') {
            let prefix = if tag.starts_with('/') { 2 } else { 1 };
            text = append_tag(text, prefix, &mut emit);
            continue;
        } else {
            let end = text.find('<').unwrap_or(text.len());
            append_references(&text[..end], TokenKind::Text, &mut emit);
            text = &text[end..];
            continue;
        };
        emit(length, kind);
        text = &text[length..];
    }
}

fn append_tag<'a>(
    text: &'a str,
    prefix_len: usize,
    emit: &mut impl FnMut(usize, TokenKind),
) -> &'a str {
    let name_end = prefix_len + name_len(&text[prefix_len..]);
    emit(name_end, TokenKind::Keyword);
    let mut rest = &text[name_end..];
    while let Some(first) = rest.chars().next() {
        if first == '<' {
            break;
        }
        for delimiter in ["/>", "?>", ">"] {
            if let Some(tail) = rest.strip_prefix(delimiter) {
                emit(delimiter.len(), TokenKind::Operator);
                return tail;
            }
        }
        let (length, kind) = match first {
            '=' => (1, TokenKind::Operator),
            quote @ ('"' | '\'') => {
                // A raw '<' is invalid in an attribute value and lets us recover at the next tag.
                let end = rest[1..].find([quote, '<']).map_or(rest.len(), |index| {
                    let end = index + 1;
                    end + usize::from(rest.as_bytes()[end] == quote as u8)
                });
                append_references(&rest[..end], TokenKind::String, emit);
                rest = &rest[end..];
                continue;
            }
            _ => {
                let length = name_len(rest);
                if length > 0 {
                    (length, TokenKind::Key)
                } else {
                    (first.len_utf8(), TokenKind::Text)
                }
            }
        };
        emit(length, kind);
        rest = &rest[length..];
    }
    rest
}

fn append_references(mut text: &str, literal: TokenKind, emit: &mut impl FnMut(usize, TokenKind)) {
    while let Some(index) = text.find('&') {
        emit(index, literal);
        text = &text[index..];
        let length = reference_len(&text[1..]);
        if length > 0 && text.as_bytes().get(length + 1) == Some(&b';') {
            emit(length + 2, TokenKind::Number);
            text = &text[length + 2..];
        } else {
            emit(1, literal);
            text = &text[1..];
        }
    }
    emit(text.len(), literal);
}

fn reference_len(text: &str) -> usize {
    if let Some(hex) = text.strip_prefix("#x") {
        let digits = hex.bytes().take_while(u8::is_ascii_hexdigit).count();
        return if digits > 0 { 2 + digits } else { 0 };
    }
    if let Some(decimal) = text.strip_prefix('#') {
        let digits = decimal.bytes().take_while(u8::is_ascii_digit).count();
        return if digits > 0 { 1 + digits } else { 0 };
    }
    name_len(text)
}

fn name_len(text: &str) -> usize {
    let start = |ch: char| {
        matches!(ch, '_' | ':') || ch.is_ascii_alphabetic() || !ch.is_ascii() && !ch.is_whitespace()
    };
    let mut chars = text.char_indices();
    if chars.next().is_none_or(|(_, ch)| !start(ch)) {
        return 0;
    }
    chars
        .find(|&(_, ch)| !start(ch) && !ch.is_ascii_digit() && !matches!(ch, '-' | '.'))
        .map_or(text.len(), |(index, _)| index)
}

fn delimited_len(text: &str, prefix_len: usize, close: &str) -> usize {
    text[prefix_len..]
        .find(close)
        .map_or(text.len(), |end| prefix_len + end + close.len())
}

fn append_declaration<'a>(text: &'a str, emit: &mut impl FnMut(usize, TokenKind)) -> &'a str {
    emit(2, TokenKind::Keyword);
    let mut rest = &text[2..];
    let mut brackets = 0usize;
    while let Some(index) = rest.find(['\'', '"', '[', ']', '<', '>']) {
        emit(index, TokenKind::Keyword);
        rest = &rest[index..];
        let first = rest.as_bytes()[0];
        let (length, kind) = match first {
            b'\'' => (delimited_len(rest, 1, "'"), TokenKind::String),
            b'"' => (delimited_len(rest, 1, "\""), TokenKind::String),
            b'<' if rest.starts_with("<!--") => (delimited_len(rest, 4, "-->"), TokenKind::Comment),
            b'<' if rest.starts_with("<?") => (delimited_len(rest, 2, "?>"), TokenKind::Keyword),
            _ => (1, TokenKind::Keyword),
        };
        emit(length, kind);
        rest = &rest[length..];
        match first {
            b'[' => brackets += 1,
            b']' => brackets = brackets.saturating_sub(1),
            b'>' if brackets == 0 => return rest,
            _ => {}
        }
    }
    emit(rest.len(), TokenKind::Keyword);
    ""
}
