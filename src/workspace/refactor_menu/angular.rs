use super::{Inputs, Plan, SOURCE_LIMIT, Source, SourceUpdate};
use crate::editor::{Syntax, TokenKind, read_source_text};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::{Path, PathBuf},
};

const METADATA_ERROR: &str =
    "Use a single standalone @Component with a literal inline template or an adjacent templateUrl.";
const SCOPE_ERROR: &str = "Extract native HTML with simple interpolations. Angular directives, template variables, events, and styled parent components need manual extraction.";

pub(super) fn companion_path(path: &Path) -> Option<PathBuf> {
    (path.extension()? == "html").then(|| path.with_extension("ts"))
}

pub(super) fn plan(
    source: &Source,
    inputs: &Inputs,
    open_companion: Option<String>,
) -> Result<(Plan, Option<SourceUpdate>), String> {
    let (class, selector) = component_name(&inputs.name)?;
    let parent_path = companion_path(&source.path);
    let sibling = parent_path
        .as_ref()
        .map(|path| {
            if let Some(text) = open_companion {
                if text.len() <= SOURCE_LIMIT {
                    return Ok(text);
                }
                return Err(METADATA_ERROR.to_owned());
            }
            let readable = path.starts_with(&source.root)
                && path.canonicalize().as_deref().ok() == Some(path.as_path())
                && path.metadata().is_ok_and(|metadata| {
                    metadata.is_file() && metadata.len() <= SOURCE_LIMIT as u64
                });
            if !readable {
                return Err(METADATA_ERROR.to_owned());
            }
            read_source_text(path).map_err(|error| {
                format!(
                    "Couldn’t read the Angular component {}. {error}",
                    path.display()
                )
            })
        })
        .transpose()?;
    let parent = sibling.as_deref().unwrap_or(&source.text);
    let metadata = component_metadata(parent, &class)?;
    if metadata.template.is_some() && metadata.template_url.is_some() {
        return Err(METADATA_ERROR.into());
    }
    let template_span = if sibling.is_some() {
        let file = source
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(METADATA_ERROR)?;
        let url = metadata
            .template_url
            .and_then(string_contents)
            .ok_or(METADATA_ERROR)?;
        if url != file && url.strip_prefix("./") != Some(file) {
            return Err(METADATA_ERROR.into());
        }
        0..source.text.len()
    } else {
        let template = metadata.template.ok_or(METADATA_ERROR)?;
        let contents = template
            .text
            .strip_prefix('`')
            .and_then(|text| text.strip_suffix('`'))
            .ok_or(METADATA_ERROR)?;
        if contents.contains('\\') || contents.contains("${") {
            return Err(
                "Expand TypeScript escapes or substitutions before extracting the inline template."
                    .into(),
            );
        }
        template.start + 1..template.start + template.text.len() - 1
    };
    if source.selection.start < template_span.start || source.selection.end > template_span.end {
        return Err("Select complete elements inside the Angular template.".into());
    }
    let raw = source
        .text
        .get(source.selection.clone())
        .ok_or(METADATA_ERROR)?;
    let fragment = raw.trim();
    if !fragment.starts_with('<') || !fragment.ends_with('>') {
        return Err("Select complete HTML elements to extract.".into());
    }
    let start = source.selection.start + raw.len() - raw.trim_start().len();
    let end = start + fragment.len();
    let template = &source.text[template_span.clone()];
    let bindings = template_bindings(
        template,
        start - template_span.start..end - template_span.start,
    )?;
    if template.contains(&format!("<{selector}")) {
        return Err("Choose a selector that is unused in the parent template.".into());
    }
    let mut tag = format!("<{selector}");
    for name in &bindings {
        tag.push_str(&format!(" [{name}]=\"{name}\""));
    }
    tag.push_str(&format!("></{selector}>"));

    let stem = format!("{}.component", inputs.name);
    let mut parent_edits = metadata.imports.map_or_else(
        || {
            vec![(
                metadata.object_open..metadata.object_open,
                format!("\n  imports: [{class}],"),
            )]
        },
        |(insert, empty)| {
            let suffix = if empty { "" } else { ", " };
            vec![(insert..insert, format!("{class}{suffix}"))]
        },
    );
    let import = format!("import {{ {class} }} from './{stem}';\n");
    parent_edits.push((metadata.import_start..metadata.import_start, import));
    let (text, update) = if let (Some(path), Some(sibling)) = (parent_path, sibling) {
        let after = replace(&sibling, parent_edits);
        (
            replace(&source.text, vec![(start..end, tag)]),
            Some(SourceUpdate {
                path,
                before: sibling,
                after,
            }),
        )
    } else {
        parent_edits.push((start..end, tag));
        (replace(&source.text, parent_edits), None)
    };
    let folder = source.path.parent().ok_or(METADATA_ERROR)?;
    let ts_path = folder.join(format!("{stem}.ts"));
    let html_path = folder.join(format!("{stem}.html"));
    let imports = if bindings.is_empty() {
        "Component"
    } else {
        "Component, Input"
    };
    let fields = bindings
        .iter()
        .map(|name| format!("  @Input({{ required: true }}) {name}!: unknown;\n"))
        .collect::<String>();
    let ts = format!(
        "import {{ {imports} }} from '@angular/core';\n\n@Component({{\n  selector: '{selector}',\n  standalone: true,\n  templateUrl: './{stem}.html',\n}})\nexport class {class} {{\n{fields}}}\n"
    );

    Ok((
        Plan {
            text,
            creates: vec![(ts_path, ts), (html_path, format!("{fragment}\n"))],
        },
        update,
    ))
}

