"""Read completed test counts for the portable CI caller.

Use the standard text reporters, or Go's newline-delimited JSON events.
The caller checks process status, output size and acceptance thresholds.
"""

import json
import re


_COUNT = r"[0-9]{1,9}"
_SECONDS = r"[0-9]+(?:\.[0-9]+)?"
_SGR = re.compile(r"\x1b\[[0-9;:]*m")


def _invalid():
    raise ValueError("Missing, incomplete, or inconsistent test results.") from None


def _result(passed=0, failed=0, skipped=0):
    return {"passed": passed, "failed": failed, "skipped": skipped}


def _counts(text, separator, pattern, labels):
    counts = {}
    for part in text.split(separator):
        field = re.fullmatch(pattern, part)
        if field is None:
            _invalid()
        label, count = field["label"], int(field["count"])
        if label not in labels or label in counts or not count:
            _invalid()
        counts[label] = count
    return counts


_UNITTEST_RAN = re.compile(rf"Ran ({_COUNT}) (test|tests) in {_SECONDS}s")
_UNITTEST_END = re.compile(r"(OK|FAILED|NO TESTS RAN)(?: \(([^()]+)\))?")
_UNITTEST_DIVIDER = "-" * 70
_UNITTEST_DETAIL = "=" * 70
_UNITTEST_LABELS = {"failures", "errors", "skipped", "expected failures", "unexpected successes"}
_UNITTEST_NAME = r"\S+ \([^()]+\)"
_UNITTEST_STATUS = r" \.\.\.(?: (ok|FAIL|ERROR|expected failure|unexpected success|skipped .+))?"
_UNITTEST_CASE = re.compile(_UNITTEST_NAME + _UNITTEST_STATUS)
_UNITTEST_DESCRIPTION = re.compile(r".+" + _UNITTEST_STATUS)


def _unittest_clean_body(body, total):
    seen = 0
    for index, line in enumerate(body):
        if (index and body[index - 1] == _UNITTEST_DETAIL
                and re.match(r"(?:FAIL|ERROR|UNEXPECTED SUCCESS): \S", line)):
            _invalid()
        if re.fullmatch(r"[.sFEux]+", line):
            if line.strip("."):
                _invalid()
            seen += len(line)
            continue
        case = _UNITTEST_CASE.fullmatch(line)
        # A short description can put the result on the following line.
        if case is None and index and re.fullmatch(_UNITTEST_NAME, body[index - 1]):
            case = _UNITTEST_DESCRIPTION.fullmatch(line)
        if case:
            if case[1] != "ok":
                _invalid()
            seen += 1
    if seen and seen != total:
        _invalid()


def _unittest(lines):
    # The runner prints a divider, run count, blank line and verdict.
    if len(lines) < 4 or lines[-4] != _UNITTEST_DIVIDER or lines[-2]:
        _invalid()
    ran = _UNITTEST_RAN.fullmatch(lines[-3])
    end = _UNITTEST_END.fullmatch(lines[-1])
    if ran is None or end is None or any(
            lines[i] == _UNITTEST_DIVIDER and lines[i + 1].startswith("Ran ")
            for i in range(len(lines) - 4)):
        _invalid()
    total = int(ran[1])
    if ran[2] != ("test" if total == 1 else "tests"):
        _invalid()
    counts = _counts(end[2], ", ", rf"(?P<label>[a-z ]+)=(?P<count>{_COUNT})",
                     _UNITTEST_LABELS) if end[2] else {}
    failed = sum(counts.get(label, 0) for label in ("failures", "errors", "unexpected successes"))
    skipped = sum(counts.get(label, 0) for label in ("skipped", "expected failures"))
    if (end[1] == "FAILED") != bool(failed) or (end[1] == "NO TESTS RAN" and total):
        _invalid()
    if counts.get("expected failures", 0) + counts.get("unexpected successes", 0) > total:
        _invalid()
    if not (failed or skipped):
        _unittest_clean_body(lines[:-4], total)
    # Each subtest can add a failure, error or skip without incrementing Ran.
    # Fixture skips and errors can occur before the runner starts any test.
    return _result(max(0, total - failed - skipped), failed, skipped)


