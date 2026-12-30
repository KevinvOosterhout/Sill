use crate::editor::MAX_FILE_BYTES;
use arboard::{Clipboard, GetExtLinux, LinuxClipboardKind};
use eframe::egui;
use std::{
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

static READING_PRIMARY: AtomicBool = AtomicBool::new(false);

pub(in crate::editor) struct PrimaryPaste {
    result: Receiver<Option<String>>,
    revision: u64,
    caret: usize,
}

impl PrimaryPaste {
    pub(in crate::editor) fn start(ui: &egui::Ui, revision: u64, caret: usize) -> Option<Self> {
        if READING_PRIMARY.swap(true, Ordering::AcqRel) {
            return None;
        }
        let (send, result) = mpsc::sync_channel(1);
        let ctx = ui.ctx().clone();
        let viewport = ctx.viewport_id();
        let worker = std::thread::Builder::new()
            .name("editor-primary-selection".into())
            .spawn(move || {
                let mut clipboard = Clipboard::new().ok();
                let text = clipboard.as_mut().and_then(|clipboard| {
                    clipboard
                        .get()
                        .clipboard(LinuxClipboardKind::Primary)
                        .text()
                        .ok()
                });
                let _ =
                    send.send(text.filter(|text| !text.is_empty() && text.len() <= MAX_FILE_BYTES));
                READING_PRIMARY.store(false, Ordering::Release);
                ctx.request_repaint_of(viewport);
            });
        if worker.is_err() {
            READING_PRIMARY.store(false, Ordering::Release);
            return None;
        }
        Some(Self {
            result,
            revision,
            caret,
        })
    }

    pub(in crate::editor) fn take_text(
        pending: &mut Option<Self>,
        ui: &egui::Ui,
        eligible: bool,
        revision: u64,
        selection: Option<&Range<usize>>,
    ) -> Option<String> {
        let paste = pending.as_ref()?;
        let intervening_input = ui.input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key { pressed: true, .. }
                        | egui::Event::PointerButton { pressed: true, .. }
                        | egui::Event::Text(_)
                        | egui::Event::Ime(_)
                        | egui::Event::Paste(_)
                        | egui::Event::Cut
                        | egui::Event::WindowFocused(false)
                )
            })
        });
        if !eligible
            || revision != paste.revision
            || selection != Some(&(paste.caret..paste.caret))
            || intervening_input
        {
            *pending = None;
            return None;
        }
        match paste.result.try_recv() {
            Err(TryRecvError::Empty) => None,
            result => {
                *pending = None;
                result.ok().flatten()
            }
        }
    }
}
