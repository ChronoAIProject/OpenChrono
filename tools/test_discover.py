"""Exercise discovery with real file layouts and no tool execution."""

from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "skills" / "verify" / "scripts" / "discover.py"
SPEC = spec_from_file_location("discover", SCRIPT)
MODULE = module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)
discover = MODULE.discover

CARGO_PACKAGE = '[package]\nname = "sample"\nversion = "0.1.0"\nedition = "2021"\n'
GO_MODULE = "module example.test/sample\n\ngo 1.23.0\n"
UNITTEST = """from unittest import TestCase

class GreetingTests(TestCase):
    def test_greeting(self):
        self.assertEqual("hello".upper(), "HELLO")
"""
HAS_TOMLLIB = sys.version_info >= (3, 11)


class DiscoveryTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()

    def write(self, relative, contents=""):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(contents, encoding="utf-8")
        return path

    def node(self, base, scripts, *, lock="package-lock.json", **metadata):
        manifest = self.write(base + "/package.json", json.dumps({
            "name": "sample", "version": "1.0.0", "scripts": scripts, **metadata,
        }))
        if lock:
            self.write(base + "/" + lock, {
                "package-lock.json": '{"name":"sample","version":"1.0.0","lockfileVersion":3,"packages":{}}',
                "npm-shrinkwrap.json": '{"name":"sample","version":"1.0.0","lockfileVersion":3,"packages":{}}',
                "pnpm-lock.yaml": "lockfileVersion: '9.0'\n",
                "yarn.lock": "# yarn lockfile v1\n",
            }[lock])
        return manifest.parent

    def assert_plan(self, text, path=None):
        with self.assertRaisesRegex(ValueError, text) as error:
            discover(self.root if path is None else path)
        self.assertIn(".chrono-harness/projects.json", str(error.exception))
        self.assertNotIn(str(self.root), str(error.exception))

    def test_nested_harness_cannot_disappear_from_parent_plan(self):
        self.write("go.mod", GO_MODULE)
        self.write("api/.chrono-harness/config.json", "{}")
        self.assert_plan("Declare checks for subprojects")

    def test_numeric_directories_get_valid_distinct_ids(self):
        for component in ["01-web", "project-01-web", "2" * 85]:
            self.node(component, {"test": "node --test"}, lock=None)
        names = [entry["id"] for entry in discover(self.root)]
        self.assertEqual(len(set(names)), 3)
        for name in names:
            self.assertRegex(name, r"^[a-z][a-z0-9_-]{0,63}$")

    def test_implicit_go_constraints_and_versions(self):
        self.write("go.mod", GO_MODULE)
        for name in ("extra_windows", "extra_linux_amd64", "extra_arm64", "_extra"):
            file = self.write(name + "_test.go", "package sample\n")
            self.assert_plan("Declare Go tests with build constraints")
            file.unlink()
        self.write("windows_test.go", "package sample\n")
        self.assertEqual(len(discover(self.root)), 2)
        for directive in ("go bogus", "go 1.23\ngo 1.22", "go 1"):
            self.write("go.mod", "module example.test/sample\n" + directive + "\n")
            self.assert_plan("Provide a valid Go version")

    def test_conditional_rust_integration_test(self):
        self.write("Cargo.toml", CARGO_PACKAGE)
        self.write("Cargo.lock", "version = 3\n")
        self.write("tests/feature.rs", '#![cfg(feature = "extra")]\n#[test] fn extra() {}\n')
        self.assert_plan("Declare conditional Rust")
        for attr in ["cfg /* comment */ (unix)", "cfg_attr // conditional\n(unix, ignore)",
                     "/* separator */ cfg(unix)"]:
            self.write("tests/feature.rs", f"#![{attr}]\n#[test] fn extra() {{}}\n")
            self.assert_plan("Declare conditional Rust")
        for note in ("", "// This test needs no cfg(unix) attribute.", "/* cfg_attr(unix, ignore) */"):
            self.write("tests/feature.rs", note + "\n#[test] fn extra() {}\n")
            self.assertEqual(len(discover(self.root)), 4)

    def test_pytest_session_hook_can_restrict_collection(self):
        self.write("pytest.ini", "[pytest]\n")
        self.write("test_example.py", "def test_basic(): pass\n")
        self.write("conftest.py", 'def pytest_sessionstart(session):\n    session.config.option.keyword = "basic"\n')
        self.assert_plan("Declare pytest checks with custom collection")

    def test_unknown_tree_and_python_tool_configuration(self):
        self.write("README.md", "# Sample\n")
        self.write("pyproject.toml", "[tool.ruff]\nline-length = 100\n")
        self.write("old/example.rs", "fn main() {}\n")
        self.write("one/pom.xml", "<project/>\n")
        self.assertEqual(discover(self.root), [])

    def test_nested_components_and_stable_check_order(self):
        self.node("products/site", {"lint": "eslint .", "test": "node --test"})
        self.write("products/worker/tests/test_queue.py", UNITTEST)
        self.write("products/store/go.mod", GO_MODULE)
        self.write("go.mod", GO_MODULE.replace("/sample", "/gateway"))

        expected = [
            ("go-vet", ".", ["go", "vet", "./..."], "exit"),
            ("go-test", ".", ["go", "test", "-json", "-count=1", "./..."], "go"),
            ("products-site-node-lint", "products/site", ["npm", "--ignore-scripts", "run", "lint"], "exit"),
            ("products-site-node-test", "products/site", ["npm", "--ignore-scripts", "run", "test"], "node"),
            ("products-store-go-vet", "products/store", ["go", "vet", "./..."], "exit"),
            ("products-store-go-test", "products/store", ["go", "test", "-json", "-count=1", "./..."], "go"),
            ("products-worker-python-test", "products/worker",
             ["python3", "-B", "-m", "unittest", "discover", "-s", "tests"], "unittest"),
        ]
        checks = [dict(id=id_, cwd=cwd, run=run, evidence=evidence) for id_, cwd, run, evidence in expected]
        self.assertEqual(discover(self.root), checks)
        self.assertEqual(discover(self.root), checks)
        self.assertEqual(discover(self.root / "products/store"), checks[:2])

    def test_ids_are_safe_bounded_and_unique_after_normalization(self):
        for name in ("A B", "a-b", "測試", "other/" + "z" * 90, "other/" + "z" * 91):
            self.write(name + "/go.mod", GO_MODULE)
        checks = discover(self.root)
        ids = {check["id"] for check in checks}
        self.assertEqual(len(ids), 10)
        for id_ in ids:
            self.assertRegex(id_, r"^[a-z0-9]+(?:-[a-z0-9]+)*$")
            self.assertLessEqual(len(id_), 64)

    def test_cargo_workspace_owns_members_and_runs_all_phases(self):
        workspace = self.write("rust/Cargo.toml", """[workspace] # The workspace is virtual.
resolver = "2"
members = [
    'crates/*', # The manifest for each crate belongs to this workspace.
]
default-members = ["crates/alpha"]

[workspace.dependencies]
serde = "1"
""").parent
        self.write("rust/Cargo.lock", "version = 3\n")
        self.write("rust/crates/alpha/Cargo.toml", CARGO_PACKAGE + 'workspace = "../.."\n')
        self.write("rust/crates/beta/Cargo.toml", CARGO_PACKAGE.replace("sample", "other"))
        self.write("rust/crates/beta/Cargo.lock", "version = 3\n")
        checks = discover(self.root)
        self.assertEqual(checks, [
            dict(id="rust-cargo-fmt", cwd="rust", run=["cargo", "fmt", "--all", "--", "--check"], evidence="exit"),
            dict(id="rust-cargo-check", cwd="rust",
                 run=["cargo", "check", "--workspace", "--locked", "--offline", "--all-targets"], evidence="exit"),
            dict(id="rust-cargo-clippy", cwd="rust",
                 run=["cargo", "clippy", "--workspace", "--locked", "--offline", "--all-targets"], evidence="exit"),
            dict(id="rust-cargo-test", cwd="rust",
                 run=["cargo", "test", "--workspace", "--locked", "--offline"], evidence="cargo"),
        ])
        self.assertEqual({row["cwd"] for row in discover(workspace)}, {"."})

    def test_cargo_workspace_excludes_an_independent_workspace(self):
        self.write("Cargo.toml", CARGO_PACKAGE + '\n[workspace]\nexclude = ["tools/standalone"]\n')
        self.write("Cargo.lock", "version = 3\n")
        self.write("tools/standalone/Cargo.toml", '[workspace]\nmembers = ["job"]\n')
        self.write("tools/standalone/Cargo.lock", "version = 3\n")
        self.write("tools/standalone/job/Cargo.toml", CARGO_PACKAGE)
        self.assertEqual([row["cwd"] for row in discover(self.root)], ["."] * 4 + ["tools/standalone"] * 4)

    def test_cargo_missing_lock_member_and_unknown_ownership(self):
        self.write("Cargo.toml", '[workspace]\nmembers = ["crates/main"]\n')
        self.assert_plan("Restore missing Cargo workspace member")
        self.write("crates/main/Cargo.toml", CARGO_PACKAGE)
        self.assert_plan("Provide the Cargo.lock")
        self.write("Cargo.lock", "version = 3\n")
        self.write("crates/extra/Cargo.toml", CARGO_PACKAGE)
        self.write("crates/extra/Cargo.lock", "version = 3\n")
        self.assert_plan("Declare nested Cargo workspace ownership")

    def test_cargo_glob_with_a_missing_manifest_refuses_partial_workspace(self):
        self.write("Cargo.toml", '[workspace]\nmembers = ["crates/*"]\n')
        self.write("Cargo.lock", "version = 3\n")
        self.write("crates/one/Cargo.toml", CARGO_PACKAGE)
        self.write("crates/two/src/lib.rs", "fn work() {}")
        self.assert_plan("Restore missing Cargo workspace member")
        self.write("crates/two/Cargo.toml", CARGO_PACKAGE.replace('"sample"', '"worker"'))
        self.assertEqual(len(discover(self.root)), 4)

    def test_cargo_ignores_tables_inside_multiline_strings(self):
        self.write("Cargo.toml", CARGO_PACKAGE + '''description = """
[workspace]
members = ["missing"]
"""
''')
        self.write("Cargo.lock", "version = 3\n")
        if not HAS_TOMLLIB:
            self.assert_plan("Use Python 3.11")
        else:
            self.assertEqual(len(discover(self.root)), 4)
        self.write("Cargo.toml", CARGO_PACKAGE + "\n[workspace]\nmetadata.notes = '''\nmembers = []\n'''\n")
        if not HAS_TOMLLIB:
            self.assert_plan("Use Python 3.11")
        else:
            self.assertEqual(len(discover(self.root)), 4)

    def test_cargo_quoted_workspace_does_not_hide_missing_member(self):
        self.write("Cargo.toml", CARGO_PACKAGE + '\n["workspace"]\nmembers = ["missing"]\n')
        self.write("Cargo.lock", "version = 3\n")
        self.assert_plan("Restore missing Cargo workspace member" if HAS_TOMLLIB else "Use Python 3.11")

    def test_cargo_refuses_invalid_member_array(self):
        self.write("Cargo.toml", '[workspace]\nmembers = ["one" "two"]\n')
        self.assert_plan("Use valid, readable" if HAS_TOMLLIB else "Use Python 3.11")

    def test_cargo_refuses_workspace_test_targets_with_required_features(self):
        self.write("Cargo.lock", "version = 3\n")
        self.write("Cargo.toml", CARGO_PACKAGE + """
[features]
integration = []

[[test]]
name = "integration"
required-features = ["integration"]
""")
        self.assert_plan("Declare Cargo test targets" if HAS_TOMLLIB else "Use Python 3.11")

    def test_go_workspace_and_invalid_module_request_explicit_checks(self):
        self.write("go.mod", "go 1.23.0\n")
        self.assert_plan("Provide a go.mod")
        self.write("go.mod", GO_MODULE + "module example.test/second\n")
        self.assert_plan("Provide a go.mod")
        self.write("go.mod", GO_MODULE)
        self.assertEqual(len(discover(self.root)), 2)
        self.write("go.work", "go 1.23.0\n\nuse .\n")
        self.assert_plan("Declare checks for Go")

    def test_go_refuses_tests_behind_build_constraints(self):
        self.write("go.mod", GO_MODULE)
        test = 'package sample\nimport "testing"\nfunc TestSmoke(t *testing.T) {}\n'
        self.write("sample_test.go", test)
        self.assertEqual(len(discover(self.root)), 2)
        self.write("sample_test.go", "//go:build integration\n\n" + test)
        self.assert_plan("Declare Go tests with build constraints")

    def test_pytest_uses_one_registered_test_entry(self):
        self.write("tests/test_greeting.py", UNITTEST)
        self.write("pyproject.toml", """[project]
name = "sample"
version = "0.1.0"

[tool.pytest.ini_options]
testpaths = ["tests"]
""")
        self.assertEqual(discover(self.root), [
            dict(id="python-test", cwd=".", run=["python3", "-B", "-m", "pytest"], evidence="pytest"),
        ])

    def test_pytest_recognizes_standard_configurations(self):
        for number, (filename, config) in enumerate((
            ("pytest.ini", "[pytest]\ntestpaths = tests\n"),
            (".pytest.toml", '[pytest]\ntestpaths = ["tests"]\n'),
            ("setup.cfg", "[tool:pytest]\ntestpaths = tests\n"),
            ("tox.ini", "[pytest]\ntestpaths = tests\n"),
            ("pyproject.toml", '[tool.pytest]\ntestpaths = ["tests"]\n'),
        )):
            with self.subTest(filename=filename):
                self.write(f"project-{number}/{filename}", config)
                self.write(f"project-{number}/tests/test_greeting.py", "def test_greeting(): assert True\n")
                self.assertEqual(discover(self.root / f"project-{number}")[0]["evidence"], "pytest")

    def test_pytest_recognizes_quoted_toml_registration_or_requests_a_plan(self):
        self.write("pyproject.toml", '["tool"."pytest"."ini_options"]\nminversion = "8.0"\n')
        self.write("tests/test_unit.py", "def test_unit(): assert True\n")
        if not HAS_TOMLLIB:
            self.assert_plan("Use Python 3.11")
        else:
            self.assertEqual(discover(self.root)[0]["evidence"], "pytest")

    def test_pytest_refuses_collection_options_in_each_configuration_family(self):
        for index, (name, config) in enumerate((
            ("pytest.ini", "[pytest]\naddopts =\n    --collect-only\n"),
            ("setup.cfg", "[tool:pytest]\naddopts = -k unit\n"),
            ("tox.ini", "[pytest]\naddopts = --ignore=tests/test_integration.py\n"),
            ("pytest.toml", '[pytest]\naddopts = ["--collect-only"]\n'),
            ("pyproject.toml", '[tool.pytest.ini_options]\naddopts = "--collect-only"\n'),
        )):
            with self.subTest(name=name):
                base = f"project-{index}"
                path = self.write(f"{base}/{name}", config).parent
                self.write(f"{base}/tests/test_unit.py", "def test_unit(): assert True\n")
                self.write(f"{base}/tests/test_integration.py", "def test_integration(): assert False\n")
                self.assert_plan("Declare pytest checks with custom arguments or collection", path)

    def test_pytest_testpaths_must_cover_all_conventional_tests(self):
        self.write("tests/unit/test_unit.py", "def test_unit(): assert True\n")
        self.write("tests/integration/test_integration.py", "def test_integration(): assert False\n")
        self.write("pytest.ini", "[pytest]\ntestpaths = tests\naddopts = -q -ra\n")
        self.assertEqual(discover(self.root)[0]["evidence"], "pytest")
        self.write("pytest.ini", "[pytest]\ntestpaths = tests/unit\n")
        self.assert_plan("Declare pytest testpaths with custom selection")

    def test_pytest_rejects_collection_hook_but_accepts_an_ordinary_fixture(self):
        self.write("pytest.ini", "[pytest]\n")
        self.write("test_unit.py", "def test_unit(): assert True\n")
        self.write("conftest.py", "import pytest\n\n@pytest.fixture\ndef data(): return 1\n")
        self.assertEqual(discover(self.root)[0]["evidence"], "pytest")
        self.write("conftest.py", "def pytest_collection_modifyitems(items): items.clear()\n")
        self.assert_plan("Declare pytest checks with custom collection")

    def test_pytest_refuses_multiple_configs_in_same_project(self):
        self.write("pyproject.toml", "[tool.pytest.ini_options]\n")
        self.write("pytest.ini", "[pytest]\n")
        self.assert_plan("Keep one pytest configuration")

    def test_pytest_refuses_implicit_overlap_with_a_nested_python_project(self):
        self.write("pytest.ini", "[pytest]\n")
        self.write("tools/generator/pytest.ini", "[pytest]\n")
        self.assert_plan("Declare the test scope of nested pytest projects")

    def test_unittest_discovers_root_and_importable_packages(self):
        self.write("test_greeting.py", UNITTEST)
        self.write("tests/__init__.py")
        self.write("tests/nested/__init__.py")
        self.write("tests/nested/test_greeting.py", UNITTEST)
        self.assertEqual(discover(self.root), [
            dict(id="python-test", cwd=".", run=["python3", "-B", "-m", "unittest", "discover", "-s", "."],
                 evidence="unittest"),
        ])

    def test_unittest_refuses_unregistered_or_unreachable_tests(self):
        self.write("unreachable/tests/test_greeting.py", UNITTEST)
        self.write("unreachable/tests/unit/test_greeting.py", UNITTEST)
        self.assert_plan("Make nested unittest test directories importable", self.root / "unreachable")
        self.write("ambiguous/tests/test_greeting.py", '"""import unittest"""\n\ndef test_greeting(): pass\n')
        self.assert_plan("Register pytest or use conventional unittest", self.root / "ambiguous")
        self.write("tests-only/custom_test.py", "def test_greeting(): pass\n")
        self.assert_plan("Register pytest or use conventional unittest", self.root / "tests-only")
        self.write("import-only/test_greeting.py", "import unittest\n\ndef test_greeting(): pass\n")
        self.assert_plan("Register pytest or use conventional unittest", self.root / "import-only")
        self.write("base-only/test_greeting.py", "import unittest\n\nclass Base(unittest.TestCase): pass\n")
        self.assert_plan("Register pytest or use conventional unittest", self.root / "base-only")

    def test_unittest_accepts_aliased_async_case_with_a_test(self):
        self.write("tests/test_job.py", """import unittest as u

class JobTests(u.IsolatedAsyncioTestCase):
    async def test_job(self):
        self.assertTrue(True)
""")
        self.assertEqual(discover(self.root)[0]["evidence"], "unittest")

    def test_unittest_refuses_load_tests_in_packages_and_test_modules(self):
        self.write("tests/__init__.py")
        self.write("tests/test_unit.py", UNITTEST)
        self.write("tests/test_integration.py", UNITTEST.replace("HELLO", "GOODBYE"))
        self.assertEqual(discover(self.root)[0]["evidence"], "unittest")
        self.write("tests/__init__.py",
                   'def load_tests(loader, tests, pattern): return loader.loadTestsFromName("tests.test_unit")\n')
        self.assert_plan("Declare unittest suites with load_tests")
        self.write("tests/__init__.py")
        self.write("tests/test_unit.py", UNITTEST + "\nfrom helpers import suite as load_tests\n")
        self.assert_plan("Declare unittest suites with load_tests")

    def test_unittest_refuses_multiple_discovery_roots(self):
        self.write("test_greeting.py", UNITTEST)
        self.write("tests/test_greeting.py", UNITTEST)
        self.assert_plan("Declare the unittest discovery roots")

    def test_node_locks_select_manager_and_only_declared_check_scripts(self):
        self.node("first", {
            "lint": "eslint .",
            "typecheck": "tsc --noEmit",
            "test": "node --test --test-reporter=tap",
            "build": "tsc -b && vite build",
            "deploy": "node deploy.js",
            "publish": "npm publish",
            "prepack": "node prepare.js",
        }, packageManager="npm@10.8.2")
        self.node("second", {"test": "node --test"},
                  lock="pnpm-lock.yaml", packageManager="pnpm@9.15.4")
        self.node("third", {"lint": "eslint .", "test": "node --test --test-reporter tap"},
                  lock="yarn.lock", packageManager="yarn@1.22.22")
        self.node("fourth", {"build": "vite build"}, lock="npm-shrinkwrap.json")
        phases = [(row["cwd"], row["run"], row["evidence"]) for row in discover(self.root)]
        self.assertEqual(phases, [
            ("first", ["npm", "--ignore-scripts", "run", "lint"], "exit"),
            ("first", ["npm", "--ignore-scripts", "run", "typecheck"], "exit"),
            ("first", ["npm", "--ignore-scripts", "run", "test"], "node"),
            ("first", ["npm", "--ignore-scripts", "run", "build"], "exit"),
            ("fourth", ["npm", "--ignore-scripts", "run", "build"], "exit"),
            ("second", ["pnpm", "run", "test"], "node"),
            ("third", ["yarn", "run", "lint"], "exit"),
            ("third", ["yarn", "run", "test"], "node"),
        ])

    def test_node_refuses_missing_ambiguous_and_conflicting_locks(self):
        package = self.node("web", {"lint": "eslint ."}, lock=None)
        self.assert_plan("Provide a single npm", package)
        self.node("web", {"lint": "eslint ."}, lock="yarn.lock", packageManager="pnpm@9.15.4")
        self.assert_plan("Match packageManager", package)
        self.write("web/pnpm-lock.yaml", "lockfileVersion: '9.0'\n")
        self.assert_plan("Provide a single npm", package)

    def test_dependency_free_node_runs_the_exact_lockless_test_directly(self):
        self.node(".", {"test": "node --test", "example": "node sample.js"},
                  lock=None, dependencies={}, devDependencies={})
        self.write("test/example.cjs", "require('node:test').test('example', () => {});\n")
        self.assertEqual(discover(self.root), [
            dict(id="node-test", cwd=".", run=["node", "--test"], evidence="node"),
        ])

    def test_lockless_node_keeps_refusing_dependencies_lifecycle_manager_and_extra_checks(self):
        dependency_metadata = (
            {field: {"example": "1"}} for field in (
                "dependencies", "devDependencies", "optionalDependencies", "peerDependencies",
            )
        )
        for number, (scripts, metadata) in enumerate((
            ({"test": "node --test", "pretest": "node setup.js"}, {}),
            ({"test": "node --test", "postinstall": "node setup.js"}, {}),
            ({"test": "node --test", "prestart": "node setup.js"}, {}),
            ({"test": "node --test", "start": "node server.js"}, {}),
            ({"test": "node --test", "lint": "eslint ."}, {}),
            ({"test": "node --test "}, {}),
            ({"test": "node --test --test-reporter=tap"}, {}),
            ({"test": "node --test"}, {"packageManager": "npm@10"}),
            ({"test": "node --test"}, {"devEngines": {"packageManager": {"name": "npm"}}}),
            *(({"test": "node --test"}, metadata) for metadata in dependency_metadata),
            ({"test": "node --test"}, {"bundledDependencies": ["example"]}),
        )):
            with self.subTest(scripts=scripts, metadata=metadata):
                package = self.node(f"web-{number}", scripts, lock=None, **metadata)
                self.assert_plan("Provide a single npm", package)

    def test_node_refuses_unrecognized_test_results(self):
        for number, script in enumerate((
            "vitest run", "jest --ci", "echo placeholder", "node --test --test-reporter=spec",
            "node --test && node --test", "node --test --test-reporter-destination results.txt",
            "node --test ../different-project/check.test.js", "node --test test/greeting.test.js",
            "node --test --test-reporter=tap test/greeting.test.js", "node --test --test-only",
        )):
            with self.subTest(script=script):
                package = self.node(f"web-{number}", {"lint": "eslint .", "test": script})
                self.write(f"web-{number}/test/greeting.test.js")
                self.write(f"web-{number}/test/integration.test.js")
                self.assert_plan("Declare Node tests with paths, custom flags or frameworks", package)

    def test_node_refuses_hidden_test_selection(self):
        for number, (name, command) in enumerate((
            ("test:unit", "node --test"), ("unit", "vitest run"), ("test-integration", "node suite.js"),
        )):
            package = self.node(f"web-{number}", {"lint": "eslint .", name: command})
            self.assert_plan("Declare additional Node check scripts", package)
        self.node("missing", {"lint": "eslint ."})
        self.write("missing/test/unit.js")
        self.assert_plan("Register a Node test script", self.root / "missing")
        self.node("missing", {"lint": "eslint .", "test": "node --test"})
        self.assertEqual([row["evidence"] for row in discover(self.root / "missing")], ["exit", "node"])

    def test_node_refuses_test_files_outside_native_default_patterns(self):
        self.node(".", {"test": "node --test"})
        self.write("src/example.test.cjs")
        self.assertEqual(discover(self.root)[0]["evidence"], "node")
        self.write("src/another.spec.js")
        self.assert_plan("Declare Node tests outside the default test discovery pattern")

    def test_node_checks_cannot_be_config_printing_or_partial_commands(self):
        for number, (phase, script) in enumerate((
            ("typecheck", "tsc --showConfig"), ("typecheck", "tsc --noEmit src/one.ts"),
            ("typecheck", "tsc --listFilesOnly"), ("typecheck", "vue-tsc --version"),
            ("lint", "eslint --print-config src/main.js"), ("build", "vite --help"),
            ("build", "vite preview"), ("build", "webpack --watch"),
        )):
            with self.subTest(phase=phase, script=script):
                package = self.node(f"web-{number}", {phase: script})
                self.assert_plan("Use direct local Node check commands", package)
        package = self.node("checked", {"typecheck": "tsc --noEmit", "build": "tsc -b && vite build"})
        self.assertEqual([row["id"] for row in discover(package)], ["node-typecheck", "node-build"])

    def test_node_refuses_escaped_scripts_and_pnpm_yaml(self):
        for number, script in enumerate((r"vi\te build", '"vite" build', "vite build\n&& vite build")):
            with self.subTest(script=script):
                package = self.node(f"web-{number}", {"build": script})
                self.assert_plan("Declare Node checks with simple commands", package)
        package = self.node("pnpm", {"test": "node --test"}, lock="pnpm-lock.yaml")
        self.assertEqual(discover(package)[0]["run"], ["pnpm", "run", "test"])
        self.write("pnpm/pnpm-lock.yaml", 'lockfileVersion: "\\u0039.0"\n')
        self.assert_plan("Use an unescaped conventional pnpm lockfile", package)

    def test_node_refuses_overlapping_packages_and_manager_configuration(self):
        self.node(".", {"test": "node --test"}, lock=None)
        child = self.node("worker", {"test": "node --test"})
        self.assertEqual(discover(child)[0]["evidence"], "node")
        self.assert_plan("Declare the test scope of nested Node packages")
        self.write("worker/.yarnrc.yml", 'yarnPath: "./scripts/\\"custom\\".cjs"\n')
        self.assert_plan("Declare checks with Node package-manager configuration", child)

    def test_node_refuses_hooks_and_dispatch_to_other_scripts(self):
        for number, (script, extra, expected) in enumerate((
            ("vite build", {"prebuild": "node prepare.js"}, "Declare checks with Node lifecycle hooks"),
            ("vite build", {"postbuild": "npm publish"}, "Declare checks with Node lifecycle hooks"),
            ("vite build && npm run deploy", {}, "Use direct local Node check commands"),
            ("wrangler deploy", {}, "Use direct local Node check commands"),
            ("node -e 0", {}, "Use direct local Node check commands"),
            ("vite build &", {}, "Declare Node checks with simple commands"),
            ("vite build; curl example.test", {}, "Declare Node checks with simple commands"),
        )):
            with self.subTest(script=script, extra=extra):
                package = self.node(f"web-{number}", {"build": script, **extra})
                self.assert_plan(expected, package)

    def test_node_refuses_workspaces_or_unregistered_checks(self):
        project = self.node("workspace", {"build": "vite build"}, workspaces=["packages/*"])
        self.assert_plan("Declare checks for Node workspaces", project)
        project = self.node("configured", {"build": "vite build"})
        self.write("configured/pnpm-workspace.yaml", 'packages: ["\\u0070ackages/*"]\n')
        self.assert_plan("Declare checks for Go or Node workspaces", project)
        project = self.node("deploy-only", {"deploy": "wrangler deploy", "start": "vite"})
        self.assert_plan("Register a lint, typecheck, test or build", project)

    def test_malformed_node_metadata_has_fixed_nonsecret_errors(self):
        self.write("package-lock.json", '{"lockfileVersion":3}')
        payloads = [
            '{"scripts":{"lint":"synthetic-private-text", "lint":"eslint ."}}',
            '{"scripts":{"lint": "synthetic-private-text"',
            '{"scripts":{"lint": ["synthetic-private-text"]}}',
        ]
        errors = []
        for payload in payloads:
            self.write("package.json", payload)
            with self.assertRaises(ValueError) as error:
                discover(self.root)
            self.assertNotIn("synthetic-private-text", str(error.exception))
            errors.append(str(error.exception))
        self.assertEqual(len(set(errors)), 1)

    def test_incomplete_multi_project_tree_refuses_partial_plan(self):
        self.write("services/one/go.mod", GO_MODULE)
        self.write("services/two/pom.xml", "<project/>\n")
        self.assert_plan("Declare checks for all products")

    def test_orphan_locks_and_tests_refuse_partial_plans(self):
        for index, (file, error) in enumerate((
            ("package-lock.json", "Restore package.json"), ("Cargo.lock", "Restore Cargo.toml"),
            ("go.sum", "Restore go.mod"), ("test/fast.test.cjs", "Restore the Node package manifest"),
            ("sample_test.go", "Restore the Go module"),
        )):
            base = f"project-{index}"
            if file in {"go.sum", "sample_test.go"}:
                path = self.node(base, {"test": "node --test"})
            else:
                path = self.write(base + "/go.mod", GO_MODULE).parent
            self.assertTrue(discover(path))
            self.write(base + "/component/" + file)
            self.assert_plan(error, path)

    def test_nested_git_ci_and_unknown_components_require_a_declaration(self):
        for index, (file, error) in enumerate((
            (".git", "Declare checks for nested Git"),
            (".gitmodules", "Declare checks for Git submodules"),
            (".chrono-harness/config.json", "Declare checks for subprojects with their own CI"),
            (".github/workflows/check.yml", "Declare checks for subprojects with their own CI"),
            ("CMakeLists.txt", "Declare checks for all products"),
            ("sample.csproj", "Declare checks for all products"),
            ("rush.json", "Declare checks for Go or Node workspaces"),
        )):
            base = f"project-{index}"
            path = self.write(base + "/go.mod", GO_MODULE).parent
            self.assertEqual(len(discover(path)), 2)
            self.write(base + "/component/" + file)
            self.assert_plan(error, path)

    def test_python_workspace_requires_a_declaration(self):
        self.write("go.mod", GO_MODULE)
        self.write("pyproject.toml", '[tool.uv.workspace]\nmembers = ["projects/*"]\n')
        self.assert_plan("Declare checks for Python workspaces")

    def test_skips_hidden_generated_dependency_and_fixture_directories(self):
        for path in (".git", ".venv", "__pycache__", "target", "vendor", "node_modules",
                     "packages/site/fixtures"):
            self.write(path + "/package.json", "malformed")
        self.write("packages/site/dist/bundle.js")
        self.write("packages/site/build/results.txt")
        self.assertEqual(discover(self.root), [])

    def test_output_directory_with_a_project_registration_requires_a_declaration(self):
        self.write("go.mod", GO_MODULE)
        self.write("build/worker/go.mod", GO_MODULE)
        self.assert_plan("Declare checks for components in build or distribution directories")

    def test_discovery_preserves_project_files(self):
        self.node(".", {"lint": "eslint ."})
        self.write("tests/test_greeting.py", UNITTEST)
        before = [(path, path.read_bytes(), path.stat().st_mtime_ns)
                  for path in sorted(self.root.rglob("*")) if path.is_file()]
        self.assertEqual(len(discover(self.root)), 2)
        after = [(path, path.read_bytes(), path.stat().st_mtime_ns)
                 for path in sorted(self.root.rglob("*")) if path.is_file()]
        self.assertEqual(after, before)

    @unittest.skipUnless(os.name == "posix", "requires symbolic links")
    def test_ignores_linked_directories_and_refuses_linked_manifests_or_roots(self):
        source = self.write("separate/go.mod", GO_MODULE)
        base = self.write("project/README.md").parent
        (base / "linked").symlink_to(source.parent, target_is_directory=True)
        self.assertEqual(discover(base), [])
        with self.assertRaisesRegex(ValueError, "without symbolic links"):
            discover(base / "linked")
        (base / "go.mod").symlink_to(source)
        self.assert_plan("Use valid, readable, regular project manifests", base)

    def test_invalid_root_returns_actionable_value_errors(self):
        file = self.write("README.md")
        for root in (file, self.root / "missing", str(self.root), Path("\0"), self.root / ".."):
            with self.subTest(root=root):
                with self.assertRaisesRegex(ValueError, "local project directory"):
                    discover(root)


if __name__ == "__main__":
    unittest.main()
