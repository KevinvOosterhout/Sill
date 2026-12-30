//! Read-only, bounded text windows. Never put a partial file into an editable Document.
use crate::theme::dialog;
use eframe::egui;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

const PAGE: usize = 64 * 1024;
const MAX_QUERY: usize = 1024;

#[derive(Clone)]
enum Action {
    Page(u64),
    Line(u64),
    Find(String, u64),
    Tail,
}

struct Page {
    start: u64,
    end: u64,
    size: u64,
    text: String,
    rows: Vec<Range<usize>>,
    target: u64,
    highlight: usize,
}

fn seek_target(
    file: &mut File,
    size: u64,
    action: &Action,
    cancel: &AtomicBool,
) -> io::Result<u64> {
    let mut position = 0;
    let mut line = 1;
    let (needle, overlap) = match action {
        Action::Page(offset) => return Ok((*offset).min(size.saturating_sub(1))),
        Action::Tail => return Ok(size.saturating_sub(PAGE as u64)),
        Action::Line(1) => return Ok(0),
        Action::Line(_) => (None, 0),
        Action::Find(query, start) => {
            if query.is_empty() || query.len() > MAX_QUERY {
                return Err(io::Error::other("Enter 1–1,024 bytes to find."));
            }
            position = (*start).min(size);
            let re = regex::bytes::Regex::new(&regex::escape(query)).map_err(io::Error::other)?;
            (Some(re), query.len() - 1)
        }
    };
    let mut buffer = vec![0; PAGE + MAX_QUERY];
    let initial = position;
    // A second pass wraps Find once. Include overlap at both chunk and wrap boundaries.
    for end in [
        size,
        if initial == 0 {
            0
        } else {
            size.min(initial.saturating_add(overlap as u64))
        },
    ] {
        file.seek(SeekFrom::Start(position))?;
        let mut carry = 0;
        while position < end {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::Error::other("Canceled"));
            }
            let n = (end - position).min(PAGE as u64) as usize;
            file.read_exact(&mut buffer[carry..carry + n])?;
            let chunk = &buffer[..carry + n];
            if let Some(re) = &needle {
                if let Some(found) = re.find(chunk) {
                    return Ok(position - carry as u64 + found.start() as u64);
                }
            } else if let Action::Line(target) = action {
                for (i, &byte) in chunk.iter().enumerate() {
                    if byte == b'\n' {
                        line += 1;
                        if line == *target {
                            return Ok(position + i as u64 + 1);
                        }
                    }
                }
            }
            let len = chunk.len();
            carry = overlap.min(len);
            buffer.copy_within(len - carry..len, 0);
            position += n as u64;
        }
        position = 0;
    }
    Err(io::Error::other(if needle.is_some() {
        "No matches."
    } else {
        "Line is past the end of the file."
    }))
}

fn read_page(path: &Path, action: &Action, cancel: &AtomicBool) -> io::Result<Page> {
    if path.canonicalize()? != path || !path.metadata()?.is_file() {
        return Err(io::Error::other(
            "The file moved. Reopen it from the project.",
        ));
    }
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let target = seek_target(&mut file, size, action, cancel)?;
    let start = if matches!(action, Action::Find(..)) {
        target.saturating_sub(96)
    } else {
        target
    };
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; (size - start).min(PAGE as u64) as usize];
    file.read_exact(&mut bytes)?;
    if bytes.contains(&0) {
        return Err(io::Error::other(
            "This page contains binary data. Choose a UTF-8 text file.",
        ));
    }
    // A page boundary may cut through a UTF-8 character.
    let skip = if start == 0 {
        0
    } else {
        bytes
            .iter()
            .take(3)
            .take_while(|b| **b & 0xc0 == 0x80)
            .count()
    };
    let bytes = &bytes[skip..];
    let start = start + skip as u64;
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) if e.error_len().is_none() && start + (bytes.len() as u64) < size => {
            std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap()
        }
        Err(_) => return Err(io::Error::other("This page isn’t UTF-8 text.")),
    };
    let mut rows = Vec::new();
    let mut offset = 0;
    let mut highlight = 0;
    for line in text.split_inclusive('\n') {
        let end = offset + line.len();
        while offset < end {
            let mut next = end.min(offset + 1024);
            while !text.is_char_boundary(next) {
                next -= 1;
            }
            if start + offset as u64 <= target {
                highlight = rows.len();
            }
            rows.push(offset..next);
            offset = next;
        }
    }
    Ok(Page {
        target,
        start,
        end: start + text.len() as u64,
        size,
        rows,
        text: text.into(),
        highlight,
    })
}

