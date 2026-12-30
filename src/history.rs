use crate::theme::{self, dialog};
mod diff;
mod storage;

pub use diff::{LineChange, line_changes};

use crate::editor::read_source_text;
use crate::{
    theme::{quiet_button, tool_window_title},
    tool_window::{ROW_HEIGHT, RowDetail, labeled_row, preview_frame, split},
};
use eframe::egui::{self, RichText};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use storage::{Revision, SnapshotKind, Storage};

const IDLE_INTERVAL: Duration = Duration::from_millis(650);
const MAX_INTERVAL: Duration = Duration::from_secs(4);
const PRUNE_INTERVAL: Duration = Duration::from_secs(10);

pub struct LocalHistory {
    root: PathBuf,
    storage: Option<Storage>,
    tracked: BTreeMap<PathBuf, Tracked>,
    ready: Vec<Snapshot>,
    writer: Option<Receiver<io::Result<()>>>,
    after_write: Option<Open>,
    last_prune: Option<Instant>,
    viewer: Option<Viewer>,
    recent: Option<Receiver<io::Result<Vec<PathBuf>>>>,
    error: Option<String>,
}

pub struct RestoreRevision {
    pub path: PathBuf,
    pub text: String,
    pub expected: Option<String>,
}

enum Open {
    Path(Option<PathBuf>),
    Selection(PathBuf, usize, usize),
    Recent,
}

struct Tracked {
    revision: u64,
    saved_revision: u64,
    saved_fingerprint: u64,
    draft: Option<Draft>,
}

struct Draft {
    text: String,
    first_change: Instant,
    due: Instant,
}

struct Snapshot {
    path: PathBuf,
    text: String,
    kind: SnapshotKind,
}

