use super::{Hit, fingerprint};
use crate::{
    editor::{Document, DraftFormat, Editor, MAX_FILE_BYTES, check_source, read_file_bytes},
    git::ReviewPatch,
    theme::{self, dialog},
};
use eframe::egui;
use regex::Regex;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, TryRecvError},
    },
    thread,
};

const MAX_PREVIEW_BYTES: usize = 48 * 1024 * 1024;

struct OpenSource {
    format: DraftFormat,
    base: usize,
    text: String,
    disk: Arc<Vec<u8>>,
}

impl From<&Document> for OpenSource {
    fn from(doc: &Document) -> Self {
        Self {
            format: doc.recovery_formats().1,
            base: doc.saved_text().len(),
            text: doc.text.clone(),
            disk: doc.disk_snapshot(),
        }
    }
}

#[derive(Clone)]
struct Query {
    pattern: Regex,
    regex: bool,
    replacement: String,
}

struct Edit {
    old: Range<usize>,
    new: Range<usize>,
    line: usize,
    removed_breaks: usize,
    added_breaks: usize,
}

#[derive(Clone)]
struct FileChange {
    format: DraftFormat,
    included: Vec<bool>,
    blocked: Option<String>,
    base: usize,
    source: u64,
    disk: u64,
    before: Arc<str>,
    after: Arc<str>,
    edits: Arc<[Edit]>,
    patch: Arc<ReviewPatch>,
}

impl FileChange {
    fn count(&self) -> usize {
        self.included.iter().filter(|v| **v).count()
    }

    fn selected(&self) -> impl Iterator<Item = &Edit> {
        self.edits
            .iter()
            .zip(&self.included)
            .filter_map(|(edit, on)| on.then_some(edit))
    }

    fn size(&self) -> usize {
        self.selected()
            .fold(self.before.len(), |n, e| n - e.old.len() + e.new.len())
    }

    fn memory(&self) -> usize {
        self.before.len()
            + self.after.len()
            + self.patch.text().len()
            + self.edits.len() * std::mem::size_of::<Edit>()
    }

    fn output(&self) -> io::Result<String> {
        let size = self.size();
        if size > MAX_FILE_BYTES {
            return Err(file_limit());
        }
        let mut result = String::with_capacity(size);
        let mut cursor = 0;
        for edit in self.selected() {
            result.push_str(&self.before[cursor..edit.old.start]);
            result.push_str(&self.after[edit.new.clone()]);
            cursor = edit.old.end;
        }
        result.push_str(&self.before[cursor..]);
        check_source(result.as_bytes())?;
        self.format.check_size(&result)?;
        Ok(result)
    }
}

struct Checked {
    format: DraftFormat,
    source: u64,
    disk: u64,
    text: String,
}

type Changes = BTreeMap<PathBuf, FileChange>;
type ValidatedChanges = (BTreeMap<PathBuf, Checked>, BTreeMap<PathBuf, Document>);

struct Refresh {
    path: PathBuf,
    revision: Option<u64>,
    result: mpsc::Receiver<io::Result<(Changes, Option<Document>)>>,
}

pub(super) struct Review {
    result: mpsc::Receiver<io::Result<Changes>>,
    cancelled: Arc<AtomicBool>,
    changes: Option<Changes>,
    applying: Option<mpsc::Receiver<io::Result<ValidatedChanges>>>,
    selected: usize,
    query: Query,
    refreshing: Option<Refresh>,
    notice: Option<String>,
    reveal: bool,
    tree: FileTree,
}

pub(super) enum Outcome {
    Pending,
    Cancel,
    Applied(io::Result<usize>),
}

