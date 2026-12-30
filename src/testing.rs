use crate::runner::{RunConfig, RunKind};
use crate::test_discovery::TestMarkerKind;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
#[cfg(test)]
use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

mod cargo;
mod imported;
mod javascript;
mod lcov;
pub(crate) use imported::{import_coverage, import_junit, import_valgrind, write_coverage};
mod unittest;

const PYTEST_PLUGIN: &str = include_str!("testing_pytest.py");
pub const MAX_REPORT_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TestMode {
    Run,
    Debug,
    DebugFailure,
    Coverage,
}

impl TestMode {
    pub fn interactive(self) -> bool {
        matches!(self, Self::Debug | Self::DebugFailure)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum TestStatus {
    Passed,
    Failed,
    Skipped,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct TestLocation {
    pub path: PathBuf,
    pub line: usize,
}

#[derive(Debug)]
pub struct TestCase {
    pub id: String,
    pub suite: Option<String>,
    pub selector: Option<TestSelector>,
    pub status: TestStatus,
    pub duration: Option<f64>,
    pub source: Option<TestLocation>,
    pub failure: Option<TestLocation>,
    pub detail: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "runner", rename_all = "snake_case")]
pub enum TestSelector {
    Pytest {
        node_id: String,
    },
    Unittest {
        id: String,
    },
    UnittestSource {
        path: PathBuf,
        name: String,
    },
    Cargo {
        name: String,
        exact: bool,
    },
    Nextest {
        name: String,
        package: String,
        binary: String,
        kind: String,
    },
    JavaScript {
        path: PathBuf,
        name: String,
        suite: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TestFramework {
    Pytest,
    Unittest,
    Cargo,
    Nextest,
    CargoCoverage,
    Vitest,
    Jest,
}

#[derive(Clone, Debug)]
pub struct FileCoverage {
    pub path: PathBuf,
    pub covered: Vec<usize>,
    pub missed: Vec<usize>,
}

#[derive(Debug, Default)]
pub struct TestReport {
    pub cases: Vec<TestCase>,
    pub coverage: Vec<FileCoverage>,
    pub coverage_error: Option<String>,
}

pub struct TestRun {
    pub config: RunConfig,
    directory: tempfile::TempDir,
    cwd: PathBuf,
    framework: TestFramework,
    coverage: Option<PathBuf>,
}

impl TestRun {
    pub fn prepare(
        base: &RunConfig,
        root: &Path,
        mode: TestMode,
        selectors: &[TestSelector],
    ) -> io::Result<Self> {
        let framework = framework(base, root)
            .ok_or_else(|| io::Error::other("This test command has no structured reporter."))?;
        if mode.interactive() && framework != TestFramework::Pytest {
            return Err(io::Error::other("Debug Test currently requires pytest."));
        }
        let directory = tempfile::Builder::new().prefix("_sill_test_").tempdir()?;
        let cwd = root.join(&base.cwd);
        let mut config = base.clone();
        let coverage = match (mode, framework) {
            (TestMode::Coverage, TestFramework::CargoCoverage) => {
                Some(directory.path().join("lcov.info"))
            }
            (TestMode::Coverage, TestFramework::Vitest | TestFramework::Jest) => {
                Some(directory.path().join("coverage/lcov.info"))
            }
            (TestMode::Coverage, TestFramework::Pytest)
            | (TestMode::Run | TestMode::Debug | TestMode::DebugFailure, _) => None,
            (TestMode::Coverage, _) => {
                return Err(io::Error::other(
                    "Select a pytest, Jest, Vitest, or cargo-llvm-cov test configuration.",
                ));
            }
        };
        match framework {
            TestFramework::Pytest => {
                prepare_pytest(&mut config, root, mode, selectors, directory.path())?
            }
            TestFramework::Unittest => unittest::prepare(&mut config, directory.path(), selectors)?,
            TestFramework::Cargo | TestFramework::Nextest | TestFramework::CargoCoverage => {
                cargo::prepare(&mut config, framework, selectors, coverage.as_deref())?
            }
            TestFramework::Vitest | TestFramework::Jest => javascript::prepare(
                &mut config,
                framework,
                directory.path(),
                selectors,
                coverage.as_deref(),
            )?,
        }
        Ok(Self {
            cwd,
            config,
            directory,
            framework,
            coverage,
        })
    }

    pub fn recording_path(&self) -> Option<PathBuf> {
        matches!(
            self.framework,
            TestFramework::Cargo | TestFramework::Nextest | TestFramework::CargoCoverage
        )
        .then(|| self.directory.path().join("stdout.txt"))
    }

    pub(crate) fn deferred_python_path(&self) -> Option<&Path> {
        (!self.config.env_files.is_empty()
            && matches!(
                self.framework,
                TestFramework::Pytest | TestFramework::Unittest
            ))
        .then(|| self.directory.path())
    }

    pub fn finish(self, root: &Path) -> io::Result<TestReport> {
        let directory = self.directory.path();
        let mut report = match self.framework {
            TestFramework::Pytest => finish_pytest(directory, root, &self.cwd),
            TestFramework::Unittest => unittest::finish(directory, root, &self.cwd),
            TestFramework::Cargo | TestFramework::Nextest | TestFramework::CargoCoverage => {
                cargo::finish(directory, root, &self.cwd, self.framework)
            }
            TestFramework::Vitest | TestFramework::Jest => {
                javascript::finish(directory, root, &self.cwd)
            }
        }?;
        if let Some(coverage) = &self.coverage {
            match lcov::read(coverage, root, &self.cwd) {
                Ok(Some(files)) if !files.is_empty() => report.coverage = files,
                Ok(_) => {
                    report.coverage_error = Some(format!(
                        "No line coverage was produced. {} See Output for tool details.",
                        match self.framework {
                            TestFramework::Vitest =>
                                "Check that the configured Vitest coverage provider is installed.",
                            TestFramework::CargoCoverage =>
                                "Check that cargo-llvm-cov and the llvm-tools-preview component are installed.",
                            _ => "Check the selected configuration.",
                        }
                    ))
                }
                Err(error) => {
                    report.coverage_error = Some(format!("Couldn’t read line coverage. {error}"))
                }
            }
        }
        Ok(report)
    }
}

fn prepare_pytest(
    config: &mut RunConfig,
    root: &Path,
    mode: TestMode,
    selectors: &[TestSelector],
    directory: &Path,
) -> io::Result<()> {
    let pytest_args = pytest_argument_start(config).expect("identified pytest");
    let module = directory
        .file_name()
        .and_then(|name| name.to_str())
        .expect("ASCII test plugin name");
    fs::write(directory.join(format!("{module}.py")), PYTEST_PLUGIN)?;
    let selectors: Vec<_> = selectors
        .iter()
        .filter_map(|selector| match selector {
            TestSelector::Pytest { node_id } => Some(node_id.as_str()),
            _ => None,
        })
        .collect();
    let settings = serde_json::to_vec(&Settings {
        selectors: &selectors,
        root,
        debug: mode.interactive(),
        coverage: mode == TestMode::Coverage,
    })?;
    fs::write(directory.join("settings.json"), settings)?;

    config
        .args
        .splice(pytest_args..pytest_args, ["-p".into(), module.to_owned()]);
    if mode.interactive() {
        let stop = if mode == TestMode::DebugFailure {
            "--pdb"
        } else {
            "--trace"
        };
        let end = config.args[pytest_args..]
            .iter()
            .position(|arg| arg == "--")
            .map_or(config.args.len(), |index| pytest_args + index);
        config.args.splice(end..end, [stop.into(), "-s".into()]);
    }
    prepend_python_path(config, directory)
}

fn prepend_python_path(config: &mut RunConfig, directory: &Path) -> io::Result<()> {
    if config.env_files.is_empty() {
        crate::runner::prepend_python_path(&mut config.env, directory, config.inherit_env)
    } else {
        Ok(())
    }
}

fn finish_pytest(directory: &Path, root: &Path, cwd: &Path) -> io::Result<TestReport> {
    let raw: RawReport = read_report(&directory.join("results.json"))?.unwrap_or_default();
    let cases = raw
        .cases
        .into_iter()
        .map(|case| {
            let source = case.source.and_then(|source| source.in_project(root, cwd));
            let failure = case
                .failures
                .into_iter()
                .rev()
                .find_map(|location| location.in_project(root, cwd));
            let selector = source
                .as_ref()
                .zip(case.name)
                .and_then(|(source, name)| pytest_selector(&source.path, &name));
            TestCase {
                id: case.id,
                suite: None,
                selector,
                status: case.status,
                duration: Some(case.duration),
                source,
                failure,
                detail: case.detail,
            }
        })
        .collect();
    let coverage: CoverageReport =
        read_report(&directory.join("coverage.json"))?.unwrap_or_default();
    let mut coverage: Vec<_> = coverage
        .files
        .into_iter()
        .filter_map(|(path, lines)| {
            let excluded = sorted_lines(lines.excluded_lines);
            let mut covered = sorted_lines(lines.executed_lines);
            covered.retain(|line| excluded.binary_search(line).is_err());
            Some(FileCoverage {
                path: project_file(root, cwd, &path)?,
                covered,
                missed: sorted_lines(lines.missing_lines),
            })
        })
        .collect();
    coverage.sort_unstable_by(|left, right| left.path.cmp(&right.path));
    Ok(TestReport {
        cases,
        coverage,
        coverage_error: raw.coverage_error,
    })
}

pub fn supports_pytest(config: &RunConfig) -> bool {
    pytest_argument_start(config).is_some()
}

pub fn test_selector(
    root: &Path,
    config: &RunConfig,
    path: &Path,
    name: &str,
    suite: Option<&str>,
) -> Option<TestSelector> {
    let path = project_file(root, root, path)?;
    match framework(config, root)? {
        TestFramework::Pytest => pytest_selector(&path, name),
        TestFramework::Unittest => Some(TestSelector::UnittestSource {
            path,
            name: name.replace("::", "."),
        }),
        TestFramework::Cargo | TestFramework::Nextest | TestFramework::CargoCoverage => {
            Some(cargo::source_selector(root, &path, name))
        }
        TestFramework::Vitest | TestFramework::Jest => Some(TestSelector::JavaScript {
            path,
            name: name.to_owned(),
            suite: suite.map(str::to_owned),
        }),
    }
}

fn pytest_selector(path: &Path, name: &str) -> Option<TestSelector> {
    let path = path.to_str()?;
    (!name.is_empty() && !path.contains("::")).then(|| TestSelector::Pytest {
        node_id: format!("{path}::{name}"),
    })
}

fn pytest_argument_start(config: &RunConfig) -> Option<usize> {
    if config.kind != RunKind::Test {
        return None;
    }
    let (executable, offset) = python_command(config)?;
    if matches!(executable, "pytest" | "py.test")
        || executable
            .strip_prefix("pytest-")
            .is_some_and(version_suffix)
    {
        return Some(offset);
    }
    python_module_start(config, "pytest")
}

fn python_command(config: &RunConfig) -> Option<(&str, usize)> {
    let executable = program(config)?;
    if executable != "uv" {
        return Some((executable, 0));
    }
    let mut args = config.args.iter().enumerate();
    if args.next()?.1 != "run" {
        return None;
    }
    while let Some((index, arg)) = args.next() {
        let (option, value) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(key, value)| (key, Some(value)));
        match option {
            "--" => {
                let (index, executable) = args.next()?;
                return Some((program_name(executable)?, index + 1));
            }
            "--package"
            | "--group"
            | "--no-group"
            | "--only-group"
            | "--python"
            | "-p"
            | "--extra"
            | "--with"
            | "--with-editable"
            | "--with-requirements"
            | "--env-file" => {
                if value.is_none() {
                    args.next()?;
                }
            }
            "--locked"
            | "--frozen"
            | "--no-sync"
            | "--inexact"
            | "--active"
            | "--offline"
            | "--dev"
            | "--no-dev"
            | "--all-groups"
            | "--all-packages"
            | "--all-extras"
            | "--no-default-groups"
            | "--no-env-file"
            | "--no-project"
            | "--no-progress"
            | "--quiet"
            | "-q"
            | "--verbose"
            | "-v" => {}
            _ if arg.starts_with('-') => return None,
            _ => return Some((program_name(arg)?, index + 1)),
        }
    }
    None
}

fn python_module_start(config: &RunConfig, module: &str) -> Option<usize> {
    let (program, offset) = python_command(config)?;
    if !["python", "pypy"].iter().any(|prefix| {
        program == *prefix || program.strip_prefix(prefix).is_some_and(version_suffix)
    }) {
        return None;
    }

    let mut args = config.args.iter().enumerate().skip(offset);
    while let Some((index, arg)) = args.next() {
        if arg == "-m" {
            return (args.next()?.1 == module).then_some(index + 2);
        }
        if arg == "-W" || arg == "-X" {
            args.next()?;
        } else if arg == "-"
            || arg == "--"
            || !arg.starts_with('-')
            || arg.starts_with("-c")
            || arg
                .strip_prefix('-')
                .is_some_and(|flags| !flags.starts_with(['W', 'X']) && flags.contains(['E', 'I']))
        {
            return None;
        }
    }
    None
}

fn program(config: &RunConfig) -> Option<&str> {
    program_name(&config.program)
}

fn program_name(program: &str) -> Option<&str> {
    let name = Path::new(program).file_name()?.to_str()?;
    Some(name.strip_suffix(".exe").unwrap_or(name))
}

pub fn framework(config: &RunConfig, root: &Path) -> Option<TestFramework> {
    if config.kind != RunKind::Test {
        return None;
    }
    direct_framework(config).or_else(|| javascript::script_framework(config, root))
}

fn direct_framework(config: &RunConfig) -> Option<TestFramework> {
    let framework = match program(config)? {
        "cargo" | "cargo-nextest" | "cargo-llvm-cov" => cargo::framework(config)?,
        _ if supports_pytest(config) => TestFramework::Pytest,
        _ if python_module_start(config, "unittest").is_some() => TestFramework::Unittest,
        _ => javascript::direct_framework(config)?,
    };
    Some(framework)
}

impl TestFramework {
    pub fn supports_marker(self, kind: TestMarkerKind, debug: bool) -> bool {
        if debug && self != Self::Pytest {
            return false;
        }
        match kind {
            TestMarkerKind::Pytest => self == Self::Pytest,
            TestMarkerKind::Unittest => self == Self::Unittest,
            TestMarkerKind::Python => matches!(self, Self::Pytest | Self::Unittest),
            TestMarkerKind::Rust => {
                matches!(self, Self::Cargo | Self::Nextest | Self::CargoCoverage)
            }
            TestMarkerKind::JavaScript => matches!(self, Self::Vitest | Self::Jest),
        }
    }
}

pub fn supports_rust(config: &RunConfig) -> bool {
    config.kind == RunKind::Test
        && matches!(
            direct_framework(config),
            Some(TestFramework::Cargo | TestFramework::Nextest | TestFramework::CargoCoverage)
        )
}

pub fn supports_javascript(config: &RunConfig) -> bool {
    config.kind == RunKind::Test
        && (matches!(
            direct_framework(config),
            Some(TestFramework::Vitest | TestFramework::Jest)
        ) || javascript::script_name(config).is_some())
}

pub fn supports_unittest(config: &RunConfig) -> bool {
    config.kind == RunKind::Test && python_module_start(config, "unittest").is_some()
}

pub fn supports_coverage(config: &RunConfig) -> bool {
    supports_pytest(config)
        || supports_javascript(config)
        || matches!(direct_framework(config), Some(TestFramework::CargoCoverage))
}

fn version_suffix(suffix: &str) -> bool {
    suffix.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && suffix
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == 't')
}

fn project_file(root: &Path, cwd: &Path, path: &Path) -> Option<PathBuf> {
    let path = cwd.join(path).canonicalize().ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

impl TestLocation {
    fn in_project(self, root: &Path, cwd: &Path) -> Option<Self> {
        if self.line == 0 {
            return None;
        }
        Some(Self {
            path: project_file(root, cwd, &self.path)?,
            line: self.line,
        })
    }
}

fn sorted_lines(mut lines: Vec<usize>) -> Vec<usize> {
    lines.retain(|line| *line > 0);
    lines.sort_unstable();
    lines.dedup();
    lines
}

fn read_report<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_REPORT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_REPORT_BYTES {
        return Err(io::Error::other("The test report exceeds 32 MiB."));
    }
    Ok(Some(serde_json::from_slice(&bytes)?))
}

#[derive(Serialize)]
struct Settings<'a> {
    selectors: &'a [&'a str],
    root: &'a Path,
    debug: bool,
    coverage: bool,
}

