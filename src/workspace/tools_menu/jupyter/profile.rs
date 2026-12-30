use super::{JupyterJob, run_filter, start_job};
use crate::{
    lsp::{Position, Span},
    theme::{self, dialog},
};
use eframe::egui;
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};

const INPUT_LIMIT: u64 = 4 * 1024 * 1024;
const OUTPUT_LIMIT: u64 = 12 * 1024 * 1024;
const SCRIPT: &str = include_str!("profile.py");

#[derive(Deserialize)]
struct Report {
    calls: u64,
    primitive: u64,
    total: f64,
    rows: Vec<ProfileRow>,
    truncated: bool,
}

#[derive(Deserialize)]
struct ProfileRow {
    file: String,
    function: String,
    line: u32,
    primitive: u64,
    calls: u64,
    own: f64,
    cumulative: f64,
    #[serde(skip)]
    searchable: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Sort {
    #[default]
    Cumulative,
    Own,
    Calls,
    Name,
}

impl Sort {
    fn label(self) -> &'static str {
        match self {
            Self::Cumulative => "Cumulative Time",
            Self::Own => "Own Time",
            Self::Calls => "Call Count",
            Self::Name => "Function",
        }
    }
}

pub(super) struct Profile {
    file: String,
    filter: String,
    sort: Sort,
    ordered: Vec<usize>,
    shown: Vec<usize>,
    report: Option<Report>,
    selected: Option<usize>,
    runner: Option<JupyterJob<Outcome>>,
    error: Option<String>,
}

enum Outcome {
    Loaded(Report),
    Source(PathBuf, Span),
}

pub(super) enum Response {
    Keep,
    Close,
    Source(PathBuf, Span),
}

impl Profile {
    pub(super) fn new(file: String) -> Self {
        Self {
            file,
            filter: String::new(),
            sort: Sort::default(),
            ordered: Vec::new(),
            shown: Vec::new(),
            report: None,
            selected: None,
            runner: None,
            error: None,
        }
    }

