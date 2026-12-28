"""ChronoAI backend CI extension gates executed as registered Chrono Harness actions."""

import argparse
import json
import os
from pathlib import Path, PureWindowsPath
import re
import shutil
import subprocess
import sys
import tempfile


SCHEMA = "openchrono-backend-gates/v1"
RESULT_SCHEMA = "openchrono-backend-gates-result/v1"
BRANCH_KEYWORDS = frozenset({"if", "else", "match", "loop", "while", "for"})
SKIP_DIRS = frozenset({".git", "target", "node_modules", "__pycache__"})
HEX64 = re.compile(r"^[a-f0-9]{64}$")
IDENT = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")


class GateError(Exception):
    """Deterministic gate refusal or configuration error."""


def _require(ok, message):
    if not ok:
        raise GateError(message)


def _unique_object(pairs):
    obj = dict(pairs)
    _require(len(obj) == len(pairs), "Duplicate JSON key in backend gate configuration.")
    return obj


def _inside(root, rel):
    _require(
        isinstance(rel, str)
        and rel
        and rel.isprintable()
        and "\\" not in rel
        and not PureWindowsPath(rel).drive
        and ":" not in rel
        and (rel == "." or not set(rel.split("/")) & {"", ".", "..", ".git"}),
        f"Invalid project-relative path: {rel!r}",
    )
    path = (root / rel).resolve()
    _require(path == root / rel and path.is_relative_to(root), f"Path escapes project root: {rel}")
    return path


def _load_config(root, config_rel):
    path = _inside(root, config_rel)
    _require(path.is_file(), f"Missing backend gate configuration: {config_rel}")
    try:
        cfg = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=_unique_object)
    except (OSError, UnicodeDecodeError, ValueError) as exc:
        raise GateError(f"Invalid UTF-8 JSON in {config_rel}: {exc}") from None
    _require(isinstance(cfg, dict) and cfg.get("schema") == SCHEMA, f"Expected schema {SCHEMA!r} in {config_rel}.")
    allowed = {"schema", "boundaries", "boundary_flow", "proof_controls", "unit_mutants"}
    _require(set(cfg) <= allowed, f"Unsupported top-level keys in {config_rel}: {sorted(set(cfg) - allowed)}")
    return cfg


def _run(argv, cwd, *, env=None, timeout=600):
    _require(
        isinstance(argv, list) and argv and all(isinstance(x, str) and x for x in argv),
        "Gate command must be a non-empty string argument array.",
    )
    run_env = dict(os.environ, NO_COLOR="1", CARGO_TERM_COLOR="never")
    if env:
        run_env.update(env)
    try:
        proc = subprocess.run(
            argv,
            cwd=cwd,
            env=run_env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=timeout,
            shell=False,
        )
    except FileNotFoundError:
        raise GateError(f"Required executable not found: {argv[0]}") from None
    except subprocess.TimeoutExpired:
        raise GateError(f"Command timed out after {timeout}s: {' '.join(argv)}") from None
    except OSError as exc:
        raise GateError(f"Failed to execute {argv[0]}: {exc}") from None
    stdout = proc.stdout.decode("utf-8", errors="replace")
    stderr = proc.stderr.decode("utf-8", errors="replace")
    return proc.returncode, stdout, stderr


def _copy_workspace(root, dst):
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        rel_dir = Path(dirpath).relative_to(root)
        if rel_dir.parts[:2] == (".chrono-harness", "state") or rel_dir.parts[:2] == (".chrono-harness", "bin"):
            dirnames[:] = []
            continue
        dirnames[:] = [
            d for d in dirnames
            if d not in SKIP_DIRS
            and not (rel_dir == Path(".chrono-harness") and d in {"state", "bin"})
            and not (Path(dirpath) / d).is_symlink()
        ]
        target_dir = dst / rel_dir
        target_dir.mkdir(parents=True, exist_ok=True)
        for filename in filenames:
            src_file = Path(dirpath) / filename
            if src_file.is_symlink() or not src_file.is_file():
                continue
            shutil.copy2(src_file, target_dir / filename)


def _check_dag(graph):
    state = {}

    def visit(node, stack):
        mark = state.get(node, 0)
        if mark == 1:
            cycle = " -> ".join([*stack[stack.index(node):], node])
            raise GateError(f"Cyclic allowed_dependencies in boundaries config: {cycle}")
        if mark == 2:
            return
        state[node] = 1
        for dep in graph.get(node, ()):
            _require(dep in graph, f"Package {node!r} allows unknown internal package {dep!r}.")
            visit(dep, [*stack, dep])
        state[node] = 2

    for pkg in sorted(graph):
        visit(pkg, [pkg])