_PYTEST_LABELS = {
    "passed", "failed", "skipped", "deselected", "xfailed", "xpassed",
    "warning", "warnings", "error", "errors",
}
_PYTEST_ITEM = rf"{_COUNT} (?:{'|'.join(sorted(_PYTEST_LABELS))})"
_PYTEST_END = re.compile(
    rf"(no tests ran|{_PYTEST_ITEM}(?:, {_PYTEST_ITEM})*) in {_SECONDS}s"
    rf"(?: \([0-9]+:[0-9]{{2}}:[0-9]{{2}}\))?"
)
_PYTEST_INTERRUPT = re.compile(r"!+ (KeyboardInterrupt\b.*|Interrupted: .+) !+")
_PYTEST_STOP = re.compile(rf"!+ stopping after {_COUNT} failures? !+")
_PYTEST_COLLECTED = re.compile(rf"(?:collecting \.\.\. )?collected ({_COUNT}) (items?)(.*)")
_PYTEST_SELECTION = re.compile(rf"({_COUNT}) (selected|deselected|skipped|errors?)")
_PYTEST_PROGRESS = re.compile(r"(?:.+\.py )?([.FsExX]+)(?: +\[ *([0-9]{1,3})%\])?")
_PYTEST_CASE = re.compile(
    r"\S.*::.+ (PASSED|FAILED|SKIPPED|ERROR|XFAIL|XPASS)"
    r"(?: \([^()\n]*\))?(?: +\[ *([0-9]{1,3})%\])?(?: \(.+\))?"
)
_PYTEST_SECTION = re.compile(r"=+ (.+) =+")


def _pytest_footer(line):
    decorated = _PYTEST_SECTION.fullmatch(line)
    return _PYTEST_END.fullmatch(decorated[1] if decorated else line)


def _pytest_selected(collection, counts):
    collected = int(collection[1])
    if collection[2] != ("item" if collected == 1 else "items"):
        _invalid()
    selection = {}
    if collection[3]:
        if not collection[3].startswith(" / "):
            _invalid()
        for field in collection[3][3:].split(" / "):
            part = _PYTEST_SELECTION.fullmatch(field)
            if part is None:
                _invalid()
            label = "error" if part[2] == "errors" else part[2]
            if label in selection:
                _invalid()
            selection[label] = int(part[1])
    deselected = selection.get("deselected", 0)
    selected = collected - deselected
    if (selected < 0 or selected != selection.get("selected", selected)
            or deselected != counts.get("deselected", 0)
            or selection.get("skipped", 0) > counts.get("skipped", 0)
            or selection.get("error", 0) > counts.get("error", 0) + counts.get("errors", 0)):
        _invalid()
    return selected


def _pytest_body(body, counts, clean):
    selected = None
    seen = 0
    percent = None
    started = False
    section_name = None
    for line in body:
        in_run = section_name in (None, "test session starts")
        if in_run and (collection := _PYTEST_COLLECTED.fullmatch(line)):
            if selected is not None:
                _invalid()
            selected = _pytest_selected(collection, counts)
        if not clean:
            continue
        if (_PYTEST_STOP.fullmatch(line) or line.startswith("INTERNALERROR> ")
                or re.match(rf"=+ {_PYTEST_ITEM}(?:, | in )", line)):
            _invalid()
        if (section := _PYTEST_SECTION.fullmatch(line)):
            if section[1] == "test session starts":
                if started:
                    _invalid()
                started = True
            section_name = section[1]
        if section_name == "short test summary info" and re.fullmatch(
                r"(?:FAILED|ERROR|SKIPPED|XFAIL|XPASS) \S.*", line):
            _invalid()
        if not in_run:
            continue
        progress = _PYTEST_PROGRESS.fullmatch(line)
        case = _PYTEST_CASE.fullmatch(line)
        if progress or case:
            if (progress and progress[1].strip(".")) or (case and case[1] != "PASSED"):
                _invalid()
            seen += len(progress[1]) if progress else 1
            if (progress or case)[2] is not None:
                percent = int((progress or case)[2])
    if clean:
        passed = counts.get("passed", 0)
        if (selected is not None and selected != passed
                or seen and seen != passed or percent not in (None, 100)):
            _invalid()


