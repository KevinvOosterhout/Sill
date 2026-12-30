//! Interactive opens are coalesced per editor. Only the newest request can select a tab.
use super::{Document, Editor, EditorLocation, MAX_FILE_BYTES, Span, large_file::Viewer};
use eframe::egui;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

pub(super) enum Intent {
    Open,
    Jump(Span),
    Right(Option<Span>),
    Preview,
    History(bool),
    Location(EditorLocation),
    Reopen,
}

struct Request {
    path: PathBuf,
    intent: Intent,
    revision: u64,
    pane: usize,
    started: Instant,
    result: Option<Receiver<io::Result<Loaded>>>,
}

enum Loaded {
    Document(Box<Document>),
    Large(PathBuf),
}

#[derive(Default)]
pub(super) struct Opening {
    interactive: bool,
    request: Option<Request>,
    workers: Vec<std::thread::JoinHandle<()>>,
    viewer: Option<Viewer>,
    warm: Option<(PathBuf, Instant, bool)>,
}

fn load(path: &Path) -> io::Result<Loaded> {
    let path = path.canonicalize()?;
    let meta = fs::metadata(&path)?;
    if !meta.is_file() {
        return Err(io::Error::other("Choose a regular file."));
    }
    if meta.len() > MAX_FILE_BYTES as u64 {
        return Ok(Loaded::Large(path));
    }
    Document::read(path).map(Box::new).map(Loaded::Document)
}

impl Editor {
    pub(crate) fn viewing_large_file(&self) -> bool {
        self.opening.viewer.is_some()
    }

    pub(crate) fn opening_file(&self) -> bool {
        self.opening.request.is_some()
    }

    pub(super) fn cancel_open(&mut self) {
        self.opening.request = None;
    }

    pub(super) fn defer_open(&mut self, path: &Path, intent: Intent) -> bool {
        self.cancel_open();
        if !self.opening.interactive || self.documents.iter().any(|d| d.path == path) {
            return false;
        }
        self.opening.request = Some(Request {
            path: path.into(),
            intent,
            revision: self.revision,
            pane: self.active_pane,
            started: Instant::now(),
            result: None,
        });
        true
    }