def check_boundaries(root, section):
    """Enforce crate dependency allowlists (no reverse/cyclic edges) and optional policy commands."""
    _require(isinstance(section, dict), "'boundaries' must be an object.")
    manifest_rel = section.get("manifest_path", "Cargo.toml")
    _inside(root, manifest_rel)
    packages_cfg = section.get("packages")
    _require(isinstance(packages_cfg, dict) and packages_cfg, "'boundaries.packages' must declare workspace crates.")
    allow_prod = {}
    allow_dev = {}
    for name, rule in packages_cfg.items():
        _require(isinstance(rule, dict), f"Boundary entry for {name!r} must be an object.")
        deps = rule.get("allowed_dependencies", [])
        dev_deps = rule.get("allowed_dev_dependencies", deps)
        _require(
            isinstance(deps, list) and all(isinstance(d, str) and d != name for d in deps),
            f"Invalid allowed_dependencies for {name!r}.",
        )
        _require(
            isinstance(dev_deps, list) and all(isinstance(d, str) and d != name for d in dev_deps),
            f"Invalid allowed_dev_dependencies for {name!r}.",
        )
        allow_prod[name] = set(deps)
        allow_dev[name] = set(deps) | set(dev_deps)

    _check_dag(allow_prod)

    code, stdout, stderr = _run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked", "--manifest-path", manifest_rel],
        root,
    )
    _require(code == 0, f"cargo metadata failed for {manifest_rel}: {stderr.strip()}")
    meta = json.loads(stdout)
    workspace_ids = set(meta.get("workspace_members", []))
    workspace_pkgs = {pkg["name"]: pkg for pkg in meta.get("packages", []) if pkg["id"] in workspace_ids}
    _require(workspace_pkgs, f"No workspace packages discovered in {manifest_rel}.")

    undeclared = sorted(set(workspace_pkgs) - set(packages_cfg))
    missing = sorted(set(packages_cfg) - set(workspace_pkgs))
    _require(not undeclared, f"Unregistered workspace crates in boundaries.packages: {undeclared}")
    _require(not missing, f"Declared crates missing from Cargo workspace: {missing}")

    violations = []
    checked_edges = 0
    for name in sorted(workspace_pkgs):
        pkg = workspace_pkgs[name]
        for dep in pkg.get("dependencies", []):
            target = dep["name"]
            if target not in workspace_pkgs:
                continue
            checked_edges += 1
            kind = dep.get("kind")
            permitted = allow_dev[name] if kind == "dev" else allow_prod[name]
            if target not in permitted:
                label = "dev-dependency" if kind == "dev" else "dependency"
                violations.append(f"{name} -> {target} ({label} is not in allowed_dependencies)")
    _require(not violations, "Crate boundary violations:\n  " + "\n  ".join(violations))

    external = section.get("external_checks", [])
    _require(isinstance(external, list), "'boundaries.external_checks' must be a list.")
    for cmd in external:
        code, _, stderr = _run(cmd, root)
        _require(code == 0, f"External boundary check failed ({' '.join(cmd)}): {stderr.strip()}")

    return {"packages": len(workspace_pkgs), "internal_edges_checked": checked_edges, "external_checks": len(external)}