def _pytest(lines):
    if not lines:
        _invalid()
    end = _pytest_footer(lines[-1])
    if end is None or any(_pytest_footer(line) for line in lines[:-1]):
        _invalid()
    interruptions = [match[1] for line in lines[:-1] if (match := _PYTEST_INTERRUPT.fullmatch(line))]
    if any(line.startswith("KeyboardInterrupt") for line in interruptions):
        _invalid()
    if end[1] == "no tests ran":
        if interruptions:
            _invalid()
        _pytest_body(lines[:-1], {}, True)
        return _result()
    counts = _counts(end[1], ", ", rf"(?P<count>{_COUNT}) (?P<label>[a-z]+)", _PYTEST_LABELS)
    for singular in ("warning", "error"):
        plural = singular + "s"
        if counts.get(singular, 1) != 1 or counts.get(plural) == 1:
            _invalid()
    passed = counts.get("passed", 0)
    failed = sum(counts.get(label, 0) for label in ("failed", "error", "errors", "xpassed"))
    skipped = sum(counts.get(label, 0) for label in ("skipped", "deselected", "xfailed"))
    if not (passed or failed or skipped) or (interruptions and not failed):
        _invalid()
    _pytest_body(lines[:-1], counts, not (failed or skipped))
    return _result(passed, failed, skipped)


_CARGO_LAUNCH = re.compile(r" *(?:Running .+ \(.+\)|Doc-tests \S+)")
_CARGO_LAUNCH_PREFIX = re.compile(r" *(?:Running (?:unittests\b|(?:tests|benches|examples)/)|Doc-tests\b)")
_CARGO_RUN = re.compile(rf"running ({_COUNT}) (test|tests)")
_CARGO_END = re.compile(
    rf"test result: (ok|FAILED)\. ({_COUNT}) passed; ({_COUNT}) failed; "
    rf"({_COUNT}) ignored; ({_COUNT}) measured; ({_COUNT}) filtered out"
    rf"(?:; finished in {_SECONDS}s)?"
)
_CARGO_CASE = re.compile(r"test .+ \.\.\. (ok|FAILED|ignored(?:, .+)?|bench: .+ ns/iter.*)")
_CARGO_QUIET = re.compile(rf"([.Fi]+)(?: +({_COUNT})/({_COUNT}))?")
_CARGO_CAPTURE = re.compile(r"---- .+ (?:stdout|stderr) ----")
_CARGO_TRAILER = re.compile(r"error: test failed, to rerun pass .+")


def _cargo_diagnostics(lines, index):
    # libtest frames captured output with a heading and a second heading
    # followed by the indented names. The captured text can look like a run.
    heading = lines[index]
    index += 1
    while index < len(lines) and not lines[index]:
        index += 1
    if index < len(lines) and _CARGO_CAPTURE.fullmatch(lines[index]):
        while index < len(lines) and not (
                lines[index] == heading and index + 1 < len(lines)
                and lines[index + 1].startswith("    ")):
            index += 1
    if index < len(lines) and lines[index] == heading:
        index += 1
    first = index
    while index < len(lines) and lines[index].startswith("    "):
        index += 1
    if index == first:
        _invalid()
    return index


def _cargo(lines):
    total = _result()
    launched = False
    running = None
    cases = None
    failure_details = False
    suites = 0
    index = 0
    while index < len(lines):
        line = lines[index]
        index += 1
        if _CARGO_LAUNCH.fullmatch(line):
            if launched or running is not None:
                _invalid()
            launched = True
        elif _CARGO_LAUNCH_PREFIX.match(line):
            _invalid()
        elif line == "running" or re.match(r"running [0-9]", line):
            run = _CARGO_RUN.fullmatch(line)
            if run is None or running is not None:
                _invalid()
            running = int(run[1])
            if run[2] != ("test" if running == 1 else "tests"):
                _invalid()
            cases = [0, 0, 0, 0]
            failure_details = False
        elif line.startswith("test result:"):
            end = _CARGO_END.fullmatch(line)
            if end is None or running is None:
                _invalid()
            passed, failed, ignored, measured, filtered = map(int, end.groups()[1:])
            if passed + failed + ignored + measured != running or (end[1] == "FAILED") != bool(failed):
                _invalid()
            if (any(cases) and cases != [passed, failed, ignored, measured]
                    or failure_details and not failed):
                _invalid()
            total["passed"] += passed
            total["failed"] += failed
            total["skipped"] += ignored + measured + filtered
            running = None
            launched = False
            suites += 1
        elif (case := _CARGO_CASE.fullmatch(line)):
            if running is None:
                _invalid()
            status = case[1].split(":", 1)[0].split(",", 1)[0]
            cases[("ok", "FAILED", "ignored", "bench").index(status)] += 1
        elif line.endswith(" --- FAILED") and not line[0].isspace():
            if running is None:
                _invalid()
            cases[0] += len(line) - len(line.lstrip("."))
            cases[1] += 1
        elif re.match(r"test .+ \.\.\.(?: |$)", line):
            _invalid()
        elif running is not None and (quiet := _CARGO_QUIET.fullmatch(line)):
            for pos, symbol in enumerate(".Fi"):
                cases[pos] += quiet[1].count(symbol)
            if quiet[2] and (int(quiet[2]) != sum(cases) or int(quiet[3]) != running):
                _invalid()
        elif line in ("successes:", "failures:"):
            if running is None:
                _invalid()
            failure_details |= line == "failures:"
            index = _cargo_diagnostics(lines, index - 1)
        elif _CARGO_TRAILER.fullmatch(line) and not total["failed"]:
            _invalid()
        elif running is None and line.startswith("test res") and "test result:".startswith(line):
            # A truncated next footer is not a completed suite.
            _invalid()
    if not suites or launched or running is not None:
        _invalid()
    return total


