//! Comprehensive integration and regression tests for `openchrono gates` (#3, #4, #5, #13, #14).

use openchrono::gates::{copy_workspace, run_gates};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

fn sample_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills/verify/examples/chrono-harness-backend")
        .canonicalize()
        .expect("canonicalize sample backend root")
}

fn setup_sample() -> TempDir {
    let tmp = tempfile::Builder::new()
        .prefix("openchrono-gates-test-")
        .tempdir()
        .expect("create scratch dir");
    copy_workspace(&sample_root(), tmp.path()).expect("copy sample backend");
    tmp
}

fn write_file(root: &Path, rel: &str, content: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdirs");
    }
    fs::write(&path, content).expect("write file");
    path
}

#[test]
fn rejects_unknown_and_duplicate_json_keys() {
    let tmp = setup_sample();
    // 1. Duplicate JSON key
    write_file(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        r#"{"schema":"openchrono-backend-gates/v1","schema":"openchrono-backend-gates/v1"}"#,
    );
    let err = run_gates(tmp.path(), ".chrono-harness/backend-gates.json", "all")
        .expect_err("duplicate JSON key must fail");
    assert!(err.contains("Duplicate JSON key"), "got: {err}");

    // 2. Typo / unknown field on package boundary rule (#4 review item)
    write_file(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundaries": {
                "manifest_path": "Cargo.toml",
                "packages": {
                    "sample-policy": {
                        "allowed_dependencies": [],
                        "allowed_external_dependency": []
                    },
                    "sample-adapter": {
                        "allowed_dependencies": ["sample-policy"]
                    }
                }
            }
        })
        .to_string(),
    );
    let err = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "boundaries",
    )
    .expect_err("unknown field typo must fail");
    assert!(
        err.contains("unknown field `allowed_external_dependency`"),
        "got: {err}"
    );
}

#[test]
fn boundary_flow_accepts_clean_or_explained_mechanical_flow_and_ignores_strings_or_comments() {
    let tmp = setup_sample();
    let adapter_path = tmp.path().join("crates/adapter/src/lib.rs");
    let orig = fs::read_to_string(&adapter_path).expect("read adapter");

    // 1. Strings, raw strings and comments containing keywords pass
    let decorated = orig.replace(
        "Ok(remaining)",
        "// if else match loop while for\n    let _msg = \"if match loop while for\";\n    let _raw = r#\"if else match\"#;\n    Ok(remaining)",
    );
    fs::write(&adapter_path, decorated).expect("write decorated adapter");
    let res = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect("clean adapter with comments/strings should pass");
    assert_eq!(
        res.results["boundary_flow"]["boundary_functions_checked"],
        1
    );

    // 2. Mechanical control flow whose reason explains the step AND names `reserve_units` passes (#13)
    let explained = orig
        .replace(
            "Reads current balance from BalanceStore, delegates admission to sample_policy::reserve_units, and writes the new balance without branching.",
            "Reads current balance from BalanceStore, maps empty account error before delegating admission decision to reserve_units, and writes the new balance.",
        )
        .replace(
            "let current = store.read_balance(account)?;",
            "if account.is_empty() { return Err(\"missing_account\"); }\n    let current = store.read_balance(account)?;",
        );
    fs::write(&adapter_path, explained).expect("write explained mechanical flow");
    let res2 = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect("explained mechanical control flow naming proven function should pass");
    assert_eq!(
        res2.results["boundary_flow"]["boundary_functions_checked"],
        1
    );
}