#[derive(Default, Deserialize)]
struct RawReport {
    cases: Vec<RawCase>,
    coverage_error: Option<String>,
}

#[derive(Deserialize)]
struct RawCase {
    id: String,
    name: Option<String>,
    status: TestStatus,
    duration: f64,
    source: Option<TestLocation>,
    failures: Vec<TestLocation>,
    detail: String,
}

#[derive(Default, Deserialize)]
struct CoverageReport {
    files: BTreeMap<PathBuf, CoverageLines>,
}

#[derive(Deserialize)]
struct CoverageLines {
    executed_lines: Vec<usize>,
    missing_lines: Vec<usize>,
    #[serde(default)]
    excluded_lines: Vec<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{Runner, TaskState};
    use std::io::Write;
    use std::process::{Command, Output, Stdio};
    use std::time::{Duration, Instant};

    fn config(program: &str, args: &[&str]) -> RunConfig {
        RunConfig {
            name: "Fixture pytest".into(),
            program: program.into(),
            kind: RunKind::Test,
            args: args.iter().map(|arg| (*arg).into()).collect(),
            cwd: PathBuf::from("tests"),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: true,
        }
    }

    #[test]
    fn locates_pytest_after_uv_workspace_options() {
        let base = config(
            "uv",
            &[
                "run",
                "--package",
                "member",
                "--no-sync",
                "--",
                "python3",
                "-m",
                "pytest",
                "-q",
            ],
        );
        let prepared =
            TestRun::prepare(&base, Path::new("."), TestMode::DebugFailure, &[]).unwrap();
        assert_eq!(&prepared.config.args[..8], &base.args[..8]);
        assert_eq!(prepared.config.args[8], "-p");
        assert_eq!(&prepared.config.args[10..], ["-q", "--pdb", "-s"]);
        assert!(!supports_pytest(&config(
            "uv",
            &["run", "main.py", "pytest"]
        )));
    }

