use crate::{
    editor::{Document, Syntax, TokenKind},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    collections::HashMap,
    io::{Read, Write},
    ops::Range,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

const MAX_RESULTS: usize = 240;
const MAX_TOKENS: usize = 200_000;
const MAX_EXPRESSION: usize = 2048;
const XML_RESULTS: usize = 128 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    StructuralSearch,
    StructuralReplace,
    JsonPath,
    XPath,
    FindXPath,
    GitDiff,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::StructuralSearch => "Search Structurally",
            Self::StructuralReplace => "Replace Structurally",
            Self::JsonPath => "Evaluate JSONPath Expression",
            Self::XPath => "Evaluate XPath",
            Self::FindXPath => "Find by XPath",
            Self::GitDiff => "Search in Changes",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::StructuralSearch | Self::StructuralReplace => "Pattern, e.g. print($value$)",
            Self::JsonPath => "JSONPath, e.g. $.items[*].name",
            Self::XPath | Self::FindXPath => "XPath, e.g. //note[@id='2']",
            Self::GitDiff => "Find changed lines",
        }
    }
}

pub(super) struct Query {
    kind: Kind,
    pub target: Option<(PathBuf, u64)>,
    text: Arc<str>,
    syntax: Syntax,
    expression: String,
    replacement: String,
    multiline: bool,
    focus: bool,
    result: Option<Result<SearchResult, String>>,
    pending: Option<Pending>,
}

struct SearchResult {
    matches: Vec<Match>,
    output: Option<String>,
    limited: bool,
}

struct Match {
    range: Range<usize>,
    label: String,
    replacement: Option<String>,
}

struct Pending {
    result: Receiver<Result<SearchResult, String>>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub(super) enum Response {
    Keep,
    Close,
    Select(Range<usize>),
    Apply(String),
}

impl Query {
    pub(super) fn document(kind: Kind, doc: &Document) -> Self {
        Self::new(
            kind,
            Some((doc.path.clone(), doc.revision)),
            Arc::from(doc.text.as_str()),
            Syntax::from_path(&doc.path),
        )
    }

    pub(super) fn diff(text: &str) -> Self {
        Self::new(Kind::GitDiff, None, Arc::from(text), Syntax::Plain)
    }

    fn new(kind: Kind, target: Option<(PathBuf, u64)>, text: Arc<str>, syntax: Syntax) -> Self {
        Self {
            kind,
            target,
            text,
            syntax,
            expression: String::new(),
            replacement: String::new(),
            multiline: false,
            focus: true,
            result: None,
            pending: None,
        }
    }

    pub(super) fn error(&mut self, message: String) {
        self.result = Some(Err(message));
    }

