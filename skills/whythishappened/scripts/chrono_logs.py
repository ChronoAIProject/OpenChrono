"""Verify one production NyxID connection and summarize a bounded chrono-cd read."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
import json
import math
import os
import re
import subprocess
import sys
from urllib.parse import urlencode


PRODUCTION = "https://api.nyxid.ai"
SERVICE = "chrono-cd"
LIMIT = 100
PRESETS = {
    "all": "*",
    "errors": "i(error) OR i(fatal) OR i(panic) OR i(exception)",
    "warnings": "i(warn) OR i(warning)",
}
LEVELS = {"TRACE", "DEBUG", "INFO", "WARN", "ERROR", "FATAL"}
LOG_ROLES = {"viewer", "operator"}
GRANT_ROLES = LOG_ROLES | {"uploader", "editor", "deployer"}
METRICS = ("duration_ms", "query_ms", "rows_examined", "rows_returned", "response_bytes")
NAME = re.compile(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?")
IDENTIFIER = re.compile(r"[A-Za-z0-9][A-Za-z0-9_-]{0,127}")
GRANT_EXPIRY = re.compile(
    r"([0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2})(?:\.([0-9]{1,9}))?"
    r"(Z|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])")


class Stop(Exception):
    """Include only fixed explanations, never CLI output or user input."""


def require(ok, reason):
    if not ok:
        raise Stop(reason)


def unique(pairs):
    result = dict(pairs)
    require(len(pairs) == len(result), "duplicate JSON field")
    return result


def valid(value, pattern=IDENTIFIER):
    return isinstance(value, str) and pattern.fullmatch(value)


def service_pod(name, service, *, single_label=False):
    return (isinstance(name, str) and name.startswith(service + "-") and len(name) <= 253
            and (not single_label or "." not in name)
            and all(NAME.fullmatch(part) for part in name.split(".")))


def replica_pod(name, stem):
    return re.fullmatch(re.escape(stem) + r"-[a-z0-9]+-[a-z0-9]+", name)


def utc(value):
    require(valid(value, re.compile(
        r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]{1,9})?Z")),
        "expected a UTC timestamp ending in Z")
    # Keep nanoseconds when checking a row against the requested interval.
    seconds, _, fraction = value[:-1].partition(".")
    return datetime.fromisoformat(seconds), int(fraction.ljust(9, "0"))


def target(args):
    """The environment choice and its deployment record must agree before any read."""
    raw = sys.stdin.read(8193)
    require(0 < len(raw) <= 8192, "supply one small target record on stdin")
    data = json.loads(raw, object_pairs_hook=unique)
    needs = {"environment", "profile", "subject", "agent_key_id", "catalog_service_id",
             "scope", "project", "app", "service"}
    extra = {"connection", "app_id", "viewer", "bound_namespace", "match", "jobs"}
    require(isinstance(data, dict) and needs <= data.keys() <= needs | extra,
            "check the target record against the online guide")
    require(valid(args.environment, re.compile(r"[\w][\w.-]{0,127}"))
            and args.environment.casefold() not in {"any", "all", "online", "unknown"}
            and data["environment"] == args.environment, "confirm one affected environment")
    require(all(valid(data[name], NAME) for name in ("project", "app", "service")),
            "check the project, app and service mapping")
    require(all(valid(data[k]) for k in ("subject", "agent_key_id", "catalog_service_id",
                                                   "connection", "app_id") if k in data),
            "invalid identity or connection reference")
    profile = data["profile"]
    require(profile is None or valid(profile, re.compile(r"[A-Za-z0-9_][A-Za-z0-9_-]{0,63}")),
            "choose a verified production profile")
    scope = data["scope"]
    require(isinstance(scope, str), "missing owner scope")
    kind, _, owner = scope.partition(":")
    if scope == "personal":
        owner, kind = data["subject"], "person"
    elif kind == "org" and valid(owner) and owner != "internal":
        pass
    elif kind == "internal" and valid(owner, NAME):
        require(data.get("bound_namespace") == owner, "confirm an existing deployment and namespace binding")
        owner = scope
    else:
        raise Stop("select personal, org:ID or internal:NAMESPACE explicitly")
    require(kind == "internal" or "bound_namespace" not in data, "unexpected namespace selector")
    viewer = data.get("viewer", False)
    require(type(viewer) is bool and (not viewer or (kind == "org" and "app_id" in data)),
            "a viewer grant requires an explicit organization and app ID")
    if "jobs" in data:
        jobs = data["jobs"]
        require(args.action == "history" and not viewer and isinstance(jobs, list),
                "confirm the scheduled jobs for this service")
        require(not jobs or kind == "internal", "scheduled jobs require internal scope")
        require(len(jobs) <= 8, "at most eight scheduled jobs per app")
        require(all(valid(job, NAME) and len(data["service"] + "-" + job) <= 52 for job in jobs)
                and len(jobs) == len(set(jobs)), "confirm the scheduled jobs for this service")
    if "match" in data:
        match = data["match"]
        require(args.action != "check" and not viewer and isinstance(match, dict) and len(match) == 1
                and set(match) <= {"event", "trace_id", "request_id", "contains"}
                and all(isinstance(s, str) and s.isprintable() and s.strip() and len(s) <= 255
                        for s in match.values()), "choose one available non-secret match field")
    return argparse.Namespace(**data, owner=owner, kind=kind)


def plan(args, t):
    scope = {} if t.kind == "person" else {"org_id": t.owner}
    root = f"api/v1/projects/{t.project}/apps/{t.app}"
    params = dict(scope, service=t.service)
    if args.action == "history":
        require(args.start and args.end and args.pod is None and not args.previous,
                "history requires a start and end without pod selectors")
        start, end = utc(args.start), utc(args.end)
        require(start[1] == end[1] == 0 and timedelta(0) < end[0] - start[0] <= timedelta(days=31),
                "use whole UTC seconds and a positive window of at most 31 days")
        params.update(start=args.start, end=args.end, preset=args.preset or "all", limit=LIMIT)
        suffix = "/telemetry/logs"
    else:
        require(args.start is None and args.end is None and args.preset is None,
                "use history for time or preset selectors")
        require(not args.previous or args.pod, "previous logs require a specific pod")
        if args.pod is not None:
            require(args.action == "live"
                    and service_pod(args.pod, t.service, single_label=getattr(t, "viewer", False)),
                    "check the service pod")
            params["pod"] = args.pod
        if args.previous:
            params["previous"] = "true"
        params["tail"] = LIMIT
        suffix = "/logs"
    return scope, root, root + suffix + "?" + urlencode(params)


def invoke(command):
    """Cap the two pipes independently. Never spool CLI results to a file."""
    maximum = 8 * 1024 * 1024
    try:
        with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as child, ThreadPoolExecutor(2) as workers:
            def bounded(stream, size):
                data = stream.read(size + 1)
                if len(data) > size:
                    child.kill()
                return data

            out = workers.submit(bounded, child.stdout, maximum)
            err = workers.submit(bounded, child.stderr, 65536)
            try:
                code = child.wait(timeout=100)
            finally:
                if child.poll() is None:
                    child.kill()
            stdout, stderr = out.result(), err.result()
    except subprocess.TimeoutExpired:
        raise Stop("NyxID timed out, check existing approvals before retrying") from None
    except OSError:
        raise Stop("NyxID CLI unavailable") from None
    require(len(stdout) <= maximum and len(stderr) <= 65536, "response too large, narrow the read")
    return code, stdout, stderr


def nyxid(t, *command, failure=None):
    options = ["--base-url", PRODUCTION, "--output", "json"]
    if t.profile is not None:
        options.extend(["--profile", t.profile])
    code, stdout, _ = invoke(["nyxid", *command, *options])
    if code:
        if code == 2:
            raise Stop("check the existing request in NyxID Approvals before any retry")
        if code == 3 and command[0] == "whoami":
            raise Stop("production NyxID rejected the saved session, verify the profile")
        # Error text can include upstream content. Never infer a status from a substring.
        raise Stop(failure or command[0] + " failed, check the selected connection and permissions")
    data = json.loads(stdout, object_pairs_hook=unique)
    require(isinstance(data, dict) and "error" not in data, "unexpected NyxID response")
    return data


def preflight(t):
    require(os.environ.get("NYXID_URL", PRODUCTION).rstrip("/") == PRODUCTION,
            "resolve the NyxID production origin first")
    require(not any(os.environ.get(k) for k in ("NYXID_ACCESS_TOKEN", "NYXID_API_KEY")),
            "an environment credential overrides the selected profile")
    require(not os.environ.get("NYXID_PROFILE") or os.environ["NYXID_PROFILE"] == t.profile,
            "resolve the NyxID profile selection first")
    return agent_identity(t)


def agent_identity(t, *, previous=None):
    user = nyxid(t, "whoami")
    if previous is not None:
        require(user == previous, "profile changed during the read, evidence withheld")
    require(user.get("id") == t.subject, "unexpected production NyxID subject")
    # Ordinary GET /keys can provision services. Only an Agent Key skips this on this CLI.
    require(user.get("credential_type") == "agent_key" and user.get("agent_key_id") == t.agent_key_id
            and user.get("status") == "active", "use an existing non-provisioning inventory")
    allowed, unrestricted = user.get("allowed_service_ids"), user.get("allow_all_services")
    require(isinstance(user.get("scopes"), list) and "proxy" in user["scopes"]
            and type(unrestricted) is bool and isinstance(allowed, list)
            and all(valid(k) for k in allowed) and unrestricted != bool(allowed),
            "Agent Key lacks an applicable proxy or service grant")
    return user


def connection(t, user):
    allowed, unrestricted = user["allowed_service_ids"], user["allow_all_services"]
    rows = nyxid(t, "service", "list").get("keys")
    require(isinstance(rows, list) and all(isinstance(row, dict) for row in rows),
            "unrecognized connection inventory")
    rows = [r for r in rows if r.get("catalog_service_slug") == SERVICE
            and r.get("catalog_service_id") == t.catalog_service_id]
    if hasattr(t, "connection"):
        rows = [r for r in rows if r.get("id") == t.connection]
    require(rows, "no matching chrono-cd connection visible in production NyxID")
    require(len(rows) == 1, "multiple chrono-cd connections, ask which one to use")
    row = rows[0]
    key = row.get("id")
    require(valid(key) and (unrestricted or key in allowed) and row.get("service_type") == "http",
            "cannot verify the selected chrono-cd connection or grant")
    require(row.get("is_active") is True and row.get("status") == "active"
            and row.get("credential_missing") is False and row.get("connected") is True
            and row.get("connection_status") in (None, "active", "connected")
            and row.get("execution_unavailable_reason") in (None, ""), "chrono-cd connection is not ready")
    source = row.get("credential_source")
    require(isinstance(source, dict) and source.get("allowed", True) is True and
            (source.get("type") == "personal" or
             (source.get("type") == "org" and source.get("allowed") is True)),
            "connection access is unavailable")
    if row.get("node_id") or row.get("has_node_binding"):
        require(row.get("node_status") == "online", "connection node is unavailable")
    return key


def current_person_grant(grant, t, now):
    # The scoped writer account returns active v2 grants for this person and app.
    if not (isinstance(grant, dict) and grant.get("app_id") == t.app_id
            and grant.get("principal_type") == "person" and grant.get("principal_id") == t.subject
            and valid(grant.get("id")) and type(grant.get("version")) is int and grant["version"] > 0
            and type(grant.get("schema_version")) is int and grant["schema_version"] == 2
            and isinstance(grant.get("role"), str) and grant["role"] in GRANT_ROLES
            and grant.get("expired") is False):
        return False
    if "expires_at" not in grant:
        return True
    match = valid(grant["expires_at"], GRANT_EXPIRY)
    if not match:
        return False
    seconds, fraction, zone = match.groups()
    try:
        whole = datetime.fromisoformat(seconds + ("+00:00" if zone == "Z" else zone))
    except ValueError:
        return False
    nanos = int((fraction or "").ljust(9, "0"))
    return (whole, nanos) > (now.replace(microsecond=0), now.microsecond * 1000)


def viewer_account(access, t):
    permissions, grants = access.get("permissions"), access.get("grants")
    now = datetime.now(timezone.utc)
    require(set(access) == {"org_id", "app_id", "permissions", "grants"}
            and access["org_id"] == t.owner and access["app_id"] == t.app_id
            and isinstance(permissions, list) and all(isinstance(p, str) for p in permissions)
            and {"account.self", "app.view", "logs.read"}.issubset(permissions)
            and isinstance(grants, list) and all(current_person_grant(g, t, now) for g in grants)
            and len({g["id"] for g in grants}) == len(grants)
            and any(g["role"] in LOG_ROLES for g in grants),
            "no matching app viewer grant for logs")


def read(args):
    t = target(args)
    scope, root, path = plan(args, t)
    user = preflight(t)
    key = connection(t, user)
    viewer = getattr(t, "viewer", False)

    def get(url, stage):
        try:
            reply = nyxid(t, "proxy", "request", SERVICE, url, "--method", "GET",
                          "--via-service", key, "--envelope",
                          failure="check the selected connection and permissions")
            body = reply.get("body")
            status = reply.get("status")
            # The CLI emits an envelope only on HTTP success.
            require(type(status) is int and status == 200 and isinstance(body, dict) and "error" not in body,
                    "chrono-cd refused the read or returned an unexpected response")
        except Stop as exc:
            raise Stop(f"{stage} GET failed, {exc}") from None
        except (ValueError, RecursionError):
            raise Stop(f"{stage} GET failed, unrecognized response shape") from None
        return body

    account = dict(scope)
    if viewer:
        account["app_id"] = t.app_id
    access = get("api/v1/account" + ("?" + urlencode(account) if account else ""), "account")
    if viewer:
        viewer_account(access, t)
    else:
        require(access.get("subject") == t.subject and access.get("owner_type") == t.kind,
                "chrono-cd account or scope mismatch")

    def identity(stage):
        app = get(root + "?" + urlencode(scope if viewer else dict(scope, view="identity")), stage)
        app_id = app.get("app_id")
        require(valid(app_id) and app_id == getattr(t, "app_id", app_id)
                and app.get("project") == t.project and app.get("name") == t.app,
                "app identity mismatch")
        if viewer:
            require(set(app) == {"app_id", "name", "project", "generation", "revision", "services"}
                    and all(type(app[k]) is int and 0 < app[k] < 2**63 for k in ("generation", "revision"))
                    and isinstance(app["services"], list) and t.service in app["services"]
                    and all(valid(name, NAME) for name in app["services"])
                    and len(set(app["services"])) == len(app["services"]),
                    "expected a restricted app view")
        else:
            require(set(app) <= {"app_id", "owner", "namespace", "project", "name", "cluster"}
                    and ("cluster" not in app or valid(app["cluster"]))
                    and app.get("owner") == t.owner and valid(app.get("namespace"), NAME)
                    and app["namespace"] == access.get("namespace")
                    and (t.kind != "internal" or app["namespace"] == t.bound_namespace),
                    "app owner or namespace mismatch")
        return app

    before = identity("app identity")
    if args.action != "check":
        result = get(path, "log")
        require(before == identity("app recheck"), "app changed during the read, evidence withheld")
    agent_identity(t, previous=user)
    if args.action == "check":
        return {"connection": "present", "account": "matched", "app": "matched", "logs": "not read",
                "service": "listed" if viewer else "checked on log read"}
    return summarize(result, args, t, before)


def history(body, args, t, app):
    rows = body.get("lines")
    require(isinstance(rows, list) and type(body.get("count")) is int
            and body["count"] == len(rows) <= LIMIT and type(body.get("truncated")) is bool,
            "unrecognized history, count or truncation status")
    viewer = getattr(t, "viewer", False)
    if viewer:
        require(set(body) == {"lines", "count", "truncated"}, "expected restricted history")
    else:
        require(body.get("service") == t.service and type(body.get("limit")) is int
                and body["limit"] == LIMIT and body.get("query") == PRESETS[args.preset or "all"]
                and utc(body.get("start")) == utc(args.start) and utc(body.get("end")) == utc(args.end),
                "unexpected history scope, window or limit")
    last = utc(args.end)
    for row in rows:
        require(isinstance(row, dict), "invalid log row")
        if viewer:
            require(set(row) == {"level", "time", "pod"} and valid(row["pod"], NAME)
                    and replica_pod(row["pod"], t.service)
                    and projected_level(row["level"]), "unexpected viewer fields")
        else:
            require(row.get("chrono_owner_id", t.owner) == t.owner
                    and row.get("chrono_app_id", app["app_id"]) == app["app_id"]
                    and row.get("kubernetes.pod_namespace", app["namespace"]) == app["namespace"],
                    "log attribution mismatch")
            if "kubernetes.pod_name" in row:
                pod = row["kubernetes.pod_name"]
                names = [t.service] + [t.service + "-" + job for job in getattr(t, "jobs", [])]
                require(service_pod(pod, t.service) and any(replica_pod(pod, name) for name in names),
                    "confirm service and scheduled job attribution")
        stamp = utc(row.get("time" if viewer else "_time"))
        require(utc(args.start) <= stamp <= utc(args.end), "log row outside the requested window")
        require(stamp <= last, "unexpected chronological order")
        last = stamp
        yield row


def live(body, args, t):
    viewer = getattr(t, "viewer", False)
    pods = body.get("pods")
    require(body.get("service") == t.service and isinstance(pods, list)
            and body.get("previous", False) is args.previous, "unexpected live log response")
    if viewer:
        require(set(body) == {"service", "previous", "pods"}, "expected restricted live logs")
    if not pods:
        reason = body.get("reason")
        if args.previous and reason in ("no_previous_instance", "changed_during_read"):
            raise Stop(reason + ", no stable previous log evidence")
        raise Stop("no matching visible replica, log evidence unavailable")
    require("reason" not in body and (args.pod is None or len(pods) == 1),
            "unexpected live log coverage")
    seen = set()
    for pod in pods:
        require(isinstance(pod, dict), "invalid pod record")
        name = pod.get("pod")
        require(service_pod(name, t.service, single_label=viewer) and name not in seen
                and (args.pod is None or name == args.pod), "unexpected pod")
        seen.add(name)
        if viewer:
            require(set(pod) == {"pod", "count", "levels"} and isinstance(pod["levels"], list)
                    and type(pod["count"]) is int and pod["count"] == len(pod["levels"]) <= LIMIT
                    and all(projected_level(level) for level in pod["levels"]),
                    "unexpected viewer log fields")
            for level in pod["levels"]:
                yield {"level": level}
        else:
            if args.previous:
                require(isinstance(pod.get("uid"), str) and pod["uid"].strip()
                        and type(pod.get("app_restarts")) is int
                        and pod["app_restarts"] > 0, "missing previous instance provenance")
            require(isinstance(pod.get("logs"), str), "live log text unavailable")
            lines = pod["logs"].split("\n")
            if not lines[-1]:
                lines.pop()
            require(len(lines) <= LIMIT, "unexpected live tail length")
            for line in lines:
                yield {"_msg": line}


def projected_level(value):
    return isinstance(value, str) and (value == "UNKNOWN" or value in LEVELS)


def severity(value):
    level = str(value).upper() if isinstance(value, (str, int)) else ""
    level = {"10": "TRACE", "20": "DEBUG", "30": "INFO", "40": "WARN",
             "50": "ERROR", "60": "FATAL", "WARNING": "WARN"}.get(level, level)
    return level if level in LEVELS else "UNKNOWN"


def summarize(body, args, t, app):
    """Expose only fixed counters and measurements. Missing fields cannot disprove an event."""
    historical = args.action == "history"
    records = history(body, args, t, app) if historical else live(body, args, t)
    counts, samples = Counter(), {}
    missing_text = total = selected = unavailable = ambiguous = 0
    field, value = next(iter(getattr(t, "match", {}).items()), ("none", None))
    for record in records:
        total += 1
        message = record.get("_msg")
        if not isinstance(message, str) or not message.strip():
            message = None
            missing_text += 1
        try:
            parsed = json.loads(message, object_pairs_hook=unique) if message else None
        except Stop:
            # A duplicate in embedded text affects only this observation.
            ambiguous += 1
            if field != "none":
                unavailable += 1
            continue
        except (ValueError, RecursionError):
            parsed = None
        fields = parsed if isinstance(parsed, dict) else {}

        def values(name):
            items = []
            for obj in (fields, record):
                for prefix in ("", "fields.", "app.", "app.fields."):
                    if prefix + name in obj:
                        items.append(obj[prefix + name])
                nested = obj.get("fields")
                if isinstance(nested, dict) and name in nested:
                    items.append(nested[name])
            return items

        if field == "contains":
            if message is None:
                unavailable += 1
                continue
            if value not in message:
                continue
        elif field != "none":
            candidates = values(field)
            if not candidates or any(not isinstance(v, str) or not v.strip()
                                     or v != candidates[0] for v in candidates):
                if len(candidates) > 1 and any(v != candidates[0] for v in candidates):
                    ambiguous += 1
                unavailable += 1
                continue
            if candidates[0] != value:
                continue
        selected += 1
        levels = {severity(v) for v in values("level")}
        counts[levels.pop() if len(levels) == 1 else "UNKNOWN"] += 1
        for name in METRICS:
            entries = values(name)
            if not entries:
                continue
            numbers = [float(v) if isinstance(v, str) and re.fullmatch(r"[0-9]{1,13}(?:\.[0-9]{1,9})?", v)
                       else v for v in entries]
            if not all(type(v) in (int, float) and 0 <= v <= 10**12 and math.isfinite(v)
                       and v == numbers[0] for v in numbers):
                continue
            number = numbers[0]
            sample = samples.setdefault(name, {"count": 0, "min": number, "max": number})
            sample.update(count=sample["count"] + 1, min=min(sample["min"], number),
                          max=max(sample["max"], number))
    truncated = body.get("truncated") if historical else None
    gaps = []
    if not historical:
        gaps.append("tail_only")
    if args.previous:
        gaps.append("confirm_restart_and_timestamps")
    if truncated:
        gaps.append("narrow_window")
    if missing_text:
        gaps.append("missing_text")
    if unavailable:
        gaps.append("match_field_unavailable")
    if ambiguous:
        gaps.append("ambiguous_record")
    if historical and not getattr(t, "viewer", False) and any(
            "kubernetes.pod_namespace" not in row or "kubernetes.pod_name" not in row
            for row in body["lines"]):
        gaps.append("check_historical_placement")
    if historical and not getattr(t, "viewer", False) and any(
            "chrono_app_id" not in row or "chrono_owner_id" not in row for row in body["lines"]):
        gaps.append("check_historical_app_identity")
    if not total:
        gaps.append("no_observations")
    return {"observed": total, "filter": field, "selected": selected, "unfilterable": unavailable,
            "text_unavailable": missing_text, "ambiguous": ambiguous, "truncated": truncated, "gaps": gaps,
            "levels": dict(counts), "metrics": samples}


class Parser(argparse.ArgumentParser):
    def error(self, message):
        self.exit(2, "Stopped: invalid arguments, see --help\n")


def main():
    cli = Parser(description=__doc__, allow_abbrev=False,
                 epilog="Supply one private target record on stdin as described in references/online.md.")
    cli.add_argument("action", choices=("check", "live", "history"))
    cli.add_argument("--environment", required=True)
    for name in ("pod", "start", "end"):
        cli.add_argument("--" + name)
    cli.add_argument("--preset", choices=tuple(PRESETS))
    cli.add_argument("--previous", action="store_true")
    flags = [s.partition("=")[0] for s in sys.argv[1:] if s.startswith("--")]
    if len(set(flags)) != len(flags):
        cli.error("duplicate selector")
    args = cli.parse_args()
    try:
        print(json.dumps(read(args), sort_keys=True))
    except Stop as exc:
        cli.exit(1, "Stopped: " + str(exc) + "\n")
    except (TypeError, ValueError, KeyError, RecursionError, OverflowError, OSError):
        cli.exit(1, "Stopped: unrecognized input or response shape\n")


if __name__ == "__main__":
    main()
