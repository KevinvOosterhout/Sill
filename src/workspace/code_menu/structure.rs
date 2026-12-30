use crate::editor::{Document, Syntax, TokenKind};
use std::ops::Range;

pub(super) struct Replacement {
    pub range: Range<usize>,
    pub text: String,
}

pub(super) fn move_element(document: &Document, right: bool) -> Option<Replacement> {
    let syntax = Syntax::from_path(&document.path);
    let source = &document.text;
    let selection = document.selection.bytes(source)?;
    let brackets = enclosing(syntax, source, &selection)?;
    let items = elements(syntax, source, brackets)?;
    let index = items
        .iter()
        .position(|item| item.start <= selection.start && selection.end <= item.end)?;
    let other = if right {
        index + 1
    } else {
        index.checked_sub(1)?
    };
    let (left, right) = (items.get(index.min(other))?, items.get(index.max(other))?);
    Some(Replacement {
        range: left.start..right.end,
        text: format!(
            "{}{}{}",
            &source[right.clone()],
            &source[left.end..right.start],
            &source[left.clone()]
        ),
    })
}

pub(super) fn unwrap(document: &Document) -> Option<Replacement> {
    let syntax = Syntax::from_path(&document.path);
    let source = &document.text;
    let selection = document.selection.bytes(source)?;
    let range = enclosing(syntax, source, &selection)?;
    let open = source.as_bytes()[range.start];
    let explicit = selection == range;
    if !explicit {
        // Only offer automatic unwrapping for an expression group. A preceding
        // identifier, closing delimiter, or dot can be the callee of an invocation.
        let prior = source[..range.start].trim_end().chars().next_back();
        if open != b'('
            || prior
                .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | ')' | ']' | '}' | '.'))
        {
            return None;
        }
    }
    Some(Replacement {
        text: source[range.start + 1..range.end - 1].to_owned(),
        range,
    })
}

fn enclosing(syntax: Syntax, text: &str, selection: &Range<usize>) -> Option<Range<usize>> {
    let mut offset = 0;
    let mut stack = Vec::new();
    while offset < text.len() {
        let (len, kind) = syntax.token(&text[offset..]);
        if len == 1 && !matches!(kind, TokenKind::Comment | TokenKind::String) {
            let ch = text.as_bytes()[offset];
            match ch {
                b'(' | b'[' | b'{' => stack.push((ch, offset)),
                b')' | b']' | b'}' => {
                    let opening = match ch {
                        b')' => b'(',
                        b']' => b'[',
                        b'}' => b'{',
                        _ => unreachable!(),
                    };
                    if let Some((matching, start)) = stack.pop()
                        && matching == opening
                    {
                        let group = start..offset + 1;
                        if selection == &group || start < selection.start && selection.end <= offset
                        {
                            return Some(group);
                        }
                    }
                }
                _ => {}
            }
        }
        offset += len;
    }
    None
}

fn elements(syntax: Syntax, text: &str, brackets: Range<usize>) -> Option<Vec<Range<usize>>> {
    let high = brackets.end - 1;
    let mut start = brackets.start + 1;
    let mut offset = start;
    let mut nest = 0_usize;
    let mut items = Vec::new();
    while offset < high {
        let (len, kind) = syntax.token(&text[offset..high]);
        if kind == TokenKind::Comment && nest == 0 {
            return None;
        }
        if len == 1 && kind != TokenKind::String {
            match text.as_bytes()[offset] {
                b'(' | b'[' | b'{' => nest += 1,
                b')' | b']' | b'}' => nest = nest.checked_sub(1)?,
                b',' if nest == 0 => {
                    items.push(trimmed(text, start..offset)?);
                    start = offset + 1;
                }
                // Outside balanced nested groups angle brackets can enclose an
                // argument list of their own. Avoid splitting ambiguous syntax.
                b';' | b'<' | b'>' if nest == 0 => return None,
                _ => {}
            }
        }
        offset += len;
    }
    if let Some(last) = trimmed(text, start..high) {
        items.push(last);
    }
    Some(items)
}

fn trimmed(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    let whole = &text[range.clone()];
    let trimmed = whole.trim();
    (!trimmed.is_empty()).then(|| {
        let start = range.start + whole.len() - whole.trim_start().len();
        start..start + trimmed.len()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_structural_siblings_without_splitting_literals() {
        let code = "f(first, g(1, 2), \"hi,world\", last,);";
        let group = enclosing(Syntax::Rust, code, &(4..4)).unwrap();
        let items = elements(Syntax::Rust, code, group).unwrap();
        let items = items
            .into_iter()
            .map(|range| &code[range])
            .collect::<Vec<_>>();
        assert_eq!(items, ["first", "g(1, 2)", "\"hi,world\"", "last"]);
        let code = "f(vec::<Foo, Bar>(), tail);";
        let group = enclosing(Syntax::Rust, code, &(3..3)).unwrap();
        assert!(elements(Syntax::Rust, code, group).is_none());
    }
}
