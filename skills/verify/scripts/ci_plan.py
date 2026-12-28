"""Build a local check plan for the active checkout."""

from dataclasses import dataclass
import hashlib
import os
from pathlib import Path, PureWindowsPath
import re
import stat
import subprocess
import sys

from ci_process import LIMIT, Stopped


DRIVER = ".agents/skills/verify/verify"
HARNESS = ".chrono-harness/ci/check.json"
HOST = ".chrono-harness/config.json"
ENTRIES = (DRIVER, HARNESS, HOST)
KINDS = ("exit", "unittest", "pytest", "node", "go", "cargo")
OVERRIDES = ("GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE",
             "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_PREFIX",
             "OPENCHRONO_PROJECT_DISPATCH")


def require(ok, message):
    if not ok:
        raise Stopped(message)


def inside(root, name):
    """Accept canonical, portable paths below the selected checkout only."""
    require(isinstance(name, str) and name and name.isprintable() and "\\" not in name
            and not PureWindowsPath(name).drive and ":" not in name
            and (name == "." or not set(name.split("/")) & {"", ".", "..", ".git"}),
            "Use a relative path inside the project.")
    path = root / name
    require(path.resolve() == path and path.is_relative_to(root), "Check paths must stay inside the project.")
    return path


def file_id(path):
    if not os.path.lexists(path):
        return None
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and path.resolve() == path, "Expected a regular local file.")
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def read(path, limit=LIMIT):
    before = file_id(path)
    require(before and before[2] <= limit, "Required input is missing or too large.")
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
    require(len(data) <= limit and before == file_id(path), "Input changed while being read.")
    return data


def unique(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "Duplicate field in local CI configuration.")
    return result


def git(root, *args):
    env = dict(os.environ, GIT_OPTIONAL_LOCKS="0", GIT_NO_LAZY_FETCH="1", GIT_TERMINAL_PROMPT="0",
               GIT_NO_REPLACE_OBJECTS="1")
    try:
        result = subprocess.run(["git", "--no-optional-locks", "-C", root, *args], env=env, timeout=15,
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    except (OSError, subprocess.TimeoutExpired):
        raise Stopped("Cannot query this Git checkout.") from None
    return os.fsdecode(result.stdout.rstrip(b"\n")) if result.returncode == 0 else None


def commit(root, revision):
    require(revision and revision.isprintable() and not revision.startswith("-"),
            "Use an explicit local Git revision.")
    value = git(root, "rev-parse", "--verify", "--end-of-options", revision + "^{commit}")
    require(value and re.fullmatch(r"(?:[a-f0-9]{40}|[a-f0-9]{64})", value),
            "Cannot resolve the comparison base to a local commit.")
    return value


def checkout():
    require(not any(os.environ.get(name) for name in OVERRIDES), "Remove Git overrides or recursive dispatch.")
    start = Path.cwd().resolve()
    parents = [start, *start.parents]
    local = next((folder for folder in parents
                  if any(os.path.lexists(folder / name) for name in ENTRIES)), None)
    for folder in parents:
        if os.path.lexists(folder / ".git"):
            path = git(start, "rev-parse", "--show-toplevel")
            require(path and Path(path).resolve() == folder, "Cannot establish this checkout's root.")
            require(local not in parents[:parents.index(folder)],
                    "A nested CI registration conflicts with the checkout. Register the complete plan at its root.")
            return folder, True
    # An unpacked project can use diagnostic discovery before Git and Chrono Harness initialization.
    return local or start, False


def authority(root):
    found = {name for name in ENTRIES if os.path.lexists(root / name)}
    if os.path.lexists(root / ".git"):
        index = git(root, "ls-files", "--cached", "--", *ENTRIES)
        require(index is not None, "Cannot check the local CI registrations in Git.")
        committed = git(root, "ls-tree", "--name-only", "HEAD", "--", *ENTRIES)
        require(committed is not None or git(root, "rev-parse", "--verify", "HEAD") is None,
                "Cannot check committed CI registrations.")
        for name in ENTRIES:
            if name in index.splitlines() or name in (committed or "").splitlines():
                require(name in found, "A tracked CI registration is missing. Restore it or complete its migration.")
    if HOST in found or HARNESS in found:
        require(HOST in found, "Incomplete Harness registration. Check the host config and CI profile.")
        found.discard(HARNESS)
    require(len(found) <= 1, "More than one local CI entry is registered. Resolve the ownership conflict.")
    if found:
        name = found.pop()
        entry = inside(root, name)
        require(file_id(entry), "The registered check is missing.")
        if name == DRIVER:
            require(os.access(entry, os.X_OK), "The registered project verifier must be executable.")
        return HARNESS if name == HOST else name
    return None


@dataclass(frozen=True)
class Step:
    id: str
    cwd: str
    run: tuple
    evidence: str
    timeout_seconds: int = 600

    def describe(self):
        return {"id": self.id, "cwd": self.cwd, "evidence": self.evidence,
                "timeout_seconds": self.timeout_seconds, "status": "planned"}


def steps(root, entries):
    require(
        isinstance(entries, list) and entries,
        "No local checks found. Adopt Chrono Harness and register checks in .chrono-harness/projects.json.",
    )
    result = []
    names = set()
    for entry in entries:
        require(isinstance(entry, dict) and {"id", "run", "evidence"} <= set(entry)
                <= {"id", "cwd", "run", "evidence", "timeout_seconds"},
                "Check fields must match the local CI guide.")
        name, args, kind = entry["id"], entry["run"], entry["evidence"]
        require(isinstance(name, str) and re.fullmatch(r"[a-z][a-z0-9_-]{0,63}", name)
                and name not in names, "Use unique lowercase check identifiers.")
        names.add(name)
        folder = entry.get("cwd", ".")
        working = inside(root, folder)
        require(working.is_dir(), "A required check directory is missing.")
        require(kind in KINDS and isinstance(args, list) and args
                and all(isinstance(v, str) and "\0" not in v for v in args)
                and args[0].strip(), "Declare a supported evidence type and a command argument array.")
        timeout = entry.get("timeout_seconds", 600)
        require(type(timeout) is int and 1 <= timeout <= 86400, "Timeout must be 1 to 86400 whole seconds.")
        result.append(Step(name, folder, tuple(args), kind, timeout))
    require(any(step.evidence != "exit" for step in result),
            "Build-only checks do not confirm behavior. Include a test result.")
    return result


def build(root, entry, base):
    del base
    if entry == HARNESS:
        from harness import registered
        return "harness", [Step("harness", ".", registered(root), "harness", 3600)]
    from discover import discover
    try:
        discovered = discover(root)
    except (ValueError, RecursionError) as exc:
        from discover import _PLAN
        message = str(exc)
        if type(exc) is ValueError and message.endswith(_PLAN) and len(message) <= 240:
            raise Stopped(message) from None
        raise Stopped(
            "Automatic selection is incomplete. Adopt Chrono Harness and register checks in "
            ".chrono-harness/projects.json and .chrono-harness/FILEMAP.json."
        ) from None
    return "discovered", steps(root, discovered)