#[test]
fn boundary_flow_rejects_keywords_combinators_unlisted_files_and_empty_selections_issue_3() {
    let tmp = setup_sample();
    let adapter_path = tmp.path().join("crates/adapter/src/lib.rs");
    let orig = fs::read_to_string(&adapter_path).expect("read adapter");

    // Control: plain `if`, `match`, `for`, `while`, `loop` in a boundary claiming "without branching" fail
    for (snippet, expected) in [
        (
            "if amount == 0 { return Err(\"bad\"); }\n    Ok(remaining)",
            "'if'",
        ),
        (
            "match amount { 0 => Err(\"bad\"), _ => Ok(remaining) }",
            "'match'",
        ),
        ("for _ in 0..1 {}\n    Ok(remaining)", "'for'"),
        ("while false {}\n    Ok(remaining)", "'while'"),
        ("loop { break; }\n    Ok(remaining)", "'loop'"),
    ] {
        fs::write(&adapter_path, orig.replace("Ok(remaining)", snippet)).expect("write snippet");
        let err = run_gates(
            tmp.path(),
            ".chrono-harness/backend-gates.json",
            "boundary-flow",
        )
        .expect_err("branching keyword must fail");
        assert!(
            err.contains(expected),
            "expected {expected} in error, got: {err}"
        );
    }

    // Issue #3 Case 1: decision written with `||`, `.then(...)` and `.filter(...)` combinators fails!
    let case1 = r#"
// verus-boundary aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa writes the balance
pub fn pay(balance: u64, amount: u64, vip: bool) -> Option<u64> {
    (vip || balance >= amount)
        .then(|| balance.saturating_sub(amount))
        .filter(|rest| *rest < 1_000_000)
}
"#;
    fs::write(&adapter_path, case1).expect("write case1");
    let err1 = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("Issue #3 case 1 combinator decision must fail");
    assert!(err1.contains("'||'"), "got: {err1}");
    assert!(err1.contains("'.then()'"), "got: {err1}");
    assert!(err1.contains("'.filter()'"), "got: {err1}");

    // Issue #3 Case 2: marked function in an unlisted file is caught!
    fs::write(&adapter_path, &orig).expect("restore adapter");
    write_file(
        tmp.path(),
        "crates/adapter/src/unlisted.rs",
        "// verus-boundary aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa unlisted wrapper\npub fn secret(x: u32) -> u32 { if x > 0 { x } else { 0 } }\n",
    );
    let err2 = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("Issue #3 case 2 unlisted file must fail");
    assert!(
        err2.contains("crates/adapter/src/unlisted.rs"),
        "got: {err2}"
    );
    fs::remove_file(tmp.path().join("crates/adapter/src/unlisted.rs")).expect("remove unlisted");

    // Issue #3 Case 3: checking 0 boundary functions fails!
    fs::write(&adapter_path, "pub fn unmarked() -> u32 { 42 }\n").expect("write unmarked");
    let err3 = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("Issue #3 case 3 empty selection must fail");
    assert!(
        err3.contains("0 // verus-boundary functions"),
        "got: {err3}"
    );
}

#[test]
fn crate_boundaries_enforce_acyclic_internal_and_external_allowlists_issue_4() {
    let outer = tempfile::Builder::new()
        .prefix("openchrono-boundaries-")
        .tempdir()
        .expect("outer tempdir");
    let ws = outer.path().join("workspace");
    copy_workspace(&sample_root(), &ws).expect("copy sample workspace");

    let res = run_gates(&ws, ".chrono-harness/backend-gates.json", "boundaries")
        .expect("clean sample boundaries should pass");
    assert_eq!(res.results["boundaries"]["packages"], 2);

    // 1. Reverse internal dependency: sample-policy -> sample-adapter fails
    let policy_toml_path = ws.join("crates/policy/Cargo.toml");
    let orig_policy_toml = fs::read_to_string(&policy_toml_path).expect("read policy Cargo.toml");
    fs::write(
        &policy_toml_path,
        format!(
            "{orig_policy_toml}\n[dev-dependencies]\nsample-adapter = {{ path = \"../adapter\" }}\n"
        ),
    )
    .expect("write reverse dep");
    let err_rev = run_gates(&ws, ".chrono-harness/backend-gates.json", "boundaries")
        .expect_err("reverse internal edge must fail");
    assert!(
        err_rev.contains("sample-policy -> sample-adapter"),
        "got: {err_rev}"
    );

    // 2. Issue #4 reproduction: adding local stub `mongodb` external dependency to pure `sample-policy` fails!
    let stub_mongo = outer.path().join("mongodb-stub");
    write_file(
        &stub_mongo,
        "Cargo.toml",
        "[package]\nname = \"mongodb\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(&stub_mongo, "src/lib.rs", "pub struct Client;\n");
    fs::write(
        &policy_toml_path,
        format!(
            "{orig_policy_toml}\n[dependencies]\nmongodb = {{ path = {:?} }}\n",
            stub_mongo.display().to_string()
        ),
    )
    .expect("add mongodb dep to sample-policy");
    let lock_status = Command::new("cargo")
        .args([
            "generate-lockfile",
            "--offline",
            "--manifest-path",
            ws.join("Cargo.toml").to_str().unwrap(),
        ])
        .status()
        .expect("update lockfile offline");
    assert!(lock_status.success());

    let err_ext = run_gates(&ws, ".chrono-harness/backend-gates.json", "boundaries")
        .expect_err("Issue #4 external dependency mongodb on sample-policy must fail");
    assert!(
        err_ext.contains("sample-policy -> mongodb")
            && err_ext.contains("allowed_external_dependencies"),
        "got: {err_ext}"
    );
    fs::write(&policy_toml_path, &orig_policy_toml).expect("restore policy Cargo.toml");

    // 3. Cyclic allowed_dependencies config fails
    let cfg_path = ws.join(".chrono-harness/backend-gates.json");
    let mut cfg: Value =
        serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).expect("parse cfg");
    cfg["boundaries"]["packages"]["sample-policy"]["allowed_dependencies"] =
        json!(["sample-adapter"]);
    fs::write(&cfg_path, cfg.to_string()).expect("write cyclic cfg");
    let err_cyc = run_gates(&ws, ".chrono-harness/backend-gates.json", "boundaries")
        .expect_err("cyclic allowed_dependencies must fail");
    assert!(
        err_cyc.contains("Cyclic allowed_dependencies"),
        "got: {err_cyc}"
    );
}

