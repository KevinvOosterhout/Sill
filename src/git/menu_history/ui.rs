use super::{
    Action, CommitPreview, Comparison, Detail, HISTORY_LIMIT, Job, REF_LIMIT, Record, Reference,
    Target, compare, file_history, file_patch, line_history, prepare_commit, references,
};
use crate::{
    git::{
        GitPanel,
        diff_view::Patch,
        repository::{ChangeKind, Mutation, Result},
        workflows::Cancellation,
    },
    icons::{self, Icon},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
};

pub(in crate::git) struct Dialog {
    action: Action,
    target: Target,
    view: View,
}

enum View {
    Commit {
        message: String,
        focus: bool,
        preview: Load<CommitPreview>,
    },
    Compare {
        input: String,
        focus: bool,
        refs: Option<Load<Vec<Reference>>>,
        comparison: Option<Load<Comparison>>,
    },
    History {
        lines: Option<(usize, usize)>,
        list: Load<Vec<Record>>,
        selected: Option<usize>,
        patch: Option<Load<Patch>>,
    },
}

struct Load<T> {
    pending: Option<Worker<T>>,
    result: Option<Result<T>>,
}

struct Worker<T> {
    cancel: Cancellation,
    receiver: Receiver<Result<T>>,
}

impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl<T: Send + 'static> Load<T> {
    fn start(
        ctx: &egui::Context,
        target: &Target,
        read: impl FnOnce(&Target, &Cancellation) -> Result<T> + Send + 'static,
    ) -> Self {
        let target = target.clone();
        let worker_ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name("sill-git-file".into())
            .spawn(move || {
                let _ = sender.send(read(&target, &worker_cancel));
                worker_ctx.request_repaint_of(viewport);
            });
        match spawn {
            Ok(_) => Self {
                pending: Some(Worker { cancel, receiver }),
                result: None,
            },
            Err(error) => {
                let error = error.to_string();
                crate::git::toast::report(ctx, error.clone());
                Self {
                    pending: None,
                    result: Some(Err(error)),
                }
            }
        }
    }

    fn result(&mut self, ctx: &egui::Context) -> Option<&Result<T>> {
        if let Some(worker) = &self.pending {
            let result = match worker.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err("The Git worker stopped.".into())),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                if let Err(error) = &result {
                    crate::git::toast::report(ctx, error.clone());
                }
                self.pending = None;
                self.result = Some(result);
            }
        }
        self.result.as_ref()
    }
}

impl GitPanel {
    pub(crate) fn history_enabled(
        &self,
        action: Action,
        dirty: bool,
        path: Option<&Path>,
        has_selection: bool,
    ) -> bool {
        let Some((repo, path)) = self
            .repository()
            .zip(path)
            .and_then(|(repo, path)| Target::relative(&repo.root, path).map(|path| (repo, path)))
        else {
            return false;
        };
        match action {
            Action::CommitFile | Action::Add => {
                let available = !dirty
                    && !self.mutating
                    && self.action.is_none()
                    && self.confirmation.is_none();
                available
                    && (action == Action::Add || repo.operation.is_none())
                    && repo.entries.iter().any(|entry| {
                        entry.path == path
                            && !entry.includes(ChangeKind::Conflict)
                            && (entry.includes(ChangeKind::Staged)
                                || entry.includes(ChangeKind::Working))
                    })
            }
            Action::SelectionHistory => !dirty && repo.head.is_some() && has_selection,
            Action::CompareHead => repo.head.is_some(),
            _ => true,
        }
    }