impl Drop for Review {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Review {
    pub(super) fn start(
        ctx: &egui::Context,
        root: &Path,
        editor: &Editor,
        files: BTreeMap<PathBuf, Vec<Hit>>,
        pattern: Regex,
        regex: bool,
        replacement: String,
    ) -> io::Result<Self> {
        let mut open = HashMap::new();
        let mut bytes = 0;
        for doc in editor
            .documents()
            .iter()
            .filter(|doc| files.contains_key(&doc.path))
        {
            bytes += doc.text.len();
            if bytes > MAX_PREVIEW_BYTES {
                return Err(preview_limit());
            }
            open.insert(doc.path.clone(), OpenSource::from(doc));
        }
        let query = Query {
            pattern: pattern.clone(),
            regex,
            replacement: replacement.clone(),
        };
        let root = root.to_path_buf();
        let (sender, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let viewport = ctx.viewport_id();
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("sill-replacement-preview".into())
            .spawn(move || {
                let files = prepare(&root, files, open, &pattern, regex, &replacement, &stop);
                if !stop.load(Ordering::Relaxed) && sender.send(files).is_ok() {
                    ctx.request_repaint_of(viewport);
                }
            })?;
        Ok(Self {
            result,
            cancelled,
            changes: None,
            applying: None,
            selected: 0,
            query,
            refreshing: None,
            notice: None,
            reveal: false,
            tree: FileTree::default(),
        })
    }

    #[cfg(test)]
    pub(super) fn finish_test(
        self,
        root: &Path,
        editor: &mut Editor,
        before_apply: impl FnOnce(&mut Editor),
    ) -> io::Result<usize> {
        let changes = self
            .result
            .recv_timeout(std::time::Duration::from_secs(3))
            .map_err(io::Error::other)??;
        before_apply(editor);
        let validated = validate(root, open_paths(editor, &changes), changes, &self.cancelled)?;
        apply_changes(editor, validated)
    }

    fn refresh(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        editor: &Editor,
        path: PathBuf,
    ) -> io::Result<()> {
        let doc = editor.documents().iter().find(|doc| doc.path == path);
        let dirty = editor.resource_is_dirty(&path);
        let revision = doc.map(|d| d.revision);
        let mut open = HashMap::new();
        if let Some(doc) = doc.filter(|_| dirty) {
            open.insert(path.clone(), OpenSource::from(doc));
        }
        let target = path.clone();
        let query = self.query.clone();
        let root = root.to_path_buf();
        let files = BTreeMap::from([(path.clone(), Vec::new())]);
        let stop = self.cancelled.clone();
        let viewport = ctx.viewport_id();
        let ctx = ctx.clone();
        let (send, receive) = mpsc::channel();
        thread::Builder::new()
            .name("sill-refresh-replacements".into())
            .spawn(move || {
                let result = (|| {
                    let reload = if revision.is_some() && !dirty {
                        if !target.starts_with(&root) || target.canonicalize()? != target {
                            return Err(stale(&target));
                        }
                        let disk = Document::read(target.clone())?;
                        open.insert(target, OpenSource::from(&disk));
                        Some(disk)
                    } else {
                        None
                    };
                    let changes = prepare(
                        &root,
                        files,
                        open,
                        &query.pattern,
                        query.regex,
                        &query.replacement,
                        &stop,
                    )?;
                    Ok((changes, reload))
                })();
                if send.send(result).is_ok() {
                    ctx.request_repaint_of(viewport);
                }
            })?;
        self.refreshing = Some(Refresh {
            path,
            revision,
            result: receive,
        });
        Ok(())
    }

    fn poll_refresh(&mut self, editor: &mut Editor) -> io::Result<()> {
        let Some(Refresh {
            path,
            revision,
            result: rx,
        }) = &self.refreshing
        else {
            return Ok(());
        };
        let result = match rx.try_recv() {
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => Err(io::Error::other("Refresh interrupted. Retry.")),
            Ok(result) => result,
        };
        let path = path.clone();
        let revision = *revision;
        self.refreshing = None;
        let (mut updated, reload) = result?;
        if editor
            .documents()
            .iter()
            .find(|doc| doc.path == path)
            .map(|d| d.revision)
            != revision
        {
            return Err(stale(&path));
        }
        let changes = self.changes.as_mut().unwrap();
        let others = changes.iter().filter(|(p, _)| **p != path).map(|(_, c)| c);
        let mut matches = 0;
        let mut bytes = 0;
        for change in others.chain(updated.values()) {
            matches += change.edits.len();
            bytes += change.memory();
        }
        if bytes > MAX_PREVIEW_BYTES || matches > super::MAX_RESULTS {
            return Err(io::Error::other(
                "Refresh exceeds the review limits. Narrow the search.",
            ));
        }
        if let (Some(revision), Some(doc)) = (revision, reload)
            && !editor.refresh_clean_tab(revision, doc)
        {
            return Err(stale(&path));
        }
        self.notice = Some(if let Some(change) = updated.remove(&path) {
            changes.insert(path, change);
            "Refreshed all matches in this file. Select the changes you want to apply.".into()
        } else {
            changes.remove(&path);
            self.selected = self.selected.min(changes.len().saturating_sub(1));
            "No remaining replacements in the refreshed file.".into()
        });
        Ok(())
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context, root: &Path, editor: &mut Editor) -> Outcome {
        if let Some(applying) = &self.applying {
            let result = match applying.try_recv() {
                Ok(result) => Some(result.and_then(|changes| apply_changes(editor, changes))),
                Err(TryRecvError::Disconnected) => {
                    Some(Err(io::Error::other("Check interrupted. Try again.")))
                }
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.applying = None;
                match result {
                    Ok(count) => return Outcome::Applied(Ok(count)),
                    Err(error) => self.notice = Some(error.to_string()),
                }
            }
        }
        if let Err(error) = self.poll_refresh(editor) {
            self.notice = Some(error.to_string());
        }
        if self.changes.is_none() {
            match self.result.try_recv() {
                Ok(Ok(changes)) => self.changes = Some(changes),
                Ok(Err(error)) => return Outcome::Applied(Err(error)),
                Err(TryRecvError::Disconnected) => {
                    return Outcome::Applied(Err(io::Error::other(
                        "The replacement preview stopped. Try again.",
                    )));
                }
                Err(TryRecvError::Empty) => (),
            }
        }
        let mut cancel = false;
        let mut apply = false;
        let mut refresh = None;
        let mut ready = false;
        let busy = self.refreshing.is_some() || self.applying.is_some();
        let result = dialog::show(ctx, egui::Id::new("replace-in-files-review"), 1020., |ui| {
            cancel = dialog::search_header(ui, "Review Replacements");
            if let Some(text) = &self.notice {
                ui.colored_label(ui.visuals().warn_fg_color, text);
            }
            match &mut self.changes {
                Some(changes) if changes.is_empty() => {
                    ui.label("The replacement produces no changes.");
                }
                Some(changes) if !busy => {
                    let step = ctx.input_mut(|i| {
                        i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowDown) as isize
                            - i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowUp) as isize
                    });
                    if step != 0 {
                        self.selected = (self.selected as isize + step)
                            .rem_euclid(changes.len() as isize)
                            as usize;
                        self.reveal = true;
                    }
                    ui.horizontal_wrapped(|ui| {
                        for (label, include) in [("Include all", true), ("Exclude all", false)] {
                            if ui.small_button(label).clicked() {
                                for change in changes.values_mut() {
                                    change.included.fill(include);
                                }
                            }
                        }
                        if ui
                            .small_button("Refresh file")
                            .on_hover_text(
                                "Rescan this file. Its refreshed matches start unchecked.",
                            )
                            .clicked()
                        {
                            refresh = self.tree.paths.get(self.selected).cloned();
                        }
                        ui.weak("Alt+↑/↓ file · Shift+F7 / F7 change · Alt+Enter toggle");
                    });
                    let height = dialog::remaining_height(ui, 140.).clamp(94., 540.);
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_height(height);
                            crate::tool_window::split_at(
                                ui,
                                (ui.available_width() * 0.3).min(300.),
                                |list, detail| {
                                    self.tree.ui(
                                        list,
                                        root,
                                        changes,
                                        &mut self.selected,
                                        self.reveal,
                                    );
                                    self.reveal = false;
                                    let path = &self.tree.paths[self.selected];
                                    let file = changes.get_mut(path).unwrap();
                                    let label = path
                                        .strip_prefix(root)
                                        .unwrap_or(path)
                                        .display()
                                        .to_string();
                                    detail
                                        .add(
                                            egui::Label::new(egui::RichText::new(&label).strong())
                                                .truncate(),
                                        )
                                        .on_hover_text(label);
                                    file.patch.edit_review(detail, path, &mut file.included);
                                },
                            );
                        },
                    );
                    ui.separator();
                    ready = summary(ui, root, editor, changes);
                }
                _ => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if self.applying.is_some() {
                            "Checking files…"
                        } else if busy {
                            "Refreshing matches…"
                        } else {
                            "Preparing file changes…"
                        });
                    });
                }
            }
            dialog::footer(ui, |ui| {
                apply = theme::primary_action(ui, ready, "Apply Replacements").clicked();
                cancel |= ui.add(theme::action_button("Cancel")).clicked();
            });
        });
        if cancel || result.should_close() {
            return Outcome::Cancel;
        }
        if let Some(path) = refresh {
            self.notice = self
                .refresh(ctx, root, editor, path)
                .err()
                .map(|e| e.to_string());
            ctx.request_repaint();
        }
        if apply && let Some(changes) = &self.changes {
            let selected = changes
                .iter()
                .filter(|(_, c)| c.count() > 0)
                .map(|(p, c)| (p.clone(), c.clone()))
                .collect();
            self.notice = None;
            match self.start_apply(ctx, root, editor, selected) {
                Ok(result) => self.applying = Some(result),
                Err(error) => self.notice = Some(error.to_string()),
            }
            ctx.request_repaint();
        }
        Outcome::Pending
    }

    fn start_apply(
        &self,
        ctx: &egui::Context,
        root: &Path,
        editor: &Editor,
        changes: Changes,
    ) -> io::Result<mpsc::Receiver<io::Result<ValidatedChanges>>> {
        let root = root.to_path_buf();
        let open = open_paths(editor, &changes);
        let stop = self.cancelled.clone();
        let viewport = ctx.viewport_id();
        let ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("sill-replacement-validation".into())
            .spawn(move || {
                let result = validate(&root, open, changes, &stop);
                if !stop.load(Ordering::Relaxed) && sender.send(result).is_ok() {
                    ctx.request_repaint_of(viewport);
                }
            })?;
        Ok(receiver)
    }
}

