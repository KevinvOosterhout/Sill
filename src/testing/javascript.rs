use super::{
    RunConfig, TestCase, TestFramework, TestLocation, TestReport, TestSelector, TestStatus,
    program, project_file, read_report,
};
use crate::test_discovery::javascript_markers;
use crate::{editing::code_structure, editor::Syntax};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

fn tool(name: &str) -> Option<TestFramework> {
    match name {
        "vitest" | "vitest.mjs" => Some(TestFramework::Vitest),
        "jest" | "jest.js" => Some(TestFramework::Jest),
        _ => None,
    }
}

pub(super) fn direct_framework(config: &RunConfig) -> Option<TestFramework> {
    let program = program(config)?;
    if let Some(framework) = tool(program) {
        return Some(framework);
    }
    let args = match (program, config.args.first().map(String::as_str)) {
        ("node" | "npx" | "bunx", _) => &config.args[..],
        ("npm" | "pnpm" | "yarn" | "bun", Some("exec" | "x")) => &config.args[1..],
        _ => return None,
    };
    let executable = args.iter().find(|arg| !arg.starts_with('-'))?;
    tool(Path::new(executable).file_name()?.to_str()?)
}

pub(super) fn script_name(config: &RunConfig) -> Option<&str> {
    let first = config.args.first()?.as_str();
    match (program(config)?, first) {
        ("npm" | "pnpm" | "yarn" | "bun", "run") => config.args.get(1).map(String::as_str),
        ("npm" | "pnpm" | "yarn" | "bun", "test") => Some("test"),
        _ => None,
    }
}

pub(super) fn script_framework(config: &RunConfig, root: &Path) -> Option<TestFramework> {
    let script = script_name(config)?;
    let path = root.join(&config.cwd).join("package.json");
    let manifest: serde_json::Value = read_report(&path).ok()??;
    let command = manifest.get("scripts")?.get(script)?.as_str()?;
    // Arguments are only forwarded when the script is a single recognized command.
    // A shell pipeline or chained command may send them to a different process.
    if command.contains([';', '&', '|', '>', '<', '\n', '`']) {
        return None;
    }
    let mut words = command.split_whitespace();
    let program = words.next()?.to_owned();
    let command = RunConfig {
        program,
        args: words.map(str::to_owned).collect(),
        ..config.clone()
    };
    direct_framework(&command).filter(|_| {
        !command
            .args
            .iter()
            .any(|arg| matches!(arg.as_str(), "watch" | "dev" | "--watch" | "--watchAll"))
    })
}

