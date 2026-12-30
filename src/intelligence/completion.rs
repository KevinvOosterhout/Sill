use super::{
    Action, Document, Editor, Intelligence, Request, RequestKind, Target, TextEdit,
    completion_prefix, completion_word, documentation, popup_position, word_span,
};
use crate::tool_window::{ROW_HEIGHT, RowDetail, labeled_row};
use crate::{editor::Syntax, lsp::Span};
use eframe::egui;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use std::{collections::HashMap, ops::Range, sync::LazyLock};

const AUTO_DELAY: Duration = Duration::from_millis(210);
const REFRESH_DELAY: Duration = Duration::from_millis(55);
const NEARBY_BYTES: usize = 8 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Acceptance {
    Insert,
    Replace,
}

pub(super) struct Completion {
    pub(super) target: Target,
    pub(super) server: Option<String>,
    pub(super) items: Vec<Value>,
    pub(super) selected: usize,
    scroll_selected: bool,
}

impl Intelligence {
    pub(crate) fn toggle_import_popups(&mut self) {
        self.show_import_popups = !self.show_import_popups;
        self.dismiss_completion();
        self.tell(if self.show_import_popups {
            "Automatic import suggestions are shown while typing.".into()
        } else {
            "Automatic suggestions with import edits are hidden while typing.".into()
        });
    }

    pub(crate) fn toggle_command_completion(&mut self) {
        self.command_completion = !self.command_completion;
        self.dismiss_completion();
        self.tell(if self.command_completion {
            "Contextual code actions will appear in the completion popup.".into()
        } else {
            "Command completion is disabled.".into()
        });
    }

    pub(super) fn request_contextual_completion(
        &mut self,
        server: &str,
        target: &Target,
        editor: &Editor,
    ) {
        if !self.client.supported(server, "codeActionProvider") {
            return;
        }
        let Some(document) = target.document(editor) else {
            return;
        };
        let range = word_span(document, target.selection);
        let diagnostics = self
            .client
            .diagnostics()
            .filter(|(path, diagnostic)| {
                path == &target.path
                    && serde_json::from_value::<Span>(diagnostic["range"].clone()).is_ok_and(
                        |span| {
                            span.start.line <= range.end.line && span.end.line >= range.start.line
                        },
                    )
            })
            .take(40)
            .map(|(_, diagnostic)| diagnostic)
            .collect::<Vec<_>>();
        let params = json!({
            "textDocument": target.params()["textDocument"], "range": range,
            "context": {"triggerKind": 1, "diagnostics": diagnostics}
        });
        self.request(
            server.to_owned(),
            "textDocument/codeAction",
            params,
            target.clone(),
            RequestKind::CompletionCommands,
            editor.revision,
        );
    }

