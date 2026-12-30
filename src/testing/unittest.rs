use super::{
    RawReport, RunConfig, TestCase, TestReport, TestSelector, prepend_python_path,
    python_module_start, read_report,
};
use std::{fs, io, path::Path};

const REPORTER: &str = include_str!("unittest_reporter.py");

pub(super) fn prepare(
    config: &mut RunConfig,
    directory: &Path,
    selectors: &[TestSelector],
) -> io::Result<()> {
    let args = python_module_start(config, "unittest").expect("identified unittest");
    let module = directory
        .file_name()
        .and_then(|name| name.to_str())
        .expect("ASCII reporter name");
    fs::write(directory.join(format!("{module}.py")), REPORTER)?;
    fs::write(
        directory.join("settings.json"),
        serde_json::to_vec(selectors)?,
    )?;
    config.args[args - 1] = module.to_owned();
    prepend_python_path(config, directory)
}

pub(super) fn finish(directory: &Path, root: &Path, cwd: &Path) -> io::Result<TestReport> {
    let report: RawReport = read_report(&directory.join("results.json"))?.unwrap_or_default();
    let cases = report
        .cases
        .into_iter()
        .map(|case| TestCase {
            selector: Some(TestSelector::Unittest {
                id: case.id.clone(),
            }),
            suite: case.id.rsplit_once('.').map(|(suite, _)| suite.to_owned()),
            id: case.id,
            status: case.status,
            duration: Some(case.duration),
            source: case.source.and_then(|source| source.in_project(root, cwd)),
            failure: case
                .failures
                .into_iter()
                .rev()
                .find_map(|location| location.in_project(root, cwd)),
            detail: case.detail,
        })
        .collect();
    Ok(TestReport {
        cases,
        ..Default::default()
    })
}
