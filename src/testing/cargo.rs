use super::{
    MAX_REPORT_BYTES, RunConfig, TestCase, TestFramework, TestLocation, TestReport, TestSelector,
    TestStatus, program,
};
use crate::runner::plain_output;
use crate::test_discovery::rust_markers;
use crate::{editing::code_structure, editor::Syntax};
use regex::Regex;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const FILE_LIMIT: usize = 1800;
const SOURCE_BUDGET: u64 = 12 * 1024 * 1024;
const CASE_LIMIT: usize = 10000;
const DETAIL_LIMIT: usize = 16 * 1024;

static PANIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)panicked at (.+):(\d+):\d+:?\s*$").unwrap());
static DOCTEST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+) - .* \(line (\d+)\)$").unwrap());

pub(super) fn framework(config: &RunConfig) -> Option<TestFramework> {
    let mut args = config.args.iter().map(String::as_str);
    let first = args.find(|arg| !arg.starts_with('+'))?;
    match (program(config)?, first, args.next()) {
        ("cargo", "test" | "t", _) => Some(TestFramework::Cargo),
        ("cargo" | "cargo-nextest", "nextest", Some("run")) => Some(TestFramework::Nextest),
        ("cargo-nextest", "run", _) => Some(TestFramework::Nextest),
        ("cargo" | "cargo-llvm-cov", "llvm-cov", subcommand)
            if subcommand.is_none_or(|arg| arg == "test" || arg.starts_with('-')) =>
        {
            Some(TestFramework::CargoCoverage)
        }
        _ => None,
    }
}

pub(super) fn prepare(
    config: &mut RunConfig,
    framework: TestFramework,
    selectors: &[TestSelector],
    coverage: Option<&Path>,
) -> io::Result<()> {
    let mut names = BTreeSet::new();
    let mut exact = true;
    let separator = config
        .args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(config.args.len());
    let mut harness = config.args.split_off(separator);
    if framework == TestFramework::Nextest
        && selectors
            .iter()
            .any(|selector| matches!(selector, TestSelector::Nextest { .. }))
    {
        add_nextest_filter(&mut config.args, selectors)?;
    } else {
        for selector in selectors {
            let TestSelector::Cargo {
                name,
                exact: selected_exact,
            } = selector
            else {
                return Err(io::Error::other(
                    "This selection belongs to a different test runner.",
                ));
            };
            names.insert(name.clone());
            exact &= *selected_exact;
        }
    }
    if framework == TestFramework::Nextest {
        if !config
            .args
            .iter()
            .any(|arg| arg == "--message-format" || arg.starts_with("--message-format="))
        {
            config
                .args
                .push("--message-format=libtest-json-plus".into());
        }
        config
            .env
            .insert("NEXTEST_EXPERIMENTAL_LIBTEST_JSON".into(), "1".into());
    } else {
        if let Some(coverage) = coverage {
            add_coverage_options(&mut config.args, coverage)?;
        }
        if harness.is_empty() {
            harness.push("--".into());
        }
        if !harness
            .iter()
            .any(|arg| arg == "--format" || arg.starts_with("--format="))
        {
            harness.extend(["--format".into(), "pretty".into()]);
        }
    }
    if !names.is_empty() {
        if harness.is_empty() {
            harness.push("--".into());
        }
        if exact && !harness.iter().any(|arg| arg == "--exact") {
            harness.push("--exact".into());
        }
        harness.extend(names);
    }
    config.args.extend(harness);
    Ok(())
}

fn add_nextest_filter(args: &mut Vec<String>, selectors: &[TestSelector]) -> io::Result<()> {
    let mut scoped = BTreeSet::new();
    for selector in selectors {
        match selector {
            TestSelector::Nextest {
                name,
                package,
                binary,
                kind,
            } => {
                scoped.insert(format!(
                    "package(={}) & binary(={}) & kind(={}) & test(={})",
                    filter_value(package),
                    filter_value(binary),
                    filter_value(kind),
                    filter_value(name),
                ));
            }
            TestSelector::Cargo { name, exact } => {
                let modifier = if *exact { '=' } else { '~' };
                scoped.insert(format!("test({modifier}{})", filter_value(name)));
            }
            _ => {
                return Err(io::Error::other(
                    "This selection belongs to a different test runner.",
                ));
            }
        }
    }
    let mut filters = Vec::new();
    let mut existing = std::mem::take(args).into_iter();
    while let Some(arg) = existing.next() {
        if matches!(arg.as_str(), "-E" | "--filterset") {
            filters.push(existing.next().ok_or_else(|| {
                io::Error::other("The Nextest filter is missing its expression.")
            })?);
        } else if let Some(filter) = arg
            .strip_prefix("--filterset=")
            .or_else(|| arg.strip_prefix("-E"))
        {
            filters.push(filter.to_owned());
        } else {
            args.push(arg);
        }
    }
    let selection = scoped.into_iter().collect::<Vec<_>>().join(" | ");
    let selection = if filters.is_empty() {
        selection
    } else {
        let filters = filters
            .into_iter()
            .map(|filter| format!("({filter})"))
            .collect::<Vec<_>>()
            .join(" | ");
        format!("({filters}) & ({selection})")
    };
    args.extend(["--filterset".to_owned(), selection]);
    Ok(())
}

