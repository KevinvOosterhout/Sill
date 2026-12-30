use crate::{
    testing::{FileCoverage, TestCase, TestLocation, TestReport, TestSelector, TestStatus},
    tool_window::{ROW_HEIGHT, RowDetail, RowMarker, labeled_row, preview_frame, split},
};
use eframe::egui::{self, Color32, RichText};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum TestPane {
    Results,
    #[default]
    Output,
    Coverage,
}

pub enum TestViewAction {
    Jump { path: PathBuf, line: usize },
    RerunFailed,
    DebugFailed,
    RerunTest(TestSelector),
}

#[derive(Default)]
pub struct TestResultsView {
    pane: TestPane,
    failures_only: bool,
    selected: Option<usize>,
    groups: Vec<TestGroup>,
    rows: Vec<TestTreeRow>,
}

struct TestGroup {
    name: String,
    cases: Vec<usize>,
    collapsed: bool,
}

#[derive(Clone, Copy)]
enum TestTreeRow {
    Suite(usize),
    Case(usize),
}

impl TestResultsView {
    pub fn show_results(&mut self) {
        self.pane = TestPane::Results;
    }

    pub fn show_coverage(&mut self) {
        self.pane = TestPane::Coverage;
    }

    pub fn pane(&self) -> TestPane {
        self.pane
    }