    #[test]
    fn recognizes_direct_pytest_and_preserves_existing_command_settings() {
        let mut base = config(
            ".venv/bin/python3.13",
            &["-u", "-m", "pytest", "-q", "--", "test_example.py"],
        );
        base.env.insert("PYTHONPATH".into(), "modules".into());
        base.env.insert("EXAMPLE_SETTING".into(), "value".into());
        let run = TestRun::prepare(&base, Path::new("."), TestMode::Debug, &[]).unwrap();
        assert_eq!(run.config.program, base.program);
        assert_eq!(run.config.cwd, base.cwd);
        assert_eq!(&run.config.args[..4], ["-u", "-m", "pytest", "-p"]);
        assert_eq!(
            &run.config.args[5..],
            ["-q", "--trace", "-s", "--", "test_example.py"]
        );
        assert_eq!(run.config.env["EXAMPLE_SETTING"], "value");
        let paths: Vec<_> = env::split_paths(&run.config.env["PYTHONPATH"]).collect();
        assert_eq!(paths, [run.directory.path(), Path::new("modules")]);
        assert!(run.finish(Path::new(".")).unwrap().cases.is_empty());
        assert!(supports_pytest(&config("/opt/bin/pytest", &["-q"])));
        assert!(!supports_pytest(&config("python", &["-I", "-m", "pytest"])));
        assert!(!supports_pytest(&config(
            "python",
            &["wrapper.py", "-m", "pytest"]
        )));
        assert!(supports_pytest(&config("uv", &["run", "pytest"])));
    }

