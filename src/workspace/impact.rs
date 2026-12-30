use super::{
    TestMode, TestSelector, Workspace,
    appearance_settings::{background, receive},
    view_tools::jobs::{capture, command},
};
use eframe::egui;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
};

#[derive(Default)]
pub(super) struct Impact {
    pending: Option<Job>,
    note: String,
    branch: String,
    baseline: String,
    comparison: String,
}
struct Job {
    stop: Arc<AtomicBool>,
    rx: Receiver<io::Result<ResultData>>,
    head: Option<String>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
enum ResultData {
    Tests(Vec<TestSelector>),
    Baseline(String),
}
fn git(root: &Path, args: &[&str], stop: &AtomicBool) -> io::Result<Vec<u8>> {
    capture(command(root, "git").args(args), &[], 8 * 1024 * 1024, stop).map_err(io::Error::other)
}
fn paths(data: &[u8]) -> io::Result<HashSet<PathBuf>> {
    Ok(std::str::from_utf8(data)
        .map_err(io::Error::other)?
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect())
}
fn changed(root: &Path, stop: &AtomicBool) -> io::Result<HashSet<PathBuf>> {
    let mut files = paths(&git(
        root,
        &[
            "diff",
            "--relative",
            "--name-only",
            "--no-renames",
            "-z",
            "HEAD",
            "--",
            ".",
        ],
        stop,
    )?)?;
    files.extend(paths(&git(
        root,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
        stop,
    )?)?);
    Ok(files)
}

fn source(p: &Path) -> bool {
    matches!(
        p.extension().and_then(|s| s.to_str()),
        Some("rs" | "ts" | "tsx" | "js" | "jsx" | "vue" | "mjs" | "cjs" | "py" | "pyi")
    )
}
fn stem(p: &Path) -> Option<&str> {
    p.file_stem()?.to_str()?.split('.').next()
}

// Match module names conservatively across package boundaries. Ambiguous names
// include every matching module. Unknown inputs request the full configuration.
fn affected(
    root: &Path,
    changed: &HashSet<PathBuf>,
    mut files: HashSet<PathBuf>,
    stop: &AtomicBool,
) -> io::Result<Option<HashSet<PathBuf>>> {
    if files.len() > 12000
        || changed.iter().any(|p| {
            !source(p)
                || matches!(
                    stem(p),
                    Some("index" | "lib" | "main" | "mod" | "conftest" | "__init__")
                )
                || !root.join(p).is_file()
        })
    {
        return Ok(None);
    }
    files.extend(changed.iter().cloned());
    let names = files
        .iter()
        .filter(|p| source(p))
        .filter_map(|p| stem(p))
        .collect::<HashSet<_>>();
    let mut dependents: HashMap<&str, Vec<&PathBuf>> = HashMap::new();
    let mut bytes = 0;
    let mut edges = 0;
    for file in files.iter().filter(|p| source(p)) {
        if stop.load(Ordering::Relaxed) {
            return Err(io::Error::other("Cancelled"));
        }
        let path = root.join(file);
        if path.canonicalize().ok().as_ref() != Some(&path) || !path.starts_with(root) {
            return Ok(None);
        }
        let Ok(text) = crate::editor::read_source_text(&path) else {
            return Ok(None);
        };
        bytes += text.len();
        if bytes > 24 * 1024 * 1024 {
            return Ok(None);
        }
        let mut seen = HashSet::new();
        for token in text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '$'))) {
            if let Some(name) = names.get(token)
                && seen.insert(*name)
            {
                edges += 1;
                if edges > 200000 {
                    return Ok(None);
                }
                dependents.entry(name).or_default().push(file);
            }
        }
    }
    let mut result = changed.clone();
    let mut seen = HashSet::new();
    let mut queue = VecDeque::from_iter(changed.iter().cloned());
    while let Some(file) = queue.pop_front() {
        let Some(name) = stem(&file) else { continue };
        if !seen.insert(name.to_owned()) {
            continue;
        }
        for dep in dependents.get(name).into_iter().flatten() {
            if result.insert((*dep).clone()) {
                queue.push_back((*dep).clone());
            }
        }
    }
    Ok(Some(result))
}

