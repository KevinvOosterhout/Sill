"""Runs the configured unittest command and records individual cases."""

import inspect
import json
import os
from pathlib import Path
import sys
import time
import traceback
import unittest


DIRECTORY = Path(__file__).parent
MAX_CASES = 10000
MAX_DETAIL = 2048
SELECTORS = json.loads((DIRECTORY / "settings.json").read_text(encoding="utf-8"))
CASES = []


def declaration(test):
    method = getattr(test, getattr(test, "_testMethodName", ""), None)
    if method is None:
        return None
    try:
        original = inspect.unwrap(method)
        path = inspect.getsourcefile(original)
        _, line = inspect.getsourcelines(original)
    except (OSError, TypeError, ValueError):
        return None
    return {"path": os.path.realpath(path), "line": line} if path else None


class Result(unittest.TextTestResult):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.started = {}
        self.subtests = set()

    def startTest(self, test):
        self.started[test] = time.monotonic()
        super().startTest(test)

    def stopTest(self, test):
        self.started.pop(test, None)
        self.subtests.discard(test)
        super().stopTest(test)

    def record(self, test, status, detail="", failure=None):
        if len(CASES) >= MAX_CASES:
            return
        failures = []
        if failure is not None:
            failures = [
                {"path": frame.filename, "line": frame.lineno}
                for frame in traceback.extract_tb(failure[2])[-32:]
            ]
            detail = self._exc_info_to_string(failure, test)
        start = self.started.pop(test, None)
        CASES.append({
            "id": test.id(),
            "status": status,
            "duration": 0.0 if start is None else time.monotonic() - start,
            "source": declaration(test),
            "failures": failures,
            "detail": detail[-MAX_DETAIL:],
        })

    def addSuccess(self, test):
        super().addSuccess(test)
        self.record(test, "passed")

    def addFailure(self, test, err):
        super().addFailure(test, err)
        self.record(test, "failed", failure=err)

    def addError(self, test, err):
        super().addError(test, err)
        self.record(test, "failed", failure=err)

    def addSkip(self, test, reason):
        super().addSkip(test, reason)
        self.record(test, "skipped", reason)

    def addExpectedFailure(self, test, err):
        super().addExpectedFailure(test, err)
        self.record(test, "skipped", "Expected failure", err)

    def addUnexpectedSuccess(self, test):
        super().addUnexpectedSuccess(test)
        self.record(test, "failed", "Unexpected success")

    def addSubTest(self, test, subtest, err):
        super().addSubTest(test, subtest, err)
        if err is not None and test not in self.subtests:
            self.subtests.add(test)
            self.record(test, "failed", failure=err)


def selected(test):
    test_id = test.id()
    for selector in SELECTORS:
        if selector["runner"] == "unittest" and test_id == selector["id"]:
            return True
        if selector["runner"] == "unittest_source":
            name = selector["name"]
            if test_id.endswith("." + name):
                source = declaration(test)
                if source is not None and source["path"] == selector["path"]:
                    return True
    return False


def filter_suite(test):
    if isinstance(test, unittest.TestSuite):
        return unittest.TestSuite(child for item in test if (child := filter_suite(item)) is not None)
    return test if selected(test) else None


class Runner(unittest.TextTestRunner):
    resultclass = Result

    def run(self, test):
        if SELECTORS:
            test = filter_suite(test)
            if test is None or not test.countTestCases():
                print("No selected tests matched the configured unittest discovery.", file=sys.stderr)
                raise SystemExit(2)
        return super().run(test)


try:
    unittest.main(module=None, argv=["unittest", *sys.argv[1:]], testRunner=Runner)
finally:
    with (DIRECTORY / "results.json").open("w", encoding="utf-8") as file:
        json.dump({"cases": CASES}, file, ensure_ascii=False)