fn prepare(
    root: &Path,
    files: BTreeMap<PathBuf, Vec<Hit>>,
    mut open: HashMap<PathBuf, OpenSource>,
    pattern: &Regex,
    regex: bool,
    replacement: &str,
    stop: &AtomicBool,
) -> io::Result<Changes> {
    let groups: HashMap<_, _> = pattern
        .capture_names()
        .enumerate()
        .filter_map(|(index, name)| Some((name?, index)))
        .collect();
    let mut changes = BTreeMap::new();
    let mut bytes = 0;
    for (path, hits) in files {
        if stop.load(Ordering::Relaxed) {
            return Err(io::Error::other("Replacement preview canceled."));
        }
        if !path.starts_with(root) || path.canonicalize()? != path {
            return Err(stale(&path));
        }
        let disk = read_file_bytes(&path)?;
        let (source, format, base) = if let Some(source) = open.remove(&path) {
            if disk != *source.disk {
                return Err(stale(&path));
            }
            (source.text, source.format, source.base)
        } else {
            let (source, format) = DraftFormat::decode(&disk)?;
            let base = source.len();
            (source, format, base)
        };
        bytes += source.len();
        if bytes > MAX_PREVIEW_BYTES {
            return Err(preview_limit());
        }
        let stamp = fingerprint(source.as_str());
        let refresh = hits.is_empty();
        let ranges = if refresh {
            let ranges = pattern
                .find_iter(&source)
                .take(super::MAX_RESULTS + 1)
                .map(|m| m.range())
                .collect::<Vec<_>>();
            if ranges.len() > super::MAX_RESULTS {
                return Err(io::Error::other(
                    "Too many matches to refresh. Narrow the search.",
                ));
            }
            ranges
        } else {
            if hits[0].stamp != stamp {
                return Err(stale(&path));
            }
            hits.into_iter().map(|hit| hit.bytes).collect()
        };
        let mut text = String::new();
        let mut end = 0;
        let mut edits = Vec::new();
        let mut patch = String::new();
        let mut line = 1;
        for range in ranges {
            if stop.load(Ordering::Relaxed) {
                return Err(io::Error::other("Canceled"));
            }
            line += breaks(&source[end..range.start]);
            let capture = pattern
                .captures_at(&source, range.start)
                .filter(|capture| capture.get(0).is_some_and(|found| found.range() == range))
                .ok_or_else(|| stale(&path))?;
            text.push_str(&source[end..range.start]);
            let start = text.len();
            if regex {
                let mut overflow = false;
                regex_automata::util::interpolate::string(
                    replacement,
                    |index, output| {
                        if let Some(value) = capture.get(index) {
                            if output.len() + value.len() > MAX_FILE_BYTES {
                                overflow = true;
                            } else {
                                output.push_str(value.as_str());
                            }
                        }
                    },
                    |name| groups.get(name).copied(),
                    &mut text,
                );
                if overflow {
                    return Err(file_limit());
                }
            } else {
                text.push_str(replacement);
            }
            if text.len() > MAX_FILE_BYTES {
                return Err(file_limit());
            }
            let removed_breaks = breaks(&source[range.clone()]);
            if source[range.clone()] != text[start..] {
                let edit = Edit {
                    old: range.clone(),
                    new: start..text.len(),
                    line,
                    removed_breaks,
                    added_breaks: breaks(&text[start..]),
                };
                append_hunk(&mut patch, &source, &text, &edit);
                edits.push(edit);
            }
            end = range.end;
            line += removed_breaks;
        }
        text.push_str(&source[end..]);
        check_source(text.as_bytes())?;
        if text == source {
            continue;
        }
        let blocked = std::fs::metadata(&path)?
            .permissions()
            .readonly()
            .then(|| "Read-only file.".to_owned());
        let change = FileChange {
            format,
            included: vec![!refresh; edits.len()],
            blocked,
            base,
            source: stamp,
            disk: fingerprint(disk.as_slice()),
            before: source.into(),
            after: text.into(),
            edits: edits.into(),
            patch: Arc::new(ReviewPatch::new(patch)),
        };
        bytes += change.memory() - change.before.len();
        if bytes > MAX_PREVIEW_BYTES {
            return Err(preview_limit());
        }
        changes.insert(path, change);
    }
    Ok(changes)
}

