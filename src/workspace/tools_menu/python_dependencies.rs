use super::Workspace;
use crate::{
    editor::{Editor, MAX_FILE_BYTES},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

mod manifest;

use manifest::{Report, Source};

const TITLE: &str = "Check Python Dependencies";

#[derive(Default)]
pub(super) struct Dialog {
    report: Option<Report>,
    job: Option<Job>,
    error: Option<String>,
    focus_check: bool,
}

struct Job {
    result: Receiver<Result<Report, String>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Workspace {
    pub(super) fn open_python_dependencies(&mut self) {
        self.tools_menu
            .python_dependencies
            .get_or_insert_with(|| Dialog {
                focus_check: true,
                ..Dialog::default()
            });
    }

    pub(super) fn python_dependencies_ui(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.tools_menu.python_dependencies.take() else {
            return;
        };
        form.poll(&self.editor);
        let response = form.show(ctx);
        match response.inner {
            Action::Close => {
                self.editor.focus();
                return;
            }
            Action::Stop => {
                form.job = None;
                form.error = Some("Dependency check stopped. Check PyPI to retry.".into());
            }
            Action::Check => {
                form.report = None;
                form.error = self
                    .start_dependency_check(ctx)
                    .map(|job| form.job = Some(job))
                    .err()
                    .map(|error| error.to_string());
            }
            Action::Apply => {
                if let Some(report) = &form.report {
                    match self.apply_dependency_updates(report) {
                        Ok(()) => return,
                        Err(error) => form.error = Some(error.to_string()),
                    }
                }
            }
            Action::None if response.should_close() => {
                self.editor.focus();
                return;
            }
            Action::None => (),
        }
        self.tools_menu.python_dependencies = Some(form);
    }

    fn start_dependency_check(&self, ctx: &egui::Context) -> io::Result<Job> {
        let root = &self.project.root;
        let folder = self
            .editor
            .active_path()
            .and_then(Path::parent)
            .filter(|folder| folder.starts_with(root))
            .unwrap_or(root);
        let mut sources = Vec::new();
        for folder in folder
            .ancestors()
            .take_while(|folder| folder.starts_with(root))
        {
            let path = folder.join("pyproject.toml");
            let buffer = self
                .editor
                .documents()
                .iter()
                .find(|doc| doc.path == path)
                .map(|doc| {
                    if doc.text.len() > MAX_FILE_BYTES {
                        return Err(io::Error::other(
                            "The manifest exceeds the editor’s 2 MiB limit.",
                        ));
                    }
                    Ok(doc.text.clone())
                })
                .transpose()?;
            sources.push(Source { path, buffer });
        }

        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let (sender, result) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        std::thread::Builder::new()
            .name("sill-python-dependencies".into())
            .spawn(move || {
                let _ = sender.send(manifest::check(sources, &flag));
                ctx.request_repaint_of(viewport);
            })?;
        Ok(Job { result, cancelled })
    }

    fn apply_dependency_updates(&mut self, report: &Report) -> io::Result<()> {
        if report.path.canonicalize()? != report.path {
            return Err(io::Error::other(
                "The manifest moved. Check dependencies again.",
            ));
        }
        self.editor.open_now(&report.path)?;
        let document = self.editor.active_document().expect("opened manifest");
        if document.text != report.text {
            return Err(io::Error::other(
                "The manifest changed. Check dependencies again.",
            ));
        }
        self.editor
            .stage_formatted_text(&report.path, document.revision, report.updated_text())?;
        self.editor.focus();
        Ok(())
    }
}

enum Action {
    None,
    Close,
    Check,
    Stop,
    Apply,
}

impl Dialog {
    fn poll(&mut self, editor: &Editor) {
        let Some(job) = &self.job else { return };
        let report = match job.result.try_recv() {
            Ok(report) => report,
            Err(TryRecvError::Disconnected) => {
                Err("The dependency check stopped unexpectedly.".to_owned())
            }
            Err(TryRecvError::Empty) => return,
        };
        self.job = None;
        match report {
            Ok(report)
                if editor
                    .documents()
                    .iter()
                    .any(|doc| doc.path == report.path && doc.text != report.text) =>
            {
                self.error = Some("The manifest changed. Check dependencies again.".into());
            }
            Ok(report) => self.report = Some(report),
            Err(error) => self.error = Some(error),
        }
    }

    fn show(&mut self, ctx: &egui::Context) -> egui::ModalResponse<Action> {
        dialog::show(ctx, egui::Id::new("python-dependencies"), 660.0, |ui| {
            let close = dialog::header(ui, TITLE);
            let mut action = Action::None;
            ui.label("Check the dependencies in the nearest pyproject.toml. Package names are sent to public PyPI.");
            ui.horizontal(|ui| {
                if self.job.is_some() {
                    ui.spinner();
                    ui.label("Checking PyPI…");
                    if ui.add(theme::quiet_button("Stop")).clicked() {
                        action = Action::Stop;
                    }
                } else {
                    let check = ui.add(theme::quiet_button("Check PyPI"));
                    if std::mem::take(&mut self.focus_check) {
                        check.request_focus();
                    }
                    if check.clicked() {
                        action = Action::Check;
                    }
                }
            });
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if let Some(report) = &mut self.report
                && Self::show_report(ui, report)
            {
                action = Action::Apply;
            }
            if close { Action::Close } else { action }
        })
    }

    fn show_report(ui: &mut egui::Ui, report: &mut Report) -> bool {
        ui.separator();
        ui.label(report.path.display().to_string());
        if report.legacy_poetry {
            ui.weak("Legacy Poetry dependency tables require manual review.");
        }
        if report.rows.is_empty() {
            ui.weak("No dependency declarations found in the supported sections.");
            return false;
        }
        let max_height = dialog::remaining_height(ui, 95.0).clamp(72.0, 360.0);
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .show(ui, |ui| {
                for row in &mut report.rows {
                    ui.label(egui::RichText::new(&row.requirement).monospace().strong());
                    ui.label(format!("{} · {}", row.group, row.status));
                    if let Some(detail) = &row.detail {
                        ui.weak(detail);
                    }
                    if let Some(update) = &mut row.update {
                        ui.checkbox(&mut update.selected, &update.requirement);
                    }
                    ui.separator();
                }
            });
        let selected = report
            .rows
            .iter()
            .filter(|row| row.update.as_ref().is_some_and(|update| update.selected))
            .count();
        if report.rows.iter().all(|row| row.update.is_none()) {
            return false;
        }
        ui.weak(
            "Apply edits in the editor, then save the manifest and sync with your package manager.",
        );
        dialog::footer(ui, |ui| {
            ui.add_enabled(
                selected > 0,
                theme::quiet_button(&format!("Apply Selected ({selected})")),
            )
            .clicked()
        })
    }
}
