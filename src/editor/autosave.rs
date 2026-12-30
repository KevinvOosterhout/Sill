use super::{Document, Editor, disk_stamp, file_options::Format, read_file_bytes};
use eframe::egui;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::SystemTime;

type SavedFiles = BTreeMap<PathBuf, io::Result<SavedRevision>>;

pub(super) struct Batch {
    results: mpsc::Receiver<SavedFiles>,
    tools: HashSet<PathBuf>,
}

struct Revision {
    text: String,
    format: Format,
    number: u64,
}

struct SavedRevision {
    revision: Revision,
    bytes: Vec<u8>,
    stamp: Option<(u64, SystemTime)>,
}

#[derive(Debug)]
struct DiskConflict(PathBuf);

impl std::fmt::Display for DiskConflict {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} changed on disk. Your edits are still open.",
            self.0.display()
        )
    }
}

impl std::error::Error for DiskConflict {}

pub(super) fn is_conflict(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|source| source.is::<DiskConflict>())
}

impl Editor {
    pub(crate) fn autosaving(&self) -> bool {
        self.autosave.is_some()
    }

    pub(crate) fn start_autosave(&mut self, ctx: &egui::Context) -> io::Result<()> {
        self.start_save(ctx, &self.dirty_paths(), true)
    }

    pub(crate) fn start_save(
        &mut self,
        ctx: &egui::Context,
        paths: &[PathBuf],
        tools: bool,
    ) -> io::Result<()> {
        let requested: HashSet<_> = paths.iter().collect();
        for doc in &self.documents {
            if doc.dirty && requested.contains(&doc.path) {
                self.save_queue
                    .insert(doc.path.clone(), (doc.revision, tools));
            }
        }
        if self.autosaving() {
            return Ok(());
        }
        self.start_queued(ctx)
    }

    fn start_queued(&mut self, ctx: &egui::Context) -> io::Result<()> {
        // A queued request must never pick up edits made after the user pressed Save.
        let requests = std::mem::take(&mut self.save_queue);
        let wanted = |doc: &Document| {
            doc.dirty
                && requests
                    .get(&doc.path)
                    .is_some_and(|(revision, _)| *revision == doc.revision)
        };
        if !self.documents.iter().any(wanted) {
            return Ok(());
        }
        let files = self
            .documents
            .iter()
            .filter(|doc| wanted(doc))
            .map(|doc| {
                (
                    doc.path.clone(),
                    Arc::clone(&doc.disk_bytes),
                    doc.snapshot(),
                )
            })
            .collect::<Vec<_>>();
        let viewport = ctx.viewport_id();
        let ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("sill-autosave".into())
            .spawn(move || {
                let results = files
                    .into_iter()
                    .map(|(path, original, revision)| {
                        let result = revision.write(&path, &original);
                        (path, result)
                    })
                    .collect();
                let _ = sender.send(results);
                ctx.request_repaint_of(viewport);
            })?;
        for doc in &mut self.documents {
            doc.saving = wanted(doc);
        }
        let tools = requests
            .into_iter()
            .filter_map(|(path, (_, run))| run.then_some(path))
            .collect();
        self.autosave = Some(Batch {
            results: receiver,
            tools,
        });
        Ok(())
    }

    pub(crate) fn poll_autosave(
        &mut self,
        ctx: &egui::Context,
    ) -> Option<(Vec<PathBuf>, Option<io::Error>)> {
        let mut results = match self.autosave.as_ref()?.results.try_recv() {
            Ok(results) => results,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => BTreeMap::new(),
        };
        let tools = self.autosave.take()?.tools;
        let mut saved_paths = Vec::new();
        let mut errors = Vec::new();
        for doc in self.documents.iter_mut().filter(|doc| doc.saving) {
            doc.saving = false;
            match results.remove(&doc.path) {
                Some(Ok(saved)) => {
                    doc.mark_saved(saved);
                    self.save_failures.remove(&doc.path);
                    if tools.contains(&doc.path) && !doc.dirty {
                        saved_paths.push(doc.path.clone());
                    }
                }
                result => {
                    let error = result
                        .and_then(Result::err)
                        .unwrap_or_else(|| io::Error::other("The autosave worker stopped."));
                    doc.save_conflict |= is_conflict(&error);
                    self.save_failures
                        .insert(doc.path.clone(), error.to_string());
                    self.save_queue.remove(&doc.path);
                    errors.push(error.to_string());
                    doc.update_dirty();
                }
            }
        }
        if !self.save_queue.is_empty()
            && let Err(error) = self.start_queued(ctx)
        {
            errors.push(error.to_string());
        }
        if errors.is_empty() {
            self.saved_at = Some(std::time::Instant::now());
        } else if self.pending_close.is_some() {
            self.error = Some(errors.join("\n"));
        }
        Some((
            saved_paths,
            (!errors.is_empty()).then(|| io::Error::other(errors.join("\n"))),
        ))
    }