_GO_RESULTS = {"pass": "passed", "fail": "failed", "skip": "skipped"}
_GO_NO_FILES = re.compile(r"\?[ \t]+(\S+)[ \t]+\[no test files\]\n?")


def _event_object(pairs):
    event = {}
    for key, value in pairs:
        if key in event:
            _invalid()
        event[key] = value
    return event


class _GoPackage:
    def __init__(self):
        self.active = {}
        self.children = {}
        self.counts = _result()
        self.no_test_files = False
        self.done = False

    def test(self, name, action):
        root, subtest, _ = name.partition("/")
        if action == "run" and name not in self.active:
            # A slash can be part of the supplied subtest name. Only the
            # top-level test is guaranteed to have a separate event.
            if subtest:
                if root not in self.active:
                    _invalid()
                self.children[root] = self.children.get(root, 0) + 1
            self.active[name] = "run"
        elif (action, self.active.get(name)) in {("pause", "run"), ("cont", "pause")}:
            self.active[name] = "pause" if action == "pause" else "run"
        elif action in _GO_RESULTS and self.active.get(name) == "run":
            if self.children.get(name):
                _invalid()
            del self.active[name]
            if subtest:
                self.children[root] -= 1
            self.counts[_GO_RESULTS[action]] += 1
        else:
            _invalid()

    def finish(self, action):
        passed, failed, skipped = self.counts.values()
        if self.active or (action != "fail" and failed) or (action == "skip" and passed):
            _invalid()
        if self.no_test_files and (action != "skip" or passed or failed or skipped):
            _invalid()
        if action == "fail" and not failed:
            self.counts["failed"] += 1
        if action == "skip" and not self.no_test_files and not skipped:
            self.counts["skipped"] += 1
        self.done = True


def _go(lines):
    packages = {}
    build_failed = set()
    failed_builds_reported = set()
    for line in lines:
        try:
            event = json.loads(line, object_pairs_hook=_event_object, parse_constant=lambda _: _invalid())
        except (ValueError, RecursionError):
            event = None
        if not isinstance(event, dict) or not isinstance(event.get("Action"), str):
            _invalid()
        action = event["Action"]
        if "Time" in event and not isinstance(event["Time"], str):
            _invalid()
        if "Elapsed" in event:
            elapsed = event["Elapsed"]
            if type(elapsed) not in (int, float) or not 0 <= elapsed < float("inf"):
                _invalid()
        if "Output" in event and action not in {"output", "build-output"}:
            _invalid()
        if action in {"build-output", "build-fail"}:
            target = event.get("ImportPath")
            if not isinstance(target, str) or not target.strip() or any(
                    key in event for key in ("Package", "Test", "FailedBuild")):
                _invalid()
            if action == "build-fail":
                build_failed.add(target)
            elif not isinstance(event.get("Output"), str):
                _invalid()
            continue

        name, test = event.get("Package"), event.get("Test")
        if (not isinstance(name, str) or not name.strip() or "ImportPath" in event
                or ("Test" in event and (not isinstance(test, str) or not test.strip()))):
            _invalid()
        if "FailedBuild" in event:
            target = event["FailedBuild"]
            if action != "fail" or test is not None or not isinstance(target, str) or not target.strip():
                _invalid()
            failed_builds_reported.add(target)
        if action == "start" and test is None and name not in packages:
            packages[name] = _GoPackage()
            continue
        package = packages.get(name)
        if package is None or package.done:
            _invalid()
        if action == "output":
            output = event.get("Output")
            if not isinstance(output, str) or (test is not None and test not in package.active):
                _invalid()
            # Output is test-controlled text. The package's exact no-files
            # record is used only with a corresponding package skip event.
            if test is None:
                marker = _GO_NO_FILES.fullmatch(output)
                if marker:
                    if marker[1] != name or package.no_test_files:
                        _invalid()
                    package.no_test_files = True
        elif test is not None:
            package.test(test, action)
        elif action in _GO_RESULTS:
            package.finish(action)
        else:
            _invalid()

    if (not packages or any(not package.done for package in packages.values())
            or not build_failed.issubset(failed_builds_reported)):
        _invalid()
    total = {key: sum(package.counts[key] for package in packages.values()) for key in _result()}
    if not any(total.values()) and any(package.no_test_files for package in packages.values()):
        _invalid()
    return total