impl LocalHistory {
    pub fn new(root: &Path) -> Self {
        let config = std::env::var_os("SILL_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| dirs::data_local_dir().map(|directory| directory.join("Sill")));
        Self::with_storage(
            root,
            config.map(|directory| directory.join("local-history")),
        )
    }

    fn with_storage(root: &Path, storage: Option<PathBuf>) -> Self {
        Self {
            root: root.into(),
            storage: storage.map(|directory| Storage::new(directory, root)),
            tracked: BTreeMap::new(),
            ready: Vec::new(),
            writer: None,
            after_write: None,
            last_prune: None,
            viewer: None,
            recent: None,
            error: None,
        }
    }

    pub fn track(
        &mut self,
        path: &Path,
        revision: u64,
        saved_revision: u64,
        saved_text: &str,
        text: &str,
    ) {
        let Some(relative) = path
            .strip_prefix(&self.root)
            .ok()
            .filter(|path| valid_relative(path))
        else {
            return;
        };
        if self.tracked.get(relative).is_some_and(|entry| {
            (entry.revision, entry.saved_revision) == (revision, saved_revision)
        }) {
            return;
        }
        let path = relative.to_owned();
        let is_clean = text == saved_text;
        let (kind, previous_draft, saved_fingerprint) = match self.tracked.get_mut(&path) {
            None => (Some(SnapshotKind::Opened), None, fingerprint(saved_text)),
            Some(entry) => {
                let saved_changed = saved_revision != entry.saved_revision;
                let saved_fingerprint = if saved_changed || is_clean {
                    fingerprint(saved_text)
                } else {
                    entry.saved_fingerprint
                };
                let kind = if saved_changed {
                    Some(SnapshotKind::Saved)
                } else {
                    // A clean reopen can have fresh disk content with the same saved revision.
                    (saved_fingerprint != entry.saved_fingerprint).then_some(SnapshotKind::Opened)
                };
                (kind, entry.draft.take(), saved_fingerprint)
            }
        };

        let now = Instant::now();
        let first_change = if kind.is_some() {
            now
        } else {
            previous_draft
                .as_ref()
                .map_or(now, |draft| draft.first_change)
        };
        if (kind.is_some() || is_clean)
            && let Some(previous) = previous_draft
            && previous.text != saved_text
        {
            self.ready.push(Snapshot {
                path: path.clone(),
                text: previous.text,
                kind: SnapshotKind::Draft,
            });
        }
        if let Some(kind) = kind {
            self.ready.push(Snapshot {
                path: path.clone(),
                text: saved_text.to_owned(),
                kind,
            });
        }
        self.tracked.insert(
            path,
            Tracked {
                revision,
                saved_revision,
                saved_fingerprint,
                draft: (!is_clean).then(|| Draft {
                    text: text.to_owned(),
                    first_change,
                    due: (now + IDLE_INTERVAL).min(first_change + MAX_INTERVAL),
                }),
            },
        );
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(request) = &self.recent {
            let result = match request.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err(io::Error::other("Couldn’t load recent changes.")))
                }
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.recent = None;
                if let Some(viewer) = &mut self.viewer {
                    match result {
                        Ok(files) => {
                            viewer.files = files;
                            viewer.file = viewer.files.first().cloned();
                            viewer.load_file(self.storage.as_ref(), &self.root);
                        }
                        Err(error) => viewer.error = Some(error.to_string()),
                    }
                }
            }
        }
        self.collect_drafts(self.after_write.is_some());
        if self.poll_writer(ctx)
            && let Some(open) = self.after_write.take()
        {
            match open {
                Open::Path(path) => self.open(path.as_deref()),
                Open::Selection(file, first, last) => self.open_selection(&file, first, last),
                Open::Recent => self.open_recent_changes(ctx),
            }
        }
        if let Some(due) = self
            .tracked
            .values()
            .filter_map(|tracked| tracked.draft.as_ref().map(|draft| draft.due))
            .min()
        {
            ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
        }
    }

    pub fn open(&mut self, path: Option<&Path>) {
        if self.writer.is_some() {
            self.after_write = Some(Open::Path(path.map(Path::to_owned)));
            return;
        }
        self.recent = None;
        self.flush();
        let mut viewer = Viewer::default();
        if let Some(storage) = &self.storage {
            match storage.files() {
                Ok(files) => viewer.files = files,
                Err(error) => viewer.error = Some(error.to_string()),
            }
        }
        if let Some(path) = path.and_then(|path| self.relative(path)) {
            if !viewer.files.contains(&path) {
                viewer.files.push(path.clone());
                viewer.files.sort();
            }
            viewer.file = Some(path);
        } else {
            viewer.file = viewer.files.first().cloned();
        }
        viewer.load_file(self.storage.as_ref(), &self.root);
        self.viewer = Some(viewer);
    }

    pub(crate) fn open_selection(&mut self, path: &Path, first: usize, last: usize) {
        if self.writer.is_some() {
            self.after_write = Some(Open::Selection(path.to_owned(), first, last));
            return;
        }
        let Some(file) = self.relative(path) else {
            return;
        };
        self.recent = None;
        self.flush();
        let mut viewer = Viewer {
            file: Some(file),
            selection: Some(first.saturating_sub(1)..last),
            ..Viewer::default()
        };
        viewer.load_file(self.storage.as_ref(), &self.root);
        self.viewer = Some(viewer);
    }

    pub(crate) fn open_recent_changes(&mut self, ctx: &egui::Context) {
        if self.writer.is_some() {
            self.after_write = Some(Open::Recent);
            return;
        }
        self.flush();
        self.viewer = Some(Viewer {
            recent: true,
            ..Viewer::default()
        });
        let Some(storage) = self.storage.clone() else {
            return;
        };
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::spawn(move || {
            if sender.send(storage.recent_files()).is_ok() {
                ctx.request_repaint_of(viewport);
            }
        });
        self.recent = Some(receiver);
    }

    pub(crate) fn checkpoint_writer(
        &self,
        path: &Path,
        text: String,
        label: String,
    ) -> io::Result<impl FnOnce() -> io::Result<()> + Send + 'static> {
        let relative = self
            .relative(path)
            .ok_or_else(|| io::Error::other("Choose a project file."))?;
        let storage = self
            .storage
            .clone()
            .ok_or_else(|| io::Error::other("No application data directory is available."))?;
        Ok(move || storage.checkpoint(&relative, &text, &label))
    }

    pub fn is_open(&self) -> bool {
        self.viewer.is_some()
    }

    pub fn ui<'a>(
        &mut self,
        ctx: &egui::Context,
        current: impl Fn(&Path) -> Option<&'a str>,
    ) -> Option<RestoreRevision> {
        let viewer = self.viewer.as_mut()?;
        let mut close = false;
        let mut restore = None;
        let response =
            dialog::show(
                ctx,
                egui::Id::new(("local-history", &self.root)),
                900.0,
                |ui| {
                    close = dialog::header(
                        ui,
                        if viewer.recent {
                            "Recent Project Changes"
                        } else if viewer.selection.is_some() {
                            "Local History for Selection"
                        } else {
                            "Local History"
                        },
                    );
                    if let Some(lines) = &viewer.selection {
                        ui.label(format!(
                            "Lines {}–{} in the current file",
                            lines.start + 1,
                            lines.end
                        ));
                    }
                    let previous_file = viewer.file.clone();
                    if !viewer.files.is_empty() {
                        egui::ComboBox::from_id_salt("history-file")
                            .width(ui.available_width())
                            .truncate()
                            .selected_text(previous_file.as_deref().map_or_else(
                                || "Choose a file".into(),
                                |path| path.to_string_lossy(),
                            ))
                            .show_ui(ui, |ui| {
                                for file in &viewer.files {
                                    ui.selectable_value(
                                        &mut viewer.file,
                                        Some(file.clone()),
                                        file.to_string_lossy(),
                                    );
                                }
                            });
                    }
                    if viewer.file != previous_file {
                        viewer.load_file(self.storage.as_ref(), &self.root);
                    }
                    if let Some(error) = viewer.error.as_ref().or(self.error.as_ref()) {
                        ui.colored_label(ui.visuals().warn_fg_color, error);
                    }

                    if self.recent.is_some() {
                        ui.spinner();
                    } else if viewer.revisions.is_empty() {
                        ui.label(
                            RichText::new("No revisions for this file yet.")
                                .color(ui.visuals().weak_text_color()),
                        );
                    } else {
                        let editable = viewer
                            .file
                            .as_ref()
                            .and_then(|path| current(&self.root.join(path)));
                        let height = dialog::remaining_height(ui, 62.0).clamp(115.0, 465.0);
                        ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
                            ui.set_max_height(height);
                            split(ui, |list, detail| {
                                viewer.revisions_ui(list);
                                viewer.update_preview(editable);
                                let hunk = viewer.preview_ui(detail);
                                if let Some((text, expected)) = hunk
                                    && let Some(file) = &viewer.file
                                {
                                    restore = Some(RestoreRevision {
                                        path: self.root.join(file),
                                        text,
                                        expected: Some(expected),
                                    });
                                    close = true;
                                }
                            });
                        });
                    }

                    dialog::footer(ui, |ui| {
                        let preview = viewer.preview.as_ref();
                        let changed = viewer.selection.is_none()
                            && preview.is_some_and(|preview| {
                                viewer.disk_missing
                                    || Some(preview.old.as_str()) != preview.current.as_deref()
                            });
                        if theme::primary_action(ui, changed, "Restore Revision").clicked()
                            && let (Some(file), Some(preview)) = (&viewer.file, preview)
                        {
                            restore = Some(RestoreRevision {
                                path: self.root.join(file),
                                text: preview.old.clone(),
                                expected: preview.current.clone(),
                            });
                            close = true;
                        }
                    });
                },
            );
        if close || response.should_close() {
            self.viewer = None;
            self.recent = None;
        }
        restore
    }

    fn relative(&self, path: &Path) -> Option<PathBuf> {
        let path = path.strip_prefix(&self.root).ok()?;
        valid_relative(path).then(|| path.to_owned())
    }

    pub(crate) fn finish_writing(&mut self, ctx: &egui::Context) -> bool {
        self.collect_drafts(true);
        self.poll_writer(ctx)
    }

    fn poll_writer(&mut self, ctx: &egui::Context) -> bool {
        if let Some(writer) = &self.writer {
            let result = match writer.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Disconnected) => {
                    Err(io::Error::other("Local History writer stopped."))
                }
                Err(TryRecvError::Empty) => return false,
            };
            self.writer = None;
            self.error = result
                .err()
                .map(|error| format!("Couldn’t record Local History. {error}"));
        }
        if self.ready.is_empty() {
            return true;
        }
        let prune = self.take_prune();
        let storage = self.storage.clone();
        let batch = std::mem::take(&mut self.ready);
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        match std::thread::Builder::new()
            .name("sill-history".into())
            .spawn(move || {
                let result = write_batch(storage.as_ref(), batch, prune);
                if sender.send(result).is_ok() {
                    ctx.request_repaint_of(viewport);
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
            }) {
            Ok(_) => {
                self.writer = Some(receiver);
                false
            }
            Err(error) => {
                self.error = Some(format!("Couldn’t start Local History. {error}"));
                true
            }
        }
    }

    fn take_prune(&mut self) -> bool {
        let prune = self
            .last_prune
            .is_none_or(|last| last.elapsed() >= PRUNE_INTERVAL);
        if prune {
            self.last_prune = Some(Instant::now());
        }
        prune
    }

    fn flush(&mut self) {
        self.collect_drafts(true);
        if !self.ready.is_empty() {
            let prune = self.take_prune();
            self.error = write_batch(
                self.storage.as_ref(),
                std::mem::take(&mut self.ready),
                prune,
            )
            .err()
            .map(|error| format!("Couldn’t record Local History. {error}"));
        }
    }

    fn collect_drafts(&mut self, force: bool) {
        let now = Instant::now();
        for (path, tracked) in &mut self.tracked {
            if tracked
                .draft
                .as_ref()
                .is_some_and(|draft| force || draft.due <= now)
                && let Some(draft) = tracked.draft.take()
            {
                self.ready.push(Snapshot {
                    path: path.clone(),
                    text: draft.text,
                    kind: SnapshotKind::Draft,
                });
            }
        }
    }
}

