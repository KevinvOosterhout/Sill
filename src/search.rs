mod actions;
pub(crate) use actions::ActionHistory;
mod index;
mod replacement;
use index::ProjectIndex;

use crate::theme::{self, dialog, search_controls};
use crate::{
    editor::{Editor, Syntax, TokenKind, read_source_text},
    icons::{self, Icon},
    lsp::{Position, Span},
    project::{Entry, FileVisibility},
    tool_window::{DETAIL_ROW_HEIGHT, ROW_HEIGHT, RowDetail, labeled_row},
};
use eframe::egui::{self, RichText};
use regex::{Regex, RegexBuilder};
use std::{
    collections::{BTreeMap, HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    io::{self, Read},
    ops::Range,
    path::{Path, PathBuf},
    process::{self, Stdio},
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const MAX_RESULTS: usize = 1000;
const TYPE_DELAY: Duration = Duration::from_millis(150);
const INDEX_TTL: Duration = Duration::from_secs(8);
const ALL_SOURCE_BYTES: usize = 48 * 1024 * 1024;

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Scope {
    All,
    #[default]
    Files,
    Types,
    Symbols,
    Actions,
    Text,
    Git,
    Dependencies,
}

impl Scope {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Files => "Files",
            Self::Types => "Types",
            Self::Symbols => "Symbols",
            Self::Actions => "Actions",
            Self::Text => "Text",
            Self::Git => "Git",
            Self::Dependencies => "Dependencies",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::All => "Files, symbols, and actions",
            Self::Files => "File name or path",
            Self::Types => "Class or type name",
            Self::Symbols => "Symbol name",
            Self::Actions => "Action name",
            Self::Text => "Find text across files",
            Self::Git => "Branches, commits, or commit IDs",
            Self::Dependencies => "Find symbols indexed by the language server",
        }
    }
}

pub struct Command<A> {
    pub name: &'static str,
    pub shortcut: String,
    pub action: A,
    pub enabled: bool,
    pub disabled_reason: Option<&'static str>,
}