def _tokenize_rust(source):
    """Yield (kind, text, line) tokens while stripping comments, strings, raw strings and char literals."""
    n = len(source)
    i = 0
    line = 1
    while i < n:
        ch = source[i]
        if ch == "\n":
            line += 1
            i += 1
            continue
        if ch in " \t\r":
            i += 1
            continue
        # Line comment
        if source.startswith("//", i):
            end = source.find("\n", i)
            if end == -1:
                end = n
            yield ("line_comment", source[i:end], line)
            i = end
            continue
        # Nested block comment
        if source.startswith("/*", i):
            start_line = line
            depth = 1
            i += 2
            while i < n and depth > 0:
                if source.startswith("/*", i):
                    depth += 1
                    i += 2
                elif source.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    if source[i] == "\n":
                        line += 1
                    i += 1
            _require(depth == 0, f"Unterminated block comment starting on line {start_line}.")
            continue
        # Raw string r#"..."# or br#"..."#
        raw_prefix = 0
        if ch in ("r", "b"):
            if ch == "b" and i + 1 < n and source[i + 1] == "r":
                raw_prefix = 2
            elif ch == "r":
                raw_prefix = 1
        if raw_prefix:
            j = i + raw_prefix
            hashes = 0
            while j < n and source[j] == "#":
                hashes += 1
                j += 1
            if j < n and source[j] == '"':
                closing = '"' + ("#" * hashes)
                end = source.find(closing, j + 1)
                _require(end != -1, f"Unterminated raw string on line {line}.")
                line += source.count("\n", j + 1, end)
                i = end + len(closing)
                yield ("literal", '""', line)
                continue
        # Ordinary or byte string
        if ch == '"' or source.startswith('b"', i):
            start_line = line
            i += 2 if ch == "b" else 1
            while i < n and source[i] != '"':
                if source[i] == "\\":
                    if i + 1 < n and source[i + 1] == "\n":
                        line += 1
                    i += 2
                    continue
                if source[i] == "\n":
                    line += 1
                i += 1
            _require(i < n, f"Unterminated string literal starting on line {start_line}.")
            i += 1
            yield ("literal", '""', start_line)
            continue
        # Character literal vs lifetime ('a vs 'a')
        if ch == "'" or source.startswith("b'", i):
            offset = 2 if ch == "b" else 1
            j = i + offset
            if j < n and source[j] == "\\":
                end = source.find("'", j + 2)
                if end != -1 and "\n" not in source[j:end]:
                    i = end + 1
                    yield ("literal", "'c'", line)
                    continue
            elif j + 1 < n and source[j + 1] == "'" and source[j] != "\n":
                i = j + 2
                yield ("literal", "'c'", line)
                continue
            # Lifetime token: consume tick + identifier
            j = i + 1
            while j < n and (source[j].isalnum() or source[j] == "_"):
                j += 1
            yield ("lifetime", source[i:j], line)
            i = j
            continue
        # Identifier or keyword
        if ch.isalpha() or ch == "_":
            j = i + 1
            while j < n and (source[j].isalnum() or source[j] == "_"):
                j += 1
            yield ("ident", source[i:j], line)
            i = j
            continue
        # Punctuation
        yield ("punct", ch, line)
        i += 1


def _skip_bracketed(tokens, idx, open_ch, close_ch):
    depth = 0
    n = len(tokens)
    while idx < n:
        kind, text, _ = tokens[idx]
        if kind == "punct" and text == open_ch:
            depth += 1
        elif kind == "punct" and text == close_ch:
            depth -= 1
            if depth == 0:
                return idx + 1
        idx += 1
    raise GateError(f"Unbalanced {open_ch}{close_ch} in Rust source.")


def check_boundary_flow(root, section):
    """Ensure // verus-boundary adapter functions do not hide business control-flow branches."""
    _require(isinstance(section, dict), "'boundary_flow' must be an object.")
    sources = section.get("sources")
    _require(isinstance(sources, list) and sources, "'boundary_flow.sources' must list Rust production files.")
    inspected_functions = 0
    violations = []

    for rel in sources:
        path = _inside(root, rel)
        _require(path.is_file(), f"Missing Rust source in boundary_flow.sources: {rel}")
        tokens = list(_tokenize_rust(path.read_text(encoding="utf-8")))
        i = 0
        n = len(tokens)
        while i < n:
            kind, text, line = tokens[i]
            if kind != "line_comment" or not text.lstrip("/").lstrip().startswith("verus-boundary"):
                i += 1
                continue
            marker_body = text[2:].strip()
            parts = marker_body.split(None, 2)
            _require(
                len(parts) == 3 and parts[0] == "verus-boundary" and HEX64.match(parts[1]) and parts[2].strip(),
                f"{rel}:{line}: expected '// verus-boundary <64-hex-sha256> <reason>'",
            )
            # Advance across doc comments and outer attributes #[...] to the attached fn
            j = i + 1
            while j < n:
                tk, tv, tl = tokens[j]
                if tk == "line_comment" and tv.startswith("///"):
                    j += 1
                    continue
                if tk == "punct" and tv == "#" and j + 1 < n and tokens[j + 1][:2] == ("punct", "["):
                    j = _skip_bracketed(tokens, j + 1, "[", "]")
                    continue
                if tk == "ident" and tv in {"pub", "async", "unsafe", "const", "extern"}:
                    j += 1
                    if tv == "pub" and j < n and tokens[j][:2] == ("punct", "("):
                        j = _skip_bracketed(tokens, j, "(", ")")
                    elif tv == "extern" and j < n and tokens[j][0] == "literal":
                        j += 1
                    continue
                break
            _require(
                j < n and tokens[j][:2] == ("ident", "fn") and j + 1 < n and tokens[j + 1][0] == "ident",
                f"{rel}:{line}: // verus-boundary must immediately precede a production fn declaration.",
            )
            fn_name = tokens[j + 1][1]
            # Locate opening '{' of the function body (skipping signature, generics, params, return type, where clause)
            k = j + 2
            paren_depth = 0
            angle_depth = 0
            while k < n:
                tk, tv, _ = tokens[k]
                if tk == "punct":
                    if tv == "(":
                        paren_depth += 1
                    elif tv == ")":
                        paren_depth = max(0, paren_depth - 1)
                    elif tv == "<" and paren_depth == 0:
                        angle_depth += 1
                    elif tv == ">" and paren_depth == 0 and angle_depth > 0:
                        angle_depth -= 1
                    elif tv == "{" and paren_depth == 0 and angle_depth == 0:
                        break
                k += 1
            _require(k < n and tokens[k][:2] == ("punct", "{"), f"{rel}:{line}: missing body for fn {fn_name}.")
            body_end = _skip_bracketed(tokens, k, "{", "}")
            inspected_functions += 1
            for bk, bv, bl in tokens[k + 1 : body_end - 1]:
                if bk == "ident" and bv in BRANCH_KEYWORDS:
                    violations.append(
                        f"{rel}:{bl}: boundary function '{fn_name}' contains branching keyword '{bv}'; "
                        "extract decisions into a Verus-proved function"
                    )
            i = body_end

    _require(not violations, "verus-boundary control-flow violations:\n  " + "\n  ".join(violations))
    return {"sources": len(sources), "boundary_functions_checked": inspected_functions}


