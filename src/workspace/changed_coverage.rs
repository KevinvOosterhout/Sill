use super::{
    Position, Span, Workspace,
    appearance_settings::{background, receive},
};
use crate::{editor::read_source_text, git, history::line_changes, testing::FileCoverage};
use eframe::egui;
use std::{
    collections::BTreeMap,
    io,
    path::PathBuf,
    sync::{Arc, mpsc::Receiver},
    time::SystemTime,
};

const LIMIT: usize = 100;
type Rows = BTreeMap<PathBuf, Row>;

enum Source {
    Cached(Row),
    Report(FileCoverage),
}

#[derive(Clone)]
enum Row {
    NoLines,
    Stale,
    Unknown,
    Counts {
        covered: usize,
        total: usize,
        first: usize,
    },
}

#[derive(Default)]
pub(super) struct Changed {
    pub(super) started: Option<SystemTime>,
    head: Option<String>,
    generation: Arc<()>,
    checked: Option<u64>,
    pending: Option<Receiver<io::Result<Rows>>>,
    rows: Rows,
    limited: bool,
    error: Option<String>,
}

impl Changed {
    #[cfg(test)]
    pub(super) fn settled(&self, revision: u64) -> bool {
        self.pending.is_none() && self.checked == Some(revision)
    }

    fn invalidate(&mut self) {
        self.generation = Arc::default();
        self.pending = None;
        self.checked = None;
    }

    pub(super) fn saved(&mut self, paths: &[PathBuf]) {
        if self.started.is_none() || paths.is_empty() {
            return;
        }
        self.invalidate();
        for path in paths {
            if let Some(row) = self.rows.get_mut(path) {
                *row = Row::Stale;
            }
        }
    }
}

fn count(file: &FileCoverage, before: &str, after: &str) -> Option<Row> {
    let changes = line_changes(before, after);
    let changed = |line: &&usize| {
        let n = line.saturating_sub(1);
        let index = changes.partition_point(|h| h.new.end <= n);
        changes.get(index).is_some_and(|h| h.new.contains(&n))
    };
    let mut hits = file.covered.iter().filter(changed).copied();
    let mut misses = file.missed.iter().filter(changed).copied();
    let hit = hits.next();
    let miss = misses.next();
    let first = miss.or(hit)?;
    let covered = hits.count() + usize::from(hit.is_some());
    let total = covered + misses.count() + usize::from(miss.is_some());
    Some(Row::Counts {
        covered,
        total,
        first,
    })
}

impl Workspace {
    fn check_changed_coverage(&mut self, ctx: &egui::Context) {
        let Some((_, report)) = &self.tests.report else {
            return;
        };
        let state = &mut self.tests.changed;
        let Some(started) = state.started else { return };
        let head = self.git.coverage_head();
        if head != state.head.as_deref() {
            state.head = head.map(str::to_owned);
            state.rows.clear();
            state.invalidate();
        }
        if let Some(result) = state.pending.as_ref().and_then(receive) {
            state.pending = None;
            match result {
                Ok(rows) => state.rows = rows,
                Err(error) => state.error = Some(error.to_string()),
            }
        }
        if state.pending.is_some()
            || state.checked == Some(self.git.status_revision)
            || head.is_none()
        {
            return;
        }
        state.checked = Some(self.git.status_revision);
        let mut files = report
            .coverage
            .iter()
            .filter(|file| self.git.changed(&file.path))
            .take(LIMIT + 1)
            .collect::<Vec<_>>();
        state.limited = files.len() > LIMIT;
        files.truncate(LIMIT);
        let files = files
            .into_iter()
            .map(|file| {
                let path = file.path.clone();
                let previous = state
                    .rows
                    .get(&path)
                    .filter(|r| !matches!(r, Row::Unknown))
                    .cloned();
                let source = previous.map_or_else(|| Source::Report(file.clone()), Source::Cached);
                (path, source)
            })
            .collect::<Vec<_>>();
        let root = self.project.root.clone();
        let generation = Arc::downgrade(&state.generation);
        state.error = None;
        match background(ctx, move || {
            let mut rows = Rows::new();
            for (file_path, source) in files {
                if generation.upgrade().is_none() {
                    break;
                }
                let path = &file_path;
                let fresh = || {
                    std::fs::symlink_metadata(path).is_ok_and(|m| {
                        m.is_file() && m.modified().is_ok_and(|time| time <= started)
                    })
                };
                let row = if !fresh() {
                    Row::Stale
                } else if let Source::Cached(previous) = source {
                    previous
                } else if let Source::Report(file) = source
                    && path.canonicalize().ok().as_ref() == Some(path)
                    && path.starts_with(&root)
                    && let (Some(before), Ok(after)) =
                        (git::head_text(&root, path), read_source_text(path))
                {
                    if fresh() {
                        count(&file, &before, &after).unwrap_or(Row::NoLines)
                    } else {
                        Row::Stale
                    }
                } else {
                    Row::Unknown
                };
                rows.insert(file_path, row);
            }
            Ok(rows)
        }) {
            Ok(worker) => state.pending = Some(worker),
            Err(error) => state.error = Some(error.to_string()),
        }
    }