    fn execute(run: &TestRun, input: Option<&str>) -> Output {
        let mut command = Command::new(&run.config.program);
        command
            .args(&run.config.args)
            .envs(&run.config.env)
            .current_dir(&run.cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(input) = input {
            let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            child.wait_with_output().unwrap()
        } else {
            command.output().unwrap()
        }
    }

    #[test]
    fn cargo_runs_reports_and_reruns_only_the_failed_tests() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"sill-test-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        let file = root.join("src/lib.rs");
        fs::write(
            &file,
            concat!(
                "#[cfg(test)]\nmod tests {\n",
                "    #[test]\n    fn fails() { assert_eq!(1, 2); }\n",
                "    #[test]\n    fn also_fails() { panic!(\"\\x1b[31mfixture\\x1b[0m\"); }\n",
                "    #[test]\n    fn passes() {}\n",
                "    #[test]\n    #[ignore]\n    fn skipped() {}\n}\n",
            ),
        )
        .unwrap();
        let base = RunConfig {
            cwd: PathBuf::new(),
            ..config(env!("CARGO"), &["test", "--offline"])
        };
        let run = TestRun::prepare(&base, &root, TestMode::Run, &[]).unwrap();
        let mut runner = Runner::for_output();
        runner
            .start_recording(
                &root,
                &run.config,
                &run.recording_path().unwrap(),
                MAX_REPORT_BYTES + 1,
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while runner.is_running() && Instant::now() < deadline {
            runner.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(runner.state(), TaskState::Failed, "{}", runner.output());
        let report = run.finish(&root).unwrap();
        assert_eq!(report.cases.len(), 4, "{}", runner.output());
        let colored_failure = report
            .cases
            .iter()
            .find(|case| case.id == "tests::also_fails")
            .unwrap();
        assert!(colored_failure.detail.contains("fixture"));
        assert!(!colored_failure.detail.contains('\x1b'));
        let first = report
            .cases
            .iter()
            .find(|case| case.id == "tests::fails")
            .unwrap();
        assert_eq!(
            first.source,
            Some(TestLocation {
                path: file.clone(),
                line: 4
            })
        );
        assert_eq!(
            first.failure,
            Some(TestLocation {
                path: file,
                line: 4
            })
        );
        let selectors: Vec<_> = report
            .cases
            .into_iter()
            .filter(|case| case.status == TestStatus::Failed)
            .filter_map(|case| case.selector)
            .collect();
        let selected = TestRun::prepare(&base, &root, TestMode::Run, &selectors).unwrap();
        let result = execute(&selected, None);
        fs::write(selected.recording_path().unwrap(), result.stdout).unwrap();
        let retry = selected.finish(&root).unwrap();
        assert_eq!(retry.cases.len(), 2);
        assert!(
            retry
                .cases
                .iter()
                .all(|case| case.status == TestStatus::Failed)
        );
    }

    #[test]
    #[ignore = "requires SILL_TEST_PYTHON with Python 3"]
    fn unittest_reports_failures_and_runs_from_the_gutter_selector() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let tests = root.join("tests");
        fs::create_dir(&tests).unwrap();
        let file = tests.join("test_example.py");
        fs::write(
            &file,
            concat!(
                "import unittest\n",
                "class Arithmetic(unittest.TestCase):\n",
                "    def test_bad(self):\n",
                "        self.assertEqual(0, 1)\n",
                "    def test_ok(self):\n",
                "        self.assertEqual(1, 1)\n",
                "    @unittest.skip('fixture')\n",
                "    def test_skip(self):\n",
                "        pass\n",
            ),
        )
        .unwrap();
        let python = env::var("SILL_TEST_PYTHON").expect("path to Python 3");
        let base = config(&python, &["-u", "-m", "unittest", "discover"]);
        let run = TestRun::prepare(&base, &root, TestMode::Run, &[]).unwrap();
        let output = execute(&run, None);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let report = run.finish(&root).unwrap();
        assert_eq!(report.cases.len(), 3);
        let failure = &report.cases[0];
        assert_eq!(failure.status, TestStatus::Failed);
        assert_eq!(
            failure.source.as_ref().map(|location| location.line),
            Some(3)
        );
        assert_eq!(
            failure.failure.as_ref().map(|location| location.line),
            Some(4)
        );
        assert_eq!(report.cases[2].status, TestStatus::Skipped);

        let failed_case = failure.selector.clone().unwrap();
        let rerun = TestRun::prepare(&base, &root, TestMode::Run, &[failed_case]).unwrap();
        assert_eq!(execute(&rerun, None).status.code(), Some(1));
        assert_eq!(rerun.finish(&root).unwrap().cases.len(), 1);
        let gutter = test_selector(&root, &base, &file, "Arithmetic::test_ok", None).unwrap();
        let selected = TestRun::prepare(&base, &root, TestMode::Run, &[gutter]).unwrap();
        let output = execute(&selected, None);
        assert!(output.status.success(), "{output:?}");
        let report = selected.finish(&root).unwrap();
        assert_eq!(report.cases.len(), 1);
        assert_eq!(report.cases[0].status, TestStatus::Passed);
    }

    #[test]
    fn nextest_reports_binary_names_failure_locations_and_retry_selectors() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        fs::create_dir(root.join("tests")).unwrap();
        let path = root.join("tests/lib.rs");
        fs::write(&path, "#[test]\nfn breaks() { panic!(\"fixture\") }\n").unwrap();
        let base = config("cargo", &["+stable", "nextest", "run"]);
        let run = TestRun::prepare(&base, &root, TestMode::Run, &[]).unwrap();
        assert!(
            run.config
                .args
                .iter()
                .any(|arg| arg == "--message-format=libtest-json-plus")
        );
        let event = serde_json::json!({
            "type": "test", "event": "failed", "name": "sample::suite$breaks#2",
            "exec_time": 0.1, "stdout": format!("panicked at {}:2:15:\nfixture", path.display()),
        });
        fs::write(run.recording_path().unwrap(), format!("{event}\n")).unwrap();
        let report = run.finish(&root).unwrap();
        let case = &report.cases[0];
        assert_eq!(case.id, "breaks");
        assert_eq!(case.suite.as_deref(), Some("sample::suite"));
        assert_eq!(case.failure, Some(TestLocation { path, line: 2 }));
        let selected = TestRun::prepare(
            &base,
            &root,
            TestMode::Run,
            &[case.selector.clone().unwrap()],
        )
        .unwrap();
        assert!(
            selected
                .config
                .args
                .ends_with(&["--".into(), "--exact".into(), "breaks".into()])
        );
    }