def _apply_single_edit(file_path, find, replace, label):
    _require(isinstance(find, str) and find and isinstance(replace, str) and find != replace,
             f"Invalid find/replace in {label}.")
    text = file_path.read_text(encoding="utf-8")
    count = text.count(find)
    _require(count == 1, f"{label}: expected 'find' snippet to match once in {file_path.name}, matched {count} times.")
    file_path.write_text(text.replace(find, replace, 1), encoding="utf-8")


def _verus_verification_failed(stdout, stderr):
    """Distinguish genuine Verus verification failure from a syntax or invocation error."""
    for chunk in (stdout, stderr):
        start = chunk.find("{")
        end = chunk.rfind("}")
        if start != -1 and end > start:
            try:
                payload = json.loads(chunk[start : end + 1])
                results = payload.get("verification-results")
                if isinstance(results, dict):
                    errors = results.get("errors")
                    return isinstance(errors, int) and errors > 0
            except ValueError:
                pass
    combined = (stdout + "\n" + stderr).lower()
    if "verification results::" in combined and "0 errors" not in combined and "error" in combined:
        return True
    return False


def check_proof_controls(root, controls):
    """Verify each intentional wrong mutation fails Verus postcondition/assertion verification."""
    _require(isinstance(controls, list) and controls, "'proof_controls' must be a non-empty list.")
    seen = set()
    with tempfile.TemporaryDirectory(prefix="openchrono-proof-controls-") as tmp:
        tmp_root = Path(tmp)
        for item in controls:
            _require(isinstance(item, dict), "Each proof_controls entry must be an object.")
            cid = item.get("id")
            _require(isinstance(cid, str) and cid and cid not in seen, f"Invalid or duplicate proof control id: {cid!r}")
            seen.add(cid)
            source_rel = item.get("source")
            proof_root_rel = item.get("root", source_rel)
            _inside(root, source_rel)
            _inside(root, proof_root_rel)
            verus_bin = item.get("verus", os.environ.get("VERUS", "verus"))
            extra = item.get("extra_args", [])
            _require(isinstance(extra, list) and all(isinstance(a, str) for a in extra),
                     f"Invalid extra_args in proof control {cid!r}.")
            expect = item.get("expect_output", "")
            _require(isinstance(expect, str), f"Invalid expect_output in proof control {cid!r}.")

            work = tmp_root / cid
            _copy_workspace(root, work)
            _apply_single_edit(work / source_rel, item.get("find"), item.get("replace"), f"proof control {cid!r}")
            out_lib = work / ".proof-control.rlib"
            argv = [
                verus_bin,
                "--crate-type=lib",
                "--no-cheating",
                "--no-external-by-default",
                "--output-json",
                *extra,
                proof_root_rel,
                "-o",
                str(out_lib),
            ]
            code, stdout, stderr = _run(argv, work)
            _require(
                code != 0,
                f"Proof control {cid!r} PASSED on mutated code ({source_rel}): contract is vacuous or too weak.",
            )
            _require(
                _verus_verification_failed(stdout, stderr),
                f"Proof control {cid!r} failed compilation/invocation before Verus verification:\n{stderr.strip() or stdout.strip()}",
            )
            if expect:
                combined = stdout + "\n" + stderr
                _require(
                    expect in combined,
                    f"Proof control {cid!r} did not produce expected diagnostic {expect!r}.",
                )
    return {"controls_verified": len(controls)}


