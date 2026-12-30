use super::{
    Cancellation,
    repository::{self, Mutation},
    workflows::execute_with_output_limit,
};
use crate::{
    project::Project,
    runner::{Runner, TaskState},
    testing::{MAX_REPORT_BYTES, TestMode, TestRun},
};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    time::{Duration, Instant},
};

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Checks {
    pub tasks: [String; 3],
    pub minimum: u8,
}

pub(super) fn commits(action: &Mutation) -> bool {
    matches!(
        action,
        Mutation::Commit(_)
            | Mutation::CommitGroup(_)
            | Mutation::CommitAndPush { .. }
            | Mutation::AmendRebase(_)
            | Mutation::MenuHistory(_)
    )
}

fn snapshot(root: &Path, cancel: &Cancellation) -> Result<Vec<u8>, String> {
    let mut git = repository::command(root);
    git.args(["write-tree"]);
    let mut state = execute_with_output_limit(git, cancel, 1024)?;
    let mut git = repository::command(root);
    git.args([
        "status",
        "--branch",
        "--porcelain=v2",
        "-z",
        "--untracked-files=no",
    ]);
    state.extend(execute_with_output_limit(git, cancel, 2 * 1024 * 1024)?);
    let mut git = repository::command(root);
    git.args(["diff", "--no-ext-diff", "--no-textconv", "--binary", "--"]);
    state.extend(execute_with_output_limit(git, cancel, 8 * 1024 * 1024)?);
    Ok(state)
}

impl Checks {
    pub fn enabled(&self) -> bool {
        self.minimum > 0 || self.tasks.iter().any(|name| !name.is_empty())
    }
    pub(super) fn run(
        &self,
        root: &Path,
        allowed: bool,
        cancel: &Cancellation,
    ) -> Result<(), String> {
        if !self.enabled() {
            return Ok(());
        }
        if !allowed {
            return Err("Pre-commit tasks are disabled by Project Trust.".into());
        }
        if self.minimum > 0 && self.tasks[2].is_empty() {
            return Err(
                "Select a test configuration in Commit → Checks for the coverage threshold.".into(),
            );
        }
        let project = Project::open(root).map_err(|e| e.to_string())?;
        if let Some(error) = project.config_error {
            return Err(error);
        }
        let before = snapshot(root, cancel)?;
        for (i, name) in self
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, name)| !name.is_empty())
        {
            if cancel.cancelled() {
                return Err("Checks cancelled.".into());
            }
            let base = project
                .configs
                .iter()
                .find(|c| c.name == *name && !project.workflows.contains_key(name))
                .ok_or_else(|| format!("Choose a direct task for {name} in Commit → Checks."))?;
            let config = project.python.task(base);
            let coverage = if i == 2 && self.minimum > 0 {
                Some(
                    TestRun::prepare(&config, root, TestMode::Coverage, &[])
                        .map_err(|e| format!("{name} coverage unavailable. {e}"))?,
                )
            } else {
                None
            };
            let command = coverage.as_ref().map_or(config.as_ref(), |run| &run.config);
            let mut runner = Runner::for_output();
            if let Some(path) = coverage.as_ref().and_then(TestRun::deferred_python_path) {
                runner.start_with_python_path(root, command, false, path)
            } else if let Some(path) = coverage.as_ref().and_then(TestRun::recording_path) {
                runner.start_recording(root, command, &path, MAX_REPORT_BYTES + 1)
            } else {
                runner.start(root, command)
            }
            .map_err(|e| format!("Cannot run {name}. {e}"))?;
            let start = Instant::now();
            while runner.is_running() {
                if cancel.cancelled() || start.elapsed() > Duration::from_secs(600) {
                    runner.stop();
                    return Err(format!("{name} cancelled or exceeded 10 minutes."));
                }
                runner.poll();
                std::thread::sleep(Duration::from_millis(25));
            }
            if runner.state() != TaskState::Succeeded {
                return Err(format!(
                    "{name} failed. Run it from the task selector to review output. {}",
                    runner.status()
                ));
            }
            if let Some(run) = coverage {
                let report = run.finish(root).map_err(|e| e.to_string())?;
                if let Some(error) = report.coverage_error {
                    return Err(error);
                }
                let hits: usize = report.coverage.iter().map(|f| f.covered.len()).sum();
                let total = hits
                    + report
                        .coverage
                        .iter()
                        .map(|f| f.missed.len())
                        .sum::<usize>();
                if total == 0 || hits * 100 < total * usize::from(self.minimum) {
                    return Err(format!(
                        "{hits}/{total} lines covered. Required {}%. Run with Coverage to inspect.",
                        self.minimum
                    ));
                }
            }
        }
        if snapshot(root, cancel)? != before {
            return Err(
                "Tracked files, HEAD or staging changed during checks. Review and retry.".into(),
            );
        }
        if cancel.cancelled() {
            return Err("Checks cancelled.".into());
        }
        Ok(())
    }
}
#[cfg(all(test, unix))]
#[test]
fn failing_check_blocks_commit_without_removing_staged_changes() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .current_dir(&root)
            .args(args)
            .output()
    };
    assert!(git(&["init"]).unwrap().status.success());
    std::fs::write(root.join("file"), "staged")?;
    assert!(git(&["add", "file"])?.status.success());
    let mut project = Project::open(&root)?;
    let task = serde_json::from_value(
        serde_json::json!({"name":"lint","kind":"build","program":"/usr/bin/false"}),
    )?;
    project.save_configs(&[task], &Default::default())?;
    let mut settings = Checks::default();
    settings.tasks[1] = "lint".into();
    let failure = settings.run(&root, true, &Default::default()).unwrap_err();
    assert!(failure.contains("lint failed"), "{failure}");
    assert!(
        settings
            .run(&root, false, &Default::default())
            .unwrap_err()
            .contains("Trust")
    );
    assert_eq!(git(&["diff", "--cached", "--name-only"])?.stdout, b"file\n");
    Ok(())
}

#[test]
#[ignore = "uses SILL_PYTEST_PYTHON with pytest and coverage"]
fn real_pytest_commit_threshold_blocks_low_coverage() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .current_dir(&root)
            .args(args)
            .output()
    };
    assert!(git(&["init"])?.status.success());
    std::fs::write(
        root.join("model.py"),
        "def used():\n    return True\n\ndef unused():\n    return False\n",
    )?;
    std::fs::write(
        root.join("test_model.py"),
        "from model import used\n\ndef test_model():\n    assert used()\n",
    )?;
    std::fs::write(
        root.join(".gitignore"),
        "__pycache__/\n.pytest_cache/\n.coverage\n",
    )?;
    let mut project = Project::open(&root)?;
    let task = serde_json::from_value(
        serde_json::json!({"name":"tests","kind":"test","program":std::env::var("SILL_PYTEST_PYTHON").unwrap(),"args":["-m","pytest","-q"]}),
    )?;
    project.save_configs(&[task], &Default::default())?;
    assert!(git(&["add", "."])?.status.success());
    let mut settings = Checks {
        minimum: 100,
        ..Default::default()
    };
    settings.tasks[2] = "tests".into();
    let failure = settings.run(&root, true, &Default::default()).unwrap_err();
    assert!(failure.contains("100%"), "{failure}");
    settings.minimum = 1;
    settings.run(&root, true, &Default::default()).unwrap();
    Ok(())
}
