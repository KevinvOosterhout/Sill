use std::{borrow::Cow, ops::Range};

const MAX_TOKENS: usize = 96_000;
const MAX_DEPTH: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Identifier,
    QuotedIdentifier(char),
    Literal,
    Parameter,
    Number,
    Symbol,
}

#[derive(Clone, Copy)]
pub(super) struct Token<'a> {
    pub(super) text: &'a str,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) depth: usize,
    kind: Kind,
}

impl<'a> Token<'a> {
    pub(super) fn word(self, word: &str) -> bool {
        self.kind == Kind::Identifier && self.text.eq_ignore_ascii_case(word)
    }

    pub(super) fn symbol(self, symbol: &str) -> bool {
        self.kind == Kind::Symbol && self.text == symbol
    }

    pub(super) fn number(self) -> bool {
        self.kind == Kind::Number
    }

    pub(super) fn parameter(self) -> bool {
        self.kind == Kind::Parameter
    }

    pub(super) fn identifier(self) -> Option<Cow<'a, str>> {
        match self.kind {
            Kind::Identifier => {
                if self.text.bytes().any(|b| b.is_ascii_uppercase()) {
                    Some(Cow::Owned(self.text.to_ascii_lowercase()))
                } else {
                    Some(Cow::Borrowed(self.text))
                }
            }
            Kind::QuotedIdentifier(quote) => {
                let content = &self.text[1..self.text.len() - 1];
                if content.contains(quote) {
                    let quote = quote.to_string();
                    Some(Cow::Owned(content.replace(&quote.repeat(2), &quote)))
                } else {
                    Some(Cow::Borrowed(content))
                }
            }
            _ => None,
        }
    }

    pub(super) fn range(self) -> Range<usize> {
        self.start..self.end
    }
}

pub(super) fn lex(source: &str) -> Result<Vec<Token<'_>>, String> {
    let bytes = source.as_bytes();
    let mut at = 0;
    let mut depth: usize = 0;
    let mut tokens = Vec::new();
    while at < bytes.len() {
        let start = at;
        let byte = bytes[at];
        let tail = &source[at..];
        if byte.is_ascii_whitespace() {
            at += 1;
            continue;
        }
        if tail.starts_with("--") {
            at += tail.find('\n').unwrap_or(tail.len());
            continue;
        }
        if tail.starts_with("/*") {
            at = block_comment(bytes, at)?;
            continue;
        }
        let kind = match byte {
            b'e' | b'E' if bytes.get(at + 1) == Some(&b'\'') => {
                at = quoted(bytes, at + 1, b'\'', true)?;
                Kind::Literal
            }
            b'\'' => {
                at = quoted(bytes, at, byte, false)?;
                Kind::Literal
            }
            b'"' | b'`' => {
                at = quoted(bytes, at, byte, false)?;
                Kind::QuotedIdentifier(char::from(byte))
            }
            b'[' if tail.starts_with("[]") => {
                // SQL array types can have repeated empty bracket suffixes.
                at += 2;
                Kind::Symbol
            }
            b'[' => {
                at = quoted(bytes, at, b']', false)?;
                Kind::QuotedIdentifier(']')
            }
            b'$' => {
                if let Some(delimiter) = dollar_delimiter(tail) {
                    let body = &tail[delimiter.len()..];
                    let ending = body
                        .find(delimiter)
                        .ok_or("An SQL dollar-quoted literal is unfinished.")?;
                    at += delimiter.len() * 2 + ending;
                    Kind::Literal
                } else {
                    at += 1;
                    at += bytes[at..]
                        .iter()
                        .take_while(|byte| identifier_byte(**byte))
                        .count();
                    Kind::Parameter
                }
            }
            b':' if bytes.get(at + 1) == Some(&b':') => {
                at += 2;
                Kind::Symbol
            }
            b'?' | b'@' | b':' => {
                at += 1;
                at += bytes[at..]
                    .iter()
                    .take_while(|byte| identifier_byte(**byte))
                    .count();
                Kind::Parameter
            }
            b'0'..=b'9' => {
                at += tail.bytes().take_while(u8::is_ascii_digit).count();
                Kind::Number
            }
            _ if identifier_start(byte) => {
                at += tail
                    .bytes()
                    .take_while(|byte| identifier_byte(*byte))
                    .count();
                if source[start..at].eq_ignore_ascii_case("q") && bytes.get(at) == Some(&b'\'') {
                    return Err("Oracle q-quoted strings are outside this SQL refactoring's supported syntax.".into());
                }
                Kind::Identifier
            }
            _ => {
                at += 1;
                Kind::Symbol
            }
        };
        if !source.is_char_boundary(at) {
            return Err("The SQL source has an unsupported token.".into());
        }
        if kind == Kind::Symbol && byte == b')' {
            depth = depth
                .checked_sub(1)
                .ok_or("The SQL source has an unmatched closing parenthesis.")?;
        }
        if tokens.len() == MAX_TOKENS {
            return Err(
                "Choose a smaller SQL file. This refactoring supports up to 96,000 tokens.".into(),
            );
        }
        tokens.push(Token {
            text: &source[start..at],
            start,
            end: at,
            depth,
            kind,
        });
        if kind == Kind::Symbol && byte == b'(' {
            if depth == MAX_DEPTH {
                return Err("The SQL nesting is too deep to refactor safely.".into());
            }
            depth += 1;
        }
    }
    if depth != 0 {
        return Err("Close the SQL parentheses before starting this refactoring.".into());
    }
    Ok(tokens)
}