pub enum Choice<A> {
    Open(PathBuf, Option<Span>),
    OpenRight(PathBuf, Option<Span>),
    Reveal(PathBuf),
    InspectGit(String),
    Pin,
    Run(A, &'static str),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
enum HitKind {
    File,
    Directory,
    Symbol,
    Text,
    Branch,
    Commit,
}

#[derive(Default)]
pub struct Search {
    pub(crate) actions: ActionHistory,
    action_filter: actions::Filter,
    pending_action: Option<&'static str>,
    pub(crate) restricted: bool,
    pub open: bool,
    scope: Scope,
    text_dialog: bool,
    pub(crate) toolbar_search: bool,
    queries: [String; 8],
    case_sensitive: bool,
    regex: bool,
    replace: bool,
    replacement: String,
    focus_replacement: bool,
    review: Option<replacement::Review>,
    focus: bool,
    running: Option<Worker>,
    start_at: Option<Instant>,
    found: Results,
    selected: usize,
    scroll: f32,
    revision: u64,
    show_hidden: bool,
    file_visibility: Arc<FileVisibility>,
    notice: Option<(String, bool)>,
    all_text: bool,
    open_files_only: bool,
    folder_scope: String,
    file_mask: String,
    excluded: HashSet<usize>,
    pinned: Option<PinnedResults>,
    pub(crate) saved_queries: Vec<PinnedQuery>,
    repin: bool,
    usage_rerun: bool,
    index: Option<Arc<ProjectIndex>>,
    watch: Option<index::Watch>,
    events: Option<index::Events>,
    event_due: Option<Instant>,
    index_paused: bool,
    next_check: Option<Instant>,
    force: bool,
    pub(crate) excluded_dirs: Vec<PathBuf>,
    dependency_received: bool,
    git_index: Option<(Instant, Vec<Hit>)>,
}

struct Worker {
    results: mpsc::Receiver<WorkerUpdate>,
    cancelled: Arc<AtomicBool>,
}

enum WorkerUpdate {
    Names(Results, Arc<ProjectIndex>),
    Done(Results, Option<Arc<ProjectIndex>>),
    Git(io::Result<Vec<Hit>>),
}

struct Query {
    scope: Scope,
    root: PathBuf,
    text: String,
    show_hidden: bool,
    all_text: bool,
    open_files_only: bool,
    folder: PathBuf,
    mask: String,
    pattern: Option<Regex>,
    open: HashMap<PathBuf, String>,
    recent: HashMap<PathBuf, usize>,
}

impl Query {
    fn run(
        self,
        index: &ProjectIndex,
        stop: &AtomicBool,
        mut publish_names: impl FnMut(Results),
    ) -> Results {
        let names = matches!(self.scope, Scope::All | Scope::Files);
        let symbols = matches!(self.scope, Scope::All | Scope::Types | Scope::Symbols);
        let text = self.scope == Scope::Text || (self.scope == Scope::All && self.all_text);
        let limit = if self.scope == Scope::All {
            250
        } else {
            MAX_RESULTS
        };
        let (file_query, destination) = file_destination(&self.text);
        let file_mask = (!self.mask.is_empty()).then(|| {
            let escaped = regex::escape(&self.mask)
                .replace(r"\*", ".*")
                .replace(r"\?", ".");
            Regex::new(&format!("^{escaped}$")).expect("escaped file mask")
        });
        let (mut symbol_count, mut text_count) = (0, 0);
        let mut results = Results {
            limited: index.limited,
            skipped: if self.open_files_only {
                0
            } else {
                index.skipped
            },
            ..Default::default()
        };
        if names {
            let mut candidates: Vec<_> = index
                .entries
                .iter()
                .filter_map(|entry| {
                    let relative = entry.path.strip_prefix(&self.root).unwrap_or(&entry.path);
                    file_score(&entry.name, relative, file_query).map(|score| {
                        let recency = self.recent.get(&entry.path).copied().unwrap_or(usize::MAX);
                        (entry, score, recency)
                    })
                })
                .collect();
            candidates.sort_by_cached_key(|(entry, score, recency)| {
                (
                    entry.is_dir,
                    *score,
                    *recency,
                    entry.name.to_lowercase(),
                    &entry.path,
                )
            });
            results.limited |= candidates.len() > limit;
            results.hits = candidates
                .into_iter()
                .take(limit)
                .map(|(entry, _, _)| {
                    file_hit(entry.path.clone(), &self.root, entry.is_dir, destination)
                })
                .collect();
            if self.scope == Scope::Files || destination.is_some() {
                return results;
            }
            publish_names(Results {
                limited: results.limited,
                skipped: results.skipped,
                hits: results.hits.clone(),
                ..Default::default()
            });
        }
        let name_count = results.hits.len();
        let mut source_bytes = 0;
        if !self.open_files_only {
            for entry in &index.entries {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let path = &entry.path;
                let relative = path.strip_prefix(&self.root).unwrap_or(path);
                if entry.is_dir
                    || !relative.starts_with(&self.folder)
                    || file_mask
                        .as_ref()
                        .is_some_and(|mask| !mask.is_match(&entry.name))
                {
                    continue;
                }
                let read_symbols =
                    symbols && has_symbols(Syntax::from_path(path)) && symbol_count <= limit;
                let read_text = text && text_count <= limit;
                if !read_symbols && !read_text {
                    continue;
                }
                if read_symbols && !read_text && !self.open.contains_key(path) {
                    if names && source_bytes > ALL_SOURCE_BYTES {
                        results.limited = true;
                        break;
                    }
                    if let Err(error) = index
                        .declarations(
                            path,
                            &self.text,
                            self.scope == Scope::Types,
                            &mut results,
                            &mut symbol_count,
                            limit,
                        )
                        .map(|bytes| source_bytes += bytes)
                        && error.kind() != io::ErrorKind::InvalidData
                    {
                        results.skipped += 1;
                    }
                    if symbol_count > limit {
                        break;
                    }
                    continue;
                }
                let disk;
                let source = if let Some(text) = self.open.get(path) {
                    text
                } else {
                    match read_search_source(path) {
                        Ok(source) => {
                            disk = source;
                            &disk
                        }
                        Err(error) => {
                            if error.kind() != io::ErrorKind::InvalidData {
                                results.skipped += 1;
                            }
                            continue;
                        }
                    }
                };
                source_bytes += source.len();
                if names && source_bytes > ALL_SOURCE_BYTES {
                    results.limited = true;
                    break;
                }
                self.append_source(
                    &mut results,
                    limit,
                    path,
                    source,
                    &mut symbol_count,
                    &mut text_count,
                );
                if !names && (text_count > limit || symbol_count > limit) {
                    break;
                }
            }
        } else {
            for (path, source) in &self.open {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(relative) = path.strip_prefix(&self.root) else {
                    continue;
                };
                if !relative.starts_with(&self.folder)
                    || file_mask.as_ref().is_some_and(|mask| {
                        !mask.is_match(&path.file_name().unwrap_or_default().to_string_lossy())
                    })
                {
                    continue;
                }
                self.append_source(
                    &mut results,
                    limit,
                    path,
                    source,
                    &mut symbol_count,
                    &mut text_count,
                );
                if text_count > limit || symbol_count > limit {
                    break;
                }
            }
        }
        if self.scope != Scope::Text {
            results.hits[name_count..].sort_by_cached_key(|hit| {
                let rank = match hit.kind {
                    HitKind::Symbol => name_score(&hit.title, &self.text),
                    _ => None,
                };
                (
                    hit.kind,
                    rank,
                    self.recent.get(&hit.path).copied().unwrap_or(usize::MAX),
                    hit.title.to_lowercase(),
                    hit.path.clone(),
                )
            });
        }
        results.pattern = self.pattern;
        results
    }

    fn append_source(
        &self,
        results: &mut Results,
        limit: usize,
        path: &Path,
        source: &str,
        symbol_count: &mut usize,
        text_count: &mut usize,
    ) {
        let relative = path.strip_prefix(&self.root).unwrap_or(path);
        let mut line_index = None;
        let mut stamp = None;
        let mut add = |range: Range<usize>, kind: HitKind, count: &mut usize| {
            *count += 1;
            if *count > limit {
                results.limited = true;
                return false;
            }
            let index = line_index.get_or_insert_with(|| LineIndex::new(source));
            let span = index.span(source, &range);
            let line = span.start.line as usize;
            let (excerpt, highlight) = preview(source, &range, index.starts[line]);
            let context = (self.scope == Scope::Text && kind == HitKind::Text)
                .then(|| MatchContext::new(source, index, line, highlight));
            let title = if kind == HitKind::Symbol {
                source[range.clone()].to_owned()
            } else {
                excerpt.clone()
            };
            let hash = if self.scope == Scope::Text {
                *stamp.get_or_insert_with(|| fingerprint(source))
            } else {
                0
            };
            results.hits.push(Hit {
                kind,
                title,
                span: Some(span),
                bytes: range,
                stamp: hash,
                detail: format!("{}:{}", relative.display(), span.start.line + 1),
                path: path.to_path_buf(),
                excerpt: Some(excerpt),
                context,
                git_reference: None,
            });
            true
        };
        if *symbol_count <= limit {
            let add_symbol = |range| add(range, HitKind::Symbol, symbol_count);
            match self.scope {
                Scope::Types => {
                    type_symbols(path, source, &self.text, add_symbol);
                }
                Scope::All | Scope::Symbols => {
                    symbols(path, source, &self.text, add_symbol);
                }
                _ => {}
            }
        }
        if *text_count <= limit
            && let Some(pattern) = &self.pattern
        {
            for found in pattern.find_iter(source) {
                if !add(found.range(), HitKind::Text, text_count) {
                    break;
                }
            }
        }
    }
}

fn read_search_source(path: &Path) -> io::Result<String> {
    if path.canonicalize()? != path {
        return Err(io::Error::other("File location changed during search"));
    }
    read_source_text(path)
}

fn file_destination(input: &str) -> (&str, Option<Span>) {
    let Some((prefix, last)) = input.rsplit_once(':') else {
        return (input, None);
    };
    let Some(last) = last
        .parse::<u32>()
        .ok()
        .and_then(|value| value.checked_sub(1))
    else {
        return (input, None);
    };
    let (path, line, character) = if let Some((path, line)) = prefix.rsplit_once(':')
        && let Some(line) = line
            .parse::<u32>()
            .ok()
            .and_then(|value| value.checked_sub(1))
    {
        (path, line, last)
    } else {
        (prefix, last, 0)
    };
    let position = Position { line, character };
    (
        path,
        Some(Span {
            start: position,
            end: position,
        }),
    )
}

fn file_hit(path: PathBuf, root: &Path, directory: bool, span: Option<Span>) -> Hit {
    let title = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into();
    let relative = path.strip_prefix(root).unwrap_or(&path);
    let detail = match span {
        Some(span) if !directory => format!("{}:{}", relative.display(), span.start.line + 1),
        _ => relative.to_string_lossy().into(),
    };
    Hit {
        kind: if directory {
            HitKind::Directory
        } else {
            HitKind::File
        },
        title,
        detail,
        path,
        span: if directory { None } else { span },
        bytes: 0..0,
        stamp: 0,
        excerpt: None,
        context: None,
        git_reference: None,
    }
}

fn file_score(name: &str, path: &Path, query: &str) -> Option<u8> {
    let path = path.to_string_lossy();
    let query = query.replace('\\', "/");
    let path = path.replace('\\', "/");
    let lower = query.to_lowercase();
    let name_match = name_score(name, &query);
    if name_match == Some(0) || path.eq_ignore_ascii_case(&query) {
        return Some(0);
    }
    if name_match == Some(1) || path.to_lowercase().ends_with(&format!("/{lower}")) {
        return Some(1);
    }
    let initials: String = name
        .chars()
        .scan(true, |new_word, current| {
            let take = current.is_alphanumeric() && (*new_word || current.is_uppercase());
            *new_word = !current.is_alphanumeric();
            Some(take.then_some(current.to_ascii_lowercase()))
        })
        .flatten()
        .collect();
    if !lower.is_empty() && initials.starts_with(&lower) {
        return Some(2);
    }
    name_score(&path, &query).map(|score| score + 3)
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Results {
    hits: Vec<Hit>,
    pattern: Option<Regex>,
    limited: bool,
    skipped: usize,
    error: Option<String>,
}

#[derive(Clone)]
struct Hit {
    kind: HitKind,
    path: PathBuf,
    title: String,
    detail: String,
    span: Option<Span>,
    bytes: Range<usize>,
    stamp: u64,
    excerpt: Option<String>,
    context: Option<MatchContext>,
    git_reference: Option<String>,
}

struct PinnedResults {
    title: String,
    query: Option<PinnedQuery>,
    hits: Vec<Hit>,
    selected: usize,
    limited: bool,
    preview: Option<SourcePreview>,
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PinnedQuery {
    scope: Scope,
    text: String,
    case_sensitive: bool,
    regex: bool,
    open_files_only: bool,
    folder_scope: String,
    file_mask: String,
}

struct SourcePreview {
    selected: usize,
    receiver: Option<mpsc::Receiver<Option<String>>>,
    answer: Option<String>,
}

#[derive(PartialEq, Eq)]
enum SelectedKey {
    Action(&'static str),
    Hit(HitKind, PathBuf, usize),
    Git(HitKind, String, String),
}

enum PaletteRow<'a, A> {
    Action(&'a Command<A>),
    Hit(&'a Hit),
}

impl<A: Copy> PaletteRow<'_, A> {
    fn key(&self) -> SelectedKey {
        match self {
            Self::Action(command) => SelectedKey::Action(command.name),
            Self::Hit(hit) => {
                if let Some(reference) = &hit.git_reference {
                    SelectedKey::Git(hit.kind, hit.title.clone(), reference.clone())
                } else {
                    SelectedKey::Hit(hit.kind, hit.path.clone(), hit.bytes.start)
                }
            }
        }
    }

    fn group(&self) -> &'static str {
        match self {
            Self::Action(_) => "Actions",
            Self::Hit(hit) => match hit.kind {
                HitKind::File => "Files",
                HitKind::Directory => "Directories",
                HitKind::Symbol => "Symbols",
                HitKind::Text => "Text",
                HitKind::Branch => "Branches",
                HitKind::Commit => "Commits",
            },
        }
    }

    fn choice(&self) -> Option<Choice<A>> {
        match self {
            Self::Action(command) => command
                .enabled
                .then_some(Choice::Run(command.action, command.name)),
            Self::Hit(hit) if hit.git_reference.is_some() => {
                hit.git_reference.clone().map(Choice::InspectGit)
            }
            Self::Hit(hit) if hit.kind == HitKind::Directory => {
                Some(Choice::Reveal(hit.path.clone()))
            }
            Self::Hit(hit) => Some(Choice::Open(hit.path.clone(), hit.span)),
        }
    }
}

impl Search {
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.review = None;
        self.focus_replacement = false;
        self.running = None;
        self.start_at = None;
        self.repin = false;
    }

    pub(crate) fn searching(&self) -> bool {
        self.open && self.running.is_some()
    }

    pub(crate) fn invalidate_project_index(&mut self) {
        self.watch = None;
        self.next_check = None;
        self.index = None;
        self.git_index = None;
        if self.open {
            self.restart(Duration::ZERO);
        }
    }

    pub fn show(&mut self, scope: Scope, replace: bool, seed: Option<&str>) {
        self.action_filter = actions::Filter::All;
        self.pending_action = None;
        let already_open = self.open;
        self.open = true;
        self.text_dialog = scope == Scope::Text;
        self.toolbar_search = false;
        self.review = None;
        if already_open {
            self.switch_scope(scope);
        } else {
            self.scope = scope;
        }
        if scope == Scope::Text {
            self.replace = replace;
            if let Some(seed) = seed {
                self.queries[scope as usize] = seed.to_owned();
                self.regex = false;
            }
        }
        self.focus = true;
        self.repin = false;
        self.restart(Duration::ZERO);
    }

    fn restart(&mut self, delay: Duration) {
        self.running = None;
        self.start_at = Some(Instant::now() + delay);
        self.found = Results::default();
        self.selected = 0;
        self.scroll = 0.0;
        self.notice = None;
        self.excluded.clear();
        self.dependency_received = false;
    }

    pub fn ui<A: Copy>(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        show_hidden: bool,
        file_visibility: Arc<FileVisibility>,
        editor: &mut Editor,
        commands: &[Command<A>],
    ) -> Option<Choice<A>> {
        if !self.open {
            return None;
        }
        if let Some(review) = &mut self.review {
            match review.ui(ctx, root, editor) {
                replacement::Outcome::Pending => return None,
                replacement::Outcome::Cancel => {
                    self.review = None;
                    self.focus = true;
                }
                replacement::Outcome::Applied(result) => {
                    self.review = None;
                    self.restart(Duration::ZERO);
                    self.revision = editor.revision;
                    self.notice = Some(match result {
                        Ok(count) => (
                            format!(
                                "Replacements applied in {count} {}.",
                                if count == 1 { "file" } else { "files" }
                            ),
                            false,
                        ),
                        Err(error) => (error.to_string(), true),
                    });
                    self.focus = true;
                }
            }
        }
        if self.show_hidden != show_hidden
            || self.revision != editor.revision
            || self.scope == Scope::Files && self.file_visibility != file_visibility
        {
            self.restart(Duration::ZERO);
            self.revision = editor.revision;
            self.show_hidden = show_hidden;
        }
        self.file_visibility = file_visibility;
        let mut previous_selection = self.pending_action.take().map(SelectedKey::Action);
        if let Some(worker) = &self.running {
            match worker.results.try_recv() {
                Ok(update) => {
                    let query = &self.queries[self.scope as usize];
                    previous_selection = palette_rows(
                        self.scope,
                        query,
                        &self.found.hits,
                        commands,
                        &self.actions,
                        self.action_filter,
                    )
                    .get(self.selected)
                    .map(PaletteRow::key);
                    match update {
                        WorkerUpdate::Names(hits, index) => {
                            self.found = hits;
                            self.index = Some(index);
                            ctx.request_repaint();
                        }
                        WorkerUpdate::Done(hits, index) => {
                            self.found = hits;
                            if index.is_some() {
                                self.index = index;
                            }
                            self.running = None;
                        }
                        WorkerUpdate::Git(index) => {
                            self.running = None;
                            match index {
                                Ok(index) => {
                                    self.found.hits = filter_git(&index, query);
                                    self.git_index = Some((Instant::now(), index));
                                }
                                Err(error) => {
                                    self.found.error =
                                        Some(format!("Couldn't search Git. {error}"));
                                }
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.running = None;
                    self.notice = Some(("Project search stopped".into(), true));
                    self.repin = false;
                }
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }

        let mut choice = None;
        let mut close = false;
        let mut replacement = None;
        let mut pin = self.repin && self.running.is_none() && self.start_at.is_none();
        let modal_width = if self.text_dialog { 820.0 } else { 630.0 };
        let toolbar = self.toolbar_search;
        let id = egui::Id::new("workspace-search");
        let dialog = dialog::search(ctx, id, modal_width, toolbar, |ui| {
            let title = match self.scope {
                Scope::Files => "Quick Open",
                Scope::Text if self.replace => "Replace in Files",
                Scope::Text => "Find in Files",
                Scope::Actions if self.action_filter == actions::Filter::Shortcuts => {
                    "Keyboard Shortcuts"
                }
                Scope::Actions => "Find Action",
                _ => "Search Everywhere",
            };
            if !toolbar {
                close = dialog::search_header(ui, title);
            }
            let id = ui.make_persistent_id("search-query");
            let query_focused = self.focus || ui.memory(|mem| mem.has_focus(id));
            let (movement, group, scope_step, open, open_right) = if query_focused {
                ui.input_mut(|input| {
                    use egui::{Key, Modifiers as M};
                    let previous_scope =
                        !self.text_dialog && input.consume_key(M::CTRL, Key::PageUp);
                    let next_scope = !self.text_dialog && input.consume_key(M::CTRL, Key::PageDown);
                    let prev_group = input.consume_key(M::CTRL, Key::ArrowUp);
                    let next_group = input.consume_key(M::CTRL, Key::ArrowDown);
                    let up = input.consume_key(M::NONE, Key::ArrowUp);
                    let down = input.consume_key(M::NONE, Key::ArrowDown);
                    let right = input.consume_key(M::SHIFT, Key::Enter);
                    let open = input.consume_key(M::NONE, Key::Enter);
                    (
                        isize::from(down) - isize::from(up),
                        isize::from(next_group) - isize::from(prev_group),
                        isize::from(next_scope) - isize::from(previous_scope),
                        open,
                        right,
                    )
                })
            } else {
                (0, 0, 0, false, false)
            };
            let scopes: &[Scope] = if self.restricted {
                &[Scope::Files, Scope::Text, Scope::Symbols, Scope::Types]
            } else {
                &[
                    Scope::All,
                    Scope::Files,
                    Scope::Types,
                    Scope::Symbols,
                    Scope::Actions,
                    Scope::Text,
                    Scope::Git,
                    Scope::Dependencies,
                ]
            };
            if scope_step != 0 {
                let index = (scopes
                    .iter()
                    .position(|&s| s == self.scope)
                    .unwrap_or_default() as isize
                    + scope_step)
                    .rem_euclid(scopes.len() as isize);
                self.switch_scope(scopes[index as usize]);
            }
            let scope_tabs = |this: &mut Self, ui: &mut egui::Ui| {
                ui.horizontal_wrapped(|ui| {
                    for &scope in scopes {
                        if ui
                            .selectable_label(this.scope == scope, scope.label())
                            .clicked()
                        {
                            this.switch_scope(scope);
                        }
                    }
                });
            };
            if !toolbar && !self.text_dialog {
                scope_tabs(self, ui);
            }
            let text_search = self.scope == Scope::Text;
            let reserve = if text_search { 162.0 } else { 0.0 } + if toolbar { 34.0 } else { 0.0 };
            let field_width = (ui.available_width() - reserve).max(85.0);
            let mut query_changed = false;
            let mut options_changed = false;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.spacing_mut().button_padding = egui::vec2(4.0, 3.0);
                query_changed = ui
                    .allocate_ui_with_layout(
                        egui::vec2(field_width, theme::CONTROL_HEIGHT),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(field_width);
                            search_controls::field(
                                ui,
                                id,
                                &mut self.queries[self.scope as usize],
                                self.scope.hint(),
                                Icon::Find,
                                1024,
                            )
                            .changed()
                        },
                    )
                    .inner;
                if text_search {
                    options_changed |=
                        search_controls::option(ui, &mut self.case_sensitive, "Aa", "Match case");
                    options_changed |=
                        search_controls::option(ui, &mut self.regex, ".*", "Regular expression");
                    let label = if self.replace {
                        "Hide Replace"
                    } else {
                        "Replace…"
                    };
                    if ui.add(theme::quiet_button(label)).clicked() {
                        self.replace = !self.replace;
                        self.focus_replacement = self.replace;
                        if !self.replace {
                            ui.memory_mut(|mem| mem.request_focus(id));
                        }
                        ui.ctx().request_repaint();
                    }
                }
                if toolbar {
                    close = search_controls::close(ui).clicked();
                }
            });
            if toolbar {
                scope_tabs(self, ui);
            }
            let text_search = self.scope == Scope::Text;
            if std::mem::take(&mut self.focus) {
                ui.memory_mut(|mem| mem.request_focus(id));
            }
            if query_changed || options_changed {
                previous_selection = None;
                self.restart(TYPE_DELAY);
            }
            if text_search && self.replace {
                let replacement_id = ui.make_persistent_id("replacement-query");
                let field = search_controls::field(
                    ui,
                    replacement_id,
                    &mut self.replacement,
                    "Replace with",
                    Icon::Replace,
                    4096,
                );
                if std::mem::take(&mut self.focus_replacement) {
                    field.request_focus();
                }
            }
            if self.scope == Scope::All
                && ui
                    .checkbox(&mut self.all_text, "Include text matches")
                    .changed()
            {
                self.restart(Duration::ZERO);
            }
            if matches!(self.scope, Scope::Text | Scope::Symbols | Scope::Types) {
                let (changed, refresh) = ui
                    .horizontal_wrapped(|ui| {
                        let open = ui
                            .checkbox(&mut self.open_files_only, "Open files only")
                            .changed();
                        let folder = ui
                            .add(
                                theme::text_field(&mut self.folder_scope)
                                    .hint_text("Folder prefix")
                                    .desired_width(113.0)
                                    .char_limit(256),
                            )
                            .on_hover_text("Folder path relative to the project root");
                        ui.ctx().accesskit_node_builder(folder.id, |node| {
                            node.set_label("Folder prefix")
                        });
                        let mask = ui
                            .add(
                                theme::text_field(&mut self.file_mask)
                                    .hint_text("File mask")
                                    .desired_width(106.0)
                                    .char_limit(128),
                            )
                            .on_hover_text("File mask, for example *.rs");
                        ui.ctx()
                            .accesskit_node_builder(mask.id, |node| node.set_label("File mask"));
                        let refresh = text_search
                            && icons::toolbar(ui, true, Icon::Refresh, "Refresh search").clicked();
                        self.saved_search_menu(ui);
                        (open || folder.changed() || mask.changed(), refresh)
                    })
                    .inner;
                if refresh {
                    self.index = None;
                    self.restart(Duration::ZERO);
                } else if changed {
                    self.restart(TYPE_DELAY);
                }
            }
            if self.scope == Scope::Actions
                && ui.horizontal_wrapped(|ui| self.action_filter.ui(ui)).inner
            {
                self.selected = 0;
                self.scroll = 0.;
                ui.memory_mut(|m| m.request_focus(id));
            }
            self.start_search(ctx, root, editor);
            let busy = self.running.is_some()
                || self.start_at.is_some()
                || (self.dependency_query().is_some() && !self.dependency_received);
            let query = &self.queries[self.scope as usize];
            let rows = palette_rows(
                self.scope,
                query,
                &self.found.hits,
                commands,
                &self.actions,
                self.action_filter,
            );
            let count = rows.len();
            if let Some(previous) = &previous_selection
                && let Some(index) = rows.iter().position(|row| row.key() == *previous)
            {
                self.selected = index;
            }
            self.selected = self
                .selected
                .saturating_add_signed(movement)
                .min(count.saturating_sub(1));
            if group != 0 && !rows.is_empty() {
                self.selected = group_index(&rows, self.selected, group);
            }

            ui.horizontal(|ui| {
                if busy {
                    ui.spinner();
                }
                let status = if self.scope == Scope::All && query.trim().is_empty() {
                    "Recent files".into()
                } else if self.scope == Scope::Text && query.is_empty() {
                    "Enter text to search the project".into()
                } else if self.scope == Scope::Symbols && query.is_empty() {
                    "Enter a symbol name".into()
                } else if self.scope == Scope::Types && query.is_empty() {
                    "Enter a class or type name".into()
                } else if self.scope == Scope::Dependencies {
                    if query.chars().count() < 2 {
                        "Enter at least two characters".into()
                    } else if busy {
                        "Searching dependency symbols…".into()
                    } else if count == 0 {
                        "No indexed dependency matches".into()
                    } else {
                        format!("{count} results")
                    }
                } else if busy {
                    "Searching project…".into()
                } else if self.found.limited {
                    format!("{count} results · search limit reached")
                } else if count == 0 {
                    "No matches".into()
                } else {
                    format!("{count} {}", if count == 1 { "result" } else { "results" })
                };
                ui.label(
                    RichText::new(status)
                        .color(ui.visuals().weak_text_color())
                        .small(),
                );
                if self.found.skipped > 0 {
                    ui.label(
                        RichText::new("Some paths could not be searched")
                            .color(ui.visuals().warn_fg_color)
                            .small(),
                    );
                }
                if matches!(self.scope, Scope::Types | Scope::Symbols | Scope::Text) {
                    pin |= ui
                        .add_enabled(!busy && !rows.is_empty(), egui::Button::new("Pin results"))
                        .clicked();
                }
            });
            if self.scope == Scope::Actions {
                ui.horizontal_wrapped(|ui| {
                    if let Some(PaletteRow::Action(command)) = rows.get(self.selected) {
                        if self.actions.favorite_control(ui, command.name) {
                            self.pending_action = Some(command.name);
                            ui.memory_mut(|m| m.request_focus(id));
                            ctx.request_repaint();
                        }
                        ui.weak("Alt+F toggle favorite · Enter run");
                    } else if self.action_filter == actions::Filter::Favorites {
                        ui.weak("Select an action in All actions and press Alt+F to save it here.");
                    } else if self.action_filter == actions::Filter::Recent {
                        ui.weak(
                            "Run an action from a menu, shortcut, or this list to see it here.",
                        );
                    }
                });
            }
            if let Some(PaletteRow::Action(command)) = rows.get(self.selected)
                && let Some(reason) = command.disabled_reason
            {
                ui.label(
                    RichText::new(reason)
                        .color(ui.visuals().weak_text_color())
                        .small(),
                );
            }
            if let Some((notice, error)) = &self.notice {
                ui.label(RichText::new(notice).color(if *error {
                    ui.visuals().warn_fg_color
                } else {
                    ui.visuals().hyperlink_color
                }));
            }
            if let Some(error) = &self.found.error {
                ui.colored_label(ui.visuals().warn_fg_color, error);
            }

            ui.separator();
            let replace_mode = self.scope == Scope::Text && self.replace;
            let height = dialog::remaining_height(
                ui,
                if replace_mode || (text_search && count > 0) {
                    91.0
                } else {
                    55.0
                },
            )
            .clamp(50.0, 360.0);
            let row_height = if self.scope == Scope::Actions {
                ROW_HEIGHT
            } else {
                DETAIL_ROW_HEIGHT
            };
            let split_preview = text_search && ui.available_width() >= 525.0;
            let mut show_results = |ui: &mut egui::Ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt("results")
                    .max_height(height)
                    .min_scrolled_height(height)
                    .auto_shrink([false, false]);
                if movement != 0 || group != 0 || previous_selection.is_some() {
                    let top = self.selected as f32 * row_height;
                    scroll = scroll.vertical_scroll_offset(
                        self.scroll.clamp((top + row_height - height).max(0.0), top),
                    );
                } else if self.scroll == 0.0 && self.selected == 0 && busy {
                    scroll = scroll.vertical_scroll_offset(0.0);
                }
                let shown = scroll.show_rows(ui, row_height, count, |ui, visible| {
                    for index in visible {
                        let item = &rows[index];
                        let (title, detail, enabled) = match item {
                            PaletteRow::Action(command) => (
                                command.name,
                                Some(RowDetail::Trailing(&command.shortcut)),
                                command.enabled,
                            ),
                            PaletteRow::Hit(hit) => (
                                hit.title.as_str(),
                                Some(RowDetail::Subtitle(&hit.detail)),
                                true,
                            ),
                        };
                        let group_title;
                        let title = if self.scope == Scope::Text
                            && self.replace
                            && self.excluded.contains(&index)
                        {
                            group_title = format!("Excluded · {title}");
                            &group_title
                        } else if let PaletteRow::Action(command) = item
                            && self.scope == Scope::Actions
                            && self.actions.favorite(command.name)
                        {
                            group_title = format!("★ {title}");
                            &group_title
                        } else if matches!(self.scope, Scope::All | Scope::Git)
                            && (index == 0 || item.group() != rows[index - 1].group())
                        {
                            group_title = format!("{} · {title}", item.group());
                            &group_title
                        } else {
                            title
                        };
                        let select_only = self.scope == Scope::Text && self.replace;
                        let mut included = !self.excluded.contains(&index);
                        let result_row = |ui: &mut egui::Ui| {
                            labeled_row(
                                ui,
                                (self.scope as usize, index, title),
                                title,
                                self.selected == index,
                                None,
                                detail,
                            )
                        };
                        let row = if select_only {
                            ui.horizontal(|ui| {
                                let checkbox = ui.add_sized(
                                    [22.0, row_height],
                                    egui::Checkbox::without_text(&mut included),
                                );
                                ui.ctx().accesskit_node_builder(checkbox.id, |node| {
                                    let path = match detail {
                                        Some(RowDetail::Subtitle(path)) => path,
                                        _ => title,
                                    };
                                    node.set_label(format!("Include match at {path}"));
                                });
                                if checkbox.changed() {
                                    if included {
                                        self.excluded.remove(&index);
                                    } else {
                                        self.excluded.insert(index);
                                    }
                                }
                                result_row(ui)
                            })
                            .inner
                        } else {
                            result_row(ui)
                        };
                        if let PaletteRow::Action(command) = item
                            && let Some(reason) = command.disabled_reason
                        {
                            row.clone().on_hover_text(reason);
                        }
                        if select_only && !included {
                            row.clone().on_hover_text("Excluded from bulk replacement");
                        }
                        if row.clicked() {
                            self.selected = index;
                            if text_search {
                                ui.memory_mut(|mem| mem.request_focus(id));
                                ui.ctx().request_repaint();
                            }
                        }
                        if enabled && ((row.clicked() && !text_search) || row.double_clicked()) {
                            choice = item.choice();
                        }
                        if let PaletteRow::Hit(hit) = item {
                            theme::context_menu(&row).show(|ui| {
                                if let Some(reference) = &hit.git_reference {
                                    if ui.button("Inspect Commit").clicked() {
                                        choice = item.choice();
                                        ui.close();
                                    }
                                    if ui.button("Copy Commit ID").clicked() {
                                        ui.ctx().copy_text(reference.clone());
                                        ui.close();
                                    }
                                    return;
                                }
                                let open_label = if hit.kind == HitKind::Directory {
                                    "Reveal Directory"
                                } else if hit.span.is_some() {
                                    "Go to Location"
                                } else {
                                    "Open File"
                                };
                                if ui.button(open_label).clicked() {
                                    choice = item.choice();
                                    ui.close();
                                }
                                if hit.kind != HitKind::Directory
                                    && ui.button("Open in Right Split").clicked()
                                {
                                    choice = Some(Choice::OpenRight(hit.path.clone(), hit.span));
                                    ui.close();
                                }
                                if hit.kind != HitKind::Directory
                                    && hit.path.starts_with(root)
                                    && ui.button("Reveal in Project").clicked()
                                {
                                    choice = Some(Choice::Reveal(hit.path.clone()));
                                    ui.close();
                                }
                                if ui.button("Copy Path").clicked() {
                                    ui.ctx().copy_text(hit.path.to_string_lossy().into_owned());
                                    ui.close();
                                }
                                if select_only {
                                    let label = if included {
                                        "Exclude Match"
                                    } else {
                                        "Include Match"
                                    };
                                    if ui.button(label).clicked() {
                                        if included {
                                            self.excluded.insert(index);
                                        } else {
                                            self.excluded.remove(&index);
                                        }
                                        ui.close();
                                    }
                                    if ui.button("Review This Match…").clicked() {
                                        self.selected = index;
                                        replacement = Some(false);
                                        ui.close();
                                    }
                                }
                            });
                        }
                    }
                });
                self.scroll = shown.state.offset.y;
                self.selected
            };
            if split_preview {
                let width = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(width, height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_height(height);
                        crate::tool_window::split_at(ui, width * 0.51, |list, detail| {
                            let selected = show_results(list);
                            let hit = match rows.get(selected) {
                                Some(PaletteRow::Hit(hit)) => Some(*hit),
                                _ => None,
                            };
                            project_match_preview(detail, hit, height);
                        });
                    },
                );
            } else {
                show_results(ui);
            }
            if replace_mode {
                dialog::footer(ui, |ui| {
                    let complete = !self.found.limited && self.found.skipped == 0;
                    let included = self.found.hits.len().saturating_sub(self.excluded.len());
                    if theme::primary_action(ui, !busy && complete && included > 0, &format!("Review {included} {}…", if included == 1 { "match" } else { "matches" }))
                        .on_disabled_hover_text("Reviewing all matches requires a complete search. Narrow the query or check skipped folders.")
                        .clicked()
                    {
                        replacement = Some(true);
                    }
                    if ui
                        .add_enabled(
                            !busy && !rows.is_empty(),
                            theme::action_button("Review Selected…"),
                        )
                        .clicked()
                    {
                        replacement = Some(false);
                    }
                });
            }
            if text_search && !replace_mode && count > 0 {
                dialog::footer(ui, |ui| {
                    if theme::primary_action(ui, true, "Open in Editor").clicked() {
                        choice = rows.get(self.selected).and_then(PaletteRow::choice);
                    }
                });
            }
            let hint = if self.text_dialog {
                "↑ ↓ Select match    Enter Open in editor    Esc Close"
            } else {
                "↑ ↓ Select    Enter Open    Ctrl+PgUp/PgDn Scope    Esc Close"
            };
            ui.weak(hint);
            if let Some(item) = rows.get(self.selected) {
                if open_right
                    && let PaletteRow::Hit(hit) = item
                    && hit.kind != HitKind::Directory
                    && hit.git_reference.is_none()
                {
                    choice = Some(Choice::OpenRight(hit.path.clone(), hit.span));
                } else if open {
                    choice = item.choice();
                }
            }
        });
        if pin {
            self.pin_current();
            self.repin = false;
            choice = Some(Choice::Pin);
        }
        if let Some(all) = replacement {
            match self.review_replacements(ctx, root, editor, all) {
                Ok(review) => self.review = Some(review),
                Err(error) => self.notice = Some((error.to_string(), true)),
            }
            ctx.request_repaint();
        }
        if close || choice.is_some() || dialog.should_close() {
            self.close();
        }
        let selected = self
            .found
            .hits
            .get(self.selected)
            .filter(|hit| self.open && self.scope == Scope::Files && hit.kind == HitKind::File);
        editor.prefetch(ctx, selected.map(|hit| hit.path.as_path()));
        choice
    }

    fn switch_scope(&mut self, scope: Scope) {
        if scope == self.scope {
            return;
        }
        self.queries[scope as usize] = self.queries[self.scope as usize].clone();
        self.scope = scope;
        self.focus = true;
        self.restart(Duration::ZERO);
    }

    fn start_search(&mut self, ctx: &egui::Context, root: &Path, editor: &Editor) {
        let Some(at) = self.start_at else { return };
        let query = self.queries[self.scope as usize].trim().to_owned();
        if matches!(self.scope, Scope::Actions | Scope::Dependencies)
            || query.is_empty() && !matches!(self.scope, Scope::Files | Scope::Git)
        {
            self.start_at = None;
            if self.scope == Scope::All {
                self.found.hits = editor
                    .recent_files()
                    .filter(|path| path.starts_with(root))
                    .map(|path| file_hit(path.to_path_buf(), root, false, None))
                    .collect();
            }
            return;
        }
        let delay = at.saturating_duration_since(Instant::now());
        if !delay.is_zero() {
            ctx.request_repaint_after(delay);
            return;
        }
        self.start_at = None;
        if self.scope == Scope::Git {
            if !self.restricted {
                self.start_git_search(ctx, root, query);
            }
            return;
        }
        let settings = Query {
            scope: self.scope,
            root: root.to_path_buf(),
            text: query,
            show_hidden: self.show_hidden,
            all_text: self.all_text,
            open_files_only: self.open_files_only && self.scope != Scope::All,
            folder: if self.scope == Scope::All {
                PathBuf::new()
            } else {
                PathBuf::from(self.folder_scope.trim())
            },
            mask: if self.scope == Scope::All {
                String::new()
            } else {
                self.file_mask.trim().to_owned()
            },
            pattern: None,
            open: if self.scope != Scope::Files {
                editor
                    .documents()
                    .iter()
                    .map(|doc| (doc.path.clone(), doc.text.clone()))
                    .collect()
            } else {
                HashMap::new()
            },
            recent: editor
                .recent_files()
                .enumerate()
                .map(|(index, path)| (path.to_path_buf(), index))
                .collect(),
        };
        let pattern = if self.scope == Scope::Text || (self.scope == Scope::All && self.all_text) {
            let input = if self.regex && self.scope == Scope::Text {
                settings.text.clone()
            } else {
                regex::escape(&settings.text)
            };
            match RegexBuilder::new(&input)
                .case_insensitive(!self.case_sensitive)
                .build()
            {
                Ok(pattern) => Some(pattern),
                Err(error) => {
                    self.notice = Some((error.to_string(), true));
                    self.repin = false;
                    return;
                }
            }
        } else {
            None
        };
        let settings = Query {
            pattern,
            ..settings
        };
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let (sender, results) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let visibility = (self.scope == Scope::Files).then(|| self.file_visibility.clone());
        self.watch = None;
        let excluded_dirs = self.excluded_dirs.clone();
        let rebuild = std::mem::take(&mut self.force);
        let cached = self
            .index
            .as_ref()
            .filter(|index| {
                index.show_hidden == self.show_hidden
                    && index.visibility == visibility
                    && index.matches_root(root)
            })
            .cloned();
        let worker = thread::Builder::new()
            .name("sill-project-search".into())
            .spawn(move || {
                let index = cached.unwrap_or_else(|| {
                    ProjectIndex::build(
                        &settings.root,
                        settings.show_hidden,
                        visibility,
                        &stop,
                        rebuild,
                        &excluded_dirs,
                    )
                });
                let found = settings.run(&index, &stop, |names| {
                    if !stop.load(Ordering::Relaxed)
                        && sender
                            .send(WorkerUpdate::Names(names, index.clone()))
                            .is_ok()
                    {
                        ctx.request_repaint_of(viewport);
                    }
                });
                if !stop.load(Ordering::Relaxed)
                    && sender
                        .send(WorkerUpdate::Done(found, Some(index.clone())))
                        .is_ok()
                {
                    ctx.request_repaint_of(viewport);
                    // Delivery drops the UI worker handle. Persist the completed
                    // scan even when that drop has set its cancellation flag.
                    index.persist_symbols();
                }
            });
        if worker.is_ok() {
            self.running = Some(Worker { results, cancelled });
        } else {
            self.repin = false;
            self.notice = Some(("Couldn’t start a search worker".into(), true));
        }
    }

    pub(crate) fn restore_queries(&mut self, mut saved: Vec<PinnedQuery>) {
        saved.retain(|q| {
            matches!(q.scope, Scope::Text | Scope::Symbols | Scope::Types)
                && q.text.chars().count() <= 1024
                && q.file_mask.chars().count() <= 128
                && q.folder_scope.chars().count() <= 256
                && !q.text.trim().is_empty()
        });
        saved.truncate(12);
        self.saved_queries = saved;
    }

    fn current_query(&self) -> PinnedQuery {
        PinnedQuery {
            scope: self.scope,
            text: self.queries[self.scope as usize].clone(),
            case_sensitive: self.case_sensitive,
            regex: self.regex,
            open_files_only: self.open_files_only,
            folder_scope: self.folder_scope.clone(),
            file_mask: self.file_mask.clone(),
        }
    }

    fn apply_query(&mut self, query: PinnedQuery) {
        self.show(query.scope, false, None);
        self.queries[query.scope as usize] = query.text;
        self.case_sensitive = query.case_sensitive;
        self.regex = query.regex;
        self.open_files_only = query.open_files_only;
        self.folder_scope = query.folder_scope;
        self.file_mask = query.file_mask;
    }

    fn saved_search_menu(&mut self, ui: &mut egui::Ui) {
        theme::menu_button(ui, "Saved searches", |ui| {
            let current = self.current_query();
            let can_save = !current.text.trim().is_empty()
                && self.saved_queries.len() < 12
                && !self.saved_queries.contains(&current);
            if ui
                .add_enabled(can_save, egui::Button::new("Save this search"))
                .clicked()
            {
                self.saved_queries.insert(0, current);
                ui.close();
                return;
            }
            ui.weak("Save up to 12 queries and filters in this project.");
            let mut action = None;
            for (index, q) in self
                .saved_queries
                .iter()
                .enumerate()
                .filter(|(_, q)| q.scope == self.scope)
            {
                ui.push_id(index, |ui| {
                    ui.horizontal(|ui| {
                        if ui.small_button("Remove").clicked() {
                            action = Some((index, true));
                        }
                        let label = format!("{}  {}  {}", q.text, q.folder_scope, q.file_mask);
                        if ui
                            .add(egui::Button::new(label).truncate())
                            .on_hover_text(format!(
                                "Match case {} · Regex {} · Open files only {}",
                                q.case_sensitive, q.regex, q.open_files_only
                            ))
                            .clicked()
                        {
                            action = Some((index, false));
                        }
                    })
                });
            }
            if let Some((index, remove)) = action {
                if remove {
                    self.saved_queries.remove(index);
                } else {
                    self.apply_query(self.saved_queries[index].clone());
                }
                ui.close();
            }
        });
    }

    fn pin_current(&mut self) {
        let selected = self.found.hits.get(self.selected);
        let mut hits = self.found.hits.clone();
        hits.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.bytes.start.cmp(&right.bytes.start))
        });
        let selected = selected
            .and_then(|selected| {
                hits.iter().position(|hit| {
                    selected.path == hit.path && selected.bytes.start == hit.bytes.start
                })
            })
            .unwrap_or_default();
        let query = self.queries[self.scope as usize].clone();
        self.pinned = Some(PinnedResults {
            title: format!("{} · {query}", self.scope.label()),
            query: Some(self.current_query()),
            hits,
            selected,
            limited: self.found.limited || self.found.skipped > 0,
            preview: None,
        });
    }

    fn start_git_search(&mut self, ctx: &egui::Context, root: &Path, query: String) {
        if let Some((updated, index)) = &self.git_index
            && updated.elapsed() < INDEX_TTL
        {
            self.found.hits = filter_git(index, &query);
            return;
        }
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let root = root.to_path_buf();
        let (sender, results) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let task = thread::Builder::new()
            .name("sill-git-search".into())
            .spawn(move || {
                let result = read_git_index(&root, &stop);
                if !stop.load(Ordering::Relaxed) && sender.send(WorkerUpdate::Git(result)).is_ok() {
                    ctx.request_repaint_of(viewport);
                }
            });
        if task.is_ok() {
            self.running = Some(Worker { results, cancelled });
        } else {
            self.notice = Some(("Couldn’t start a Git search worker".into(), true));
        }
    }

    pub(crate) fn dependency_query(&self) -> Option<&str> {
        if !self.open || self.scope != Scope::Dependencies {
            return None;
        }
        let query = self.queries[Scope::Dependencies as usize].trim();
        (query.chars().count() >= 2).then_some(query)
    }

    pub(crate) fn dependency_unavailable(&mut self, query: &str, message: impl Into<String>) {
        if self.dependency_query() == Some(query) {
            self.dependency_received = true;
            self.found.error = Some(message.into());
        }
    }

    pub(crate) fn supply_dependency_symbols(
        &mut self,
        query: &str,
        locations: Vec<(PathBuf, String, Span)>,
    ) {
        if self.dependency_query() != Some(query) {
            return;
        }
        self.dependency_received = true;
        self.found.error = None;
        self.found.limited = locations.len() > MAX_RESULTS;
        self.found.hits = locations
            .into_iter()
            .take(MAX_RESULTS)
            .map(|(path, title, span)| Hit {
                kind: HitKind::Symbol,
                detail: format!("{}:{}", path.display(), span.start.line + 1),
                path,
                title,
                span: Some(span),
                bytes: 0..0,
                stamp: 0,
                excerpt: None,
                context: None,
                git_reference: None,
            })
            .collect();
    }

    pub(crate) fn pin_usages(&mut self, query: String, usages: Vec<(PathBuf, Span)>) {
        let limited = usages.len() > MAX_RESULTS;
        let mut hits: Vec<_> = usages
            .into_iter()
            .take(MAX_RESULTS)
            .map(|(path, span)| Hit {
                kind: HitKind::Symbol,
                title: format!("Line {}", span.start.line + 1),
                detail: String::new(),
                path,
                span: Some(span),
                bytes: 0..0,
                stamp: 0,
                excerpt: None,
                context: None,
                git_reference: None,
            })
            .collect();
        hits.sort_by(|left, right| {
            left.path.cmp(&right.path).then_with(|| {
                left.span
                    .map(|span| (span.start.line, span.start.character))
                    .cmp(
                        &right
                            .span
                            .map(|span| (span.start.line, span.start.character)),
                    )
            })
        });
        self.pinned = Some(PinnedResults {
            title: query,
            query: None,
            hits,
            selected: 0,
            limited,
            preview: None,
        });
    }

    pub(crate) fn take_usage_rerun(&mut self) -> bool {
        std::mem::take(&mut self.usage_rerun)
    }

    pub(crate) fn showing_usage_results(&self) -> bool {
        self.pinned
            .as_ref()
            .is_some_and(|pinned| pinned.query.is_none())
    }

    pub(crate) fn can_step_pinned(&self, previous: bool) -> bool {
        self.pinned.as_ref().is_some_and(|pinned| {
            if previous {
                pinned.selected > 0
            } else {
                pinned.selected + 1 < pinned.hits.len()
            }
        })
    }

    pub(crate) fn step_pinned(&mut self, previous: bool) -> Option<(PathBuf, Option<Span>)> {
        if !self.can_step_pinned(previous) {
            return None;
        }
        let pinned = self.pinned.as_mut()?;
        pinned.selected = pinned
            .selected
            .saturating_add_signed(if previous { -1 } else { 1 });
        let result = pinned.hits.get(pinned.selected)?;
        Some((result.path.clone(), result.span))
    }

    pub(crate) fn pinned_ui(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        editor: &Editor,
    ) -> Option<(PathBuf, Option<Span>)> {
        let Some(pinned) = &mut self.pinned else {
            theme::tool_notice(ui, "Pin results from Find in Files or Find Symbol.", false);
            return None;
        };
        let mut open = None;
        let mut rerun = false;
        ui.horizontal(|ui| {
            ui.strong(&pinned.title);
            rerun = ui.button("Rerun").clicked();
            let previous = ui
                .add_enabled(pinned.selected > 0, egui::Button::new("Previous"))
                .clicked();
            let next = ui
                .add_enabled(
                    pinned.selected + 1 < pinned.hits.len(),
                    egui::Button::new("Next"),
                )
                .clicked();
            let selected = ui
                .add_enabled(!pinned.hits.is_empty(), egui::Button::new("Open"))
                .clicked();
            if previous || next || selected {
                pinned.selected = pinned
                    .selected
                    .saturating_add_signed(isize::from(next) - isize::from(previous));
                let hit = &pinned.hits[pinned.selected];
                open = Some((hit.path.clone(), hit.span));
            }
            ui.label(format!("{} matches", pinned.hits.len()));
            if pinned.limited {
                ui.colored_label(ui.visuals().warn_fg_color, "Results incomplete");
            }
        });
        ui.separator();
        let expanded_preview = ui.available_height() >= 225.
            && pinned
                .hits
                .get(pinned.selected)
                .is_some_and(|hit| hit.context.is_some());
        let list_height =
            (ui.available_height() - if expanded_preview { 120. } else { 34. }).max(38.0);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical()
                .id_salt("pinned-find-results")
                .max_height(list_height)
                .show_rows(ui, DETAIL_ROW_HEIGHT, pinned.hits.len(), |ui, rows| {
                    for index in rows {
                        let hit = &pinned.hits[index];
                        let location = if index == 0 || pinned.hits[index - 1].path != hit.path {
                            let relative = hit.path.strip_prefix(root).unwrap_or(&hit.path);
                            format!("{} · {}", relative.display(), hit.title)
                        } else {
                            hit.title.clone()
                        };
                        let detail = hit.excerpt.as_deref().unwrap_or(&hit.detail);
                        let row = labeled_row(
                            ui,
                            ("pinned", index),
                            &location,
                            pinned.selected == index,
                            None,
                            Some(RowDetail::Subtitle(detail)),
                        );
                        if row.clicked() {
                            pinned.selected = index;
                        }
                        if row.double_clicked() {
                            open = Some((hit.path.clone(), hit.span));
                        }
                    }
                });
        });
        if expanded_preview {
            project_match_preview(ui, pinned.hits.get(pinned.selected), 105.);
        } else {
            pinned.source_preview(ui, editor);
        }
        if rerun {
            if let Some(query) = pinned.query.clone() {
                self.index = None;
                self.apply_query(query);
                self.repin = true;
                ui.ctx().request_repaint();
            } else {
                self.usage_rerun = true;
            }
        }
        open
    }

    fn review_replacements(
        &self,
        ctx: &egui::Context,
        root: &Path,
        editor: &Editor,
        all: bool,
    ) -> io::Result<replacement::Review> {
        let pattern = self
            .found
            .pattern
            .clone()
            .ok_or_else(|| io::Error::other("Search before reviewing replacements."))?;
        let mut files: BTreeMap<PathBuf, Vec<Hit>> = BTreeMap::new();
        for (index, hit) in self.found.hits.iter().enumerate() {
            if (all && !self.excluded.contains(&index)) || (!all && self.selected == index) {
                files.entry(hit.path.clone()).or_default().push(hit.clone());
            }
        }
        replacement::Review::start(
            ctx,
            root,
            editor,
            files,
            pattern,
            self.regex,
            self.replacement.clone(),
        )
    }
}