    fn start(&mut self, ctx: &egui::Context) {
        self.result = None;
        self.pending = None;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let text = Arc::clone(&self.text);
        let expression = self.expression.trim().to_owned();
        let replacement = (self.kind == Kind::StructuralReplace).then(|| self.replacement.clone());
        let kind = self.kind;
        let syntax = self.syntax;
        let multiline = self.multiline;
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let (sender, receiver) = mpsc::channel();
        match std::thread::Builder::new()
            .name("sill-source-query".into())
            .spawn(move || {
                let result = match kind {
                    Kind::StructuralSearch | Kind::StructuralReplace => structural(
                        &text,
                        syntax,
                        &expression,
                        replacement.as_deref(),
                        multiline,
                        &worker_cancel,
                    ),
                    Kind::JsonPath => evaluate_json_path(&text, &expression).map(output),
                    Kind::XPath => evaluate_xpath(&text, &expression, &worker_cancel).map(output),
                    Kind::FindXPath => locate_xpath(&text, &expression, &worker_cancel),
                    Kind::GitDiff => find_diff(&text, &expression),
                };
                let _ = sender.send(result);
                ctx.request_repaint_of(viewport);
            }) {
            Ok(_) => {
                self.pending = Some(Pending {
                    result: receiver,
                    cancel,
                })
            }
            Err(error) => self.result = Some(Err(error.to_string())),
        }
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context, current: bool) -> Response {
        if let Some(pending) = &self.pending {
            match pending.result.try_recv() {
                Ok(result) => {
                    self.result = Some(result);
                    self.pending = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.result = Some(Err("The query stopped. Try again.".into()));
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => (),
            }
        }
        let mut outcome = Response::Keep;
        let response = dialog::show(ctx, egui::Id::new("source query dialog"), 700.0, |ui| {
            if dialog::header(ui, self.kind.title()) {
                outcome = Response::Close;
            }
            if !current {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "The file changed. Reopen this action for the latest contents.",
                );
            }
            let input = ui.add(
                theme::text_field(&mut self.expression)
                    .desired_width(f32::INFINITY)
                    .hint_text(self.kind.hint())
                    .char_limit(MAX_EXPRESSION),
            );
            if std::mem::take(&mut self.focus) {
                input.request_focus();
            }
            let mut changed = input.changed();
            if self.kind == Kind::StructuralReplace {
                changed |= ui
                    .add(
                        theme::text_field(&mut self.replacement)
                            .hint_text("Replacement")
                            .desired_width(f32::INFINITY)
                            .char_limit(4096),
                    )
                    .changed();
            }
            if matches!(self.kind, Kind::StructuralSearch | Kind::StructuralReplace) {
                ui.label("Use $name$ to capture one token or a balanced group. Reusing the name requires the same text.");
                changed |= ui
                    .checkbox(&mut self.multiline, "Allow matches across lines")
                    .changed();
            }
            if changed {
                self.pending = None;
                self.result = None;
            }
            let ready = current && !self.expression.trim().is_empty();
            if theme::primary_action(
                ui,
                ready,
                if self.kind == Kind::StructuralReplace {
                    "Preview"
                } else {
                    "Search"
                },
            )
            .clicked()
                || ready
                    && input.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter))
            {
                self.start(ctx);
            }
            if self.pending.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    if ui.button("Cancel").clicked() {
                        self.pending = None;
                    }
                });
            }
            if let Some(result) = &self.result {
                match result {
                    Err(error) => {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    Ok(result) => {
                        let height = (ctx.content_rect().height() - 230.0).clamp(100.0, 360.0);
                        if let Some(text) = &result.output {
                            egui::ScrollArea::both().max_height(height).show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(text).monospace())
                                        .selectable(true),
                                );
                            });
                            if ui.button("Copy Result").clicked() {
                                ui.ctx().copy_text(text.clone());
                            }
                        } else {
                            ui.label(if result.limited {
                                format!("Showing the first {} results.", result.matches.len())
                            } else {
                                format!("{} results", result.matches.len())
                            });
                            egui::ScrollArea::vertical()
                                .max_height(height)
                                .show(ui, |ui| {
                                    for (index, hit) in result.matches.iter().enumerate() {
                                        ui.push_id(index, |ui| {
                                            let label = &hit.label;
                                            if self.target.is_some() {
                                                if ui
                                                    .add_enabled(
                                                        current,
                                                        egui::Button::new(label).wrap(),
                                                    )
                                                    .clicked()
                                                {
                                                    outcome = Response::Select(hit.range.clone());
                                                }
                                            } else {
                                                ui.add(egui::Label::new(label).selectable(true));
                                            }
                                            if let Some(replacement) = &hit.replacement {
                                                ui.monospace(replacement);
                                            }
                                        });
                                    }
                                });
                        }
                        if self.kind == Kind::StructuralReplace
                            && !result.matches.is_empty()
                            && theme::primary_action(
                                ui,
                                current && !result.limited,
                                "Apply All to Editor",
                            )
                            .clicked()
                        {
                            let size =
                                result
                                    .matches
                                    .iter()
                                    .fold(self.text.len() as i64, |size, hit| {
                                        size + hit.replacement.as_ref().map_or(0, |replacement| {
                                            replacement.len() as i64 - hit.range.len() as i64
                                        })
                                    });
                            if size <= crate::editor::MAX_FILE_BYTES as i64 {
                                let mut text = String::with_capacity(size as usize);
                                let mut from = 0;
                                for hit in &result.matches {
                                    if let Some(replacement) = &hit.replacement {
                                        text.push_str(&self.text[from..hit.range.start]);
                                        text.push_str(replacement);
                                        from = hit.range.end;
                                    }
                                }
                                text.push_str(&self.text[from..]);
                                outcome = Response::Apply(text);
                            } else {
                                ui.colored_label(
                                    ui.visuals().error_fg_color,
                                    "The replacement exceeds the editor file size limit.",
                                );
                            }
                        }
                    }
                }
            }
        });
        if response.should_close() && matches!(outcome, Response::Keep) {
            Response::Close
        } else {
            outcome
        }
    }
}