fn write_batch(storage: Option<&Storage>, batch: Vec<Snapshot>, prune: bool) -> io::Result<()> {
    let storage =
        storage.ok_or_else(|| io::Error::other("No application data directory is available."))?;
    let mut result = Ok(());
    for snapshot in batch {
        result = result.and(storage.record(&snapshot.path, &snapshot.text, snapshot.kind));
    }
    if prune {
        result = result.and(storage.prune());
    }
    result
}

impl Drop for LocalHistory {
    fn drop(&mut self) {
        self.flush();
    }
}

fn valid_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.components().all(|component| {
            matches!(component, Component::Normal(name) if !name.eq_ignore_ascii_case(".git"))
        })
}

fn fingerprint(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[derive(Default)]
struct Viewer {
    recent: bool,
    selection: Option<std::ops::Range<usize>>,
    files: Vec<PathBuf>,
    file: Option<PathBuf>,
    revisions: Vec<Revision>,
    labels: Vec<String>,
    selected: usize,
    disk: Option<String>,
    disk_missing: bool,
    disk_error: Option<String>,
    preview: Option<Preview>,
    error: Option<String>,
}

impl Viewer {
    fn load_file(&mut self, storage: Option<&Storage>, root: &Path) {
        self.revisions.clear();
        self.labels.clear();
        self.preview = None;
        self.disk = None;
        self.disk_missing = false;
        self.disk_error = None;
        self.selected = 0;
        let Some(file) = &self.file else {
            return;
        };
        let path = root.join(file);
        let source = path.canonicalize().and_then(|actual| {
            if actual != path {
                return Err(io::Error::other("The path now points to a different file."));
            }
            read_source_text(&path)
        });
        match source {
            Ok(text) => self.disk = Some(text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.disk_missing = true;
                self.disk_error = Some("This file is missing on disk.".into());
            }
            Err(error) => {
                self.disk_error = Some(format!("Couldn’t read the current file. {error}"))
            }
        }
        if let Some(storage) = storage {
            match storage.revisions(file) {
                Ok(revisions) => {
                    self.error = None;
                    self.labels = revisions.iter().map(Revision::label).collect();
                    self.revisions = revisions;
                }
                Err(error) => self.error = Some(format!("Couldn’t load revisions. {error}")),
            }
        }
    }

    fn revisions_ui(&mut self, ui: &mut egui::Ui) {
        tool_window_title(ui, "Revisions");
        ui.spacing_mut().item_spacing.y = 0.0;
        let previous = self.selected;
        egui::ScrollArea::vertical()
            .id_salt("history-revisions")
            .auto_shrink([false, false])
            .show_rows(ui, ROW_HEIGHT, self.revisions.len(), |ui, rows| {
                for index in rows {
                    let revision = &self.revisions[index];
                    let time = format_age(revision.timestamp);
                    let row = labeled_row(
                        ui,
                        (&self.file, revision.timestamp, index),
                        &self.labels[index],
                        self.selected == index,
                        None,
                        Some(RowDetail::Trailing(&time)),
                    );
                    if row.clicked() {
                        self.selected = index;
                    }
                    theme::context_menu(&row).show(|ui| {
                        if ui.button("Compare Revision").clicked() {
                            self.selected = index;
                            ui.close();
                        }
                        if ui.button("Copy Revision Text").clicked() {
                            match revision.read() {
                                Ok(text) => ui.ctx().copy_text(text),
                                Err(error) => {
                                    self.error =
                                        Some(format!("Couldn’t open this revision. {error}"));
                                }
                            }
                            ui.close();
                        }
                    });
                }
            });
        if self.selected != previous {
            self.preview = None;
            self.error = None;
        }
    }

    fn update_preview(&mut self, current: Option<&str>) {
        let current = current.or(self.disk.as_deref());
        if let Some(preview) = &mut self.preview {
            if preview.current.as_deref() != current {
                preview.update_selection(current, self.selection.as_ref());
            }
        } else if let Some(revision) = self.revisions.get(self.selected) {
            match revision.read() {
                Ok(old) => {
                    let mut preview = Preview {
                        old,
                        current: None,
                        rows: Vec::new(),
                        changes: Vec::new(),
                        selected_hunk: 0,
                        show_at: None,
                    };
                    preview.update_selection(current, self.selection.as_ref());
                    self.preview = Some(preview);
                }
                Err(error) => self.error = Some(format!("Couldn’t open this revision. {error}")),
            }
        }
    }

    fn preview_ui(&mut self, ui: &mut egui::Ui) -> Option<(String, String)> {
        let preview = self.preview.as_mut()?;
        tool_window_title(ui, "Revision → Current");
        if preview.current.is_none()
            && let Some(error) = &self.disk_error
        {
            ui.weak(error);
        }
        if self.selection.is_some() {
            if preview.changes.is_empty() {
                ui.label(
                    RichText::new("This revision has no changes in the selected lines.")
                        .color(ui.visuals().weak_text_color()),
                );
            } else {
                preview.controls(ui, "Restore Selected Hunk", false);
                preview.ui(ui, self.selected);
            }
            return None;
        }
        if preview.current.as_deref() == Some(preview.old.as_str()) {
            ui.label(
                RichText::new("This revision matches the current file.")
                    .color(ui.visuals().weak_text_color()),
            );
        } else {
            let restore = preview.controls(ui, "Restore Selected Hunk", true);
            let restored = restore.then(|| preview.restore_hunk()).flatten();
            preview.ui(ui, self.selected);
            return restored;
        }
        None
    }
}

fn format_age(timestamp: u128) -> String {
    let seconds = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .saturating_sub(timestamp)
        / 1_000_000_000) as u64;
    match seconds {
        0 => "just now".into(),
        1..60 => format!("{seconds}s ago"),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86400 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86400),
    }
}