    pub(super) fn receive_contextual_completion(
        &mut self,
        server: String,
        target: Target,
        revision: u64,
        result: &Value,
    ) {
        let items: Vec<_> = result
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|action| {
                if !action["disabled"].is_null() {
                    return None;
                }
                let title = action["title"].as_str()?;
                Some(json!({
                    "label": title,
                    "detail": "Code action",
                    "sillCommand": { "server": server, "revision": revision, "action": action }
                }))
            })
            .take(20)
            .collect();
        if !items.is_empty() {
            self.contextual_completion = Some((target.clone(), items));
            self.attach_contextual_completion(&target);
        }
    }

    fn attach_contextual_completion(&mut self, target: &Target) {
        let Some((current, items)) = &self.contextual_completion else {
            return;
        };
        if current != target {
            return;
        }
        let completion = self.completion.get_or_insert_with(|| Completion {
            target: current.clone(),
            server: None,
            items: Vec::new(),
            selected: 0,
            scroll_selected: true,
        });
        if completion.target != *target {
            return;
        }
        completion
            .items
            .retain(|item| item.get("sillCommand").is_none());
        completion.items.extend(items.iter().cloned());
        completion.selected = completion
            .selected
            .min(completion.items.len().saturating_sub(1));
    }

    pub(super) fn dismiss_completion(&mut self) {
        self.completion = None;
        self.contextual_completion = None;
        self.auto_complete = None;
        self.pending.retain(|(server, id), request| {
            let completion = matches!(
                request.kind,
                RequestKind::Complete { .. }
                    | RequestKind::TypeMatchingCompletion(_)
                    | RequestKind::CompletionCommands
                    | RequestKind::Insert(..)
            );
            if completion {
                self.client.cancel(server, *id);
            }
            !completion
        });
    }

    pub(crate) fn completion_keys(&mut self, ctx: &egui::Context, editor: &mut Editor) {
        if self.rename.is_some() || editor.multiple_cursors() {
            self.dismiss_completion();
            return;
        }
        if !editor.active_document().is_some_and(|doc| doc.focused) {
            return;
        }
        if self
            .completion
            .as_ref()
            .is_some_and(|completion| !completion.target.matches_caret(editor))
        {
            self.completion = None;
        }
        let active = self.completion.is_some()
            || self.auto_complete.is_some()
            || self.pending.values().any(|request| {
                matches!(
                    request.kind,
                    RequestKind::Complete { .. }
                        | RequestKind::TypeMatchingCompletion(_)
                        | RequestKind::CompletionCommands
                        | RequestKind::Insert(..)
                )
            });
        if !active {
            return;
        }

        let mut dismissed = false;
        let mut acceptance = None;
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                let egui::Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } = event
                else {
                    return true;
                };
                if modifiers.any() {
                    return true;
                }
                if *key == egui::Key::Escape {
                    dismissed = true;
                    return false;
                }
                let Some(completion) = &mut self.completion else {
                    return true;
                };
                match key {
                    egui::Key::ArrowDown => {
                        completion.selected =
                            (completion.selected + 1).min(completion.items.len() - 1);
                        completion.scroll_selected = true;
                    }
                    egui::Key::ArrowUp => {
                        completion.selected = completion.selected.saturating_sub(1);
                        completion.scroll_selected = true;
                    }
                    egui::Key::Enter => acceptance = Some(Acceptance::Insert),
                    egui::Key::Tab => acceptance = Some(Acceptance::Replace),
                    _ => return true,
                }
                false
            });
        });
        if dismissed {
            self.dismiss_completion();
            editor.focus();
        } else if let Some(acceptance) = acceptance
            && let Some(completion) = self.completion.take()
        {
            self.choose_completion(completion, acceptance, editor);
        }
    }

    pub(super) fn update_completion(
        &mut self,
        editor: &Editor,
        ctx: &egui::Context,
        target: &Target,
        changed: bool,
    ) {
        let doc = editor.active_document().expect("active document");
        let showing = self.completion.is_some();
        let pointer_on_popup = showing
            && ctx
                .pointer_interact_pos()
                .is_some_and(|pos| ctx.layer_id_at(pos) == Some(popup_layer()));
        if !doc.focused && !pointer_on_popup {
            self.dismiss_completion();
            return;
        }
        if self
            .completion
            .as_ref()
            .is_some_and(|completion| completion.target != *target)
        {
            self.completion = None;
        }
        let typed = changed
            && doc.focused
            && target.selection.start == target.selection.end
            && ctx.input(|input| {
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Text(_) | egui::Event::Ime(egui::ImeEvent::Commit(_))
                    )
                }) || showing && input.key_pressed(egui::Key::Backspace)
            });
        if typed
            && let Some(byte) = target.selection.end.offset(&doc.text)
            && doc.text[..byte].chars().next_back().is_some_and(|ch| {
                completion_word(doc, ch)
                    || self.server_key(target).is_some_and(|server| {
                        self.client.completion_trigger(&server, ch)
                            || self.client.companion(&server).is_some_and(|companion| {
                                self.client.completion_trigger(companion, ch)
                            })
                    })
            })
        {
            let delay = if showing { REFRESH_DELAY } else { AUTO_DELAY };
            self.auto_complete = Some((target.clone(), Instant::now() + delay));
        }
        if let Some((waiting, deadline)) = &self.auto_complete {
            if !doc.focused || waiting != target {
                self.auto_complete = None;
            } else if let Some(delay) = deadline.checked_duration_since(Instant::now()) {
                ctx.request_repaint_after(delay);
            } else {
                self.auto_complete = None;
                self.send_action(Action::Complete, target.clone(), true, editor);
            }
        }
    }

    pub(super) fn complete_from_server(
        &mut self,
        server: String,
        target: Target,
        response: &Value,
        automatic: bool,
        editor: &Editor,
    ) {
        let Some(doc) = target.document(editor) else {
            return;
        };
        let prefix = if target.selection.start == target.selection.end
            && let Some(caret) = target.selection.end.offset(&doc.text)
        {
            completion_prefix(doc, caret).to_lowercase()
        } else {
            String::new()
        };
        let items = ranked_items_where(response, &prefix, server == "css", |item| {
            !automatic || self.show_import_popups || !adds_import(item)
        });
        let mut items =
            merge_fixture_completions(self.pytest_fixtures.completion(&target, doc, editor), items);
        let expected = expected_type(doc);
        items.sort_by_cached_key(|item| {
            let detail = item["detail"].as_str().unwrap_or_default();
            let typed = expected
                .as_ref()
                .is_some_and(|ty| matching_type(ty, detail));
            let used = self
                .recent_choices
                .iter()
                .position(|key| key == &choice_key(item))
                .unwrap_or(32);
            (!typed, used, adds_import(item))
        });
        if let Some(item) = postfix(doc, target.selection) {
            items.insert(0, item)
        }
        if items.is_empty() {
            self.complete_from_buffer(target, automatic, editor);
        } else {
            self.completion = Some(Completion {
                target: target.clone(),
                server: Some(server),
                items,
                selected: 0,
                scroll_selected: true,
            });
            self.attach_contextual_completion(&target);
        }
    }

    pub(super) fn complete_from_buffer(
        &mut self,
        target: Target,
        automatic: bool,
        editor: &Editor,
    ) {
        let Some(doc) = target.document(editor) else {
            return;
        };
        let mut items = merge_fixture_completions(
            self.pytest_fixtures.completion(&target, doc, editor),
            buffer_items(doc, target.selection, automatic),
        );
        if let Some(item) = postfix(doc, target.selection) {
            items.insert(0, item)
        }
        if items.is_empty() {
            if !automatic {
                self.tell("No completions available".into());
            }
        } else {
            self.completion = Some(Completion {
                target: target.clone(),
                server: None,
                items,
                selected: 0,
                scroll_selected: true,
            });
        }
        self.attach_contextual_completion(&target);
    }

    pub(super) fn complete_by_type(
        &mut self,
        server: String,
        target: Target,
        response: &Value,
        expected: &str,
        editor: &Editor,
    ) {
        let Some(doc) = target.document(editor) else {
            return;
        };
        let Some(caret) = target.selection.end.offset(&doc.text) else {
            return;
        };
        let prefix = completion_prefix(doc, caret).to_lowercase();
        let items = ranked_items_where(response, &prefix, false, |item| {
            [
                item["labelDetails"]["description"].as_str(),
                item["detail"].as_str(),
            ]
            .into_iter()
            .flatten()
            .any(|description| matching_type(expected, description))
        });
        if items.is_empty() {
            self.tell(format!(
                "No completion items with type {expected} were reported."
            ));
        } else {
            self.completion = Some(Completion {
                target,
                server: Some(server),
                items,
                selected: 0,
                scroll_selected: true,
            });
        }
    }

    pub(super) fn choose_completion(
        &mut self,
        completion: Completion,
        acceptance: Acceptance,
        editor: &mut Editor,
    ) {
        if !completion.target.matches_caret(editor) {
            return;
        }
        let Some(item) = completion.items.get(completion.selected) else {
            return;
        };
        self.dismiss_completion();
        editor.focus();
        if let Some(command) = item.get("sillCommand") {
            if command["revision"].as_u64() == Some(editor.revision)
                && let Some(server) = command["server"].as_str()
            {
                self.submit_code_action(
                    completion.target,
                    server.to_owned(),
                    command["action"].clone(),
                    true,
                    editor,
                );
            } else {
                self.tell("The workspace changed. Request command completion again.".into());
            }
            return;
        }
        if item.get("sillPostfix").is_none()
            && let Some(server) = completion.server
            && self.client.completion_resolve(&server)
            && self.queue(
                server,
                "completionItem/resolve",
                item.clone(),
                Request {
                    target: completion.target.clone(),
                    kind: RequestKind::Insert(item.clone(), acceptance),
                    revision: editor.revision,
                    fallback: None,
                },
            )
        {
            return;
        }
        self.insert(&completion.target, item, acceptance, editor);
    }

    pub(super) fn insert(
        &mut self,
        target: &Target,
        item: &Value,
        acceptance: Acceptance,
        editor: &mut Editor,
    ) {
        let Some(doc) = target.document(editor) else {
            return;
        };
        let Some(mut edit) = main_edit(doc, target.selection, item, acceptance) else {
            self.tell("Language server returned an invalid completion edit".into());
            return;
        };
        let additional = match item.get("additionalTextEdits") {
            Some(edits) if !edits.is_null() => {
                match serde_json::from_value::<Vec<TextEdit>>(edits.clone()) {
                    Ok(edits) => edits,
                    Err(_) => {
                        self.tell("Language server returned invalid import edits".into());
                        return;
                    }
                }
            }
            _ => Vec::new(),
        };
        let (stops, final_offset) = if item["insertTextFormat"] == 2 {
            let Some(snippet) = expand_snippet(&edit.new_text) else {
                self.tell("This completion uses an unsupported snippet placeholder.".into());
                return;
            };
            edit.new_text = snippet.text;
            (snippet.stops, snippet.final_offset)
        } else {
            (Vec::new(), None)
        };
        if let Err(error) =
            editor.apply_completion_with_stops(edit, additional, stops, final_offset)
        {
            self.tell(error.to_string());
        } else {
            let key = choice_key(item);
            self.recent_choices.retain(|entry| *entry != key);
            self.recent_choices.push_front(key);
            self.recent_choices.truncate(32);
        }
    }

    pub(super) fn completion_area(&mut self, ctx: &egui::Context, editor: &mut Editor) {
        let Some(completion) = &mut self.completion else {
            return;
        };
        let Some(doc) = completion.target.document(editor) else {
            return;
        };
        let width = ctx.content_rect().width().clamp(1.0, 382.0);
        let selected = completion.items.get(completion.selected);
        let docs = if ctx.content_rect().width() >= 700. {
            selected
                .map(|item| documentation(&item["documentation"]))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let details = selected
            .and_then(|item| item["detail"].as_str())
            .unwrap_or_default();
        let show_docs =
            !docs.is_empty() || ctx.content_rect().width() >= 700. && !details.is_empty();
        let extra = if show_docs {
            (ctx.content_rect().width() - width - 18.).min(320.)
        } else {
            0.
        };
        let row_height = ROW_HEIGHT + ctx.style().spacing.item_spacing.y;
        let height = if show_docs {
            225.
        } else {
            (completion.items.len() as f32 * row_height + 16.0).min(225.0)
        };
        let position = popup_position(ctx, doc.caret_anchor, width + extra, height);
        let mut chosen = false;
        let layer = popup_layer();
        egui::Area::new(layer.id)
            .order(layer.order)
            .fixed_pos(position)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(ui.visuals().extreme_bg_color)
                    .show(ui, |ui| {
                        ui.set_width((width + extra - 16.0).max(1.0));
                        ui.horizontal_top(|ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2((width - 16.).max(1.), height - 16.),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    egui::ScrollArea::vertical()
                                        .id_salt("completion-list")
                                        .max_height(height - 16.0)
                                        .show(ui, |ui| {
                                            for (index, item) in completion.items.iter().enumerate()
                                            {
                                                let label =
                                                    item["label"].as_str().unwrap_or_default();
                                                let detail = item["labelDetails"]["description"]
                                                    .as_str()
                                                    .or_else(|| item["detail"].as_str())
                                                    .or_else(|| {
                                                        completion
                                                            .server
                                                            .is_none()
                                                            .then_some("In this file")
                                                    });
                                                let row = labeled_row(
                                                    ui,
                                                    index,
                                                    label,
                                                    index == completion.selected,
                                                    None,
                                                    detail.map(RowDetail::Trailing),
                                                );
                                                if index == completion.selected
                                                    && std::mem::take(
                                                        &mut completion.scroll_selected,
                                                    )
                                                {
                                                    row.scroll_to_me(None);
                                                }
                                                if !show_docs && row.hovered() {
                                                    let docs =
                                                        documentation(&item["documentation"]);
                                                    if !docs.is_empty() {
                                                        row.clone().on_hover_text(docs);
                                                    }
                                                }
                                                if row.clicked() {
                                                    completion.selected = index;
                                                    chosen = true;
                                                }
                                            }
                                        });
                                },
                            );
                            if show_docs {
                                ui.separator();
                                egui::ScrollArea::vertical()
                                    .id_salt("completion-documentation")
                                    .max_height(height - 16.)
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        if !details.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(details)
                                                        .monospace()
                                                        .strong(),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        super::documentation_ui(
                                            ui,
                                            &docs.chars().take(5000).collect::<String>(),
                                            false,
                                        );
                                    });
                            }
                        });
                    });
            });
        if chosen && let Some(completion) = self.completion.take() {
            self.choose_completion(completion, Acceptance::Insert, editor);
        }
    }
}

