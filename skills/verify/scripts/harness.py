"""Delegate one global local check to Chrono Harness and identify its receipt."""

import hashlib
import json
import os
import re

from ci_plan import HOST, file_id, git, inside, read, require, unique
from ci_process import Stopped, execute


RUNNER = ".chrono-harness/bin/chrono-harness"
STATE = ".chrono-harness/state/"
INVALID = "Cannot confirm a global local Harness run. Inspect the current original report privately."
BAD_PROFILE = "Check the active Harness registration, canonical local command and report profile."
REPORT_LIMIT = 64 * 1024 * 1024


def _object(data):
    obj = json.loads(data.decode(), object_pairs_hook=unique)
    require(isinstance(obj, dict), INVALID)
    return obj


def _digest(data):
    return hashlib.sha256(data).hexdigest()


def _profile(root, host):
    name = host["canonical_check"]["profile"]
    require(isinstance(name, str) and name.startswith(".chrono-harness/")
            and not name.casefold().startswith(STATE) and name != HOST, BAD_PROFILE)
    path = inside(root, name)
    require(file_id(path), "Incomplete Harness registration. Check the host config and CI profile.")
    return path


def _hash(value):
    return isinstance(value, str) and re.fullmatch("[a-f0-9]{64}", value) is not None


def _clean(root, host, profile):
    """Keep the tracked candidate fixed. Both registrations must allow each untracked artifact."""
    status = git(root, "status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignore-submodules=none")
    if status is None:
        return False
    if not status:
        return True
    policy = profile["policy"].get("artifacts", [])
    require(isinstance(policy, list) and all(isinstance(name, str) for name in policy), BAD_PROFILE)
    allowed = []
    for item in host.get("artifacts", []):
        name = item["path"]
        if item.get("tracked") is False and name in policy:
            path = name.removesuffix("/")
            require(path != ".", BAD_PROFILE)
            inside(root, path)
            allowed.append(name)
    for record in status.removesuffix("\0").split("\0"):
        if not record.startswith("?? "):
            return False
        path = record[3:]
        if not any(path.startswith(name) if name.endswith("/") else path == name for name in allowed):
            return False
    return True


def registered(root):
    """Identify a supported command without running setup or selecting tests."""
    try:
        host = _object(read(inside(root, HOST)))
        profile = _object(read(_profile(root, host)))
        canonical = host["canonical_check"]
        require(host["schema_version"] == 5 and host["status"] == "active"
                and host["enforcement"] == "enabled" and host["runner"]["path"] == RUNNER
                and canonical["operation"] == "validate.delta" and canonical["argv"] == [RUNNER, "check"]
                and canonical["inputs"]["local"]["operation"]
                and profile["schema"] in ("chrono-ci-check/v2", "chrono-ci-check/v3")
                and profile["report_path"].startswith(STATE),
                BAD_PROFILE)
        policy = profile["policy"]
        require(isinstance(policy, dict), BAD_PROFILE)
        if profile["schema"] == "chrono-ci-check/v3" or "units" in policy:
            units = policy.get("units")
            require(isinstance(units, dict) and units
                    and all(name and isinstance(item, dict) for name, item in units.items()), BAD_PROFILE)
        inside(root, profile["report_path"])
        return tuple(canonical["argv"])
    except (AttributeError, KeyError, TypeError, ValueError, RecursionError):
        raise Stopped(BAD_PROFILE) from None


def _zero(value):
    return type(value) is int and value == 0


def _success(process):
    return (_zero(process["exit_code"]) and process["failure"] is None
            and process.get("exit_signal") is None and process["owned_work_joined"] is True
            and process["stdout_complete"] is True and process["stderr_complete"] is True)


def _ids(items):
    require(isinstance(items, list) and all(isinstance(k, str) and k for k in items)
            and len(items) == len(set(items)), INVALID)
    return set(items)


def _referenced(root, ref):
    """Read only small result records and the execution plan, never operation logs."""
    require(ref["path"].startswith(STATE) and type(ref["length"]) is int, INVALID)
    data = read(inside(root, ref["path"]), REPORT_LIMIT)
    require(len(data) == ref["length"] and _digest(data) == ref["sha256"], INVALID)
    return _object(data)


