use super::{Cancellation, GitPanel, repository, workflows};
use crate::{
    editor::{Document, Hint},
    lsp::Position,
};
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

pub(super) struct Request {
    path: PathBuf,
    head: String,
    revision: u64,
    line: u32,
    start: Instant,
    cancel: Cancellation,
    state: State,
}

enum State {
    Waiting,
    Running(mpsc::Receiver<Option<String>>),
    Ready(Option<String>),
}

impl Drop for Request {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl GitPanel {
    pub(crate) fn line_annotation(
        &mut self,
        doc: Option<&Document>,
        ctx: &egui::Context,
    ) -> Option<Hint> {
        let target = doc.and_then(|doc| {
            let repo = self.status.as_ref()?.as_ref().ok()?.as_ref()?;
            Some((
                doc,
                &repo.root,
                repo.head.as_ref()?,
                doc.path.strip_prefix(&repo.root).ok()?,
            ))
        });
        let Some((doc, root, head, relative)) = target else {
            self.line_blame = None;
            return None;
        };
        let line = doc.selection.end.line;
        if self.line_blame.as_ref().is_none_or(|r| {
            r.line != line || r.path != doc.path || r.revision != doc.revision || r.head != *head
        }) {
            self.line_blame = Some(Request {
                path: doc.path.clone(),
                head: head.clone(),
                revision: doc.revision,
                line,
                start: Instant::now() + Duration::from_millis(450),
                state: State::Waiting,
                cancel: Cancellation::default(),
            });
        }
        let request = self.line_blame.as_mut()?;
        match &request.state {
            State::Waiting => {
                let wait = request.start.saturating_duration_since(Instant::now());
                if !wait.is_zero() {
                    ctx.request_repaint_after(wait);
                    return None;
                }
                let cancel = request.cancel.clone();
                let (send, recv) = mpsc::channel();
                request.state = State::Running(recv);
                let root = root.clone();
                let relative = relative.to_owned();
                let ctx = ctx.clone();
                let viewport = ctx.viewport_id();
                std::thread::spawn(move || {
                    let result = lookup(&root, &relative, line, &cancel);
                    if send.send(result).is_ok() {
                        ctx.request_repaint_of(viewport);
                    }
                });
                return None;
            }
            State::Running(pending) => match pending.try_recv() {
                Ok(label) => request.state = State::Ready(label),
                Err(mpsc::TryRecvError::Disconnected) => request.state = State::Ready(None),
                Err(mpsc::TryRecvError::Empty) => return None,
            },
            State::Ready(_) => {}
        }
        let State::Ready(Some(label)) = &request.state else {
            return None;
        };
        Some(Hint {
            position: Position { line, character: 0 },
            label: label.clone(),
        })
    }
}

pub(super) fn lookup(root: &Path, path: &Path, line: u32, cancel: &Cancellation) -> Option<String> {
    let mut command = repository::command(root);
    let number = line.checked_add(1)?;
    command
        .args([
            "--literal-pathspecs",
            "blame",
            "--line-porcelain",
            "-L",
            &format!("{number},{number}"),
            "--",
        ])
        .arg(path);
    let bytes = workflows::execute_with_output_limit(command, cancel, 16 * 1024).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let oid = text.split_whitespace().next()?;
    if oid.bytes().all(|b| b == b'0') {
        return Some("Uncommitted changes".into());
    }
    let field = |key: &str| text.lines().find_map(|line| line.strip_prefix(key));
    let author: String = field("author ")?.chars().take(36).collect();
    let subject: String = field("summary ")?.chars().take(72).collect();
    Some(format!("{author} · {} · {subject}", oid.get(..8)?))
}