fn filter_value(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace(')', "\\)")
        .replace(',', "\\,")
        .replace('/', "\\/")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

fn add_coverage_options(args: &mut Vec<String>, path: &Path) -> io::Result<()> {
    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("The coverage report path is not UTF-8."))?;
    let mut existing = std::mem::take(args).into_iter();
    while let Some(arg) = existing.next() {
        if matches!(arg.as_str(), "--output-dir" | "--output-path") {
            if existing.next().is_none_or(|value| value.starts_with("--")) {
                return Err(io::Error::other(format!("{arg} needs a path.")));
            }
        } else if !matches!(
            arg.as_str(),
            "--lcov"
                | "--json"
                | "--cobertura"
                | "--text"
                | "--html"
                | "--open"
                | "--summary-only"
                | "--no-report"
        ) && !arg.starts_with("--output-path=")
            && !arg.starts_with("--output-dir=")
        {
            args.push(arg);
        }
    }
    args.extend(["--lcov".into(), "--output-path".into(), path.into()]);
    Ok(())
}
pub(super) fn source_selector(root: &Path, path: &Path, name: &str) -> TestSelector {
    let package = path
        .ancestors()
        .skip(1)
        .take_while(|ancestor| ancestor.starts_with(root))
        .find(|ancestor| ancestor.join("Cargo.toml").is_file());
    let qualified = package.and_then(|package| file_module(package, path, name));
    TestSelector::Cargo {
        exact: qualified.is_some(),
        name: qualified.unwrap_or_else(|| name.to_owned()),
    }
}

fn file_module(package: &Path, path: &Path, lexical_name: &str) -> Option<String> {
    let relative = path.strip_prefix(package).ok()?;
    let parts: Vec<_> = relative
        .iter()
        .map(|component| component.to_str())
        .collect::<Option<_>>()?;
    let stem = path.file_stem()?.to_str()?;
    let modules = match parts.as_slice() {
        ["src", "lib.rs" | "main.rs"]
        | ["src", "bin", _]
        | ["tests" | "examples" | "benches", _] => &[][..],
        ["src", "bin", _, "main.rs"] | ["tests" | "examples" | "benches", _, "main.rs"] => &[][..],
        ["src", middle @ .., "mod.rs"] if !middle.starts_with(&["bin"]) => middle,
        ["src", middle @ .., _] if !middle.starts_with(&["bin"]) => {
            return Some(
                middle
                    .iter()
                    .copied()
                    .chain([stem, lexical_name])
                    .collect::<Vec<_>>()
                    .join("::"),
            );
        }
        _ => return None,
    };
    Some(
        modules
            .iter()
            .copied()
            .chain([lexical_name])
            .collect::<Vec<_>>()
            .join("::"),
    )
}