def _test_failure_confirmed(test_argv, stdout, stderr):
    """Reject compiler/syntax errors posing as killed unit mutants for Cargo/unittest/pytest."""
    combined = stdout + "\n" + stderr
    prog = Path(test_argv[0]).name
    if prog == "cargo" or (prog == "rustup" and "cargo" in test_argv):
        return "test result: FAILED." in combined or "nextest run" in combined.lower()
    if "unittest" in test_argv:
        return "FAILED (" in combined
    if "pytest" in test_argv:
        return " failed" in combined.lower()
    return True


def check_unit_mutants(root, mutants):
    """Verify intentional code mutations are caught by unit tests (no assertion-free fake tests)."""
    _require(isinstance(mutants, list) and mutants, "'unit_mutants' must be a non-empty list.")
    seen = set()
    with tempfile.TemporaryDirectory(prefix="openchrono-unit-mutants-") as tmp:
        tmp_root = Path(tmp)
        shared_target = tmp_root / "cargo-target"
        shared_target.mkdir()
        env = {"CARGO_TARGET_DIR": str(shared_target), "PYTHONDONTWRITEBYTECODE": "1"}

        # Run each distinct baseline test command once on clean copied sources first.
        baseline_work = tmp_root / "_baseline"
        _copy_workspace(root, baseline_work)
        verified_cmds = set()
        for item in mutants:
            _require(isinstance(item, dict), "Each unit_mutants entry must be an object.")
            cmd = item.get("test_argv")
            _require(isinstance(cmd, list) and cmd and all(isinstance(x, str) and x for x in cmd),
                     f"Invalid test_argv in unit mutant {item.get('id')!r}.")
            key = tuple(cmd)
            if key not in verified_cmds:
                code, stdout, stderr = _run(cmd, baseline_work, env=env)
                _require(
                    code == 0,
                    f"Baseline unit tests failed before mutation ({' '.join(cmd)}):\n{stderr.strip() or stdout.strip()}",
                )
                verified_cmds.add(key)

        for idx, item in enumerate(mutants):
            mid = item.get("id")
            _require(isinstance(mid, str) and mid and mid not in seen, f"Invalid or duplicate unit mutant id: {mid!r}")
            seen.add(mid)
            source_rel = item.get("source")
            _inside(root, source_rel)
            work = tmp_root / f"mutant-{idx}"
            _copy_workspace(root, work)
            _apply_single_edit(work / source_rel, item.get("find"), item.get("replace"), f"unit mutant {mid!r}")
            cmd = item["test_argv"]
            code, stdout, stderr = _run(cmd, work, env=env)
            _require(
                code != 0,
                f"Surviving unit mutant {mid!r} ({source_rel}): unit tests still passed after mutation.",
            )
            _require(
                _test_failure_confirmed(cmd, stdout, stderr),
                f"Unit mutant {mid!r} broke compilation instead of failing a test assertion:\n{stderr.strip() or stdout.strip()}",
            )
    return {"mutants_killed": len(mutants)}


def run_gates(root, config_rel, action):
    cfg = _load_config(root, config_rel)
    summary = {"schema": RESULT_SCHEMA, "action": action, "status": "passed", "results": {}}
    mapping = (
        ("boundaries", "boundaries", check_boundaries),
        ("boundary-flow", "boundary_flow", check_boundary_flow),
        ("proof-controls", "proof_controls", check_proof_controls),
        ("unit-mutants", "unit_mutants", check_unit_mutants),
    )
    ran = 0
    for cli_name, key, handler in mapping:
        if action not in ("all", cli_name):
            continue
        if action == "all" and key not in cfg:
            continue
        _require(key in cfg, f"Section {key!r} is not configured in {config_rel}.")
        summary["results"][key] = handler(root, cfg[key])
        ran += 1
    _require(ran > 0, f"No backend gates configured for action {action!r} in {config_rel}.")
    return summary


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument(
        "action",
        choices=("all", "boundaries", "boundary-flow", "proof-controls", "unit-mutants"),
    )
    parser.add_argument("--config", default=".chrono-harness/backend-gates.json", help="project-relative config path")
    parser.add_argument("--root", default=".", help="project root directory")
    args = parser.parse_args(argv)
    try:
        root = Path(args.root).resolve()
        _require(root.is_dir(), "Project root directory does not exist.")
        summary = run_gates(root, args.config, args.action)
    except GateError as exc:
        print(json.dumps({"schema": RESULT_SCHEMA, "action": args.action, "status": "failed", "error": str(exc)}),
              file=sys.stderr)
        return 1
    print(json.dumps(summary, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