    pub(crate) fn save_status(&mut self, ui: &mut egui::Ui) {
        if self.autosaving() {
            ui.label("Saving…");
            return;
        }
        self.save_failures.retain(|path, _| {
            self.documents
                .iter()
                .any(|doc| doc.path == *path && doc.dirty)
        });
        if !self.save_failures.is_empty() {
            let mut open = None;
            let mut retry = None;
            crate::theme::menu_button(ui, format!("{} unsaved", self.save_failures.len()), |ui| {
                ui.set_max_width(460.);
                egui::ScrollArea::vertical()
                    .max_height(280.)
                    .show(ui, |ui| {
                        for (path, error) in &self.save_failures {
                            ui.label(error);
                            ui.horizontal(|ui| {
                                if ui.button("Review").clicked() {
                                    open = Some(path.clone());
                                    ui.close();
                                }
                                if ui.button("Retry").clicked() {
                                    retry = Some(path.clone());
                                    ui.close();
                                }
                            });
                        }
                    });
            });
            if let Some(path) = open
                && let Some(index) = self.documents.iter().position(|doc| doc.path == path)
            {
                self.select(index);
                self.focus();
            }
            if let Some(path) = retry
                && let Err(error) = self.start_save(ui.ctx(), std::slice::from_ref(&path), true)
            {
                self.save_failures.insert(path, error.to_string());
            }
        } else if !self.has_dirty()
            && self
                .saved_at
                .is_some_and(|start| start.elapsed().as_secs() < 2)
        {
            ui.weak("Saved");
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(2));
        }
    }
}

impl Document {
    #[cfg(test)]
    pub(super) fn save(&mut self) -> io::Result<()> {
        if self.saving {
            return Err(pending_error());
        }
        if self.dirty {
            match self.snapshot().write(&self.path, &self.disk_bytes) {
                Ok(saved) => self.mark_saved(saved),
                Err(error) => {
                    self.save_conflict |= is_conflict(&error);
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn snapshot(&self) -> Revision {
        Revision {
            text: self.text.clone(),
            format: self.format,
            number: self.revision,
        }
    }

    fn mark_saved(&mut self, saved: SavedRevision) {
        self.save_conflict = false;
        self.disk_bytes = Arc::new(saved.bytes);
        self.disk_stamp = saved.stamp;
        self.saved_text = saved.revision.text;
        self.saved_format = saved.revision.format;
        self.saved_revision = saved.revision.number;
        self.update_dirty();
    }
}

impl Revision {
    fn write(self, path: &Path, original_bytes: &[u8]) -> io::Result<SavedRevision> {
        self.write_changes(path, original_bytes).map_err(|error| {
            if is_conflict(&error) {
                error
            } else {
                io::Error::new(error.kind(), format!("{}: {error}", path.display()))
            }
        })
    }

    fn write_changes(self, path: &Path, original_bytes: &[u8]) -> io::Result<SavedRevision> {
        let bytes = self.format.encode(&self.text)?;
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Missing parent directory"))?;
        let conflict = || io::Error::other(DiskConflict(path.to_path_buf()));
        let metadata = || {
            fs::symlink_metadata(path).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    conflict()
                } else {
                    error
                }
            })
        };
        metadata()?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        let _claim = WriteClaim::take(path)?;
        let original = metadata()?;
        if !original.is_file()
            || path.canonicalize()? != path
            || read_file_bytes(path)? != original_bytes
        {
            return Err(conflict());
        }
        if original.permissions().readonly() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The file is read-only",
            ));
        }
        temporary
            .as_file()
            .set_permissions(original.permissions())?;
        let file = temporary.persist(path).map_err(|error| error.error)?;
        Ok(SavedRevision {
            revision: self,
            bytes,
            stamp: file
                .metadata()
                .ok()
                .and_then(|metadata| disk_stamp(&metadata)),
        })
    }
}

