use super::{
    EditorPalette, FontId, LayoutJob, Syntax, TokenKind, append_color, block_comment_end,
    identifier_len, quoted_end,
};

pub(super) fn token(syntax: Syntax, text: &str) -> (usize, TokenKind) {
    let json = syntax == Syntax::Json;
    let first = text.as_bytes()[0];
    if text.starts_with("//") || (!json && text.starts_with("#!")) {
        return (
            text.find(['\n', '\r']).unwrap_or(text.len()),
            TokenKind::Comment,
        );
    }
    if text.starts_with("/*") {
        return (block_comment_end(text, false), TokenKind::Comment);
    }
    if first == b'"' || (!json && first == b'\'') {
        let length = string_len(text, !json);
        let kind = if json && before_colon(&text[length..]) {
            TokenKind::Key
        } else {
            TokenKind::String
        };
        return (length, kind);
    }
    if !json && first == b'`' {
        return (quoted_end(text, 1, true), TokenKind::String);
    }
    if starts_number(text.as_bytes(), json) {
        return (number_len(text.as_bytes(), json), TokenKind::Number);
    }
    if !json
        && first == b'#'
        && let Some(length) = identifier_len(&text[1..])
    {
        return (length + 1, TokenKind::Key);
    }
    if let Some(length) = identifier_len(text) {
        let (word, next) = text.split_at(length);
        let kind = if matches!(word, "true" | "false" | "null") || (!json && word == "undefined") {
            TokenKind::Keyword
        } else if syntax == Syntax::TypeScript
            && matches!(
                word,
                "any"
                    | "bigint"
                    | "boolean"
                    | "intrinsic"
                    | "never"
                    | "number"
                    | "object"
                    | "string"
                    | "symbol"
                    | "unknown"
                    | "void"
            )
        {
            TokenKind::Type
        } else if !json && is_keyword(syntax, word) {
            TokenKind::Keyword
        } else if !json && next.trim_start_matches([' ', '\t']).starts_with('(') {
            TokenKind::Function
        } else {
            TokenKind::Text
        };
        return (length, kind);
    }
    let kind = if first == b':'
        || (!json
            && matches!(
                first,
                b'=' | b'+'
                    | b'-'
                    | b'*'
                    | b'/'
                    | b'%'
                    | b'!'
                    | b'<'
                    | b'>'
                    | b'&'
                    | b'|'
                    | b'^'
                    | b'?'
                    | b'~'
                    | b'@'
            )) {
        TokenKind::Operator
    } else {
        TokenKind::Text
    };
    (text.chars().next().unwrap().len_utf8(), kind)
}

fn is_keyword(syntax: Syntax, word: &str) -> bool {
    matches!(
        word,
        "as" | "async"
            | "await"
            | "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "debugger"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "export"
            | "extends"
            | "finally"
            | "for"
            | "from"
            | "function"
            | "if"
            | "import"
            | "in"
            | "instanceof"
            | "let"
            | "new"
            | "of"
            | "return"
            | "static"
            | "super"
            | "switch"
            | "this"
            | "throw"
            | "try"
            | "typeof"
            | "var"
            | "void"
            | "while"
            | "with"
            | "yield"
    ) || syntax == Syntax::TypeScript
        && matches!(
            word,
            "abstract"
                | "asserts"
                | "declare"
                | "enum"
                | "implements"
                | "infer"
                | "interface"
                | "is"
                | "keyof"
                | "module"
                | "namespace"
                | "override"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "satisfies"
                | "type"
                | "unique"
        )
}

fn before_colon(mut text: &str) -> bool {
    loop {
        text = text.trim_start();
        if text.starts_with("/*") {
            text = &text[block_comment_end(text, false)..];
        } else if text.starts_with("//") {
            text = &text[text.find(['\r', '\n']).unwrap_or(text.len())..];
        } else {
            return text.starts_with(':');
        }
    }
}

fn starts_number(bytes: &[u8], json: bool) -> bool {
    bytes[0].is_ascii_digit()
        || ((json && bytes[0] == b'-') || (!json && bytes[0] == b'.'))
            && bytes.get(1).is_some_and(u8::is_ascii_digit)
}

fn number_len(bytes: &[u8], json: bool) -> usize {
    let mut end = usize::from(json && bytes[0] == b'-');
    if !json && bytes[0] == b'0' {
        let radix = match bytes.get(1) {
            Some(b'x' | b'X') => 16,
            Some(b'o' | b'O') => 8,
            Some(b'b' | b'B') => 2,
            _ => 0,
        };
        if radix != 0 {
            end = 2 + digits(&bytes[2..], radix, true);
            return end + usize::from(bytes.get(end) == Some(&b'n'));
        }
    }
    end += digits(&bytes[end..], 10, !json);
    let fraction = bytes.get(end) == Some(&b'.')
        && (!json || bytes.get(end + 1).is_some_and(u8::is_ascii_digit));
    if fraction {
        end += 1 + digits(&bytes[end + 1..], 10, !json);
    }
    let exponent = matches!(bytes.get(end), Some(b'e' | b'E'));
    if exponent {
        let start = end + 1 + usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let length = digits(&bytes[start..], 10, !json);
        if length > 0 {
            end = start + length;
        }
    }
    if !json && !fraction && !exponent && bytes.get(end) == Some(&b'n') {
        end += 1;
    }
    end
}

