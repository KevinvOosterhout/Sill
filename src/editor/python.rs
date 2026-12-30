use super::{EditorPalette, FontId, LayoutJob, Syntax, TokenKind, append_color};

#[derive(Clone, Copy)]
struct Quote<'a> {
    delimiter: &'a [u8],
    raw: bool,
}

#[derive(Clone, Copy)]
enum Context<'a> {
    Literal(Quote<'a>),
    Field(Quote<'a>),
    FormatSpec(Quote<'a>),
    Group(u8),
}

pub(super) fn append_highlight(
    job: &mut LayoutJob,
    text: &str,
    font: &FontId,
    palette: &EditorPalette,
) {
    let mut contexts = Vec::new();
    let mut position = 0;
    while position < text.len() {
        let rest = &text[position..];
        let (length, kind) = match contexts.last().copied() {
            Some(Context::Literal(quote)) => literal_token(rest, quote, false, &mut contexts),
            Some(Context::FormatSpec(quote)) => literal_token(rest, quote, true, &mut contexts),
            _ => code_token(rest, &mut contexts),
        };
        if length > 0 {
            let end = position + length;
            append_color(job, position..end, kind.color(palette), font);
            position = end;
        }
    }
}

fn code_token<'a>(text: &'a str, contexts: &mut Vec<Context<'a>>) -> (usize, TokenKind) {
    if let Some((length, quote)) = f_string_start(text.as_bytes()) {
        contexts.push(Context::Literal(quote));
        return (length, TokenKind::String);
    }

    let (length, kind) = Syntax::Python.token(text);
    match (contexts.last().copied(), &text[..length]) {
        (Some(Context::Field(quote)), ":") => {
            *contexts.last_mut().unwrap() = Context::FormatSpec(quote);
        }
        (Some(Context::Field(_)), "}") => {
            contexts.pop();
            return (length, TokenKind::Operator);
        }
        (Some(Context::Field(_)), "!")
            if matches!(text.as_bytes(), [b'!', b'r' | b's' | b'a', ..]) =>
        {
            return (2, TokenKind::Operator);
        }
        (Some(Context::Field(_) | Context::Group(_)), part @ ("(" | "[" | "{")) => {
            let close = match part {
                "(" => b')',
                "[" => b']',
                _ => b'}',
            };
            contexts.push(Context::Group(close));
        }
        (Some(Context::Group(close)), part) if part.as_bytes() == [close] => {
            contexts.pop();
        }
        _ => {}
    }
    (length, kind)
}

fn f_string_start(bytes: &[u8]) -> Option<(usize, Quote<'_>)> {
    let prefix = match bytes {
        [b'f' | b'F', b'r' | b'R', ..] | [b'r' | b'R', b'f' | b'F', ..] => 2,
        [b'f' | b'F', ..] => 1,
        _ => return None,
    };
    let quote @ (b'\'' | b'"') = *bytes.get(prefix)? else {
        return None;
    };
    let rest = &bytes[prefix..];
    let width = if rest.starts_with(&[quote; 3]) { 3 } else { 1 };
    Some((
        prefix + width,
        Quote {
            delimiter: &rest[..width],
            raw: prefix == 2,
        },
    ))
}

fn literal_token<'a>(
    text: &str,
    quote: Quote<'a>,
    format_spec: bool,
    contexts: &mut Vec<Context<'a>>,
) -> (usize, TokenKind) {
    let bytes = text.as_bytes();
    let length = literal_len(bytes, quote, format_spec);
    if length > 0 {
        return (length, TokenKind::String);
    }

    match bytes[0] {
        b'{' => {
            contexts.push(Context::Field(quote));
            (1, TokenKind::Operator)
        }
        b'}' => {
            contexts.pop();
            (1, TokenKind::Operator)
        }
        _ => {
            contexts.pop();
            // Return to the enclosing literal at an unfinished format specifier.
            let width = if !format_spec && bytes.starts_with(quote.delimiter) {
                quote.delimiter.len()
            } else {
                0
            };
            (width, TokenKind::String)
        }
    }
}

fn literal_len(bytes: &[u8], quote: Quote<'_>, format_spec: bool) -> usize {
    let mut end = 0;
    while let Some(&byte) = bytes.get(end) {
        match byte {
            b'{' | b'}' if !format_spec && bytes.get(end + 1) == Some(&byte) => end += 2,
            b'{' => break,
            b'}' if format_spec => break,
            b'\n' if quote.delimiter.len() == 1 => break,
            b'\'' | b'"' if bytes[end..].starts_with(quote.delimiter) => break,
            b'\\' if !quote.raw && bytes[end..].starts_with(br"\N{") => {
                end += 3;
                while let Some(b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b' ' | b'-') =
                    bytes.get(end)
                {
                    end += 1;
                }
                end += usize::from(bytes.get(end) == Some(&b'}'));
            }
            b'\\' if !matches!(bytes.get(end + 1), Some(b'{' | b'}')) => {
                end = (end + 2).min(bytes.len());
            }
            _ => end += 1,
        }
    }
    end
}