fn open_paths(editor: &Editor, changes: &Changes) -> HashSet<PathBuf> {
    editor
        .documents()
        .iter()
        .filter(|doc| changes.contains_key(&doc.path))
        .map(|doc| doc.path.clone())
        .collect()
}

fn validate(
    root: &Path,
    open: HashSet<PathBuf>,
    changes: Changes,
    stop: &AtomicBool,
) -> io::Result<ValidatedChanges> {
    let mut unopened = BTreeMap::new();
    let mut checked = BTreeMap::new();
    for (path, change) in &changes {
        if stop.load(Ordering::Relaxed) {
            return Err(io::Error::other("Replacement review canceled."));
        }
        if !path.starts_with(root) || path.canonicalize()? != *path {
            return Err(stale(path));
        }
        if std::fs::metadata(path)?.permissions().readonly() {
            return Err(io::Error::other(format!(
                "{} is read-only. Exclude it and retry.",
                path.display()
            )));
        }
        let disk = if open.contains(path) {
            fingerprint(read_file_bytes(path)?.as_slice())
        } else {
            let doc = Document::read(path.clone())?;
            let disk = fingerprint(doc.disk_snapshot().as_slice());
            unopened.insert(path.clone(), doc);
            disk
        };
        if disk != change.disk {
            return Err(stale(path));
        }
        checked.insert(
            path.clone(),
            Checked {
                format: change.format,
                source: change.source,
                disk: change.disk,
                text: change.output()?,
            },
        );
    }
    Ok((checked, unopened))
}

