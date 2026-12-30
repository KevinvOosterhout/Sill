use super::Widget;
use crate::{editor::Document, lsp::Span};
use eframe::egui;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

const PROJECT_INTERVAL: Duration = Duration::from_secs(8);
const FILE_INTERVAL: Duration = Duration::from_secs(8);
const EDIT_DELAY: Duration = Duration::from_millis(150);
const GRID_CELLS: usize = 30_000;

struct Worker<T> {
    ready: Receiver<T>,
    cancel: Arc<AtomicBool>,
}

impl<T: Send + 'static> Worker<T> {
    fn start(
        ctx: &egui::Context,
        work: impl FnOnce(&AtomicBool) -> T + Send + 'static,
    ) -> Option<Self> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancelled);
        let (send, ready) = mpsc::channel();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::Builder::new()
            .name("sill-status-widgets".into())
            .spawn(move || {
                let result = work(&worker_cancel);
                if !worker_cancel.load(Ordering::Relaxed) && send.send(result).is_ok() {
                    ctx.request_repaint_of(viewport);
                }
            })
            .ok()?;
        Some(Self {
            ready,
            cancel: cancelled,
        })
    }

    fn take(&self) -> Option<Option<T>> {
        match self.ready.try_recv() {
            Ok(result) => Some(Some(result)),
            Err(TryRecvError::Disconnected) => Some(None),
            Err(TryRecvError::Empty) => None,
        }
    }
}

impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileOptions {
    permissions: bool,
    schema: bool,
    grid: bool,
}

impl FileOptions {
    fn new(widgets: &BTreeSet<Widget>, path: &Path) -> Self {
        Self {
            permissions: widgets.contains(&Widget::ReadOnly),
            schema: widgets.contains(&Widget::JsonSchema)
                && path
                    .extension()
                    .is_some_and(|ext| ext == "json" || ext == "jsonc"),
            grid: (widgets.contains(&Widget::GridPosition)
                || widgets.contains(&Widget::Aggregator))
                && delimiter(path).is_some(),
        }
    }

    fn enabled(self) -> bool {
        self.permissions || self.schema || self.grid
    }
}

#[derive(PartialEq, Eq)]
struct FileKey {
    path: PathBuf,
    revision: u64,
    options: FileOptions,
}

impl FileKey {
    fn matches(&self, document: &Document, options: FileOptions) -> bool {
        self.path == document.path && self.revision == document.revision && self.options == options
    }
}

pub(super) struct ActiveFile {
    pub read_only: Option<bool>,
    pub schema: Option<Option<String>>,
    pub grid: Option<GridState>,
    cells: Vec<Cell>,
    selection: Option<Span>,
}

impl ActiveFile {
    fn sample(path: &Path, text: &str, options: FileOptions, cancel: &AtomicBool) -> Self {
        let read_only = options
            .permissions
            .then(|| {
                fs::metadata(path)
                    .ok()
                    .map(|metadata| metadata.permissions().readonly())
            })
            .flatten();
        let schema =
            (options.schema && !cancel.load(Ordering::Relaxed)).then(|| schema_reference(text));
        let cells = if options.grid && !cancel.load(Ordering::Relaxed) {
            delimiter(path)
                .and_then(|delimiter| grid_cells(text, delimiter))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Self {
            read_only,
            schema,
            grid: None,
            cells,
            selection: None,
        }
    }

    fn update_grid(&mut self, document: &Document) {
        if self.cells.is_empty() || self.selection == Some(document.selection) {
            return;
        }
        self.selection = Some(document.selection);
        self.grid = document
            .selection
            .bytes(&document.text)
            .and_then(|span| grid_status(&self.cells, span));
    }
}

#[derive(Clone, Copy)]
pub(super) struct GridState {
    pub row: usize,
    pub column: usize,
    pub stats: GridStats,
}

#[derive(Clone, Copy)]
pub(super) struct GridStats {
    pub count: usize,
    pub numeric: usize,
    pub sum: Option<f64>,
    pub minimum: f64,
    pub maximum: f64,
}

struct Cell {
    start: usize,
    end: usize,
    row: usize,
    column: usize,
    numeric: Option<f64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ProjectOptions {
    git: bool,
    memory: bool,
    mcp: bool,
    claude: bool,
}

impl ProjectOptions {
    fn new(widgets: &BTreeSet<Widget>, branch: Option<&str>) -> Self {
        Self {
            git: widgets.contains(&Widget::IncomingChanges) && branch.is_some(),
            memory: widgets.contains(&Widget::Memory),
            mcp: widgets.contains(&Widget::McpServer),
            claude: widgets.contains(&Widget::ClaudeUsage),
        }
    }

