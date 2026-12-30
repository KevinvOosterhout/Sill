use crate::{
    editor::Editor,
    lsp::{Position, Span},
    theme::dialog,
};
use eframe::egui;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;
const MAX_DOCUMENTS: usize = 16;
const MAX_MATCHES: usize = 200;

struct Snapshot {
    path: PathBuf,
    revision: u64,
    text: String,
}

struct Match {
    path: PathBuf,
    revision: u64,
    span: Span,
}

pub(super) struct Duplicates {
    pending: Receiver<Vec<Match>>,
    cancel: Arc<AtomicBool>,
    rows: Option<Vec<Match>>,
    error: Option<&'static str>,
}

impl Drop for Duplicates {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Duplicates {
    pub(super) fn start(editor: &Editor, root: &Path, ctx: &egui::Context) -> io::Result<Self> {
        let active = editor
            .active_document()
            .ok_or_else(|| io::Error::other("Open a source file."))?;
        let source = active
            .selection
            .bytes(&active.text)
            .ok_or_else(|| io::Error::other("Select the code to compare."))?;
        let needle = active.text[source.clone()].trim_matches('\n');
        if needle.trim().len() < 12 || needle.len() > 4096 || needle.lines().count() > 128 {
            return Err(io::Error::other(
                "Select 12 to 4,096 bytes and up to 128 lines of code.",
            ));
        }
        let mut bytes = 0;
        let documents = std::iter::once(active)
            .chain(
                editor
                    .documents()
                    .iter()
                    .filter(|doc| doc.path != active.path),
            )
            .filter(|doc| doc.path.starts_with(root))
            .take(MAX_DOCUMENTS)
            .take_while(|doc| {
                bytes += doc.text.len();
                bytes <= MAX_SNAPSHOT_BYTES
            })
            .map(|doc| Snapshot {
                path: doc.path.clone(),
                revision: doc.revision,
                text: doc.text.clone(),
            })
            .collect::<Vec<_>>();
        let target_path = active.path.clone();
        let needle = needle.to_owned();
        let (sender, pending) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::Builder::new()
            .name("sill-duplicates".into())
            .spawn(move || {
                let needle: Vec<_> = needle.lines().map(str::trim).collect();
                let mut rows = Vec::new();
                for doc in documents {
                    let mut offset = 0;
                    let lines: Vec<_> = doc
                        .text
                        .split_inclusive('\n')
                        .map(|line| {
                            let start = offset;
                            offset += line.len();
                            (start, line.trim())
                        })
                        .collect();
                    for slice in lines.windows(needle.len()) {
                        if cancelled.load(Ordering::Relaxed) {
                            return;
                        }
                        if !slice
                            .iter()
                            .zip(&needle)
                            .all(|((_, body), expected)| body == expected)
                        {
                            continue;
                        }
                        let start = slice[0].0;
                        let last = slice.last().expect("nonempty needle").0;
                        let end = last
                            + doc.text[last..]
                                .split('\n')
                                .next()
                                .unwrap_or_default()
                                .len();
                        if doc.path == target_path && start < source.end && source.start < end {
                            continue;
                        }
                        rows.push(Match {
                            path: doc.path.clone(),
                            revision: doc.revision,
                            span: Span {
                                start: Position::at(&doc.text, start),
                                end: Position::at(&doc.text, end),
                            },
                        });
                        if rows.len() == MAX_MATCHES {
                            break;
                        }
                    }
                    if rows.len() == MAX_MATCHES {
                        break;
                    }
                }
                let _ = sender.send(rows);
                ctx.request_repaint_of(viewport);
            })?;
        Ok(Self {
            pending,
            cancel,
            rows: None,
            error: None,
        })
    }

    pub(super) fn show(
        &mut self,
        editor: &Editor,
        root: &Path,
        ctx: &egui::Context,
    ) -> (bool, Option<(PathBuf, Span)>) {
        if self.rows.is_none() && self.error.is_none() {
            match self.pending.try_recv() {
                Ok(rows) => self.rows = Some(rows),
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("The duplicate search was interrupted.")
                }
                Err(TryRecvError::Empty) => (),
            }
        }
        let response = dialog::show(ctx, egui::Id::new("locate-duplicates"), 520.0, |ui| {
            let close = dialog::header(ui, "Locate Duplicates");
            ui.label(
                "Matches compare complete lines in up to 16 open files and ignore indentation.",
            );
            let mut jump = None;
            if let Some(error) = self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            } else if let Some(rows) = &self.rows {
                if rows.is_empty() {
                    ui.label("No duplicates found in the scanned buffers.");
                }
                egui::ScrollArea::vertical()
                    .max_height(dialog::remaining_height(ui, 0.0).clamp(0.0, 320.0))
                    .show(ui, |ui| {
                        for row in rows {
                            let current = editor
                                .documents()
                                .iter()
                                .any(|doc| doc.path == row.path && doc.revision == row.revision);
                            let path = row.path.strip_prefix(root).unwrap_or(&row.path);
                            if ui
                                .add_enabled(
                                    current,
                                    egui::Button::new(format!(
                                        "{}:{}",
                                        path.display(),
                                        row.span.start.line + 1
                                    )),
                                )
                                .on_disabled_hover_text("This file changed after the search.")
                                .clicked()
                            {
                                jump = Some((row.path.clone(), row.span));
                            }
                        }
                    });
            } else {
                ui.spinner();
            }
            (close, jump)
        });
        (
            response.inner.0 || response.should_close(),
            response.inner.1,
        )
    }
}
