use super::{
    Workspace,
    appearance_settings::{background, receive, storage_directory},
    navigation_tools::state_path,
};
use crate::{
    editor::{Document, Editor, check_source, read_file_bytes},
    lsp::{Position, refactoring::review_lines},
    theme::dialog,
};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, mpsc::Receiver},
    time::{Duration, Instant},
};

use crate::editor::batch::{RECOVERY_BYTES as MAX, RECOVERY_FILES};
type Bytes = Option<Arc<Vec<u8>>>;
#[derive(Serialize, Deserialize, Clone)]
struct Draft {
    relative: PathBuf,
    text: String,
    base: String,
    format: crate::editor::DraftFormat,
    original: crate::editor::DraftFormat,
    cursor: Position,
}

struct Candidate {
    draft: Draft,
    disk: Option<Vec<u8>>,
    changes: Vec<(bool, String)>,
}

fn append_edit(drafts: &mut Vec<Draft>, relative: &Path, doc: &Document) {
    let (original, format) = doc.recovery_formats();
    // "Later" keeps an older draft alive. A new edit to the same file must
    // survive a crash too, even though both versions share the same path.
    if drafts.iter().any(|d| {
        d.relative == relative
            && d.format == format
            && d.original == original
            && d.text == doc.text
            && d.base == doc.saved_text()
    }) {
        return;
    }
    drafts.push(Draft {
        relative: relative.to_owned(),
        text: doc.text.clone(),
        base: doc.saved_text().to_owned(),
        format,
        original,
        cursor: doc.selection.end,
    });
}

struct Loaded {
    expected: Bytes,
    candidates: Vec<Candidate>,
}

#[derive(Default)]
pub(super) struct Recovery {
    loaded: bool,
    loading: Option<Receiver<io::Result<Loaded>>>,
    writing: Option<Receiver<io::Result<Bytes>>>,
    expected: Bytes,
    candidates: Vec<Candidate>,
    observed: Vec<(PathBuf, u64)>,
    due: Option<(Instant, Instant)>,
    error: Option<String>,
    paused: bool,
    selected: usize,
}

fn journal(root: &Path) -> io::Result<PathBuf> {
    Ok(state_path(
        &storage_directory()
            .ok_or_else(|| io::Error::other("No application storage."))?
            .join("recovery"),
        root,
    ))
}

fn read(path: &Path) -> io::Result<Bytes> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_file() && m.len() <= MAX as u64 => (),
        Err(error) => return Err(error),
        _ => return Err(io::Error::other("Invalid or oversized recovery file.")),
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX {
        return Err(io::Error::other("Recovery file exceeds 32 MiB."));
    }
    Ok(Some(Arc::new(bytes)))
}

fn valid_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(name) if !name.eq_ignore_ascii_case(".git")))
}

fn load(root: &Path, path: &Path) -> io::Result<Loaded> {
    let expected = read(path)?;
    let mut candidates = Vec::new();
    if let Some(bytes) = &expected {
        let (owner, drafts): (PathBuf, Vec<Draft>) = serde_json::from_slice(bytes)?;
        if owner != root || drafts.len() > RECOVERY_FILES {
            return Err(io::Error::other(
                "Unexpected recovery file owner or draft count.",
            ));
        }
        let mut budget = MAX;
        for draft in drafts {
            if !valid_relative(&draft.relative) {
                return Err(io::Error::other("Invalid recovery path."));
            }
            check_source(draft.text.as_bytes())?;
            let file = root.join(&draft.relative);
            let disk = file
                .canonicalize()
                .ok()
                .filter(|p| p == &file)
                .and_then(|p| read_file_bytes(&p).ok())
                .filter(|b| b.len() <= budget);
            budget = budget.saturating_sub(disk.as_ref().map_or(0, Vec::len));
            if disk
                .as_ref()
                .is_some_and(|b| draft.format.encode(&draft.text).as_ref().ok() == Some(b))
            {
                continue;
            }
            let text = disk
                .as_deref()
                .and_then(|bytes| crate::editor::decode_source_text(bytes).ok())
                .unwrap_or_default();
            let changes = review_lines(&text, &draft.text);
            candidates.push(Candidate {
                draft,
                disk,
                changes,
            });
        }
    }
    Ok(Loaded {
        expected,
        candidates,
    })
}

fn write(root: &Path, path: &Path, expected: Bytes, drafts: Vec<Draft>) -> io::Result<Bytes> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK
        .lock()
        .map_err(|_| io::Error::other("Recovery lock unavailable."))?;
    if read(path)? != expected {
        return Err(io::Error::other(
            "Another window changed the recovery file. Reopen this project.",
        ));
    }
    if drafts.is_empty() {
        if expected.is_some() {
            fs::remove_file(path)?;
        }
        return Ok(None);
    }
    let bytes = serde_json::to_vec(&(root, drafts))?;
    if bytes.len() > MAX {
        return Err(io::Error::other(
            "Recovery exceeds 32 MiB. Save some files and retry.",
        ));
    }
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    if read(path)? != expected {
        return Err(io::Error::other(
            "Recovery file changed. Reopen this project.",
        ));
    }
    if expected.is_none() {
        tmp.persist_noclobber(path)?;
    } else {
        tmp.persist(path)?;
    }
    Ok(Some(Arc::new(bytes)))
}