    pub fn tabs(
        &mut self,
        ui: &mut egui::Ui,
        supported: bool,
        coverage: bool,
        report: Option<&TestReport>,
    ) {
        if !supported && report.is_none() {
            self.pane = TestPane::Output;
            return;
        }
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.pane, TestPane::Results, "Results");
            ui.selectable_value(&mut self.pane, TestPane::Output, "Output");
            if coverage
                || report.is_some_and(|report| {
                    !report.coverage.is_empty() || report.coverage_error.is_some()
                })
            {
                ui.selectable_value(&mut self.pane, TestPane::Coverage, "Coverage");
            } else if self.pane == TestPane::Coverage {
                self.pane = TestPane::Output;
            }
        });
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: Option<&TestReport>,
        root: &Path,
        running: bool,
    ) -> Option<TestViewAction> {
        match self.pane {
            TestPane::Results => self.results(ui, report, root, running),
            TestPane::Coverage => coverage(ui, report, root, running),
            TestPane::Output => None,
        }
    }

    fn results(
        &mut self,
        ui: &mut egui::Ui,
        report: Option<&TestReport>,
        root: &Path,
        running: bool,
    ) -> Option<TestViewAction> {
        let Some(report) = report.filter(|report| !report.cases.is_empty()) else {
            ui.weak(if running {
                "Results appear when the test run finishes."
            } else {
                "This run has no individual results."
            });
            if ui.button("Show Output").clicked() {
                self.pane = TestPane::Output;
            }
            return None;
        };

        let mut passed = 0;
        let mut failed = 0;
        let mut skipped = 0;
        for case in &report.cases {
            match case.status {
                TestStatus::Passed => passed += 1,
                TestStatus::Failed => failed += 1,
                TestStatus::Skipped => skipped += 1,
            }
        }
        let previous_filter = self.failures_only;
        if failed == 0 {
            self.failures_only = false;
        }
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            for (count, label, tone) in [
                (passed, "passed", crate::theme::colors(ui.ctx()).success),
                (failed, "failed", ui.visuals().error_fg_color),
                (skipped, "skipped", ui.visuals().weak_text_color()),
            ] {
                ui.label(
                    RichText::new(format!("{count} {label}"))
                        .small()
                        .color(tone),
                );
            }
            ui.separator();
            ui.add_enabled(
                failed > 0,
                egui::Checkbox::new(&mut self.failures_only, "Failures only"),
            );
            let can_rerun = report
                .cases
                .iter()
                .any(|case| case.status == TestStatus::Failed && case.selector.is_some());
            if ui
                .add_enabled(
                    can_rerun && !running,
                    egui::Button::new("Rerun failed").small(),
                )
                .clicked()
            {
                action = Some(TestViewAction::RerunFailed);
            }
            let can_debug = report.cases.iter().any(|case| {
                case.status == TestStatus::Failed
                    && matches!(case.selector, Some(TestSelector::Pytest { .. }))
            });
            if can_debug
                && ui
                    .add_enabled(!running, egui::Button::new("Debug failed").small())
                    .clicked()
            {
                action = Some(TestViewAction::DebugFailed);
            }
        });
        ui.separator();

        if self.groups.is_empty() {
            let mut groups = BTreeMap::<String, Vec<usize>>::new();
            for (index, case) in report.cases.iter().enumerate() {
                let suite = case
                    .suite
                    .clone()
                    .or_else(|| {
                        case.source
                            .as_ref()
                            .map(|source| project_path(&source.path, root).display().to_string())
                    })
                    .or_else(|| case.id.split_once("::").map(|(suite, _)| suite.to_owned()))
                    .unwrap_or_else(|| "Tests".to_owned());
                groups.entry(suite).or_default().push(index);
            }
            self.groups = groups
                .into_iter()
                .map(|(name, cases)| TestGroup {
                    name,
                    cases,
                    collapsed: false,
                })
                .collect();
            self.rebuild_rows(report);
        } else if self.failures_only != previous_filter {
            self.rebuild_rows(report);
        }
        if self.selected.is_none_or(|selected| {
            report
                .cases
                .get(selected)
                .is_none_or(|case| self.failures_only && case.status != TestStatus::Failed)
        }) {
            self.selected = report
                .cases
                .iter()
                .position(|case| case.status == TestStatus::Failed)
                .or_else(|| (!self.failures_only).then_some(0));
        }

        let mut toggle_suite = None;
        split(ui, |list, detail| {
            list.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical()
                .id_salt("test-result-list")
                .auto_shrink([false, false])
                .show_rows(list, ROW_HEIGHT, self.rows.len(), |ui, rows| {
                    for row in &self.rows[rows] {
                        let index = match *row {
                            TestTreeRow::Suite(index) => {
                                let group = &self.groups[index];
                                let count = group
                                    .cases
                                    .iter()
                                    .filter(|&&index| {
                                        !self.failures_only
                                            || report.cases[index].status == TestStatus::Failed
                                    })
                                    .count()
                                    .to_string();
                                if labeled_row(
                                    ui,
                                    ("suite", index),
                                    &group.name,
                                    false,
                                    Some(RowMarker::Disclosure {
                                        expanded: !group.collapsed,
                                    }),
                                    Some(RowDetail::Trailing(&count)),
                                )
                                .clicked()
                                {
                                    toggle_suite = Some(index);
                                }
                                continue;
                            }
                            TestTreeRow::Case(index) => index,
                        };
                        let case = &report.cases[index];
                        let (status, tone) = outcome(case.status, crate::theme::colors(ui.ctx()));
                        let label = case_label(case);
                        let elapsed = case.duration.map(duration).unwrap_or_default();
                        let mark = match case.status {
                            TestStatus::Passed => "✓",
                            TestStatus::Failed => "×",
                            TestStatus::Skipped => "–",
                        };
                        let row = labeled_row(
                            ui,
                            (index, &case.id),
                            &format!("  {label}"),
                            self.selected == Some(index),
                            Some(RowMarker::Status {
                                glyph: mark,
                                label: status,
                                color: tone,
                            }),
                            Some(RowDetail::Trailing(&elapsed)),
                        );
                        if row.clicked() || row.secondary_clicked() {
                            self.selected = Some(index);
                        }
                        if row.double_clicked()
                            && let Some(location) = case.failure.as_ref().or(case.source.as_ref())
                        {
                            action = Some(jump(location));
                        }
                        let row = row.on_hover_text(format!("{status}\n{}", case.id));
                        crate::theme::context_menu(&row).show(|ui| {
                            for (caption, location) in test_locations(case) {
                                if let Some(location) = location
                                    && ui.button(caption).clicked()
                                {
                                    action = Some(jump(location));
                                    ui.close();
                                }
                            }
                            if let Some(selector) = &case.selector
                                && ui
                                    .add_enabled(!running, egui::Button::new("Rerun test"))
                                    .clicked()
                            {
                                action = Some(TestViewAction::RerunTest(selector.clone()));
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Copy Test ID").clicked() {
                                ui.ctx().copy_text(case.id.clone());
                                ui.close();
                            }
                            if !case.detail.is_empty() && ui.button("Copy Details").clicked() {
                                ui.ctx().copy_text(case.detail.clone());
                                ui.close();
                            }
                        });
                    }
                });
            preview_frame(detail.ctx()).show(detail, |ui| {
                egui::ScrollArea::both()
                    .id_salt(("test-result-detail", self.selected))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Some(case) = self.selected.and_then(|index| report.cases.get(index))
                            && let Some(jump) = test_detail(ui, case, root)
                        {
                            action = Some(jump);
                        }
                    });
            });
        });
        if let Some(index) = toggle_suite {
            self.groups[index].collapsed = !self.groups[index].collapsed;
            self.rebuild_rows(report);
        }
        action
    }

    fn rebuild_rows(&mut self, report: &TestReport) {
        self.rows.clear();
        for (index, group) in self.groups.iter().enumerate() {
            let cases = group.cases.iter().copied().filter(|&index| {
                !self.failures_only || report.cases[index].status == TestStatus::Failed
            });
            let mut cases = cases.peekable();
            if cases.peek().is_some() {
                self.rows.push(TestTreeRow::Suite(index));
                if !group.collapsed {
                    self.rows.extend(cases.map(TestTreeRow::Case));
                }
            }
        }
    }
}