impl PinnedResults {
    fn source_preview(&mut self, ui: &mut egui::Ui, editor: &Editor) {
        let Some(hit) = self.hits.get(self.selected) else {
            return;
        };
        if let Some(excerpt) = &hit.excerpt {
            ui.label(RichText::new(excerpt).monospace().small());
            return;
        }
        let Some(span) = hit.span else { return };
        let line = span.start.line as usize;
        if let Some(doc) = editor.documents().iter().find(|doc| doc.path == hit.path) {
            if let Some(excerpt) = doc.text.lines().nth(line) {
                ui.label(
                    RichText::new(excerpt.trim().chars().take(240).collect::<String>())
                        .monospace()
                        .small(),
                );
            }
            return;
        }
        if self
            .preview
            .as_ref()
            .is_none_or(|preview| preview.selected != self.selected)
        {
            let path = hit.path.clone();
            let ctx = ui.ctx().clone();
            let viewport = ctx.viewport_id();
            let (sender, receiver) = mpsc::channel();
            let worker = thread::Builder::new()
                .name("sill-find-preview".into())
                .spawn(move || {
                    let excerpt = read_search_source(&path).ok().and_then(|text| {
                        text.lines()
                            .nth(line)
                            .map(|line| line.trim().chars().take(240).collect::<String>())
                    });
                    if sender.send(excerpt).is_ok() {
                        ctx.request_repaint_of(viewport);
                    }
                });
            self.preview = Some(SourcePreview {
                selected: self.selected,
                receiver: worker.ok().map(|_| receiver),
                answer: None,
            });
        }
        if let Some(preview) = &mut self.preview {
            if let Some(receiver) = &preview.receiver {
                match receiver.try_recv() {
                    Ok(excerpt) => {
                        preview.answer = excerpt;
                        preview.receiver = None;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => preview.receiver = None,
                    Err(mpsc::TryRecvError::Empty) => (),
                }
            }
            if let Some(excerpt) = &preview.answer {
                ui.label(RichText::new(excerpt).monospace().small());
            }
        }
    }
}

fn palette_rows<'a, A: Copy>(
    scope: Scope,
    query: &str,
    hits: &'a [Hit],
    commands: &'a [Command<A>],
    history: &ActionHistory,
    filter: actions::Filter,
) -> Vec<PaletteRow<'a, A>> {
    let mut rows = Vec::with_capacity(hits.len());
    let actions = scope == Scope::Actions || (scope == Scope::All && !query.trim().is_empty());
    if scope != Scope::Actions {
        rows.extend(
            hits.iter()
                .filter(|hit| hit.kind != HitKind::Text || scope != Scope::All)
                .map(PaletteRow::Hit),
        );
    }
    if actions {
        let mut matched: Vec<_> = commands
            .iter()
            .filter_map(|command| {
                history
                    .matches(
                        command,
                        query,
                        if scope == Scope::Actions {
                            filter
                        } else {
                            actions::Filter::All
                        },
                    )
                    .map(|score| (score, command))
            })
            .collect();
        matched.sort_by_key(|(score, command)| (*score, !command.enabled, command.name));
        rows.extend(
            matched
                .into_iter()
                .map(|(_, command)| PaletteRow::Action(command)),
        );
    }
    if scope == Scope::All {
        rows.extend(
            hits.iter()
                .filter(|hit| hit.kind == HitKind::Text)
                .map(PaletteRow::Hit),
        );
    }
    rows
}