fn component_name(name: &str) -> Result<(String, String), String> {
    if name.len() > 80
        || !name.split('-').all(|part| {
            part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
    {
        return Err("Use a kebab-case component name such as item-card.".into());
    }
    let mut class = String::new();
    for part in name.split('-') {
        class.push_str(&part[..1].to_ascii_uppercase());
        class.push_str(&part[1..]);
    }
    class.push_str("Component");
    Ok((class, format!("app-{name}")))
}

fn replace(text: &str, mut changes: Vec<(Range<usize>, String)>) -> String {
    changes.sort_unstable_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut text = text.to_owned();
    for (range, value) in changes {
        text.replace_range(range, &value);
    }
    text
}

#[derive(Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    start: usize,
}

struct Metadata<'a> {
    template: Option<Token<'a>>,
    template_url: Option<Token<'a>>,
    object_open: usize,
    imports: Option<(usize, bool)>,
    import_start: usize,
}

fn property<'a>(props: &BTreeMap<&str, &[Token<'a>]>, name: &str) -> Option<Token<'a>> {
    match *props.get(name)? {
        [token] => Some(*token),
        _ => None,
    }
}

fn string_contents(token: Token<'_>) -> Option<&str> {
    let quote = token.text.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    token.text.strip_prefix(quote)?.strip_suffix(quote)
}