    // Warm the OS cache only. An explicit open still verifies the path and reads current bytes.
    pub(crate) fn prefetch(&mut self, ctx: &egui::Context, path: Option<&Path>) {
        let Some(path) = path else {
            self.opening.warm = None;
            return;
        };
        if self.opening_file() || self.documents.iter().any(|d| d.path == path) {
            return;
        }
        let warm = &mut self.opening.warm;
        if warm.as_ref().is_none_or(|(p, _, _)| p != path) {
            *warm = Some((path.into(), Instant::now(), false));
        }
        let (_, start, done) = warm.as_mut().unwrap();
        if *done {
            return;
        }
        if let Some(wait) = Duration::from_millis(180).checked_sub(start.elapsed()) {
            ctx.request_repaint_after(wait);
        } else if self.opening.workers.is_empty() {
            *done = true;
            let path = path.to_owned();
            if let Ok(worker) = std::thread::Builder::new()
                .name("sill-prefetch".into())
                .spawn(move || {
                    if fs::symlink_metadata(&path)
                        .is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE_BYTES as u64)
                    {
                        let _ = super::read_file_bytes(&path);
                    }
                })
            {
                self.opening.workers.push(worker);
            }
        }
    }

    pub(crate) fn begin_open_frame(&mut self) -> io::Result<()> {
        self.opening.interactive = true;
        self.opening.workers.retain(|job| !job.is_finished());
        if self
            .opening
            .request
            .as_ref()
            .is_some_and(|r| r.pane != self.active_pane || r.revision != self.revision)
        {
            self.cancel_open();
        }
        let Some(rx) = self
            .opening
            .request
            .as_ref()
            .and_then(|r| r.result.as_ref())
        else {
            return Ok(());
        };
        let result = match rx.try_recv() {
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => {
                Err(io::Error::other("File reader stopped. Try again."))
            }
            Ok(result) => result,
        };
        let request = self.opening.request.take().unwrap();
        let loaded = result
            .map_err(|e| io::Error::new(e.kind(), format!("{} · {e}", request.path.display())))?;
        if matches!(
            request.intent,
            Intent::History(_) | Intent::Location(_) | Intent::Reopen
        ) {
            let path = match &loaded {
                Loaded::Large(path) => path,
                Loaded::Document(doc) => &doc.path,
            };
            if path != &request.path {
                return Err(io::Error::other(
                    "The file moved. Reopen it from the project.",
                ));
            }
        }
        let path = match loaded {
            Loaded::Large(path) => {
                let span = match request.intent {
                    Intent::Jump(span) | Intent::Right(Some(span)) => Some(span),
                    Intent::Location(loc) => Some(Span {
                        start: loc.position,
                        end: loc.position,
                    }),
                    _ => None,
                };
                self.opening.viewer =
                    Some(Viewer::new(path, span.map(|s| u64::from(s.start.line) + 1)));
                return Ok(());
            }
            Loaded::Document(doc) => {
                let path = doc.path.clone();
                if !self.documents.iter().any(|d| d.path == path) {
                    self.add_document(*doc);
                }
                path
            }
        };
        match request.intent {
            Intent::Open => self.open(&path),
            Intent::Jump(span) => self.jump_to(&path, span),
            Intent::Right(span) => self.open_right(&path, span),
            Intent::Preview => self.preview(&path),
            Intent::History(forward) => self.navigate(forward),
            Intent::Location(location) => self.open_location(&location),
            Intent::Reopen => self.reopen_tab(),
        }
    }

    pub(crate) fn finish_open_frame(&mut self, ctx: &egui::Context) -> io::Result<()> {
        self.opening.interactive = false;
        if let Some(viewer) = &mut self.opening.viewer
            && viewer.ui(ctx)
        {
            self.opening.viewer = None;
            self.focus();
        }
        let Some(request) = &mut self.opening.request else {
            return Ok(());
        };
        if request.result.is_none() && self.opening.workers.len() < 2 {
            let path = request.path.clone();
            let (send, receive) = mpsc::channel();
            let viewport = ctx.viewport_id();
            let context = ctx.clone();
            let worker = std::thread::Builder::new()
                .name("sill-open".into())
                .spawn(move || {
                    if send.send(load(&path)).is_ok() {
                        context.request_repaint_of(viewport);
                    }
                });
            match worker {
                Ok(worker) => self.opening.workers.push(worker),
                Err(error) => {
                    self.cancel_open();
                    return Err(error);
                }
            }
            request.result = Some(receive);
        }
        ctx.request_repaint_after(Duration::from_millis(60));
        if request.started.elapsed() > Duration::from_millis(120) {
            let cancel = egui::Area::new("opening-file".into())
                .anchor(egui::Align2::CENTER_TOP, [0., 52.])
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(format!(
                                    "Opening {}…",
                                    request
                                        .path
                                        .file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                ));
                                ui.button("Cancel").clicked()
                            })
                            .inner
                        })
                        .inner
                })
                .inner;
            if cancel {
                self.cancel_open();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn superseded_open_preserves_edits_and_targets_the_right_split() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let mut editor = Editor::default();
        let ctx = egui::Context::default();
        let paths = ["active", "superseded", "chosen"].map(|name| root.join(name));
        for path in &paths {
            fs::write(path, "saved")?;
        }
        editor.open(&paths[0])?;
        editor.stage_changes(&root, vec![paths[0].clone()], |_, _| Ok("dirty".into()))?;
        editor.begin_open_frame()?;
        editor.open(&paths[1])?;
        editor.finish_open_frame(&ctx)?;
        assert_eq!(editor.active_document().unwrap().text, "dirty");
        // Supersede even a completed read before the UI consumes it.
        editor.opening.interactive = true;
        editor.open_right(&paths[2], Some(Span::default()))?;
        editor.finish_open_frame(&ctx)?;
        let start = Instant::now();
        while editor.opening_file() {
            assert!(start.elapsed() < Duration::from_secs(3));
            editor.begin_open_frame()?;
            editor.finish_open_frame(&ctx)?;
            std::thread::yield_now();
        }
        assert_eq!(editor.active_pane, 1);
        assert_eq!(editor.active_path(), Some(paths[2].as_path()));
        assert_eq!(editor.documents().len(), 2);
        assert_eq!(editor.dirty_paths(), vec![paths[0].clone()]);
        Ok(())
    }

    #[test]
    #[ignore = "local file-open timing"]
    fn background_open_timing() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let body = "fn sample() { let x = 1; }\n".repeat(55_000);
        let ctx = egui::Context::default();
        let mut editor = Editor::default();
        let mut timings = [Vec::new(), Vec::new(), Vec::new()];
        for i in 0..11 {
            let path = root.join(format!("source{i}.rs"));
            fs::write(&path, &body)?;
            let start = Instant::now();
            std::hint::black_box(load(&path)?);
            timings[0].push(start.elapsed());
            let start = Instant::now();
            editor.begin_open_frame()?;
            editor.open(&path)?;
            editor.finish_open_frame(&ctx)?;
            timings[1].push(start.elapsed());
            while editor.opening_file() {
                assert!(start.elapsed() < Duration::from_secs(5));
                editor.begin_open_frame()?;
                editor.finish_open_frame(&ctx)?;
                std::thread::sleep(Duration::from_micros(100));
            }
            timings[2].push(start.elapsed());
        }
        for times in &mut timings {
            times.sort();
        }
        eprintln!(
            "{} bytes, median synchronous {:?}, submit {:?}, completion {:?}",
            body.len(),
            timings[0][5],
            timings[1][5],
            timings[2][5]
        );
        Ok(())
    }
}