fn group_index<A: Copy>(rows: &[PaletteRow<'_, A>], selected: usize, movement: isize) -> usize {
    let group = rows[selected].group();
    if movement > 0 {
        rows.iter()
            .enumerate()
            .skip(selected + 1)
            .find(|(_, row)| row.group() != group)
            .map_or(selected, |(index, _)| index)
    } else {
        let previous_group = rows[..selected]
            .iter()
            .rev()
            .find(|row| row.group() != group);
        previous_group
            .and_then(|row| {
                rows.iter()
                    .position(|candidate| candidate.group() == row.group())
            })
            .unwrap_or(0)
    }
}

fn command_aliases(name: &str) -> &'static str {
    match name {
        "Search Everywhere…" => "double shift goto anything quick open",
        "Find Action…" => "command palette",
        "Find Symbol…" => "go to class method declaration",
        "Find in Files…" => "project grep search across project",
        "Go to Line…" => "jump line column",
        "Format File" => "reformat code tidy",
        "Preferences…" => "system settings ide options",
        "Editor Theme…" => "color scheme appearance syntax highlighting",
        "Go to Definition" => "goto declaration jump source",
        "Find Usages" => "references",
        "Quick Fixes and Refactorings…" => "intentions alt enter refactor this code actions",
        "Keymap…" => "preferences settings keyboard shortcuts remap",
        "Run Anything…" => "double ctrl launch task shell scripts",
        _ => "",
    }
}

