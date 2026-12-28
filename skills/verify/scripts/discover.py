"""Read conventional project registrations for the portable verifier fallback."""

import ast
import configparser
import json
import os
import re
import stat
from collections import defaultdict
from fnmatch import fnmatchcase
from pathlib import Path, PurePosixPath

try:
    import tomllib
except ModuleNotFoundError:  # Python 3.9 and 3.10
    tomllib = None


_PLAN = " Adopt Chrono Harness and register checks in .chrono-harness/projects.json and .chrono-harness/FILEMAP.json."
_BAD_METADATA = "Use valid, readable, regular project manifests." + _PLAN
_SKIP_DIRS = {
    "__fixtures__", "__pycache__", "coverage", "fixtures",
    "node_modules", "site-packages", "target", "testdata", "vendor", "venv",
}
_OUTPUT_DIRS = {"build", "dist"}
_NODE_LOCKS = {
    "package-lock.json": "npm",
    "npm-shrinkwrap.json": "npm",
    "pnpm-lock.yaml": "pnpm",
    "yarn.lock": "yarn",
}
_ALL_NODE_LOCKS = _NODE_LOCKS.keys() | {"bun.lock", "bun.lockb", "deno.lock"}
_NODE_CONFIG = {".npmrc", ".yarnrc", ".yarnrc.yml", ".pnpmfile.cjs", ".pnp.cjs", "pnpmfile.cjs"}
_NODE_TOOLS = {
    "astro", "biome", "esbuild", "eslint", "next", "oxlint", "parcel", "prettier",
    "react-scripts", "rollup", "rspack", "standard", "stylelint", "svelte-check",
    "tsc", "tsup", "vite", "vue-tsc", "webpack",
}
_WORKSPACE_MARKERS = {"go.work", "lerna.json", "nx.json", "pnpm-workspace.yaml", "rush.json"}
_UNITTEST_CASES = {"TestCase", "IsolatedAsyncioTestCase"}
_PYTEST_FILES = {"pytest.ini", ".pytest.ini", "pytest.toml", ".pytest.toml"}
_PYTHON_FILES = _PYTEST_FILES | {"pyproject.toml", "setup.cfg", "setup.py", "tox.ini"}
_OTHER_PROJECTS = {
    "BUILD.bazel", "CMakeLists.txt", "Gemfile", "MODULE.bazel", "Package.swift",
    "WORKSPACE", "WORKSPACE.bazel", "build.gradle", "build.gradle.kts", "build.zig",
    "composer.json", "deno.json", "deno.jsonc", "meson.build", "mix.exs", "pom.xml",
    "pubspec.yaml", "settings.gradle", "settings.gradle.kts",
}
_MARKERS = {
    "Cargo.toml", "Cargo.lock", "go.mod", "go.sum", "package.json",
    ".gitmodules", "__init__.py", "conftest.py",
} | _ALL_NODE_LOCKS | _NODE_CONFIG | _PYTHON_FILES | _OTHER_PROJECTS | _WORKSPACE_MARKERS
_NESTED_CI = {
    ".agents": ("skills", "verify", "verify"),
    ".chrono-harness": (),
    ".circleci": ("config.yml",),
    ".github": ("workflows",),
    ".gitlab-ci.yml": (),
}
_OTHER_MANIFEST = re.compile(r".+\.(?:slnx?|[cf]sproj|vbproj|vcxproj)\Z")
_TEST_FILE = re.compile(r"(?:test.*|.+_test)\.py\Z")
_NODE_SOURCE = r"\.[cm]?[jt]sx?"
_NODE_TEST_FILE = re.compile(r"(?:test(?:-.+)?|.+[._-](?:test|spec))" + _NODE_SOURCE + r"\Z")
_NODE_NATIVE_TEST = re.compile(r"(?:test(?:-.+)?|.+[._-]test)\.[cm]?js\Z")
_MAX_MANIFEST_BYTES = 1024 * 1024

# On older Python recognize only bare tables and simple assignments. Refuse
# layouts outside this subset instead of guessing where a TOML field belongs.
_BARE_KEY = r"[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*"
_TOML_STRING = r"""(?:"[^"\\\x00-\x1f\x7f]*"|'[^'\\\x00-\x1f\x7f]*')"""
_TOML_ITEM = re.compile(
    rf"(?P<header>\[[ \t]*(?P<table>{_BARE_KEY})[ \t]*\])"
    rf"|(?P<key>[A-Za-z0-9_-]+)[ \t]*=[ \t]*"
    rf"(?P<value>{_TOML_STRING}|true|false|[+-]?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?|\[)",
)
_TOML_GAP = re.compile(r"(?:[ \t\n]|#[^\n]*)*")
_TOML_END = re.compile(r"[ \t]*(?:#[^\n]*)?(?:\n|\Z)")
_TOML_ELEMENT = re.compile(_TOML_STRING)