fn case_label(case: &TestCase) -> &str {
    if let Some(TestSelector::Unittest { id }) = &case.selector {
        return id.rsplit_once('.').map_or(id.as_str(), |(_, name)| name);
    }
    if let Some(TestSelector::Cargo { name, .. } | TestSelector::Nextest { name, .. }) =
        &case.selector
    {
        return name;
    }
    case.id
        .split_once("::")
        .map_or(case.id.as_str(), |(_, name)| name)
}

fn test_detail(ui: &mut egui::Ui, case: &TestCase, root: &Path) -> Option<TestViewAction> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        for (caption, location) in test_locations(case) {
            if let Some(location) = location
                && ui
                    .small_button(caption)
                    .on_hover_text(format!(
                        "{}:{}",
                        project_path(&location.path, root).display(),
                        location.line
                    ))
                    .clicked()
            {
                action = Some(jump(location));
            }
        }
        let (status, tone) = outcome(case.status, crate::theme::colors(ui.ctx()));
        ui.colored_label(tone, status);
        if let Some(seconds) = case.duration {
            ui.label(
                RichText::new(duration(seconds))
                    .small()
                    .color(ui.visuals().weak_text_color()),
            );
        }
    });
    ui.add(
        egui::Label::new(
            RichText::new(&case.id)
                .strong()
                .color(ui.visuals().text_color()),
        )
        .selectable(true),
    );
    if case.status == TestStatus::Failed
        && let Some(pair) = assertion_pair(&case.detail)
    {
        ui.separator();
        ui.columns(2, |columns| {
            for (ui, (name, value)) in columns.iter_mut().zip(pair) {
                ui.strong(name);
                ui.add(
                    egui::Label::new(RichText::new(value).monospace())
                        .selectable(true)
                        .wrap(),
                );
            }
        });
    }
    if !case.detail.is_empty() {
        ui.separator();
        ui.add(
            egui::Label::new(RichText::new(&case.detail).monospace())
                .selectable(true)
                .extend(),
        );
    }
    action
}

fn assertion_pair(detail: &str) -> Option<[(&str, &str); 2]> {
    let mut previous = "";
    for line in detail.lines().take(100) {
        let line = line.trim();
        for (first, second) in [
            ("Expected", "Received"),
            ("Expected", "Actual"),
            ("left", "right"),
        ] {
            if let Some(a) = previous
                .strip_prefix(first)
                .and_then(|s| s.strip_prefix(':'))
                && let Some(b) = line.strip_prefix(second).and_then(|s| s.strip_prefix(':'))
                && !a.trim().is_empty()
                && !b.trim().is_empty()
            {
                return Some([(first, a.trim()), (second, b.trim())]);
            }
        }
        previous = line;
    }
    None
}

