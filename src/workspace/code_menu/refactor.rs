use crate::{
    editor::{Document, Syntax, TokenKind},
    lsp::{Span, file_uri},
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn rust_include(
    document: &Document,
    root: &Path,
    name: &str,
) -> Result<Value, &'static str> {
    let source = &document.text;
    let selected = document
        .selection
        .bytes(source)
        .ok_or("Select Rust source to extract.")?;
    let before = source[..selected.start]
        .rsplit('\n')
        .next()
        .unwrap_or_default();
    let after = source[selected.end..]
        .split('\n')
        .next()
        .unwrap_or_default();
    if !before.trim().is_empty()
        || selected.end > 0 && !source[..selected.end].ends_with('\n') && !after.trim().is_empty()
    {
        return Err("Select the complete lines containing the Rust items.");
    }
    let selected_text = &source[selected];
    let fragment = selected_text.trim();
    if !rust_item(fragment) {
        return Err("Select one or more complete Rust items, such as a function or struct.");
    }
    let path = Path::new(name);
    if path.extension().is_none_or(|ext| ext != "rs")
        || name.len() > 200
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return Err("Enter a Rust filename beside the current file.");
    }
    let parent = document
        .path
        .parent()
        .ok_or("The current file has no parent folder.")?;
    let target = parent.join(path);
    if !target.starts_with(root) || target == document.path {
        return Err("Choose a different file inside this project.");
    }
    let original_uri = file_uri(&document.path).ok_or("Invalid source file path.")?;
    let target_uri = file_uri(&target).ok_or("Invalid included file path.")?;
    let start = selected_text.len() - selected_text.trim_start().len();
    let end = selected_text.trim_end().len();
    let replacement = format!(
        "{}include!(\"{name}\");{}",
        &selected_text[..start],
        &selected_text[end..]
    );
    Ok(json!({
        "documentChanges": [
            {"kind": "create", "uri": target_uri},
            {"textDocument": {"uri": target_uri}, "edits": [{"range": Span::default(), "newText": format!("{fragment}\n")}]},
            {"textDocument": {"uri": original_uri}, "edits": [{"range": document.selection, "newText": replacement}]},
        ]
    }))
}

fn rust_item(fragment: &str) -> bool {
    if fragment.len() > 64 * 1024 || !fragment.ends_with([';', '}']) {
        return false;
    }
    let mut leading = fragment;
    while !leading.is_empty() {
        let (size, token) = Syntax::Rust.token(leading);
        if token != TokenKind::Comment {
            break;
        }
        leading = leading[size..].trim_start();
    }
    let first = leading
        .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
        .next();
    if !matches!(
        first,
        Some(
            "fn" | "const"
                | "static"
                | "pub"
                | "unsafe"
                | "async"
                | "mod"
                | "impl"
                | "type"
                | "use"
                | "struct"
                | "union"
                | "enum"
                | "trait"
                | "macro_rules"
                | "extern"
        )
    ) {
        return false;
    }
    let mut stack = Vec::new();
    let mut input = fragment;
    while !input.is_empty() {
        let (size, token) = Syntax::Rust.token(input);
        if size == 1 && !matches!(token, TokenKind::String | TokenKind::Comment) {
            match input.as_bytes()[0] {
                b'(' => stack.push(b')'),
                b'[' => stack.push(b']'),
                b'{' => stack.push(b'}'),
                closing @ (b')' | b']' | b'}') if stack.pop() != Some(closing) => return false,
                _ => {}
            }
        }
        input = &input[size..];
    }
    stack.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn include_requires_balanced_rust_items() {
        assert!(rust_item("pub fn hello() { println!(\"{{\"); }"));
        assert!(rust_item(
            "/// Documents a public function.\npub fn hello() {}"
        ));
        assert!(!rust_item("let setup = compute();"));
        assert!(!rust_item("fn hello() { if flag { print(); }"));
    }
}