def _nested_policy(path, parts):
    # Test each path segment without crossing a symlink.
    for part in parts:
        if path.is_symlink():
            return True
        if not path.is_dir():
            return False
        path /= part
    return path.is_symlink() or path.exists()


def _directories(root):
    """Index only relevant names and never follow linked directory entries."""
    directories = {}
    pending = [root]
    while pending:
        directory = pending.pop()
        parts = directory.relative_to(root).parts
        names = set()
        with os.scandir(directory) as entries:
            for entry in sorted(entries, key=lambda entry: entry.name):
                name = entry.name
                if name == ".git" and directory != root:
                    raise ValueError("Declare checks for nested Git projects explicitly." + _PLAN)
                if directory != root and name in _NESTED_CI and _nested_policy(directory / name, _NESTED_CI[name]):
                    raise ValueError("Declare checks for subprojects with their own CI configuration." + _PLAN)
                if (name in _MARKERS or _OTHER_MANIFEST.fullmatch(name) or _TEST_FILE.fullmatch(name)
                        or _NODE_TEST_FILE.fullmatch(name) or name.endswith("_test.go")
                        or ("tests" in parts and name.endswith(".rs"))
                        or ("test" in parts and re.fullmatch(r".+" + _NODE_SOURCE, name))):
                    if not entry.is_file(follow_symlinks=False):
                        raise ValueError(_BAD_METADATA)
                    names.add(name)
                elif not name.startswith(".") and name not in _SKIP_DIRS:
                    if entry.is_dir(follow_symlinks=False):
                        pending.append(directory / name)
        if names - {"__init__.py"} and _OUTPUT_DIRS.intersection(parts):
            raise ValueError("Declare checks for components in build or distribution directories." + _PLAN)
        directories[directory] = names
    return dict(sorted(directories.items()))


def _read_bytes(path):
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    with os.fdopen(os.open(path, flags), "rb") as file:
        if not stat.S_ISREG(os.fstat(file.fileno()).st_mode):
            raise ValueError(_BAD_METADATA)
        data = file.read(_MAX_MANIFEST_BYTES + 1)
    if len(data) > _MAX_MANIFEST_BYTES:
        raise ValueError(_BAD_METADATA)
    return data


def _read(path):
    return _read_bytes(path).decode("utf-8-sig").replace("\r\n", "\n")


def _legacy_toml(text):
    message = "Use Python 3.11+ for complex TOML metadata." + _PLAN
    data = table = {}
    seen = set()
    pos = 0
    while (pos := _TOML_GAP.match(text, pos).end()) < len(text):
        item = _TOML_ITEM.match(text, pos)
        if item is None:
            raise ValueError(message)
        pos = item.end()
        if item["header"]:
            name = item["table"]
            if name in seen:
                raise ValueError(message)
            seen.add(name)
            table = data
            for part in name.split("."):
                table = table.setdefault(part, {})
                if not isinstance(table, dict):
                    raise ValueError(message)
        else:
            key = item["key"]
            if key in table:
                raise ValueError(message)
            value = item["value"]
            if value == "[":
                values = []
                pos = _TOML_GAP.match(text, pos).end()
                while text[pos:pos + 1] != "]":
                    element = _TOML_ELEMENT.match(text, pos)
                    if element is None:
                        raise ValueError(message)
                    values.append(element[0][1:-1])
                    pos = _TOML_GAP.match(text, element.end()).end()
                    if text[pos:pos + 1] == "]":
                        break
                    if text[pos:pos + 1] != ",":
                        raise ValueError(message)
                    pos = _TOML_GAP.match(text, pos + 1).end()
                pos += 1
                table[key] = values
            elif value in {"true", "false"}:
                table[key] = value == "true"
            else:
                try:
                    table[key] = ast.literal_eval(value)
                except (SyntaxError, ValueError):
                    raise ValueError(message) from None
        end = _TOML_END.match(text, pos)
        if end is None:
            raise ValueError(message)
        pos = end.end()
    return data


def _toml(path):
    text = _read(path)
    if tomllib is None:
        return _legacy_toml(text)
    try:
        return tomllib.loads(text)
    except (ValueError, RecursionError):
        raise ValueError(_BAD_METADATA) from None


