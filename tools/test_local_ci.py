"""Consumer tests for the Chrono Harness-backed local CI launcher."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch


VERIFY = Path(__file__).resolve().parents[1] / "skills/verify/scripts/local_ci.py"
GOOD = {"passed": 2, "failed": 0, "skipped": 0}
SAMPLE_UNITTEST = (
    "import unittest\n"
    "class Quota(unittest.TestCase):\n"
    "    def test_last_unit(self): self.assertEqual(1 - 1, 0)\n"
    "    def test_excess(self): self.assertLess(1 - 2, 0)\n"
)


class PortableTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="portable ci ")
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.env = os.environ.copy()
        self.env.pop("OPENCHRONO_PROJECT_DISPATCH", None)
        self.env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                        GIT_ALLOW_PROTOCOL="file", GIT_TERMINAL_PROMPT="0")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def write_harness_profile(self):
        self.write(".chrono-harness/ci/check.json", json.dumps({
            "schema": "chrono-ci-check/v3",
            "report_path": ".chrono-harness/state/collection/check.json",
            "policy": {"units": {"api": {"tests": ["test:api"]}}},
        }))
        return self.write(".chrono-harness/config.json", json.dumps({
            "schema_version": 5,
            "status": "active",
            "enforcement": "enabled",
            "runner": {"path": ".chrono-harness/bin/chrono-harness"},
            "canonical_check": {
                "operation": "validate.delta",
                "argv": [".chrono-harness/bin/chrono-harness", "check"],
                "profile": ".chrono-harness/ci/check.json",
                "inputs": {"local": {"operation": "prepare.check.local"}},
            },
        }))

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, env=self.env, timeout=10,
                                       stderr=subprocess.PIPE, text=True).strip()

    def commit(self, *paths):
        self.git("init", "-q")
        self.git("add", "--", *paths)
        self.git("-c", "user.name=Example", "-c", "user.email=test@example.invalid",
                 "commit", "-qs", "--no-gpg-sign", "-m", "Set up test consumer")
        return self.git("rev-parse", "HEAD")

    def invoke(self, action="check", *args, success=True, cwd=None, environ=None):
        reply = subprocess.run([sys.executable, "-IB", VERIFY, action, "--json", *args],
                               cwd=cwd or self.root, capture_output=True, timeout=15,
                               env=dict(self.env, **(environ or {})), text=True)
        self.assertEqual(reply.stderr, "")
        self.assertEqual(reply.returncode, 0 if success else 1, reply.stdout)
        self.assertNotIn("PRIVATE_EXAMPLE", reply.stdout)
        self.assertNotIn(str(self.root), reply.stdout)
        report = json.loads(reply.stdout)
        self.assertEqual(report["schema"], "openchrono-local-ci/v1")
        self.assertEqual(report["status"], ("planned" if action == "plan" else "passed") if success else "failed")
        return report

    def test_interrupt_before_the_first_reader_reaps_the_child(self):
        sys.path.insert(0, str(VERIFY.parent))
        try:
            import ci_process
        finally:
            sys.path.pop(0)
        child = Mock()
        child.stdout.closed = child.stderr.closed = False
        with patch.object(ci_process.subprocess, "Popen", return_value=child), \
                patch.object(ci_process.threading, "Thread", side_effect=KeyboardInterrupt), \
                patch.object(ci_process, "_stop") as stop, self.assertRaises(KeyboardInterrupt):
            ci_process.execute(["synthetic"], self.root, 5, separate=True)
        stop.assert_called_once_with(child)
        child.stdout.close.assert_called_once_with()
        child.stderr.close.assert_called_once_with()

    def test_another_interrupt_in_cleanup_still_closes_unowned_pipes(self):
        sys.path.insert(0, str(VERIFY.parent))
        try:
            import ci_process
        finally:
            sys.path.pop(0)
        child = Mock()
        child.stdout.closed = child.stderr.closed = False
        with patch.object(ci_process.subprocess, "Popen", return_value=child), \
                patch.object(ci_process.threading, "Thread", side_effect=KeyboardInterrupt("first")), \
                patch.object(ci_process, "_stop", side_effect=KeyboardInterrupt("second")), \
                self.assertRaisesRegex(KeyboardInterrupt, "second"):
            ci_process.execute(["synthetic"], self.root, 5, separate=True)
        child.stdout.close.assert_called_once_with()
        child.stderr.close.assert_called_once_with()

    def test_process_missing_tool_timeout_and_stream_limit(self):
        sys.path.insert(0, str(VERIFY.parent))
        try:
            import ci_process
        finally:
            sys.path.pop(0)
        with self.assertRaisesRegex(ci_process.Stopped, "missing"):
            ci_process.execute(["openchrono-missing-test-fixture"], self.root, 5)
        with self.assertRaisesRegex(ci_process.Stopped, "timed out"):
            ci_process.execute([sys.executable, "-IB", "-c", "import time; time.sleep(30)"], self.root, 0.2)
        with self.assertRaisesRegex(ci_process.Stopped, "stream limit"):
            ci_process.execute([sys.executable, "-IB", "-c", "print('a' * (8 * 1024 * 1024 + 1))"], self.root, 5)

    def test_committed_harness_removal_cannot_fall_back_to_discovery_against_base(self):
        self.write_harness_profile()
        self.write("test_example.py", SAMPLE_UNITTEST)
        base = self.commit(".chrono-harness/config.json", ".chrono-harness/ci/check.json", "test_example.py")
        (self.root / ".chrono-harness/config.json").unlink()
        (self.root / ".chrono-harness/ci/check.json").unlink()
        self.commit(".chrono-harness/config.json", ".chrono-harness/ci/check.json")
        for action in ("plan", "check"):
            self.assertIn("comparison base", self.invoke(action, "--base", base, success=False)["error"])

    def test_tracked_harness_missing_from_worktree_stops(self):
        cfg = self.write_harness_profile()
        self.write("test_example.py", SAMPLE_UNITTEST)
        self.commit(".chrono-harness/config.json", ".chrono-harness/ci/check.json", "test_example.py")
        cfg.rename(self.root / "pending")
        self.assertIn("missing", self.invoke("plan", success=False)["error"])

    def test_git_base_resolves_from_subfolder_and_refuses_overrides(self):
        self.write("unit/sentinel", "")
        self.write("test_quota.py", SAMPLE_UNITTEST)
        head = self.commit("test_quota.py", "unit/sentinel")
        run = self.invoke("check", "--base", "HEAD", cwd=self.root / "unit")
        self.assertEqual(run["head"], head)
        self.assertEqual(run["base"], head)
        self.invoke("plan", "--base=--help", success=False)
        self.invoke("plan", "--base", "missing-ref", success=False)
        self.invoke("plan", success=False, environ={"GIT_INDEX_FILE": "other"})
        self.invoke("plan", success=False, environ={"OPENCHRONO_PROJECT_DISPATCH": "1"})
        self.write("unit/.chrono-harness/config.json", "{}")
        self.assertIn("nested", self.invoke("plan", "--base", "HEAD", cwd=self.root / "unit",
                                           success=False)["error"])

    def test_competing_and_incomplete_registrations_stop(self):
        self.write(".chrono-harness/ci/check.json", "{}")
        self.assertIn("Incomplete", self.invoke("plan", success=False)["error"])
        self.write(".chrono-harness/config.json", "{}")
        self.assertIn("Harness registration", self.invoke("plan", success=False)["error"])
        driver = self.write(".agents/skills/verify/verify", "#!/bin/sh\nexit 0\n")
        driver.chmod(0o755)
        self.assertIn("conflict", self.invoke("plan", success=False)["error"])

    def test_caller_discovery_real_success_refusal_and_skip(self):
        self.write("test_quota.py", SAMPLE_UNITTEST)
        self.assertEqual(self.invoke("plan")["mode"], "discovered")
        self.assertEqual(self.invoke()["checks"][0]["tests"], GOOD)
        self.assertFalse((self.root / "__pycache__").exists())
        self.write("test_quota.py", SAMPLE_UNITTEST.replace("1 - 1", "2 - 1"))
        self.assertEqual(self.invoke(success=False)["checks"][0]["tests"]["failed"], 1)
        self.write("test_quota.py", SAMPLE_UNITTEST.replace("    def test_excess",
                                                            "    @unittest.skip('later')\n    def test_excess"))
        self.assertEqual(self.invoke(success=False)["checks"][0]["tests"]["skipped"], 1)