fn baseline(
    root: &Path,
    branch: &str,
    report: &str,
    stop: &AtomicBool,
) -> io::Result<(usize, usize, String)> {
    if branch.starts_with('-')
        || branch.is_empty()
        || branch.contains("..")
        || !branch
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_/.".contains(&c))
    {
        return Err(io::Error::other(
            "Enter a target branch such as origin/main.",
        ));
    }
    let rev = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{branch}^{{commit}}"),
        ],
        stop,
    )?;
    let rev = String::from_utf8_lossy(&rev);
    let revision = rev.trim();
    let text = if Path::new(report).is_absolute() {
        use io::Read;
        let mut text = String::new();
        let file = std::fs::File::open(report)?;
        if !file.metadata()?.is_file() || file.metadata()?.len() > 8 * 1024 * 1024 {
            return Err(io::Error::other("Choose a regular LCOV file under 8 MiB."));
        }
        file.take(8 * 1024 * 1024).read_to_string(&mut text)?;
        text
    } else {
        let data = git(
            root,
            &["show", "--no-textconv", &format!("{revision}:{report}")],
            stop,
        )?;
        String::from_utf8(data).map_err(io::Error::other)?
    };
    let mut lines = HashMap::new();
    let mut file = None;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("SF:") {
            file = Some(path);
        }
        if line == "end_of_record" {
            file = None;
        }
        if let Some(file) = file
            && let Some(data) = line.strip_prefix("DA:")
        {
            let mut fields = data.split(',');
            if let (Some(n), Some(hits)) = (
                fields.next().and_then(|n| n.parse::<usize>().ok()),
                fields.next().and_then(|h| h.parse::<u64>().ok()),
            ) && n > 0
            {
                *lines.entry((file, n)).or_insert(false) |= hits > 0;
            }
        }
    }
    if lines.is_empty() {
        return Err(io::Error::other("No line coverage in target LCOV report."));
    }
    Ok((
        lines.values().filter(|v| **v).count(),
        lines.len(),
        revision.chars().take(10).collect(),
    ))
}