fn read_git_index(root: &Path, cancelled: &AtomicBool) -> io::Result<Vec<Hit>> {
    let branches = git_output(
        root,
        &[
            "for-each-ref",
            "--count=250",
            "--sort=-committerdate",
            "--format=%(objectname)%09%(refname:short)%09%(subject)",
            "refs/heads",
            "refs/remotes",
        ],
        cancelled,
    )?;
    let commits = if cancelled.load(Ordering::Relaxed) {
        String::new()
    } else {
        git_output(
            root,
            &["log", "-n250", "--no-show-signature", "--format=%H%x09%s"],
            cancelled,
        )
        .or_else(|error| {
            // An initialized repository can have no commits yet.
            if branches.is_empty() && error.kind() == io::ErrorKind::InvalidData {
                Ok(String::new())
            } else {
                Err(error)
            }
        })?
    };
    let mut index = Vec::new();
    for (lines, kind) in [(&branches, HitKind::Branch), (&commits, HitKind::Commit)] {
        for line in lines.lines() {
            let Some((reference, info)) = line.split_once('\t') else {
                continue;
            };
            if !matches!(reference.len(), 40 | 64)
                || !reference.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                continue;
            }
            let (name, description) = if kind == HitKind::Branch {
                info.split_once('\t').unwrap_or((info, ""))
            } else {
                (info, "")
            };
            let detail = if description.is_empty() {
                reference[..12].to_owned()
            } else {
                format!(
                    "{} · {}",
                    &reference[..12],
                    description.chars().take(180).collect::<String>()
                )
            };
            index.push(Hit {
                kind,
                path: root.to_path_buf(),
                title: name.chars().take(240).collect(),
                detail,
                span: None,
                bytes: 0..0,
                stamp: 0,
                excerpt: None,
                context: None,
                git_reference: Some(reference.into()),
            });
        }
    }
    Ok(index)
}