    pub(super) fn ui(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        python: Option<&Path>,
    ) -> Response {
        if let Some(result) = self.runner.as_ref().and_then(JupyterJob::poll) {
            self.runner = None;
            match result {
                Ok(Outcome::Loaded(report)) => {
                    self.report = Some(report);
                    self.selected = None;
                    self.sort_rows();
                    self.update_rows();
                }
                Ok(Outcome::Source(path, span)) => return Response::Source(path, span),
                Err(error) => self.error = Some(error),
            }
        }
        let mut load = false;
        let mut open_source = false;
        let response = dialog::show(ctx, egui::Id::new("jupyter-tools-cprofile"), 700.0, |ui| {
            let close = dialog::header(ui, "Open CProfile Snapshot");
            ui.horizontal(|ui| {
                let available = (ui.available_width() - 115.0).max(0.0);
                if ui
                    .add(
                        theme::text_field(&mut self.file)
                            .hint_text("Profile file (.prof or .pstats)")
                            .desired_width(available)
                            .char_limit(4096),
                    )
                    .changed()
                {
                    self.runner = None;
                    self.report = None;
                    self.selected = None;
                    self.error = None;
                }
                load |= theme::primary_action(
                    ui,
                    !self.file.trim().is_empty() && self.runner.is_none(),
                    "Open Snapshot",
                )
                .clicked();
            });
            if let Some(report) = &self.report {
                ui.label(format!(
                    "{} calls ({} primitive) · {:.4} seconds",
                    report.calls, report.primitive, report.total
                ));
                if report.truncated {
                    ui.label("Showing up to 10,000 functions by cumulative time.");
                }
                let mut refresh = false;
                ui.horizontal(|ui| {
                    refresh |= ui
                        .add(
                            theme::text_field(&mut self.filter)
                                .hint_text("Filter functions or files")
                                .desired_width(235.0),
                        )
                        .changed();
                    let before = self.sort;
                    egui::ComboBox::from_id_salt("cprofile-sorting")
                        .selected_text(self.sort.label())
                        .show_ui(ui, |ui| {
                            for sort in [Sort::Cumulative, Sort::Own, Sort::Calls, Sort::Name] {
                                ui.selectable_value(&mut self.sort, sort, sort.label());
                            }
                        });
                    refresh |= self.sort != before;
                });
                if refresh {
                    self.update_rows();
                }
                if let Some(report) = &self.report {
                    let height = dialog::remaining_height(ui, 95.0).clamp(72.0, 360.0);
                    ui.horizontal(|ui| {
                        ui.strong("Function");
                        ui.weak("· Calls (primitive) · Own time · Cumulative time");
                    });
                    egui::ScrollArea::vertical()
                        .id_salt("cprofile-functions")
                        .max_height(height)
                        .show_rows(ui, theme::CONTROL_HEIGHT, self.shown.len(), |ui, range| {
                            for &index in &self.shown[range] {
                                let row = &report.rows[index];
                                let text = format!(
                                    "{} · {} ({}) · {:.5}s · {:.5}s",
                                    row.function, row.calls, row.primitive, row.own, row.cumulative
                                );
                                if ui
                                    .selectable_label(self.selected == Some(index), text)
                                    .on_hover_text(format!("{}:{}", row.file, row.line))
                                    .clicked()
                                {
                                    self.selected = Some(index);
                                }
                            }
                        });
                }
                open_source |= ui
                    .add_enabled(
                        self.runner.is_none() && self.selected.is_some(),
                        theme::quiet_button("Open Source"),
                    )
                    .clicked();
            }
            if self.runner.is_some() {
                ui.spinner();
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            close
        });
        if response.inner || response.should_close() {
            return Response::Close;
        }
        if load {
            self.report = None;
            self.selected = None;
            let file = super::super::user_path(root, &self.file);
            let root = root.to_owned();
            let python = python.map(Path::to_owned);
            self.launch(ctx, move |cancelled| {
                let program = python
                    .or_else(|| crate::python::local_interpreter(&root))
                    .map_or_else(
                        || crate::python::automatic_program(&root),
                        |path| path.to_string_lossy().into_owned(),
                    );
                load_profile(&root, &file, &program, cancelled).map(Outcome::Loaded)
            });
        }
        if open_source
            && let Some(row) = self
                .report
                .as_ref()
                .and_then(|report| self.selected.and_then(|selected| report.rows.get(selected)))
        {
            let path = root.join(&row.file);
            let line = row.line;
            let root = root.to_owned();
            self.launch(ctx, move |_| {
                let path = path
                    .canonicalize()
                    .map_err(|error| format!("Couldn’t locate this source file. {error}"))?;
                if !path.starts_with(&root) || !path.is_file() || line == 0 {
                    return Err("The profiled function has no source file in this project.".into());
                }
                let position = Position {
                    line: line - 1,
                    character: 0,
                };
                Ok(Outcome::Source(
                    path,
                    Span {
                        start: position,
                        end: position,
                    },
                ))
            });
        }
        Response::Keep
    }

    fn launch(
        &mut self,
        ctx: &egui::Context,
        action: impl FnOnce(&AtomicBool) -> Result<Outcome, String> + Send + 'static,
    ) {
        self.error = None;
        match start_job(ctx, action) {
            Ok(job) => self.runner = Some(job),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn sort_rows(&mut self) {
        self.ordered.clear();
        let Some(report) = &self.report else {
            return;
        };
        self.ordered.extend(0..report.rows.len());
        self.ordered.sort_by(|&a, &b| {
            let a = &report.rows[a];
            let b = &report.rows[b];
            match self.sort {
                Sort::Cumulative => b.cumulative.total_cmp(&a.cumulative),
                Sort::Own => b.own.total_cmp(&a.own),
                Sort::Calls => b.calls.cmp(&a.calls),
                Sort::Name => a.function.cmp(&b.function),
            }
            .then_with(|| a.file.cmp(&b.file))
            .then_with(|| a.line.cmp(&b.line))
        });
    }

    fn update_rows(&mut self) {
        self.shown.clear();
        let Some(report) = &self.report else {
            return;
        };
        let query = self.filter.trim().to_lowercase();
        self.shown.extend(
            self.ordered.iter().copied().filter(|&index| {
                query.is_empty() || report.rows[index].searchable.contains(&query)
            }),
        );
        if self
            .selected
            .is_some_and(|index| !self.shown.contains(&index))
        {
            self.selected = None;
        }
    }
}

fn load_profile(
    root: &Path,
    path: &Path,
    python: &str,
    cancelled: &AtomicBool,
) -> Result<Report, String> {
    let path = path
        .canonicalize()
        .map_err(|error| format!("Couldn’t find the profile file. {error}"))?;
    let metadata = path
        .metadata()
        .map_err(|error| format!("Couldn’t read the profile file. {error}"))?;
    if !metadata.is_file() || metadata.len() > INPUT_LIMIT {
        return Err("Choose a regular cProfile file up to 4 MiB.".into());
    }
    let mut snapshot = Vec::new();
    File::open(path)
        .and_then(|file| file.take(INPUT_LIMIT + 1).read_to_end(&mut snapshot))
        .map_err(|error| format!("Couldn’t read the profile file. {error}"))?;
    if snapshot.len() as u64 > INPUT_LIMIT {
        return Err("Choose a cProfile file up to 4 MiB.".into());
    }
    let result = run_filter(
        root,
        python,
        &["-I", "-S", "-c", SCRIPT],
        &snapshot,
        OUTPUT_LIMIT,
        Duration::from_secs(8),
        cancelled,
    )
    .map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            "Select a Python interpreter before loading a cProfile snapshot.".into()
        } else {
            format!("Couldn’t read the cProfile snapshot. {error}")
        }
    })?;
    let mut report: Report = serde_json::from_slice(&result).map_err(|_| {
        "Use a cProfile snapshot from a compatible version of the project’s Python interpreter."
            .to_owned()
    })?;
    for row in &mut report.rows {
        row.searchable = format!("{}\n{}", row.function, row.file).to_lowercase();
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{process::Command, sync::atomic::AtomicBool};

    #[test]
    #[ignore = "requires the project’s Python interpreter"]
    fn reads_real_profile_snapshots_and_filters_functions() {
        let local = tempfile::tempdir().unwrap();
        let snapshot = local.path().join("test.prof");
        let python = crate::python::automatic_program(local.path());
        let run = Command::new(&python)
            .args([
                "-I",
                "-c",
                "import cProfile,sys; p=cProfile.Profile(); p.runcall(sum, range(20)); p.dump_stats(sys.argv[1])",
            ])
            .arg(&snapshot)
            .output()
            .expect("project Python");
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let report =
            load_profile(local.path(), &snapshot, &python, &AtomicBool::new(false)).unwrap();
        assert!(report.calls > 0);
        let mut profile = Profile::new(String::new());
        profile.report = Some(report);
        profile.filter = "builtins.sum".into();
        profile.sort_rows();
        profile.update_rows();
        assert_eq!(profile.shown.len(), 1);
    }
}