def _table(data, key):
    value = data.get(key, {})
    if not isinstance(value, dict):
        raise ValueError(_BAD_METADATA)
    return value


def _cargo_paths(section, key):
    values = section.get(key, [])
    if not isinstance(values, list) or any(
        not isinstance(value, str) or not value or "\\" in value for value in values
    ):
        raise ValueError("Use a literal Cargo workspace members or exclude array." + _PLAN)
    paths = [PurePosixPath(value) for value in values]
    if any(path.is_absolute() or ".." in path.parts or
           any("**" in part or "[" in part for part in path.parts) for path in paths):
        raise ValueError("Use local Cargo workspace paths or simple member globs." + _PLAN)
    return paths


def _matches(path, pattern):
    return len(path.parts) == len(pattern.parts) and all(
        fnmatchcase(name, part) for name, part in zip(path.parts, pattern.parts)
    )


def _cargo_excluded(path, patterns):
    return any(_matches(prefix, pattern) for pattern in patterns for prefix in (path, *path.parents))


def _conditional_attribute(source):
    """Look for an attribute opening. A bare mention of cfg in prose is harmless."""
    # Rust permits comments between attribute tokens. Unfamiliar separators need
    # an explicit plan, including nested comments in a possible attribute.
    gap = r"(?:\s|//[^\n]*(?:\n|\Z)|/\*(?:[^*/]|\*(?!/)|/(?!\*))*\*/)*"
    opening = rf"#{gap}(?:!{gap})?\[{gap}"
    return re.search(opening + r"(?:r#)?cfg(?:_attr)?\b", source) is not None or (
        "/*" in source and re.search(r"#\s*!?\s*(?:\[\s*)?/\*(?:[^*/]|\*(?!/)|/(?!\*))*?/\*", source)
        is not None
    )


def _cargo_checks(directories):
    manifests = {
        path: _toml(path / "Cargo.toml")
        for path, names in directories.items() if "Cargo.toml" in names
    }
    workspaces = {
        path: (_cargo_paths(_table(tables, "workspace"), "members"),
               _cargo_paths(_table(tables, "workspace"), "exclude"))
        for path, tables in manifests.items() if "workspace" in tables
    }
    for workspace, (members, excluded) in workspaces.items():
        local = [path.relative_to(workspace) for path in directories if path.is_relative_to(workspace)]
        for pattern in members:
            matched = [path for path in local if _matches(path, pattern) and not _cargo_excluded(path, excluded)]
            if not matched or any(workspace / path not in manifests for path in matched):
                raise ValueError("Restore missing Cargo workspace member manifests." + _PLAN)

    for directory, names in directories.items():
        owner = next((parent for parent in (directory, *directory.parents) if parent in manifests), None)
        if owner is None or "tests" not in directory.relative_to(owner).parts:
            continue
        for name in sorted(names):
            if name.endswith(".rs") and _conditional_attribute(_read(directory / name)):
                raise ValueError("Declare conditional Rust integration tests explicitly." + _PLAN)

    members_found = set()
    covered = set()
    for path, tables in manifests.items():
        if "package" not in tables and path not in workspaces:
            raise ValueError("Use a conventional Cargo package or workspace manifest." + _PLAN)
        package = _table(tables, "package")
        targets = tables.get("test", [])
        if not isinstance(targets, list) or any(not isinstance(target, dict) for target in targets):
            raise ValueError(_BAD_METADATA)
        if package.get("autotests") is False or any(
            target.get("required-features") or target.get("harness") is False for target in targets
        ):
            raise ValueError("Declare Cargo test targets with custom selection explicitly." + _PLAN)
        parent = next((ancestor for ancestor in path.parents if ancestor in workspaces), None)
        pointer = package.get("workspace")
        if parent is not None:
            members, excluded = workspaces[parent]
            relative = path.relative_to(parent)
            if not _cargo_excluded(relative, excluded):
                if path in workspaces or not any(_matches(relative, pattern) for pattern in members):
                    raise ValueError("Declare nested Cargo workspace ownership explicitly." + _PLAN)
                if "workspace" in package:
                    expected = PurePosixPath(os.path.relpath(parent, path)).as_posix()
                    if not isinstance(pointer, str) or PurePosixPath(pointer).as_posix() != expected:
                        raise ValueError("Resolve the conflicting Cargo workspace pointer." + _PLAN)
                covered.add(path)
                members_found.add(parent)
                continue
        if "workspace" in package:
            raise ValueError("Keep the Cargo workspace root inside the discovery root." + _PLAN)

    for path, tables in manifests.items():
        if path in covered:
            continue
        if "package" not in tables and path not in members_found:
            raise ValueError("Register at least one package in the Cargo workspace." + _PLAN)
        if "Cargo.lock" not in directories[path]:
            raise ValueError("Provide the Cargo.lock for each selected Cargo project." + _PLAN)
        yield path, "cargo-fmt", ["cargo", "fmt", "--all", "--", "--check"], "exit"
        for command, evidence in (("check", "exit"), ("clippy", "exit"), ("test", "cargo")):
            args = ["cargo", command, "--workspace", "--locked", "--offline"]
            if command != "test":
                args.append("--all-targets")
            yield path, "cargo-" + command, args, evidence