fn git_output(root: &Path, args: &[&str], cancelled: &AtomicBool) -> io::Result<String> {
    const LIMIT: u64 = 512 * 1024;
    let mut child = process::Command::new("git")
        .arg("--no-pager")
        .args(args)
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("Git stdout is piped");
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    let read = loop {
        if cancelled.load(Ordering::Relaxed) {
            break Err(io::Error::other("Git search was superseded."));
        }
        match stdout.read(&mut chunk) {
            Ok(0) => break Ok(()),
            Ok(size) => {
                if bytes.len() as u64 + size as u64 > LIMIT {
                    break Err(io::Error::other("Git search reached the output limit."));
                }
                bytes.extend_from_slice(&chunk[..size]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => break Err(error),
        }
    };
    drop(stdout);
    if read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    if !status.success() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Git could not read repository references.",
        ));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn filter_git(index: &[Hit], query: &str) -> Vec<Hit> {
    let mut ranked: Vec<_> = index
        .iter()
        .filter_map(|hit| {
            name_score(&hit.title, query)
                .or_else(|| name_score(hit.git_reference.as_deref().unwrap_or_default(), query))
                .map(|score| (hit, score))
        })
        .collect();
    ranked.sort_by_key(|(hit, score)| (hit.kind, *score));
    ranked.into_iter().map(|(hit, _)| hit.clone()).collect()
}

fn name_score(name: &str, query: &str) -> Option<u8> {
    let name = name.to_lowercase();
    let query = query.trim().to_lowercase();
    if name == query {
        Some(0)
    } else if name.starts_with(&query) {
        Some(1)
    } else if query.split_whitespace().all(|word| name.contains(word)) {
        Some(2)
    } else if query.split_whitespace().count() == 1 {
        let mut remaining = name.chars();
        query
            .chars()
            .all(|ch| remaining.any(|candidate| candidate == ch))
            .then_some(3)
    } else {
        None
    }
}

fn fingerprint(text: &(impl Hash + ?Sized)) -> u64 {
    let mut hash = DefaultHasher::new();
    text.hash(&mut hash);
    hash.finish()
}

struct LineIndex {
    starts: Vec<usize>,
    ascii: bool,
}

impl LineIndex {
    fn new(text: &str) -> Self {
        Self {
            starts: std::iter::once(0)
                .chain(text.match_indices('\n').map(|(byte, _)| byte + 1))
                .collect(),
            ascii: text.is_ascii(),
        }
    }

    fn span(&self, text: &str, range: &Range<usize>) -> Span {
        let position = |byte: usize| {
            let line = self.starts.partition_point(|&start| start <= byte) - 1;
            let prefix = text[self.starts[line]..byte].trim_end_matches('\r');
            let character = if self.ascii {
                prefix.len()
            } else {
                prefix.encode_utf16().count()
            };
            Position {
                line: line as u32,
                character: character as u32,
            }
        };
        Span {
            start: position(range.start),
            end: position(range.end),
        }
    }
}

fn preview(text: &str, range: &Range<usize>, line_start: usize) -> (String, Range<usize>) {
    let prefix = text[line_start..range.start]
        .chars()
        .rev()
        .take(55)
        .map(char::len_utf8)
        .sum::<usize>();
    let mut preview = String::new();
    if range.start - prefix > line_start {
        preview.push('…');
    }
    preview.push_str(&text[range.start - prefix..range.start]);
    let begin = preview.len();
    preview.extend(
        text[range.start..]
            .chars()
            .take_while(|&ch| ch != '\n')
            .take(155),
    );
    let content = preview.trim();
    let trim = preview.len() - preview.trim_start().len();
    let start = begin.saturating_sub(trim).min(content.len());
    let end = (begin + range.len())
        .saturating_sub(trim)
        .min(content.len());
    (content.into(), start..end)
}

#[derive(Clone)]
struct MatchContext {
    before: Option<String>,
    after: Option<String>,
    highlight: Range<usize>,
}

impl MatchContext {
    fn new(text: &str, index: &LineIndex, line: usize, highlight: Range<usize>) -> Self {
        let source_line = |index_line: usize| {
            let start = *index.starts.get(index_line)?;
            let end = index
                .starts
                .get(index_line + 1)
                .copied()
                .unwrap_or(text.len());
            Some(
                text[start..end]
                    .trim_end_matches(['\r', '\n'])
                    .chars()
                    .take(160)
                    .collect(),
            )
        };
        Self {
            before: line.checked_sub(1).and_then(source_line),
            after: source_line(line + 1),
            highlight,
        }
    }
}

fn project_match_preview(ui: &mut egui::Ui, hit: Option<&Hit>, height: f32) {
    crate::tool_window::preview_frame(ui.ctx()).show(ui, |ui| {
        ui.take_available_width();
        let Some(hit) = hit else {
            ui.weak("Select a match to preview it.");
            return;
        };
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 16.0), egui::Sense::hover());
            icons::paint_file_type(
                ui.painter(),
                rect.center(),
                &hit.path,
                theme::colors(ui.ctx()),
            );
            ui.add(egui::Label::new(RichText::new(&hit.detail).strong()).truncate())
                .on_hover_text(&hit.detail);
        });
        ui.separator();
        let (Some(context), Some(span)) = (&hit.context, hit.span) else {
            return;
        };
        egui::ScrollArea::both()
            .max_height((height - 41.0).max(20.0))
            .show(ui, |ui| {
                let line = span.start.line as usize + 1;
                let font = egui::FontId::monospace(12.0);
                let palette = theme::colors(ui.ctx());
                let mut paint_line =
                    |line_number: usize, content: &str, highlight: Option<&Range<usize>>| {
                        let mut job = egui::text::LayoutJob::default();
                        let format = egui::TextFormat::simple(font.clone(), palette.text);
                        job.append(
                            &format!("{line_number:>4}  "),
                            0.0,
                            egui::TextFormat::simple(font.clone(), palette.muted),
                        );
                        if let Some(range) = highlight
                            && let (Some(prefix), Some(matched), Some(suffix)) = (
                                content.get(..range.start),
                                content.get(range.clone()),
                                content.get(range.end..),
                            )
                        {
                            job.append(prefix, 0.0, format.clone());
                            job.append(
                                matched,
                                0.0,
                                egui::TextFormat {
                                    background: palette.active,
                                    color: palette.accent,
                                    ..format.clone()
                                },
                            );
                            job.append(suffix, 0.0, format);
                        } else {
                            job.append(content, 0.0, format);
                        }
                        ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Extend));
                    };
                if let Some(before) = &context.before {
                    paint_line(line - 1, before, None);
                }
                paint_line(line, &hit.title, Some(&context.highlight));
                if let Some(after) = &context.after {
                    paint_line(line + 1, after, None);
                }
            });
    });
}