    pub(crate) fn open_history(
        &mut self,
        action: Action,
        path: Option<&Path>,
        lines: Option<(usize, usize)>,
        ctx: &egui::Context,
    ) {
        let Some(target) = self
            .repository()
            .zip(path)
            .and_then(|(repo, path)| Target::new(&repo.root, path))
        else {
            return;
        };
        if action == Action::Add {
            self.action = Some(Mutation::Stage(target.path));
            self.feedback = None;
            ctx.request_repaint();
            return;
        }
        let view = match action {
            Action::CommitFile => View::Commit {
                message: String::new(),
                focus: true,
                preview: Load::start(ctx, &target, prepare_commit),
            },
            Action::CompareHead | Action::CompareRevision | Action::CompareBranchOrTag => {
                let refs = (action == Action::CompareBranchOrTag)
                    .then(|| Load::start(ctx, &target, references));
                let comparison = (action == Action::CompareHead)
                    .then(|| start_compare(ctx, &target, "HEAD".into()));
                View::Compare {
                    input: String::new(),
                    focus: action != Action::CompareHead,
                    refs,
                    comparison,
                }
            }
            Action::FileHistory | Action::SelectionHistory => {
                let lines = if action == Action::SelectionHistory {
                    let Some(lines) = lines else {
                        return;
                    };
                    Some(lines)
                } else {
                    None
                };
                View::History {
                    lines,
                    list: start_history(ctx, &target, lines),
                    selected: None,
                    patch: None,
                }
            }
            Action::Add => unreachable!(),
        };
        self.history_menu = Some(Dialog {
            action,
            target,
            view,
        });
        ctx.request_repaint();
    }

    pub(crate) fn show_history_menu(&mut self, ctx: &egui::Context, dirty: bool) {
        let Some(mut menu) = self.history_menu.take() else {
            return;
        };
        let available =
            !dirty && !self.mutating && self.action.is_none() && self.confirmation.is_none();
        let mut close = false;
        let mut job = None;
        let response = dialog::show(ctx, egui::Id::new("git-current-file-menu"), 700.0, |ui| {
            close = dialog::header(ui, menu.action.title());
            let path = menu.target.path.display().to_string();
            ui.add(egui::Label::new(egui::RichText::new(&path).monospace()).truncate())
                .on_hover_text(path);
            match &mut menu.view {
                View::Commit {
                    message,
                    focus,
                    preview,
                } => {
                    job = commit_form(ui, &menu.target, message, focus, preview, available);
                }
                View::Compare {
                    input,
                    focus,
                    refs,
                    comparison,
                } => {
                    compare_form(
                        ui,
                        &menu.target,
                        menu.action,
                        input,
                        focus,
                        refs,
                        comparison,
                    );
                }
                View::History {
                    lines,
                    list,
                    selected,
                    patch,
                } => {
                    history_form(ui, &menu.target, *lines, list, selected, patch);
                }
            }
        });
        if let Some(job) = job {
            self.action = Some(Mutation::MenuHistory(job));
            self.feedback = None;
            ctx.request_repaint();
        } else if !close && !response.should_close() {
            self.history_menu = Some(menu);
        }
    }
}

fn commit_form(
    ui: &mut egui::Ui,
    target: &Target,
    message: &mut String,
    focus: &mut bool,
    preview: &mut Load<CommitPreview>,
    available: bool,
) -> Option<Job> {
    let input = ui.add(
        egui::TextEdit::multiline(message)
            .hint_text("Commit message")
            .char_limit(16_384)
            .desired_rows(2)
            .desired_width(f32::INFINITY),
    );
    if std::mem::take(focus) {
        input.request_focus();
    }
    ui.weak("Commit the saved contents of this file. This replaces any version staged for this file. Other files stay staged.",
    );
    let mut reload = false;
    let result = preview.result(ui.ctx());
    match result {
        Some(Ok(preview)) => {
            if preview.patch.is_empty() {
                ui.weak("The saved file matches the current commit.");
            } else {
                patch_preview(ui, "commit-file", &preview.patch, 62.0);
            }
        }
        Some(Err(_)) => {
            ui.weak("Commit preview unavailable.");
            reload = ui
                .add(icons::button(Icon::Refresh, "Retry Preview"))
                .clicked();
        }
        None => {
            loading(ui, "Preparing commit preview…");
        }
    }
    let approved = result
        .and_then(|result| result.as_ref().ok())
        .filter(|data| !data.patch.is_empty());
    let commit = dialog::footer(ui, |ui| {
        ui.add_enabled(
            available && approved.is_some() && !message.trim().is_empty(),
            icons::action_button(Icon::Commit, "Commit File"),
        )
        .on_disabled_hover_text(
            "Save pending edits, finish other Git tasks, and review the file and message.",
        )
        .clicked()
    });
    let job = approved.filter(|_| commit).map(|preview| Job {
        target: target.clone(),
        preview: preview.clone(),
        message: std::mem::take(message),
    });
    if reload {
        *preview = Load::start(ui.ctx(), target, prepare_commit);
    }
    job
}

