use super::{Document, Editor, file_options::Format, merge::Merge, read_source_text};
use crate::{
    lsp::refactoring::review_lines,
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

type Diff = Vec<(bool, String)>;

pub(super) enum ConflictAction {
    Compare,
    SaveCopy,
    SaveAs,
    Merge,
}

type Review = (Document, Merge);
enum Mode {
    Merge {
        pending: Option<Receiver<io::Result<Review>>>,
        review: Option<Box<Review>>,
    },
    Compare {
        pending: Option<Receiver<io::Result<Diff>>>,
        diff: Option<Diff>,
    },
    SaveCopy {
        switch: bool,
        destination: String,
        pending: Option<Receiver<io::Result<PathBuf>>>,
        saved: Option<PathBuf>,
    },
}

pub(super) struct ConflictDialog {
    source: PathBuf,
    revision: u64,
    apply: Option<(Document, String)>,
    switch_to: Option<Document>,
    opening: Option<Receiver<io::Result<Document>>>,
    text: String,
    format: Format,
    mode: Mode,
    error: Option<String>,
}

impl Editor {
    pub(crate) fn conflict_dialog_open(&self) -> bool {
        self.conflict_dialog.is_some()
    }

    pub(crate) fn save_as(&mut self, ctx: &egui::Context) {
        if let Some(doc) = self.active_document() {
            self.conflict_dialog = Some(ConflictDialog::new(ctx, doc, ConflictAction::SaveAs));
        }
    }

    pub(crate) fn copy_pending(&self) -> bool {
        self.conflict_dialog.as_ref().is_some_and(|dialog| {
            dialog.opening.is_some()
                || matches!(
                    dialog.mode,
                    Mode::SaveCopy {
                        pending: Some(_),
                        ..
                    }
                )
        })
    }

    pub(super) fn conflict_dialog_ui(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.conflict_dialog.take() else {
            return;
        };
        let close = dialog.ui(ctx);
        let change = if let Some(disk) = dialog.switch_to.take() {
            let text = disk.text.clone();
            Some((disk, text, true))
        } else {
            dialog.apply.take().map(|(disk, text)| (disk, text, false))
        };
        if let Some((disk, text, switch)) = change {
            if let Err(error) =
                self.accept_review(&dialog.source, dialog.revision, disk, text, switch)
            {
                dialog.error = Some(error.to_string());
                self.conflict_dialog = Some(dialog);
                return;
            }
        } else if !close {
            self.conflict_dialog = Some(dialog);
            return;
        }
        self.focus();
    }

    fn accept_review(
        &mut self,
        path: &Path,
        revision: u64,
        disk: Document,
        text: String,
        switch: bool,
    ) -> io::Result<()> {
        super::check_source(text.as_bytes())?;
        let index = self.documents.iter().position(|doc| doc.path == path && doc.revision == revision && !doc.saving)
            .ok_or_else(|| io::Error::other("The original tab changed. Close this review and try again. Any saved copy is on disk."))?;
        if switch && self.documents.iter().any(|doc| doc.path == disk.path) {
            return Err(io::Error::other(
                "The destination is already open. The copy is on disk. Check both tabs.",
            ));
        }
        let doc = &mut self.documents[index];
        if switch {
            doc.path = disk.path;
            doc.syntax = disk.syntax;
            doc.shell_injection = false;
            doc.structure = None;
            doc.test_markers = None;
            for view in &mut doc.views {
                view.layout = None;
            }
        }
        if doc.format == doc.saved_format || switch {
            doc.format = disk.format;
        }
        doc.saved_format = disk.format;
        doc.saved_text = disk.text;
        doc.disk_stamp = disk.disk_stamp;
        doc.disk_bytes = disk.disk_bytes;
        doc.save_conflict = false;
        self.save_failures.remove(path);
        self.revision += 1;
        doc.saved_revision = self.revision;
        if doc.text != text {
            doc.replace_text(text);
        }
        doc.update_dirty();
        if doc.dirty {
            self.revision += 1;
        }
        doc.revision = self.revision;
        self.select(index);
        self.invalidate_diff();
        Ok(())
    }
}

impl Document {
    pub(super) fn conflict_banner(&self, ui: &mut egui::Ui) -> Option<ConflictAction> {
        let mut action = None;
        theme::toolbar_frame(ui.ctx()).show(ui, |ui| {
            ui.take_available_width();
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!(
                        "{} changed on disk. Your edits are still open.",
                        self.name()
                    ),
                );
                if ui.add(theme::quiet_button("Compare with Disk…")).clicked() {
                    action = Some(ConflictAction::Compare);
                }
                if ui.add(theme::quiet_button("Merge with Disk…")).clicked() {
                    action = Some(ConflictAction::Merge);
                }
                if ui.add(theme::quiet_button("Save a Copy…")).clicked() {
                    action = Some(ConflictAction::SaveCopy);
                }
            });
        });
        action
    }
}