    fn enabled(self) -> bool {
        self.git || self.memory || self.mcp || self.claude
    }
}

#[derive(PartialEq, Eq)]
struct ProjectKey {
    options: ProjectOptions,
    branch: Option<String>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct ProjectStatus {
    pub incoming: Option<Incoming>,
    pub peak_memory: Option<u64>,
    pub mcp_servers: Option<usize>,
    pub claude: Option<Usage>,
}

#[derive(Clone, Copy)]
pub(super) struct Incoming {
    pub ahead: u64,
    pub behind: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    pub turns: usize,
}

impl ProjectStatus {
    fn sample(root: &Path, options: ProjectOptions, cancel: &AtomicBool) -> Self {
        let enabled = |option| option && !cancel.load(Ordering::Relaxed);
        Self {
            incoming: enabled(options.git)
                .then(|| git_incoming(root, cancel))
                .flatten(),
            peak_memory: enabled(options.memory).then(peak_memory_bytes).flatten(),
            mcp_servers: enabled(options.mcp)
                .then(|| super::super::mcp_menu::configured_server_count(root))
                .flatten(),
            claude: enabled(options.claude)
                .then(|| {
                    let home = std::env::var_os("CLAUDE_CONFIG_DIR")
                        .map(PathBuf::from)
                        .filter(|path| path.is_absolute())
                        .or_else(|| dirs::home_dir().map(|home| home.join(".claude")))?;
                    claude_usage(&home, root, cancel)
                })
                .flatten(),
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    file_key: Option<FileKey>,
    file_worker: Option<Worker<ActiveFile>>,
    file_status: Option<ActiveFile>,
    file_due: Option<Instant>,
    project_key: Option<ProjectKey>,
    project_worker: Option<Worker<ProjectStatus>>,
    project_status: Option<ProjectStatus>,
    project_due: Option<Instant>,
}

impl State {
    pub(super) fn stop(&mut self) {
        *self = Self::default();
    }

    pub(super) fn file(&self, active: Option<&Document>) -> Option<&ActiveFile> {
        let document = active?;
        let key = self.file_key.as_ref()?;
        key.matches(document, key.options)
            .then_some(self.file_status.as_ref())
            .flatten()
    }

    pub(super) fn project(&self, branch: Option<&str>) -> Option<&ProjectStatus> {
        if self.project_key.as_ref()?.branch.as_deref() == branch {
            self.project_status.as_ref()
        } else {
            None
        }
    }

    pub(super) fn poll(
        &mut self,
        root: &Path,
        doc: Option<&Document>,
        widgets: &BTreeSet<Widget>,
        branch: Option<&str>,
        ctx: &egui::Context,
    ) {
        let now = Instant::now();
        self.poll_file(doc, widgets, now, ctx);
        self.poll_project(root, widgets, branch, now, ctx);
    }

    fn poll_file(
        &mut self,
        doc: Option<&Document>,
        widgets: &BTreeSet<Widget>,
        now: Instant,
        ctx: &egui::Context,
    ) {
        let Some((document, options)) = doc
            .map(|doc| (doc, FileOptions::new(widgets, &doc.path)))
            .filter(|(_, opt)| opt.enabled())
        else {
            self.file_key = None;
            self.file_status = None;
            self.file_worker = None;
            self.file_due = None;
            return;
        };
        if !self
            .file_key
            .as_ref()
            .is_some_and(|key| key.matches(document, options))
        {
            self.file_key = Some(FileKey {
                path: document.path.clone(),
                revision: document.revision,
                options,
            });
            self.file_status = None;
            self.file_worker = None;
            self.file_due = Some(now + EDIT_DELAY);
        }
        if let Some(result) = self.file_worker.as_ref().and_then(Worker::take) {
            self.file_worker = None;
            self.file_status = result;
        }
        if let Some(file) = &mut self.file_status {
            file.update_grid(document);
        }
        if self.file_worker.is_none() && self.file_due.is_some_and(|due| due <= now) {
            let path = document.path.clone();
            let text = if options.schema || options.grid {
                document.text.clone()
            } else {
                String::new()
            };
            self.file_worker = Worker::start(ctx, move |cancel| {
                ActiveFile::sample(&path, &text, options, cancel)
            });
            self.file_due = options.permissions.then_some(now + FILE_INTERVAL);
        }
        if let Some(delay) = self
            .file_due
            .and_then(|due| due.checked_duration_since(now))
        {
            ctx.request_repaint_after(delay);
        }
    }

    fn poll_project(
        &mut self,
        root: &Path,
        widgets: &BTreeSet<Widget>,
        branch: Option<&str>,
        now: Instant,
        ctx: &egui::Context,
    ) {
        let options = ProjectOptions::new(widgets, branch);
        if !options.enabled() {
            self.project_key = None;
            self.project_worker = None;
            self.project_status = None;
            self.project_due = None;
            return;
        }
        if self
            .project_key
            .as_ref()
            .is_none_or(|key| key.options != options || key.branch.as_deref() != branch)
        {
            self.project_key = Some(ProjectKey {
                options,
                branch: branch.map(str::to_owned),
            });
            self.project_worker = None;
            self.project_status = None;
            self.project_due = Some(now);
        }
        if let Some(result) = self.project_worker.as_ref().and_then(Worker::take) {
            self.project_worker = None;
            self.project_status = result;
        }
        if self.project_worker.is_none() && self.project_due.is_some_and(|due| due <= now) {
            let root = root.to_path_buf();
            self.project_worker = Worker::start(ctx, move |cancel| {
                ProjectStatus::sample(&root, options, cancel)
            });
            self.project_due = Some(now + PROJECT_INTERVAL);
        }
        if let Some(delay) = self
            .project_due
            .and_then(|due| due.checked_duration_since(now))
        {
            ctx.request_repaint_after(delay);
        }
    }
}

fn delimiter(path: &Path) -> Option<u8> {
    let extension = path.extension()?.to_str()?;
    if extension.eq_ignore_ascii_case("csv") {
        Some(b',')
    } else if extension.eq_ignore_ascii_case("tsv") || extension.eq_ignore_ascii_case("tab") {
        Some(b'\t')
    } else {
        None
    }
}

fn grid_cells(text: &str, delimiter: u8) -> Option<Vec<Cell>> {
    let bytes = text.as_bytes();
    let mut cells = Vec::new();
    let mut row = 1;
    let mut column = 1;
    let mut start = 0;
    loop {
        if cells.len() >= GRID_CELLS {
            return None;
        }
        let marker = |byte| byte == delimiter || matches!(byte, b'\r' | b'\n');
        let end = if bytes.get(start) == Some(&b'"') {
            let mut cursor = start + 1;
            loop {
                let offset = bytes.get(cursor..)?.iter().position(|&byte| byte == b'"')?;
                cursor += offset + 1;
                if bytes.get(cursor) == Some(&b'"') {
                    cursor += 1;
                } else if bytes.get(cursor).is_none_or(|&byte| marker(byte)) {
                    break cursor;
                } else {
                    return None;
                }
            }
        } else {
            let tail = bytes.get(start..)?;
            let count = tail
                .iter()
                .position(|&byte| marker(byte))
                .unwrap_or(tail.len());
            if tail[..count].contains(&b'"') {
                return None;
            }
            start + count
        };
        let raw = text.get(start..end)?.trim();
        let number = raw
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .unwrap_or(raw);
        let numeric = number.parse::<f64>().ok().filter(|value| value.is_finite());
        cells.push(Cell {
            start,
            end,
            row,
            column,
            numeric,
        });
        match bytes.get(end).copied() {
            Some(marker) if marker == delimiter => {
                start = end + 1;
                column += 1;
            }
            Some(b'\n' | b'\r') => {
                row += 1;
                column = 1;
                start = if bytes[end..].starts_with(b"\r\n") {
                    end + 2
                } else {
                    end + 1
                };
            }
            _ => break,
        }
    }
    Some(cells)
}

fn grid_status(cells: &[Cell], span: Range<usize>) -> Option<GridState> {
    let index = cells.partition_point(|cell| cell.end < span.end);
    let current = cells.get(index).or_else(|| cells.last())?;
    let selected = if span.is_empty() {
        std::slice::from_ref(current)
    } else {
        let first = cells.partition_point(|cell| cell.end <= span.start);
        let last = cells.partition_point(|cell| cell.start < span.end);
        cells.get(first..last)?
    };
    let mut count = 0;
    let mut sum = 0.0;
    let mut minimum = f64::INFINITY;
    let mut maximum = f64::NEG_INFINITY;
    for value in selected.iter().filter_map(|cell| cell.numeric) {
        count += 1;
        sum += value;
        minimum = minimum.min(value);
        maximum = maximum.max(value);
    }
    Some(GridState {
        row: current.row,
        column: current.column,
        stats: GridStats {
            count: selected.len(),
            numeric: count,
            sum: (count > 0 && sum.is_finite()).then_some(sum),
            minimum,
            maximum,
        },
    })
}

fn schema_reference(source: &str) -> Option<String> {
    let parsed = serde_json::from_str::<serde_json::Value>(source)
        .or_else(|_| serde_json::from_str::<serde_json::Value>(&clean_jsonc(source)))
        .ok()?;
    let value = parsed.get("$schema")?.as_str()?.trim();
    (!value.is_empty() && value.len() <= 2048).then(|| value.to_owned())
}

fn clean_jsonc(source: &str) -> String {
    use crate::editor::{Syntax, TokenKind};
    let mut output = String::new();
    let mut rest = source;
    let mut comma = false;
    while !rest.is_empty() {
        let (size, kind) = Syntax::Json.token(rest);
        let (part, next) = rest.split_at(size);
        rest = next;
        if kind == TokenKind::Comment || part.trim().is_empty() {
            if !output.ends_with(' ') {
                output.push(' ');
            }
            continue;
        }
        if comma && part != "]" && part != "}" {
            output.push(',');
        }
        comma = part == ",";
        if !comma {
            output.push_str(part);
        }
    }
    output
}

fn git_incoming(root: &Path, cancel: &AtomicBool) -> Option<Incoming> {
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "rev-list",
            "--left-right",
            "--count",
            "HEAD...@{upstream}",
            "--",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(target_os = "macos")]
    crate::runner::add_macos_tool_paths(&mut command);
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if !cancel.load(Ordering::Relaxed) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut output = String::new();
    child.stdout?.take(128).read_to_string(&mut output).ok()?;
    let mut counts = output.split_whitespace().map(str::parse::<u64>);
    Some(Incoming {
        ahead: counts.next()?.ok()?,
        behind: counts.next()?.ok()?,
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(in crate::workspace) fn peak_memory_bytes() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // getrusage initializes the struct on success and the pointer is valid for writes.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return None;
    }
    let bytes = u64::try_from(unsafe { usage.assume_init() }.ru_maxrss).ok()?;
    #[cfg(target_os = "linux")]
    let bytes = bytes.saturating_mul(1024);
    (bytes > 0).then_some(bytes)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(in crate::workspace) fn peak_memory_bytes() -> Option<u64> {
    None
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeLine<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    cwd: Option<&'a str>,
    request_id: Option<&'a str>,
    #[serde(borrow)]
    message: Option<ClaudeMessage<'a>>,
}

#[derive(Deserialize)]
struct ClaudeMessage<'a> {
    id: Option<&'a str>,
    usage: Option<ClaudeTokens>,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default)]
struct ClaudeTokens {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
}

fn claude_usage(home: &Path, root: &Path, cancel: &AtomicBool) -> Option<Usage> {
    const MAX_TAIL: u64 = 256 * 1024;
    let root_text = root.to_str()?;
    let folder_name: String = root_text
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    let project_directory = home.join("projects").join(folder_name);
    let projects = home.join("projects").canonicalize().ok()?;
    let safe_directory = project_directory.canonicalize().ok()?;
    if safe_directory.parent() != Some(projects.as_path()) {
        return None;
    }
    let mut files = fs::read_dir(safe_directory)
        .ok()?
        .take(512)
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).ok()?;
            (metadata.is_file() && path.extension().is_some_and(|ext| ext == "jsonl"))
                .then(|| (metadata.modified().ok(), path))
        })
        .collect::<Vec<_>>();
    files.sort_unstable_by_key(|(time, _)| std::cmp::Reverse(*time));
    let mut dedup = BTreeMap::<String, ClaudeTokens>::new();
    for (_, path) in files.into_iter().take(8) {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        let Ok(metadata) = file.metadata() else {
            continue;
        };
        let start = metadata.len().saturating_sub(MAX_TAIL);
        if file.seek(SeekFrom::Start(start)).is_err() {
            continue;
        }
        let mut bytes = Vec::new();
        if file.take(MAX_TAIL).read_to_end(&mut bytes).is_err() {
            continue;
        }
        for (index, line) in bytes
            .split(|&byte| byte == b'\n')
            .enumerate()
            .skip(usize::from(start != 0))
        {
            let Ok(entry) = serde_json::from_slice::<ClaudeLine<'_>>(line) else {
                continue;
            };
            if entry.kind != "assistant" || entry.cwd != Some(root_text) {
                continue;
            }
            if let Some(message) = entry.message
                && let Some(tokens) = message.usage
            {
                let key = message
                    .id
                    .or(entry.request_id)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{}:{index}", path.display()));
                dedup.insert(key, tokens);
            }
        }
    }
    if dedup.is_empty() {
        return None;
    }
    let mut usage = Usage {
        turns: dedup.len(),
        ..Usage::default()
    };
    for tokens in dedup.values() {
        usage.input = usage.input.saturating_add(tokens.input_tokens);
        usage.output = usage.output.saturating_add(tokens.output_tokens);
        usage.cache_read = usage
            .cache_read
            .saturating_add(tokens.cache_read_input_tokens);
        usage.cache_creation = usage
            .cache_creation
            .saturating_add(tokens.cache_creation_input_tokens);
    }
    Some(usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_respects_quoted_delimiters_and_record_boundaries() {
        let text = "label,qty,total\r\n\"red, blue\",3,7\r\n\"line\nwrap\",2,5";
        let cells = grid_cells(text, b',').unwrap();
        let start = text.find(",3,").unwrap() + 1;
        let end = text.find(",7").unwrap() + 2;
        let grid = grid_status(&cells, start..end).unwrap();
        assert_eq!(
            (grid.row, grid.column, grid.stats.count, grid.stats.sum),
            (2, 3, 2, Some(10.0))
        );
        let eof = grid_status(&cells, text.len()..text.len()).unwrap();
        assert_eq!((eof.row, eof.column), (3, 3));
    }

    #[test]
    fn schema_reads_jsonc_without_treating_comments_as_fields() {
        assert_eq!(
            schema_reference(
                r#"{ // "$schema": "not-a-schema",
            "$schema": "./schemas/controller.json", "flag": true, }"#
            )
            .as_deref(),
            Some("./schemas/controller.json")
        );
    }

    #[test]
    fn usage_deduplicates_turns_and_skips_a_different_worktree() -> std::io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = Path::new("/project");
        let project_folder = temporary.path().join("projects/-project");
        fs::create_dir_all(&project_folder)?;
        fs::write(
            project_folder.join("example.jsonl"),
            concat!(
                "{\"type\":\"assistant\",\"cwd\":\"/project\",\"message\":{\"id\":\"one\",\"usage\":{\"input_tokens\":4,\"output_tokens\":1}}}\n",
                "{\"type\":\"assistant\",\"cwd\":\"/project\",\"message\":{\"id\":\"one\",\"usage\":{\"input_tokens\":4,\"output_tokens\":3,\"cache_read_input_tokens\":20}}}\n",
                "{\"type\":\"assistant\",\"cwd\":\"/other\",\"message\":{\"id\":\"two\",\"usage\":{\"input_tokens\":10,\"output_tokens\":7}}}\n",
            ),
        )?;
        assert_eq!(
            claude_usage(temporary.path(), root, &AtomicBool::new(false)),
            Some(Usage {
                turns: 1,
                input: 4,
                output: 3,
                cache_read: 20,
                cache_creation: 0,
            })
        );
        Ok(())
    }
}
