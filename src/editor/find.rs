use super::{Editor, Position, Span, check_source};
use crate::{
    icons::{self, Icon},
    theme::{self, search_controls},
};
use eframe::egui::{self, Key, Modifiers};
use regex::{Regex, RegexBuilder};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

const MAX_MATCHES: usize = 20_000;

#[derive(Default)]
pub(super) struct Find {
    pub open: bool,
    pub replace: bool,
    pub focus: bool,
    pub query: String,
    pub original_selection: Option<(PathBuf, u64, Range<usize>)>,
    replacement: String,
    focus_replacement: bool,
    case: bool,
    whole: bool,
    regex: bool,
    selection_only: bool,
    scroll_while_typing: bool,
    cache: Option<Matches>,
    worker: Option<Worker>,
    pending: Option<PendingChoice>,
    current: Option<usize>,
    message: Option<String>,
}

struct Matches {
    path: PathBuf,
    revision: u64,
    pattern: Option<Regex>,
    ranges: Vec<Range<usize>>,
    limited: bool,
}

struct Worker {
    path: PathBuf,
    revision: u64,
    cancelled: Arc<AtomicBool>,
    result: mpsc::Receiver<(Matches, Option<String>)>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct Query {
    expression: String,
    case: bool,
    scope: Range<usize>,
}

enum Choice {
    Previous,
    Next,
    Replace,
    ReplaceAll,
}

struct PendingChoice {
    path: PathBuf,
    revision: u64,
    choice: Choice,
}

const GAP: f32 = 4.0;
const ICON: f32 = theme::COMPACT_CONTROL_HEIGHT;
const ACTION_PADDING: f32 = 6.0;

struct FindLayout {
    field_width: f32,
    count_width: f32,
    inline_options: bool,
    compact: bool,
    actions_fit: bool,
}

impl FindLayout {
    fn new(ui: &egui::Ui) -> Self {
        let width = ui.available_width();
        let measure = |text: &str, style: egui::TextStyle| {
            ui.painter()
                .layout_no_wrap(text.into(), style.resolve(ui.style()), egui::Color32::WHITE)
                .size()
                .x
                .ceil()
        };
        // Reserve the widest status, so typing and stepping never move the fields.
        let count_width = measure("20000 / 20000", egui::TextStyle::Small)
            .max(measure("20000 matches", egui::TextStyle::Small))
            + GAP;
        let arrows = 2.0 * (ICON + GAP);
        let options = 3.0 * (search_controls::OPTION_WIDTH + GAP);
        // Keep the disclosure, menu and close button on the first row at all widths.
        let available = width - 3.0 * (ICON + GAP);
        let inline_width = available - arrows - count_width - GAP;
        if inline_width >= 120.0 {
            let inline_options = inline_width >= 150.0 + options;
            return Self {
                field_width: if inline_options {
                    inline_width - options
                } else {
                    inline_width
                },
                count_width,
                inline_options,
                compact: false,
                actions_fit: true,
            };
        }
        // Keep the two actions together if a larger font needs a separate row.
        let actions = measure("Replace", egui::TextStyle::Button)
            + measure("Replace All", egui::TextStyle::Button)
            + 4.0 * ACTION_PADDING
            + GAP;
        let remaining = width - arrows - GAP - actions;
        let actions_fit = remaining >= 52.0;
        Self {
            field_width: available.max(64.0),
            count_width: if actions_fit {
                count_width.min(remaining)
            } else {
                count_width
            },
            inline_options: false,
            compact: true,
            actions_fit,
        }
    }

    fn field(&self, ui: &mut egui::Ui, id: egui::Id, text: &mut String, replace: bool) -> bool {
        let (label, icon, limit) = if replace {
            ("Replace with", Icon::Replace, 16_384)
        } else {
            ("Find in file", Icon::Find, 4096)
        };
        ui.allocate_ui_with_layout(
            egui::vec2(self.field_width, ui.spacing().interact_size.y),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(self.field_width);
                search_controls::field(ui, id, text, label, icon, limit).changed()
            },
        )
        .inner
    }

    fn navigation(
        &self,
        ui: &mut egui::Ui,
        count: Option<&str>,
        enabled: bool,
        choice: &mut Option<Choice>,
    ) {
        ui.add_sized(
            [self.count_width, ICON],
            egui::Label::new(
                egui::RichText::new(count.unwrap_or_default())
                    .small()
                    .weak(),
            )
            .truncate(),
        );
        if icons::toolbar(ui, enabled, Icon::ChevronUp, "Previous match (Shift+Enter)").clicked() {
            *choice = Some(Choice::Previous);
        }
        if icons::toolbar(ui, enabled, Icon::ChevronDown, "Next match (Enter)").clicked() {
            *choice = Some(Choice::Next);
        }
    }
}