fn component_metadata<'a>(parent: &'a str, class: &str) -> Result<Metadata<'a>, String> {
    let mut tokens = Vec::new();
    let mut remaining = parent;
    while !remaining.is_empty() {
        let trimmed = remaining.trim_start();
        if trimmed.is_empty() {
            break;
        }
        let start = parent.len() - trimmed.len();
        let (length, kind) = Syntax::TypeScript.token(trimmed);
        if kind != TokenKind::Comment {
            tokens.push(Token {
                text: &trimmed[..length],
                start,
            });
        }
        remaining = &trimmed[length..];
    }
    let mut selected = None;
    for (index, window) in tokens.windows(4).enumerate() {
        if [
            window[0].text,
            window[1].text,
            window[2].text,
            window[3].text,
        ] == ["@", "Component", "(", "{"]
            && selected.replace(index + 3).is_some()
        {
            return Err(METADATA_ERROR.into());
        }
    }
    let open = selected.ok_or(METADATA_ERROR)?;
    let import_start = angular_import(&tokens[..open]).ok_or(METADATA_ERROR)?;
    if tokens.iter().any(|token| token.text == class) {
        return Err("Choose a component name not already used in this file.".into());
    }
    let close = group_end(&tokens, open).ok_or(METADATA_ERROR)?;
    if tokens.get(close + 1).is_none_or(|token| token.text != ")") {
        return Err(METADATA_ERROR.into());
    }
    let mut props = BTreeMap::new();
    let mut index = open + 1;
    while index < close {
        let key = tokens[index];
        let key = string_contents(key).unwrap_or(key.text);
        if tokens.get(index + 1).is_none_or(|token| token.text != ":") {
            return Err(METADATA_ERROR.into());
        }
        let start = index + 2;
        index = start;
        while index < close && tokens[index].text != "," {
            if matches!(tokens[index].text, "[" | "(" | "{") {
                index = group_end(&tokens, index).ok_or(METADATA_ERROR)?;
            }
            index += 1;
        }
        let value = tokens
            .get(start..index)
            .filter(|tokens| !tokens.is_empty())
            .ok_or(METADATA_ERROR)?;
        if props.insert(key, value).is_some() {
            return Err(METADATA_ERROR.into());
        }
        index += 1;
    }
    let standalone = property(&props, "standalone").map(|token| token.text);
    if props.contains_key("standalone") && standalone != Some("true") {
        return Err(METADATA_ERROR.into());
    }
    let imports = if let Some(imports) = props.get("imports") {
        if group_end(imports, 0) != Some(imports.len() - 1) || imports[0].text != "[" {
            return Err(METADATA_ERROR.into());
        }
        Some((imports[0].start + 1, imports.len() == 2))
    } else if standalone == Some("true") {
        None
    } else {
        return Err(METADATA_ERROR.into());
    };
    if props.contains_key("styleUrl")
        || ["styles", "styleUrls"].iter().any(|key| {
            props
                .get(key)
                .is_some_and(|tokens| !matches!(*tokens, [a, b] if a.text == "[" && b.text == "]"))
        })
        || props.contains_key("encapsulation")
        || props.contains_key("schemas")
    {
        return Err(SCOPE_ERROR.into());
    }
    Ok(Metadata {
        template: property(&props, "template"),
        template_url: property(&props, "templateUrl"),
        object_open: tokens[open].start + 1,
        imports,
        import_start,
    })
}