fn choice_key(item: &Value) -> String {
    format!(
        "{} · {}",
        item["label"].as_str().unwrap_or_default(),
        item["labelDetails"]["description"]
            .as_str()
            .or_else(|| item["detail"].as_str())
            .unwrap_or_default()
    )
}

fn postfix(doc: &Document, selection: Span) -> Option<Value> {
    if selection.start != selection.end {
        return None;
    }
    let end = selection.end.offset(&doc.text)?;
    let line = doc.text[..end].rsplit('\n').next()?;
    if line.len() > 512 || !doc.text[end..].split('\n').next()?.trim().is_empty() {
        return None;
    }
    let input = line.trim_start();
    let indent = &line[..line.len() - input.len()];
    let (expr, action) = input.rsplit_once('.')?;
    if !expr.split('.').all(|part| {
        part.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_alphanumeric() || c == '_')
    }) {
        return None;
    }
    let syntax = Syntax::from_path(&doc.path);
    let web = matches!(
        syntax,
        Syntax::JavaScript | Syntax::TypeScript | Syntax::Vue
    );
    let body = match (action, syntax) {
        ("if", Syntax::Python) => format!("if {expr}:\n{indent}    ${{1:pass}}"),
        ("for", Syntax::Python) => format!("for ${{1:item}} in {expr}:\n{indent}    ${{2:pass}}"),
        ("return", Syntax::Python) => format!("return {expr}"),
        ("match", Syntax::Rust) => {
            format!("match {expr} {{\n{indent}    ${{1:_}} => $0,\n{indent}}}")
        }
        ("if", Syntax::Rust) => format!("if {expr} {{\n{indent}    $0\n{indent}}}"),
        ("for", Syntax::Rust) => {
            format!("for ${{1:item}} in {expr} {{\n{indent}    $0\n{indent}}}")
        }
        ("if", _) if web => format!("if ({expr}) {{\n{indent}  $0\n{indent}}}"),
        ("for", _) if web => {
            format!("for (const ${{1:item}} of {expr}) {{\n{indent}  $0\n{indent}}}")
        }
        ("return", _) if web || syntax == Syntax::Rust => format!("return {expr};"),
        _ => return None,
    };
    let range = Span {
        start: crate::lsp::Position {
            line: selection.end.line,
            character: indent.encode_utf16().count() as u32,
        },
        end: selection.end,
    };
    Some(
        json!({"label":format!(".{action}"),"detail":"Expand statement","sillPostfix":true,"insertTextFormat":2,"textEdit":{"range":range,"newText":body}}),
    )
}