pub(super) fn prepare(
    config: &mut RunConfig,
    framework: TestFramework,
    directory: &Path,
    selectors: &[TestSelector],
    coverage: Option<&Path>,
) -> io::Result<()> {
    let path = directory.join("results.json");
    if script_name(config).is_some()
        && program(config) == Some("npm")
        && !config.args.iter().any(|arg| arg == "--")
    {
        config.args.push("--".into());
    }
    let output = path
        .to_str()
        .ok_or_else(|| io::Error::other("The report path is not UTF-8."))?;
    if framework == TestFramework::Vitest {
        config.args.extend([
            "--watch=false".into(),
            "--reporter=default".into(),
            "--reporter=json".into(),
            "--includeTaskLocation".into(),
        ]);
    } else {
        config.args.extend([
            "--watch=false".into(),
            "--watchAll=false".into(),
            "--json".into(),
            "--testLocationInResults".into(),
        ]);
    }
    config.args.push(format!("--outputFile={output}"));
    if let Some(coverage) = coverage {
        let directory = coverage
            .parent()
            .and_then(Path::to_str)
            .ok_or_else(|| io::Error::other("The coverage report path is not UTF-8."))?;
        if framework == TestFramework::Vitest {
            config.args.extend([
                "--coverage.enabled=true".into(),
                "--coverage.reporter=lcovonly".into(),
                "--coverage.reportOnFailure".into(),
                format!("--coverage.reportsDirectory={directory}"),
            ]);
        } else {
            config.args.extend([
                "--coverage=true".into(),
                "--coverageReporters=lcovonly".into(),
                format!("--coverageDirectory={directory}"),
            ]);
        }
    }

    let mut paths = BTreeSet::new();
    let mut expressions = BTreeSet::new();
    for selector in selectors {
        let TestSelector::JavaScript { path, name, suite } = selector else {
            return Err(io::Error::other(
                "This selection belongs to a different test runner.",
            ));
        };
        let test_file = path
            .to_str()
            .ok_or_else(|| io::Error::other("The selected file is not UTF-8."))?;
        paths.insert(test_file.to_owned());
        let modern_name = full_name(suite.as_deref(), name, " > ");
        let classic_name = full_name(suite.as_deref(), name, " ");
        if framework == TestFramework::Vitest {
            // Older Vitest filters included the filename and joined suite names with spaces.
            let basename = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            expressions.insert(format!(
                "^(?:{}|(?:.*/)?{} {})$",
                regex::escape(&modern_name),
                regex::escape(basename),
                regex::escape(&classic_name),
            ));
        } else {
            expressions.insert(format!("^{}$", regex::escape(&classic_name)));
        }
    }
    if !expressions.is_empty() {
        config.args.push(format!(
            "--testNamePattern={}",
            expressions.into_iter().collect::<Vec<_>>().join("|")
        ));
        if framework == TestFramework::Jest {
            config.args.push("--runTestsByPath".into());
        }
        config.args.extend(paths);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    test_results: Vec<Suite>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Suite {
    name: PathBuf,
    #[serde(default)]
    assertion_results: Vec<Assertion>,
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Assertion {
    title: String,
    full_name: String,
    status: String,
    duration: Option<f64>,
    #[serde(default)]
    ancestor_titles: Vec<String>,
    failure_messages: Option<Vec<String>>,
    location: Option<Location>,
}

#[derive(Deserialize)]
struct Location {
    line: usize,
}

pub(super) fn finish(directory: &Path, root: &Path, cwd: &Path) -> io::Result<TestReport> {
    let Some(report): Option<Report> = read_report(&directory.join("results.json"))? else {
        return Ok(TestReport::default());
    };
    let mut cases = Vec::new();
    for suite in report.test_results {
        let path = project_file(root, cwd, &suite.name);
        let display = path.as_deref().unwrap_or(&suite.name);
        let display = display
            .strip_prefix(root)
            .unwrap_or(display)
            .to_string_lossy();
        if suite.assertion_results.is_empty()
            && let Some(message) = suite.message.filter(|message| !message.is_empty())
        {
            cases.push(TestCase {
                id: format!("{display}::Suite error"),
                suite: Some(display.into_owned()),
                selector: None,
                status: TestStatus::Failed,
                duration: None,
                source: None,
                failure: failure_location(&message, root, cwd),
                detail: message,
            });
            continue;
        }
        let markers = path.as_deref().map(marker_lines).unwrap_or_default();
        for assertion in suite.assertion_results {
            let status = match assertion.status.as_str() {
                "passed" => TestStatus::Passed,
                "failed" => TestStatus::Failed,
                _ => TestStatus::Skipped,
            };
            let mut ancestors = assertion.ancestor_titles.as_slice();
            if let Some((head, tail)) = ancestors.split_first()
                && (head.is_empty() || suite.name.ends_with(head))
            {
                ancestors = tail;
            }
            let suite_name = (!ancestors.is_empty()).then(|| ancestors.join(" > "));
            let title = if !assertion.ancestor_titles.is_empty() {
                &assertion.title
            } else {
                assertion.full_name.trim()
            };
            let full_name = full_name(suite_name.as_deref(), title, " ");
            let line = assertion
                .location
                .map(|location| location.line)
                .or_else(|| markers.get(&full_name).copied().flatten())
                .or_else(|| markers.get(&assertion.title).copied().flatten());
            let source = path.as_ref().zip(line).and_then(|(path, line)| {
                (line > 0).then(|| TestLocation {
                    path: path.clone(),
                    line,
                })
            });
            let detail = assertion.failure_messages.unwrap_or_default().join("\n");
            let failure = if status == TestStatus::Failed {
                failure_location(&detail, root, cwd)
            } else {
                None
            };
            cases.push(TestCase {
                id: format!("{display}::{full_name}"),
                suite: Some(display.to_string()),
                selector: path.clone().map(|path| TestSelector::JavaScript {
                    path,
                    name: title.to_owned(),
                    suite: suite_name,
                }),
                status,
                duration: assertion.duration.map(|milliseconds| milliseconds / 1000.0),
                source,
                failure,
                detail,
            });
        }
    }
    Ok(TestReport {
        cases,
        ..Default::default()
    })
}

fn marker_lines(path: &Path) -> BTreeMap<String, Option<usize>> {
    let mut source = String::new();
    if File::open(path)
        .and_then(|file| {
            file.take((crate::editor::MAX_FILE_BYTES + 1) as u64)
                .read_to_string(&mut source)
        })
        .is_err()
        || source.len() > crate::editor::MAX_FILE_BYTES
    {
        return BTreeMap::new();
    }
    let mut lines = BTreeMap::new();
    for marker in javascript_markers(&source, &code_structure(Syntax::TypeScript, &source)) {
        let name = full_name(marker.suite.as_deref(), &marker.name, " ");
        lines
            .entry(name)
            .and_modify(|line| *line = None)
            .or_insert(Some(marker.line + 1));
    }
    lines
}

fn full_name(suite: Option<&str>, name: &str, separator: &str) -> String {
    suite.map_or_else(
        || name.to_owned(),
        |suite| format!("{}{separator}{name}", suite.replace(" > ", separator)),
    )
}
fn failure_location(detail: &str, root: &Path, cwd: &Path) -> Option<TestLocation> {
    for raw in detail.lines() {
        let line = raw.trim_end_matches([')', ' ']);
        let Some((path_and_line, column)) = line.rsplit_once(':') else {
            continue;
        };
        let Some((path, line)) = path_and_line.rsplit_once(':') else {
            continue;
        };
        let (Ok(line), Ok(_)) = (line.parse::<usize>(), column.parse::<usize>()) else {
            continue;
        };
        let path = path
            .rsplit_once(" (")
            .map(|(_, path)| path)
            .or_else(|| path.trim().strip_prefix("at "))
            .unwrap_or(path)
            .trim();
        let path = if path.starts_with("file://") {
            url::Url::parse(path)
                .ok()
                .and_then(|url| url.to_file_path().ok())
        } else {
            Some(PathBuf::from(path))
        };
        if let Some(location) =
            path.and_then(|path| TestLocation { path, line }.in_project(root, cwd))
        {
            return Some(location);
        }
    }
    None
}