def _json_object(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError(_BAD_METADATA)
        obj[key] = value
    return obj


def _node_commands(script):
    # Accept literal words joined by &&. Leave quoting, escapes and expansion
    # to a declared check with an explicit argv.
    parts = script.split("&&")
    word = r"[A-Za-z0-9_./@:=,+-]+"
    if any(not re.fullmatch(rf"[ \t]*{word}(?:[ \t]+{word})*[ \t]*", part) for part in parts):
        raise ValueError("Declare Node checks with simple commands and supported test output." + _PLAN)
    return [part.split() for part in parts]


def _node_test(commands):
    if len(commands) != 1 or commands[0][:2] != ["node", "--test"]:
        return False
    return commands[0][2:] in ([], ["--test-reporter", "tap"], ["--test-reporter=tap"])


_NODE_INFORMATION_FLAGS = {
    "h", "help", "v", "version", "showconfig", "printconfig", "findconfigpath",
    "inspectconfig", "envinfo", "listfilesonly", "dryrun", "init", "fix", "fixdryrun",
    "write", "w", "watch", "serve", "servedir",
}
_NODE_BUILD_SUBCOMMAND = {"astro", "next", "parcel", "react-scripts", "vite"}
_NODE_TEST_COMMAND = re.compile(
    r"(?:^|&&)[ \t]*(?:(?:node|tsx)[ \t]+--test|(?:jest|mocha|vitest|ava|tap)|playwright[ \t]+test)(?=\s|$)"
)


def _node_local(command):
    tool, *args = command
    if any(re.fullmatch(r"-[A-Za-z]{2,}", arg)
           or arg.lstrip("-").split("=", 1)[0].lower().replace("-", "") in _NODE_INFORMATION_FLAGS
           for arg in args if arg.startswith("-")):
        return False
    if tool in {"tsc", "vue-tsc"}:
        return args in ([], ["--noEmit"], ["-b"], ["--build"])
    if tool in _NODE_BUILD_SUBCOMMAND:
        return args[:1] == ["build"]
    if tool == "biome":
        return args[:1] in (["lint"], ["check"], ["ci"], ["format"])
    if args[:1] in (["serve"], ["preview"]):
        return False
    if tool == "node":
        # Permit direct repository check scripts without inline evaluation.
        return bool(args and not args[0].startswith("-")
                    and re.fullmatch(r"(?:\./)?(?:[\w.-]+/)*[\w.-]+\.[cm]?js", args[0])
                    and ".." not in PurePosixPath(args[0]).parts)
    return tool in _NODE_TOOLS


def _lockless_node_test(package, scripts, selected):
    lifecycle = {
        "dependencies", "install", "pack", "prepare", "publish", "prepublishOnly", "shrinkwrap",
        "restart", "start", "stop", "uninstall", "version",
    }
    lifecycle |= {prefix + name for name in lifecycle | scripts.keys() for prefix in ("pre", "post")}
    return (
        selected == ["test"] and scripts["test"] == "node --test"
        and not lifecycle.intersection(scripts) and "packageManager" not in package
        and all(package.get(field, {}) == {} for field in (
            "dependencies", "devDependencies", "optionalDependencies", "peerDependencies",
        ))
        and all(package.get(field, []) == [] or package[field] is False
                for field in ("bundledDependencies", "bundleDependencies"))
        and "packageManager" not in _table(package, "devEngines")
    )


def _node_checks(path, names, directories, packages, tests):
    try:
        package = json.loads(_read(path / "package.json"), object_pairs_hook=_json_object)
    except (ValueError, RecursionError):
        raise ValueError(_BAD_METADATA) from None
    if not isinstance(package, dict):
        raise ValueError(_BAD_METADATA)
    if "workspaces" in package:
        raise ValueError("Declare checks for Node workspaces explicitly." + _PLAN)
    if any(_NODE_CONFIG.intersection(directories.get(parent, ())) for parent in (path, *path.parents)):
        raise ValueError("Declare checks with Node package-manager configuration explicitly." + _PLAN)
    scripts = package.get("scripts", {})
    if not isinstance(scripts, dict) or any(not isinstance(value, str) for value in scripts.values()):
        raise ValueError(_BAD_METADATA)
    phases = ("lint", "typecheck", "test", "build")
    selected = [name for name in phases if name in scripts]
    if any(name not in phases and (
        name in {"check", "verify"} or set(re.split(r"[:._-]", name)).intersection(phases)
        or _NODE_TEST_COMMAND.search(script)
    ) for name, script in scripts.items()):
        raise ValueError("Declare additional Node check scripts explicitly." + _PLAN)
    if "test" not in scripts and tests:
        raise ValueError("Register a Node test script for the package's test files." + _PLAN)
    if any(not _NODE_NATIVE_TEST.fullmatch(name) and
           not ("test" in parent.relative_to(path).parts and re.fullmatch(r".+\.[cm]?js", name))
           for parent, name in tests):
        raise ValueError("Declare Node tests outside the default test discovery pattern explicitly." + _PLAN)
    if "test" in scripts and any(path in child.parents for child in packages):
        raise ValueError("Declare the test scope of nested Node packages explicitly." + _PLAN)
    locks = sorted(_NODE_LOCKS.keys() & names)
    if not names & _ALL_NODE_LOCKS and _lockless_node_test(package, scripts, selected):
        yield path, "node-test", ["node", "--test"], "node"
        return
    if len(locks) != 1 or len(names & _ALL_NODE_LOCKS) != 1:
        raise ValueError("Provide a single npm, pnpm or Yarn lockfile for each Node package." + _PLAN)
    manager = _NODE_LOCKS[locks[0]]
    if manager == "pnpm":
        lock = _read(path / locks[0])
        versions = re.findall(r"^lockfileVersion:[ \t]*(.+)$", lock, re.M)
        version = r"[0-9]+(?:\.[0-9]+)?"
        if "\\" in lock or len(versions) != 1 or not re.fullmatch(
            rf"""(?:{version}|'{version}'|"{version}")[ \t]*(?:#.*)?""", versions[0]
        ):
            raise ValueError("Use an unescaped conventional pnpm lockfile." + _PLAN)
    if "packageManager" in package:
        declared = package["packageManager"]
        if not isinstance(declared, str) or not re.fullmatch(rf"{manager}@[^\s@]+", declared):
            raise ValueError("Match packageManager to the Node lockfile." + _PLAN)
    if not selected:
        raise ValueError("Register a lint, typecheck, test or build script for the Node package." + _PLAN)
    for name in selected:
        if "pre" + name in scripts or "post" + name in scripts:
            raise ValueError("Declare checks with Node lifecycle hooks explicitly." + _PLAN)
        commands = _node_commands(scripts[name])
        if any(re.match(r"(?:deploy|publish|release)(?:[.:-]|$)", PurePosixPath(arg).name.lower())
               for command in commands for arg in command):
            raise ValueError("Use direct local Node check commands." + _PLAN)
        if name == "test":
            if not _node_test(commands):
                raise ValueError("Declare Node tests with paths, custom flags or frameworks explicitly." + _PLAN)
            evidence = "node"
        else:
            if not all(_node_local(command) for command in commands):
                raise ValueError("Use direct local Node check commands." + _PLAN)
            evidence = "exit"
        args = [manager, "--ignore-scripts"] if manager == "npm" else [manager]
        yield path, "node-" + name, [*args, "run", name], evidence


def _ini(path):
    parser = configparser.ConfigParser(interpolation=None, default_section="")
    try:
        parser.read_string(_read(path))
    except configparser.Error:
        raise ValueError(_BAD_METADATA) from None
    return parser


def _pytest_configs(path, names, pyproject):
    for filename in sorted(names & _PYTEST_FILES):
        file = path / filename
        if file.suffix == ".toml":
            settings = _toml(file)
            if "pytest" not in settings:
                raise ValueError(_BAD_METADATA)
            yield _table(settings, "pytest")
        else:
            parser = _ini(file)
            if parser.has_section("pytest"):
                yield parser["pytest"]
            elif not parser.sections():
                yield {}
            else:
                raise ValueError(_BAD_METADATA)
    tool = _table(pyproject, "tool")
    if "pytest" not in tool:
        return
    pytest = _table(tool, "pytest")
    if "ini_options" in pytest:
        yield _table(pytest, "ini_options")
    if "ini_options" not in pytest or len(pytest) > 1:
        yield {key: value for key, value in pytest.items() if key != "ini_options"}


def _pytest_scope(config, path, files):
    opts = config.get("addopts", [])
    if isinstance(opts, str):
        opts = opts.split()
    if not isinstance(opts, list) or any(
        not isinstance(option, str) or not re.fullmatch(
            r"-(?:q+|v+|r[aAfsxXEpP]+)|--strict-(?:config|markers)", option
        ) for option in opts
    ) or any(config.get(option) for option in (
        "python_files", "python_classes", "python_functions",
        "norecursedirs", "collect_ignore", "collect_ignore_glob", "required_plugins",
    )):
        raise ValueError("Declare pytest checks with custom arguments or collection rules explicitly." + _PLAN)
    entries = config.get("testpaths", [])
    if isinstance(entries, str):
        entries = entries.split()
    if not isinstance(entries, list) or any(
        not isinstance(name, str) or not re.fullmatch(r"[A-Za-z0-9_./-]+", name) for name in entries
    ):
        raise ValueError("Declare pytest testpaths with custom selection explicitly." + _PLAN)
    entries = [PurePosixPath(name) for name in entries]
    if any(entry.is_absolute() or ".." in entry.parts for entry in entries):
        raise ValueError("Declare pytest testpaths with custom selection explicitly." + _PLAN)
    targets = [path / entry for entry in entries]
    if targets and (any(not any(file.is_relative_to(target) for file in files) for target in targets)
                    or any(not any(file.is_relative_to(target) for target in targets) for file in files)):
        raise ValueError("Declare pytest testpaths with custom selection explicitly." + _PLAN)
    if any(not re.fullmatch(r"(?:test_.*|.*_test)\.py", file.name) for file in files):
        raise ValueError("Declare pytest checks outside the default test discovery pattern explicitly." + _PLAN)


def _python_projects(directories):
    projects = {}
    for path, names in directories.items():
        if not names & _PYTHON_FILES:
            continue
        pyproject = _toml(path / "pyproject.toml") if "pyproject.toml" in names else {}
        if "workspace" in _table(_table(pyproject, "tool"), "uv"):
            raise ValueError("Declare checks for Python workspaces explicitly." + _PLAN)
        configs = list(_pytest_configs(path, names, pyproject))
        packaging = "setup.py" in names
        packaging |= "project" in pyproject or "poetry" in _table(pyproject, "tool")
        for filename, section in (("setup.cfg", "tool:pytest"), ("tox.ini", "pytest")):
            if filename not in names:
                continue
            parser = _ini(path / filename)
            headers = set(parser.sections())
            if section in headers:
                configs.append(parser[section])
            packaging |= filename == "setup.cfg" and bool({"metadata", "options"} & headers)
        if len(configs) > 1:
            raise ValueError("Keep one pytest configuration per Python project." + _PLAN)
        if configs or packaging:
            projects[path] = configs[0] if configs else None
    return projects


def _python_ast(path):
    try:
        return ast.parse(_read_bytes(path))
    except (SyntaxError, ValueError, RecursionError):
        raise ValueError(_BAD_METADATA) from None


def _uses_name(node, names):
    return any(value in names
               for child in ast.walk(node)
               for field in ("name", "asname", "id", "attr", "value")
               if isinstance(value := getattr(child, field, None), str))


def _reject_load_tests(tree):
    if _uses_name(tree, {"load_tests"}):
        raise ValueError("Declare unittest suites with load_tests hooks explicitly." + _PLAN)


def _unittest_file(path):
    if not re.fullmatch(r"test\w*\.py", path.name, re.ASCII):
        return False
    tree = _python_ast(path)
    _reject_load_tests(tree)
    modules = set()
    cases = set()
    for node in tree.body:
        if isinstance(node, ast.Import):
            modules.update(alias.asname or alias.name for alias in node.names if alias.name == "unittest")
        elif isinstance(node, ast.ImportFrom) and node.level == 0 and node.module == "unittest":
            cases.update(alias.asname or alias.name for alias in node.names if alias.name in _UNITTEST_CASES)
    for node in tree.body:
        if not isinstance(node, ast.ClassDef):
            continue
        inherits_case = any(
            (isinstance(base, ast.Name) and base.id in cases) or (
                isinstance(base, ast.Attribute) and base.attr in _UNITTEST_CASES
                and isinstance(base.value, ast.Name) and base.value.id in modules
            )
            for base in node.bases
        )
        if inherits_case:
            if any(isinstance(method, (ast.FunctionDef, ast.AsyncFunctionDef)) and method.name.startswith("test")
                   for method in node.body):
                return True
            cases.add(node.name)
    return False


def _package_chain(path, start, directories):
    while path != start:
        if not re.fullmatch(r"[A-Za-z_]\w*", path.name, re.ASCII) or "__init__.py" not in directories.get(path, ()):
            return False
        path = path.parent
    return True


def _python_checks(root, directories):
    projects = _python_projects(directories)
    tests = defaultdict(list)
    for path, names in directories.items():
        files = sorted(name for name in names if _TEST_FILE.fullmatch(name))
        if not files:
            continue
        owner = next((parent for parent in (path, *path.parents) if parent in projects), None)
        if owner is None:
            suites = [parent for parent in (path, *path.parents)
                      if root in parent.parents and parent.name in {"test", "tests"}]
            owner = suites[-1].parent if suites else path
        tests[owner].extend(path / name for name in files)

    owners = projects.keys() | tests.keys()
    for path in sorted(owners):
        if any(projects.get(parent) is not None for parent in path.parents):
            raise ValueError("Declare the test scope of nested pytest projects explicitly." + _PLAN)
        config = projects.get(path)
        if config is not None:
            _pytest_scope(config, path, tests[path])
            for directory, names in directories.items():
                if directory.is_relative_to(path) and "conftest.py" in names and _uses_name(
                    _python_ast(directory / "conftest.py"),
                    {"collect_ignore", "collect_ignore_glob", "pytest_plugins",
                     "pytest_sessionstart", "pytest_configure", "pytest_cmdline_main",
                     "pytest_load_initial_conftests", "pytest_runtestloop",
                     "pytest_ignore_collect", "pytest_collect_directory", "pytest_collect_file",
                     "pytest_pycollect_makemodule", "pytest_pycollect_makeitem",
                     "pytest_collection", "pytest_collection_modifyitems", "pytest_collection_finish"},
                ):
                    raise ValueError("Declare pytest checks with custom collection rules explicitly." + _PLAN)
            yield path, "python-test", ["python3", "-B", "-m", "pytest"], "pytest"
            continue
        files = tests[path]
        if not files or not all(_unittest_file(file) for file in files):
            raise ValueError("Register pytest or use conventional unittest test modules." + _PLAN)
        start = path
        if not all(_package_chain(file.parent, start, directories) for file in files):
            first_dirs = {file.relative_to(path).parts[0] for file in files}
            if len(first_dirs) != 1 or first_dirs.isdisjoint({"test", "tests"}):
                raise ValueError("Declare the unittest discovery roots explicitly." + _PLAN)
            start = path / first_dirs.pop()
            if not all(_package_chain(file.parent, start, directories) for file in files):
                raise ValueError("Make nested unittest test directories importable." + _PLAN)
        if any(owner != path and start in owner.parents and _package_chain(owner, start, directories)
               for owner in owners):
            raise ValueError("Declare the test scope of nested unittest projects explicitly." + _PLAN)
        for directory, names in directories.items():
            if directory.is_relative_to(start) and "__init__.py" in names and _package_chain(
                directory, start, directories
            ):
                _reject_load_tests(_python_ast(directory / "__init__.py"))
        yield path, "python-test", [
            "python3", "-B", "-m", "unittest", "discover", "-s", start.relative_to(path).as_posix(),
        ], "unittest"


def _slug(value):
    return re.sub(r"[^a-z0-9]+", "-", value.lower()).strip("-")


# Go also selects tests by the final OS or architecture segment of the filename.
_GO_TARGETS = set("""
    aix android darwin dragonfly freebsd hurd illumos ios js linux nacl netbsd openbsd plan9
    solaris wasip1 windows zos 386 amd64 amd64p32 arm armbe arm64 arm64be loong64 mips
    mipsle mips64 mips64le mips64p32 mips64p32le ppc ppc64 ppc64le riscv riscv64 s390
    s390x sparc sparc64 wasm
""".split())


def _go_checks(modules):
    for path in sorted(modules):
        text = _read(path / "go.mod")
        directives = re.findall(r"^[ \t]*module(?=[ \t]|$)(.*)$", text, re.M)
        if len(directives) != 1 or not re.fullmatch(
            r"""[ \t]+(?:"[^"\\\n]+"|[^"\s/][^"\s]*)(?:[ \t]+//[^\n]*)?[ \t]*""",
            directives[0],
        ):
            raise ValueError("Provide a go.mod that declares exactly one Go module." + _PLAN)
        versions = re.findall(r"^[ \t]*go(?=[ \t]|$)(.*)$", text, re.M)
        if len(versions) > 1 or any(not re.fullmatch(
            r"[ \t]+(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*))?"
            r"(?:(?:beta|rc)[0-9]+)?(?:[ \t]+//[^\n]*)?[ \t]*", version,
        ) for version in versions):
            raise ValueError("Provide a valid Go version directive." + _PLAN)
        yield path, "go-vet", ["go", "vet", "./..."], "exit"
        yield path, "go-test", ["go", "test", "-json", "-count=1", "./..."], "go"


def _component_checks(directories):
    packages = {path for path, names in directories.items() if "package.json" in names}
    modules = {path for path, names in directories.items() if "go.mod" in names}
    node_tests = defaultdict(list)
    for path, names in directories.items():
        if names & _ALL_NODE_LOCKS and path not in packages:
            raise ValueError("Restore package.json next to the Node lockfile." + _PLAN)
        if "Cargo.lock" in names and "Cargo.toml" not in names:
            raise ValueError("Restore Cargo.toml next to Cargo.lock." + _PLAN)
        if "go.sum" in names and path not in modules:
            raise ValueError("Restore go.mod next to go.sum." + _PLAN)
        ancestors = (path, *path.parents)
        package = next((parent for parent in ancestors if parent in packages), None)
        module = next((parent for parent in ancestors if parent in modules), None)
        for name in sorted(names):
            if name.endswith("_test.go"):
                if module is None:
                    raise ValueError("Restore the Go module for its test files." + _PLAN)
                stem = name[:-len("_test.go")]
                directive = re.search(r"^[ \t]*//(?:go:build|[ \t]+\+build)\b", _read(path / name), re.M)
                if (directive or name.startswith((".", "_"))
                        or ("_" in stem and stem.rsplit("_", 1)[1] in _GO_TARGETS)
                        or any(part.startswith("_") for part in path.relative_to(module).parts)):
                    raise ValueError("Declare Go tests with build constraints explicitly." + _PLAN)
            if _NODE_TEST_FILE.fullmatch(name) or (
                package is not None and "test" in path.relative_to(package).parts
                and re.fullmatch(r".+" + _NODE_SOURCE, name)
            ):
                if package is None:
                    raise ValueError("Restore the Node package manifest for its test files." + _PLAN)
                node_tests[package].append((path, name))
    yield from _go_checks(modules)
    for path in sorted(packages):
        yield from _node_checks(path, directories[path], directories, packages, node_tests[path])


def discover(root: Path) -> list[dict]:
    """Return check entries, or request an explicit plan for an ambiguous project."""
    if not isinstance(root, Path) or ".." in root.parts or "\0" in os.fspath(root):
        raise ValueError("Provide a local project directory as a pathlib.Path.")
    try:
        root = root.absolute()
        if any(not stat.S_ISDIR(path.lstat().st_mode) for path in (*reversed(root.parents), root)):
            raise ValueError("Provide a local project directory without symbolic links in its path.")
        directories = _directories(root)
        if any(".gitmodules" in names for names in directories.values()):
            raise ValueError("Declare checks for Git submodules explicitly." + _PLAN)
        if any(names & _WORKSPACE_MARKERS for names in directories.values()):
            raise ValueError("Declare checks for Go or Node workspaces explicitly." + _PLAN)
        checks = [*_cargo_checks(directories), *_python_checks(root, directories), *_component_checks(directories)]
        unsupported = sum(bool(names & _OTHER_PROJECTS or any(_OTHER_MANIFEST.fullmatch(name) for name in names))
                          for names in directories.values())
        if unsupported and (checks or unsupported > 1):
            raise ValueError("Declare checks for all products in the repository." + _PLAN)
    except (OSError, UnicodeError):
        raise ValueError("Use a readable, local project directory and regular UTF-8 manifests." + _PLAN) from None

    results = []
    used = set()
    # Sorting by directory keeps related phases together and preserves their order.
    for path, name, argv, evidence in sorted(checks, key=lambda check: check[0].relative_to(root).parts):
        cwd = path.relative_to(root).as_posix()
        prefix = "" if path == root else _slug(cwd)
        if prefix and prefix[0].isdigit():
            prefix = "project-" + prefix
        prefix = prefix[:63 - len(name)].rstrip("-")
        stem = f"{prefix}-{name}" if prefix else name
        slug = stem
        number = 2
        while slug in used:
            suffix = f"-{number}"
            slug = stem[:64 - len(suffix)].rstrip("-") + suffix
            number += 1
        used.add(slug)
        results.append(dict(id=slug, cwd=cwd, run=argv, evidence=evidence))
    return results