fn popup_layer() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Foreground, egui::Id::new("code completions"))
}

fn match_rank(candidate: &str, prefix: &str) -> Option<u8> {
    let candidate = candidate.to_lowercase();
    if candidate.starts_with(prefix) {
        return Some(0);
    }
    if candidate.contains(prefix) {
        return Some(1);
    }
    let mut letters = candidate.chars();
    (prefix.chars().count() > 1
        && prefix
            .chars()
            .all(|needle| letters.any(|letter| letter == needle)))
    .then_some(2)
}

fn adds_import(item: &Value) -> bool {
    item["additionalTextEdits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|edit| edit["newText"].as_str())
        .flat_map(str::lines)
        .map(str::trim_start)
        .any(|line| {
            [
                "import ",
                "import{",
                "from ",
                "use ",
                "pub use ",
                "#include ",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
        })
}

fn ranked_items_where(
    response: &Value,
    prefix: &str,
    snippets: bool,
    include: impl Fn(&Value) -> bool,
) -> Vec<Value> {
    let items = response.as_array().or_else(|| response["items"].as_array());
    let defaults = &response["itemDefaults"];
    let mut ranked: Vec<_> = items
        .into_iter()
        .flatten()
        .filter(|item| include(item))
        .filter_map(|item| {
            if !snippets
                && item
                    .get("insertTextFormat")
                    .unwrap_or(&defaults["insertTextFormat"])
                    == 2
            {
                return None;
            }
            let label = item["label"].as_str()?;
            let candidate = item["filterText"].as_str().unwrap_or(label);
            let sort = item["sortText"].as_str().unwrap_or(label);
            Some((match_rank(candidate, prefix)?, sort, item))
        })
        .collect();
    ranked.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    ranked
        .into_iter()
        .take(150)
        .map(|(_, _, item)| with_defaults(item.clone(), defaults))
        .collect()
}

pub(super) fn expected_type(document: &Document) -> Option<String> {
    if !matches!(
        Syntax::from_path(&document.path),
        Syntax::Rust | Syntax::TypeScript
    ) || document.selection.start != document.selection.end
    {
        return None;
    }
    let caret = document.selection.end.offset(&document.text)?;
    let prefix = document.text[..caret].rsplit('\n').next()?;
    if prefix.len() > 512 {
        return None;
    }
    annotated_type(prefix).map(str::to_owned)
}

fn annotated_type(line: &str) -> Option<&str> {
    static ANNOTATION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\s*(?:let\s+(?:mut\s+)?|(?:const|var|static)\s+)[\p{XID_Start}_][\p{XID_Continue}]*\s*:\s*([^=]+?)\s*=\s*[\p{XID_Continue}]*$").unwrap()
    });
    let ty = ANNOTATION.captures(line)?.get(1)?.as_str().trim();
    (!ty.is_empty() && ty.len() <= 128).then_some(ty)
}