#[test]
fn compares_labeled_assertions_only() {
    assert_eq!(
        assertion_pair("failure\nExpected: 2\nReceived: 3"),
        Some([("Expected", "2"), ("Received", "3")])
    );
    assert_eq!(
        assertion_pair(" left: one\nright: two"),
        Some([("left", "one"), ("right", "two")])
    );
    assert!(assertion_pair("Expected: 1\nunrelated\nReceived: 2").is_none());
}

fn duration(seconds: f64) -> String {
    if seconds < 1.0 {
        format!("{:.0} ms", seconds * 1000.0)
    } else {
        format!("{seconds:.2} s")
    }
}

fn outcome(status: TestStatus, colors: crate::theme::UiPalette) -> (&'static str, Color32) {
    match status {
        TestStatus::Passed => ("Passed", colors.success),
        TestStatus::Failed => ("Failed", colors.error),
        TestStatus::Skipped => ("Skipped", colors.muted),
    }
}

fn jump(location: &TestLocation) -> TestViewAction {
    TestViewAction::Jump {
        path: location.path.clone(),
        line: location.line,
    }
}

fn test_locations(case: &TestCase) -> [(&'static str, Option<&TestLocation>); 2] {
    [
        ("Go to failure", case.failure.as_ref()),
        ("Go to test", case.source.as_ref()),
    ]
}

fn coverage(
    ui: &mut egui::Ui,
    report: Option<&TestReport>,
    root: &Path,
    running: bool,
) -> Option<TestViewAction> {
    let files = report.map_or(&[] as &[FileCoverage], |report| &report.coverage);
    if let Some(error) = report.and_then(|report| report.coverage_error.as_deref()) {
        ui.colored_label(ui.visuals().error_fg_color, error);
    } else if files.is_empty() {
        ui.weak(if running {
            "Coverage appears when the test run finishes."
        } else {
            "Run with coverage to see line coverage."
        });
    }

    if files.is_empty() {
        return None;
    }
    let (covered, total) = files.iter().fold((0, 0), |(covered, total), file| {
        (
            covered + file.covered.len(),
            total + file.covered.len() + file.missed.len(),
        )
    });
    ui.label(
        RichText::new(format!(
            "{covered} of {total} lines covered ({:.1}%)",
            coverage_percent(covered, total)
        ))
        .strong(),
    );
    ui.separator();
    let mut action = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical()
            .id_salt("test-coverage-files")
            .auto_shrink([false, false])
            .show_rows(ui, ROW_HEIGHT, files.len(), |ui, rows| {
                for file in &files[rows] {
                    let covered = file.covered.len();
                    let total = covered + file.missed.len();
                    let percent = coverage_percent(covered, total);
                    let path = project_path(&file.path, root).to_string_lossy();
                    let summary = format!("{percent:.1}%  ·  {covered}/{total}");
                    let row = labeled_row(
                        ui,
                        &file.path,
                        &path,
                        false,
                        None,
                        Some(RowDetail::Trailing(&summary)),
                    );
                    let row = row.on_hover_text(path.as_ref());
                    let jump_to_coverage = || TestViewAction::Jump {
                        path: file.path.clone(),
                        line: file
                            .missed
                            .first()
                            .or_else(|| file.covered.first())
                            .copied()
                            .unwrap_or(1),
                    };
                    if row.clicked() {
                        action = Some(jump_to_coverage());
                    }
                    crate::theme::context_menu(&row).show(|ui| {
                        let label = if file.missed.is_empty() {
                            "Open file"
                        } else {
                            "Go to first missed line"
                        };
                        if ui.button(label).clicked() {
                            action = Some(jump_to_coverage());
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Copy Path").clicked() {
                            ui.ctx().copy_text(file.path.to_string_lossy().into_owned());
                            ui.close();
                        }
                        if ui.button("Copy Coverage Summary").clicked() {
                            ui.ctx().copy_text(format!("{path}: {summary}"));
                            ui.close();
                        }
                    });
                }
            });
    });
    action
}

fn coverage_percent(covered: usize, total: usize) -> f64 {
    if total == 0 {
        100.0
    } else {
        100.0 * covered as f64 / total as f64
    }
}

fn project_path<'a>(path: &'a Path, root: &Path) -> &'a Path {
    path.strip_prefix(root).unwrap_or(path)
}