impl Recovery {
    pub(super) fn reviewing(&self) -> bool {
        !self.paused && !self.candidates.is_empty()
    }

    fn poll(&mut self, ctx: &egui::Context, root: &Path, editor: &Editor, closing: bool) -> bool {
        if self.error.is_some() {
            return true;
        }
        if !self.loaded && self.loading.is_none() {
            let root = root.to_owned();
            match background(ctx, move || load(&root, &journal(&root)?)) {
                Ok(rx) => self.loading = Some(rx),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(rx) = &self.loading {
            let Some(result) = receive(rx) else {
                return false;
            };
            self.loading = None;
            match result {
                Ok(loaded) => {
                    self.loaded = true;
                    self.candidates = loaded.candidates;
                    self.expected = loaded.expected;
                    if self.expected.is_some() && self.candidates.is_empty() {
                        self.update_now();
                    }
                }
                Err(e) => {
                    self.error = Some(e.to_string());
                    return true;
                }
            }
        }
        if let Some(rx) = &self.writing {
            let Some(result) = receive(rx) else {
                return false;
            };
            self.writing = None;
            match result {
                Ok(bytes) => self.expected = bytes,
                Err(e) => {
                    self.error = Some(e.to_string());
                    return true;
                }
            }
        }
        let dirty = || {
            editor.documents().iter().filter(|d| {
                !closing
                    && d.has_unsaved_changes()
                    && d.path.strip_prefix(root).is_ok_and(valid_relative)
            })
        };
        let now = Instant::now();
        if !dirty()
            .map(|d| (&d.path, d.revision))
            .eq(self.observed.iter().map(|(p, r)| (p, *r)))
        {
            let removed = dirty().count() < self.observed.len();
            self.observed = dirty().map(|d| (d.path.clone(), d.revision)).collect();
            let first = self.due.map_or(now, |p| p.0);
            self.due = Some((
                first,
                if removed {
                    now
                } else {
                    (now + Duration::from_millis(650)).min(first + Duration::from_secs(4))
                },
            ));
        }
        let Some((_, due)) = self.due else {
            return true;
        };
        if !closing && now < due {
            ctx.request_repaint_after(due - now);
            return false;
        }
        self.due = None;
        let mut drafts: Vec<_> = self.candidates.iter().map(|c| c.draft.clone()).collect();
        let size: usize = dirty()
            .map(|doc| doc.text.len() + doc.saved_text().len())
            .sum();
        if size > MAX || self.observed.len() + drafts.len() > RECOVERY_FILES {
            self.error =
                Some("Save some files to stay within the 128 file / 32 MiB recovery limit.".into());
            return true;
        }
        for doc in dirty() {
            append_edit(&mut drafts, doc.path.strip_prefix(root).unwrap(), doc);
        }
        let expected = self.expected.clone();
        let root = root.to_owned();
        match background(ctx, move || {
            write(&root, &journal(&root)?, expected, drafts)
        }) {
            Ok(rx) => self.writing = Some(rx),
            Err(error) => self.error = Some(error.to_string()),
        }
        false
    }

    fn update_now(&mut self) {
        let now = Instant::now();
        self.due = Some((now, now));
    }
}

impl Workspace {
    pub(super) fn recovery_finished(&mut self, ctx: &egui::Context) -> bool {
        self.recovery
            .poll(ctx, &self.project.root, &self.editor, true)
    }

    pub(super) fn recovery_ui(&mut self, ctx: &egui::Context) {
        let root = &self.project.root;
        let state = &mut self.recovery;
        state.poll(ctx, root, &self.editor, false);
        if state.paused && !state.candidates.is_empty() || state.error.is_some() {
            egui::TopBottomPanel::top("recovery-notice").show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if let Some(error) = &state.error {
                        ui.label(format!(
                            "Automatic recovery unavailable. {error} Local History is separate."
                        ));
                        if ui.button("Retry").clicked() {
                            state.error = None;
                            state.update_now();
                        }
                    } else if ui
                        .button(format!(
                            "Review {} recovered drafts",
                            state.candidates.len()
                        ))
                        .clicked()
                    {
                        state.paused = false;
                    }
                });
            });
        }
        if !state.reviewing() || self.close_confirmation {
            return;
        }
        let mut restore = None;
        let mut dismiss = false;
        let window = dialog::show(ctx, egui::Id::new("recover-drafts"), 660., |ui| {
            let close = dialog::header(ui, "Recover unsaved edits");
            ui.label("Compare with disk. Restoring opens unsaved tabs without writing files.");
            state.selected = state.selected.min(state.candidates.len() - 1);
            egui::ComboBox::from_id_salt("recover-list")
                .selected_text(format!(
                    "{} · {}",
                    state.selected + 1,
                    state.candidates[state.selected].draft.relative.display()
                ))
                .show_ui(ui, |ui| {
                    for (i, candidate) in state.candidates.iter().enumerate() {
                        ui.selectable_value(
                            &mut state.selected,
                            i,
                            format!("{} · {}", i + 1, candidate.draft.relative.display()),
                        );
                    }
                });
            let c = &state.candidates[state.selected];
            if state
                .candidates
                .iter()
                .filter(|other| other.draft.relative == c.draft.relative)
                .count()
                > 1
            {
                ui.label("Multiple drafts for this file. Newer drafts appear last. Save a copy before restoring another version.");
            }
            if c.disk.is_none() {
                ui.label("Disk version unavailable. Restore and use Save As to keep a copy.");
            }
            ui.weak("− On disk    + Recovered draft");
            egui::ScrollArea::both()
                .id_salt(state.selected)
                .max_height(dialog::remaining_height(ui, 80.).clamp(70., 280.))
                .show_rows(ui, 18., c.changes.len(), |ui, range| {
                    for (added, line) in &c.changes[range] {
                        ui.monospace(format!("{} {}", if *added { "+" } else { "−" }, line));
                    }
                });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Restore selected").clicked() {
                    restore = Some(false);
                }
                if ui.button("Restore all").clicked() {
                    restore = Some(true);
                }
                dismiss = ui.button("Dismiss selected").clicked();
                if ui.button("Later").clicked() {
                    state.paused = true;
                }
            });
            close
        });
        if window.inner || window.should_close() {
            state.paused = true;
        }
        if dismiss {
            state.candidates.remove(state.selected);
            state.update_now();
        }
        if let Some(all) = restore {
            for i in (0..state.candidates.len()).rev() {
                if !all && i != state.selected {
                    continue;
                }
                let c = &state.candidates[i];
                let d = &c.draft;
                let path = root.join(&d.relative);
                let result = (|| {
                    if self.editor.resource_is_dirty(&path) {
                        return Err(io::Error::other(
                            "This tab already has edits. Save them before restoring.",
                        ));
                    }
                    let base = d.original.encode(&d.base)?;
                    let conflict = c.disk.as_ref() != Some(&base);
                    let doc = Document::from_bytes(path, base, None)?;
                    self.editor
                        .recover(doc, d.text.clone(), d.format, d.cursor, conflict);
                    Ok(())
                })();
                if let Err(error) = result {
                    self.error = Some(format!(
                        "Couldn’t restore {}. {error}",
                        d.relative.display()
                    ));
                    state.paused = true;
                } else {
                    state.candidates.remove(i);
                }
            }
            state.update_now();
            self.editor.focus();
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

#[test]
fn journal_distinguishes_saved_discarded_and_recoverable_edits() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join("journal");
    let file = root.join("source");
    fs::write(&file, "disk")?;
    let draft = Draft {
        relative: "source".into(),
        text: "draft".into(),
        base: "disk".into(),
        format: Default::default(),
        original: Default::default(),
        cursor: Position::default(),
    };
    let expected = write(&root, &path, None, vec![draft.clone()])?;
    assert_eq!(load(&root, &path)?.candidates.len(), 1);
    assert!(write(&root, &path, None, vec![draft]).is_err());
    fs::write(file, "draft")?;
    assert!(load(&root, &path)?.candidates.is_empty());
    write(&root, &path, expected, vec![])?;
    assert!(!path.exists());
    Ok(())
}

#[test]
fn deferred_and_new_drafts_survive_reopening_the_same_file() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let journal = root.join("journal");
    let relative = Path::new("source");
    let file = root.join(relative);
    fs::write(&file, "base")?;
    let mut drafts = Vec::new();
    for edit in ["deferred", "new", "new"] {
        let mut editor = Editor::default();
        editor.restore_revision(&root, &file, edit.into())?;
        append_edit(&mut drafts, relative, &editor.documents()[0]);
    }
    write(&root, &journal, None, drafts)?;
    for changed in [false, true] {
        if changed {
            fs::write(&file, "external")?;
        }
        let loaded = load(&root, &journal)?;
        assert_eq!(loaded.candidates.len(), 2);
        assert_eq!(loaded.candidates[0].draft.text, "deferred");
        assert_eq!(loaded.candidates[1].draft.text, "new");
        assert_eq!(
            fs::read_to_string(&file)?,
            if changed { "external" } else { "base" }
        );
    }
    fs::remove_file(&file)?;
    assert_eq!(load(&root, &journal)?.candidates.len(), 2);
    assert!(!file.exists());
    Ok(())
}