    #[test]
    #[ignore = "requires cargo-nextest on PATH"]
    fn real_nextest_reruns_only_the_failed_binary_when_test_names_match() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::create_dir(root.join("tests")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"sill-nextest-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        let lib = root.join("src/lib.rs");
        let integration = root.join("tests/integration.rs");
        fs::write(&lib, "pub fn value() -> u32 { 4 }\n#[cfg(test)] mod names { #[test] fn duplicate() { assert_eq!(super::value(), 8); } }\n").unwrap();
        fs::write(&integration, "mod names { #[test] fn duplicate() { assert_eq!(sill_nextest_fixture::value(), 4); } }\n").unwrap();
        let base = RunConfig {
            cwd: PathBuf::new(),
            ..config(
                env!("CARGO"),
                &[
                    "nextest",
                    "run",
                    "--offline",
                    "--no-fail-fast",
                    "-E",
                    "test(=names::duplicate)",
                ],
            )
        };
        let run = TestRun::prepare(&base, &root, TestMode::Run, &[]).unwrap();
        let output = execute(&run, None);
        assert!(!output.status.success(), "{output:?}");
        let record = String::from_utf8_lossy(&output.stdout);
        assert!(
            record.contains("sill-nextest-fixture::integration$names::duplicate"),
            "{output:?}"
        );
        fs::write(run.recording_path().unwrap(), &output.stdout).unwrap();
        let report = run.finish(&root).unwrap();
        assert_eq!(report.cases.len(), 2, "{output:?}");
        let failed = report
            .cases
            .iter()
            .find(|case| case.status == TestStatus::Failed)
            .unwrap();
        let passed = report
            .cases
            .iter()
            .find(|case| case.status == TestStatus::Passed)
            .unwrap();
        assert_eq!(
            failed.source,
            Some(TestLocation {
                path: lib.clone(),
                line: 2
            })
        );
        assert_eq!(failed.failure, failed.source);
        assert_eq!(
            passed.source,
            Some(TestLocation {
                path: integration,
                line: 1
            })
        );
        let rerun = TestRun::prepare(
            &base,
            &root,
            TestMode::Run,
            &[failed.selector.clone().unwrap()],
        )
        .unwrap();
        let output = execute(&rerun, None);
        assert!(!output.status.success(), "{output:?}");
        fs::write(rerun.recording_path().unwrap(), &output.stdout).unwrap();
        let report = rerun.finish(&root).unwrap();
        assert_eq!(report.cases.len(), 1, "{output:?}");
        assert_eq!(report.cases[0].status, TestStatus::Failed);
        assert_eq!(
            report.cases[0]
                .source
                .as_ref()
                .map(|location| &location.path),
            Some(&lib)
        );
    }

