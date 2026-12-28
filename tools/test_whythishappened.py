"""Verify the diagnostic workflow with synthetic data and no production credentials."""

from contextlib import redirect_stderr, redirect_stdout
from datetime import datetime, timezone
from importlib.util import module_from_spec, spec_from_file_location
from io import StringIO
import json
import os
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

import kit


DIRECTORY = Path(__file__).resolve().parents[1] / "skills" / "whythishappened"
spec = spec_from_file_location("chrono_logs", DIRECTORY / "scripts" / "chrono_logs.py")
logs = module_from_spec(spec)
spec.loader.exec_module(logs)
START, END = "2026-01-10T09:00:00Z", "2026-01-10T09:05:00Z"
WINDOW = ["history", "--start", START, "--end", END]
PRIVATE = "synthetic-private-content"
VIEWER_PERMISSIONS = ["account.self", "app.view", "status.read", "history.read",
                      "files.list", "logs.read", "metrics.read", "traces.read"]


def configured(**updates):
    return dict({"id": "connection-a", "catalog_service_slug": "chrono-cd", "slug": "chrono-cd",
                 "catalog_service_id": "chrono-catalog",
                 "service_type": "http", "is_active": True, "credential_missing": False,
                 "connected": True, "status": "active", "connection_status": None,
                 "credential_source": {"type": "personal"}, "label": PRIVATE}, **updates)


def rows(*records, **changes):
    data = {"lines": [{"_time": START, "chrono_owner_id": "sample-subject",
                       "chrono_app_id": "catalog-id", **item} for item in records],
            "service": "api", "start": START, "end": END, "query": "*", "count": len(records),
            "limit": 100, "truncated": False}
    return {**data, **changes}


def grant_view(app_id, role="viewer", **changes):
    # The writer returns GrantView, with no expires_at for a permanent person grant.
    view = {"id": "grant-" + role, "version": 1, "schema_version": 2,
            "principal_type": "person", "principal_id": "sample-subject",
            "role": role, "app_id": app_id, "path_prefix": "", "content_types": [],
            "expired": False, "expires_soon": False}
    return {**view, **changes}