fn matching_type(expected: &str, description: &str) -> bool {
    let tail = description.trim().trim_start_matches(':').trim();
    let equal = |value: &str| {
        expected
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .eq(value.chars().filter(|ch| !ch.is_whitespace()))
    };
    equal(tail)
        || tail
            .rsplit_once(": ")
            .is_some_and(|(_, inferred)| equal(inferred))
}

fn with_defaults(mut item: Value, defaults: &Value) -> Value {
    for name in ["data", "insertTextFormat"] {
        if item.get(name).is_none()
            && let Some(default) = defaults.get(name)
        {
            item[name] = default.clone();
        }
    }
    if item.get("textEdit").is_none()
        && let Some(range) = defaults.get("editRange")
    {
        let new_text = item["textEditText"]
            .as_str()
            .or_else(|| item["label"].as_str());
        item["textEdit"] = if range.get("insert").is_some() {
            json!({"insert": range["insert"], "replace": range["replace"], "newText": new_text})
        } else {
            json!({"range": range, "newText": new_text})
        };
    }
    item
}

fn merge_fixture_completions(mut fixtures: Vec<Value>, other: Vec<Value>) -> Vec<Value> {
    if fixtures.is_empty() {
        return other;
    }
    let names: std::collections::HashSet<_> = fixtures
        .iter()
        .filter_map(|item| item["label"].as_str().map(str::to_owned))
        .collect();
    fixtures.extend(other.into_iter().filter(|item| {
        item["label"]
            .as_str()
            .is_none_or(|name| !names.contains(name))
    }));
    fixtures
}