impl Workspace {
    pub(super) fn run_affected(&mut self, ctx: &egui::Context) {
        if !self.tasks_allowed() {
            return;
        }
        if self.output_running(crate::runner::RunKind::Test) || self.tests.pending_report.is_some()
        {
            self.error =
                Some("Wait for the current test report before running affected tests.".into());
            return;
        }
        let Some((base, report)) = &self.tests.report else {
            self.error = Some("Run the full test configuration first.".into());
            return;
        };
        if self.editor.has_dirty() || self.editor.autosaving() || self.formatting_before_upload() {
            self.error = Some("Save edits before calculating affected tests.".into());
            return;
        }
        if !self.project.configs.contains(base) || report.cases.is_empty() {
            self.error = Some("Run a saved test configuration to update test locations.".into());
            return;
        }
        let root = self.project.root.clone();
        let mut cases = Vec::new();
        for test in &report.cases {
            let Some((location, selector)) = test.source.as_ref().zip(test.selector.as_ref())
            else {
                cases.clear();
                break;
            };
            let Ok(path) = location.path.strip_prefix(&root) else {
                cases.clear();
                break;
            };
            cases.push((path.to_owned(), selector.clone()));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let state = &mut self.tests.impact;
        state.note = "Checking source dependencies…".into();
        let rx = background(ctx, move || {
            let changes = changed(&root, &cancel)?;
            if changes.is_empty() {
                return Err(io::Error::other("No Git changes in this project."));
            }
            let files = paths(&git(&root, &["ls-files", "-z", "--", "."], &cancel)?)?;
            let scope = affected(&root, &changes, files, &cancel)?;
            if changed(&root, &cancel)? != changes {
                return Err(io::Error::other(
                    "Project changed during analysis. Retry affected tests.",
                ));
            }
            let selectors = scope.map_or_else(Vec::new, |paths| {
                if changes.iter().any(|p| {
                    p.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
                        name.starts_with("test_")
                            || name.contains(".test.")
                            || name.contains(".spec.")
                            || name.ends_with("_test.py")
                    })
                }) {
                    return Vec::new();
                }
                cases
                    .into_iter()
                    .filter(|(p, _)| paths.contains(p))
                    .map(|(_, s)| s)
                    .collect()
            });
            Ok(ResultData::Tests(selectors))
        });
        match rx {
            Ok(rx) => {
                state.pending = Some(Job {
                    rx,
                    stop,
                    head: self.git.coverage_head().map(str::to_owned),
                })
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub(super) fn compare_target_ui(&mut self, ui: &mut egui::Ui) {
        let Some((_, report)) = &self.tests.report else {
            return;
        };
        if report.coverage.is_empty() {
            return;
        }
        let state = &mut self.tests.impact;
        ui.collapsing("Compare target coverage", |ui| {
            ui.label("Use LCOV committed on the target branch, or an absolute path to its downloaded report. Compare equivalent full suites.");
            if state.branch.is_empty() && state.baseline.is_empty() {
                state.branch = "origin/main".into();
                state.baseline = "lcov.info".into();
            }
            ui.label("Target branch");
            let branch = ui.text_edit_singleline(&mut state.branch);
            ui.label("LCOV report path");
            let path = ui.text_edit_singleline(&mut state.baseline);
            if branch.changed() || path.changed() {
                state.comparison.clear();
                state.pending = None;
            }
            let compare = ui.add_enabled(state.pending.is_none(), egui::Button::new("Compare reports"));
            if compare.clicked() {
                let branch = state.branch.clone();
                let path = state.baseline.clone();
                let root = self.project.root.clone();
                let hits: usize = report.coverage.iter().map(|f| f.covered.len()).sum();
                let total = hits + report.coverage.iter().map(|f| f.missed.len()).sum::<usize>();
                let stop = Arc::new(AtomicBool::new(false));
                let cancel = stop.clone();
                let rx = background(ui.ctx(), move || {
                    let (base, lines, revision) = baseline(&root, &branch, &path, &cancel)?;
                    if total == 0 {
                        return Err(io::Error::other("Empty current coverage report."));
                    }
                    let now = 100. * hits as f64 / total as f64;
                    let old = 100. * base as f64 / lines as f64;
                    Ok(ResultData::Baseline(format!(
                        "{branch} ({revision}) {old:.2}% → current report {now:.2}% ({:+.2} percentage points)",
                        now - old
                    )))
                });
                state.comparison.clear();
                match rx {
                    Ok(rx) => state.pending = Some(Job {
                        rx,
                        stop,
                        head: self.git.coverage_head().map(str::to_owned),
                    }),
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
            ui.label(&state.comparison);
        });
    }

    pub(super) fn poll_impact(&mut self, ctx: &egui::Context) {
        let state = &mut self.tests.impact;
        let Some(job) = state.pending.as_ref() else {
            return;
        };
        if ctx.input(|i| i.viewport().focused == Some(false))
            || job.head.as_deref() != self.git.coverage_head()
            || self.editor.has_dirty()
        {
            state.pending = None;
            state.note = "Project changed or lost focus. Retry analysis.".into();
            return;
        }
        let Some(result) = receive(&job.rx) else {
            return;
        };
        state.pending = None;
        state.note.clear();
        match result {
            Ok(ResultData::Baseline(s)) => state.comparison = s,
            Ok(ResultData::Tests(selectors)) => {
                let Some((base, _)) = &self.tests.report else {
                    return;
                };
                if !self.project.configs.contains(base) {
                    self.error = Some("Configuration changed. Run tests again.".into());
                    return;
                }
                let note = if selectors.is_empty() {
                    "No reliable subset. Running the full configuration.".into()
                } else {
                    format!("Running {} potentially affected tests.", selectors.len())
                };
                self.start_test(base.clone(), TestMode::Run, &selectors);
                self.tests.impact.note = note;
            }
            Err(e) => self.error = Some(format!("Test analysis stopped. {e}")),
        }
    }
    pub(super) fn affected_ui(&mut self, ui: &mut egui::Ui, available: bool) {
        ui.horizontal_wrapped(|ui| {
            if self.tests.impact.pending.is_some() {
                if ui.button("Cancel analysis").clicked() {
                    self.tests.impact = Default::default();
                }
            } else if ui
                .add_enabled(available, egui::Button::new("Run affected tests"))
                .on_hover_text(
                    "Estimates dependencies by module name. Use the full suite before merging.",
                )
                .clicked()
            {
                self.run_affected(ui.ctx());
            }
            ui.weak(&self.tests.impact.note);
        });
    }
}
#[test]
fn finds_transitive_dependents_and_falls_back_on_config_changes() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let changes = HashSet::from([PathBuf::from("math.py")]);
    let mut files = HashSet::new();
    for (name, text) in [
        ("math.py", ""),
        ("model.py", "from math import add"),
        ("test_model.py", "import model"),
        ("test_other.py", "import other"),
    ] {
        std::fs::write(root.join(name), text)?;
        files.insert(PathBuf::from(name));
    }
    let result = affected(&root, &changes, files, &AtomicBool::new(false))?.unwrap();
    assert!(result.contains(Path::new("test_model.py")));
    assert!(!result.contains(Path::new("test_other.py")));
    assert!(
        affected(
            &root,
            &HashSet::from([PathBuf::from("Cargo.toml")]),
            changes,
            &AtomicBool::new(false)
        )?
        .is_none()
    );
    Ok(())
}

#[test]
fn target_branch_coverage_uses_committed_report_and_merges_duplicates() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let stop = AtomicBool::new(false);
    git(&root, &["init", "-b", "main"], &stop)?;
    std::fs::write(
        root.join("lcov.info"),
        "SF:app.py\nDA:1,0\nDA:1,1\nDA:2,0\nend_of_record\n",
    )?;
    git(&root, &["add", "lcov.info"], &stop)?;
    git(
        &root,
        &[
            "-c",
            "user.name=Sill",
            "-c",
            "user.email=sill@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/no-hooks",
            "commit",
            "-m",
            "baseline",
        ],
        &stop,
    )?;
    std::fs::write(root.join("lcov.info"), "SF:app.py\nDA:1,0\n")?;
    let (hits, count, _) = baseline(&root, "main", "lcov.info", &stop)?;
    assert_eq!((hits, count), (1, 2));
    Ok(())
}