fn replace_actions(ui: &mut egui::Ui, enabled: bool, choice: &mut Option<Choice>) {
    ui.spacing_mut().button_padding.x = ACTION_PADDING;
    if ui
        .add_enabled(enabled, egui::Button::new("Replace"))
        .on_hover_text("Replace the selected match (Enter)")
        .clicked()
    {
        *choice = Some(Choice::Replace);
    }
    if ui
        .add_enabled(enabled, egui::Button::new("Replace All"))
        .clicked()
    {
        *choice = Some(Choice::ReplaceAll);
    }
}

impl Editor {
    pub(crate) fn toggle_find_selection(&mut self) {
        if self.find.open && self.find.selection_only {
            self.find.selection_only = false;
        } else {
            let Some(document) = self.active_document() else {
                return;
            };
            if !self.find.open
                || !self
                    .find
                    .original_selection
                    .as_ref()
                    .is_some_and(|(path, revision, _)| {
                        path == &document.path && *revision == document.revision
                    })
            {
                let Some(range) = self
                    .active_selection_range()
                    .filter(|range| !range.is_empty())
                else {
                    self.find.message = Some("Select text before searching in a selection.".into());
                    return;
                };
                self.find.original_selection =
                    Some((document.path.clone(), document.revision, range));
            }
            self.find.selection_only = true;
        }
        self.find.open = true;
        self.find.focus = true;
        self.find.pending = None;
        self.find.invalidate();
        self.focus_active = false;
    }

    pub(crate) fn toggle_find_scroll(&mut self) {
        self.find.scroll_while_typing = !self.find.scroll_while_typing;
        self.find.open = true;
        self.find.focus = true;
        self.focus_active = false;
    }

    pub(crate) fn find_is_open(&self) -> bool {
        self.find.open
    }

    pub(super) fn expand_find_replace(&mut self) {
        self.find.replace = true;
        self.find.focus_replacement = true;
        self.find.focus = false;
        self.focus_active = false;
    }

    pub(super) fn find_step(&mut self, previous: bool) {
        if let Some(doc) = self.active_document() {
            self.find.pending = Some(PendingChoice {
                path: doc.path.clone(),
                revision: doc.revision,
                choice: if previous {
                    Choice::Previous
                } else {
                    Choice::Next
                },
            });
        }
    }

    pub(super) fn find_ui(&mut self, ui: &mut egui::Ui) {
        if !self.find.open {
            if self.find.pending.is_some() {
                self.update_find_results(ui.ctx());
            }
            return;
        }
        theme::toolbar_frame(ui.ctx())
            .fill(self.palette.gutter)
            .stroke(egui::Stroke::new(1.0_f32, self.palette.border))
            .show(ui, |ui| {
                ui.take_available_width();
                self.find_controls(ui);
            });
    }

