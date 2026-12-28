"""Plan or run the active project's local checks through Chrono Harness. Requires Python 3.9+."""

import argparse
import json
import os
from pathlib import Path
import sys

# Resolve the installed plugin independently of the project and its Python packages.
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from ci_plan import (DRIVER, ENTRIES, HARNESS, HOST, authority, build, checkout, commit,
                     file_id, git, inside, require)
from ci_process import Stopped, execute


def arguments(argv):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("action", choices=("plan", "check"))
    parser.add_argument("--base", help="local comparison revision")
    parser.add_argument("--json", action="store_true", help="write one summary without child logs")
    return parser.parse_args(argv)


def native(root, argv):
    driver = root / DRIVER
    launchers = (Path(__file__), HERE / "project.sh", HERE / "../../implement/scripts/check.sh")
    require(not any(path.is_file() and driver.samefile(path) for path in launchers),
            "The local driver cannot be a copy of this launch path.")
    os.execve(driver, [str(driver), *argv], dict(os.environ, OPENCHRONO_PROJECT_DISPATCH="1"))


def counts(kind, data):
    from outcomes import evaluate
    try:
        return evaluate(kind, data.decode("utf-8-sig"))
    except (ValueError, RecursionError, OverflowError):
        raise Stopped("Missing, incomplete or inconsistent test results. Check the evidence format.") from None


def run_step(root, step, row):
    folder = inside(root, step.cwd)
    separate = step.evidence == "go"
    code, output = execute(step.run, folder, step.timeout_seconds, separate=separate)
    row["exit"] = code
    if step.evidence != "exit":
        row["tests"] = counts(step.evidence, output)
    require(code == 0, "The command failed. Reproduce this step privately for details.")
    if "tests" in row:
        tests = row["tests"]
        require(tests["passed"] > 0 and not tests["failed"] and not tests["skipped"],
                "Tests failed, were skipped or did not run.")


def perform(summary, root, entry, tracked, args):
    base = None
    if args.base is not None:
        require(tracked, "A comparison revision requires a Git checkout.")
        base = commit(root, args.base)
    head = git(root, "rev-parse", "--verify", "HEAD") if tracked else None
    if base and not entry:
        prior = git(root, "ls-tree", "--name-only", base, "--", *ENTRIES)
        require(prior == "", "The comparison base had a verifier. Register its replacement before discovery.")
    registration = HOST if entry == HARNESS else entry
    original = file_id(root / registration) if registration else None
    summary.update(mode={HARNESS: "harness", None: "discovered"}[entry],
                   base=base, head=head)
    mode, steps = build(root, entry, base)
    summary["checks"] = [step.describe() for step in steps]
    if args.action == "plan":
        summary["status"] = "planned"
        return

    def verify_inputs():
        require(checkout() == (root, tracked) and authority(root) == entry
                and (not entry or original == file_id(root / registration)),
                "The project or its CI registration changed during this run.")
        if tracked:
            require(git(root, "rev-parse", "--verify", "HEAD") == head, "HEAD changed during this run.")

    for row in summary["checks"]:
        row["status"] = "not-run"
    for step, row in zip(steps, summary["checks"]):
        verify_inputs()
        row["status"] = "failed"
        if entry == HARNESS:
            from harness import check
            check(root, step, row, head, base)
            summary["base"] = row["base"]
            if not row["operations"]:
                row["status"] = "not-selected"
        else:
            run_step(root, step, row)
        if row["status"] != "not-selected":
            row["status"] = "passed"
    verify_inputs()
    require(build(root, entry, base) == (mode, steps), "The selected checks changed. Review the new plan.")
    if any(row["status"] == "not-selected" for row in summary["checks"]):
        summary.update(status="unverified", error="Harness passed with no operations. Check the required scope.")
    else:
        summary["status"] = "passed"


def present(summary, machine):
    if machine:
        print(json.dumps(summary, sort_keys=True, allow_nan=False))
        return
    for row in summary["checks"]:
        parts = [row["status"], row["id"], row["cwd"], row["evidence"]]
        if "exit" in row:
            parts.append(f'exit={row["exit"]}')
        for key, value in row.get("tests", {}).items():
            parts.append(f"{key}={value}")
        if "operations" in row:
            parts.append(f'operations={row["operations"]}')
        print("  ".join(parts))
    if "error" in summary:
        label = "CHECK-FAILED" if summary["checks"] else "INPUT-MISSING"
        if summary["status"] == "unverified":
            label = "UNVERIFIED"
        print(f'[{label}] {summary["error"]}', file=sys.stderr)
    else:
        print(f'Local CI {summary["status"]} ({summary["mode"]})')


def main(argv):
    result = {"schema": "openchrono-local-ci/v1", "status": "failed", "checks": []}
    try:
        root, tracked = checkout()
        entry = authority(root)
        if entry == DRIVER:
            require(tracked, "The native project verifier requires a Git checkout.")
            native(root, argv)
        args = arguments(argv)
        perform(result, root, entry, tracked, args)
    except Stopped as exc:
        result["error"] = str(exc)
    except (OSError, RuntimeError, ValueError, ImportError, OverflowError):
        result["error"] = "Cannot read the project or run its checks. Check the installation and local paths."
    except KeyboardInterrupt:
        result["error"] = "Interrupted. Rerun the checks."
    present(result, "--json" in argv)
    if result["status"] == "unverified":
        return 3
    return int(result["status"] not in ("planned", "passed"))


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