struct Preview {
    old: String,
    current: Option<String>,
    rows: Vec<PreviewRow>,
    changes: Vec<LineChange>,
    selected_hunk: usize,
    show_at: Option<usize>,
}

enum PreviewRow {
    Context(usize),
    Removed(usize),
    Added(usize),
    Gap,
    Hunk(usize),
}

impl Preview {
    fn update(&mut self, current: Option<&str>) {
        self.update_selection(current, None);
    }

    fn update_selection(
        &mut self,
        current: Option<&str>,
        selection: Option<&std::ops::Range<usize>>,
    ) {
        self.current = current.map(str::to_owned);
        let new = current.unwrap_or_default();
        let line_count = new.split_inclusive('\n').count();
        self.changes = line_changes(&self.old, new);
        if let Some(selection) = selection {
            self.changes.retain(|change| {
                change.new.start < selection.end
                    && change.new.end.max(change.new.start.saturating_add(1)) > selection.start
            });
        }

        self.selected_hunk = self.selected_hunk.min(self.changes.len().saturating_sub(1));
        let mut changes = self.changes.iter().enumerate().peekable();
        let mut rows = Vec::new();
        let mut prior_end = 0;
        while let Some((index, change)) = changes.next() {
            let start = change.new.start.saturating_sub(3).max(prior_end);
            if start > prior_end {
                rows.push(PreviewRow::Gap);
            }
            rows.extend((start..change.new.start).map(PreviewRow::Context));
            rows.push(PreviewRow::Hunk(index));
            rows.extend(change.old.clone().map(PreviewRow::Removed));
            prior_end = change.new.end;
            rows.extend(change.new.clone().map(PreviewRow::Added));
            let next_change = changes
                .peek()
                .map_or(line_count, |(_, change)| change.new.start);
            let end = (prior_end + 3).min(next_change);
            rows.extend((prior_end..end).map(PreviewRow::Context));
            prior_end = end;
        }
        self.rows = rows;
    }