fn apply_changes(
    editor: &mut Editor,
    (mut changes, mut unopened): ValidatedChanges,
) -> io::Result<usize> {
    let paths = changes.keys().cloned().collect();
    editor.stage_document_edits(
        paths,
        |path| unopened.remove(&path).ok_or_else(|| stale(&path)),
        |doc| {
            let change = changes
                .remove(&doc.path)
                .expect("reviewed replacement path");
            if doc.recovery_formats().1 != change.format
                || fingerprint(doc.text.as_str()) != change.source
                || fingerprint(doc.disk_snapshot().as_slice()) != change.disk
            {
                return Err(stale(&doc.path));
            }
            Ok(change.text)
        },
    )
}

fn stale(path: &Path) -> io::Error {
    io::Error::other(format!(
        "{} changed. Refresh this file or resolve the disk conflict before retrying.",
        path.display()
    ))
}

fn file_limit() -> io::Error {
    io::Error::other("A replaced file would exceed the 2 MiB editor limit.")
}

fn preview_limit() -> io::Error {
    io::Error::other("The replacement preview exceeds 48 MiB. Narrow your search and try again.")
}

#[derive(Default)]
struct FileTree {
    paths: Vec<PathBuf>,
    collapsed: HashSet<PathBuf>,
    rows: Vec<TreeRow>,
}