fn buffer_items(doc: &Document, selection: Span, automatic: bool) -> Vec<Value> {
    let Some(caret) = selection.end.offset(&doc.text) else {
        return Vec::new();
    };
    let typed = if selection.start == selection.end {
        completion_prefix(doc, caret)
    } else {
        ""
    };
    if (automatic && typed.is_empty()) || typed.len() > 128 {
        return Vec::new();
    }
    let prefix = typed.to_lowercase();
    let mut start = caret.saturating_sub(NEARBY_BYTES);
    let mut end = (caret + NEARBY_BYTES).min(doc.text.len());
    while !doc.text.is_char_boundary(start) {
        start += 1;
    }
    while !doc.text.is_char_boundary(end) {
        end -= 1;
    }
    let word_char = |ch| completion_word(doc, ch);
    let partial_start = start > 0 && doc.text[..start].chars().next_back().is_some_and(word_char);
    let partial_end = doc.text[end..].starts_with(word_char);
    let mut candidates = HashMap::new();
    let mut offset = start;
    for word in doc.text[start..end].split_inclusive(|ch| !word_char(ch)) {
        let word_start = offset;
        offset += word.len();
        let word = word.trim_end_matches(|ch| !word_char(ch));
        let word_end = word_start + word.len();
        if word.is_empty()
            || word == typed
            || word.len() > 128
            || word.chars().next().is_some_and(char::is_numeric)
            || (word_start..=word_end).contains(&caret)
            || (partial_start && word_start == start)
            || (partial_end && word_end == end)
        {
            continue;
        }
        if let Some(rank @ 0..=1) = match_rank(word, &prefix) {
            let score = (rank, caret.abs_diff(word_start));
            candidates
                .entry(word)
                .and_modify(|previous| *previous = score.min(*previous))
                .or_insert(score);
        }
    }
    let mut candidates: Vec<_> = candidates.into_iter().collect();
    candidates.sort_unstable_by_key(|&(word, score)| (score, word));
    candidates
        .into_iter()
        .take(30)
        .map(|(word, _)| json!({"label": word}))
        .collect()
}