    fn controls(&mut self, ui: &mut egui::Ui, label: &str, restore_enabled: bool) -> bool {
        let count = self.changes.len();
        if count == 0 {
            return false;
        }
        let previous =
            ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::F7));
        let next = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F7));
        ui.horizontal_wrapped(|ui| {
            if ui.button("Previous change").clicked() || previous {
                self.selected_hunk = self.selected_hunk.checked_sub(1).unwrap_or(count - 1);
                self.show_at = Some(self.selected_hunk);
            }
            if ui.button("Next change").clicked() || next {
                self.selected_hunk = (self.selected_hunk + 1) % count;
                self.show_at = Some(self.selected_hunk);
            }
            ui.label(format!("{} / {count}", self.selected_hunk + 1));
            restore_enabled
                && ui
                    .add_enabled(self.current.is_some(), quiet_button(label))
                    .clicked()
        })
        .inner
    }

    fn restore_hunk(&self) -> Option<(String, String)> {
        let change = self.changes.get(self.selected_hunk)?;
        let expected = self.current.as_ref()?;
        let current: Vec<_> = expected.split_inclusive('\n').collect();
        let old: Vec<_> = self.old.split_inclusive('\n').collect();
        let mut text = String::new();
        for line in current[..change.new.start]
            .iter()
            .chain(old[change.old.clone()].iter())
            .chain(current[change.new.end..].iter())
        {
            text.push_str(line);
        }
        Some((text, expected.clone()))
    }

    fn ui(&mut self, ui: &mut egui::Ui, selected: usize) {
        let old: Vec<_> = self.old.split_inclusive('\n').collect();
        let current: Vec<_> = self
            .current
            .as_deref()
            .unwrap_or_default()
            .split_inclusive('\n')
            .collect();
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
        preview_frame(ui.ctx()).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut scroll = egui::ScrollArea::both()
                .id_salt(("history-diff", selected))
                .auto_shrink([false, false]);
            if let Some(index) = self.show_at.take()
                && let Some(row) = self
                    .rows
                    .iter()
                    .position(|row| matches!(row, PreviewRow::Hunk(hunk) if *hunk == index))
            {
                scroll = scroll.vertical_scroll_offset(row as f32 * row_height);
            }
            scroll.show_rows(ui, row_height, self.rows.len(), |ui, range| {
                for row in &self.rows[range] {
                    let (prefix, index, content, color) = match *row {
                        PreviewRow::Context(index) => {
                            (' ', index, current[index], ui.visuals().weak_text_color())
                        }
                        PreviewRow::Removed(index) => {
                            ('-', index, old[index], ui.visuals().error_fg_color)
                        }
                        PreviewRow::Added(index) => (
                            '+',
                            index,
                            current[index],
                            crate::theme::colors(ui.ctx()).success,
                        ),
                        PreviewRow::Gap => {
                            ui.label(
                                RichText::new("     ⋯")
                                    .monospace()
                                    .color(ui.visuals().weak_text_color()),
                            );
                            continue;
                        }
                        PreviewRow::Hunk(index) => {
                            if ui
                                .selectable_label(
                                    index == self.selected_hunk,
                                    format!("Change {}", index + 1),
                                )
                                .clicked()
                            {
                                self.selected_hunk = index;
                            }
                            continue;
                        }
                    };
                    let line = content.strip_suffix('\n').unwrap_or(content);
                    let response = ui.add(
                        egui::Label::new(
                            RichText::new(format!("{:>5} {prefix} {line}", index + 1,))
                                .monospace()
                                .color(if prefix == ' ' {
                                    ui.visuals().text_color()
                                } else {
                                    color
                                }),
                        )
                        .selectable(true)
                        .extend(),
                    );
                    if !content.ends_with('\n') {
                        response.on_hover_text("No newline at end of file");
                    }
                }
            });
        });
    }
}

