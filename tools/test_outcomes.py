"""Exercise the portable reader with canned runner output only."""

from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "skills" / "verify" / "scripts" / "outcomes.py"
spec = spec_from_file_location("outcomes", SCRIPT)
outcomes = module_from_spec(spec)
spec.loader.exec_module(outcomes)


def unittest_run(total, verdict, body=""):
    tests = "test" if total == 1 else "tests"
    return f"{body}{'-' * 70}\nRan {total} {tests} in 0.002s\n\n{verdict}\n"


def cargo_suite(passed, failed=0, ignored=0, filtered=0, measured=0):
    total = passed + failed + ignored + measured
    tests = "test" if total == 1 else "tests"
    verdict = "FAILED" if failed else "ok"
    return (f"\nrunning {total} {tests}\n\ntest result: {verdict}. {passed} passed; "
            f"{failed} failed; {ignored} ignored; {measured} measured; "
            f"{filtered} filtered out; finished in 0.00s\n\n")


def event(action, package="sample", test=None, **extra):
    data = dict(Action=action, Package=package, **extra)
    if test is not None:
        data["Test"] = test
    return json.dumps(data) + "\n"


def go_case(name, result="pass", package="sample"):
    return event("run", package, name) + event(result, package, name, Elapsed=0.001)


def no_files(package="empty"):
    return (event("start", package)
            + event("output", package, Output=f"?   \t{package}\t[no test files]\n")
            + event("skip", package, Elapsed=0))


TAP = """TAP version 13
# Subtest: addition
ok 1 - addition
  ---
  duration_ms: 1.1
  ...
# Subtest: subtraction
ok 2 - subtraction # SKIP pending
# Subtest: multiplication
not ok 3 - multiplication # TODO
1..3
# tests 3
# suites 0
# pass 1
# fail 0
# cancelled 0
# skipped 1
# todo 1
# duration_ms 19.462
"""
SPEC = """✔ addition (1.1ms)
﹣ subtraction (0.1ms) # pending
✔ multiplication (0.3ms) # TODO
ℹ tests 3
ℹ suites 0
ℹ pass 1
ℹ fail 0
ℹ cancelled 0
ℹ skipped 1
ℹ todo 1
ℹ duration_ms 19.462
"""