pub(super) fn finish(
    directory: &Path,
    root: &Path,
    cwd: &Path,
    framework: TestFramework,
) -> io::Result<TestReport> {
    let file = match File::open(directory.join("stdout.txt")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(TestReport::default()),
        Err(error) => return Err(error),
    };
    let mut output = Vec::new();
    file.take(MAX_REPORT_BYTES + 1).read_to_end(&mut output)?;
    if output.len() as u64 > MAX_REPORT_BYTES {
        return Err(io::Error::other(
            "Rust test output exceeds 32 MiB. Run a narrower target to see individual results.",
        ));
    }
    let output = plain_output(String::from_utf8_lossy(&output));
    let mut cases = if framework == TestFramework::Nextest {
        json_cases(&output, true)
    } else {
        let parsed = json_cases(&output, false);
        if parsed.is_empty() {
            pretty_cases(&output)
        } else {
            parsed
        }
    };
    let names: BTreeSet<_> = cases
        .iter()
        .map(|case| case.id.rsplit("::").next().unwrap_or(&case.id))
        .collect();
    let sources = discover_sources(root, &names);
    for case in &mut cases {
        case.source = doc_location(&case.id, root, cwd).or_else(|| {
            let name = case.id.rsplit("::").next()?;
            let candidates = sources.get(name)?;
            let matching = || {
                candidates
                    .iter()
                    .filter(|(candidate, _)| case.id.ends_with(candidate))
            };
            let exact = || matching().filter(|(candidate, _)| case.id == *candidate);
            if let Some(location) = only_location(exact()) {
                return Some(location);
            }
            if let Some(TestSelector::Nextest { binary, kind, .. }) = &case.selector
                && let Some(location) = only_location(exact().filter(|(_, location)| {
                    matches_default_target(root, &location.path, binary, kind)
                }))
            {
                return Some(location);
            }
            only_location(matching())
        });
        if case.suite.is_none() {
            case.suite = case
                .source
                .as_ref()
                .map(|location| {
                    location
                        .path
                        .strip_prefix(root)
                        .unwrap_or(&location.path)
                        .to_string_lossy()
                        .into_owned()
                })
                .or_else(|| case.id.rsplit_once("::").map(|(suite, _)| suite.to_owned()));
        }
        case.failure = PANIC.captures(&case.detail).and_then(|capture| {
            let path = PathBuf::from(capture.get(1)?.as_str());
            let line = capture.get(2)?.as_str().parse().ok()?;
            TestLocation { path, line }.in_project(root, cwd)
        });
    }
    Ok(TestReport {
        cases,
        ..Default::default()
    })
}

fn only_location<'a>(
    mut matches: impl Iterator<Item = &'a (String, TestLocation)>,
) -> Option<TestLocation> {
    let (_, location) = matches.next()?;
    matches.next().is_none().then(|| location.clone())
}

fn matches_default_target(root: &Path, path: &Path, binary: &str, kind: &str) -> bool {
    let Some(package) = path
        .ancestors()
        .skip(1)
        .take_while(|ancestor| ancestor.starts_with(root))
        .find(|ancestor| ancestor.join("Cargo.toml").is_file())
    else {
        return false;
    };
    let Ok(relative) = path.strip_prefix(package) else {
        return false;
    };
    let parts: Vec<_> = relative.iter().filter_map(|part| part.to_str()).collect();
    let target_file = format!("{binary}.rs");
    match (kind, parts.as_slice()) {
        ("lib" | "proc-macro", ["src", file, ..]) => !matches!(*file, "bin" | "main.rs"),
        ("bin", ["src", "bin", name, ..])
        | ("test", ["tests", name, ..])
        | ("bench", ["benches", name, ..])
        | ("example", ["examples", name, ..]) => *name == binary || *name == target_file,
        _ => false,
    }
}

fn testcase(
    name: String,
    status: TestStatus,
    duration: Option<f64>,
    suite: Option<String>,
    detail: String,
) -> TestCase {
    TestCase {
        selector: Some(TestSelector::Cargo {
            name: name.clone(),
            exact: true,
        }),
        id: name,
        suite,
        status,
        duration,
        source: None,
        failure: None,
        detail,
    }
}

fn pretty_cases(output: &str) -> Vec<TestCase> {
    let mut cases = Vec::new();
    let mut details: BTreeMap<String, String> = BTreeMap::new();
    let mut active_detail = None;
    for line in output.lines() {
        if let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|line| line.strip_suffix(" stdout ----"))
        {
            active_detail = Some(name.to_owned());
            continue;
        }
        if line == "failures:" || line.starts_with("test result: ") {
            active_detail = None;
        }
        if let Some(name) = &active_detail {
            let detail = details.entry(name.clone()).or_default();
            if detail.len() < DETAIL_LIMIT.saturating_sub(line.len()) {
                detail.push_str(line);
                detail.push('\n');
            }
            continue;
        }
        if let Some((name, outcome)) = line
            .strip_prefix("test ")
            .and_then(|line| line.rsplit_once(" ... "))
        {
            let status = match outcome.split([' ', ',']).next() {
                Some("ok") => TestStatus::Passed,
                Some("FAILED") => TestStatus::Failed,
                Some("ignored") => TestStatus::Skipped,
                _ => continue,
            };
            cases.push(testcase(name.to_owned(), status, None, None, String::new()));
            if cases.len() >= CASE_LIMIT {
                break;
            }
        }
    }
    for case in &mut cases {
        if case.status == TestStatus::Failed
            && let Some(detail) = details.remove(&case.id)
        {
            case.detail = detail;
        }
    }
    cases
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    event: String,
    name: Option<String>,
    exec_time: Option<f64>,
    stdout: Option<String>,
    nextest: Option<NextestData>,
}