struct Job {
    rx: Receiver<io::Result<Page>>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub(super) struct Viewer {
    path: PathBuf,
    page: Option<Page>,
    job: Option<Job>,
    action: Action,
    pending: bool,
    query: String,
    line: String,
    follow: bool,
    last_read: Instant,
    error: Option<String>,
    reset_scroll: bool,
}

impl Viewer {
    pub(super) fn new(path: PathBuf, line: Option<u64>) -> Self {
        Self {
            path,
            page: None,
            job: None,
            action: line.map_or(Action::Page(0), Action::Line),
            pending: true,
            query: String::new(),
            line: String::new(),
            follow: false,
            last_read: Instant::now(),
            error: None,
            reset_scroll: false,
        }
    }

    fn request(&mut self, action: Action) {
        self.follow = matches!(action, Action::Tail);
        self.action = action;
        self.pending = true;
        self.error = None;
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.job {
            let result = match job.rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Disconnected) => Err(io::Error::other("Reader interrupted.")),
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    return;
                }
            };
            let canceled = job.cancel.load(Ordering::Relaxed);
            self.job = None;
            self.last_read = Instant::now();
            if !canceled {
                match result {
                    Ok(page) => {
                        self.page = Some(page);
                        self.reset_scroll = true;
                    }
                    Err(error) => {
                        self.error = Some(error.to_string());
                        self.follow = false;
                    }
                }
            }
        }
        if self.follow && !self.pending {
            if let Some(wait) = Duration::from_secs(1).checked_sub(self.last_read.elapsed()) {
                ctx.request_repaint_after(wait);
            } else {
                self.request(Action::Tail);
            }
        }
        if self.pending {
            self.pending = false;
            let (send, rx) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let stop = cancel.clone();
            let path = self.path.clone();
            let action = self.action.clone();
            let viewport = ctx.viewport_id();
            let context = ctx.clone();
            match std::thread::Builder::new()
                .name("sill-viewer".into())
                .spawn(move || {
                    if send.send(read_page(&path, &action, &stop)).is_ok() {
                        context.request_repaint_of(viewport);
                    }
                }) {
                Ok(_) => self.job = Some(Job { rx, cancel }),
                Err(error) => {
                    self.error = Some(error.to_string());
                    self.follow = false;
                }
            }
        }
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context) -> bool {
        self.poll(ctx);
        let mut close = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::W));
        let response = dialog::show(ctx, "large-file".into(), 1100., |ui| {
            close |= dialog::header(ui, "Large file · Read-only");
            ui.add(egui::Label::new(self.path.display().to_string()).truncate())
                .on_hover_text(self.path.display().to_string());
            ui.horizontal_wrapped(|ui| {
                let find = ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text("Find text")
                        .desired_width(200.)
                        .char_limit(MAX_QUERY),
                );
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                    find.request_focus();
                }
                if ui.button("Find next").clicked()
                    || (find.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    find.request_focus();
                    let start = self.page.as_ref().map_or(0, |p| {
                        if matches!(&self.action, Action::Find(query, _) if *query == self.query)
                            && self.error.is_none()
                        {
                            p.target + self.query.len() as u64
                        } else {
                            p.start
                        }
                    });
                    self.request(Action::Find(self.query.clone(), start));
                }
                let line = ui.add(
                    egui::TextEdit::singleline(&mut self.line)
                        .hint_text("Line")
                        .desired_width(72.)
                        .char_limit(20),
                );
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::G)) {
                    line.request_focus();
                }
                if ui.button("Go to line").clicked()
                    || (line.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    if let Ok(number @ 1..) = self.line.trim().parse::<u64>() {
                        self.request(Action::Line(number));
                    } else {
                        self.error = Some("Enter a line number starting at 1.".into());
                    }
                }
                if ui.checkbox(&mut self.follow, "Follow Tail").changed() && self.follow {
                    self.request(Action::Tail);
                }
                if self.job.is_some() {
                    ui.spinner();
                    if ui.button("Stop").clicked() {
                        self.follow = false;
                        self.pending = false;
                        if let Some(job) = &self.job {
                            job.cancel.store(true, Ordering::Relaxed);
                        }
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                let (start, end, size) = self
                    .page
                    .as_ref()
                    .map_or((0, 0, 0), |p| (p.start, p.end, p.size));
                if ui.button("Start").clicked() {
                    self.request(Action::Page(0));
                }
                if ui
                    .add_enabled(start > 0, egui::Button::new("Previous page"))
                    .clicked()
                {
                    self.request(Action::Page(start.saturating_sub(PAGE as u64)));
                }
                if ui
                    .add_enabled(end < size, egui::Button::new("Next page"))
                    .clicked()
                {
                    self.request(Action::Page(end));
                }
                if ui.button("End").clicked() {
                    self.request(Action::Page(size.saturating_sub(PAGE as u64)));
                }
                ui.weak(format!("Bytes {start}–{end} of {size}"));
                if let Some(page) = &self.page
                    && ui.button("Copy page").clicked()
                {
                    ctx.copy_text(page.text.clone());
                }
            });
            if let Some(error) = self.error.clone() {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                    if ui.button("Retry").clicked() {
                        self.request(self.action.clone());
                    }
                });
            }
            ui.separator();
            let height = dialog::remaining_height(ui, 12.).max(60.);
            let row = ui.text_style_height(&egui::TextStyle::Monospace);
            if let Some(page) = &self.page {
                let mut area = egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .max_height(height);
                if self.reset_scroll {
                    self.reset_scroll = false;
                    area = area.horizontal_scroll_offset(0.);
                    area = area.vertical_scroll_offset(if self.follow {
                        page.rows.len() as f32 * (row + ui.spacing().item_spacing.y)
                    } else {
                        page.highlight as f32 * (row + ui.spacing().item_spacing.y)
                    });
                }
                area.show_rows(ui, row, page.rows.len(), |ui, rows| {
                    for index in rows {
                        let text =
                            page.text[page.rows[index].clone()].trim_end_matches(['\r', '\n']);
                        let mut rich = egui::RichText::new(text).monospace();
                        if index == page.highlight
                            && matches!(self.action, Action::Find(..) | Action::Line(_))
                        {
                            rich = rich.background_color(ui.visuals().selection.bg_fill);
                        }
                        ui.add(egui::Label::new(rich).extend().selectable(true));
                    }
                });
            } else {
                ui.add_space(height);
            }
        });
        if self.pending {
            ctx.request_repaint();
        }
        close || response.should_close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    #[test]
    fn page_boundaries_find_and_tail_are_bounded() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().canonicalize()?.join("data.log");
        let text = format!(
            "{}💻needle\nsecond\n{}",
            "x".repeat(PAGE - 2),
            "y".repeat(3 * 1024 * 1024)
        );
        fs::write(&path, &text)?;
        let cancel = AtomicBool::new(false);
        let read = |action| read_page(&path, &action, &cancel);
        let page = read(Action::Page(0))?;
        assert_eq!(page.end, PAGE as u64 - 2);
        let next = read(Action::Page(page.end))?;
        assert!(next.text.starts_with("💻needle"));
        assert!(next.rows.iter().all(|row| row.len() <= 1024));
        for start in [0, PAGE as u64 + 40] {
            let found = read(Action::Find("💻needle".into(), start))?;
            assert_eq!(found.target, PAGE as u64 - 2);
        }
        assert!(read(Action::Line(2))?.text.starts_with("second"));
        assert!(read(Action::Line(4)).is_err());
        assert_eq!(read(Action::Tail)?.text.len(), PAGE);
        fs::OpenOptions::new()
            .append(true)
            .open(&path)?
            .write_all(b"end")?;
        assert!(read(Action::Tail)?.text.ends_with("end"));
        fs::write(&path, "rotated")?;
        assert_eq!(read(Action::Tail)?.text, "rotated");
        cancel.store(true, Ordering::Relaxed);
        assert!(read(Action::Find("absent".into(), 0)).is_err());
        fs::write(&path, b"binary\0data")?;
        assert!(read(Action::Page(0)).is_err());
        Ok(())
    }
}