pub(crate) struct Comparison {
    title: String,
    path: PathBuf,
    preview: Preview,
}

impl Comparison {
    pub(crate) fn new(
        title: impl Into<String>,
        old: String,
        path: PathBuf,
        current: String,
    ) -> Self {
        let mut preview = Preview {
            old,
            current: None,
            rows: Vec::new(),
            changes: Vec::new(),
            selected_hunk: 0,
            show_at: None,
        };
        preview.update(Some(&current));
        Self {
            title: title.into(),
            path,
            preview,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui) -> Option<usize> {
        ui.label(format!(
            "{} → {}",
            self.title,
            self.path.file_name().unwrap_or_default().to_string_lossy()
        ));
        if self.preview.changes.is_empty() {
            ui.label("The texts match.");
            return None;
        }
        let jump = self.preview.controls(ui, "Jump to Source", true);
        self.preview.ui(ui, 0);
        jump.then(|| {
            self.preview
                .changes
                .get(self.preview.selected_hunk)
                .map(|hunk| hunk.new.start)
        })
        .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_survives_reopen_and_discard() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("project");
        let path = root.join("notes.txt");
        let archive = directory.path().join("archive");
        {
            let mut history = LocalHistory::with_storage(&root, Some(archive.clone()));
            history.track(&path, 1, 0, "original\n", "original\n");
            history.track(&path, 2, 0, "original\n", "discarded draft\n");
            history.track(&path, 3, 0, "original\n", "original\n");
        }
        let mut history = LocalHistory::with_storage(&root, Some(archive));
        history.open(None);
        let viewer = history.viewer.as_ref().unwrap();
        assert_eq!(viewer.file.as_deref(), Some(Path::new("notes.txt")));
        assert_eq!(viewer.revisions.len(), 2);
        assert_eq!(viewer.revisions[0].read()?, "discarded draft\n");
        assert_eq!(viewer.revisions[1].read()?, "original\n");
        Ok(())
    }

    #[test]
    fn archives_are_project_local_and_filter_git_metadata() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let archive = directory.path().join("archive");
        let root = directory.path().join("one");
        let path = root.join("same.txt");
        let unrelated = directory.path().join("elsewhere.txt");
        let mut history = LocalHistory::with_storage(&root, Some(archive.clone()));
        for excluded in [root.join(".git/config"), unrelated] {
            history.track(&excluded, 1, 0, "outside", "outside");
        }
        history.track(&path, 1, 0, "same text", "same text");
        history.track(&path, 2, 0, "same text", "same text");
        history.open(None);
        let viewer = history.viewer.as_ref().unwrap();
        assert_eq!(viewer.files, vec![PathBuf::from("same.txt")]);
        assert_eq!(viewer.revisions.len(), 1);
        let other_root = directory.path().join("two");
        let mut other = LocalHistory::with_storage(&other_root, Some(archive));
        other.open(None);
        assert!(other.viewer.as_ref().unwrap().files.is_empty());
        Ok(())
    }

    #[test]
    fn history_diff_context_does_not_repeat_added_lines() {
        let mut preview = Preview {
            old: "a\nold\nb\nold\nc\n".into(),
            current: None,
            rows: Vec::new(),
            changes: Vec::new(),
            selected_hunk: 0,
            show_at: None,
        };
        preview.update(Some("a\nnew\nb\nnew\nc\n"));
        let current_indexes: Vec<_> = preview
            .rows
            .iter()
            .filter_map(|row| match row {
                PreviewRow::Added(index) | PreviewRow::Context(index) => Some(*index),
                _ => None,
            })
            .collect();
        assert_eq!(current_indexes, vec![0, 1, 2, 3, 4]);
        assert_eq!(
            preview.restore_hunk().map(|(restored, _)| restored),
            Some("a\nold\nb\nnew\nc\n".into())
        );
    }
}