fn has_symbols(syntax: Syntax) -> bool {
    matches!(
        syntax,
        Syntax::Rust | Syntax::Python | Syntax::JavaScript | Syntax::TypeScript | Syntax::Vue
    )
}

pub(crate) fn file_symbols(path: &Path, text: &str) -> Vec<(String, Span)> {
    let mut locations = Vec::new();
    let mut lines = None;
    symbols(path, text, "", |range| {
        let span = lines
            .get_or_insert_with(|| LineIndex::new(text))
            .span(text, &range);
        locations.push((text[range].to_owned(), span));
        locations.len() < MAX_RESULTS
    });
    locations
}

pub(crate) fn adjacent_method(
    path: &Path,
    text: &str,
    caret: usize,
    previous: bool,
) -> Option<usize> {
    let mut target = None;
    for_each_symbol(path, text, "", |_, declaration, kind| {
        if previous && declaration >= caret {
            return false;
        }
        if kind == DeclarationKind::Method && (previous || declaration > caret) {
            target = Some(declaration);
            return previous;
        }
        true
    });
    target
}

fn symbols(
    path: &Path,
    text: &str,
    query: &str,
    mut add: impl FnMut(Range<usize>) -> bool,
) -> bool {
    for_each_symbol(path, text, query, |name, _, _| add(name))
}