_NODE_FIELDS = ("tests", "suites", "pass", "fail", "cancelled", "skipped", "todo")
_NODE_PLAN = re.compile(rf"( *)1\.\.({_COUNT})")
_NODE_POINT = re.compile(rf"(not ok|ok) ({_COUNT}) -( .*)?")
_NODE_DIRECTIVE = re.compile(r" # (SKIP|TODO)(?: |$)", re.IGNORECASE)
_NODE_SPEC_GROUP = re.compile(r"( *)▶(?: (.*))?")
_NODE_SPEC_POINT = re.compile(rf"( *)(✔|✖|﹣) (.*) \({_SECONDS}ms\)(?: # (.*))?")
_NODE_FOOTER_FIELD = re.compile(rf"ℹ (?:{'|'.join(_NODE_FIELDS)}|duration_ms)(?: .*)?")


def _node_footer(lines, index, prefix):
    fields = lines[index:index + len(_NODE_FIELDS) + 1]
    if len(fields) != len(_NODE_FIELDS) + 1:
        _invalid()
    counts = {}
    for name, line in zip(_NODE_FIELDS, fields):
        field = re.fullmatch(rf"{prefix} {name} ({_COUNT})", line)
        if field is None:
            _invalid()
        counts[name] = int(field[1])
    if not re.fullmatch(rf"{prefix} duration_ms {_SECONDS}", fields[-1]):
        _invalid()
    remaining = lines[index + len(fields):]
    if remaining:
        details = [line for line in remaining if line]
        if (prefix != "ℹ" or not (counts["fail"] + counts["cancelled"]) or len(details) < 3
                or details[0] != "✖ failing tests:" or not details[1].startswith("test at ")):
            _invalid()
    result = _result(counts["pass"], counts["fail"] + counts["cancelled"],
                     counts["skipped"] + counts["todo"])
    if counts["tests"] != sum(result.values()):
        _invalid()
    return counts, result


class _NodePoints:
    def __init__(self):
        self.tests = {"pass": 0, "fail": 0, "skipped": 0, "todo": 0}
        self.groups = dict.fromkeys(self.tests, 0)

    def add(self, status, group):
        tally = self.groups if group else self.tests
        tally[status] += 1

    def confirm(self, counts, typed):
        suites = 0
        for status, observed in self.tests.items():
            expected = counts[status] + (counts["cancelled"] if status == "fail" else 0)
            # TAP names the suite type. Spec displays completed groups for
            # both suites and test parents, so only a closer can be a suite.
            test_parents = expected - observed
            grouped = self.groups[status]
            if not 0 <= test_parents <= grouped or (typed and test_parents):
                _invalid()
            suite_count = grouped - test_parents
            if suite_count and status != "pass" and not expected:
                _invalid()
            suites += suite_count
        if suites != counts["suites"]:
            _invalid()