fn output(text: String) -> SearchResult {
    SearchResult {
        matches: Vec::new(),
        output: Some(text),
        limited: false,
    }
}

#[derive(Clone)]
enum Part {
    Literal(String),
    Hole(String),
}

fn parts(source: &str, syntax: Syntax) -> Result<Vec<Part>, String> {
    let mut tokens = Vec::new();
    let mut rest = source;
    while !rest.is_empty() {
        let start = rest.trim_start();
        if start.is_empty() {
            break;
        }
        if let Some((name, remainder)) = placeholder(start) {
            tokens.push(Part::Hole(name.to_owned()));
            rest = remainder;
        } else {
            let (len, _) = syntax.token(start);
            tokens.push(Part::Literal(start[..len].to_owned()));
            rest = &start[len..];
        }
    }
    if tokens.is_empty() {
        Err("Enter a nonempty pattern.".into())
    } else {
        Ok(tokens)
    }
}

fn placeholder(text: &str) -> Option<(&str, &str)> {
    let (name, rest) = text.strip_prefix('$')?.split_once('$')?;
    (!name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|byte| byte == b'_' || byte.is_ascii_alphanumeric()))
    .then_some((name, rest))
}

fn source_tokens(
    source: &str,
    syntax: Syntax,
    cancel: &AtomicBool,
) -> Result<Vec<Range<usize>>, String> {
    let mut tokens = Vec::new();
    let mut offset = 0;
    while offset < source.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Search cancelled.".into());
        }
        let trimmed = source[offset..].trim_start();
        offset = source.len() - trimmed.len();
        if trimmed.is_empty() {
            break;
        }
        let (len, kind) = syntax.token(trimmed);
        if kind != TokenKind::Comment {
            tokens.push(offset..offset + len);
        }
        if tokens.len() > MAX_TOKENS {
            return Err("The file contains too many tokens for a structural search.".into());
        }
        offset += len;
    }
    Ok(tokens)
}

fn structural(
    source: &str,
    syntax: Syntax,
    expression: &str,
    replacement: Option<&str>,
    multiline: bool,
    cancel: &AtomicBool,
) -> Result<SearchResult, String> {
    let pattern = parts(expression, syntax)?;
    let tokens = source_tokens(source, syntax, cancel)?;
    let mut group_ends = vec![None; tokens.len()];
    let mut stack = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        match &source[token.clone()] {
            "(" => stack.push((index, ")")),
            "{" => stack.push((index, "}")),
            "[" => stack.push((index, "]")),
            delim @ (")" | "}" | "]") => {
                if let Some((open, close)) = stack.pop() {
                    if close == delim {
                        group_ends[open] = Some(index + 1);
                    } else {
                        stack.clear();
                    }
                }
            }
            _ => (),
        }
    }
    let mut hits = Vec::new();
    let mut start = 0;
    let mut limited = false;
    let mut preview_bytes = 0;
    while start < tokens.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Search cancelled.".into());
        }
        let mut cursor = start;
        let mut captures = HashMap::new();
        let matched = pattern.iter().all(|part| {
            let Some(token) = tokens.get(cursor) else {
                return false;
            };
            match part {
                Part::Literal(value) if source[token.clone()] == *value => {
                    cursor += 1;
                    true
                }
                Part::Literal(_) => false,
                Part::Hole(name) => {
                    let end = group_ends[cursor].unwrap_or(cursor + 1);
                    let captured = &source[token.start..tokens[end - 1].end];
                    if let Some(existing) = captures.insert(name.as_str(), captured)
                        && existing != captured
                    {
                        return false;
                    }
                    cursor = end;
                    true
                }
            }
        });
        if matched {
            let range = tokens[start].start..tokens[cursor - 1].end;
            if multiline || !source[range.clone()].contains('\n') {
                if hits.len() == MAX_RESULTS {
                    limited = true;
                    break;
                }
                let replacement = replacement
                    .map(|replacement| captured_replacement(replacement, &captures))
                    .transpose()?;
                preview_bytes += replacement.as_ref().map_or(0, String::len);
                if preview_bytes > crate::editor::MAX_FILE_BYTES {
                    return Err("The replacement preview is too large. Narrow the pattern or shorten the replacement.".into());
                }
                hits.push(Match {
                    label: abbreviated(&source[range.clone()]),
                    range,
                    replacement,
                });
                start = cursor;
                continue;
            }
        }
        start += 1;
    }
    Ok(SearchResult {
        matches: hits,
        output: None,
        limited,
    })
}