enum TreeRow {
    Folder(PathBuf),
    File(usize),
}

impl FileTree {
    fn rebuild(&mut self, root: &Path) {
        self.rows.clear();
        let mut previous = root;
        for (index, path) in self.paths.iter().enumerate() {
            let folder = path.parent().unwrap_or(root);
            if folder != previous {
                self.rows.push(TreeRow::Folder(folder.to_owned()));
                previous = folder;
            }
            if !self.collapsed.contains(folder) {
                self.rows.push(TreeRow::File(index));
            }
        }
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        changes: &mut Changes,
        selected: &mut usize,
        reveal: bool,
    ) {
        // Refresh can remove a file. Rebuild only on membership or disclosure changes.
        if self.paths.len() != changes.len() {
            self.paths = changes.keys().cloned().collect();
            self.paths.sort_by(|a, b| a.parent().cmp(&b.parent()));
            self.rebuild(root);
        }
        let height = ui
            .spacing()
            .interact_size
            .y
            .max(ui.text_style_height(&egui::TextStyle::Button));
        let mut area = egui::ScrollArea::vertical().id_salt("review-files");
        if reveal {
            if let Some(folder) = self.paths[*selected].parent()
                && self.collapsed.remove(folder)
            {
                self.rebuild(root);
            }
            if let Some(index) = self
                .rows
                .iter()
                .position(|row| matches!(row, TreeRow::File(i) if i == selected))
            {
                let top = index as f32 * (height + ui.spacing().item_spacing.y);
                area = area.vertical_scroll_offset((top - ui.available_height() * 0.5).max(0.));
            }
        }
        let mut toggled = false;
        area.show_rows(ui, height, self.rows.len(), |ui, visible| {
            ui.set_width(ui.available_width());
            for row in &self.rows[visible] {
                match row {
                    TreeRow::Folder(folder) => {
                        let closed = self.collapsed.contains(folder);
                        let marker = if closed { "▶" } else { "▼" };
                        let name = folder
                            .strip_prefix(root)
                            .unwrap_or(folder)
                            .display()
                            .to_string();
                        if ui
                            .add(
                                egui::Button::new(format!("{marker} {name}"))
                                    .frame(false)
                                    .truncate(),
                            )
                            .on_hover_text(name)
                            .clicked()
                        {
                            if !self.collapsed.remove(folder) {
                                self.collapsed.insert(folder.clone());
                            }
                            toggled = true;
                        }
                    }
                    TreeRow::File(index) => {
                        let path = &self.paths[*index];
                        let relative = path.strip_prefix(root).unwrap_or(path);
                        let change = changes.get_mut(path).unwrap();
                        let count = change.count();
                        let mut checked = count > 0;
                        let name = relative.file_name().unwrap_or_default().to_string_lossy();
                        ui.push_id(path, |ui| {
                            ui.horizontal(|ui| {
                                let toggle = ui.add(
                                    egui::Checkbox::without_text(&mut checked)
                                        .indeterminate(count > 0 && count < change.edits.len()),
                                );
                                ui.ctx().accesskit_node_builder(toggle.id, |node| {
                                    node.set_label(format!("Include {}", relative.display()))
                                });
                                if toggle.changed() {
                                    change.included.fill(checked);
                                }
                                let label = format!("{count}/{}  {name}", change.edits.len());
                                if ui
                                    .add(
                                        egui::Button::selectable(*selected == *index, label)
                                            .truncate(),
                                    )
                                    .on_hover_text(relative.display().to_string())
                                    .clicked()
                                {
                                    *selected = *index;
                                }
                            })
                        });
                    }
                }
            }
        });
        if toggled {
            self.rebuild(root);
        }
    }
}