class OutcomeTests(unittest.TestCase):
    def check(self, kind, text, passed, failed=0, skipped=0):
        result = outcomes.evaluate(kind, text)
        self.assertEqual(result, dict(passed=passed, failed=failed, skipped=skipped))
        self.assertTrue(all(type(value) is int and value >= 0 for value in result.values()))

    def reject(self, kind, *samples):
        for index, text in enumerate(samples):
            with self.subTest(kind=kind, sample=index):
                with self.assertRaises(ValueError) as error:
                    outcomes.evaluate(kind, text)
                self.assertNotIn("private-fixture", str(error.exception))

    def test_invalid_input(self):
        self.reject("private-fixture", unittest_run(1, "OK"))
        self.reject(None, "OK")
        self.reject("pytest", None, b"1 passed in 0.01s", "private-fixture")
        for kind in ("unittest", "pytest", "cargo", "go", "node"):
            self.reject(kind, "", "OK\n", "1 passed\n", "private-fixture: 5 tests passed\n")

    def test_unittest(self):
        self.check("unittest", unittest_run(2, "OK", "..\n").replace("\n", "\r\n"), 2)
        self.check("unittest", unittest_run(1, "OK", "Ran 23 tests in 0.001s\n"), 1)
        self.check("unittest", unittest_run(0, "OK"), 0)
        self.check("unittest", unittest_run(0, "NO TESTS RAN"), 0)
        self.check("unittest", unittest_run(0, "FAILED (errors=1)"), 0, 1)
        self.check("unittest", unittest_run(0, "OK (skipped=1)"), 0, 0, 1)
        self.check("unittest", unittest_run(3, "OK (skipped=1, expected failures=1)"), 1, 0, 2)
        self.check("unittest", unittest_run(4, "FAILED (failures=1, errors=1, unexpected successes=1)"),
                   1, 3)
        self.check("unittest", unittest_run(1, "FAILED (failures=2)",
                                            "FAIL: test_sum (case=1)\nFAIL: test_sum (case=2)\n"), 0, 2)
        self.check("unittest", unittest_run(1, "OK (skipped=2)"), 0, 0, 2)

    def test_unittest_invalid(self):
        self.reject("unittest", "Ran 1 test in 0.001s\n\nOK\n",
                    unittest_run(1, "OK").split("OK")[0],
                    unittest_run(2, "OK (failures=1)"), unittest_run(1, "FAILED"),
                    unittest_run(1, "NO TESTS RAN"), unittest_run(1, "OK (skipped=0)"),
                    unittest_run(1, "OK (skipped=1, skipped=1)"), unittest_run(1, "OK (private-fixture=1)"),
                    unittest_run(1, "FAILED (unexpected successes=2)"), unittest_run(1, "OK") * 2)

    def test_unittest_reporter_body(self):
        case = "test_sum (suite.Check.test_sum)"
        self.check("unittest", unittest_run(1, "OK", f"{case}\nAdd numbers ... ok\n"), 1)
        self.check("unittest", unittest_run(1, "OK", "note: a prior attempt skipped a test\n.\n"), 1)
        for body in (".s\n", ".F\n", "..\n", f"{case} ... FAIL\n", f"{case} ... skipped 'later'\n",
                     f"{case} ...\n", f"{case}\nAdd numbers ... ERROR\n",
                     "=" * 70 + f"\nFAIL: {case}\n", "-" * 70 + "\nRan 2 tests in 0.\n"):
            self.reject("unittest", unittest_run(1, "OK", body))

    def test_pytest(self):
        self.check("pytest", "collected 2 items\n\nchecks.py .. [100%]\n"
                   "=== short test summary info ===\n"
                   "=== \x1b[32m2 passed\x1b[0m, 1 warning in 0.04s ===\n", 2)
        self.check("pytest", "1 failed, 3 passed, 1 xfailed, 1 xpassed, 2 skipped, "
                   "1 deselected, 3 warnings, 2 errors in 69.01s (0:01:09)\n", 3, 4, 4)
        self.check("pytest", "=== no tests ran in 0.00s ===", 0)
        self.check("pytest", "!!! Interrupted: 1 error during collection !!!\n1 error in 0.01s", 0, 1)
        self.check("pytest", "2 deselected in 0.00s", 0, 0, 2)

    def test_pytest_invalid(self):
        self.reject("pytest", "log: 1 passed in 0.00s", "== 1 passed in 0.01s",
                    "1 passed in 0.01s\npartial run", "1 passed, 1 passed in 0.01s",
                    "1 passed, 1 errors in 0.01s", "0 passed in 0.00s", "2 warnings in 0.01s",
                    "1 passed, 1 private-fixture in 0.02s", "1 passed in 0.2s (bad)",
                    "=== 1 failed in 0.01s ===\n2 passed in 0.02s",
                    "!!! Interrupted: 1 error during collection !!!\n1 passed in 0.02s",
                    "!!! KeyboardInterrupt !!!\nno tests ran in 0.01s")

    def test_pytest_collection_and_progress(self):
        footer = "=== 1 passed in 0.05s ===\n"
        progress = "math_test.py::test_sum PASSED [100%]\n"
        session = "=== test session starts ===\ncollected 1 item\n\n"
        self.check("pytest", session + progress + footer, 1)
        self.check("pytest", session.replace("collected", "collecting ... collected") + progress + footer, 1)
        self.check("pytest", session + progress + "=== warnings summary ===\n"
                   "    note: an earlier test failed\n" + footer, 1)
        self.check("pytest", "collected 3 items / 2 deselected / 1 selected\n" + progress
                   + "1 passed, 2 deselected in 0.05s\n", 1, 0, 2)
        self.check("pytest", "collected 1 item / 1 skipped\n" + progress
                   + "1 passed, 1 skipped in 0.05s\n", 1, 0, 1)
        self.check("pytest", session + progress + "1 passed, 1 error in 0.05s\n", 1, 1)
        self.reject("pytest", session.replace("1 item", "2 items") + progress + footer,
                    session + progress.replace("100%", "50%") + footer,
                    session + progress.replace("PASSED", "SKIPPED (later)") + footer,
                    session + "math_test.py .F [100%]\n" + footer,
                    session + progress + "=== short test summary info ===\n"
                    "FAILED math_test.py::test_sum\n" + footer,
                    "collected 1 item / 1 error\n" + progress + footer,
                    "collected 3 items / 2 deselected / 1 selected\n" + progress + footer)

    def test_cargo(self):
        first = "     Running unittests src/lib.rs (target/debug/deps/sample)\n"
        second = "     Running tests/math.rs (target/debug/deps/math)\n"
        docs = "   Doc-tests sample\n"
        self.check("cargo", "warning: running 99 tests is slower\n" + first + cargo_suite(2)
                   + second + cargo_suite(1) + docs + cargo_suite(0), 3)
        self.check("cargo", first + cargo_suite(1, 1, 1, 3) + docs + cargo_suite(1, filtered=1), 2, 1, 5)
        self.check("cargo", cargo_suite(0), 0)
        self.check("cargo", cargo_suite(0, ignored=1, filtered=3), 0, 0, 4)
        self.check("cargo", cargo_suite(1, measured=1), 1, 0, 1)

    def test_cargo_invalid(self):
        suite = cargo_suite(1)
        self.reject("cargo", suite.partition("test result:")[2], "test result:" + suite.partition("test result:")[2],
                    suite + "running 1 test\n", suite + "   Doc-tests sample\n",
                    suite + "     Running tests/math.rs (target/debug/deps/math)\n",
                    suite.replace("1 passed", "2 passed"), suite.replace("ok.", "FAILED."),
                    suite.replace("0 ignored", "-1 ignored"), suite + "test result: ok.\n",
                    suite + "running 2 te",
                    suite.replace("0 filtered out", "private-fixture"), "running 1 test\nlog: " + suite)

    def test_cargo_case_records(self):
        footer = "test result:"
        pretty = cargo_suite(1).replace(footer, "test add ... ok\n\n" + footer)
        quiet = cargo_suite(1, ignored=1).replace(footer, ".i\n\n" + footer)
        failed = cargo_suite(0, failed=1).replace(footer, "F\n" + footer)
        self.check("cargo", pretty, 1)
        self.check("cargo", quiet, 1, 0, 1)
        self.check("cargo", failed, 0, 1)
        self.check("cargo", failed.replace("\nF\n", "\nadd --- FAILED\n"), 0, 1)
        self.check("cargo", cargo_suite(1, failed=1).replace(footer, ".add --- FAILED\n" + footer), 1, 1)
        self.check("cargo", cargo_suite(2).replace(footer, ".. 2/2\n" + footer), 2)
        self.reject("cargo", pretty.replace(" ... ok", " ... FAILED"),
                    pretty.replace(" ... ok", " ... ignored, pending"),
                    pretty.replace(" ... ok", " ..."),
                    quiet.replace(".i", ".."), failed.replace("\nF\n", "\n.\n"),
                    pretty + "     Running tests/other.rs (target/debug/deps/other\n",
                    pretty + "test add ... FAILED\n", pretty + "test result\n", pretty + "test resul")

    def test_cargo_captured_output(self):
        footer = "test result:"
        capture = ("test add ... ok\n\nsuccesses:\n\n---- add stdout ----\n"
                   "running 2 tests\n   Doc-tests sample\n"
                   "test add ... FAILED\n\ntest result: FAILED.\n\nsuccesses:\n    add\n\n")
        clean = cargo_suite(1).replace(footer, capture + footer)
        self.check("cargo", clean, 1)
        self.reject("cargo", clean.replace("successes:\n    add\n", ""),
                    cargo_suite(1).replace(footer, "failures:\n    add\n\n" + footer))

    def test_go_interleaved_packages(self):
        text = (event("start") + event("start", "math") + event("run", test="TestSum")
                + event("pause", test="TestSum") + go_case("TestFloor", "skip", "math")
                + event("pass", "math") + event("cont", test="TestSum")
                + go_case("TestSum/negative") + event("pass", test="TestSum")
                + event("output", Output='{"Action":"fail","Package":"sample"}\n')
                + event("output", Output="ok  \tsample\t0.001s\n") + event("pass"))
        self.check("go", text + no_files(), 2, 0, 1)
        self.check("go", no_files() + event("start") + go_case("TestSum") + event("pass"), 1)
        self.check("go", event("start") + go_case("TestSum") + go_case("TestSum") + event("pass"), 2)
        self.check("go", event("start") + event("pass"), 0)
        self.check("go", event("start") + event("skip"), 0, 0, 1)

    def test_go_failure(self):
        self.check("go", event("start") + go_case("TestSum") + go_case("TestOff", "fail")
                   + event("fail"), 1, 1)
        self.check("go", event("start") + go_case("TestSum") + event("fail"), 1, 1)
        self.check("go", '{"Action":"build-fail","ImportPath":"sample [sample.test]"}\n'
                   + event("start") + event("fail", FailedBuild="sample [sample.test]"), 0, 1)

    def test_go_invalid(self):
        start = event("start")
        case = go_case("TestSum")
        success = start + case + event("pass")
        self.reject("go", no_files(), start + case, case + event("pass"), success + start,
                    start + start + event("pass"), start + event("pass", test="TestSum") + event("pass"),
                    start + event("run", test="TestSum") + event("pass"),
                    start + go_case("TestSum", "fail") + event("pass"), start + case + event("skip"),
                    success + event("start", "unfinished"), success + '{"Action":"private-fixture"',
                    success + event("pass"), start + event("unknown") + event("pass"),
                    start + event("output", Output="?   \tsample\t[no test files]\n") + case + event("skip"),
                    '{"Action":"start","Package":"one","Package":"two"}\n' + event("pass", "two"),
                    '{"Action":"start","Package":[]}', success + '{"Action":"build-fail","ImportPath":"other"}',
                    start + event("fail") + '{"Action":"build-fail","ImportPath":"other"}')

    def test_go_event_stream_and_output(self):
        start = event("start")
        run = event("run", test="TestSum")
        passed = event("pass", test="TestSum")
        done = event("pass")
        clean = start + run + passed + done
        # Output can contain runner-like strings, including lines in TestMain.
        self.check("go", start + run + event("output", test="TestSum",
                   Output="--- SKIP: TestSum (0.00s)\n") + passed
                   + event("output", Output="FAIL\n") + done, 1)
        self.check("go", start + event("output", Output="testing: warning: no tests to run\n")
                   + run + passed + done, 1)
        self.check("go", start + run + go_case("TestSum/a/b") + passed + done, 2)
        self.reject("go", clean + "FAIL\n", clean + "\n", clean + 'x{"Action":"fail"}\n',
                    clean + "[]\n",
                    start + event("output", test="Unknown", Output="message\n") + run + passed + done,
                    start + run + passed + event("output", test="TestSum", Output="late\n") + done,
                    clean.replace(done, event("pass", FailedBuild="sample")),
                    clean.replace(passed, event("pass", test="TestSum", Elapsed=float("nan"))),
                    clean.replace(passed, event("pass", test="TestSum", Elapsed=-1)),
                    clean.replace(done, event("bench", test="BenchmarkSum") + done),
                    start + go_case("TestSum/a") + done,
                    start + run + event("run", test="TestSum/a") + passed
                    + event("pass", test="TestSum/a") + done)

    def test_node(self):
        self.check("node", TAP, 1, 0, 2)
        self.check("node", TAP.replace("# Subtest: addition", "# tests 42\n# Subtest: addition"), 1, 0, 2)
        self.check("node", TAP.replace("  duration_ms: 1.1", "  note: |-\n    not ok 99 - log"), 1, 0, 2)
        self.check("node", SPEC, 1, 0, 2)
        self.check("node", SPEC.replace("✔ addition", "✖ addition")
                   .replace("ℹ pass 1", "ℹ pass 0").replace("ℹ fail 0", "ℹ fail 1")
                   + "\n✖ failing tests:\n\ntest at math.test.js:3:1\n✖ addition (1.1ms)\n", 0, 1, 2)
        self.check("node", TAP.replace("ok 1 - addition", "not ok 1 - addition")
                   .replace("# pass 1", "# pass 0").replace("# cancelled 0", "# cancelled 1"), 0, 1, 2)
        self.check("node", "TAP version 13\n1..0\n# tests 0\n# suites 0\n# pass 0\n# fail 0\n"
                   "# cancelled 0\n# skipped 0\n# todo 0\n# duration_ms 0.5\n", 0)

    def test_node_nested(self):
        nested = """TAP version 13
# Subtest: math
    # Subtest: addition
    ok 1 - addition
    # Subtest: multiplication
    ok 2 - multiplication
    1..2
ok 1 - math
  ---
  type: 'suite'
  ...
1..1
# tests 2
# suites 1
# pass 2
# fail 0
# cancelled 0
# skipped 0
# todo 0
# duration_ms 2.72
"""
        self.check("node", nested, 2)
        self.reject("node", nested.replace("    1..2\n", ""), nested.replace("    1..2", "    1..3"),
                    nested.replace("    ok 2", "    ok 1"),
                    nested.replace("    ok 2", "    not ok 2"),
                    nested.replace("ok 2 - multiplication", "ok 2 - multiplication # SKIP"),
                    nested.replace("ok 2 - multiplication", "not ok 2 - multiplication # TODO"),
                    nested.replace("ok 1 - math", "not ok 1 - math"),
                    nested.replace("  type: 'suite'\n", "  type: 'test'\n"))
        self.check("node", nested.replace("    ok 2", "    not ok 2")
                   .replace("ok 1 - math", "not ok 1 - math")
                   .replace("# pass 2", "# pass 1").replace("# fail 0", "# fail 1"), 1, 1)

    def test_node_spec_groups(self):
        footer = SPEC[SPEC.index("ℹ tests "):].replace("ℹ suites 0", "ℹ suites 2")
        report = ("▶ arithmetic\n  ▶ integer\n    ✔ addition (1.1ms)\n"
                  "    ﹣ subtraction (0.1ms) # pending\n  ✔ integer (2.1ms)\n"
                  "  ✖ multiplication (0.3ms) # later\n✔ arithmetic (2.8ms)\n")
        self.check("node", report + footer, 1, 0, 2)
        self.check("node", report + footer.replace("ℹ suites 2", "ℹ suites 1")
                   .replace("ℹ tests 3", "ℹ tests 4").replace("ℹ pass 1", "ℹ pass 2"), 2, 0, 2)
        self.reject("node", footer, report.replace("✔ addition", "✖ addition") + footer,
                    report.replace("  ✔ integer (2.1ms)\n", "") + footer,
                    report.replace("✔ arithmetic", "✖ arithmetic") + footer,
                    "ℹ tests 3\nℹ fail 1\n" + report + footer, "✖ partial\n" + report + footer)

    def test_node_invalid(self):
        self.reject("node", TAP.split("# tests")[0], TAP.split("# duration_ms")[0],
                    TAP.replace("TAP version 13\n", ""), TAP.replace("1..3", "1..4"),
                    TAP.replace("ok 2 -", "ok 1 -"), TAP.replace("# pass 1", "# pass 2"),
                    TAP.replace("ok 1", "not ok 1"), TAP.replace("# SKIP", "# private-fixture"),
                    TAP.replace("  ...", "  type: 'test'\n  type: 'suite'\n  ..."),
                    TAP.replace("1..3", "Bail out!\n1..3"), TAP + TAP, TAP + "more tests\n",
                    SPEC.replace("ℹ fail 0\n", ""), SPEC.replace("ℹ todo 1", "ℹ todo -1"),
                    SPEC.replace("ℹ pass 1", "ℹ pass 0").replace("ℹ fail 0", "ℹ fail 1"),
                    SPEC.replace("ℹ skipped 1", "ℹ skipped 2"), SPEC.split("ℹ duration_ms")[0],
                    SPEC + "ℹ tests 1\n", "log: " + SPEC.split("ℹ tests")[1])


if __name__ == "__main__":
    unittest.main()