fn captured_replacement(source: &str, captures: &HashMap<&str, &str>) -> Result<String, String> {
    let mut value = String::new();
    let mut rest = source;
    while let Some(at) = rest.find('$') {
        value.push_str(&rest[..at]);
        let Some((name, remainder)) = placeholder(&rest[at..]) else {
            value.push('$');
            rest = &rest[at + 1..];
            continue;
        };
        let captured = captures
            .get(name)
            .ok_or_else(|| format!("Unknown pattern variable: {name}."))?;
        if value.len() + captured.len() > crate::editor::MAX_FILE_BYTES {
            return Err("A replacement would exceed the editor file size limit.".into());
        }
        value.push_str(captured);
        rest = remainder;
    }
    value.push_str(rest);
    Ok(value)
}

fn abbreviated(text: &str) -> String {
    let mut chars = text.chars();
    let mut label: String = chars.by_ref().take(240).collect();
    if chars.next().is_some() {
        label.push('…');
    }
    label
}

fn find_diff(text: &str, query: &str) -> Result<SearchResult, String> {
    let needle = query.to_lowercase();
    let has_hunks = text.lines().any(|line| line.starts_with("@@"));
    let mut section = String::new();
    let mut results = Vec::new();
    let mut limited = false;
    for line in text.lines() {
        if line.starts_with("@@") {
            section = abbreviated(line);
        }
        if (!has_hunks || !section.is_empty())
            && line.starts_with(['+', '-'])
            && line.to_lowercase().contains(&needle)
        {
            if results.len() == MAX_RESULTS {
                limited = true;
                break;
            }
            results.push(Match {
                range: 0..0,
                label: format!("{section}\n{}", abbreviated(line)),
                replacement: None,
            });
        }
    }
    Ok(SearchResult {
        matches: results,
        output: None,
        limited,
    })
}

enum JsonStep {
    Key(String),
    Index(i64),
    Wildcard,
    Recursive(String),
}

fn evaluate_json_path(source: &str, path: &str) -> Result<String, String> {
    let json: serde_json::Value =
        serde_json::from_str(source).map_err(|error| error.to_string())?;
    let steps = json_steps(path)?;
    let mut nodes = vec![&json];
    for step in &steps {
        let mut found = Vec::new();
        for node in nodes {
            match step {
                JsonStep::Key(name) => found.extend(node.get(name)),
                JsonStep::Index(index) => {
                    if let Some(array) = node.as_array() {
                        let index = if *index < 0 {
                            array.len() as i64 + *index
                        } else {
                            *index
                        };
                        if let Ok(index) = usize::try_from(index) {
                            found.extend(array.get(index));
                        }
                    }
                }
                JsonStep::Wildcard => {
                    if let Some(array) = node.as_array() {
                        found.extend(array.iter().take(MAX_RESULTS + 1));
                    }
                    if let Some(map) = node.as_object() {
                        found.extend(map.values().take(MAX_RESULTS + 1));
                    }
                }
                JsonStep::Recursive(name) => recursive_keys(node, name, &mut found),
            }
            if found.len() > MAX_RESULTS {
                return Err("Too many results. Narrow the JSONPath expression.".into());
            }
        }
        nodes = found;
    }
    let mut output = BoundedOutput::default();
    serde_json::to_writer_pretty(&mut output, &nodes).map_err(|error| error.to_string())?;
    String::from_utf8(output.0).map_err(|error| error.to_string())
}

#[derive(Default)]
struct BoundedOutput(Vec<u8>);