def _terminal(root, evidence, executed):
    plan = evidence["plan"]
    directory = plan["binding"]["operation_state"]
    ref = evidence["operation_state"]
    require(ref["path"] == directory + "/result.json", INVALID)
    state = _referenced(root, ref)
    require(state["schema"] == "chrono-project-execution-result/v1"
            and state["terminal"] is True and state["state"] == "returned"
            and state["plan"] == plan["identity"]
            and state["plan_original"]["path"] == directory + "/plan.json"
            and _referenced(root, state["plan_original"]) == plan
            and state["tests"] == {key: "passed" for key in evidence["selected"]}
            and len(state["operations"]) == len(executed), INVALID)
    seen = set()
    for item in state["operations"]:
        require(re.fullmatch(re.escape(directory) + r"\.operation-[0-9]+/result\.json", item["path"]), INVALID)
        operation = _referenced(root, item)
        name = operation["operation"]
        require(name in executed and name not in seen
                and operation["schema"] == "chrono-project-operation-result/v1"
                and operation["state"] == "completed" and operation["status"] == "passed"
                and operation["error"] is None, INVALID)
        stored = operation["receipt"]
        require(all(stored[key] == executed[name][key] for key in ("operation", "digest", "plan", "method"))
                and _success(stored["process"]), INVALID)
        for stream in ("stdout_sha256", "stderr_sha256"):
            require(_hash(stored["process"][stream])
                    and stored["process"][stream] == executed[name]["process"][stream], INVALID)
        seen.add(name)


def _confirm(report, root, step, head, base, profile, host):
    config = _object(profile)
    req, res = report["request"], report["response"]
    initial = req["initial"]
    require(type(initial) is bool, INVALID)
    observations = req["observations"]
    prep = observations["preparation"]
    entry = observations["entry"]
    published = report["publication"]
    require(report["schema"] == "chrono-check-report/v1" and "transport_failure" not in report
            and published["schema"] == "chrono-report-publication/v1"
            and _zero(published["exit_code"]) and published["snapshot_failure"] is None
            and published["slot"] == config["report_path"]
            and req["request_id"] == res["request_id"] and _hash(req["request_id"])
            and req["protocol"] == res["protocol"] == "chrono-ci-judge/v1"
            and req.get("scope") is None and req["candidate"] == head
            and entry["cwd"] == req["host_root"] == str(root) and entry["argv"] == list(step.run)
            and req["config_path"] == _object(host)["canonical_check"]["profile"]
            and req["config_sha256"] == _digest(profile)
            and prep["request"]["host_config_sha256"] == _digest(host)
            and prep["request"]["profile_sha256"] == _digest(profile)
            and prep["request"]["selection"] == {"kind": "all"} and prep["result"]["scope"] is None
            and prep["request"]["source"] == prep["result"]["source"] == "local"
            and prep["result"]["candidate"] == head and prep["result"]["base"] == req["base"]
            and prep["result"]["initial"] is initial and res["status"] == "passed"
            and _success(report["judge"]), INVALID)
    if initial:
        # A shallow boundary can look parentless in revision traversal. Read the commit itself.
        raw = git(root, "cat-file", "commit", head)
        require(base is None and req["base"] is None and raw and raw.startswith("tree ")
                and not any(line.startswith("parent ") for line in raw.partition("\n\n")[0].splitlines()),
                "Initial inventory requires a root commit and no comparison base.")
    else:
        require(isinstance(req["base"], str) and re.fullmatch(r"[a-f0-9]{40}(?:[a-f0-9]{24})?", req["base"])
                and req["base"] != head and (base is None or req["base"] == base),
                "Harness compared a different or unknown base.")
    evidence = res["evidence"]
    operations = _ids(evidence["operations"])
    selected = _ids(evidence["selected"])
    if not _ids(evidence["changed_paths"]):
        # Allow an empty commit or a fully reverted delta only with independent local tree evidence.
        require(not initial and not selected and not operations, INVALID)
        previous = git(root, "rev-parse", "--verify", req["base"] + "^{tree}")
        require(previous and re.fullmatch(r"[a-f0-9]{40}(?:[a-f0-9]{24})?", previous)
                and previous == git(root, "rev-parse", "--verify", head + "^{tree}"), INVALID)
    require(evidence["base"] == req["base"] and evidence["candidate"] == head
            and evidence["mode"] == ("initial-inventory" if initial else "delta")
            and evidence["execution_evidence_schema"] == "chrono-ci-executions/v2"
            and evidence["scope"] == config["schema"]
            and evidence["blocked"] == [], INVALID)
    if "units" in config["policy"]:
        require(isinstance(config["policy"]["units"], dict) and config["policy"]["units"]
                and evidence["acceptance"] == "global" and evidence["assigned_elsewhere"] == []
                and evidence["execution_scope"] is None and selected == _ids(evidence["global_selected"]), INVALID)
    else:
        require(config["schema"] == "chrono-ci-check/v2"
                and not {"acceptance", "assigned_elsewhere", "execution_scope",
                         "global_selected", "required_units"}.intersection(evidence), INVALID)
    plan = evidence["plan"]
    binding = plan["binding"]
    require(plan["schema"] == "chrono-execution-plan/v2" and _hash(plan.get("identity"))
            and binding["base"] == req["base"] and binding["candidate"] == head
            and binding["run"] == req["request_id"] and binding["config"] == req["config_sha256"]
            and binding["entry"] == entry and plan["root"] == str(root)
            and isinstance(plan["selected"], dict) and set(plan["selected"]) == selected
            and _ids([op["method"]["operation"] for op in plan["operations"]]) == operations, INVALID)
    for test in selected:
        covered = _ids(plan["selected"][test]["operations"])
        require(covered and covered <= operations, INVALID)
    results = {item["id"]: item for item in res["results"]}
    executed = {item["operation"]: item["receipt"] for item in evidence["executed"]}
    require(len(results) == len(res["results"]) and results["ci.inventory"]["status"] == "passed"
            and all(item["status"] in ("passed", "not-required") for item in results.values())
            and len(executed) == len(evidence["executed"]) and set(executed) == operations, INVALID)
    for name, receipt in executed.items():
        require(results[name]["status"] == "passed" and _zero(results[name]["exit_code"])
                and receipt["operation"] == name and receipt["plan"] == plan["identity"]
                and _hash(receipt["digest"]) and _hash(receipt["method"])
                and _success(receipt["process"]), INVALID)
    require(bool(selected) == bool(operations), INVALID)
    _terminal(root, evidence, executed)
    return req["base"], len(operations)