fn angular_import(tokens: &[Token<'_>]) -> Option<usize> {
    for (index, token) in tokens.iter().enumerate() {
        if token.text == "import" && tokens.get(index + 1)?.text == "{" {
            let end = group_end(tokens, index + 1)?;
            let component = (index + 2..end).any(|entry| {
                tokens[entry].text == "Component"
                    && tokens[entry + 1].text != "as"
                    && matches!(tokens[entry - 1].text, "{" | ",")
            });
            if component
                && tokens.get(end + 1)?.text == "from"
                && string_contents(*tokens.get(end + 2)?) == Some("@angular/core")
            {
                return Some(token.start);
            }
        }
    }
    None
}

fn group_end(tokens: &[Token<'_>], open: usize) -> Option<usize> {
    let mut stack = Vec::new();
    for (index, token) in tokens.iter().enumerate().skip(open) {
        match token.text {
            "[" => stack.push("]"),
            "(" => stack.push(")"),
            "{" => stack.push("}"),
            "]" | ")" | "}" if stack.pop() != Some(token.text) => return None,
            _ => (),
        }
        if stack.is_empty() {
            return (index > open).then_some(index);
        }
    }
    None
}

fn template_bindings(template: &str, selection: Range<usize>) -> Result<BTreeSet<String>, String> {
    if ["@if", "@else", "@for", "@switch", "@case", "@defer", "@let"]
        .iter()
        .any(|keyword| template.contains(keyword))
    {
        return Err(SCOPE_ERROR.into());
    }
    let mut remaining = template;
    let mut stack: Vec<(String, bool)> = Vec::new();
    let mut element = false;
    while let Some(delimiter) = remaining.find('<') {
        let start = template.len() - remaining.len() + delimiter;
        remaining = &template[start..];
        let length = tag_length(remaining).ok_or("Select complete, balanced HTML elements.")?;
        let end = start + length;
        if (start < selection.start && selection.start < end)
            || (start < selection.end && selection.end < end)
        {
            return Err("Select complete, balanced HTML elements.".into());
        }
        let selected = start >= selection.start && end <= selection.end;
        let tag = &remaining[..length];
        remaining = &remaining[length..];
        if tag.starts_with("<!--") {
            if selected && tag.contains("{{") {
                return Err(SCOPE_ERROR.into());
            }
            continue;
        }
        let (name, attrs, close) = tag_parts(tag).ok_or(SCOPE_ERROR)?;
        if name.starts_with("ng-")
            || ["script", "style", "textarea", "template"].contains(&name.as_str())
        {
            return Err(SCOPE_ERROR.into());
        }
        let attrs = attributes(attrs, selected)?;
        if close && !attrs.is_empty() {
            return Err(SCOPE_ERROR.into());
        }
        if selected {
            if name.contains('-')
                || name.contains(':')
                || matches!(name.as_str(), "svg" | "math" | "slot")
            {
                return Err(SCOPE_ERROR.into());
            }
            element |= !close;
            if stack.iter().any(|(ancestor, local)| {
                !local
                    && matches!(
                        ancestor.as_str(),
                        "svg"
                            | "math"
                            | "table"
                            | "thead"
                            | "tbody"
                            | "tfoot"
                            | "tr"
                            | "colgroup"
                            | "select"
                            | "optgroup"
                            | "ul"
                            | "ol"
                            | "dl"
                            | "p"
                    )
            }) {
                return Err(SCOPE_ERROR.into());
            }
        }
        if close {
            let Some((ancestor, local)) = stack.pop() else {
                return Err("Use a template with explicitly balanced HTML tags.".into());
            };
            if ancestor != name || local != selected {
                return Err("Use a template with explicitly balanced HTML tags.".into());
            }
        } else if !void_element(&name) {
            if tag.ends_with("/>") && !selected && name.contains('-') {
                continue;
            }
            if tag.ends_with("/>") {
                return Err("Use explicit closing tags for non-void HTML elements.".into());
            }
            stack.push((name, selected));
        }
    }
    if !element || !stack.is_empty() {
        return Err("Select complete, balanced HTML elements.".into());
    }
    let fragment = &template[selection];
    let mut bindings = BTreeSet::new();
    let mut rest = fragment;
    while let Some((before, expression)) = rest.split_once("{{") {
        if before.contains("}}") {
            return Err(SCOPE_ERROR.into());
        }
        let (expression, after) = expression.split_once("}}").ok_or(SCOPE_ERROR)?;
        let name = expression.trim();
        if !identifier(name)
            || [
                "constructor",
                "prototype",
                "__proto__",
                "this",
                "true",
                "false",
                "null",
                "undefined",
                "typeof",
                "void",
                "$any",
                "$event",
            ]
            .contains(&name)
        {
            return Err(SCOPE_ERROR.into());
        }
        bindings.insert(name.to_owned());
        rest = after;
    }
    if rest.contains("}}") || bindings.len() > 32 {
        return Err(SCOPE_ERROR.into());
    }
    Ok(bindings)
}

fn identifier(text: &str) -> bool {
    text.as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn tag_length(text: &str) -> Option<usize> {
    if text.starts_with("<!--") {
        return text.find("-->").map(|index| index + 3);
    }
    let mut quote = None;
    for (index, ch) in text.char_indices().skip(1) {
        if let Some(end) = quote {
            if end == ch {
                quote = None;
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if ch == '>' {
            return Some(index + 1);
        } else if ch == '<' {
            return None;
        }
    }
    None
}

fn tag_parts(tag: &str) -> Option<(String, &str, bool)> {
    let tail = tag.strip_prefix('<')?.strip_suffix('>')?;
    let close = tail.starts_with('/');
    let tail = tail.strip_prefix('/').unwrap_or(tail);
    let at = tail
        .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-' && ch != ':')
        .unwrap_or(tail.len());
    let name = &tail[..at];
    if !name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let attrs = tail[at..].strip_suffix('/').unwrap_or(&tail[at..]).trim();
    Some((name.to_ascii_lowercase(), attrs, close))
}

fn attributes(mut tail: &str, extracted: bool) -> Result<Vec<&str>, String> {
    let mut names = Vec::new();
    while !tail.is_empty() {
        let end = tail
            .find(|ch: char| ch.is_whitespace() || ch == '=')
            .unwrap_or(tail.len());
        let name = &tail[..end];
        if name.is_empty()
            || name.starts_with(['#', '*'])
            || name.starts_with("let-")
            || name.starts_with("ref-")
            || name == "i18n"
            || extracted && !native_attribute(name)
        {
            return Err(SCOPE_ERROR.into());
        }
        names.push(name);
        tail = tail[end..].trim_start();
        if let Some(value) = tail.strip_prefix('=') {
            let value = value.trim_start();
            let quote = value.chars().next().ok_or(SCOPE_ERROR)?;
            if matches!(quote, '\'' | '"') {
                let (_, after) = value[1..].split_once(quote).ok_or(SCOPE_ERROR)?;
                tail = after.trim_start();
            } else {
                tail = value
                    .split_once(char::is_whitespace)
                    .map_or("", |(_, after)| after.trim_start());
            }
        }
    }
    Ok(names)
}

fn native_attribute(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if let Some(suffix) = name
        .strip_prefix("aria-")
        .or_else(|| name.strip_prefix("data-"))
    {
        return !suffix.is_empty()
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    }
    matches!(
        name.as_str(),
        "accept"
            | "action"
            | "alt"
            | "autocomplete"
            | "autofocus"
            | "checked"
            | "cite"
            | "class"
            | "colspan"
            | "datetime"
            | "dir"
            | "disabled"
            | "download"
            | "for"
            | "height"
            | "hidden"
            | "href"
            | "id"
            | "lang"
            | "loading"
            | "method"
            | "multiple"
            | "name"
            | "open"
            | "placeholder"
            | "readonly"
            | "rel"
            | "required"
            | "role"
            | "rowspan"
            | "selected"
            | "size"
            | "src"
            | "srcset"
            | "style"
            | "tabindex"
            | "target"
            | "title"
            | "type"
            | "value"
            | "width"
    )
}

fn void_element(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        editor::Editor,
        lsp::refactoring::Preview,
        workspace::refactor_menu::{Action, Prepared, ProjectTools, prepare},
    };
    use std::{fs, sync::atomic::AtomicBool, time::Duration};

    const INLINE: &str = "import { Component } from '@angular/core';\n@Component({\n  standalone: true,\n  imports: [],\n  template: `<main><article><h2 title=\"{{ title }}\">{{ title }}</h2><br></article></main>`,\n})\nexport class Home { title = 'Home'; }\n";
    const FRAGMENT: &str = "<article><h2 title=\"{{ title }}\">{{ title }}</h2><br></article>";

    fn inputs() -> Inputs {
        Inputs {
            name: "item-card".into(),
            ..Inputs::default()
        }
    }

    fn source(root: &Path, file: &str, text: &str, selection: &str) -> Source {
        let start = text.find(selection).unwrap();
        Source {
            root: root.into(),
            path: root.join(file),
            text: text.into(),
            selection: start..start + selection.len(),
        }
    }

    #[test]
    fn inline_template_passes_bindings_and_registers_standalone_component() {
        let source = source(Path::new("/project"), "home.ts", INLINE, FRAGMENT);
        let (plan, update) = plan(&source, &inputs(), None).unwrap();
        assert!(update.is_none());
        assert!(
            plan.text
                .contains("import { ItemCardComponent } from './item-card.component';")
        );
        assert!(plan.text.contains("imports: [ItemCardComponent]"));
        assert!(
            plan.text
                .contains("<main><app-item-card [title]=\"title\"></app-item-card></main>")
        );
        assert!(
            plan.creates[0]
                .1
                .contains("@Input({ required: true }) title!: unknown;")
        );
        assert_eq!(plan.creates[1].1.trim(), FRAGMENT);
    }

    #[test]
    fn extraction_refuses_template_context_that_cannot_move_safely() {
        let root = Path::new("/project");
        for (old, new, fragment) in [
            ("<main>", "<main *ngIf=\"check\">", FRAGMENT),
            ("<main>", "<main #parent>", FRAGMENT),
            ("<main>", "<main> @if (open) {", FRAGMENT),
            ("standalone: true", "standalone: false", FRAGMENT),
            (
                "imports: [],",
                "imports: [], styleUrl: './home.css',",
                FRAGMENT,
            ),
            (
                "{{ title }}",
                "{{ title | uppercase }}",
                "<article><h2 title=\"{{ title | uppercase }}\">{{ title | uppercase }}</h2><br></article>",
            ),
            (
                FRAGMENT,
                "<article (click)=\"run()\"></article>",
                "<article (click)=\"run()\"></article>",
            ),
            (
                FRAGMENT,
                "<a routerLink=\"/home\">Home</a>",
                "<a routerLink=\"/home\">Home</a>",
            ),
            (
                FRAGMENT,
                "<label title='<span>Hello</span>'>x</label>",
                "<span>Hello</span>",
            ),
        ] {
            let text = INLINE.replace(old, new);
            assert!(
                plan(&source(root, "home.ts", &text, fragment), &inputs(), None).is_err(),
                "{text}"
            );
        }
    }

    #[test]
    fn external_template_previews_both_updates_and_refuses_a_stale_parent() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let parent = root.join("home.ts");
        let text = format!("<main>{FRAGMENT}</main>");
        let script = "import { Component } from '@angular/core';\n@Component({ standalone: true, templateUrl: './home.html' })\nexport class Home {}\n";
        let snapshot = || source(&root, "home.html", &text, FRAGMENT);
        fs::write(&parent, script).unwrap();
        fs::write(root.join("home.html"), &text).unwrap();
        let Prepared::Edit { edit, expected } = prepare(
            Action::Angular,
            snapshot(),
            &inputs(),
            None,
            &ProjectTools {
                python: None,
                open_python: &Default::default(),
            },
            &AtomicBool::new(false),
        )
        .unwrap() else {
            panic!("Angular extraction should return a workspace edit")
        };
        let mut editor = Editor::default();
        editor.open(&root.join("home.html")).unwrap();
        fs::write(&parent, format!("// newer contents\n{script}")).unwrap();
        let result = Preview::prepare_checked(root.clone(), &editor, &edit, expected)
            .unwrap()
            .recv_timeout(Duration::from_secs(3))
            .unwrap();
        assert!(matches!(result, Err(error) if error.contains("source changed")));
        assert!(!root.join("item-card.component.ts").exists());

        let Prepared::Edit { edit, expected } = prepare(
            Action::Angular,
            snapshot(),
            &inputs(),
            None,
            &ProjectTools {
                python: None,
                open_python: &Default::default(),
            },
            &AtomicBool::new(false),
        )
        .unwrap() else {
            panic!("Angular extraction should return a workspace edit")
        };
        let preview = Preview::prepare_checked(root.clone(), &editor, &edit, expected)
            .unwrap()
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        preview.apply(&root, &mut editor).unwrap();
        assert!(
            editor
                .active_document()
                .unwrap()
                .text
                .contains("<app-item-card")
        );
        assert!(editor.documents().iter().any(|doc| {
            doc.path == root.join("item-card.component.html") && doc.text.trim() == FRAGMENT
        }));
        assert!(
            editor
                .documents()
                .iter()
                .any(|doc| doc.path == parent && doc.text.contains("imports: [ItemCardComponent]"))
        );
    }
}
