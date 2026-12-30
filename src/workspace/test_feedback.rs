use super::*;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};

#[derive(Default)]
pub(super) struct Feedback {
    pub history: VecDeque<Summary>,
    pub unstable: Vec<String>,
    pub statuses: BTreeMap<PathBuf, BTreeMap<usize, TestStatus>>,
    pub saved_since_start: std::collections::BTreeSet<PathBuf>,
    pub enabled: bool,
    pub target: Option<(RunConfig, Vec<TestSelector>)>,
    pub pending: Option<Instant>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Summary {
    name: String,
    count: usize,
    failed: usize,
    coverage: Option<f64>,
    elapsed: f64,
    changed: usize,
    slower: usize,
    #[serde(default)]
    slow_tests: Vec<String>,
    #[serde(default)]
    pub unstable: Vec<String>,
    samples: BTreeMap<u64, (bool, f64)>,
}

impl Feedback {
    pub fn record(&mut self, base: &RunConfig, report: &TestReport) {
        let previous = self.history.iter().find(|run| run.name == base.name);
        let covered: usize = report.coverage.iter().map(|file| file.covered.len()).sum();
        let total = covered
            + report
                .coverage
                .iter()
                .map(|file| file.missed.len())
                .sum::<usize>();
        let mut summary = Summary {
            name: base.name.chars().take(128).collect(),
            count: report.cases.len(),
            failed: 0,
            coverage: (total > 0).then(|| 100. * covered as f64 / total as f64),
            elapsed: 0.,
            changed: 0,
            slower: 0,
            slow_tests: vec![],
            unstable: vec![],
            samples: BTreeMap::new(),
        };
        self.unstable.clear();
        self.statuses.clear();
        for case in &report.cases {
            if let Some(location) = &case.source
                && !self.saved_since_start.contains(&location.path)
            {
                let value = self
                    .statuses
                    .entry(location.path.clone())
                    .or_default()
                    .entry(location.line)
                    .or_insert(case.status);
                if case.status == TestStatus::Failed || *value == TestStatus::Skipped {
                    *value = case.status
                }
            }
            if case.status == TestStatus::Skipped {
                continue;
            }
            let failed = case.status == TestStatus::Failed;
            summary.failed += usize::from(failed);
            let duration = case.duration.unwrap_or_default();
            summary.elapsed += duration;
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            (&case.suite, &case.id).hash(&mut hash);
            let id = hash.finish();
            if let Some(&(was_failed, seconds)) = previous.and_then(|run| run.samples.get(&id)) {
                summary.changed += usize::from(was_failed != failed);
                if seconds > 0. && duration > seconds * 1.5 && duration - seconds > 0.1 {
                    summary.slower += 1;
                    if summary.slow_tests.len() < 12 {
                        summary.slow_tests.push(format!(
                            "{} · {seconds:.2}s → {duration:.2}s",
                            case.id.chars().take(100).collect::<String>()
                        ));
                    }
                }
            }
            if summary.samples.len() < 200 {
                // Ignore skips and other configurations. Two reversals warrant review.
                let mut outcomes = self
                    .history
                    .iter()
                    .filter(|r| r.name == summary.name)
                    .filter_map(|r| r.samples.get(&id).map(|s| s.0));
                if outcomes.next() == Some(!failed) && outcomes.next() == Some(failed) {
                    self.unstable.push(case.id.chars().take(128).collect());
                }
                summary.samples.insert(id, (failed, duration));
            }
        }
        self.unstable.truncate(24);
        summary.unstable = self.unstable.clone();
        self.history.push_front(summary);
        self.history.truncate(20);
    }

    pub fn schedule(&mut self, paths: &[PathBuf], root: &Path) {
        for path in paths {
            self.statuses.remove(path);
            if self.target.is_some() {
                self.saved_since_start.insert(path.clone());
            }
        }
        if self.enabled
            && let Some((base, _)) = &self.target
            && paths.iter().any(|path| {
                path.starts_with(root.join(&base.cwd))
                    && matches!(
                        path.extension().and_then(|ext| ext.to_str()),
                        Some(
                            "rs" | "toml"
                                | "py"
                                | "pyi"
                                | "ts"
                                | "tsx"
                                | "js"
                                | "jsx"
                                | "vue"
                                | "mjs"
                                | "cjs"
                                | "json"
                        )
                    )
            })
        {
            self.pending = Some(Instant::now() + Duration::from_millis(650));
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, available: bool) -> bool {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            if let Some((base, selectors)) = &self.target {
                let hint = format!(
                    "{} · {} selectors · watches source files under the task directory",
                    base.name,
                    selectors.len()
                );
                if ui
                    .checkbox(&mut self.enabled, "Rerun on save")
                    .on_hover_text(hint)
                    .changed()
                {
                    self.pending = None;
                }
                if self.pending.is_some() {
                    ui.weak("Waiting for saved files and idle test runner…");
                }
            }
            changed = ui
                .add_enabled(available, egui::Button::new("Run changed tests"))
                .on_hover_text(
                    "Rerun selectable cases from this report whose test files have Git changes.",
                )
                .clicked();
            crate::theme::menu_button(ui, "Test history", |ui| self.history_ui(ui));
        });
        changed
    }