fn digits(bytes: &[u8], radix: u32, separators: bool) -> usize {
    let valid = |byte: u8| char::from(byte).is_digit(radix);
    bytes
        .iter()
        .enumerate()
        .take_while(|&(index, &byte)| {
            valid(byte)
                || separators
                    && byte == b'_'
                    && index > 0
                    && bytes.get(index + 1).is_some_and(|&next| valid(next))
        })
        .count()
}

fn string_len(text: &str, javascript: bool) -> usize {
    let quote = char::from(text.as_bytes()[0]);
    let mut end = 1;
    while let Some(index) = text[end..].find([quote, '\\', '\n', '\r']) {
        end += index;
        match text.as_bytes()[end] {
            b'\\' if !javascript && text[end + 1..].starts_with(['\r', '\n']) => return end + 1,
            b'\\' => end += escape_len(&text[end..], javascript),
            b'\n' | b'\r' => return end,
            _ => return end + 1,
        }
    }
    text.len()
}

fn escape_len(text: &str, javascript: bool) -> usize {
    let tail = &text[1..];
    if let Some(hex) = tail.strip_prefix('u') {
        if javascript && let Some(codepoint) = hex.strip_prefix('{') {
            let count = codepoint.bytes().take_while(u8::is_ascii_hexdigit).count();
            return 3 + count + usize::from(codepoint[count..].starts_with('}'));
        }
        return 2 + hex
            .bytes()
            .take(4)
            .take_while(u8::is_ascii_hexdigit)
            .count();
    }
    if javascript && let Some(hex) = tail.strip_prefix('x') {
        return 2 + hex
            .bytes()
            .take(2)
            .take_while(u8::is_ascii_hexdigit)
            .count();
    }
    if javascript && tail.starts_with("\r\n") {
        return 3;
    }
    1 + tail.chars().next().map_or(0, char::len_utf8)
}

fn template_chunk(text: &str) -> usize {
    let mut end = 0;
    while let Some(index) = text[end..].find(['\\', '$', '`']) {
        end += index;
        match text.as_bytes()[end] {
            b'\\' => end += escape_len(&text[end..], true),
            b'`' => return end,
            b'$' if text[end..].starts_with("${") => return end,
            _ => end += 1,
        }
    }
    text.len()
}

// The closing slash must be outside any character class and on the same line.
fn regex_len(text: &str) -> Option<usize> {
    let mut escaped = false;
    let mut in_class = false;
    for (index, ch) in text.char_indices().skip(1) {
        if matches!(ch, '\r' | '\n' | '\u{2028}' | '\u{2029}') {
            break;
        }
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '[' => in_class = true,
            ']' => in_class = false,
            '/' if !in_class => {
                return Some(
                    index
                        + 1
                        + text[index + 1..]
                            .bytes()
                            .take_while(u8::is_ascii_alphabetic)
                            .count(),
                );
            }
            _ => {}
        }
    }
    None
}

enum Template {
    Text,
    Expression(usize),
}

pub(super) fn append_highlight(
    job: &mut LayoutJob,
    text: &str,
    syntax: Syntax,
    font: &FontId,
    palette: &EditorPalette,
) {
    scan(syntax, text, |position, part, kind| {
        append_color(
            job,
            position..position + part.len(),
            kind.color(palette),
            font,
        );
    });
}

pub(super) fn highlight_with_structure(
    syntax: Syntax,
    text: &str,
    font: &FontId,
    palette: &EditorPalette,
) -> (LayoutJob, crate::editing::CodeStructure) {
    let mut job = LayoutJob {
        text: text.to_owned(),
        ..Default::default()
    };
    let structure = crate::editing::analyze_structure(syntax, text, &[], |offset, part, kind| {
        append_color(
            &mut job,
            offset..offset + part.len(),
            kind.color(palette),
            font,
        );
    });
    (job, structure)
}