fn type_symbols(
    path: &Path,
    text: &str,
    query: &str,
    mut add: impl FnMut(Range<usize>) -> bool,
) -> bool {
    for_each_symbol(path, text, query, |name, _, kind| {
        kind != DeclarationKind::Type || add(name)
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeclarationKind {
    Method,
    Type,
    Other,
}

fn for_each_symbol(
    path: &Path,
    text: &str,
    query: &str,
    mut add: impl FnMut(Range<usize>, usize, DeclarationKind) -> bool,
) -> bool {
    static RUST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\b(?P<kind>fn|struct|enum|trait|type|mod|const|static|macro_rules!)[ \t]+(?:mut[ \t]+)?(?:r#)?(?P<name>[_\p{XID_Start}][\p{XID_Continue}]*)"
    ).unwrap()
    });
    static PYTHON: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?m)^[ \t]*(?:async[ \t]+)?(?P<kind>def|class)[ \t]+(?P<name>[_\p{XID_Start}][\p{XID_Continue}]*)"
    ).unwrap()
    });
    static WEB: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?m)(?:\b(?P<kind>function(?:[ \t]*\*)?|class|interface|enum|type|namespace|const|let|var)[ \t]+(?P<name>[$_\p{XID_Start}][$_\p{XID_Continue}]*)|^[ \t]*(?:(?:public|private|protected|static|async|override|get|set)[ \t]+)*(?P<method>[$_\p{XID_Start}][$_\p{XID_Continue}]*)[ \t]*\([^\r\n]*\)[ \t]*(?::[^\r\n{]+)?\{)"
    ).unwrap()
    });
    let syntax = Syntax::from_path(path);
    let regex = match syntax {
        Syntax::Rust => &*RUST,
        Syntax::Python => &*PYTHON,
        Syntax::JavaScript | Syntax::TypeScript | Syntax::Vue => &*WEB,
        _ => return true,
    };
    let mut token_end = 0;
    let mut token = TokenKind::Text;
    for capture in regex.captures_iter(text) {
        let found = capture
            .name("name")
            .or_else(|| capture.name("method"))
            .unwrap();
        if matches!(
            found.as_str(),
            "if" | "for" | "while" | "switch" | "catch" | "match" | "with" | "fn"
        ) || name_score(found.as_str(), query).is_none()
        {
            continue;
        }
        let declaration = capture.get(0).unwrap().start();
        let first = declaration + text[declaration..found.start()].len()
            - text[declaration..found.start()].trim_start().len();
        while token_end <= first {
            let scanned = token_end;
            let (length, kind) = syntax.token(&text[scanned..]);
            token_end = scanned + length;
            token = kind;
        }
        let kind = match capture.name("kind").map(|kind| kind.as_str()) {
            Some("fn" | "def") => DeclarationKind::Method,
            Some(kind) if kind.starts_with("function") => DeclarationKind::Method,
            Some("class" | "interface" | "struct" | "enum" | "trait" | "type") => {
                DeclarationKind::Type
            }
            _ if capture.name("method").is_some() => DeclarationKind::Method,
            _ => DeclarationKind::Other,
        };
        if !matches!(token, TokenKind::Comment | TokenKind::String)
            && !add(found.range(), first, kind)
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_searches_restore_filters_and_exclude_replacement_text() {
        let mut search = Search::default();
        search.show(Scope::Text, true, Some("user.*"));
        search.replacement = "private replacement".into();
        search.regex = true;
        search.file_mask = "*.rs".into();
        search.folder_scope = "src".into();
        let data = serde_json::to_string(&vec![search.current_query(); 20]).unwrap();
        assert!(!data.contains("private replacement"));
        let mut other = Search::default();
        other.restore_queries(serde_json::from_str(&data).unwrap());
        assert_eq!(other.saved_queries.len(), 12);
        other.apply_query(other.saved_queries[0].clone());
        assert!(other.current_query() == search.current_query());
        assert!(!other.replace);
    }

    #[test]
    fn text_replacement_fits_the_minimum_project_window() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut search = Search::default();
        let mut editor = Editor::default();
        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(710.0, 450.0));
        search.show(Scope::Text, true, None);
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    search.ui::<()>(ctx, project.path(), false, Arc::default(), &mut editor, &[]);
                },
            );
        }
        let bounds = ctx
            .memory(|memory| memory.area_rect(egui::Id::new("workspace-search")))
            .expect("search dialog");
        assert!(screen.shrink(8.0).contains_rect(bounds), "{bounds:?}");
        Ok(())
    }

    #[test]
    fn project_find_previews_a_selected_match_before_opening_it() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let path = root.join("notes.txt");
        std::fs::write(&path, "Context before\n    café and tea\nContext after\n")?;
        let mut search = Search::default();
        let mut editor = Editor::default();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::apply_style(&ctx);
        search.show(Scope::Text, false, Some("café"));
        search.start_search(&ctx, &root, &editor);
        let worker = search.running.take().unwrap();
        let update = worker
            .results
            .recv_timeout(Duration::from_secs(3))
            .map_err(io::Error::other)?;
        let WorkerUpdate::Done(found, _) = update else {
            panic!("expected one completed search");
        };
        search.found = found;
        let hit = &search.found.hits[0];
        let context = hit.context.as_ref().unwrap();
        assert_eq!(&hit.title[context.highlight.clone()], "café");
        assert_eq!(context.before.as_deref(), Some("Context before"));
        assert_eq!(context.after.as_deref(), Some("Context after"));
        let mut frame = |events| {
            let mut action = None;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(710.0, 450.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    action = search.ui::<()>(ctx, &root, false, Arc::default(), &mut editor, &[]);
                },
            );
            (output, action)
        };
        frame(Vec::new());
        let (output, action) = frame(Vec::new());
        assert!(action.is_none());
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        let find = |label: &str| {
            nodes
                .iter()
                .find(|(_, node)| node.label().is_some_and(|text| text.contains(label)))
                .map(|(id, _)| *id)
        };
        assert!(nodes.iter().any(|(_, node)| {
            node.value()
                .is_some_and(|text| text.contains("Context before"))
        }));
        assert!(find("Close search (Esc)").is_some());
        let row = find("café and tea, notes.txt:2").expect("keyboard-accessible match row");
        let (_, action) = frame(vec![egui::Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target: row,
                data: None,
            },
        )]);
        assert!(action.is_none());
        let (_, action) = frame(vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(
            matches!(action, Some(Choice::Open(file, Some(span))) if file == path && span.start.line == 1)
        );
        Ok(())
    }

    #[test]
    fn scope_shortcut_preserves_query() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let mut search = Search::default();
        let mut editor = Editor::default();
        let context = egui::Context::default();
        search.show(Scope::Actions, false, None);
        {
            let mut frame = |events| {
                let _ = context.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        search.ui::<()>(
                            ctx,
                            directory.path(),
                            false,
                            Arc::default(),
                            &mut editor,
                            &[],
                        );
                    },
                );
            };
            frame(Vec::new());
            frame(vec![egui::Event::Text("hello".into())]);
            frame(vec![egui::Event::Key {
                key: egui::Key::PageDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            }]);
        }
        assert!(search.scope == Scope::Text);
        assert_eq!(search.queries[Scope::Text as usize], "hello");
        Ok(())
    }

    #[test]
    fn the_action_palette_runs_a_filtered_command_with_enter() {
        let mut search = Search::default();
        let mut editor = Editor::default();
        let commands = [
            Command {
                name: "Format File",
                shortcut: String::new(),
                enabled: true,
                disabled_reason: None,
                action: 1,
            },
            Command {
                name: "Find Usages",
                shortcut: String::new(),
                enabled: true,
                disabled_reason: None,
                action: 2,
            },
        ];
        let context = egui::Context::default();
        search.show(Scope::Actions, false, None);
        let mut frame = |events| {
            let mut choice = None;
            let _ = context.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    choice = search.ui(
                        ctx,
                        Path::new("."),
                        false,
                        Arc::default(),
                        &mut editor,
                        &commands,
                    );
                },
            );
            choice
        };
        assert!(frame(Vec::new()).is_none());
        assert!(frame(vec![egui::Event::Text("form".into())]).is_none());
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(matches!(
            frame(vec![enter]),
            Some(Choice::Run(1, "Format File"))
        ));
    }

    #[test]
    fn symbols_exclude_comments_and_strings() {
        let source = "/* fn fake() {} */\nfn render_élan() { let s = \"fn fake()\"; }";
        let mut found = Vec::new();
        assert!(symbols(Path::new("main.rs"), source, "", |range| {
            found.push(&source[range]);
            true
        }));
        assert_eq!(found, ["render_élan"]);
    }

    #[test]
    fn all_search_publishes_paths_before_declarations_and_excludes_stale_queries() -> io::Result<()>
    {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let subfolder = root.join("Renderer");
        std::fs::create_dir(&subfolder)?;
        let path = root.join("RenderItem.rs");
        std::fs::write(&path, "fn render() {}")?;
        let stop = AtomicBool::new(false);
        let index = ProjectIndex::scan(&root, false, None, &stop);
        let query = Query {
            scope: Scope::All,
            root: root.clone(),
            text: "render".into(),
            show_hidden: false,
            all_text: true,
            open_files_only: false,
            folder: PathBuf::new(),
            mask: String::new(),
            pattern: Some(Regex::new("render").unwrap()),
            open: HashMap::new(),
            recent: HashMap::new(),
        };
        let mut published = None;
        let complete = query.run(&index, &stop, |names| published = Some(names));
        let names = published.unwrap().hits;
        assert!(
            names
                .iter()
                .any(|hit| hit.path == subfolder && hit.kind == HitKind::Directory)
        );
        assert!(
            names
                .iter()
                .any(|hit| hit.path == path && hit.kind == HitKind::File)
        );
        assert!(
            names
                .iter()
                .all(|hit| matches!(hit.kind, HitKind::Directory | HitKind::File))
        );
        assert!(complete.hits.iter().any(|hit| hit.kind == HitKind::Symbol));
        assert!(complete.hits.iter().any(|hit| hit.kind == HitKind::Text));

        let mut search = Search::default();
        search.show(Scope::Dependencies, false, None);
        search.queries[Scope::Dependencies as usize] = "render".into();
        search.supply_dependency_symbols("stale", Vec::new());
        assert!(!search.dependency_received);
        search.supply_dependency_symbols("render", Vec::new());
        assert!(search.dependency_received);
        Ok(())
    }

    #[test]
    fn quick_open_accepts_path_positions_and_camel_case_initials() {
        let (file, position) = file_destination("src/RenderItem.rs:8:12");
        assert_eq!(file, "src/RenderItem.rs");
        let start = position.unwrap().start;
        assert_eq!((start.line, start.character), (7, 11));
        assert!(file_score("RenderItem.rs", Path::new("src/RenderItem.rs"), "ri").is_some());
        assert_eq!(file_destination("file:0"), ("file:0", None));
    }

    #[test]
    fn replacements_need_apply_and_reject_stale_files() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        std::fs::write(&first, "saved")?;
        std::fs::write(&second, "original két")?;
        let mut editor = Editor::default();
        editor.open(&first)?;
        editor.stage_changes(&root, vec![first.clone()], |_, _| Ok("original one".into()))?;
        let mut search = Search::default();
        search.show(Scope::Text, true, Some(r"original (?P<name>\w+)"));
        search.regex = true;
        search.replacement = "updated ${name}".into();
        search.start_search(&egui::Context::default(), &root, &editor);
        let result = search
            .running
            .take()
            .unwrap()
            .results
            .recv_timeout(Duration::from_secs(3))
            .map_err(io::Error::other)?;
        let WorkerUpdate::Done(found, _) = result else {
            panic!("expected a completed text search");
        };
        search.found = found;
        assert_eq!(search.found.hits.len(), 2);
        let ctx = egui::Context::default();
        let review = search.review_replacements(&ctx, &root, &editor, true)?;
        assert!(
            review
                .finish_test(&root, &mut editor, |editor| {
                    assert_eq!(editor.active_document().unwrap().text, "original one");
                    assert_eq!(editor.documents().len(), 1);
                    std::fs::write(&second, "different").unwrap();
                })
                .is_err()
        );
        assert_eq!(editor.active_document().unwrap().text, "original one");
        std::fs::write(&second, "original két")?;
        let review = search.review_replacements(&ctx, &root, &editor, true)?;
        assert_eq!(
            review.finish_test(&root, &mut editor, |editor| {
                assert_eq!(editor.active_document().unwrap().text, "original one");
                assert_eq!(editor.documents().len(), 1);
            })?,
            2
        );
        assert_eq!(editor.active_document().unwrap().text, "updated one");
        assert_eq!(
            editor
                .documents()
                .iter()
                .find(|doc| doc.path == second)
                .unwrap()
                .text,
            "updated két"
        );
        assert_eq!(std::fs::read_to_string(&first)?, "saved");
        assert_eq!(std::fs::read_to_string(&second)?, "original két");
        Ok(())
    }
}
