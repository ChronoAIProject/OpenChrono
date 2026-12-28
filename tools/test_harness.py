"""Exercise the shared reader on synthetic, private project receipts."""

import copy
import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "skills/verify/scripts"))
import harness
from ci_plan import Step, Stopped, authority, build


HEAD = "a" * 40
BASE = "b" * 40
RUN = "c" * 64
PLAN = "d" * 64
PROFILE = ".chrono-harness/ci/default.json"
SLOT = harness.STATE + "report.json"
DIRECTORY = harness.STATE + "current.operations-" + RUN
STEP = Step("harness", ".", (harness.RUNNER, "check"), "harness", 10)


def encode(obj):
    return json.dumps(obj, sort_keys=True).encode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def success():
    return dict(exit_code=0, failure=None, owned_work_joined=True, stdout_complete=True,
                stderr_complete=True, stdout_sha256=digest(b"ok"), stderr_sha256=digest(b""))


class HarnessTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="consumer ")
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.host = dict(schema_version=5, status="active", enforcement="enabled",
                         runner=dict(path=harness.RUNNER),
                         canonical_check=dict(argv=list(STEP.run), profile=PROFILE, operation="validate.delta",
                                              inputs=dict(local=dict(operation="prepare"))))
        program = self.root / harness.RUNNER
        program.parent.mkdir(parents=True)
        program.touch(mode=0o755)
        self.fixture()

    def write(self, name, obj):
        data = encode(obj)
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return dict(path=name, length=len(data), sha256=digest(data))

    def fixture(self, *, empty=False, initial=False, grouped=True):
        root = str(self.root)
        base = None if initial else BASE
        schema = "chrono-ci-check/v3" if grouped else "chrono-ci-check/v2"
        self.profile = dict(schema=schema, policy={"units": {"unit": {}}} if grouped else {}, report_path=SLOT)
        self.write(harness.HOST, self.host)
        config = self.write(PROFILE, self.profile)["sha256"]
        entry = dict(cwd=root, argv=list(STEP.run))
        prep = dict(request=dict(host_config_sha256=digest(encode(self.host)), profile_sha256=config,
                                 source="local", selection={"kind": "all"}),
                    result=dict(scope=None, source="local", candidate=HEAD, base=base, initial=initial))
        self.request = dict(request_id=RUN, protocol="chrono-ci-judge/v1", candidate=HEAD, base=base,
                            host_root=root, initial=initial, config_path=PROFILE, config_sha256=config,
                            observations=dict(entry=entry, preparation=prep))
        binding = dict(base=base, candidate=HEAD, run=RUN, config=config, entry=entry, operation_state=DIRECTORY)
        tests = {} if empty else {"caller": {"operations": ["unit"]}}
        ops = [] if empty else ["unit"]
        self.plan = dict(schema="chrono-execution-plan/v2", identity=PLAN, binding=binding, root=root,
                         selected=tests, operations=[dict(method=dict(operation=name)) for name in ops])
        self.receipt = dict(operation="unit", digest="e" * 64, method="f" * 64, plan=PLAN, process=success())
        self.operation = dict(schema="chrono-project-operation-result/v1", operation="unit", state="completed",
                              status="passed", error=None, receipt=copy.deepcopy(self.receipt))
        self.state = dict(schema="chrono-project-execution-result/v1", terminal=True, state="returned",
                          plan=PLAN, tests={name: "passed" for name in tests}, operations=[])
        self.evidence = dict(plan=self.plan, operations=ops, selected=list(tests), blocked=[], scope=schema,
                             base=base, candidate=HEAD, changed_paths=["source"],
                             mode="initial-inventory" if initial else "delta",
                             execution_evidence_schema="chrono-ci-executions/v2",
                             executed=[] if empty else [dict(operation="unit", receipt=self.receipt)])
        if grouped:
            self.evidence.update(acceptance="global", assigned_elsewhere=[], execution_scope=None,
                                 global_selected=list(tests))
        self.results = [dict(id="ci.inventory", status="passed")]
        if not empty:
            self.results.append(dict(id="unit", status="passed", exit_code=0))
        self.report = dict(schema="chrono-check-report/v1", retained_report=harness.STATE + "original.json",
                           publication=dict(schema="chrono-report-publication/v1", slot=SLOT,
                                            exit_code=0, snapshot_failure=None),
                           request=self.request, judge=success(),
                           response=dict(request_id=RUN, protocol="chrono-ci-judge/v1",
                                         results=self.results, status="passed", evidence=self.evidence))
        self.seal()

    def seal(self):
        self.state["plan_original"] = self.write(DIRECTORY + "/plan.json", self.plan)
        if self.evidence["operations"]:
            self.state["operations"] = [self.write(DIRECTORY + ".operation-0/result.json", self.operation)]
        self.evidence["operation_state"] = self.write(DIRECTORY + "/result.json", self.state)

    def confirm(self, base=BASE):
        return harness._confirm(self.report, self.root, STEP, HEAD, base, encode(self.profile), encode(self.host))

    def test_registered_profile_and_selection(self):
        mode, commands = build(self.root, authority(self.root), None)
        self.assertEqual(mode, "harness")
        self.assertEqual(commands[0].run, STEP.run)
        self.assertEqual(self.confirm(), (BASE, 1))
        self.fixture(grouped=False)
        self.assertEqual(self.confirm(), (BASE, 1))
        self.evidence["execution_scope"] = "unit"
        with self.assertRaises(Stopped):
            self.confirm()
        self.fixture(empty=True)
        self.assertEqual(self.confirm(), (BASE, 0))

    def test_profile_outside_registration_or_in_state_is_refused(self):
        for path in ["other.json", harness.STATE + "check.json", ".chrono-harness/../other.json", "/outside"]:
            self.host["canonical_check"]["profile"] = path
            self.write(harness.HOST, self.host)
            with self.subTest(path=path), self.assertRaises(Stopped):
                harness.registered(self.root)

    def test_malformed_policy_stops_before_launch(self):
        for policy in (None, [], {}, {"units": []}, {"units": {}}, {"units": {"group": None}}):
            self.write(PROFILE, dict(self.profile, policy=policy))
            with self.subTest(policy=policy), patch.object(harness, "execute") as launch:
                with self.assertRaises(Stopped):
                    build(self.root, authority(self.root), None)
                with patch.object(harness, "git", return_value=""), self.assertRaises(Stopped):
                    harness.check(self.root, STEP, {}, HEAD, BASE)
                launch.assert_not_called()

    def test_failure_digest_identifies_only_new_diagnostic_bytes(self):
        failure = {"cause": "private child detail"}

        def publish(*args):
            self.write(SLOT, failure)
            return 7, b"private child output"

        with patch.dict(os.environ, {"CHRONO_CHECK_SOURCE": "local"}), \
                patch.object(harness, "git", return_value=""), patch.object(harness, "execute", side_effect=publish):
            for wanted in ({"exit": 7, "diagnostic_sha256": digest(encode(failure))}, {"exit": 7}):
                row = {}
                with self.assertRaisesRegex(Stopped, "Harness failed"):
                    harness.check(self.root, STEP, row, HEAD, BASE)
                self.assertEqual(row, wanted)

    def test_inventory_requires_root_commit(self):
        self.fixture(initial=True)
        with patch.object(harness, "git", return_value="tree abc\n\nmessage"):
            self.assertEqual(self.confirm(None), (None, 1))
            with self.assertRaises(Stopped):
                self.confirm()
        with patch.object(harness, "git", return_value="tree abc\nparent other\n\nmessage"):
            with self.assertRaises(Stopped):
                self.confirm(None)

    def test_empty_delta_needs_matching_local_trees_and_no_operations(self):
        self.fixture(empty=True)
        self.evidence["changed_paths"] = []
        with patch.object(harness, "git", return_value="1" * 40) as query:
            self.assertEqual(self.confirm(), (BASE, 0))
            self.assertEqual([call.args[-1] for call in query.call_args_list],
                             [BASE + "^{tree}", HEAD + "^{tree}"])
        for trees in [(None, None), ("", ""), ("bad", "bad"), ("1" * 40, "2" * 40)]:
            with self.subTest(trees=trees), patch.object(harness, "git", side_effect=trees):
                with self.assertRaises(Stopped):
                    self.confirm()
        self.fixture()
        self.evidence["changed_paths"] = []
        with patch.object(harness, "git", return_value="1" * 40), self.assertRaises(Stopped):
            self.confirm()

    def test_plan_and_request_binding(self):
        for target, key, value in [
            ("request", "candidate", BASE), ("request", "base", HEAD), ("request", "scope", "partial"),
            ("request", "config_path", "different"), ("request", "initial", 0),
            ("evidence", "acceptance", "unit-only"),
            ("evidence", "assigned_elsewhere", ["caller"]), ("evidence", "blocked", ["caller"]),
            ("evidence", "execution_scope", "unit"), ("evidence", "global_selected", []),
            ("evidence", "changed_paths", []), ("evidence", "selected", ["caller", "caller"]),
            ("evidence", "executed", []), ("evidence", "operations", ["unit", "unit"]),
            ("receipt", "plan", RUN), ("receipt", "digest", ""), ("receipt", "method", None),
            ("report", "schema", "chrono-check-report/v2"),
        ]:
            with self.subTest(target=target, field=key):
                self.fixture()
                getattr(self, target)[key] = value
                self.seal()
                with self.assertRaises(Stopped):
                    self.confirm()
        self.fixture()
        with self.assertRaises(Stopped):
            self.confirm("0" * 40)
        self.plan["binding"]["run"] = PLAN
        self.seal()
        with self.assertRaises(Stopped):
            self.confirm()

    def test_matching_null_plan_links_are_not_an_identity(self):
        for value in (None, "", "z" * 64, True, 42):
            self.plan["identity"] = self.receipt["plan"] = self.state["plan"] = value
            self.operation["receipt"]["plan"] = value
            self.seal()
            with self.subTest(identity=value), self.assertRaises(Stopped):
                self.confirm()

    def test_failed_skipped_and_incomplete_execution(self):
        for field, value in [("exit_code", 1), ("exit_code", False), ("exit_signal", 9),
                             ("failure", "cancelled"), ("stdout_complete", False),
                             ("stderr_complete", False), ("owned_work_joined", False),
                             ("stderr_sha256", "9" * 64)]:
            self.fixture()
            self.receipt["process"][field] = value
            with self.subTest(field=field), self.assertRaises(Stopped):
                self.confirm()
        for target, key, value in [
            ("state", "terminal", False), ("state", "state", "running"),
            ("state", "tests", {"caller": "skipped"}), ("operation", "state", "cancelled"),
            ("operation", "error", "timeout"), ("operation", "status", "failed"),
        ]:
            self.fixture()
            getattr(self, target)[key] = value
            self.seal()
            with self.subTest(target=target, field=key), self.assertRaises(Stopped):
                self.confirm()
        self.fixture()
        self.results[1]["status"] = "skipped"
        with self.assertRaises(Stopped):
            self.confirm()

    def test_missing_stale_or_damaged_originals(self):
        for name in (DIRECTORY + "/result.json", DIRECTORY + "/plan.json",
                     DIRECTORY + ".operation-0/result.json"):
            self.fixture()
            path = self.root / name
            data = path.read_bytes()
            path.write_bytes(b"x" * len(data))
            with self.subTest(name=name), self.assertRaises(Stopped):
                self.confirm()
            path.unlink()
            with self.assertRaises(Stopped):
                self.confirm()
        self.fixture()
        self.evidence["operation_state"]["sha256"] = None
        with self.assertRaises(Stopped):
            self.confirm()

    def test_registered_untracked_outputs_and_tracked_changes(self):
        paths = ["result.tmp", "out/"]
        self.host["artifacts"] = [dict(path=name, tracked=False) for name in paths]
        self.profile["policy"]["artifacts"] = paths
        for record, ok in [("", True), ("?? result.tmp\0?? out/a b\0", True),
                           ("?? result.tmp.bak\0", False), ("?? output/a\0", False),
                           (" M out/changed\0", False), ("A  result.tmp\0", False),
                           ("?? out/a\nb\0?? wrong\0", False)]:
            with self.subTest(record=record), patch.object(harness, "git", return_value=record):
                self.assertIs(harness._clean(self.root, self.host, self.profile), ok)
        self.host["artifacts"][0]["tracked"] = True
        with patch.object(harness, "git", return_value="?? result.tmp\0"):
            self.assertFalse(harness._clean(self.root, self.host, self.profile))

    def test_published_original_and_freshness(self):
        def publish(*args):
            self.write(SLOT, self.report)
            self.write(self.report["retained_report"], self.report)
            return 0, ("Original report: " + self.report["retained_report"] + "\n").encode()

        row = {}
        with patch.dict(os.environ, {"CHRONO_CHECK_SOURCE": "local"}), \
                patch.object(harness, "git", return_value=""), patch.object(harness, "execute", side_effect=publish):
            harness.check(self.root, STEP, row, HEAD, BASE)
            self.assertEqual((row["host_status"], row["operations"]), ("passed", 1))
            with self.assertRaisesRegex(Stopped, "fresh"):
                harness.check(self.root, STEP, {}, HEAD, BASE)
            self.report["schema"] = "chrono-check-reference/v1"
            with self.assertRaisesRegex(Stopped, "unverified"):
                harness.check(self.root, STEP, {}, HEAD, BASE)