// Keep structural matching and syntax colors on the same token boundaries.
// Brackets in code are Text. Template delimiters are operators.
pub(crate) fn scan(syntax: Syntax, text: &str, mut emit: impl FnMut(usize, &str, TokenKind)) {
    let json = syntax == Syntax::Json;
    let mut position = 0;
    let mut previous = "";
    let mut regex_allowed = true;
    let mut regex_retry_at = 0;
    let mut templates = Vec::new();
    let mut control_parens = Vec::new();
    let mut next_is_control_head = false;

    while position < text.len() {
        let rest = &text[position..];
        if let Some(frame @ Template::Text) = templates.last_mut() {
            let length = template_chunk(rest);
            scan_string(
                &rest[..length],
                position,
                TokenKind::String,
                true,
                &mut emit,
            );
            position += length;
            if rest[length..].starts_with("${") {
                emit(position, &rest[length..length + 2], TokenKind::Operator);
                position += 2;
                *frame = Template::Expression(0);
                previous = "";
                regex_allowed = true;
                next_is_control_head = false;
            } else if position < text.len() {
                emit(position, "`", TokenKind::String);
                position += 1;
                templates.pop();
                previous = "`";
                regex_allowed = false;
                next_is_control_head = false;
            }
            continue;
        }

        let trimmed = rest.trim_start();
        if trimmed.len() != rest.len() {
            let end = text.len() - trimmed.len();
            emit(position, &text[position..end], TokenKind::Text);
            position = end;
            continue;
        }
        if !json && rest.starts_with('`') {
            emit(position, "`", TokenKind::String);
            position += 1;
            templates.push(Template::Text);
            continue;
        }
        if !json
            && regex_allowed
            && position >= regex_retry_at
            && rest.starts_with('/')
            && !rest.starts_with("//")
            && !rest.starts_with("/*")
        {
            if let Some(length) = regex_len(rest) {
                emit(position, &rest[..length], TokenKind::String);
                previous = &rest[..length];
                regex_allowed = false;
                next_is_control_head = false;
                position += length;
                continue;
            }
            // Avoid retrying every slash in a malformed literal on a long line.
            regex_retry_at = position
                + rest
                    .find(['\n', '\r', '\u{2028}', '\u{2029}'])
                    .unwrap_or(rest.len());
        }

        let (length, mut kind) = if !json
            && (rest.starts_with("++")
                || rest.starts_with("--")
                || rest.starts_with("=>")
                || rest.starts_with("?.")
                    && !rest.as_bytes().get(2).is_some_and(u8::is_ascii_digit))
        {
            (2, TokenKind::Operator)
        } else {
            token(syntax, rest)
        };
        let (part, next) = rest.split_at(length);
        if let Some(frame) = templates.last_mut()
            && let Template::Expression(braces) = frame
        {
            match part {
                "{" => *braces += 1,
                "}" if *braces == 0 => {
                    kind = TokenKind::Operator;
                    *frame = Template::Text;
                }
                "}" => *braces -= 1,
                _ => {}
            }
        }
        let quoted = part.starts_with(['"', '\'']);
        if !json && kind != TokenKind::Comment {
            kind = javascript_kind(kind, part, previous, next);
        }
        if quoted && matches!(kind, TokenKind::String | TokenKind::Key) {
            scan_string(part, position, kind, !json, &mut emit);
        } else {
            emit(position, part, kind);
        }
        if !json && kind != TokenKind::Comment {
            let starts_statement = match part {
                "(" => {
                    control_parens.push(next_is_control_head);
                    false
                }
                ")" => control_parens.pop().unwrap_or_default(),
                _ => false,
            };
            next_is_control_head =
                kind == TokenKind::Keyword && matches!(part, "if" | "while" | "for" | "with");
            regex_allowed = starts_statement
                || part == "=>"
                || part == "!" && (syntax != Syntax::TypeScript || regex_allowed)
                || part.len() == 1 && "([{;,:?=+-*/%~&|^".contains(part)
                || kind == TokenKind::Keyword
                    && matches!(
                        part,
                        "return"
                            | "throw"
                            | "case"
                            | "yield"
                            | "await"
                            | "typeof"
                            | "delete"
                            | "void"
                            | "in"
                            | "of"
                            | "instanceof"
                    );
            previous = part;
        }
        position += length;
    }
}

fn javascript_kind(kind: TokenKind, part: &str, previous: &str, next: &str) -> TokenKind {
    match previous {
        "{" | ","
            if (kind == TokenKind::String || identifier_len(part).is_some())
                && before_colon(next) =>
        {
            TokenKind::Key
        }
        "." | "?." if identifier_len(part).is_some() => {
            if next.trim_start_matches([' ', '\t']).starts_with('(') {
                TokenKind::Function
            } else {
                TokenKind::Key
            }
        }
        "class" | "interface" | "type" | "enum" | "implements" | "extends"
            if kind != TokenKind::Keyword && identifier_len(part).is_some() =>
        {
            TokenKind::Type
        }
        "@" if identifier_len(part).is_some() => TokenKind::Function,
        _ => kind,
    }
}

fn scan_string(
    text: &str,
    offset: usize,
    kind: TokenKind,
    javascript: bool,
    emit: &mut impl FnMut(usize, &str, TokenKind),
) {
    let mut start = 0;
    while let Some(slash) = text[start..].find('\\') {
        let escape = start + slash;
        let end = escape + escape_len(&text[escape..], javascript);
        if escape > start {
            emit(offset + start, &text[start..escape], kind);
        }
        emit(offset + escape, &text[escape..end], TokenKind::Operator);
        start = end;
    }
    if start < text.len() {
        emit(offset + start, &text[start..], kind);
    }
}