impl ConflictDialog {
    pub(super) fn new(ctx: &egui::Context, document: &Document, action: ConflictAction) -> Self {
        let source = document.path.clone();
        let text = document.text.clone();
        let mut error = None;
        let mode = match action {
            ConflictAction::Compare => {
                let file = source.clone();
                let edits = text.clone();
                let pending = match run(ctx, move || {
                    let disk = read_source_text(&file)?;
                    Ok(review_lines(&disk, &edits))
                }) {
                    Ok(pending) => Some(pending),
                    Err(cause) => {
                        error = Some(cause.to_string());
                        None
                    }
                };
                Mode::Compare {
                    pending,
                    diff: None,
                }
            }
            ConflictAction::Merge => {
                let base = document.saved_text.clone();
                let local = text.clone();
                let path = source.clone();
                let pending = run(ctx, move || {
                    let disk = Document::read(path)?;
                    let merge = Merge::new(&base, &local, &disk.text)?;
                    Ok((disk, merge))
                })
                .map_err(|e| error = Some(e.to_string()))
                .ok();
                Mode::Merge {
                    pending,
                    review: None,
                }
            }
            ConflictAction::SaveAs | ConflictAction::SaveCopy => {
                let mut filename = source
                    .file_stem()
                    .unwrap_or(source.as_os_str())
                    .to_os_string();
                filename.push(".local");
                if let Some(extension) = source.extension() {
                    filename.push(".");
                    filename.push(extension);
                }
                let destination = source.with_file_name(filename).display().to_string();
                Mode::SaveCopy {
                    switch: matches!(action, ConflictAction::SaveAs),
                    destination,
                    pending: None,
                    saved: None,
                }
            }
        };
        Self {
            source,
            revision: document.revision,
            apply: None,
            switch_to: None,
            opening: None,
            text,
            format: document.format,
            mode,
            error,
        }
    }