fn summary(ui: &mut egui::Ui, root: &Path, editor: &Editor, changes: &Changes) -> bool {
    let (mut files, mut matches, mut added, mut removed) = (0, 0, 0, 0);
    let mut blocked = None;
    let impact = editor.batch_impact(changes.iter().filter(|(_, c)| c.count() > 0).map(
        |(path, c)| {
            files += 1;
            let mut last = 0;
            for edit in c.selected() {
                matches += 1;
                let first = usize::from(edit.line != last);
                removed += first + edit.removed_breaks;
                added += first + edit.added_breaks;
                last = edit.line + edit.removed_breaks;
            }
            let size = c.size();
            if let Some(reason) = c
                .blocked
                .as_deref()
                .or((size > MAX_FILE_BYTES).then_some("Result exceeds 2 MiB."))
            {
                blocked = Some((path, reason));
            }
            (path.as_path(), c.before.len(), c.base, size)
        },
    ));
    ui.label(format!(
        "Files: {files} of {} · Matches: {matches} · Affected lines: +{added} −{removed}",
        changes.len()
    ));
    if let Some((path, reason)) = blocked {
        ui.colored_label(
            ui.visuals().error_fg_color,
            format!(
                "{} · {reason} Exclude this file or resolve the issue and refresh.",
                path.strip_prefix(root).unwrap_or(path).display()
            ),
        );
    }
    impact.review(ui) && files > 0 && blocked.is_none()
}

fn breaks(s: &str) -> usize {
    s.bytes().filter(|&b| b == b'\n').count()
}