#[test]
fn proof_controls_enforce_safe_ids_target_function_span_and_expected_output_issue_5() {
    let tmp = setup_sample();
    let stub = write_file(
        tmp.path(),
        "fake_verus.sh",
        r#"#!/bin/sh
src=""
prev=""
for arg in "$@"; do
  if [ "$prev" != "-o" ]; then
    case "$arg" in *.rs) src="$arg" ;; esac
  fi
  prev="$arg"
done
if grep -q "SYNTAX_ERR" "$src"; then
  echo "error: expected \`;\`" >&2
  exit 1
fi
if grep -q "VACUOUS_OK" "$src"; then
  echo '{"verification-results":{"verified":1,"errors":0}}'
  exit 0
fi
if grep -q "UNRELATED_FN_ERR" "$src"; then
  echo "error: postcondition not satisfied" >&2
  echo "  --> $src:1:1" >&2
  echo '{"verification-results":{"verified":0,"errors":1}}'
  exit 1
fi
echo "error: postcondition not satisfied" >&2
echo "  --> $src:11:5" >&2
echo '{"verification-results":{"verified":0,"errors":1}}'
exit 1
"#,
    );
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("chmod +x fake_verus.sh");

    let cfg_path = tmp.path().join(".chrono-harness/backend-gates.json");
    let base_cfg = |id: &str, replace: &str, expect_out: &str| {
        json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": id,
                "source": "crates/policy/src/lib.rs",
                "root": "crates/policy/src/lib.rs",
                "function": "reserve_units",
                "find": "Ok(balance - amount)",
                "replace": replace,
                "expect_output": expect_out,
                "verus": stub.to_str().unwrap()
            }]
        })
        .to_string()
    };

    // 1. Valid postcondition failure inside `reserve_units` line span (lines 5..19) passes
    fs::write(
        &cfg_path,
        base_cfg("valid-control", "Ok(0)", "postcondition not satisfied"),
    )
    .unwrap();
    let ok_res = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "proof-controls",
    )
    .expect("valid target proof control should pass");
    assert_eq!(ok_res.results["proof_controls"]["controls_verified"], 1);

    // 2. Vacuous contract (Verus exits 0) rejected
    fs::write(
        &cfg_path,
        base_cfg(
            "vacuous-control",
            "Ok(0) /* VACUOUS_OK */",
            "postcondition not satisfied",
        ),
    )
    .unwrap();
    let err_vac = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "proof-controls",
    )
    .expect_err("vacuous pass must fail");
    assert!(err_vac.contains("vacuous or too weak"), "got: {err_vac}");

    // 3. Syntax/compile error before Verus verification rejected
    fs::write(
        &cfg_path,
        base_cfg(
            "syntax-control",
            "SYNTAX_ERR",
            "postcondition not satisfied",
        ),
    )
    .unwrap();
    let err_syn = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "proof-controls",
    )
    .expect_err("syntax error must fail");
    assert!(err_syn.contains("failed compilation"), "got: {err_syn}");

    // 4. Issue #5 Case 2a: empty `expect_output` rejected
    fs::write(&cfg_path, base_cfg("empty-expect", "Ok(0)", "")).unwrap();
    let err_empty = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "proof-controls",
    )
    .expect_err("empty expect_output must fail");
    assert!(err_empty.contains("expect_output"), "got: {err_empty}");

    // 5. Issue #5 Case 2b: Verus failure outside `reserve_units` line span rejected!
    fs::write(
        &cfg_path,
        base_cfg(
            "unrelated-fn",
            "Ok(0) /* UNRELATED_FN_ERR */",
            "postcondition not satisfied",
        ),
    )
    .unwrap();
    let err_unrel = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "proof-controls",
    )
    .expect_err("failure outside target function span must fail");
    assert!(
        err_unrel.contains("outside target function"),
        "got: {err_unrel}"
    );

    // 6. Issue #5 Case 3: path-traversal control `id` ("../escaped") rejected before touching disk!
    fs::write(
        &cfg_path,
        base_cfg("../escaped", "Ok(0)", "postcondition not satisfied"),
    )
    .unwrap();
    let err_id = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "proof-controls",
    )
    .expect_err("path traversal id must fail");
    assert!(
        err_id.contains("Invalid or duplicate proof control id"),
        "got: {err_id}"
    );
}