class ReaderTests(unittest.TestCase):
    def setUp(self):
        self.target = {"environment": "preview", "project": "sample", "app": "catalog",
                       "service": "api", "profile": "example", "scope": "personal",
                       "subject": "sample-subject", "agent_key_id": "key",
                       "catalog_service_id": "chrono-catalog"}
        self.user = {"id": "sample-subject", "credential_type": "agent_key", "agent_key_id": "key",
                     "scopes": ["proxy"], "allow_all_services": False, "status": "active",
                     "allowed_service_ids": ["connection-a"]}
        self.rows = [configured()]
        self.account = {"subject": "sample-subject", "owner_type": "person", "can_deploy": False,
                        "namespace": "test-ns"}
        self.app = {"app_id": "catalog-id", "name": "catalog", "project": "sample",
                    "owner": "sample-subject", "namespace": "test-ns"}
        self.result = {"service": "api", "pods": [{"pod": "api-a", "logs": PRIVATE}]}
        self.replies = {}
        self.env = {}

    def fake(self, command):
        self.assertEqual(command[0], "nyxid")
        options = ["--base-url", "https://api.nyxid.ai", "--output", "json"]
        if self.target["profile"] is not None:
            options.extend(["--profile", "example"])
        self.assertEqual(command[-len(options):], options)
        invocation = command[1:-len(options)]
        self.commands.append(invocation)
        if invocation == ["whoami"]:
            reply = self.user
        elif invocation == ["service", "list"]:
            reply = {"keys": self.rows}
        else:
            self.assertEqual(invocation[:3], ["proxy", "request", "chrono-cd"])
            self.assertEqual(invocation[4:7], ["--method", "GET", "--via-service"])
            self.assertEqual(invocation[8:], ["--envelope"])
            path = invocation[3]
            if path.startswith("api/v1/account"):
                body = self.account
            elif "/logs?" in path:
                body = self.result
            else:
                self.assertTrue(path.startswith("api/v1/projects/sample/apps/catalog?"))
                body = self.app
            reply = {"body": body, "status": 200, "headers": {"x-request-id": PRIVATE}}
        value = self.replies.get(len(self.commands), reply)
        if isinstance(value, tuple):
            return value
        return 0, json.dumps(value).encode(), PRIVATE.encode()

    def invoke(self, *args, exit_code=0, stdin=None):
        self.commands = []
        output, err = StringIO(), StringIO()
        command = ["chrono_logs.py", "--environment", "preview", *args]
        raw = json.dumps(self.target) if stdin is None else stdin
        with patch.object(sys, "argv", command), patch.object(sys, "stdin", StringIO(raw)), \
                patch.dict(os.environ, self.env, clear=True), patch.object(logs, "invoke", self.fake), \
                patch.object(logs.subprocess, "Popen", side_effect=AssertionError), \
                redirect_stdout(output), redirect_stderr(err):
            if exit_code:
                with self.assertRaises(SystemExit) as stop:
                    logs.main()
                self.assertEqual(stop.exception.code, exit_code)
            else:
                logs.main()
        self.assertNotIn(PRIVATE, output.getvalue() + err.getvalue() + str(self.commands))
        if exit_code:
            self.assertEqual(output.getvalue(), "")
            return err.getvalue()
        self.assertEqual(err.getvalue(), "")
        return json.loads(output.getvalue())

    def test_preflight_does_not_read_logs(self):
        self.assertEqual(self.invoke("check")["logs"], "not read")
        self.assertEqual(self.commands[:2], [["whoami"], ["service", "list"]])
        self.assertEqual([c[3] for c in self.commands[2:-1]], [
            "api/v1/account", "api/v1/projects/sample/apps/catalog?view=identity"])
        self.target["profile"] = None
        self.assertEqual(self.invoke("check")["app"], "matched")

    def test_invalid_readiness_evidence_blocks_proxy(self):
        for reason in ([], False, 0, {}, "offline"):
            self.rows[0]["execution_unavailable_reason"] = reason
            self.assertIn("not ready", self.invoke("check", exit_code=1))
            self.assertEqual(self.commands, [["whoami"], ["service", "list"]])

    def test_malformed_or_ambiguous_input_is_local(self):
        for blob in ("", "{", "null", "[]", "x" * 8193,
                     '{"environment":"preview",' + json.dumps(self.target)[1:]):
            self.invoke("check", exit_code=1, stdin=blob)
            self.assertFalse(self.commands)
        for issue in ({"environment": "production"}, {"project": "a/b"}, {"service": ".."},
                      {"app": "value?org=foo"}, {"profile": ""}, {"scope": "internal"},
                      {"scope": "internal:example"}, {"scope": "org:internal"}, {"connection": ""},
                      {"subject": ""}, {"viewer": True}, {"token": PRIVATE}, {"pod": ""},
                      {"match": {"trace_id": PRIVATE}}, {"app_id": ""}):
            self.invoke("check", exit_code=1, stdin=json.dumps({**self.target, **issue}))
            self.assertFalse(self.commands)

    def test_never_widen_empty_pod_or_selector(self):
        for options in (["live", "--pod", ""], ["live", "--previous"], ["live", "--pod", "other-aaa"],
                        ["check", "--pod", "api-a"], ["history"], [*WINDOW, "--pod", "api-a"],
                        ["live", "--start", ""], ["live", "--preset", "all"],
                        ["history", "--start", START, "--end", START],
                        ["history", "--start", END, "--end", START],
                        ["history", "--start", START, "--end", "2026-03-10T09:05:00Z"],
                        ["history", "--start", START, "--end", "2026-01-10T09:06:00+05:00"],
                        ["history", "--start", "2026-02-30T00:00:00Z", "--end", END]):
            with self.subTest(options=options):
                self.invoke(*options, exit_code=1)
                self.assertFalse(self.commands)
        for options in (["check", "--environment=production"], [*WINDOW, "--end", END],
                        ["live", "--pod", "api-a", "--pod=api-b"], ["check", "--env", "other"],
                        ["history", "--preset", PRIVATE], [PRIVATE], ["check", "--" + PRIVATE]):
            self.invoke(*options, exit_code=2)
            self.assertFalse(self.commands)

    def test_no_ambient_identity_switch(self):
        for name in ("NYXID_ACCESS_TOKEN", "NYXID_API_KEY", "NYXID_PROFILE", "NYXID_URL"):
            self.env = {name: PRIVATE}
            self.invoke("live", exit_code=1)
            self.assertFalse(self.commands)

    def test_no_ordinary_provisioning_or_unscoped_agent(self):
        self.target["connection"] = "connection-a"
        valid = self.user
        for user in ({}, {"id": "sample-subject"}, {**valid, "status": "expired"},
                     {**valid, "id": "wrong"}, {**valid, "scopes": ["read"]},
                     {**valid, "allowed_service_ids": []}, {**valid, "allow_all_services": True}):
            self.user = user
            self.invoke("live", exit_code=1)
            self.assertEqual(self.commands, [["whoami"]])
        self.user = {**valid, "allowed_service_ids": ["connection-b"]}
        self.invoke("live", exit_code=1)
        self.assertEqual(len(self.commands), 2)

    def test_connection_gate_fails_before_proxy(self):
        for options in ([], [configured(catalog_service_slug="other")], [configured(is_active=False)],
                        [configured(connected=False)], [configured(credential_missing=True)],
                        [configured(credential_source=None)], [configured(status="expired")],
                        [configured(credential_source={"type": "org", "allowed": False})],
                        [configured(status="revoked")], [configured(status="pending_auth")],
                        [configured(service_type="ssh")], [configured(connection_status="expired")],
                        [configured(node_id="node", node_status="offline")],
                        [configured(execution_unavailable_reason=PRIVATE)],
                        [configured(), configured(id="connection-b")]):
            self.rows = options
            self.invoke("live", exit_code=1)
            self.assertEqual(len(self.commands), 2)
        self.rows = [configured(), configured(catalog_service_slug=None, id="custom")]
        self.assertEqual(self.invoke("check")["connection"], "present")

    def test_scoped_person_and_app_identity_are_pinned(self):
        self.target.update(scope="org:example", connection="connection-b", app_id="catalog-id")
        self.user.update(allow_all_services=True, allowed_service_ids=[])
        self.rows += [configured(id="connection-b", credential_source={"type": "org", "allowed": True})]
        self.account.update(owner_type="org")
        self.app.update(owner="example")
        self.invoke("live")
        self.assertEqual([c[7] for c in self.commands[2:-1]], ["connection-b"] * 4)
        self.assertEqual([c[3] for c in self.commands[2:-1]], [
            "api/v1/account?org_id=example", "api/v1/projects/sample/apps/catalog?org_id=example&view=identity",
            "api/v1/projects/sample/apps/catalog/logs?org_id=example&service=api&tail=100",
            "api/v1/projects/sample/apps/catalog?org_id=example&view=identity"])
        self.target.update(scope="internal:example", bound_namespace="example")
        self.app.update(owner="internal:example", namespace="example")
        self.account.update(namespace="example")
        self.account.update(owner_type="internal")
        self.invoke("live")
        self.assertTrue(all("org_id=internal%3Aexample" in c[3] for c in self.commands[2:-1]))

    def test_wrong_subject_owner_or_app_aborts(self):
        for i, body in ((3, {**self.account, "subject": "wrong"}), (3, {**self.account, "owner_type": "org"}),
                        (4, {**self.app, "project": "other"}), (4, {**self.app, "namespace": "wrong"}),
                        (4, {**self.app, "owner": "wrong"}), (6, {**self.app, "app_id": "replacement"})):
            self.replies = {i: {"status": 200, "body": body}}
            self.invoke("live", exit_code=1)
            self.assertEqual(len(self.commands), i)

    def test_grant_and_restricted_view_only(self):
        self.target.update(scope="org:example", app_id="viewer-app", viewer=True)
        self.account = {"org_id": "example", "app_id": "viewer-app",
                        "permissions": [p for p in VIEWER_PERMISSIONS if p != "logs.read"],
                        "grants": [grant_view("viewer-app")]}
        self.invoke("live", exit_code=1)
        self.assertEqual(len(self.commands), 3)
        self.account["permissions"].append("logs.read")
        self.app = {"app_id": "viewer-app", "name": "catalog", "project": "sample", "generation": 3,
                    "revision": 12, "services": ["api"]}
        self.result = {"service": "api", "previous": False, "pods": [
            {"pod": "api-a", "count": 2, "levels": ["INFO", "ERROR"]}]}
        result = self.invoke("live")
        self.assertEqual(len(self.commands), 7)
        self.assertEqual(self.commands[2][3], "api/v1/account?org_id=example&app_id=viewer-app")
        self.assertEqual(result["levels"], {"INFO": 1, "ERROR": 1})
        self.assertEqual(result["text_unavailable"], 2)
        self.assertIn("missing_text", result["gaps"])
        self.result["pods"][0]["logs"] = PRIVATE
        self.invoke("live", exit_code=1)
        self.result = {"count": 1, "lines": [{"time": START, "pod": "api-a-b", "level": "WARN"}],
                       "truncated": False}
        self.assertEqual(self.invoke(*WINDOW)["levels"], {"WARN": 1})
        self.result["lines"][0]["_msg"] = PRIVATE
        self.invoke(*WINDOW, exit_code=1)
        self.result = rows({"_msg": PRIVATE})
        self.invoke(*WINDOW, exit_code=1)
        self.target["match"] = {"event": "attempt"}
        self.invoke(*WINDOW, exit_code=1)
        self.assertFalse(self.commands)

    def test_truncated_or_missing_text_is_explicit(self):
        self.result = rows({"_msg": json.dumps({"level": 50, "details": PRIVATE, "duration_ms": 350,
                                               "rows_returned": 10000, "query_ms": 9})},
                           {"_msg": PRIVATE, "level": PRIVATE, "app.duration_ms": "420"},
                           {"app.level": "warning", "duration_ms": -3, "query_ms": True}, truncated=True)
        self.result["query"] = "i(warn) OR i(warning)"
        answer = self.invoke(*WINDOW, "--preset", "warnings")
        self.assertEqual(answer["levels"], {"ERROR": 1, "WARN": 1, "UNKNOWN": 1})
        self.assertEqual(answer["metrics"]["duration_ms"], {"min": 350, "max": 420, "count": 2})
        self.assertEqual(answer["metrics"]["query_ms"]["count"], 1)
        self.assertTrue(answer["truncated"])
        self.assertEqual(answer["text_unavailable"], 1)
        self.result = rows(truncated=True)
        self.assertEqual(self.invoke(*WINDOW)["gaps"], ["narrow_window", "no_observations"])

    def test_history_validation(self):
        for body in (rows(count=False), rows(count=1), rows(limit=101), rows(start=END),
                     rows(end=START), rows(service=None), rows(truncated=None), rows(*([{}] * 101)),
                     rows({"chrono_app_id": "retired"}), rows({"chrono_owner_id": "wrong"}),
                     rows({"_time": "2026-01-10T09:05:00.000000001Z"}), rows({"_time": 0})):
            self.result = body
            self.invoke(*WINDOW, exit_code=1)
        self.result = rows({"_time": "2026-01-10T09:00:00.123456789Z", "_msg": PRIVATE})
        self.assertEqual(self.invoke(*WINDOW)["observed"], 1)

    def test_exact_correlation_excludes_substrings_and_mismatched_fields(self):
        for field in ("event", "request_id", "trace_id"):
            self.target["match"] = {field: PRIVATE}
            self.result = rows({"_msg": json.dumps({field: PRIVATE + "0", "level": "ERROR"})},
                               {"_msg": json.dumps({field: PRIVATE, "level": "INFO"})},
                               {"app." + field: PRIVATE, "app.level": "WARN"},
                               {field: PRIVATE, "app." + field: "other"},
                               {"_msg": PRIVATE})
            reply = self.invoke(*WINDOW)
            self.assertEqual(reply["observed"], 5)
            self.assertEqual(reply["selected"], 2)
            self.assertEqual(reply["unfilterable"], 2)
            self.assertEqual(reply["ambiguous"], 1)
            self.assertIn("ambiguous_record", reply["gaps"])
            self.assertIn("match_field_unavailable", reply["gaps"])
            self.assertEqual(reply["levels"], {"INFO": 1, "WARN": 1})

    def test_previous_instance_needs_a_stable_result(self):
        self.result.update(previous=True, pods=[])
        options = ["live", "--pod", "api-a", "--previous"]
        for reason in ("no_previous_instance", "changed_during_read", None):
            if reason:
                self.result["reason"] = reason
            else:
                self.result.pop("reason")
            error = self.invoke(*options, exit_code=1)
            self.assertIn(reason or "visible replica", error)
        pod = {"pod": "api-a", "logs": PRIVATE + '\n{"level":"INFO","duration_ms":1}\n'}
        self.result.update(pods=[pod])
        self.invoke(*options, exit_code=1)
        pod.update(uid=PRIVATE, app_restarts=2)
        self.target["match"] = {"contains": PRIVATE}
        answer = self.invoke(*options)
        self.assertEqual(answer["observed"], 2)
        self.assertEqual(answer["selected"], 1)
        self.assertEqual(answer["metrics"], {})
        self.assertIn("confirm_restart_and_timestamps", answer["gaps"])
        self.assertEqual(parse_qs(urlsplit(self.commands[4][3]).query),
                         {"pod": ["api-a"], "previous": ["true"], "service": ["api"], "tail": ["100"]})

    def test_failures_are_terminal_and_redacted(self):
        for index, value, expected in (
            (1, (3, b"", PRIVATE.encode()), "rejected"),
            (2, [], "unexpected"),
            (3, {"status": 200, "body": {"error": PRIVATE}}, "refused"),
            (3, {"status": 403, "body": {}}, "refused"),
            (5, (2, b'{"status":"pending"}', PRIVATE.encode()), "Approvals"),
            (5, (1, b"", b"proxy app-404 failed (HTTP 503 Service Unavailable)"), "log GET failed"),
            (5, {"status": 503, "body": {"reason": PRIVATE}}, "unexpected response"),
            (5, (0, PRIVATE.encode(), b""), "unrecognized"),
            (5, (0, b'{"status":200,"status":401}', b""), "duplicate")):
            self.replies = {index: value}
            error = self.invoke("live", exit_code=1)
            self.assertIn(expected, error)
            self.assertEqual(len(self.commands), index)

    def test_failed_get_reports_only_stage_and_fixed_diagnostic(self):
        for index, stage in ((3, "account"), (4, "app identity"), (5, "log"), (6, "app recheck")):
            with self.subTest(stage=stage):
                for status in (401, 403, 404, 409, 429, 503):
                    output = json.dumps({"status": status, "body": PRIVATE}).encode()
                    self.replies = {index: (1, output, f"HTTP {status}: {PRIVATE}".encode())}
                    error = self.invoke("live", exit_code=1)
                    self.assertEqual(error, f"Stopped: {stage} GET failed, "
                                            "check the selected connection and permissions\n")
                    self.assertEqual(len(self.commands), index)
                self.replies = {index: (2, b'{"status":"pending"}', PRIVATE.encode())}
                error = self.invoke("live", exit_code=1)
                self.assertIn(stage + " GET failed", error)
                self.assertIn("Approvals", error)
                self.assertEqual(len(self.commands), index)
                for reply in ({"status": "503", "body": {"error": PRIVATE}},
                              {"status": 503, "body": {"reason": PRIVATE}},
                              {"status": 200, "body": PRIVATE},
                              {"status": 200, "body": {"error": PRIVATE}},
                              (0, PRIVATE.encode(), b"")):
                    self.replies = {index: reply}
                    error = self.invoke("live", exit_code=1)
                    self.assertIn(stage + " GET failed", error)
                    self.assertNotIn("HTTP", error)
                    self.assertEqual(len(self.commands), index)

    def test_bind_catalog_and_saved_identity(self):
        for field in ("agent_key_id", "catalog_service_id"):
            self.invoke("live", stdin=json.dumps({k: v for k, v in self.target.items() if k != field}),
                        exit_code=1)
            self.assertEqual(self.commands, [])
        for index in (1, 5):
            self.replies = {index: {**self.user, "agent_key_id": "other-key"}}
            error = self.invoke("check", exit_code=1)
            if index == 1:
                self.assertIn("use an existing non-provisioning inventory", error)
            else:
                self.assertIn("profile changed during the read, evidence withheld", error)
            self.assertEqual(len(self.commands), index)
        self.replies = {}
        for catalog in ("unknown", None):
            self.rows = [configured(catalog_service_id=catalog)]
            self.invoke("live", exit_code=1)
            self.assertEqual(len(self.commands), 2)
        self.rows = [configured(), configured(id="another", catalog_service_id="other")]
        self.invoke("live")
        self.assertEqual(self.commands[-1], ["whoami"])
        for field, value in (("scopes", ["proxy", "read"]), ("agent_key_id", "other-key"),
                             ("id", "other-subject"), ("credential_type", "account"),
                             ("status", "expired")):
            self.replies = {7: {**self.user, field: value}}
            self.assertIn("profile changed during the read, evidence withheld",
                          self.invoke("live", exit_code=1))
            self.assertEqual(len(self.commands), 7)

    def test_internal_namespace_and_projections(self):
        self.app["cluster"] = "us-west"
        self.invoke("check")
        self.app["configuration"] = PRIVATE
        self.invoke("check", exit_code=1)
        self.app.pop("configuration")
        self.target.update(scope="internal:team", bound_namespace="team")
        self.app["owner"] = "internal:team"
        self.account["owner_type"] = "internal"
        self.invoke("check", exit_code=1)
        self.assertEqual(len(self.commands), 4)

    def test_reject_malformed_viewer_projections(self):
        self.target.update(scope="org:example", viewer=True, app_id="id")
        self.account = {"org_id": "example", "app_id": "id",
                        "permissions": VIEWER_PERMISSIONS[:]}
        self.app = {"app_id": "id", "name": "catalog", "project": "sample", "generation": 2,
                    "revision": 4, "services": ["api"]}
        self.invoke("check", exit_code=1)
        self.account["grants"] = [grant_view("id")]
        self.invoke("check")
        for extra in ({"generation": None}, {"revision": []}, {"revision": True},
                      {"services": ["api", 2]}, {"services": ["api", "api"]}):
            self.replies = {4: {"status": 200, "body": {**self.app, **extra}}}
            self.invoke("check", exit_code=1)

    def test_viewer_account_grants_match_person_app_and_permissions(self):
        self.target.update(scope="org:example", viewer=True, app_id="id")
        viewer = grant_view("id")
        uploader = grant_view("id", "uploader", path_prefix="files/", content_types=["application/pdf"])
        editor = grant_view("id", "editor", path_prefix="docs/", content_types=["application/pdf"])
        deployer = grant_view("id", "deployer", service="api")
        operator = grant_view("id", "operator")
        self.account = {"org_id": "example", "app_id": "id", "permissions": VIEWER_PERMISSIONS[:],
                        "grants": [viewer]}
        self.app = {"app_id": "id", "name": "catalog", "project": "sample", "generation": 2,
                    "revision": 4, "services": ["api"]}
        self.assertEqual(self.invoke("check")["service"], "listed")
        self.assertEqual(len(self.commands), 5)

        class Clock(datetime):
            @classmethod
            def now(cls, tz):
                return cls(2026, 1, 10, 9, 0, tzinfo=timezone.utc).astimezone(tz)

        for grants, permissions in (
            ([operator], VIEWER_PERMISSIONS + ["app.restart", "alerts.mutes", "alerts.test"]),
            ([uploader, editor, deployer, viewer],
             VIEWER_PERMISSIONS + ["files.add", "files.delete", "files.replace", "image.deploy"]),
            ([grant_view("id", expires_at="2026-01-10T09:00:01Z", expires_soon=True)], VIEWER_PERMISSIONS),
            ([grant_view("id", expires_at="2026-01-10T10:00:00.001+01:00",
                         expires_soon=True)], VIEWER_PERMISSIONS),
        ):
            self.account.update(grants=grants, permissions=permissions)
            with patch.object(logs, "datetime", Clock):
                self.assertEqual(self.invoke("check")["account"], "matched")
            self.assertEqual(len(self.commands), 5)

        self.account["permissions"] = VIEWER_PERMISSIONS[:]
        malformed = [[], [uploader, editor, deployer], [None], [{}], [viewer, viewer]]
        for field in ("role", "app_id", "principal_type", "principal_id", "schema_version", "version", "id", "expired"):
            malformed.append([{k: v for k, v in viewer.items() if k != field}])
        for field, value in (("role", "other"), ("role", {}), ("app_id", "other"),
                             ("principal_type", "service_account"), ("principal_id", "other"),
                             ("schema_version", 1), ("schema_version", 2.0),
                             ("version", 0), ("version", True), ("version", 1.0), ("id", ""),
                             ("expired", True), ("expired", 0),
                             ("expires_at", None), ("expires_at", "not-a-time"),
                             ("expires_at", "2099-01-01T00:00:00"),
                             ("expires_at", "2026-01-10T09:00:00Z"),
                             ("expires_at", "0001-01-01T00:00:00Z"),
                             ("expires_at", "2000-01-01T00:00:00Z")):
            malformed.append([{**viewer, field: value}])
        malformed.append([viewer, {**uploader, "app_id": "other"}])
        for grants in malformed:
            with self.subTest(grants=grants):
                self.account["grants"] = grants
                with patch.object(logs, "datetime", Clock):
                    error = self.invoke("check", exit_code=1)
                self.assertIn("no matching app viewer grant for logs", error)
                self.assertEqual(len(self.commands), 3)
        self.account["grants"] = [viewer]
        for permission in (None, 2, {}, []):
            self.account["permissions"] = VIEWER_PERMISSIONS + [permission]
            self.assertIn("no matching app viewer grant for logs", self.invoke("check", exit_code=1))
            self.assertEqual(len(self.commands), 3)

    def test_viewer_history_and_live_use_distinct_pods_and_projected_levels(self):
        self.target.update(scope="org:example", viewer=True, app_id="id")
        self.account = {"org_id": "example", "app_id": "id", "permissions": VIEWER_PERMISSIONS[:],
                        "grants": [grant_view("id")]}
        self.app = {"app_id": "id", "name": "catalog", "project": "sample", "generation": 2,
                    "revision": 4, "services": ["api"]}
        levels = ["TRACE", "DEBUG", "INFO", "WARN", "ERROR", "FATAL", "UNKNOWN"]
        history = {"lines": [{"pod": "api-a-b", "time": START, "level": level} for level in levels],
                   "count": len(levels), "truncated": False}
        self.result = history
        self.assertEqual(self.invoke(*WINDOW)["levels"], dict.fromkeys(levels, 1))
        for name in ("api-a", "api-a-b-c", "api-a.b-c", "other-a-b"):
            with self.subTest(history_pod=name):
                self.result = {**history, "lines": [{**row, "pod": name} for row in history["lines"]]}
                self.invoke(*WINDOW, exit_code=1)
                self.assertEqual(len(self.commands), 7)
        for level in ("info", "WARNING", "50", 50, {}, [], None, "other"):
            self.result = {**history, "lines": [{**row, "level": level} for row in history["lines"]]}
            self.invoke(*WINDOW, exit_code=1)
            self.assertEqual(len(self.commands), 7)

        live = {"service": "api", "previous": False, "pods": [
            {"pod": "api-a", "count": len(levels), "levels": levels},
            {"pod": "api-b-c", "count": 0, "levels": []}]}
        self.result = live
        self.assertEqual(self.invoke("live")["levels"], dict.fromkeys(levels, 1))
        for name in ("api-a.b", "api-", "other-a-b"):
            self.result = {**live, "pods": [{**live["pods"][0], "pod": name}]}
            self.invoke("live", exit_code=1)
            self.assertEqual(len(self.commands), 7)
        self.invoke("live", "--pod", "api-a.b", exit_code=1)
        self.assertEqual(self.commands, [])
        for level in ("info", "WARNING", "50", 50, {}, [], None, "other"):
            self.result = {**live, "pods": [{"pod": "api-a", "count": 1, "levels": [level]}]}
            self.invoke("live", exit_code=1)
            self.assertEqual(len(self.commands), 7)
        self.result = {"service": "api", "previous": True, "pods": [
            {"pod": "api-a", "count": 1, "levels": ["UNKNOWN"]}]}
        answer = self.invoke("live", "--previous", "--pod", "api-a")
        self.assertEqual(answer["levels"], {"UNKNOWN": 1})
        self.assertIn("tail_only", answer["gaps"])
        self.assertIn("confirm_restart_and_timestamps", answer["gaps"])

    def test_verify_placement_preset_and_order(self):
        sample = {"kubernetes.pod_name": "api-a-1", "kubernetes.pod_namespace": "test-ns",
                  "_msg": "ok"}
        self.result = rows(sample)
        self.assertEqual(self.invoke(*WINDOW)["gaps"], [])
        for problem in (rows({**sample, "kubernetes.pod_namespace": "other"}),
                        rows({**sample, "kubernetes.pod_name": "other-a-1"}), rows(sample, limit=100.0),
                        rows(sample, query="irrelevant"), rows(sample, {**sample, "_time": END})):
            self.result = problem
            self.invoke(*WINDOW, exit_code=1)
        self.result = rows({**sample, "kubernetes.pod_name": "api-backup-nightly-123-a",
                            "kubernetes.container_name": "sidecar"})
        self.invoke(*WINDOW, exit_code=1)
        self.result = rows({"_msg": "no placement fields"})
        self.assertIn("check_historical_placement", self.invoke(*WINDOW)["gaps"])

    def test_scheduled_job_scope_and_limit(self):
        job_row = {"kubernetes.pod_name": "api-backup-nightly-123-a",
                   "kubernetes.pod_namespace": "test-ns", "_msg": "ok"}
        for scope in ("personal", "org:example"):
            with self.subTest(scope=scope):
                self.target.update(scope=scope, jobs=["backup-nightly"])
                self.account["owner_type"] = "person" if scope == "personal" else "org"
                owner = "sample-subject" if scope == "personal" else "example"
                self.app["owner"] = owner
                self.result = rows({**job_row, "chrono_owner_id": owner})
                error = self.invoke(*WINDOW, exit_code=1)
                self.assertIn("scheduled jobs require internal scope", error)
                self.assertEqual(self.commands, [])
                self.target["jobs"] = []
                self.result["lines"][0]["kubernetes.pod_name"] = "api-deploy-b"
                self.assertEqual(self.invoke(*WINDOW)["observed"], 1)

        self.target.update(scope="internal:test-ns", bound_namespace="test-ns")
        self.account["owner_type"] = "internal"
        self.app["owner"] = "internal:test-ns"
        self.result = rows({**job_row, "chrono_owner_id": "internal:test-ns"})
        self.target["jobs"] = ["backup-nightly"] + [f"other-{i}" for i in range(7)]
        self.assertEqual(self.invoke(*WINDOW)["observed"], 1)
        self.assertEqual(len(self.commands), 7)
        self.target["jobs"].append("one-extra")
        error = self.invoke(*WINDOW, exit_code=1)
        self.assertIn("at most eight scheduled jobs", error)
        self.assertEqual(self.commands, [])
        self.target["jobs"] = ["backup-nightly", "backup-nightly"]
        self.invoke(*WINDOW, exit_code=1)
        self.assertFalse(self.commands)

    def test_structured_and_flattened_matches(self):
        for name in ("trace_id", "request_id", "event"):
            self.target["match"] = {name: PRIVATE}
            self.result = rows({"_msg": json.dumps({"fields": {name: PRIVATE, "query_ms": 7}})},
                               {"app.fields." + name: PRIVATE, "app.fields.level": "WARN"},
                               {"fields." + name: PRIVATE, "level": "INFO"},
                               {"_msg": json.dumps({name: PRIVATE, "fields": {name: "other"}})},
                               {"_msg": '{"event":"x","event":"y"}', name: PRIVATE})
            result = self.invoke(*WINDOW)
            self.assertEqual((result["observed"], result["selected"], result["unfilterable"]), (5, 3, 2))
            self.assertEqual(result["ambiguous"], 2)
            self.assertEqual(result["metrics"]["query_ms"]["count"], 1)
            self.assertEqual(result["levels"], {"INFO": 1, "WARN": 1, "UNKNOWN": 1})

    def test_unrequested_pod_names_and_previous_uid(self):
        for name in ("api-", "api-x\njunk", "api-one..two"):
            self.result["pods"] = [{"pod": name, "logs": ""}]
            self.invoke("live", exit_code=1)
        logs = "\n".join("a\u2028b" for _ in range(100)) + "\n"
        self.result["pods"] = [{"pod": "api-a.b", "logs": logs}]
        self.assertEqual(self.invoke("live")["observed"], 100)
        self.result["previous"] = True
        self.result["pods"][0].update(uid=True, app_restarts=2)
        self.invoke("live", "--previous", "--pod", "api-a.b", exit_code=1)

    def test_local_output_limit_and_missing_cli(self):
        self.assertEqual(logs.invoke([sys.executable, "-IB", "-c", "print(1)"]), (0, b"1\n", b""))
        for stream, size in (("stdout", 8 * 1024 * 1024), ("stderr", 65536)):
            with self.assertRaisesRegex(logs.Stop, "too large"):
                logs.invoke([sys.executable, "-IB", "-c", f"import sys; sys.{stream}.write('x'*{size + 2})"])
        with patch.object(logs.subprocess, "Popen", side_effect=OSError(PRIVATE)):
            with self.assertRaisesRegex(logs.Stop, "unavailable"):
                logs.invoke(["mock"])


class DiscoveryTests(unittest.TestCase):
    def test_exported_workflow_and_legacy_entry(self):
        files = kit.check_checkout()
        target = "skills/whythishappened/"
        for name in ("SKILL.md", "references/online.md", "scripts/chrono_logs.py"):
            self.assertEqual(files[target + name], (DIRECTORY / name).read_bytes())
        for page in ("README.md", "README.zh.md", "skills/implement/SKILL.md", "skills/ship-change/SKILL.md"):
            self.assertIn(b"whythishappened/SKILL.md", files[page])
        self.assertIn(b"diagnose", files["skills/whythishappened/SKILL.md"])