// A hunk represents one independently selectable edit, including adjacent matches on one line.
fn append_hunk(out: &mut String, before: &str, after: &str, edit: &Edit) {
    use std::fmt::Write;
    let prefix = &before[..edit.old.start];
    let start = prefix
        .char_indices()
        .rev()
        .take(64)
        .take_while(|(_, c)| *c != '\n')
        .last()
        .map_or(prefix.len(), |(i, _)| i);
    let left = &prefix[start..];
    let right = before[edit.old.end..]
        .chars()
        .take(80)
        .take_while(|&c| c != '\n')
        .collect::<String>();
    let _ = writeln!(
        out,
        "@@ -{},1 +{},1 @@ byte {}",
        edit.line, edit.line, edit.old.start
    );
    for (sign, value) in [
        ('-', &before[edit.old.clone()]),
        ('+', &after[edit.new.clone()]),
    ] {
        let mut chars = value.chars();
        let snippet = chars
            .by_ref()
            .take(800)
            .collect::<String>()
            .replace('\n', "↵");
        let more = if chars.next().is_some() { "…" } else { "" };
        let _ = writeln!(out, "{sign}{left}{snippet}{more}{right}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Duration};

    #[test]
    fn refresh_does_not_discard_edits_made_while_loading() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let path = root.join("open.txt");
        fs::write(&path, "original")?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        let ctx = egui::Context::default();
        let mut review = Review::start(
            &ctx,
            &root,
            &editor,
            BTreeMap::from([(path.clone(), vec![])]),
            Regex::new("original").unwrap(),
            false,
            "replacement".into(),
        )?;
        review.changes = Some(
            review
                .result
                .recv_timeout(Duration::from_secs(3))
                .map_err(io::Error::other)??,
        );
        fs::write(&path, "changed on disk")?;
        review.refresh(&ctx, &root, &editor, path.clone())?;
        let revision = editor.active_document().unwrap().revision;
        editor.stage_formatted_text(&path, revision, "unsaved".into())?;
        let start = std::time::Instant::now();
        let error = loop {
            assert!(start.elapsed() < Duration::from_secs(3));
            if let Err(error) = review.poll_refresh(&mut editor) {
                break error;
            }
            assert!(review.refreshing.is_some());
            std::thread::yield_now();
        };
        assert!(error.to_string().contains("changed"));
        assert_eq!(editor.code_source(&path)?, "unsaved");
        assert_eq!(fs::read_to_string(&path)?, "changed on disk");
        assert_eq!(&*review.changes.as_ref().unwrap()[&path].before, "original");
        Ok(())
    }

    #[test]
    fn partial_regex_selection_and_stale_file_refresh_preserve_other_choices() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let first = root.join("one.txt");
        let second = root.join("two.txt");
        fs::write(&first, "é one two\r\n")?;
        fs::write(&second, "three")?;
        let mut editor = Editor::default();
        let ctx = egui::Context::default();
        let files = BTreeMap::from([(first.clone(), vec![]), (second.clone(), vec![])]);
        let mut review = Review::start(
            &ctx,
            &root,
            &editor,
            files,
            Regex::new("([a-z]+)").unwrap(),
            true,
            "[$1]".into(),
        )?;
        let mut changes = review
            .result
            .recv_timeout(Duration::from_secs(3))
            .map_err(io::Error::other)??;
        changes.get_mut(&first).unwrap().included[1] = true;
        changes.get_mut(&second).unwrap().included[0] = true;
        assert_eq!(changes[&first].output()?, "é one [two]\n");
        fs::write(&second, "three four")?;
        assert!(validate(&root, HashSet::new(), changes.clone(), &review.cancelled).is_err());
        assert!(editor.documents().is_empty());
        review.changes = Some(changes);
        editor.open(&second)?;
        fs::write(&second, "three five")?;
        review.refresh(&ctx, &root, &editor, second.clone())?;
        let start = std::time::Instant::now();
        while review.refreshing.is_some() {
            assert!(start.elapsed() < Duration::from_secs(3));
            review.poll_refresh(&mut editor)?;
            std::thread::yield_now();
        }
        let mut changes = review.changes.take().unwrap();
        assert_eq!(changes[&first].included, [false, true]);
        assert_eq!(changes[&second].included, [false, false]);
        changes.get_mut(&second).unwrap().included[0] = true;
        let validated = validate(
            &root,
            open_paths(&editor, &changes),
            changes,
            &review.cancelled,
        )?;
        assert_eq!(apply_changes(&mut editor, validated)?, 2);
        assert_eq!(editor.code_source(&second)?, "[three] five");
        assert_eq!(fs::read_to_string(&first)?, "é one two\r\n");
        editor.undo_batch()?;
        assert_eq!(editor.code_source(&second)?, "three five");
        Ok(())
    }
}