def _node_tap(lines, counts):
    headers = [i for i, line in enumerate(lines) if line == "TAP version 13"]
    if len(headers) != 1:
        _invalid()
    header = headers[0]
    if any(_NODE_POINT.fullmatch(line.lstrip(" ")) or _NODE_SPEC_POINT.fullmatch(line)
           for line in lines[:header]):
        _invalid()
    body = lines[header + 1:]
    plan = _NODE_PLAN.fullmatch(body[-1]) if body else None
    if plan is None or plan[1]:
        _invalid()

    points = _NodePoints()
    groups = {0: 0}
    pending = set()
    parent = None
    index = 0
    while index < len(body) - 1:
        line = body[index]
        index += 1
        entry = line.lstrip(" ")
        depth = len(line) - len(entry)
        if not entry:
            continue
        if entry.startswith("#"):
            if entry == "# Subtest:" or entry.startswith("# Subtest: "):
                if depth % 4 or depth in pending:
                    _invalid()
                pending.add(depth)
            continue
        if entry.startswith("1.."):
            nested = _NODE_PLAN.fullmatch(line)
            if not depth or depth % 4 or nested is None or parent is not None or depth in pending:
                _invalid()
            if int(nested[2]) != groups.pop(depth, 0):
                _invalid()
            parent = depth - 4
            continue
        point = _NODE_POINT.fullmatch(entry)
        if (point is None or depth % 4 or max(groups) > depth
                or (parent is not None and depth != parent)):
            _invalid()
        parent = None
        pending.discard(depth)
        groups[depth] = groups.get(depth, 0) + 1
        if int(point[2]) != groups[depth]:
            _invalid()
        directive = _NODE_DIRECTIVE.search(point[3] or "")
        if directive:
            status = "skipped" if directive[1].upper() == "SKIP" else "todo"
        else:
            status = "pass" if point[1] == "ok" else "fail"
        point_type = None
        indent = " " * (depth + 2)
        if body[index] == indent + "---":
            index += 1
            while index < len(body) - 1 and body[index] != indent + "...":
                if body[index] and (not body[index].startswith(indent)
                                    or body[index] == indent + "---"):
                    _invalid()
                field = body[index][depth + 2:]
                if field.startswith("type: "):
                    kind = re.fullmatch(r"""type: (['"]?)(test|suite)\1""", field)
                    if point_type or not kind:
                        _invalid()
                    point_type = kind[2]
                index += 1
            if body[index] != indent + "...":
                _invalid()
            index += 1
        points.add(status, point_type == "suite")
    if parent is not None or pending or groups != {0: int(plan[2])}:
        _invalid()
    points.confirm(counts, typed=True)


def _node_spec(lines, counts):
    points = _NodePoints()
    groups = []
    for line in lines:
        if (_NODE_FOOTER_FIELD.fullmatch(line) or line == "TAP version 13"
                or _NODE_POINT.fullmatch(line.lstrip(" "))):
            _invalid()
        opening = _NODE_SPEC_GROUP.fullmatch(line)
        point = _NODE_SPEC_POINT.fullmatch(line)
        if opening:
            if len(opening[1]) != 2 * len(groups):
                _invalid()
            groups.append(opening[2] or "")
        elif point:
            depth, symbol, name, reason = point.groups()
            closing = len(depth) == 2 * (len(groups) - 1) and name == groups[-1]
            if closing:
                groups.pop()
            elif len(depth) != 2 * len(groups):
                _invalid()
            status = {"✔": "pass", "✖": "fail", "﹣": "skipped"}[symbol]
            if reason is not None and symbol != "﹣":
                status = "todo"
            points.add(status, closing)
        elif re.match(r" *(?:✔|✖|﹣|▶)(?: |$)", line):
            _invalid()
    if groups:
        _invalid()
    points.confirm(counts, typed=False)


def _node(lines):
    footer_width = len(_NODE_FIELDS) + 1
    footers = [(i, line[0]) for i, line in enumerate(lines[:-1])
               if line.startswith(("# tests ", "ℹ tests ")) and lines[i + 1].startswith(f"{line[0]} suites ")]
    if len(footers) != 1:
        _invalid()
    index, prefix = footers[0]
    counts, result = _node_footer(lines, index, prefix)
    if any(_NODE_FOOTER_FIELD.fullmatch(line) for line in lines[index + footer_width:]):
        _invalid()
    if prefix == "#":
        _node_tap(lines[:index], counts)
    else:
        _node_spec(lines[:index], counts)
    return result


_READERS = {"unittest": _unittest, "pytest": _pytest, "cargo": _cargo, "go": _go, "node": _node}


def evaluate(kind, text):
    """Return passed, failed and skipped counts, or raise a fixed ValueError."""
    if not isinstance(kind, str) or kind not in _READERS or not isinstance(text, str):
        _invalid()
    if kind == "go":
        # The caller supplies stdout alone for the JSON reporter.
        return _go(text.removesuffix("\n").split("\n"))
    lines = [line.rstrip(" \t\r") for line in _SGR.sub("", text).split("\n")]
    while lines and not lines[-1]:
        lines.pop()
    return _READERS[kind](lines)
