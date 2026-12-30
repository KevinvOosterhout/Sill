"""Pytest hooks for Sill's test report. The regular pytest console stays enabled."""

import json
import sys
from pathlib import Path

import pytest


DIRECTORY = Path(__file__).resolve().parent
SETTINGS = json.loads((DIRECTORY / "settings.json").read_text(encoding="utf-8"))
PROJECT = Path(SETTINGS["root"])
VIRTUAL_ENV = Path(sys.prefix).resolve() if sys.prefix != sys.base_prefix else None
METADATA = __name__ + ".location"
MAX_CASE_DETAIL = 12 * 1024
MAX_REPORT_DETAIL = 4 * 1024 * 1024


@pytest.hookimpl(tryfirst=True)
def pytest_cmdline_main(config):
    if SETTINGS["debug"]:
        # A debugger needs the console of the process that executes the test.
        config.option.numprocesses = 0
        config.option.dist = "no"
        config.option.no_cov = True


@pytest.hookimpl(tryfirst=True)
def pytest_configure(config):
    if SETTINGS["selectors"]:
        # Replace Pytest's parsed collection targets. Plugin arguments and
        # options with values stay intact, even when supplied by addopts.
        config.args[:] = SETTINGS["selectors"]
        config.option.keyword = ""
        config.option.markexpr = ""
        config.option.lf = False
        config.option.stepwise = False
        config.option.stepwise_skip = False
        config.option.stepwise_reset = False
        config.option.collectonly = False
        config.option.setupplan = False
        config.option.setuponly = False

    if not hasattr(config, "workerinput"):
        config.pluginmanager.register(Report(config), __name__ + ".report")


@pytest.hookimpl(hookwrapper=True)
def pytest_runtest_makereport(item, call):
    outcome = yield
    report = outcome.get_result()
    _, line, _ = item.location
    source = location(item.path, line + 1 if line is not None else 1)
    failures = []
    if report.failed:
        crash = getattr(report.longrepr, "reprcrash", None)
        if crash is not None and is_project_file(crash.path):
            failures.append(location(crash.path, crash.lineno))
        if call.excinfo is not None:
            failures.extend(
                location(frame.path, frame.lineno + 1)
                for frame in call.excinfo.traceback
                if is_project_file(frame.path)
            )
    report.user_properties.append((METADATA, (source, failures)))


def location(path, line):
    return {"path": str(path), "line": line}


def is_project_file(path):
    try:
        path = Path(str(path)).resolve()
    except (OSError, RuntimeError):
        return False
    return PROJECT in path.parents and VIRTUAL_ENV not in path.parents


class Report:
    def __init__(self, config):
        self.config = config
        self.cases = {}
        self.detail_remaining = MAX_REPORT_DETAIL
        self.coverage = None
        self.owns_coverage = False
        self.coverage_error = None
        self.pytest_cov = None

    @pytest.hookimpl(trylast=True)
    def pytest_sessionstart(self, session):
        if not self.config.getoption("no_cov", default=False):
            self.pytest_cov = self.config.pluginmanager.get_plugin("_cov")
        if self.pytest_cov is not None:
            return
        if not SETTINGS["coverage"]:
            return
        if self.config.getoption("dist", default="no") != "no":
            self.coverage_error = "Coverage in Sill requires a pytest run without distributed workers."
            return
        try:
            from coverage import Coverage
        except ImportError:
            self.coverage_error = "Install coverage.py in the configured Python environment to view line coverage."
            return
        try:
            # Reuse an active tracer when Python was started with coverage.
            self.coverage = Coverage.current()
            if self.coverage is None:
                self.coverage = Coverage(data_file=None)
                self.coverage.start()
                self.owns_coverage = True
        except Exception as error:
            self.coverage = None
            self.coverage_error = f"Could not start coverage: {error}"

    def pytest_runtest_logreport(self, report):
        if report.outcome not in ("passed", "failed", "skipped"):
            return
        source, failures = next(
            (value for key, value in reversed(report.user_properties) if key == METADATA),
            (None, []),
        )
        _, separator, name = report.nodeid.partition("::")
        case = self.cases.get(report.nodeid)
        if case is None:
            case = self.new_case(report.nodeid, name if separator else None, source)
            self.cases[report.nodeid] = case
        case["duration"] += report.duration
        if report.failed or (
            case["status"] != "failed" and (report.skipped or report.when == "call")
        ):
            case["status"] = report.outcome
        case["failures"].extend(failures)
        if report.longrepr:
            detail = report.longrepr
            if isinstance(detail, tuple):
                path, line, message = detail
                detail = f"{path}:{line}: {message}"
            self.append_detail(case, str(detail))
        for heading, content in report.sections:
            if heading.endswith(" " + report.when) and content:
                self.append_detail(case, f"{heading}\n{content}")

    def pytest_collectreport(self, report):
        if not report.failed:
            return
        item = report.nodeid or str(self.config.rootpath)
        case = self.new_case(f"Collection: {item}", None, None, status="failed")
        crash = getattr(report.longrepr, "reprcrash", None)
        if crash is not None and is_project_file(crash.path):
            case["failures"].append(location(crash.path, crash.lineno))
        self.append_detail(case, str(report.longrepr))
        self.cases[case["id"]] = case

    @staticmethod
    def new_case(nodeid, name, source, status=None):
        return {
            "id": nodeid,
            "name": name,
            "source": source,
            "status": status,
            "duration": 0.0,
            "failures": [],
            "detail": "",
        }

    def append_detail(self, case, text):
        detail = case["detail"]
        available = min(MAX_CASE_DETAIL - len(detail), self.detail_remaining)
        if available <= 0 or not text:
            return
        addition = ("\n\n" + text if detail else text)[:available]
        case["detail"] += addition
        self.detail_remaining -= len(addition)

    @pytest.hookimpl(trylast=True)
    def pytest_sessionfinish(self, session, exitstatus):
        self.write_coverage()
        payload = {
            "cases": [case for case in self.cases.values() if case["status"] is not None],
            "coverage_error": self.coverage_error,
        }
        pending = DIRECTORY / "results.pending"
        pending.write_text(json.dumps(payload), encoding="utf-8")
        pending.replace(DIRECTORY / "results.json")

    def write_coverage(self):
        coverage = self.coverage
        if self.pytest_cov is not None:
            # pytest-cov replaces its tracer with the combined data after the run.
            coverage = getattr(getattr(self.pytest_cov, "cov_controller", None), "cov", None)
            if SETTINGS["coverage"] and coverage is None:
                self.coverage_error = "pytest-cov did not produce coverage data."
        if coverage is None:
            return
        try:
            if self.owns_coverage:
                coverage.stop()
            files = [path for path in coverage.get_data().measured_files() if is_project_file(path)]
            if not files:
                self.coverage_error = "Coverage collected no project files."
                return
            pending = DIRECTORY / "coverage.pending"
            coverage.json_report(files, outfile=str(pending), ignore_errors=True)
            pending.replace(DIRECTORY / "coverage.json")
        except Exception as error:
            self.coverage_error = f"Could not read coverage: {error}"