fn start_compare(ctx: &egui::Context, target: &Target, reference: String) -> Load<Comparison> {
    Load::start(ctx, target, move |target, cancel| {
        compare(target, &reference, cancel)
    })
}

fn compare_form(
    ui: &mut egui::Ui,
    target: &Target,
    action: Action,
    input: &mut String,
    focus: &mut bool,
    refs: &mut Option<Load<Vec<Reference>>>,
    comparison: &mut Option<Load<Comparison>>,
) {
    ui.weak("Comparing with the saved working file.");
    let mut requested = None;
    match action {
        Action::CompareHead => {
            if ui
                .add(icons::button(Icon::Refresh, "Reload HEAD"))
                .clicked()
            {
                requested = Some("HEAD".to_owned());
            }
        }
        Action::CompareRevision => {
            ui.horizontal(|ui| {
                let text = ui.add(
                    theme::text_field(input)
                        .hint_text("Revision, commit, branch, or tag")
                        .char_limit(1024)
                        .desired_width((ui.available_width() - 112.0).max(100.0)),
                );
                if std::mem::take(focus) {
                    text.request_focus();
                }
                if text.changed() {
                    *comparison = None;
                }
                if ui
                    .add_enabled(
                        !input.trim().is_empty(),
                        icons::action_button(Icon::Diff, "Compare"),
                    )
                    .clicked()
                    || (text.lost_focus()
                        && ui.input(|events| events.key_pressed(egui::Key::Enter))
                        && !input.trim().is_empty())
                {
                    requested = Some(input.clone());
                }
            });
        }
        Action::CompareBranchOrTag => {
            if let Some(refs) = refs {
                requested = ref_picker(ui, target, input, focus, refs, comparison.is_some());
            }
        }
        _ => unreachable!(),
    }
    if let Some(reference) = requested {
        *comparison = Some(start_compare(ui.ctx(), target, reference));
    }
    if let Some(comparison) = comparison {
        match comparison.result(ui.ctx()) {
            Some(Ok(comparison)) => {
                ui.label(format!(
                    "{} ({})",
                    comparison.reference,
                    &comparison.commit[..12]
                ));
                patch_preview(ui, "compare-file", &comparison.patch, 12.0);
            }
            Some(Err(_)) => {
                ui.weak("Comparison unavailable.");
            }
            None => loading(ui, "Comparing file…"),
        }
    }
}

fn ref_picker(
    ui: &mut egui::Ui,
    target: &Target,
    filter: &mut String,
    focus: &mut bool,
    refs: &mut Load<Vec<Reference>>,
    comparing: bool,
) -> Option<String> {
    let mut selected = None;
    match refs.result(ui.ctx()) {
        Some(Ok(items)) => {
            let field = ui.add(
                theme::text_field(filter)
                    .hint_text("Filter branches and tags")
                    .char_limit(256),
            );
            if std::mem::take(focus) {
                field.request_focus();
            }
            if items.is_empty() {
                ui.weak("This repository has no branches or tags.");
            } else if items.len() == REF_LIMIT {
                ui.weak(format!("Showing up to {REF_LIMIT} references. Use Compare with Revision to open another ref."));
            }
            let filter = filter.to_lowercase();
            let matches: Vec<_> = items
                .iter()
                .filter(|reference| reference.full_name.to_lowercase().contains(&filter))
                .collect();
            let enter =
                field.lost_focus() && ui.input(|events| events.key_pressed(egui::Key::Enter));
            if enter && let [reference] = matches.as_slice() {
                selected = Some(reference.full_name.clone());
            }
            egui::ScrollArea::vertical()
                .id_salt("git-compare-refs")
                .max_height(if comparing { 105.0 } else { 205.0 })
                .show_rows(ui, 27.0, matches.len(), |ui, range| {
                    for reference in &matches[range] {
                        if ui
                            .add(egui::Button::selectable(false, &reference.name).truncate())
                            .on_hover_text(&reference.full_name)
                            .clicked()
                        {
                            selected = Some(reference.full_name.clone());
                        }
                    }
                });
        }
        Some(Err(_)) => {
            ui.weak("Branch and tag list unavailable.");
            if ui
                .add(icons::button(Icon::Refresh, "Retry Branches and Tags"))
                .clicked()
            {
                *refs = Load::start(ui.ctx(), target, references);
            }
        }
        None => loading(ui, "Loading branches and tags…"),
    }
    selected
}