def check(root, step, row, head, base):
    """Harness owns change selection, execution, adjudication and publication."""
    require(head, "Harness needs a committed Git candidate. Preserve all local edits.")
    require(os.environ.get("CHRONO_CHECK_SOURCE", "local") == "local", "Use the local Harness input source.")
    try:
        host = read(inside(root, HOST))
        profile_path = _profile(root, _object(host))
        profile = read(profile_path)
        require(_clean(root, _object(host), _object(profile)),
                "Harness requires a clean committed candidate. Keep edits intact and follow the project guide.")
        require(registered(root) == step.run, BAD_PROFILE)
        runner = inside(root, ".chrono-harness/bin") / "chrono-harness"
        require(runner.is_file() and os.access(runner, os.X_OK),
                "Prepare the registered Harness executable with the project's documented setup.")
        path = inside(root, _object(profile)["report_path"])
        before = file_id(path)
        prior = _digest(read(path, REPORT_LIMIT)) if before else None
        code, output = execute(step.run, root, step.timeout_seconds)
        row["exit"] = code
        if code:
            # Keep raw failure output private. A diagnostic digest identifies the fresh slot for triage.
            try:
                failed = read(path, REPORT_LIMIT)
                if before != file_id(path) and prior != _digest(failed):
                    row["diagnostic_sha256"] = _digest(failed)
            except (OSError, Stopped):
                pass
            raise Stopped("Harness failed. Inspect fresh local evidence and preserve the original state.")
        data = read(path, REPORT_LIMIT)
        require(before != file_id(path) and prior != _digest(data), "Harness did not publish a fresh report.")
        report = _object(data)
        require(report["schema"] == "chrono-check-report/v1",
                "External streams, references and unknown report versions remain unverified.")
        original = report["retained_report"]
        locators = re.findall(r"^Original report: (.+)$", output.decode().replace("\r\n", "\n"), re.MULTILINE)
        require(locators == [original] and original.startswith(STATE)
                and read(inside(root, original), REPORT_LIMIT) == data, INVALID)
        row["base"], row["operations"] = _confirm(report, root, step, head, base, profile, host)
        row["host_status"] = report["response"]["status"]
        row["selected"] = len(report["response"]["evidence"]["selected"])
        row["report_sha256"] = _digest(data)
        require(_clean(root, _object(host), _object(profile))
                and read(inside(root, HOST)) == host and read(profile_path) == profile, INVALID)
    except (AttributeError, KeyError, TypeError, ValueError, RecursionError):
        raise Stopped(INVALID) from None