    fn history_ui(&self, ui: &mut egui::Ui) {
        if self.history.is_empty() {
            ui.weak("Run a supported test configuration to collect results.");
            return;
        }
        ui.weak("Newest first · changes compare up to 200 cases with the preceding run of this configuration.");
        if !self.unstable.is_empty() {
            ui.collapsing(format!("Possibly flaky · {}",self.unstable.len()),|ui|{
                ui.weak("Outcome switched twice in the last three recorded results. Check for code or environment changes.");
                egui::ScrollArea::vertical().max_height(150.).show(ui,|ui|{
                    for name in &self.unstable { ui.label(name); }
                });
            });
        }
        let longest = self
            .history
            .iter()
            .map(|run| run.elapsed)
            .fold(0.001, f64::max);
        for (i, run) in self.history.iter().enumerate() {
            let mut label = format!(
                "{} · {} tests · {} failed · {:.2}s",
                run.name, run.count, run.failed, run.elapsed
            );
            if let Some(percent) = run.coverage {
                label.push_str(&format!(" · {percent:.1}% covered"));
                if let Some(old) = self
                    .history
                    .iter()
                    .skip(i + 1)
                    .filter(|old| old.name == run.name)
                    .find_map(|old| old.coverage)
                {
                    label.push_str(&format!(" ({:+.1} pp)", percent - old));
                }
            }
            if run.changed > 0 {
                label.push_str(&format!(" · {} changed outcome", run.changed));
            }
            if run.slower > 0 {
                label.push_str(&format!(" · {} slower", run.slower));
            }
            if !run.slow_tests.is_empty() {
                ui.push_id(i, |ui| {
                    ui.collapsing(format!("{} · slower tests", run.name), |ui| {
                        for test in &run.slow_tests {
                            ui.label(test);
                        }
                    });
                });
            }
            ui.horizontal(|ui| {
                let color = if run.failed > 0 {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().selection.stroke.color
                };
                ui.add(
                    egui::ProgressBar::new((run.elapsed / longest) as f32)
                        .desired_width(70.)
                        .desired_height(6.)
                        .fill(color),
                )
                .on_hover_text("Sum of reported test durations, relative to the longest run shown");
                ui.label(label);
            });
        }
    }
}

impl Workspace {
    pub(super) fn run_changed_tests(&mut self) {
        let Some((base, report)) = &self.tests.report else {
            return;
        };
        let selectors: Vec<_> = report
            .cases
            .iter()
            .filter(|case| {
                case.source
                    .as_ref()
                    .is_some_and(|source| self.git.changed(&source.path))
            })
            .filter_map(|case| case.selector.clone())
            .collect();
        if selectors.is_empty() {
            self.error = Some("No selectable tests in Git-changed files in this report. Run the full suite to refresh the list.".into());
            return;
        }
        self.start_test(base.clone(), TestMode::Run, &selectors);
    }

    pub(super) fn poll_auto_tests(&mut self, ctx: &egui::Context) {
        let Some(deadline) = self.feedback.pending else {
            return;
        };
        if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
            ctx.request_repaint_after(wait);
            return;
        }
        if self.editor.has_dirty()
            || self.editor.autosaving()
            || self.formatting_before_upload()
            || self.output_running(RunKind::Test)
            || self.tests.pending_report.is_some()
            || !self.workspace_actions_available()
            || self.project_operation_pending()
        {
            return;
        }
        self.feedback.pending = None;
        if self.feedback.enabled
            && let Some((base, selectors)) = self.feedback.target.clone()
        {
            if !self.project.configs.contains(&base)
                || self.project.workflows.contains_key(&base.name)
                || self.project.config_error.is_some()
            {
                self.feedback.enabled = false;
                self.error = Some(
                    "The test configuration changed. Run it again to enable automatic reruns."
                        .into(),
                );
                return;
            }
            let previous = (self.dock, self.output_kind, self.last_tool);
            if !self.start_test(base, TestMode::Run, &selectors) {
                self.feedback.enabled = false;
            }
            (self.dock, self.output_kind, self.last_tool) = previous;
        }
    }
}

#[test]
fn feedback_tracks_regressions_and_scopes_reruns_to_the_test_directory() {
    let base: RunConfig = serde_json::from_value(serde_json::json!({
        "name":"unit","kind": "test", "program":"pytest", "cwd":"backend"
    }))
    .unwrap();
    let mut feedback = Feedback::default();
    let root = Path::new("workspace");
    let path = root.join("backend/test_orders.py");
    let case = testing::TestCase {
        suite: None,
        id: "test_orders".into(),
        selector: None,
        status: TestStatus::Passed,
        duration: Some(0.2),
        source: Some(testing::TestLocation {
            path: path.clone(),
            line: 12,
        }),
        failure: None,
        detail: String::new(),
    };
    let mut report = TestReport {
        cases: vec![case],
        ..Default::default()
    };
    feedback.record(&base, &report);
    report.cases[0].duration = Some(0.7);
    report.cases[0].status = TestStatus::Failed;
    feedback.record(&base, &report);
    assert_eq!(feedback.history[0].changed, 1);
    assert_eq!(feedback.history[0].slower, 1);
    assert_eq!(feedback.statuses[&path][&12], TestStatus::Failed);
    feedback.target = Some((base.clone(), vec![]));
    feedback.enabled = true;
    feedback.schedule(
        &[
            root.join("frontend/index.js"),
            root.join("backend/notes.txt"),
        ],
        root,
    );
    assert!(feedback.pending.is_none());
    feedback.schedule(std::slice::from_ref(&path), root);
    assert!(feedback.pending.is_some());
    feedback.record(&base, &report);
    assert!(!feedback.statuses.contains_key(&path));
    report.cases[0].status = TestStatus::Passed;
    feedback.record(&base, &report);
    assert!(feedback.unstable.is_empty());
    report.cases[0].status = TestStatus::Failed;
    feedback.record(&base, &report);
    assert_eq!(feedback.unstable, ["test_orders"]);
    for _ in 0..24 {
        feedback.record(&base, &report);
    }
    let encoded = serde_json::to_string(&feedback.history).unwrap();
    let saved: VecDeque<Summary> = serde_json::from_str(&encoded).unwrap();
    assert_eq!(saved.len(), 20);
    assert_eq!(saved[0].samples.len(), 1);
}