fn start_history(
    ctx: &egui::Context,
    target: &Target,
    lines: Option<(usize, usize)>,
) -> Load<Vec<Record>> {
    Load::start(ctx, target, move |target, cancel| match lines {
        Some(lines) => line_history(target, lines, cancel),
        None => file_history(target, cancel),
    })
}

fn history_form(
    ui: &mut egui::Ui,
    target: &Target,
    lines: Option<(usize, usize)>,
    list: &mut Load<Vec<Record>>,
    selected: &mut Option<usize>,
    patch: &mut Option<Load<Patch>>,
) {
    let reload = ui
        .horizontal(|ui| {
            let reload = ui
                .add(icons::button(Icon::Refresh, "Reload History"))
                .clicked();
            if let Some((start, end)) = lines {
                ui.weak(format!("Saved file, lines {start}–{end}"));
            }
            reload
        })
        .inner;
    if reload {
        *list = start_history(ui.ctx(), target, lines);
        *selected = None;
        *patch = None;
    }
    let Some(history) = list.result(ui.ctx()) else {
        loading(ui, "Loading history…");
        return;
    };
    let rows = match history {
        Ok(rows) if rows.is_empty() => {
            ui.weak("No commits for this file on the current branch.");
            return;
        }
        Ok(rows) => rows,
        Err(_) => {
            ui.weak("File history unavailable.");
            return;
        }
    };
    if rows.len() == HISTORY_LIMIT {
        ui.weak(format!("Showing the latest {HISTORY_LIMIT} revisions."));
    }
    let mut row_selected = None;
    egui::ScrollArea::vertical()
        .id_salt("git-file-revisions")
        .max_height(122.0)
        .show_rows(ui, 28.0, rows.len(), |ui, range| {
            for index in range {
                let record = &rows[index];
                let label = format!(
                    "{}  {}  {}  {}",
                    record.short, record.date, record.subject, record.author
                );
                if ui
                    .add(egui::Button::selectable(*selected == Some(index), &label).truncate())
                    .on_hover_text(&label)
                    .clicked()
                {
                    row_selected = Some(index);
                }
            }
        });
    if let Some(index) = row_selected.or(selected.is_none().then_some(0)) {
        *selected = Some(index);
        *patch = match &rows[index].detail {
            Detail::Paths(paths) => {
                let paths = paths.clone();
                let oid = rows[index].oid.clone();
                Some(Load::start(ui.ctx(), target, move |target, cancel| {
                    file_patch(target, &oid, &paths, cancel)
                }))
            }
            Detail::Lines(_) => None,
        };
    }
    if let Some(index) = *selected
        && let Some(record) = rows.get(index)
    {
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&record.short).monospace());
            if ui
                .add(icons::button(Icon::Copy, "Copy Commit ID"))
                .clicked()
            {
                ui.ctx().copy_text(record.oid.clone());
            }
        });
        match &record.detail {
            Detail::Lines(text) => patch_preview(ui, record.oid.as_str(), text, 12.0),
            Detail::Paths(_) => match patch.as_mut().and_then(|load| load.result(ui.ctx())) {
                Some(Ok(text)) => patch_preview(ui, record.oid.as_str(), text, 12.0),
                Some(Err(_)) => {
                    ui.weak("Revision diff unavailable.");
                }
                None => loading(ui, "Loading revision…"),
            },
        }
    }
}

fn patch_preview(ui: &mut egui::Ui, id: &str, patch: &Patch, footer: f32) {
    let height = dialog::remaining_height(ui, footer).clamp(54.0, 430.0);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| patch.ui(ui, id),
    );
}

fn loading(ui: &mut egui::Ui, label: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(label);
    });
}