    fn ui(&mut self, ctx: &egui::Context) -> bool {
        let mut close = false;
        let mut save = false;
        let mut saving = false;
        let response = dialog::show(ctx, egui::Id::new("save-conflict"), 620.0, |ui| {
            match &mut self.mode {
                Mode::Merge { pending, review } => {
                    close = dialog::header(ui, "Merge with Disk");
                    if let Some(result) = poll(pending) {
                        match result {
                            Ok(data) => *review = Some(Box::new(data)),
                            Err(error) => {
                                self.error = Some(format!(
                                    "Couldn’t load the disk version. {error} Close and retry or save a copy."
                                ))
                            }
                        }
                    }
                    if pending.is_some() {
                        ui.spinner();
                    }
                    if let Some(text) = review.as_mut().and_then(|data| data.1.ui(ui)) {
                        if let Err(error) = super::check_source(text.as_bytes()) {
                            self.error = Some(error.to_string());
                        } else if let Some(data) = review.take() {
                            self.apply = Some((data.0, text));
                        }
                    }
                }
                Mode::Compare { pending, diff } => {
                    close = dialog::header(ui, "Compare with Disk");
                    ui.label(self.source.display().to_string());
                    if let Some(result) = poll(pending) {
                        match result {
                            Ok(lines) => *diff = Some(lines),
                            Err(error) => {
                                self.error =
                                    Some(format!("Couldn’t read the file on disk. {error}"))
                            }
                        }
                    }
                    if let Some(diff) = diff {
                        if diff.is_empty() {
                            ui.label("The file on disk and your edits have the same text.");
                        } else {
                            ui.weak("− On disk    + In the editor");
                            let height = dialog::remaining_height(ui, 30.0).clamp(50.0, 330.0);
                            egui::ScrollArea::both().max_height(height).show(ui, |ui| {
                                for (added, line) in diff {
                                    let (sign, color) = if *added {
                                        ('+', theme::colors(ui.ctx()).success)
                                    } else {
                                        ('−', ui.visuals().error_fg_color)
                                    };
                                    ui.colored_label(
                                        color,
                                        egui::RichText::new(format!("{sign} {line}")).monospace(),
                                    );
                                }
                            });
                        }
                    } else if pending.is_some() {
                        ui.label("Reading the file on disk…");
                    }
                }
                Mode::SaveCopy {
                    switch,
                    destination,
                    pending,
                    saved,
                } => {
                    dialog::heading(ui, if *switch { "Save As" } else { "Save a Copy" });
                    if *switch {
                        ui.weak("Save to a new file and continue editing it. The original stays on disk.");
                    }
                    if let Some(result) = poll(&mut self.opening) {
                        match result {
                            Ok(doc) if doc.text == self.text => self.switch_to = Some(doc),
                            _ => self.error = Some(
                                "The copy was saved but could not be verified. Open it separately."
                                    .into(),
                            ),
                        }
                    }
                    if let Some(result) = poll(pending) {
                        match result {
                            Ok(path) => {
                                if *switch {
                                    let target = path.clone();
                                    match run(ctx, move || Document::read(target.canonicalize()?)) {
                                        Ok(job) => self.opening = Some(job),
                                        Err(error) => self.error = Some(error.to_string()),
                                    }
                                }
                                *saved = Some(path);
                            }
                            Err(error) => {
                                self.error = Some(format!("Couldn’t save the copy. {error}"))
                            }
                        }
                    }
                    saving = pending.is_some() || self.opening.is_some();
                    if self.opening.is_some() {
                        ui.spinner();
                    } else if let Some(path) = saved {
                        ui.label(format!("Copy saved to {}", path.display()));
                        dialog::footer(ui, |ui| {
                            close = theme::primary_action(ui, true, "Done").clicked()
                        });
                    } else {
                        let label = ui.label("Copy path");
                        ui.add_enabled(
                            !saving,
                            theme::text_field(destination).desired_width(f32::INFINITY),
                        )
                        .labelled_by(label.id);
                        if saving {
                            ui.label("Saving copy…");
                        }
                        dialog::footer(ui, |ui| {
                            save = theme::primary_action(
                                ui,
                                !saving && !destination.trim().is_empty(),
                                if *switch { "Save As" } else { "Save Copy" },
                            )
                            .clicked();
                            close = ui
                                .add_enabled(!saving, theme::action_button("Cancel"))
                                .clicked();
                        });
                    }
                }
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        });
        if save
            && let Mode::SaveCopy {
                destination,
                pending,
                ..
            } = &mut self.mode
        {
            let path = crate::app::expand_path(destination.trim());
            let path = self
                .source
                .parent()
                .unwrap_or_else(|| Path::new(""))
                .join(path);
            let format = self.format;
            let text = self.text.clone();
            self.error = None;
            match run(ctx, move || save_copy(path, format, &text)) {
                Ok(result) => *pending = Some(result),
                Err(error) => self.error = Some(error.to_string()),
            }
            ctx.request_repaint();
        }
        close || (!saving && !save && response.should_close())
    }
}

fn save_copy(path: PathBuf, format: Format, text: &str) -> io::Result<PathBuf> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("Choose a directory for the copy."))?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(&format.encode(text)?)?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(&path).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "A file already exists at that path. Choose a different name.",
            )
        } else {
            error.error
        }
    })?;
    Ok(path)
}

fn run<T: Send + 'static>(
    ctx: &egui::Context,
    job: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<Receiver<io::Result<T>>> {
    let (sender, receiver) = mpsc::channel();
    let viewport = ctx.viewport_id();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("sill-save-conflict".into())
        .spawn(move || {
            let result = job();
            if sender.send(result).is_ok() {
                ctx.request_repaint_of(viewport);
            }
        })?;
    Ok(receiver)
}

fn poll<T>(pending: &mut Option<Receiver<io::Result<T>>>) -> Option<io::Result<T>> {
    let result = match pending.as_ref()?.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Disconnected) => {
            Err(io::Error::other("The file operation stopped. Try again."))
        }
        Err(TryRecvError::Empty) => return None,
    };
    *pending = None;
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_conflict_keeps_edits_and_copy_never_overwrites() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let path = root.join("document.txt");
        let copy = root.join("document.local.txt");
        std::fs::write(&path, "old\r\n")?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        editor.replace_active_text("editor\n".into());
        std::fs::write(&path, "disk\r\n")?;
        assert!(crate::editor::autosave::is_conflict(
            &editor.save_active().unwrap_err()
        ));
        let document = editor.active_document().unwrap();
        assert!(document.save_conflict);
        assert_eq!(document.text, "editor\n");
        save_copy(copy.clone(), document.format, &document.text)?;
        assert_eq!(std::fs::read(&copy)?, b"editor\r\n");
        assert_eq!(
            save_copy(copy.clone(), document.format, "other")
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&copy)?, b"editor\r\n");
        assert_eq!(std::fs::read(&path)?, b"disk\r\n");
        Ok(())
    }
}