pub(super) fn pending_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "A save is in progress. Try again when it finishes.",
    )
}

static WRITING: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

// Different project windows can have the same canonical file open.
struct WriteClaim<'a>(&'a Path);

impl<'a> WriteClaim<'a> {
    fn take(path: &'a Path) -> io::Result<Self> {
        if WRITING.lock().unwrap().insert(path.to_owned()) {
            Ok(Self(path))
        } else {
            Err(pending_error())
        }
    }
}

impl Drop for WriteClaim<'_> {
    fn drop(&mut self) {
        WRITING.lock().unwrap().remove(self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait(editor: &mut Editor, ctx: &egui::Context) -> (Vec<PathBuf>, Option<io::Error>) {
        let start = Instant::now();
        loop {
            if let Some(result) = editor.poll_autosave(ctx) {
                return result;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_micros(100));
        }
    }

    #[test]
    fn background_save_reports_every_failure_and_retries_only_the_selected_path() -> io::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mut editor = Editor::default();
        let ctx = egui::Context::default();
        let paths = ["ok", "first", "second"].map(|name| root.join(name));
        for file in &paths {
            fs::write(file, "base")?;
            editor.restore_revision(&root, file, "edited".into())?;
        }
        for file in &paths[1..] {
            fs::write(file, "external")?;
        }
        editor.start_save(&ctx, &paths, true)?;
        let (saved, failures) = wait(&mut editor, &ctx);
        let message = failures.unwrap().to_string();
        assert!(message.contains("first") && message.contains("second"));
        assert_eq!(saved, paths[..1]);
        assert_eq!(editor.save_failures.len(), 2);
        fs::write(&paths[1], "base")?;
        editor.start_save(&ctx, &paths[1..2], true)?;
        assert!(wait(&mut editor, &ctx).1.is_none());
        assert_eq!(editor.save_failures.len(), 1);
        assert_eq!(fs::read_to_string(&paths[1])?, "edited");
        assert_eq!(fs::read_to_string(&paths[2])?, "external");
        assert!(editor.resource_is_dirty(&paths[2]));
        Ok(())
    }

    #[test]
    fn queued_save_does_not_write_a_later_revision() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mut editor = Editor::default();
        let ctx = egui::Context::default();
        let file = root.join("file");
        fs::write(&file, "base")?;
        editor.restore_revision(&root, &file, "first".into())?;
        editor.start_autosave(&ctx)?;
        editor.replace_document_text(0, "queued".into());
        editor.start_autosave(&ctx)?;
        editor.replace_document_text(0, "later".into());
        assert!(wait(&mut editor, &ctx).1.is_none());
        assert!(!editor.autosaving());
        assert!(editor.resource_is_dirty(&file));
        assert_eq!(fs::read_to_string(file)?, "first");
        assert_eq!(editor.documents[0].text, "later");
        Ok(())
    }

    #[test]
    #[ignore = "measures the cost of submitting and completing file writes"]
    fn measure_background_save_all() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mut editor = Editor::default();
        let ctx = egui::Context::default();
        for index in 0..32 {
            let path = root.join(format!("module{index}.rs"));
            fs::write(&path, "fn sample() { let x = 1; }\n".repeat(2400))?;
            editor.open(&path)?;
        }
        let mut sync = Vec::new();
        let mut submit = Vec::new();
        let mut total = Vec::new();
        for iteration in 0..14 {
            for doc in &mut editor.documents {
                doc.text.push(' ');
                doc.update_dirty();
            }
            let start = Instant::now();
            if iteration % 2 == 0 {
                editor.save_all()?;
                sync.push(start.elapsed());
            } else {
                editor.start_autosave(&ctx)?;
                submit.push(start.elapsed());
                let (saved, error) = wait(&mut editor, &ctx);
                assert!(error.is_none());
                assert_eq!(saved.len(), 32);
                total.push(start.elapsed());
            }
        }
        sync.sort();
        submit.sort();
        total.sort();
        assert!(
            submit[3] < Duration::from_millis(100) && total[3] < Duration::from_secs(8),
            "Background save regression. Submit {:?}, total {:?}",
            submit[3],
            total[3]
        );
        eprintln!(
            "32 Rust files, 2400 lines each, median of seven batches: synchronous {:?}, submission {:?}, background total {:?}",
            sync[3], submit[3], total[3]
        );
        Ok(())
    }
}