fn main_edit(
    doc: &Document,
    selection: Span,
    item: &Value,
    acceptance: Acceptance,
) -> Option<TextEdit> {
    let edit = &item["textEdit"];
    let (range, new_text) = if edit.is_null() {
        let mut range = word_span(doc, selection);
        if matches!(acceptance, Acceptance::Insert) {
            range.end = selection.end;
        }
        (
            range,
            item["insertText"]
                .as_str()
                .or_else(|| item["label"].as_str())?,
        )
    } else {
        let key = match acceptance {
            Acceptance::Insert => "insert",
            Acceptance::Replace => "replace",
        };
        (
            serde_json::from_value(edit.get("range").unwrap_or(&edit[key]).clone()).ok()?,
            edit["newText"].as_str()?,
        )
    };
    Some(TextEdit {
        range,
        new_text: new_text.into(),
    })
}

struct Snippet {
    text: String,
    stops: Vec<Range<usize>>,
    final_offset: Option<usize>,
}

// The CSS server uses numbered stops and placeholders with literal defaults.
fn expand_snippet(source: &str) -> Option<Snippet> {
    let mut chars = source.chars().peekable();
    let mut text = String::new();
    let mut stops = Vec::new();
    let mut final_offset = None;
    let escapable = |ch: &char| matches!(ch, '\\' | '$' | '}');
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => text.push(chars.next_if(escapable).unwrap_or(ch)),
            '$' => {
                let braced = chars.next_if_eq(&'{').is_some();
                let mut index = chars.next()?.to_digit(10)?;
                while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                    index = index.checked_mul(10)?.checked_add(digit.to_digit(10)?)?;
                }
                let start = text.len();
                if braced {
                    if chars.next_if_eq(&':').is_some() {
                        loop {
                            match chars.next()? {
                                '}' => break,
                                '$' => return None,
                                '\\' => text.push(chars.next_if(escapable).unwrap_or('\\')),
                                ch => text.push(ch),
                            }
                        }
                    } else {
                        chars.next_if_eq(&'}')?;
                    }
                }
                if index == 0 {
                    final_offset = Some(text.len());
                } else {
                    stops.push((index, start..text.len()));
                }
            }
            ch => text.push(ch),
        }
    }
    stops.sort_unstable_by_key(|(index, _)| *index);
    if stops.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return None;
    }
    Some(Snippet {
        text,
        stops: stops.into_iter().map(|(_, stop)| stop).collect(),
        final_offset,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::Position;

    #[test]
    fn css_completion_snippets_expand_defaults_and_preserve_the_final_caret() {
        let Snippet {
            text,
            stops,
            final_offset,
        } = expand_snippet(r"rgb(${1:rougé}, $2, ${3:0})$0;").unwrap();
        assert_eq!(text, "rgb(rougé, , 0);");
        assert_eq!(&text[stops[0].clone()], "rougé");
        assert!(stops[1].is_empty());
        assert_eq!(&text[stops[2].clone()], "0");
        assert_eq!(&text[final_offset.unwrap()..], ";");
        assert_eq!(
            expand_snippet(r"content: '\$';").unwrap().text,
            "content: '$';"
        );
    }

    #[test]
    fn completion_list_defaults_preserve_filtering_and_utf16_edit_ranges() -> std::io::Result<()> {
        let project = tempfile::tempdir()?;
        let path = project.path().join("notes.txt");
        let source = "🦀 foSuffix\n";
        std::fs::write(&path, source)?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let caret = Position {
            line: 0,
            character: 5,
        };
        let selection = Span {
            start: caret,
            end: caret,
        };
        let start = Position {
            line: 0,
            character: 3,
        };
        let insert = Span { start, end: caret };
        let replace = Span {
            start,
            end: Position {
                line: 0,
                character: 11,
            },
        };
        let response = json!({
            "itemDefaults": {"editRange": {"insert": insert, "replace": replace}, "data": {"source": "library"}},
            "items": [
                {"label": "unrelated"},
                {"label": "Snippet", "filterText": "foSnippet", "insertTextFormat": 2},
                {"label": "Format", "filterText": "format", "textEditText": "format()"}
            ]
        });
        let items = ranked_items_where(&response, "fo", false, |_| true);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["data"], json!({"source": "library"}));
        let doc = editor.active_document().unwrap();
        let edit = main_edit(doc, selection, &items[0], Acceptance::Insert).unwrap();
        assert_eq!(edit.range, insert);
        let edit = main_edit(doc, selection, &items[0], Acceptance::Replace).unwrap();
        assert_eq!(edit.range, replace);
        assert_eq!(edit.new_text, "format()");
        let import = TextEdit {
            range: Span::default(),
            new_text: "import format\n".into(),
        };
        let overlap = TextEdit {
            range: insert,
            new_text: "overlap".into(),
        };
        assert!(
            editor
                .apply_completion(edit.clone(), vec![overlap])
                .is_err()
        );
        assert_eq!(editor.active_document().unwrap().text, source);
        editor.apply_completion(edit, vec![import])?;
        assert_eq!(
            editor.active_document().unwrap().text,
            "import format\n🦀 format()\n"
        );
        assert_eq!(std::fs::read_to_string(path)?, source);
        Ok(())
    }
}

#[test]
fn postfix_replaces_only_the_indented_statement() -> std::io::Result<()> {
    let project = tempfile::tempdir()?;
    let path = project.path().join("example.py");
    std::fs::write(&path, "    items.for")?;
    let doc = Document::read(path)?;
    let end = crate::lsp::Position::at(&doc.text, doc.text.len());
    let item = postfix(&doc, Span { start: end, end }).unwrap();
    assert_eq!(item["textEdit"]["range"]["start"]["character"], 4);
    let snippet = expand_snippet(item["textEdit"]["newText"].as_str().unwrap()).unwrap();
    assert_eq!(snippet.text, "for item in items:\n        pass");
    assert_eq!(snippet.stops.len(), 2);
    Ok(())
}