    fn find_controls(&mut self, ui: &mut egui::Ui) {
        let Some(index) = self.active_index() else {
            return;
        };
        let document = &self.documents[index];
        let path = &document.path;
        let has_selection = self
            .find
            .original_selection
            .as_ref()
            .is_some_and(|(file, revision, _)| file == path && *revision == document.revision);
        if !has_selection {
            self.find.selection_only = false;
        }
        let mut choice = None;
        let mut close = false;
        let mut changed = false;
        let query_id = ui.make_persistent_id("find in editor");
        let replacement_id = ui.make_persistent_id("replace in editor");
        if std::mem::take(&mut self.find.focus) {
            ui.memory_mut(|memory| memory.request_focus(query_id));
            let mut state = egui::TextEdit::load_state(ui.ctx(), query_id).unwrap_or_default();
            let end = egui::text::CCursor::new(self.find.query.chars().count());
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::default(),
                    end,
                )));
            state.store(ui.ctx(), query_id);
        }
        if std::mem::take(&mut self.find.focus_replacement) && self.find.replace {
            ui.memory_mut(|memory| memory.request_focus(replacement_id));
        }
        let (query_focused, replacement_focused) = ui.memory(|memory| {
            (
                memory.has_focus(query_id),
                self.find.replace && memory.has_focus(replacement_id),
            )
        });
        if ui.is_enabled() && ui.memory(|memory| memory.allows_interaction(ui.layer_id())) {
            let can_close = !egui::Popup::is_any_open(ui.ctx());
            ui.input_mut(|input| {
                close = can_close && input.consume_key(Modifiers::NONE, Key::Escape);
                if query_focused && input.consume_key(Modifiers::SHIFT, Key::Enter) {
                    choice = Some(Choice::Previous);
                } else if query_focused && input.consume_key(Modifiers::NONE, Key::Enter) {
                    choice = Some(Choice::Next);
                } else if replacement_focused && input.consume_key(Modifiers::NONE, Key::Enter) {
                    choice = Some(Choice::Replace);
                }
            });
        }

        let layout = FindLayout::new(ui);
        let count = self.find.match_status();
        let has_query = !self.find.query.is_empty();
        ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
        ui.spacing_mut().interact_size.y = ui.spacing().interact_size.y.max(ICON);
        ui.spacing_mut().button_padding = egui::vec2(3.0, 2.0);
        let query_changed = ui
            .horizontal(|ui| {
                let caption = if self.find.replace {
                    "Hide Replace"
                } else {
                    "Replace…"
                };
                let toggle = ui.add_sized([ICON; 2], theme::quiet_button(""));
                icons::paint_disclosure(
                    ui.painter(),
                    toggle.rect.center(),
                    self.find.replace,
                    ui.style().interact(&toggle).fg_stroke.color,
                );
                toggle.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, toggle.enabled(), caption)
                });
                if toggle.on_hover_text(caption).clicked() {
                    self.find.replace = !self.find.replace;
                    ui.memory_mut(|memory| {
                        memory.request_focus(if self.find.replace {
                            replacement_id
                        } else {
                            query_id
                        })
                    });
                    ui.ctx().request_repaint();
                }
                let edited = layout.field(ui, query_id, &mut self.find.query, false);
                if layout.inline_options {
                    changed |= search_controls::option(ui, &mut self.find.case, "Aa", "Match case");
                    changed |= search_controls::option(ui, &mut self.find.whole, "W", "Whole word");
                    changed |= search_controls::option(
                        ui,
                        &mut self.find.regex,
                        ".*",
                        "Regular expression",
                    );
                }
                if !layout.compact {
                    layout.navigation(ui, count.as_deref(), has_query, &mut choice);
                }
                let options = icons::toolbar(ui, true, Icon::More, "Find options");
                if self.find.selection_only
                    || (!layout.inline_options
                        && (self.find.case || self.find.whole || self.find.regex))
                {
                    ui.painter().circle_filled(
                        options.rect.right_top() + egui::vec2(-4.0, 4.0),
                        2.5,
                        self.palette.accent,
                    );
                }
                theme::menu(&options).show(|ui| {
                    if !layout.inline_options {
                        changed |= ui.checkbox(&mut self.find.case, "Match case").changed();
                        changed |= ui.checkbox(&mut self.find.whole, "Whole word").changed();
                        changed |= ui
                            .checkbox(&mut self.find.regex, "Regular expression")
                            .changed();
                        ui.separator();
                    }
                    changed |= ui
                        .add_enabled(
                            has_selection,
                            egui::Checkbox::new(&mut self.find.selection_only, "In selection"),
                        )
                        .changed();
                    ui.checkbox(&mut self.find.scroll_while_typing, "Scroll while typing");
                });
                close |= search_controls::close(ui).clicked();
                edited
            })
            .inner;
        if self.find.replace {
            ui.horizontal(|ui| {
                ui.add_space(ICON + GAP);
                layout.field(ui, replacement_id, &mut self.find.replacement, true);
                if !layout.compact {
                    replace_actions(ui, has_query, &mut choice);
                }
            });
        }
        if layout.compact {
            ui.horizontal(|ui| {
                layout.navigation(ui, count.as_deref(), has_query, &mut choice);
                if self.find.replace && layout.actions_fit {
                    replace_actions(ui, has_query, &mut choice);
                }
            });
            if self.find.replace && !layout.actions_fit {
                ui.horizontal(|ui| replace_actions(ui, has_query, &mut choice));
            }
        }
        if close {
            self.find.open = false;
            self.find.worker = None;
            self.find.pending = None;
            self.focus();
            return;
        }
        if changed || query_changed {
            self.find.invalidate();
            ui.ctx().request_repaint();
        }
        if choice.is_none() && query_changed && self.find.scroll_while_typing {
            choice = Some(Choice::Next);
        }
        if let Some(choice) = choice {
            ui.ctx().request_repaint();
            self.find.pending = Some(PendingChoice {
                path: path.clone(),
                revision: document.revision,
                choice,
            });
        }
        self.update_find_results(ui.ctx());
        if let Some(message) = self.find.message.as_ref() {
            ui.add(egui::Label::new(message.lines().last().unwrap_or(message)).truncate())
                .on_hover_text(message);
        }
    }

    fn update_find_results(&mut self, ctx: &egui::Context) {
        let Some(index) = self.active_index() else {
            return;
        };
        let doc = &self.documents[index];
        if self
            .find
            .pending
            .as_ref()
            .is_some_and(|pending| pending.path != doc.path || pending.revision != doc.revision)
        {
            self.find.pending = None;
        }
        self.find.refresh(ctx, &doc.path, doc.revision, &doc.text);
        if self.find.cache.is_some()
            && let Some(choice) = self.find.pending.take()
        {
            self.apply_find_choice(index, choice.choice);
        }
    }

    fn apply_find_choice(&mut self, index: usize, choice: Choice) {
        let find = &mut self.find;
        let Some(cache) = find.cache.as_ref().filter(|cache| !cache.ranges.is_empty()) else {
            return;
        };
        find.message = None;
        let doc = &self.documents[index];
        let caret = doc.views[self.active_pane]
            .selection
            .as_ref()
            .map_or(0, |range| range.start);
        let cursor = match choice {
            Choice::Previous => find
                .current
                .or_else(|| Some(cache.ranges.partition_point(|range| range.start < caret)))
                .and_then(|current| current.checked_sub(1))
                .unwrap_or(cache.ranges.len() - 1),
            Choice::Next => {
                find.current.map_or_else(
                    || cache.ranges.partition_point(|range| range.start < caret),
                    |current| current + 1,
                ) % cache.ranges.len()
            }
            Choice::Replace | Choice::ReplaceAll => find.current.unwrap_or_else(|| {
                cache.ranges.partition_point(|range| range.start < caret) % cache.ranges.len()
            }),
        };
        let range = cache.ranges[cursor].clone();
        if matches!(choice, Choice::Next | Choice::Previous) {
            find.current = Some(cursor);
            self.jump = Some(Span {
                start: Position::at(&doc.text, range.start),
                end: Position::at(&doc.text, range.end),
            });
            return;
        }
        if matches!(choice, Choice::ReplaceAll) && cache.limited {
            find.message = Some("Narrow the search before replacing every match.".into());
            return;
        }
        let replace_ranges = if matches!(choice, Choice::ReplaceAll) {
            cache.ranges.as_slice()
        } else {
            std::slice::from_ref(&range)
        };
        let mut text = String::new();
        let mut previous = 0;
        for range in replace_ranges {
            text.push_str(&doc.text[previous..range.start]);
            if find.regex {
                if let Some(captures) = cache
                    .pattern
                    .as_ref()
                    .and_then(|pattern| pattern.captures_at(&doc.text, range.start))
                {
                    captures.expand(&find.replacement, &mut text);
                }
            } else {
                text.push_str(&find.replacement);
            }
            if let Err(error) = check_source(text.as_bytes()) {
                find.message = Some(error.to_string());
                return;
            }
            previous = range.end;
        }
        text.push_str(&doc.text[previous..]);
        if let Err(error) = check_source(text.as_bytes()) {
            find.message = Some(error.to_string());
            return;
        }
        let delta = text.len() as isize - doc.text.len() as isize;
        if find.selection_only
            && let Some((_, _, scope)) = find.original_selection.as_mut()
        {
            scope.end = scope.end.saturating_add_signed(delta);
        }
        let count = replace_ranges.len();
        let keep_selection_scope = find.selection_only;
        if text != doc.text {
            self.replace_active_text(text);
            if keep_selection_scope
                && let Some((_, revision, _)) = self.find.original_selection.as_mut()
            {
                *revision = self.documents[index].revision;
            }
        }
        self.find.message = Some(format!(
            "Replaced {count} match{}",
            if count == 1 { "" } else { "es" }
        ));
    }
}