    #[test]
    fn javascript_reports_preserve_package_script_and_rerun_with_exact_name() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let cwd = root.join("tests");
        fs::create_dir(&cwd).unwrap();
        let file = cwd.join("source.test.ts");
        fs::write(
            &file,
            concat!(
                "describe('values', () => {\n",
                "  test('compare (edge)', () => { throw new Error('bad'); });\n",
                "});\n",
            ),
        )
        .unwrap();
        fs::write(
            cwd.join("package.json"),
            r#"{"scripts":{"test":"vitest run"}}"#,
        )
        .unwrap();
        let base = config("npm", &["run", "test"]);
        let run = TestRun::prepare(&base, &root, TestMode::Run, &[]).unwrap();
        assert_eq!(&run.config.args[..3], ["run", "test", "--"]);
        let report = serde_json::json!({"testResults": [{
            "name": file,
            "assertionResults": [{
                "title": "compare (edge)",
                "fullName": "source.test.ts values compare (edge)",
                "ancestorTitles": ["source.test.ts", "values"],
                "status": "failed",
                "duration": 120,
                "failureMessages": [format!("Error: bad\n  at callback ({}:2:11)", file.display())],
            }],
        }]});
        fs::write(
            run.directory.path().join("results.json"),
            serde_json::to_vec(&report).unwrap(),
        )
        .unwrap();
        let report = run.finish(&root).unwrap();
        let case = &report.cases[0];
        assert_eq!(case.status, TestStatus::Failed);
        assert_eq!(
            case.source,
            Some(TestLocation {
                path: file.clone(),
                line: 2
            })
        );
        assert_eq!(case.failure, case.source);
        let args = &[case.selector.clone().unwrap()];
        let vitest = TestRun::prepare(&base, &root, TestMode::Run, args).unwrap();
        assert!(
            vitest
                .config
                .args
                .iter()
                .any(|arg| arg.contains(r"values > compare \(edge\)")
                    && arg.contains(r"source\.test\.ts values compare \(edge\)"))
        );
        assert_eq!(vitest.config.args.last().map(String::as_str), file.to_str());
        let jest = TestRun::prepare(&config("jest", &[]), &root, TestMode::Run, args).unwrap();
        assert!(jest.config.args.iter().any(|arg| arg == "--runTestsByPath"));
        assert!(
            jest.config
                .args
                .iter()
                .any(|arg| arg == "--testLocationInResults")
        );
    }

    #[test]
    #[ignore = "requires a Python interpreter with pytest installed"]
    fn real_pytest_pauses_at_the_failed_assertion() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?;
        fs::write(
            root.join("test_failure.py"),
            "def test_fail():\n    value = 42\n    assert value == 0\n",
        )?;
        let python = env::var("SILL_PYTEST_PYTHON").unwrap_or_else(|_| "python3".into());
        let mut base = config(&python, &["-m", "pytest", "-q"]);
        base.cwd = PathBuf::from(".");
        let run = TestRun::prepare(&base, &root, TestMode::DebugFailure, &[])?;
        let mut runner = crate::runner::Runner::default();
        runner.start_interactive(&root, &run.config)?;
        let end = std::time::Instant::now() + std::time::Duration::from_secs(12);
        let mut evaluated = false;
        while runner.is_running() && std::time::Instant::now() < end {
            runner.poll();
            if !evaluated && runner.output().contains("(Pdb)") {
                runner.send_line("p value")?;
                runner.send_line("continue")?;
                evaluated = true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!runner.is_running(), "{}", runner.output());
        assert!(
            evaluated
                && runner
                    .output()
                    .lines()
                    .any(|line| line.trim_end().ends_with("42")),
            "{}",
            runner.output()
        );
        assert_eq!(run.finish(&root)?.cases[0].status, TestStatus::Failed);
        Ok(())
    }

    #[test]
    fn coverage_configurations_ingest_only_project_lines_and_merge_duplicate_records() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let inside = project.join("source");
        fs::write(&inside, "one\ntwo\nthree\n").unwrap();
        let outside = root.join("unrelated");
        fs::write(&outside, "one").unwrap();
        fs::write(
            project.join("package.json"),
            r#"{"scripts":{"test":"vitest run"}}"#,
        )
        .unwrap();
        for (program, args, flag) in [
            ("npm", &["run", "test"][..], "--coverage.reporter=lcovonly"),
            ("jest", &[][..], "--coverageReporters=lcovonly"),
            (
                "cargo",
                &["llvm-cov", "--html", "--workspace"][..],
                "--lcov",
            ),
        ] {
            let base = RunConfig {
                cwd: PathBuf::new(),
                ..config(program, args)
            };
            let run = TestRun::prepare(&base, &project, TestMode::Coverage, &[]).unwrap();
            assert!(run.config.args.iter().any(|arg| arg == flag));
            assert!(!run.config.args.iter().any(|arg| arg == "--html"));
            let artifact = run.coverage.as_deref().unwrap();
            fs::create_dir_all(artifact.parent().unwrap()).unwrap();
            fs::write(
                artifact,
                format!(
                    "SF:source\nDA:1,0\nDA:2,0\nend_of_record\nSF:{}\nDA:1,2\nDA:3,1\nend_of_record\nSF:{}\nDA:1,1\nend_of_record\n",
                    inside.display(), outside.display()
                ),
            ).unwrap();
            let result = run.finish(&project).unwrap();
            assert!(result.coverage_error.is_none());
            assert_eq!(result.coverage.len(), 1);
            assert_eq!(result.coverage[0].path, inside);
            assert_eq!(result.coverage[0].covered, [1, 3]);
            assert_eq!(result.coverage[0].missed, [2]);
        }
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "requires SILL_TEST_NODE_MODULES with Jest, Vitest, and @vitest/coverage-v8"]
    fn real_jest_and_vitest_navigate_rerun_and_report_coverage() {
        let modules = PathBuf::from(
            env::var_os("SILL_TEST_NODE_MODULES").expect("absolute path to node_modules"),
        )
        .canonicalize()
        .unwrap();
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        std::os::unix::fs::symlink(&modules, root.join("node_modules")).unwrap();
        fs::write(
            root.join("package.json"),
            r#"{"scripts":{"test:jest":"jest --ci --runInBand","test:vitest":"vitest run --globals"}}"#,
        ).unwrap();
        let test_file = root.join("math.test.js");
        for (script, source_file, export, import) in [
            (
                "test:jest",
                "math.cjs",
                "module.exports = { actual, unused };",
                "const { actual } = require('./math.cjs');",
            ),
            (
                "test:vitest",
                "math.mjs",
                "export { actual, unused };",
                "import { actual } from './math.mjs';",
            ),
        ] {
            let source = root.join(source_file);
            fs::write(
                &source,
                format!("function actual() {{\n  return 2;\n}}\nfunction unused() {{\n  return 8;\n}}\n{export}\n"),
            ).unwrap();
            let test = format!(
                concat!(
                    "{import}\n",
                    "describe('arithmetic', () => {{\n",
                    "  test('result (edge)', () => expect(actual()).toBe(5));\n",
                    "  test('normal case', () => expect(actual()).toBe(2));\n",
                    "}});\n"
                ),
                import = import
            );
            fs::write(&test_file, &test).unwrap();
            let base = RunConfig {
                cwd: PathBuf::new(),
                ..config("npm", &["run", script])
            };
            let run = TestRun::prepare(&base, &root, TestMode::Coverage, &[]).unwrap();
            let output = execute(&run, None);
            assert_eq!(output.status.code(), Some(1), "{script}: {output:?}");
            let artifact = run.directory.path().join("results.json");
            let raw = fs::read_to_string(&artifact)
                .unwrap_or_else(|error| panic!("{script}: {error}. {output:?}"));
            assert!(raw.contains("result (edge)"));
            let report = run.finish(&root).unwrap();
            assert_eq!(report.cases.len(), 2, "{script}: {output:?}");
            let failure = report
                .cases
                .iter()
                .find(|case| case.status == TestStatus::Failed)
                .unwrap();
            assert_eq!(
                failure.source,
                Some(TestLocation {
                    path: test_file.clone(),
                    line: 3
                }),
                "{script}"
            );
            assert_eq!(failure.failure, failure.source, "{script}");
            assert!(
                report.coverage_error.is_none(),
                "{script}: {:?} {output:?}",
                report.coverage_error
            );
            let coverage = report
                .coverage
                .iter()
                .find(|file| file.path == source)
                .unwrap_or_else(|| panic!("{script}: {:?} {output:?}", report.coverage));
            assert!(coverage.covered.contains(&2), "{script}: {coverage:?}");
            assert!(coverage.missed.contains(&5), "{script}: {coverage:?}");

            let failed_selector = failure.selector.clone().unwrap();
            let markers = crate::test_discovery::javascript_markers(
                &test,
                &crate::editing::code_structure(crate::editor::Syntax::JavaScript, &test),
            );
            let marker = &markers[0];
            let gutter_selector = test_selector(
                &root,
                &base,
                &test_file,
                &marker.name,
                marker.suite.as_deref(),
            )
            .unwrap();
            assert_eq!(failed_selector, gutter_selector, "{script}");
            let retry = TestRun::prepare(&base, &root, TestMode::Run, &[failed_selector]).unwrap();
            let output = execute(&retry, None);
            assert_eq!(output.status.code(), Some(1), "{script}: {output:?}");
            let retry = retry.finish(&root).unwrap();
            let executed: Vec<_> = retry
                .cases
                .iter()
                .filter(|case| case.status != TestStatus::Skipped)
                .collect();
            assert_eq!(executed.len(), 1, "{script}: {output:?}");
            assert_eq!(executed[0].id, failure.id, "{script}");
        }
    }

    #[test]
    #[ignore = "requires SILL_PYTEST_PYTHON with pytest and coverage.py installed"]
    fn pytest_reports_failures_reruns_parameters_and_steps_in_the_debugger() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let tests = root.join("tests");
        fs::create_dir(&tests).unwrap();
        fs::write(root.join("pytest.ini"), "[pytest]\n").unwrap();
        fs::write(
            tests.join("application.py"),
            concat!(
                "def compare(actual):\n    assert actual == 1\n\n",
                "def uncovered():\n    return 'unused'\n\n",
                "excluded = 1  # pragma: no cover\n",
            ),
        )
        .unwrap();
        let test_file = tests.join("test_example.py");
        fs::write(
            &test_file,
            concat!(
                "import pytest\nfrom application import compare\n",
                "class TestExample:\n",
                "    @pytest.mark.parametrize('actual', [0, 1])\n",
                "    def test_compare(self, actual):\n        compare(actual)\n",
                "def test_skipped():\n    pytest.skip('no fixture')\n",
            ),
        )
        .unwrap();
        let python =
            env::var("SILL_PYTEST_PYTHON").expect("path to Python with pytest and coverage");
        let base = config(&python, &["-m", "pytest", "-q", "test_example.py"]);

        let run = TestRun::prepare(&base, &root, TestMode::Coverage, &[]).unwrap();
        let result = execute(&run, None);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        let report = run.finish(&root).unwrap();
        assert_eq!(report.cases.len(), 3);
        assert_eq!(report.cases[2].status, TestStatus::Skipped);
        let failure = &report.cases[0];
        assert_eq!(failure.status, TestStatus::Failed);
        assert_eq!(
            failure.failure,
            Some(TestLocation {
                path: tests.join("application.py"),
                line: 2,
            })
        );
        assert_eq!(report.coverage_error, None);
        let application = report
            .coverage
            .iter()
            .find(|file| file.path.ends_with("application.py"))
            .unwrap();
        assert!(application.covered.contains(&2));
        assert!(application.missed.contains(&5));
        assert!(!application.covered.contains(&7));

        let target = failure.selector.clone().unwrap();
        assert!(
            matches!(&target, TestSelector::Pytest { node_id } if node_id.ends_with("test_example.py::TestExample::test_compare[0]"))
        );
        let run = TestRun::prepare(&base, &root, TestMode::Run, &[target]).unwrap();
        assert_eq!(execute(&run, None).status.code(), Some(1));
        let retry = run.finish(&root).unwrap();
        assert_eq!(retry.cases.len(), 1);
        assert_eq!(retry.cases[0].id, failure.id);

        let passing = report.cases[1].selector.clone().unwrap();
        let run = TestRun::prepare(&base, &root, TestMode::Debug, &[passing]).unwrap();
        let result = execute(&run, Some("next\ncontinue\n"));
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("(Pdb)"));
        let debugged = run.finish(&root).unwrap();
        assert_eq!(debugged.cases.len(), 1);
        assert_eq!(debugged.cases[0].status, TestStatus::Passed);
    }
}
