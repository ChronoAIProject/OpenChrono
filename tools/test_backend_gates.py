"""Unit and integration tests for ChronoAI backend CI extension gates."""

import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "skills/verify/scripts"
SAMPLE = ROOT / "skills/verify/examples/chrono-harness-backend"
sys.path.insert(0, str(SCRIPTS))
import backend_gates as gates  # noqa: E402


class BackendGatesTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="openchrono-gates-")
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        gates._copy_workspace(SAMPLE, self.root)

    def write(self, rel, content):
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        return path

    def test_boundary_flow_accepts_clean_adapter_and_ignores_strings_or_comments(self):
        src = (self.root / "crates/adapter/src/lib.rs").read_text(encoding="utf-8")
        decorated = src.replace(
            "Ok(remaining)",
            '// if else match loop while for\n    let _msg = "if match loop while for";\n'
            '    let _raw = r#"if else match"#;\n    Ok(remaining)',
        )
        self.write("crates/adapter/src/lib.rs", decorated)
        res = gates.run_gates(self.root, ".chrono-harness/backend-gates.json", "boundary-flow")
        self.assertEqual(res["results"]["boundary_flow"]["boundary_functions_checked"], 1)

    def test_boundary_flow_rejects_hidden_branching_keywords(self):
        src = (self.root / "crates/adapter/src/lib.rs").read_text(encoding="utf-8")
        for snippet, kw in (
            ("if amount == 0 { return Err(\"bad\"); }\n    Ok(remaining)", "if"),
            ("match amount { 0 => Err(\"bad\"), _ => Ok(remaining) }", "match"),
            ("for _ in 0..1 {}\n    Ok(remaining)", "for"),
            ("while false {}\n    Ok(remaining)", "while"),
            ("loop { break; }\n    Ok(remaining)", "loop"),
        ):
            with self.subTest(keyword=kw):
                self.write("crates/adapter/src/lib.rs", src.replace("Ok(remaining)", snippet))
                with self.assertRaisesRegex(gates.GateError, rf"contains branching keyword '{kw}'"):
                    gates.run_gates(self.root, ".chrono-harness/backend-gates.json", "boundary-flow")

    @unittest.skipUnless(shutil.which("cargo"), "requires cargo")
    def test_crate_boundaries_pass_and_reject_reverse_or_cyclic_edges(self):
        res = gates.run_gates(self.root, ".chrono-harness/backend-gates.json", "boundaries")
        self.assertEqual(res["results"]["boundaries"]["packages"], 2)

        # Reverse dependency: policy -> adapter
        policy_toml = (self.root / "crates/policy/Cargo.toml").read_text(encoding="utf-8")
        self.write("crates/policy/Cargo.toml",
                   policy_toml + '\n[dev-dependencies]\nsample-adapter = { path = "../adapter" }\n')
        with self.assertRaisesRegex(gates.GateError, "sample-policy -> sample-adapter"):
            gates.run_gates(self.root, ".chrono-harness/backend-gates.json", "boundaries")
        self.write("crates/policy/Cargo.toml", policy_toml)

        # Cyclic allowed_dependencies config
        cfg_path = self.root / ".chrono-harness/backend-gates.json"
        cfg = json.loads(cfg_path.read_text(encoding="utf-8"))
        cfg["boundaries"]["packages"]["sample-policy"]["allowed_dependencies"] = ["sample-adapter"]
        cfg_path.write_text(json.dumps(cfg), encoding="utf-8")
        with self.assertRaisesRegex(gates.GateError, "Cyclic allowed_dependencies"):
            gates.run_gates(self.root, ".chrono-harness/backend-gates.json", "boundaries")

    def test_proof_controls_distinguish_vacuous_pass_compile_error_and_real_postcondition_failure(self):
        fake_verus = self.write("fake_verus.py", """#!/usr/bin/env python3
import json, pathlib, sys
src = pathlib.Path(sys.argv[-3]).read_text()
if "SYNTAX_ERR" in src:
    sys.stderr.write("error: expected `;`\\n")
    sys.exit(1)
if "VACUOUS_OK" in src:
    print(json.dumps({"verification-results": {"verified": 1, "errors": 0}}))
    sys.exit(0)
sys.stderr.write("error: postcondition not satisfied\\n")
print(json.dumps({"verification-results": {"verified": 0, "errors": 1}}))
sys.exit(1)
""")
        fake_verus.chmod(0o755)
        cfg_path = self.root / ".chrono-harness/backend-gates.json"
        cfg = json.loads(cfg_path.read_text(encoding="utf-8"))
        cfg["proof_controls"][0]["verus"] = str(fake_verus)

        # 1. Valid postcondition failure -> passes
        cfg_path.write_text(json.dumps(cfg), encoding="utf-8")
        res = gates.run_gates(self.root, ".chrono-harness/backend-gates.json", "proof-controls")
        self.assertEqual(res["results"]["proof_controls"]["controls_verified"], 1)

        # 2. Vacuous contract (Verus exits 0 on mutated code) -> rejected
        cfg["proof_controls"][0]["replace"] = "Ok(0) /* VACUOUS_OK */"
        cfg_path.write_text(json.dumps(cfg), encoding="utf-8")
        with self.assertRaisesRegex(gates.GateError, "vacuous or too weak"):
            gates.run_gates(self.root, ".chrono-harness/backend-gates.json", "proof-controls")

        # 3. Syntax error before verification -> rejected
        cfg["proof_controls"][0]["replace"] = "SYNTAX_ERR"
        cfg_path.write_text(json.dumps(cfg), encoding="utf-8")
        with self.assertRaisesRegex(gates.GateError, "failed compilation"):
            gates.run_gates(self.root, ".chrono-harness/backend-gates.json", "proof-controls")

    def test_unit_mutants_kill_valid_mutant_and_reject_surviving_or_uncompilable_mutant(self):
        self.write("service.py", "def discount(price):\n    return 80 if price >= 100 else price\n")
        self.write("test_service.py",
                   "import unittest, service\nclass T(unittest.TestCase):\n"
                   "    def test_discount(self): self.assertEqual(service.discount(100), 80)\n")
        cfg_path = self.root / ".chrono-harness/backend-gates.json"
        test_cmd = [sys.executable, "-B", "-m", "unittest", "discover", "-s", "."]

        # 1. Real assertion catches mutant -> passes
        cfg_path.write_text(json.dumps({
            "schema": gates.SCHEMA,
            "unit_mutants": [{
                "id": "boundary-100",
                "source": "service.py",
                "find": "price >= 100",
                "replace": "price > 100",
                "test_argv": test_cmd,
            }],
        }), encoding="utf-8")
        res = gates.run_gates(self.root, ".chrono-harness/backend-gates.json", "unit-mutants")
        self.assertEqual(res["results"]["unit_mutants"]["mutants_killed"], 1)

        # 2. Fake assertion-free test lets mutant survive -> rejected
        self.write("test_service.py",
                   "import unittest, service\nclass T(unittest.TestCase):\n"
                   "    def test_discount(self): service.discount(100)\n")
        with self.assertRaisesRegex(gates.GateError, "Surviving unit mutant"):
            gates.run_gates(self.root, ".chrono-harness/backend-gates.json", "unit-mutants")