    pub(super) fn changed_coverage_ui(&mut self, ui: &mut egui::Ui) {
        let Some((_, report)) = &self.tests.report else {
            ui.weak("Run tests with coverage or import LCOV first.");
            return;
        };
        if report.coverage.is_empty() {
            ui.weak("Run tests with coverage or import LCOV first.");
            return;
        }
        if self.git.coverage_head().is_none() {
            ui.weak("Open a repository with a commit to compare changes.");
            return;
        }
        self.check_changed_coverage(ui.ctx());
        let state = &self.tests.changed;
        if let Some(error) = &state.error {
            ui.label(error);
        }
        ui.weak("Working files vs HEAD · only lines in the coverage report");
        if state.limited {
            ui.weak("Showing the first 100 changed files with coverage.");
        }
        let mut target = None;
        let mut hits = 0;
        let mut total = 0;
        egui::ScrollArea::vertical()
            .id_salt("changed-lines")
            .max_height(145.)
            .show(ui, |ui| {
                for (file, row) in &state.rows {
                    let label = file
                        .strip_prefix(&self.project.root)
                        .unwrap_or(file)
                        .display();
                    if self.editor.resource_is_dirty(file) || matches!(row, Row::Stale) {
                        ui.label(format!("{label} · stale, rerun coverage"));
                    } else if let Row::Counts {
                        covered,
                        total: lines,
                        first,
                    } = row
                    {
                        hits += covered;
                        total += lines;
                        if ui
                            .link(format!(
                                "{label} · {covered}/{lines} ({:.0}%)",
                                100. * *covered as f64 / *lines as f64
                            ))
                            .on_hover_text(if covered == lines {
                                "Open first changed line"
                            } else {
                                "Open first missed line"
                            })
                            .clicked()
                        {
                            target = Some((file.clone(), *first));
                        }
                    } else if matches!(row, Row::Unknown) {
                        ui.label(format!("{label} · unavailable"));
                    }
                }
            });
        if total > 0 {
            ui.strong(format!("{hits}/{total} changed lines covered"));
        } else if state.pending.is_none() {
            ui.weak("No current coverage for changed executable lines.");
        }
        // Keep the existing links in place during a background Git refresh.
        if state.pending.is_some() {
            ui.spinner();
        }
        if let Some((path, line)) = target {
            let start = Position {
                line: line.saturating_sub(1) as u32,
                character: 0,
            };
            self.open_search_result(&path, Some(Span { start, end: start }));
            self.git.close_change_review();
        }
    }
}

#[test]
fn changed_coverage_ignores_context_and_deleted_lines() {
    let file = FileCoverage {
        path: "a".into(),
        covered: vec![1, 2],
        missed: vec![3, 4],
    };
    assert!(matches!(
        count(&file, "one\nold\nlast\n", "one\nnew\nmore\nlast\n"),
        Some(Row::Counts {
            covered: 1,
            total: 2,
            first: 3
        })
    ));
    assert!(count(&file, "one\ntwo\n", "two\n").is_none());
}