impl Write for BoundedOutput {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if data.len() > crate::editor::MAX_FILE_BYTES.saturating_sub(self.0.len()) {
            return Err(std::io::Error::other("The result is too large to display."));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn recursive_keys<'a>(
    node: &'a serde_json::Value,
    name: &str,
    found: &mut Vec<&'a serde_json::Value>,
) {
    if found.len() > MAX_RESULTS {
        return;
    }
    match node {
        serde_json::Value::Object(map) => {
            if let Some(value) = map.get(name) {
                found.push(value);
            }
            for child in map.values() {
                recursive_keys(child, name, found);
                if found.len() > MAX_RESULTS {
                    break;
                }
            }
        }
        serde_json::Value::Array(items) => {
            for child in items {
                recursive_keys(child, name, found);
                if found.len() > MAX_RESULTS {
                    break;
                }
            }
        }
        _ => (),
    }
}

fn json_steps(path: &str) -> Result<Vec<JsonStep>, String> {
    let problem =
        || "Use JSONPath selectors such as .name, [0], [*], ['key'], or ..name.".to_owned();
    let mut rest = path
        .strip_prefix('$')
        .ok_or("Start the JSONPath expression with $.")?;
    let mut steps = Vec::new();
    while !rest.is_empty() {
        if steps.len() >= 48 {
            return Err("The JSONPath expression is too deep.".into());
        }
        if let Some(text) = rest.strip_prefix('.') {
            let recurse = text.starts_with('.');
            let text = text.strip_prefix('.').unwrap_or(text);
            let name_len = text.find(['.', '[']).unwrap_or(text.len());
            let name = &text[..name_len];
            if name.is_empty() || name.contains(|ch: char| ch.is_whitespace() || ch == ']') {
                return Err(problem());
            }
            steps.push(if recurse {
                JsonStep::Recursive(name.to_owned())
            } else if name == "*" {
                JsonStep::Wildcard
            } else {
                JsonStep::Key(name.to_owned())
            });
            rest = &text[name_len..];
        } else if let Some(text) = rest.strip_prefix('[') {
            let text = text.trim_start();
            if let Some(quote) = text.chars().next().filter(|ch| matches!(ch, '\'' | '"')) {
                let mut key = String::new();
                let mut escaped = false;
                let mut closing = None;
                for (offset, ch) in text[1..].char_indices() {
                    if escaped {
                        key.push(ch);
                        escaped = false;
                    } else if ch == quote {
                        closing = Some(offset + 2);
                        break;
                    } else if ch == '\\' {
                        escaped = true;
                    } else {
                        key.push(ch);
                    }
                }
                rest = text[closing.ok_or_else(problem)?..]
                    .trim_start()
                    .strip_prefix(']')
                    .ok_or_else(problem)?;
                steps.push(JsonStep::Key(key));
            } else {
                let (selector, after) = text.split_once(']').ok_or_else(problem)?;
                let selector = selector.trim();
                steps.push(if selector == "*" {
                    JsonStep::Wildcard
                } else {
                    JsonStep::Index(selector.parse().map_err(|_| problem())?)
                });
                rest = after;
            }
        } else {
            return Err(problem());
        }
    }
    Ok(steps)
}

pub(super) fn json_pointer(source: &str, caret: usize) -> Result<String, String> {
    serde_json::from_str::<serde_json::Value>(source).map_err(|error| error.to_string())?;
    let mut at = 0;
    let mut path = String::new();
    let mut output = String::new();
    pointer_at(source, &mut at, caret, &mut path, &mut output);
    Ok(output)
}

fn pointer_at(source: &str, at: &mut usize, caret: usize, path: &mut String, output: &mut String) {
    skip_space(source, at);
    let start = *at;
    // The full document was validated before walking its source spans.
    match source.as_bytes()[*at] {
        b'{' => {
            *at += 1;
            skip_space(source, at);
            while source.as_bytes()[*at] != b'}' {
                let key_start = *at;
                let key = json_string_span(source, at);
                let name: String = serde_json::from_str(key).unwrap_or_default();
                let mark = path.len();
                path.push('/');
                path.push_str(&name.replace('~', "~0").replace('/', "~1"));
                if (key_start..*at).contains(&caret) {
                    output.clone_from(path);
                }
                skip_space(source, at);
                *at += 1;
                pointer_at(source, at, caret, path, output);
                path.truncate(mark);
                skip_space(source, at);
                if source.as_bytes()[*at] != b',' {
                    break;
                }
                *at += 1;
                skip_space(source, at);
            }
            *at += 1;
        }
        b'[' => {
            *at += 1;
            skip_space(source, at);
            let mut index = 0;
            while source.as_bytes()[*at] != b']' {
                let mark = path.len();
                path.push('/');
                path.push_str(&index.to_string());
                pointer_at(source, at, caret, path, output);
                path.truncate(mark);
                index += 1;
                skip_space(source, at);
                if source.as_bytes()[*at] != b',' {
                    break;
                }
                *at += 1;
                skip_space(source, at);
            }
            *at += 1;
        }
        b'"' => {
            json_string_span(source, at);
        }
        _ => {
            while let Some(&byte) = source.as_bytes().get(*at) {
                if byte.is_ascii_whitespace() || matches!(byte, b',' | b'}' | b']') {
                    break;
                }
                *at += 1;
            }
        }
    }
    if (start..*at).contains(&caret) && !output.starts_with(&format!("{path}/")) {
        output.clone_from(path);
    }
}

fn json_string_span<'a>(source: &'a str, at: &mut usize) -> &'a str {
    let start = *at;
    *at += 1;
    while source.as_bytes()[*at] != b'"' {
        if source.as_bytes()[*at] == b'\\' {
            *at += 1;
        }
        *at += 1;
    }
    *at += 1;
    &source[start..*at]
}