impl Find {
    fn match_status(&self) -> Option<String> {
        if self.query.is_empty() {
            return None;
        }
        if let Some(cache) = &self.cache {
            let count = cache.ranges.len();
            if cache.limited {
                Some(format!("{count}+"))
            } else if let Some(current) = self.current {
                Some(format!("{} / {count}", current + 1))
            } else {
                Some(match count {
                    0 => "No matches".into(),
                    1 => "1 match".into(),
                    _ => format!("{count} matches"),
                })
            }
        } else if self.worker.is_some() {
            Some("Searching…".into())
        } else {
            None
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.cache = None;
        self.worker = None;
        self.current = None;
        self.message = None;
    }

    fn refresh(&mut self, ctx: &egui::Context, path: &std::path::Path, revision: u64, text: &str) {
        if self
            .cache
            .as_ref()
            .is_some_and(|cache| path == cache.path && revision == cache.revision)
        {
            return;
        }
        if let Some(worker) = self
            .worker
            .as_ref()
            .filter(|worker| worker.path == path && worker.revision == revision)
        {
            match worker.result.try_recv() {
                Ok((cache, message)) => {
                    self.cache = Some(cache);
                    self.message = message;
                    self.worker = None;
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(32)),
                Err(TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.message = Some("File search stopped. Change the query to retry.".into());
                    self.cache = Some(Matches::empty(path.to_owned(), revision));
                }
            }
            return;
        }
        self.worker = None;
        self.current = None;
        self.message = None;
        let path = path.to_owned();
        if self.query.is_empty() {
            self.cache = Some(Matches::empty(path, revision));
            return;
        }
        let mut query = if self.regex {
            self.query.clone()
        } else {
            regex::escape(&self.query)
        };
        if self.whole {
            query = format!(r"\b(?:{query})\b");
        }
        let search = Query {
            expression: query,
            case: self.case,
            scope: self
                .original_selection
                .as_ref()
                .filter(|(file, scope_revision, _)| {
                    self.selection_only && *file == path && *scope_revision == revision
                })
                .map_or(0..text.len(), |(_, _, range)| {
                    range.start.min(text.len())..range.end.min(text.len())
                }),
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        if !self.regex && text.len() <= 64 * 1024 {
            let (matches, message) = search.match_text(path, revision, text, &cancelled);
            self.cache = Some(matches);
            self.message = message;
            return;
        }
        self.cache = None;
        let (sender, result) = mpsc::channel();
        let worker_path = path.clone();
        let worker_cancelled = Arc::clone(&cancelled);
        let repaint = ctx.clone();
        let viewport = ctx.viewport_id();
        let text = text.to_owned();
        if std::thread::Builder::new()
            .name("file-search".into())
            .spawn(move || {
                let result = search.match_text(worker_path, revision, &text, &worker_cancelled);
                if !worker_cancelled.load(Ordering::Relaxed) {
                    let _ = sender.send(result);
                    repaint.request_repaint_of(viewport);
                }
            })
            .is_err()
        {
            self.message = Some("Couldn’t start file search. Change the query to retry.".into());
            self.cache = Some(Matches::empty(path, revision));
            return;
        }
        self.worker = Some(Worker {
            path,
            revision,
            cancelled,
            result,
        });
        ctx.request_repaint_after(Duration::from_millis(32));
    }
}

impl Matches {
    fn empty(path: PathBuf, revision: u64) -> Self {
        Self {
            path,
            revision,
            pattern: None,
            ranges: Vec::new(),
            limited: false,
        }
    }
}

impl Query {
    fn match_text(
        self,
        path: PathBuf,
        revision: u64,
        text: &str,
        cancelled: &AtomicBool,
    ) -> (Matches, Option<String>) {
        let mut matches = Matches::empty(path, revision);
        let pattern = match RegexBuilder::new(&self.expression)
            .case_insensitive(!self.case)
            .size_limit(1024 * 1024)
            .build()
        {
            Ok(pattern) => pattern,
            Err(error) => return (matches, Some(error.to_string())),
        };
        matches.ranges = pattern
            .find_iter(text)
            .take_while(|item| !cancelled.load(Ordering::Relaxed) && item.start() <= self.scope.end)
            .filter(|item| self.scope.start <= item.start() && item.end() <= self.scope.end)
            .take(MAX_MATCHES + 1)
            .map(|item| item.range())
            .collect();
        matches.limited = matches.ranges.len() > MAX_MATCHES;
        matches.ranges.truncate(MAX_MATCHES);
        matches.pattern = Some(pattern);
        (matches, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn replace_toggle_keeps_fields_aligned_and_focuses_replacement() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("notes.txt");
        fs::write(&path, "prefix hello hello\n")?;
        for (width, scale) in [
            (260., 1.),
            (340., 1.),
            (400., 1.),
            (800., 1.),
            (340., 1.35),
            (800., 1.35),
        ] {
            let ctx = egui::Context::default();
            theme::apply_style(&ctx);
            ctx.style_mut(|style| {
                for font in style.text_styles.values_mut() {
                    font.size *= scale;
                }
            });
            ctx.enable_accesskit();
            let mut editor = Editor::default();
            editor.open(&path)?;
            editor.perform(crate::editor::EditorAction::Find, &ctx)?;
            editor.find.query = "hello".into();
            editor.find.case = true;
            let mut frame = |events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 420.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            editor.ui(ui, directory.path(), &[], &[], Default::default());
                        });
                    },
                )
            };
            let initial = frame(Vec::new());
            let nodes = initial.platform_output.accesskit_update.unwrap().nodes;
            let named = |label| {
                nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(label))
                    .expect(label)
            };
            let button = named("Replace…").0;
            let query = named("Find in file").1.bounds().expect("query bounds");
            let close = named("Close search (Esc)")
                .1
                .bounds()
                .expect("close bounds");
            assert!(
                close.x0 > query.x0 && (close.y0 - query.y0).abs() < 12.0,
                "{query:?}, {close:?}"
            );
            frame(vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target: button,
                    data: None,
                },
            )]);
            let expanded = frame(vec![egui::Event::Text("world".into())]);
            let nodes = expanded.platform_output.accesskit_update.unwrap().nodes;
            let bounds = |label| {
                nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(label))
                    .and_then(|(_, node)| node.bounds())
                    .expect(label)
            };
            let find = bounds("Find in file");
            let replace = bounds("Replace with");
            let previous = bounds("Previous match (Shift+Enter)");
            let next = bounds("Next match (Enter)");
            let one = bounds("Replace");
            let all = bounds("Replace All");
            assert_eq!(find, query);
            assert_eq!((find.x0, find.x1), (replace.x0, replace.x1));
            assert!(find.y1 < replace.y0 && replace.y0 - find.y1 <= 16.0);
            assert!(previous.x1 <= next.x0 && previous.y0 == next.y0);
            assert!(one.x1 <= all.x0 && one.y0 == all.y0);
            for rect in [find, replace, previous, next, one, all, close] {
                assert!(
                    rect.x0 >= 0. && rect.x1 <= f64::from(width),
                    "{width}: {rect:?}"
                );
            }
            if width >= 400.0 {
                assert!((find.y0 - next.y0).abs() <= 4.0);
                assert!((replace.y0 - one.y0).abs() <= 4.0);
            } else {
                assert!(next.y0 >= replace.y1 && one.y0 >= replace.y1);
            }
            assert!(editor.find.replace);
            assert!(editor.find.case);
            assert_eq!(editor.find.query, "hello");
            assert_eq!(editor.find.replacement, "world");
        }
        Ok(())
    }

    #[test]
    fn pending_file_search_cannot_select_in_another_tab() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let first = directory.path().join("first.txt");
        let second = directory.path().join("second.txt");
        fs::write(&first, "result α\n".repeat(12_000))?;
        fs::write(&second, "result β\n")?;
        let mut editor = Editor::default();
        editor.open(&first)?;
        editor.find.query = "result".into();
        editor.find_step(false);
        let ctx = egui::Context::default();
        editor.update_find_results(&ctx);
        assert!(editor.find.worker.is_some());
        editor.open(&second)?;
        editor.update_find_results(&ctx);
        assert!(editor.find.pending.is_none());
        assert!(editor.jump.is_none());
        Ok(())
    }

    #[test]
    fn regex_replace_all_applies_only_within_the_original_selection() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("selected.txt");
        let original = "π=1\nπ=2\nπ=3";
        fs::write(&path, original)?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let index = editor.active_index().unwrap();
        let revision = editor.documents[index].revision;
        let path = path.canonicalize()?;
        let scope = 0.."π=1\nπ=2".len();
        editor.find.regex = true;
        editor.find.selection_only = true;
        editor.find.original_selection = Some((path.clone(), revision, scope.clone()));
        editor.find.replacement = "${number}:π".into();
        let (matches, error) = Query {
            expression: "π=(?P<number>[0-9])".into(),
            case: true,
            scope,
        }
        .match_text(path, revision, original, &AtomicBool::new(false));
        assert!(error.is_none());
        editor.find.cache = Some(matches);
        editor.apply_find_choice(index, Choice::ReplaceAll);
        assert_eq!(editor.active_document().unwrap().text, "1:π\n2:π\nπ=3");
        assert_eq!(
            fs::read_to_string(&editor.active_document().unwrap().path)?,
            original
        );
        Ok(())
    }
}