fn identifier_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

fn identifier_byte(byte: u8) -> bool {
    identifier_start(byte) || byte.is_ascii_digit() || byte == b'$'
}

pub(super) fn inline_trivia_end(source: &str, start: usize) -> usize {
    let mut at = start;
    loop {
        let tail = &source[at..];
        let rest = tail.trim_start_matches([' ', '\t']);
        let next = at + tail.len() - rest.len();
        if rest.starts_with("--") {
            return next
                + rest
                    .split_once('\n')
                    .map_or(rest, |(line, _)| line)
                    .trim_end_matches('\r')
                    .len();
        }
        if rest.starts_with("/*")
            && let Ok(end) = block_comment(source.as_bytes(), next)
        {
            at = end;
        } else if rest.is_empty() || rest.starts_with('\n') || rest.starts_with("\r\n") {
            return next;
        } else {
            return at;
        }
    }
}

fn block_comment(bytes: &[u8], start: usize) -> Result<usize, String> {
    let mut depth = 1;
    let mut at = start + 2;
    while let Some(pair) = bytes.get(at..at + 2) {
        match pair {
            b"/*" => {
                depth += 1;
                at += 2;
            }
            b"*/" => {
                depth -= 1;
                at += 2;
                if depth == 0 {
                    return Ok(at);
                }
            }
            _ => at += 1,
        }
    }
    Err("An SQL block comment is unfinished.".into())
}

fn quoted(bytes: &[u8], start: usize, quote: u8, escaped: bool) -> Result<usize, String> {
    let mut at = start + 1;
    while let Some(&byte) = bytes.get(at) {
        if byte == b'\\' && escaped {
            at += 2;
        } else if byte == quote {
            if bytes.get(at + 1) == Some(&quote) {
                at += 2;
            } else {
                return Ok(at + 1);
            }
        } else if byte == b'\\' && bytes.get(at + 1) == Some(&quote) && quote == b'\'' {
            return Err(
                "Use a standard SQL quoted string or a PostgreSQL E string for backslash escapes."
                    .into(),
            );
        } else {
            at += 1;
        }
    }
    Err("An SQL string or quoted identifier is unfinished.".into())
}

fn dollar_delimiter(source: &str) -> Option<&str> {
    let end = source[1..].find('$')? + 1;
    let tag = &source.as_bytes()[1..end];
    let valid = tag
        .first()
        .is_none_or(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
        && tag
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
    valid.then(|| &source[..=end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dollar_strings_comments_and_quoted_identifiers_keep_inner_separators_invisible() {
        let tokens = lex(
            "/* outer /* nested */ */ SELECT eu.\"p\"\"q\", $_body$(x;$)$_body$, '--' FROM eu.data",
        )
        .unwrap();
        assert_eq!(tokens.iter().filter(|token| token.symbol(";")).count(), 0);
        assert!(tokens[3].identifier().is_some_and(|id| id == "p\"q"));
        assert!(
            tokens
                .iter()
                .any(|token| token.text == "$_body$(x;$)$_body$")
        );
    }
}