fn skip_space(source: &str, at: &mut usize) {
    while source
        .as_bytes()
        .get(*at)
        .is_some_and(u8::is_ascii_whitespace)
    {
        *at += 1;
    }
}

const LOCATE_XML: &str = include_str!("locate_xml.py");

fn safe_xml(source: &str) -> Result<(), String> {
    if source.contains("<!DOCTYPE") || source.contains("<!ENTITY") {
        return Err("Remove DTD declarations before evaluating this XML document.".into());
    }
    Ok(())
}

pub(super) fn unique_xpath(source: &str, caret: usize) -> Result<String, String> {
    use quick_xml::{Reader, events::Event};
    use std::fmt::Write as _;

    safe_xml(source)?;
    let mut reader = Reader::from_str(source);
    let mut steps = Vec::new();
    let mut child_counts = vec![HashMap::<String, usize>::new()];
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|error| error.to_string())?;
        let end = reader.buffer_position() as usize;
        let inside = start <= caret && caret < end;
        match event {
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                let qualified = tag.name();
                let name =
                    std::str::from_utf8(qualified.as_ref()).map_err(|error| error.to_string())?;
                let Some(counts) = child_counts.last_mut() else {
                    break;
                };
                let count = counts
                    .entry(name.to_owned())
                    .and_modify(|count| *count += 1)
                    .or_insert(1);
                let step = format!("*[name()='{name}'][{count}]");
                if inside || matches!(event, Event::Start(_)) {
                    steps.push(step);
                    child_counts.push(HashMap::new());
                }
            }
            Event::End(_) if !inside => {
                steps.pop();
                child_counts.pop();
            }
            Event::Eof => break,
            _ => (),
        }
        if inside {
            if steps.is_empty() {
                break;
            }
            let mut xpath = String::new();
            for step in &steps {
                write!(xpath, "/{step}").map_err(|error| error.to_string())?;
            }
            return Ok(xpath);
        }
    }
    Err("Place the caret inside an XML element.".into())
}

fn evaluate_xpath(source: &str, expression: &str, cancel: &AtomicBool) -> Result<String, String> {
    safe_xml(source)?;
    let mut command = Command::new("xmllint");
    #[cfg(target_os = "macos")]
    crate::runner::add_macos_tool_paths(&mut command);
    command.args(["--nonet", "--xpath", expression, "-"]);
    run_query(command, source, cancel)
}