#[derive(Deserialize)]
struct NextestData {
    #[serde(rename = "crate")]
    package: String,
    test_binary: String,
    kind: Option<String>,
}

fn json_cases(output: &str, use_nextest_metadata: bool) -> Vec<TestCase> {
    let mut suite = None;
    let mut suites = BTreeMap::new();
    let mut cases = Vec::new();
    for line in output.lines() {
        let Ok(event) = serde_json::from_str::<Event>(line) else {
            continue;
        };
        if event.kind == "suite" {
            suite = event.nextest.map(|nextest| {
                let id = format!("{}::{}", nextest.package, nextest.test_binary);
                suites.insert(id.clone(), nextest);
                id
            });
            continue;
        }
        if event.kind != "test" {
            continue;
        }
        let status = match event.event.as_str() {
            "ok" => TestStatus::Passed,
            "failed" | "timeout" => TestStatus::Failed,
            "ignored" => TestStatus::Skipped,
            _ => continue,
        };
        if let Some(name) = event.name {
            let (binary, name) = name.split_once('$').map_or_else(
                || (suite.clone(), name.as_str()),
                |(binary, name)| (Some(binary.to_owned()), name),
            );
            let name = name
                .rsplit_once('#')
                .filter(|(_, suffix)| {
                    !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
                })
                .map_or(name, |(name, _)| name);
            let mut case = testcase(
                name.to_owned(),
                status,
                event.exec_time,
                binary,
                plain_output(event.stdout.unwrap_or_default()).into_owned(),
            );
            if use_nextest_metadata && let Some(suite) = case.suite.as_deref() {
                let suite = suite
                    .split_once("@stress-")
                    .map_or(suite, |(suite, _)| suite);
                if let Some(data) = suites.get(suite)
                    && let Some(kind) = &data.kind
                {
                    case.selector = Some(TestSelector::Nextest {
                        name: name.to_owned(),
                        package: data.package.clone(),
                        binary: data.test_binary.clone(),
                        kind: kind.clone(),
                    });
                }
            }
            cases.push(case);
        }
        if cases.len() >= CASE_LIMIT {
            break;
        }
    }
    cases
}

fn doc_location(name: &str, root: &Path, cwd: &Path) -> Option<TestLocation> {
    let capture = DOCTEST.captures(name)?;
    TestLocation {
        path: PathBuf::from(capture.get(1)?.as_str()),
        line: capture.get(2)?.as_str().parse().ok()?,
    }
    .in_project(root, cwd)
}

type Sources = BTreeMap<String, Vec<(String, TestLocation)>>;

fn discover_sources(root: &Path, names: &BTreeSet<&str>) -> Sources {
    if names.is_empty() {
        return Sources::new();
    }
    let mut pending = vec![(root.to_owned(), None)];
    let mut sources = Sources::new();
    let mut bytes = 0;
    let mut seen_entries = 0;
    while let Some((directory, mut package)) = pending.pop() {
        if directory.join("Cargo.toml").is_file() {
            package = Some(directory.clone());
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            seen_entries += 1;
            if seen_entries > FILE_LIMIT || bytes >= SOURCE_BUDGET {
                return sources;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.')
                || matches!(name.as_ref(), "target" | "node_modules" | "vendor")
            {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                pending.push((path, package.clone()));
            } else if kind.is_file()
                && path.extension().is_some_and(|ext| ext == "rs")
                && let Ok(metadata) = entry.metadata()
                && metadata.len()
                    <= (crate::editor::MAX_FILE_BYTES as u64).min(SOURCE_BUDGET - bytes)
            {
                bytes += metadata.len();
                let mut text = String::new();
                if File::open(&path)
                    .and_then(|file| file.take(metadata.len()).read_to_string(&mut text))
                    .is_err()
                    || !text.contains("test")
                {
                    continue;
                }
                for marker in rust_markers(&text, &code_structure(Syntax::Rust, &text)) {
                    let name = marker.name.rsplit("::").next().unwrap_or(&marker.name);
                    if names.contains(name) {
                        let qualified = package
                            .as_deref()
                            .and_then(|package| file_module(package, &path, &marker.name))
                            .unwrap_or_else(|| marker.name.clone());
                        sources.entry(name.to_owned()).or_default().push((
                            qualified,
                            TestLocation {
                                path: path.clone(),
                                line: marker.line + 1,
                            },
                        ));
                    }
                }
            }
        }
    }
    sources
}