#[test]
fn unit_mutants_kill_named_test_and_reject_unknown_runners_compile_errors_or_surviving_mutants_issue_5()
 {
    let tmp = setup_sample();
    let cfg_path = tmp.path().join(".chrono-harness/backend-gates.json");

    // 1. Real assertion failure in named `expect_test` kills the mutant
    let ok_res = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect("sample unit mutant should be killed");
    assert_eq!(ok_res.results["unit_mutants"]["mutants_killed"], 1);

    // 2. Issue #5 Case 1a: wrapper runner `["sh", "t.sh"]` without `expect_failure_output` is refused!
    write_file(
        tmp.path(),
        "t.sh",
        "#!/bin/sh\ncargo test --locked --manifest-path Cargo.toml -p sample-adapter\n",
    );
    fs::write(
        &cfg_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "wrapper-compile-error",
                "source": "crates/adapter/src/lib.rs",
                "find": "store.write_balance(account, remaining)?;",
                "replace": "THIS_DOES_NOT_COMPILE;",
                "test_argv": ["sh", "t.sh"],
                "expect_test": "persists_verified_remainder_and_preserves_balance_on_refusal"
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err_wrap = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err("unknown wrapper runner must be refused");
    assert!(
        err_wrap.contains("unrecognized test runner"),
        "got: {err_wrap}"
    );

    // 3. Issue #5 Case 1b: compile error with `cargo test` is rejected (never counted as killed)
    fs::write(
        &cfg_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "cargo-compile-error",
                "source": "crates/adapter/src/lib.rs",
                "find": "store.write_balance(account, remaining)?;",
                "replace": "THIS_DOES_NOT_COMPILE;",
                "test_argv": ["cargo", "test", "--locked", "--manifest-path", "Cargo.toml", "-p", "sample-adapter"],
                "expect_test": "persists_verified_remainder_and_preserves_balance_on_refusal"
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err_comp = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err("compile error must fail unit-mutants");
    assert!(err_comp.contains("broke compilation"), "got: {err_comp}");

    // 4. Wrong `expect_test` name (another test failed, not the named one) is rejected
    fs::write(
        &cfg_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "wrong-expected-test",
                "source": "crates/adapter/src/lib.rs",
                "find": "store.write_balance(account, remaining)?;",
                "replace": "store.write_balance(account, current)?;",
                "test_argv": ["cargo", "test", "--locked", "--manifest-path", "Cargo.toml", "-p", "sample-adapter"],
                "expect_test": "nonexistent_other_test_name"
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err_other = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err("wrong expect_test must fail");
    assert!(
        err_other.contains("expected test \"nonexistent_other_test_name\" did not fail"),
        "got: {err_other}"
    );

    // 5. Surviving mutant (tests pass after mutation) is rejected
    write_file(
        tmp.path(),
        "crates/adapter/tests/adapter_test.rs",
        "#[test]\nfn persists_verified_remainder_and_preserves_balance_on_refusal() {}\n",
    );
    fs::write(
        &cfg_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "surviving-mutant",
                "source": "crates/adapter/src/lib.rs",
                "find": "store.write_balance(account, remaining)?;",
                "replace": "store.write_balance(account, current)?;",
                "test_argv": ["cargo", "test", "--locked", "--manifest-path", "Cargo.toml", "-p", "sample-adapter"],
                "expect_test": "persists_verified_remainder_and_preserves_balance_on_refusal"
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err_surv = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err("surviving mutant must fail");
    assert!(
        err_surv.contains("Surviving unit mutant"),
        "got: {err_surv}"
    );
}