fn locate_xpath(
    source: &str,
    expression: &str,
    cancel: &AtomicBool,
) -> Result<SearchResult, String> {
    safe_xml(source)?;
    let mut command = Command::new("python3");
    #[cfg(target_os = "macos")]
    crate::runner::add_macos_tool_paths(&mut command);
    command.args(["-I", "-c", LOCATE_XML, expression]);
    let response = run_query(command, source, cancel)?;
    let positions: Vec<(usize, usize)> =
        serde_json::from_str(&response).map_err(|error| error.to_string())?;
    let limited = positions.len() > MAX_RESULTS;
    let matches = positions
        .into_iter()
        .take(MAX_RESULTS)
        .filter_map(|(start, end)| {
            let range = start..end;
            source.get(range.clone()).map(|snippet| Match {
                range,
                label: abbreviated(snippet),
                replacement: None,
            })
        })
        .collect();
    Ok(SearchResult {
        matches,
        output: None,
        limited,
    })
}

fn run_query(mut command: Command, source: &str, cancel: &AtomicBool) -> Result<String, String> {
    let mut file = tempfile::tempfile().map_err(|error| error.to_string())?;
    file.write_all(source.as_bytes())
        .map_err(|error| error.to_string())?;
    use std::io::Seek;
    file.rewind().map_err(|error| error.to_string())?;
    let mut child = command
        .stdin(Stdio::from(file))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Couldn’t start the query tool. {error}"))?;
    let stdout = child.stdout.take().ok_or("Couldn’t read query output.")?;
    let stderr = child.stderr.take().ok_or("Couldn’t read query errors.")?;
    let read = |mut pipe: Box<dyn Read + Send>| {
        let mut bytes = Vec::new();
        pipe.by_ref()
            .take(XML_RESULTS as u64 + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    };
    let stdout = std::thread::spawn(move || read(Box::new(stdout)));
    let stderr = std::thread::spawn(move || read(Box::new(stderr)));
    let deadline = Instant::now() + Duration::from_secs(8);
    let status = loop {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("The XML query was cancelled or timed out.".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(12)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.to_string());
            }
        }
    };
    let bytes = stdout
        .join()
        .map_err(|_| "The query output reader stopped.")?
        .map_err(|error| error.to_string())?;
    let errors = stderr
        .join()
        .map_err(|_| "The query error reader stopped.")?
        .map_err(|error| error.to_string())?;
    if bytes.len() > XML_RESULTS || errors.len() > XML_RESULTS {
        return Err("The XML query result exceeded the display limit.".into());
    }
    if status.success() {
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        let message = String::from_utf8_lossy(&errors).trim().to_owned();
        Err(if message.is_empty() {
            format!("XML query failed with {status}.")
        } else {
            message
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structural_search_ignores_whitespace_and_replaces_bound_variables() -> Result<(), String> {
        let source = "let second = pair(  x, x );\nlet empty = pair(y,x);";
        let result = structural(
            source,
            Syntax::Rust,
            "pair($value$, $value$)",
            Some("same($value$)"),
            false,
            &false.into(),
        )?;
        assert_eq!(result.matches.len(), 1);
        assert_eq!(&source[result.matches[0].range.clone()], "pair(  x, x )");
        assert_eq!(result.matches[0].replacement.as_deref(), Some("same(x)"));
        Ok(())
    }

    #[test]
    fn json_paths_and_pointers_use_source_locations_and_escaped_keys() -> Result<(), String> {
        let source = r#"{"a/b~": [{"name": "first"}, {"name": "second"}]}"#;
        assert_eq!(
            json_pointer(source, source.find("second").unwrap())?,
            "/a~1b~0/1/name"
        );
        assert_eq!(json_pointer(source, source.find("b~").unwrap())?, "/a~1b~0");
        assert_eq!(
            evaluate_json_path(source, "$['a/b~'][-1].name")?,
            "[\n  \"second\"\n]"
        );
        assert_eq!(
            evaluate_json_path(source, "$..name")?,
            "[\n  \"first\",\n  \"second\"\n]"
        );
        assert!(safe_xml("<!DOCTYPE node><node/>").is_err());
        Ok(())
    }

    #[test]
    fn unique_xpath_counts_only_siblings_of_the_same_name() -> Result<(), String> {
        let source = "<root><entry>first</entry><different/><entry>second</entry></root>";
        let path = unique_xpath(source, source.find("second").unwrap())?;
        assert_eq!(path, "/*[name()='root'][1]/*[name()='entry'][2]");
        Ok(())
    }
}
