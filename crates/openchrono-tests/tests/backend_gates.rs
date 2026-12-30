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

fn has_unexpected_cargo_stderr(stderr: &str) -> bool {
    stderr
        .lines()
        .map(str::trim)
        .any(|line| !line.is_empty() && !line.starts_with("Blocking waiting for file lock on "))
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

/// Proof-control and unit-mutant negative tests (#5, #34).
///
/// Documented logical implications where a second-stage proof input in `gates.rs` is already
/// gated by an earlier preflight check on the same config entry:
/// - `is_proof_control_verified::{has_expected_pattern, has_target_function}`: `check_proof_controls`
///   refuses empty `expect_output`, invalid Rust `function` identifiers, and missing AST function
///   spans before running Verus or calling `is_proof_control_verified`.
/// - `classify_mutant_process::runner_admitted`: `check_unit_mutants` refuses
///   `!is_mutant_runner_admitted(...)` in its preflight loop before running baseline or mutant
///   subprocesses.
#[test]
fn proof_controls_enforce_safe_ids_target_function_span_and_expected_output_issue_5() {
    let tmp = setup_sample();
    let stub = tmp.path().join("fake_verus");
    fs::copy(env!("CARGO_BIN_EXE_test_standin"), &stub).expect("copy test_standin for fake_verus");
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("chmod +x fake_verus");
    write_file(
        tmp.path(),
        "fake_verus.standin.json",
        r#"{"kind":"gates_fake_verus"}"#,
    );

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

    // 7. Reopened #34 Row 3: Verus fails inside target function span (`TargetVerificationFailed`),
    //    but output does NOT contain `expect_output` ("invariant not satisfied" vs "postcondition not satisfied").
    fs::write(
        &cfg_path,
        base_cfg("mismatched-expect", "Ok(0)", "invariant not satisfied"),
    )
    .unwrap();
    let err_mismatch = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "proof-controls",
    )
    .expect_err("target verification failure without matching expect_output must fail");
    assert!(
        err_mismatch.contains("did not produce expected diagnostic"),
        "got: {err_mismatch}"
    );

    // 8. Proof control timeout (`classify_proof_control_process` `timed_out = true`).
    fs::write(
        &cfg_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "timeout-control",
                "source": "crates/policy/src/lib.rs",
                "root": "crates/policy/src/lib.rs",
                "function": "reserve_units",
                "find": "Ok(balance - amount)",
                "replace": "Ok(0) /* TIMEOUT_CTRL */",
                "expect_output": "postcondition not satisfied",
                "timeout_seconds": 1,
                "verus": stub.to_str().unwrap()
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err_to = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "proof-controls",
    )
    .expect_err("timing-out proof control must fail");
    assert!(err_to.contains("timed out"), "got: {err_to}");

    // 9. Invalid Rust `function` identifier (`has_target_fn = false`).
    fs::write(
        &cfg_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "bad-fn-ident",
                "source": "crates/policy/src/lib.rs",
                "root": "crates/policy/src/lib.rs",
                "function": "invalid-hyphen-fn",
                "find": "Ok(balance - amount)",
                "replace": "Ok(0)",
                "expect_output": "postcondition not satisfied",
                "verus": stub.to_str().unwrap()
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err_fn = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "proof-controls",
    )
    .expect_err("hyphenated function identifier must fail");
    assert!(
        err_fn.contains("valid Rust 'function' identifier"),
        "got: {err_fn}"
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

    // 2. Issue #5 Case 1a: non-`cargo` wrapper runner without `expect_failure_output` is refused!
    fs::write(
        &cfg_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "wrapper-compile-error",
                "source": "crates/adapter/src/lib.rs",
                "find": "store.write_balance(account, remaining)?;",
                "replace": "THIS_DOES_NOT_COMPILE;",
                "test_argv": [env!("CARGO_BIN_EXE_test_standin"), "--standin-print", "ok\n"],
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
    let orig_adapter_test =
        fs::read_to_string(tmp.path().join("crates/adapter/tests/adapter_test.rs")).unwrap();
    write_file(
        tmp.path(),
        "crates/adapter/tests/adapter_test.rs",
        &format!("{orig_adapter_test}\n#[test]\nfn other_existing_passing_test() {{}}\n"),
    );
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
                "expect_test": "other_existing_passing_test"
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
        err_other.contains("expected test \"other_existing_passing_test\" did not fail"),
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

    // 6. `is_mutant_runner_admitted` `has_cargo_test_subcommand`: `cargo check` (program is `cargo`,
    //    subcommand is NOT `test` or `nextest`, no `expect_failure_output`) must be refused!
    fs::write(
        &cfg_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "cargo-check-not-test",
                "source": "crates/adapter/src/lib.rs",
                "find": "store.write_balance(account, remaining)?;",
                "replace": "store.write_balance(account, current)?;",
                "test_argv": ["cargo", "check", "--locked", "--manifest-path", "Cargo.toml", "-p", "sample-adapter"],
                "expect_test": "persists_verified_remainder_and_preserves_balance_on_refusal"
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err_cargo_chk = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err("cargo check without test/nextest subcommand must be refused");
    assert!(
        err_cargo_chk.contains("unrecognized test runner"),
        "got: {err_cargo_chk}"
    );

    // 7. Reopened #34 Row 4: unchanged baseline tests ALREADY fail on `expect_test` before mutation
    //    (`is_mutant_killed(baseline_passed, outcome)` receives `baseline_passed == false`).
    let broken_base = setup_sample();
    write_file(
        broken_base.path(),
        "crates/adapter/tests/adapter_test.rs",
        "#[test]\nfn persists_verified_remainder_and_preserves_balance_on_refusal() {\n    panic!(\"baseline test already broken before any mutation\");\n}\n",
    );
    let err_broken_base = run_gates(
        broken_base.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err("broken unchanged baseline test must be refused");
    assert!(
        err_broken_base.contains("Baseline unit tests failed before mutation"),
        "got: {err_broken_base}"
    );

    // 8. Issue #41: cross-crate surviving mutant (`b-adapter-survivor` in `crates/adapter`) placed
    //    AFTER a killed mutant in another crate (`a-policy-mutant` in `crates/policy`) must still be
    //    refused as surviving and never inherit build artifacts from `a-policy-mutant` or baseline.
    let cross_crate = setup_sample();
    fs::write(
        cross_crate
            .path()
            .join(".chrono-harness/backend-gates.json"),
        json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [
                {
                    "id": "a-policy-mutant",
                    "source": "crates/policy/src/lib.rs",
                    "find": "Ok(balance - amount)",
                    "replace": "Ok(balance)",
                    "test_argv": [
                        "cargo",
                        "test",
                        "--offline",
                        "--locked",
                        "--manifest-path",
                        "Cargo.toml",
                        "-p",
                        "sample-adapter"
                    ],
                    "expect_test": "persists_verified_remainder_and_preserves_balance_on_refusal"
                },
                {
                    "id": "b-adapter-survivor",
                    "source": "crates/adapter/src/lib.rs",
                    "find": "    Ok(remaining)",
                    "replace": "    Ok(remaining) /* no-op survivor */",
                    "test_argv": [
                        "cargo",
                        "test",
                        "--offline",
                        "--locked",
                        "--manifest-path",
                        "Cargo.toml",
                        "-p",
                        "sample-adapter"
                    ],
                    "expect_test": "persists_verified_remainder_and_preserves_balance_on_refusal"
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let err_cross = run_gates(
        cross_crate.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err("surviving adapter mutant after killed policy mutant must be refused (#41)");
    assert!(
        err_cross.contains("Surviving unit mutant \"b-adapter-survivor\""),
        "expected b-adapter-survivor refusal, got: {err_cross}"
    );

    // 9. Reopened #41: even when Cargo configuration sets a fixed `[build] build-dir` outside
    //    `target-dir`, `unit-mutants` must isolate `CARGO_BUILD_BUILD_DIR` per copy so
    //    `b-adapter-survivor` still cannot reuse `a-policy-mutant`'s intermediate build.
    let fixed_build_dir = tempfile::Builder::new()
        .prefix("openchrono-fixed-cargo-build-dir-")
        .tempdir()
        .expect("fixed build-dir tempdir");
    write_file(
        cross_crate.path(),
        ".cargo/config.toml",
        &format!(
            "[build]\nbuild-dir = {:?}\n",
            fixed_build_dir.path().to_string_lossy()
        ),
    );
    let err_fixed_build_dir = run_gates(
        cross_crate.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err(
        "surviving mutant must still be refused when Cargo config sets a fixed build.build-dir (#41)",
    );
    assert!(
        err_fixed_build_dir.contains("Surviving unit mutant \"b-adapter-survivor\""),
        "expected b-adapter-survivor refusal with fixed build-dir, got: {err_fixed_build_dir}"
    );
}

#[test]
fn timeout_kills_entire_process_group_including_endless_child_test_issue_23() {
    use openchrono::process_runner::run_bounded_process;
    use std::time::{Duration, Instant};

    // 1. Direct regression test: parent spawns a child that holds stdout open and sleeps 60s
    let tmp = tempfile::tempdir().expect("tempdir");
    let pid_file = tmp.path().join("grandchild.pid");
    let started = Instant::now();
    let out = run_bounded_process(
        &[
            env!("CARGO_BIN_EXE_test_standin").to_owned(),
            "--standin-spawn-hold-stdout".to_owned(),
            pid_file.to_str().unwrap().to_owned(),
            "60".to_owned(),
        ],
        Some(tmp.path()),
        &[],
        Duration::from_secs(1),
        1024 * 1024,
        1024 * 1024,
    )
    .expect("run_bounded_process should return cleanly on timeout");
    assert!(out.timed_out, "expected timed_out = true");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "gate hung waiting for grandchild pipe: {:?}",
        started.elapsed()
    );

    let grandchild_pid: i32 = fs::read_to_string(&pid_file)
        .expect("read grandchild pid")
        .trim()
        .parse()
        .expect("valid pid");
    std::thread::sleep(Duration::from_millis(50));
    let probe = Command::new("/bin/kill")
        .args(["-0", &grandchild_pid.to_string()])
        .output()
        .expect("probe grandchild process");
    assert!(
        !probe.status.success(),
        "grandchild process {grandchild_pid} must be terminated when the timeout fires"
    );

    // 2. End-to-end `unit-mutants` reproduction from Issue #23: `cargo test` spawns a test binary with an endless loop
    let sample = setup_sample();
    let cfg_path = sample.path().join(".chrono-harness/backend-gates.json");
    fs::write(
        &cfg_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "endless-loop-mutant",
                "source": "crates/adapter/src/lib.rs",
                "find": "store.write_balance(account, remaining)?;",
                "replace": "while account != \"never\" { std::thread::sleep(std::time::Duration::from_millis(100)); }",
                "test_argv": ["cargo", "test", "--locked", "--manifest-path", "Cargo.toml", "-p", "sample-adapter"],
                "expect_test": "persists_verified_remainder_and_preserves_balance_on_refusal",
                "timeout_seconds": 4
            }]
        })
        .to_string(),
    )
    .unwrap();

    let gate_started = Instant::now();
    let err_timeout = run_gates(
        sample.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err("endless-loop unit mutant must fail with timed out");
    assert!(
        err_timeout.contains("timed out"),
        "expected timed out error, got: {err_timeout}"
    );
    assert!(
        gate_started.elapsed() < Duration::from_secs(20),
        "unit-mutants hung after timeout: {:?}",
        gate_started.elapsed()
    );
}

#[test]
fn boundary_flow_rejects_uncalled_proven_fn_scans_non_cargo_target_and_catches_hidden_ast_decisions_issue_3()
 {
    // 1. Naming a Verus-proved function (`reserve_units`) that the body does NOT call must FAIL
    let sample = setup_sample();
    let adapter_path = sample.path().join("crates/adapter/src/lib.rs");
    let orig_adapter = fs::read_to_string(&adapter_path).unwrap();
    fs::write(
        &adapter_path,
        format!(
            "{orig_adapter}\n// verus-boundary {} Checks payment amount and delegates admission to reserve_units.\npub fn pay(balance: u32, amount: u32) -> bool {{\n    balance >= amount && amount > 0\n}}\n",
            "0".repeat(64)
        ),
    )
    .unwrap();
    let err_uncalled = run_gates(
        sample.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("naming reserve_units without calling it must fail");
    assert!(
        err_uncalled.contains("names Verus-proved function 'reserve_units'")
            && err_uncalled.contains("does not call 'reserve_units'"),
        "got: {err_uncalled}"
    );
    fs::write(&adapter_path, &orig_adapter).unwrap();

    // 2. A source module named `crates/adapter/src/target/mod.rs` (no `CACHEDIR.TAG`) MUST be scanned,
    //    whereas a Cargo build `target/` directory WITH `CACHEDIR.TAG` is skipped.
    let src_target_dir = sample.path().join("crates/adapter/src/target");
    fs::create_dir_all(&src_target_dir).unwrap();
    fs::write(
        src_target_dir.join("mod.rs"),
        format!(
            "// verus-boundary {} Unlisted boundary function inside a module named target.\npub fn hidden_target_helper(x: u32) -> u32 {{ x }}\n",
            "0".repeat(64)
        ),
    )
    .unwrap();
    let err_target_mod = run_gates(
        sample.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("source module under target/ without CACHEDIR.TAG must be scanned");
    assert!(
        err_target_mod.contains("Unlisted Rust files")
            && err_target_mod.contains("crates/adapter/src/target/mod.rs"),
        "got: {err_target_mod}"
    );
    fs::remove_dir_all(&src_target_dir).unwrap();

    let cargo_target_dir = sample.path().join("target/generated");
    fs::create_dir_all(&cargo_target_dir).unwrap();
    fs::write(
        sample.path().join("target/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();
    fs::write(
        cargo_target_dir.join("artifact.rs"),
        format!(
            "// verus-boundary {} Generated build artifact inside Cargo target directory.\npub fn generated(x: u32) -> u32 {{ x }}\n",
            "0".repeat(64)
        ),
    )
    .unwrap();
    run_gates(
        sample.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect("Cargo target/ with CACHEDIR.TAG must be skipped");

    // 3. Every AST form, binary/compound operator, macro and combinator from Issue #3 and #58 point 9
    //    must fail in isolation (without a confounding `-> bool` return type) and report its own label.
    let cases = [
        (
            "path_call_bool_then",
            "pub fn f(flag: bool, b: u64) -> Option<u64> { bool::then(flag, || b) }",
            "contains 'then()'",
        ),
        (
            "generic_call_then_turbofish",
            "pub fn f(flag: bool, b: u64) -> Option<u64> { flag.then::<u64, _>(|| b) }",
            "contains '.then()'",
        ),
        (
            "logical_and",
            "pub fn f(a: bool, b: bool) -> u8 { (a && b) as u8 }",
            "contains '&&'",
        ),
        (
            "logical_or",
            "pub fn f(a: bool, b: bool) -> u8 { (a || b) as u8 }",
            "contains '||'",
        ),
        (
            "bitwise_and",
            "pub fn f(a: u8, b: u8) -> u8 { a & b }",
            "contains '&'",
        ),
        (
            "bitwise_or",
            "pub fn f(a: u8, b: u8) -> u8 { a | b }",
            "contains '|'",
        ),
        (
            "bitwise_xor",
            "pub fn f(a: u8, b: u8) -> u8 { a ^ b }",
            "contains '^'",
        ),
        (
            "assign_bitand",
            "pub fn f(mut a: u8, b: u8) -> u8 { a &= b; a }",
            "contains '&='",
        ),
        (
            "assign_bitor",
            "pub fn f(mut a: u8, b: u8) -> u8 { a |= b; a }",
            "contains '|='",
        ),
        (
            "assign_bitxor",
            "pub fn f(mut a: u8, b: u8) -> u8 { a ^= b; a }",
            "contains '^='",
        ),
        (
            "comparison_eq",
            "pub fn f(role: &str) -> u8 { (role == \"admin\") as u8 }",
            "contains '=='",
        ),
        (
            "comparison_ne",
            "pub fn f(role: &str) -> u8 { (role != \"admin\") as u8 }",
            "contains '!='",
        ),
        (
            "comparison_lt",
            "pub fn f(a: u64, b: u64) -> u8 { (a < b) as u8 }",
            "contains '<'",
        ),
        (
            "comparison_le",
            "pub fn f(a: u64, b: u64) -> u8 { (a <= b) as u8 }",
            "contains '<='",
        ),
        (
            "comparison_gt",
            "pub fn f(a: u64, b: u64) -> u8 { (a > b) as u8 }",
            "contains '>'",
        ),
        (
            "comparison_ge",
            "pub fn f(a: u64, b: u64) -> u8 { (a >= b) as u8 }",
            "contains '>='",
        ),
        (
            "let_else_branch",
            "pub fn f(opt: Option<u64>) -> u64 { let Some(r) = opt else { return 0; }; r }",
            "contains 'let-else'",
        ),
        (
            "if_inside_vec_macro",
            "pub fn f(flag: bool, b: u64) -> u64 { vec![if flag { b } else { 0 }][0] }",
            "contains 'macro token 'if''",
        ),
        (
            "matches_macro_decision",
            "pub fn f(opt: Option<u64>) -> u8 { matches!(opt, Some(1)) as u8 }",
            "contains 'matches!'",
        ),
        (
            "is_some_and_combinator",
            "pub fn f(b: Option<u64>) -> u8 { b.is_some_and(|_| true) as u8 }",
            "contains '.is_some_and()'",
        ),
        (
            "select_macro_decision",
            "pub async fn f() -> u32 { tokio::select! { a = one() => a, b = two() => b } }",
            "contains 'select!'",
        ),
        (
            "bool_return_from_library_method",
            "pub fn f(role: &str) -> bool { [\"admin\", \"owner\"].contains(&role) }",
            "returns 'bool'",
        ),
    ];
    for (case_name, fn_code, expected_fragment) in cases {
        fs::write(
            &adapter_path,
            format!(
                "{orig_adapter}\n// verus-boundary {} Straight-line I/O wrapper.\n{fn_code}\n",
                "0".repeat(64)
            ),
        )
        .unwrap();
        let err_case = run_gates(
            sample.path(),
            ".chrono-harness/backend-gates.json",
            "boundary-flow",
        )
        .expect_err(&format!("AST case {case_name} must be rejected"));
        assert!(
            err_case.contains("control-flow violations") && err_case.contains(expected_fragment),
            "case {case_name} expected `{expected_fragment}`, got: {err_case}"
        );
    }

    // 4. Explicit `mechanical:` boundary function is accepted and listed in `mechanical_only_functions`
    fs::write(
        &adapter_path,
        format!(
            "{orig_adapter}\n// verus-boundary {} mechanical: loops over input chunks to flush bytes into the sink.\npub fn flush_chunks(chunks: &[&[u8]], out: &mut Vec<u8>) {{\n    for ch in chunks {{\n        if !ch.is_empty() {{\n            out.extend_from_slice(ch);\n        }}\n    }}\n}}\n",
            "0".repeat(64)
        ),
    )
    .unwrap();
    let res = run_gates(
        sample.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect("honest mechanical: boundary function should pass");
    let mech = res.results["boundary_flow"]["mechanical_only_functions"]
        .as_array()
        .expect("mechanical_only_functions array");
    assert_eq!(mech, &[json!("crates/adapter/src/lib.rs::flush_chunks")]);

    // 5. `#94` point 3: a `mechanical:` function whose reason ALSO names a called Verus-proved function
    //    must STILL be listed in `mechanical_only_functions` so every `mechanical:` function appears!
    fs::write(
        &adapter_path,
        format!(
            "{orig_adapter}\n// verus-boundary {} mechanical: Formats and writes the result returned by sample_policy::reserve_units.\npub fn format_and_write_reservation(balance: u32, amount: u32, out: &mut Vec<u8>) {{\n    if let Ok(rem) = reserve_units(balance, amount) {{\n        out.extend_from_slice(rem.to_string().as_bytes());\n    }}\n}}\n",
            "0".repeat(64)
        ),
    )
    .unwrap();
    let res_mech_with_proven = run_gates(
        sample.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect("mechanical: reason that also calls reserve_units must pass");
    let mech_with_proven =
        res_mech_with_proven.results["boundary_flow"]["mechanical_only_functions"]
            .as_array()
            .expect("mechanical_only_functions array");
    assert_eq!(
        mech_with_proven,
        &[json!(
            "crates/adapter/src/lib.rs::format_and_write_reservation"
        )],
        "every `mechanical:` function must be listed in mechanical_only_functions even when it calls a named proved function (#94 point 3)"
    );
}

#[test]
fn background_pipe_holder_preserves_stdout_and_sigint_sigterm_stop_child_group_issue_23() {
    use openchrono::process_runner::run_bounded_process;
    use std::time::{Duration, Instant};

    // 1. A command that ends while a background child holds stdout open still returns its output,
    //    and the background child is terminated immediately after normal end (#23 item 2).
    let tmp = tempfile::tempdir().expect("tempdir");
    let bg_pid_file = tmp.path().join("bg.pid");
    let t0 = Instant::now();
    let out = run_bounded_process(
        &[
            env!("CARGO_BIN_EXE_test_standin").to_owned(),
            "--standin-spawn-bg-and-print".to_owned(),
            bg_pid_file.to_str().unwrap().to_owned(),
            "10".to_owned(),
            "output-line".to_owned(),
        ],
        Some(tmp.path()),
        &[],
        Duration::from_secs(5),
        1024 * 1024,
        1024 * 1024,
    )
    .expect("command with background pipe holder should succeed");
    assert_eq!(out.exit_code, Some(0));
    assert!(!out.timed_out);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "output-line\n");
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "waited for background sleep instead of draining and stopping group: {:?}",
        t0.elapsed()
    );
    let bg_pid: i32 = fs::read_to_string(&bg_pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let bg_deadline = Instant::now() + Duration::from_secs(5);
    let mut bg_alive = true;
    while Instant::now() < bg_deadline {
        bg_alive = Command::new("/bin/kill")
            .args(["-0", &bg_pid.to_string()])
            .output()
            .unwrap()
            .status
            .success();
        if !bg_alive {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        !bg_alive,
        "background child {bg_pid} must be stopped after normal end"
    );

    // 2. Sending SIGINT or SIGTERM to `openchrono gates` stops the active child process group
    //    and removes its temporary workspace (#23 item 1).
    let bin = openchrono_tests::openchrono_test_binary().to_path_buf();

    for sig_flag in ["-INT", "-TERM"] {
        let sample = setup_sample();
        let isolated_tmp = tempfile::tempdir().unwrap();
        let pid_marker = isolated_tmp.path().join("endless_test.pid");
        let cfg_path = sample.path().join(".chrono-harness/backend-gates.json");
        fs::write(
            &cfg_path,
            json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "signal-cleanup-mutant",
                    "source": "crates/adapter/src/lib.rs",
                    "find": "store.write_balance(account, remaining)?;",
                    "replace": "let _ = (account, remaining);",
                    "test_argv": [
                        env!("CARGO_BIN_EXE_test_standin"),
                        "--standin-mutant-signal-helper",
                        pid_marker.to_str().unwrap()
                    ],
                    "expect_test": "persists_verified_remainder",
                    "expect_failure_output": "ASSERT_FAIL",
                    "timeout_seconds": 30
                }]
            })
            .to_string(),
        )
        .unwrap();

        let mut gate_child = Command::new(&bin)
            .args([
                "gates",
                "unit-mutants",
                "--root",
                sample.path().to_str().unwrap(),
                "--config",
                ".chrono-harness/backend-gates.json",
            ])
            .env("TMPDIR", isolated_tmp.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn openchrono gates for signal test");

        let wait_deadline = Instant::now() + Duration::from_secs(10);
        while !pid_marker.is_file() && Instant::now() < wait_deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        let spawned_pid: i32 = fs::read_to_string(&pid_marker)
            .expect("mutated runner should write grandchild pid")
            .trim()
            .parse()
            .unwrap();

        let send_sig = Command::new("/bin/kill")
            .args([sig_flag, &gate_child.id().to_string()])
            .status()
            .unwrap();
        assert!(send_sig.success());

        let sig_wait = Instant::now();
        let status = gate_child
            .wait()
            .expect("gate process should exit after signal");
        assert!(!status.success());
        assert!(
            sig_wait.elapsed() < Duration::from_secs(5),
            "gate took too long to stop on {sig_flag}: {:?}",
            sig_wait.elapsed()
        );

        let gc_deadline = Instant::now() + Duration::from_secs(5);
        let mut grandchild_alive = true;
        while Instant::now() < gc_deadline {
            grandchild_alive = Command::new("/bin/kill")
                .args(["-0", &spawned_pid.to_string()])
                .output()
                .unwrap()
                .status
                .success();
            if !grandchild_alive {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            !grandchild_alive,
            "grandchild {spawned_pid} still running after {sig_flag}"
        );

        let leftover_mutant_dirs: Vec<_> = fs::read_dir(isolated_tmp.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("openchrono-unit-mutants-")
            })
            .collect();
        assert!(
            leftover_mutant_dirs.is_empty(),
            "temporary workspace must be removed on {sig_flag}, found: {leftover_mutant_dirs:?}"
        );
    }
}

#[test]
fn nested_bounded_gate_cleans_up_inner_cargo_test_and_tempdir_on_outer_timeout_issue_29() {
    use openchrono::process_runner::run_bounded_process;
    use std::time::Duration;

    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let bin = openchrono_tests::openchrono_test_binary().to_path_buf();

    let sample = setup_sample();
    let isolated_tmp = tempfile::tempdir().unwrap();
    let pid_marker = isolated_tmp.path().join("adapter_test.pid");
    let cfg_path = sample.path().join(".chrono-harness/backend-gates.json");
    let replacement = format!(
        "std::fs::write({:?}, std::process::id().to_string()).unwrap(); while account != \"never\" {{ std::thread::sleep(std::time::Duration::from_millis(100)); }}",
        pid_marker.to_str().unwrap()
    );
    fs::write(
        &cfg_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "nested-outer-timeout-mutant",
                "source": "crates/adapter/src/lib.rs",
                "find": "store.write_balance(account, remaining)?;",
                "replace": replacement,
                "test_argv": ["cargo", "test", "--locked", "--manifest-path", "Cargo.toml", "-p", "sample-adapter"],
                "expect_test": "persists_verified_remainder_and_preserves_balance_on_refusal",
                "timeout_seconds": 60
            }]
        })
        .to_string(),
    )
    .unwrap();

    let argv = vec![
        bin.to_string_lossy().into_owned(),
        "gates".to_owned(),
        "unit-mutants".to_owned(),
        "--root".to_owned(),
        sample.path().to_string_lossy().into_owned(),
        "--config".to_owned(),
        ".chrono-harness/backend-gates.json".to_owned(),
    ];
    let tmp_env = isolated_tmp.path().to_string_lossy().into_owned();
    let out = run_bounded_process(
        &argv,
        Some(&workspace_root),
        &[("TMPDIR", tmp_env.as_str())],
        Duration::from_secs(12),
        1024 * 1024,
        1024 * 1024,
    )
    .expect("outer run_bounded_process should return cleanly on timeout");
    assert!(out.timed_out, "expected outer step to time out");

    let adapter_test_pid: i32 = fs::read_to_string(&pid_marker)
        .expect("mutated adapter_test binary must have started before outer timeout")
        .trim()
        .parse()
        .unwrap();

    std::thread::sleep(Duration::from_millis(100));
    let test_still_alive = Command::new("/bin/kill")
        .args(["-0", &adapter_test_pid.to_string()])
        .output()
        .unwrap()
        .status
        .success();
    assert!(
        !test_still_alive,
        "inner cargo/adapter_test process {adapter_test_pid} leaked after outer timeout"
    );

    let leftover_mutant_dirs: Vec<_> = fs::read_dir(isolated_tmp.path())
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("openchrono-unit-mutants-")
        })
        .collect();
    assert!(
        leftover_mutant_dirs.is_empty(),
        "inner temporary workspace leaked after outer timeout: {leftover_mutant_dirs:?}"
    );
}

#[test]
fn boundary_flow_reason_facts_enforce_flow_explanation_named_proven_and_uncalled_proven_issue_34() {
    let tmp = setup_sample();
    let policy_path = tmp.path().join("crates/policy/src/lib.rs");
    let orig_policy = fs::read_to_string(&policy_path).expect("read policy");
    let extended_policy = format!(
        "{orig_policy}\n#[cfg_attr(verus_keep_ghost, verus_spec(ok =>\n    ensures\n        ok == (balance > 0),\n))]\npub fn minimum_balance(balance: u32) -> bool {{\n    balance > 0\n}}\n"
    );
    fs::write(&policy_path, &extended_policy).expect("write extended policy");

    let adapter_path = tmp.path().join("crates/adapter/src/lib.rs");
    let sha = "0".repeat(64);
    let make_branching_adapter = |reason: &str| {
        format!(
            "use sample_policy::reserve_units;\n\npub trait BalanceStore {{\n    fn read_balance(&self, account: &str) -> Result<u32, &'static str>;\n    fn write_balance(&mut self, account: &str, next: u32) -> Result<(), &'static str>;\n}}\n\n// verus-boundary {sha} {reason}\npub fn apply_reservation<S: BalanceStore>(\n    store: &mut S,\n    account: &str,\n    amount: u32,\n) -> Result<u32, &'static str> {{\n    if account.is_empty() {{\n        return Err(\"missing_account\");\n    }}\n    let current = store.read_balance(account)?;\n    let remaining = reserve_units(current, amount)?;\n    store.write_balance(account, remaining)?;\n    Ok(remaining)\n}}\n"
        )
    };

    // Baseline: explains flow (>=5 words + flow verb), names called `reserve_units`, zero uncalled proven fns -> passes!
    fs::write(
        &adapter_path,
        make_branching_adapter(
            "Reads current balance, checks empty account input before delegating to reserve_units, and writes balance.",
        ),
    )
    .unwrap();
    run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect("valid explained boundary calling reserve_units must pass");

    // 1. `explains_flow` required (#34 table: "boundary-flow: the reason explains the control flow"):
    //    `names_called_proven` is true (`reserve_units` is named and called) and `has_uncalled` is false,
    //    so `explains_flow == false` is the sole failing condition in every case below.
    for (case_label, bad_reason) in [
        ("too_few_words", "Checks via reserve_units."),
        (
            "no_flow_verb",
            "Thin adapter around reserve_units and balance persistence store.",
        ),
        (
            "false_without_branching_claim",
            "Reads balance and delegates admission to reserve_units without branching.",
        ),
        (
            "false_branch_free_claim",
            "Branch-free adapter reading balance and delegating to reserve_units.",
        ),
    ] {
        fs::write(&adapter_path, make_branching_adapter(bad_reason)).unwrap();
        let err = run_gates(
            tmp.path(),
            ".chrono-harness/backend-gates.json",
            "boundary-flow",
        )
        .expect_err(&format!(
            "explains_flow negative case {case_label} must fail"
        ));
        assert!(
            err.contains("control-flow violations"),
            "case {case_label} unexpected error: {err}"
        );
    }

    // `explains_flow` also required on `mechanical:` functions (<5 words after prefix or no flow verb).
    for (case_label, mech_reason) in [
        ("mechanical_too_short", "mechanical: checks empty account."),
        (
            "mechanical_no_flow_verb",
            "mechanical: thin helper around mutable buffer slice output.",
        ),
    ] {
        fs::write(
            &adapter_path,
            format!(
                "// verus-boundary {sha} {mech_reason}\npub fn touch_buf(src: &[u8], out: &mut Vec<u8>) {{\n    if !src.is_empty() {{\n        out.extend_from_slice(src);\n    }}\n}}\n"
            ),
        )
        .unwrap();
        run_gates(
            tmp.path(),
            ".chrono-harness/backend-gates.json",
            "boundary-flow",
        )
        .expect_err(&format!("explains_flow {case_label} must fail"));
    }

    // 2. `names_called_proven` required (#34 table: "boundary-flow: the reason names a proved function that is called"):
    //    `explains_flow` is true (>=5 words + flow verbs `reads` and `checks`), `has_uncalled` is false,
    //    `reserve_units` IS called in the body, and the reason omits `reserve_units`.
    fs::write(
        &adapter_path,
        make_branching_adapter(
            "Reads current balance, checks empty account input, and writes updated balance.",
        ),
    )
    .unwrap();
    let err_unnamed = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("omitting the called proved function name from reason must fail");
    assert!(
        err_unnamed.contains("control-flow violations"),
        "got: {err_unnamed}"
    );

    // 3. `has_uncalled` rejected even when all other conditions hold (#34 table: "boundary-flow: a named function that is not called fails"):
    // 3a. Non-mechanical function calls `reserve_units` (`names_called_proven == true`, `explains_flow == true`)
    //     while also naming proved `minimum_balance` which it does NOT call (`has_uncalled == true` is sole failing fact).
    fs::write(
        &adapter_path,
        make_branching_adapter(
            "Reads current balance, checks empty account via reserve_units and minimum_balance, and writes balance.",
        ),
    )
    .unwrap();
    let err_extra_uncalled = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("naming uncalled proved function alongside a called proved function must fail");
    assert!(
        err_extra_uncalled.contains("names Verus-proved function 'minimum_balance'")
            && err_extra_uncalled.contains("does not call 'minimum_balance'"),
        "got: {err_extra_uncalled}"
    );

    // 3b. `mechanical:` function with valid flow explanation that names `reserve_units` without calling it
    //     (`is_declared_mechanical == true`, `!returns_bool == true`, `explains_flow == true`, so `has_uncalled == true` is sole failing fact).
    fs::write(
        &adapter_path,
        format!(
            "// verus-boundary {sha} mechanical: loops over input chunks and checks non-empty slices via reserve_units.\npub fn flush_chunks(chunks: &[&[u8]], out: &mut Vec<u8>) {{\n    for ch in chunks {{\n        if !ch.is_empty() {{\n            out.extend_from_slice(ch);\n        }}\n    }}\n}}\n"
        ),
    )
    .unwrap();
    let err_mech_uncalled = run_gates(
        tmp.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("mechanical function naming uncalled proved function must fail");
    assert!(
        err_mech_uncalled.contains("names Verus-proved function 'reserve_units'")
            && err_mech_uncalled.contains("does not call 'reserve_units'"),
        "got: {err_mech_uncalled}"
    );
}

#[test]
fn gates_enforce_without_branching_call_checks_scan_roots_nested_markers_error_spans_mutant_lines_and_package_paths_issue_58()
 {
    // 1. Shipped sample with `"without branching"` in its reason MUST still fail when the call
    //    to `reserve_units` is removed (`let remaining = reserve_units(current, amount)?;` -> `let remaining = current;`).
    let sample1 = setup_sample();
    let adapter_path = sample1.path().join("crates/adapter/src/lib.rs");
    let shipped_adapter = fs::read_to_string(&adapter_path).expect("read shipped sample adapter");
    assert!(
        shipped_adapter.contains("without branching"),
        "shipped sample adapter must exercise 'without branching' in its reason"
    );
    fs::write(
        &adapter_path,
        shipped_adapter.replace(
            "let remaining = reserve_units(current, amount)?;",
            "let remaining = current;",
        ),
    )
    .unwrap();
    let err_p1 = run_gates(
        sample1.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("shipped sample without reserve_units call must be rejected (#58 point 1)");
    assert!(
        err_p1.contains("names Verus-proved function 'reserve_units'")
            && err_p1.contains("does not call 'reserve_units'"),
        "got: {err_p1}"
    );

    // 2. `boundary-flow` refuses `"scan_roots": []` and a scan directory containing zero `.rs` files.
    let sample2 = setup_sample();
    write_file(
        sample2.path(),
        "crates/adapter/src/unlisted_extra.rs",
        &format!(
            "// verus-boundary {} Simple wrapper.\npub fn unlisted(x: u32) -> bool {{ if x > 0 {{ true }} else {{ false }} }}\n",
            "a".repeat(64)
        ),
    );
    let cfg2_path = sample2.path().join(".chrono-harness/backend-gates.json");
    let orig_cfg2: Value =
        serde_json::from_str(&fs::read_to_string(&cfg2_path).unwrap()).expect("parse sample cfg");
    let mut empty_roots_cfg = orig_cfg2.clone();
    empty_roots_cfg["boundary_flow"]["scan_roots"] = json!([]);
    fs::write(&cfg2_path, empty_roots_cfg.to_string()).unwrap();
    let err_empty_roots = run_gates(
        sample2.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("empty scan_roots must be rejected (#58 point 2)");
    assert!(
        err_empty_roots.contains("'boundary_flow.scan_roots' must be a non-empty list"),
        "got: {err_empty_roots}"
    );

    fs::create_dir_all(sample2.path().join("empty_scan_dir")).unwrap();
    let mut zero_rs_cfg = orig_cfg2;
    zero_rs_cfg["boundary_flow"]["scan_roots"] = json!(["empty_scan_dir"]);
    fs::write(&cfg2_path, zero_rs_cfg.to_string()).unwrap();
    let err_zero_rs = run_gates(
        sample2.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("scan_roots with 0 Rust files must be rejected (#58 point 2)");
    assert!(
        err_zero_rs.contains("scanned 0 workspace Rust files"),
        "got: {err_zero_rs}"
    );

    // 3. A `// verus-boundary` marker on a nested function inside another function is inspected and refused.
    let sample3 = setup_sample();
    let adapter3_path = sample3.path().join("crates/adapter/src/lib.rs");
    let orig_adapter3 = fs::read_to_string(&adapter3_path).unwrap();
    fs::write(
        &adapter3_path,
        format!(
            "{orig_adapter3}\npub fn outer_unmarked(v: u32) -> bool {{\n    // verus-boundary {} Simple wrapper.\n    fn nested_decider(x: u32) -> bool {{\n        if x > 0 {{ true }} else {{ false }}\n    }}\n    nested_decider(v)\n}}\n",
            "b".repeat(64)
        ),
    )
    .unwrap();
    let err_nested = run_gates(
        sample3.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("nested function with branching and false reason must be rejected (#58 point 3)");
    assert!(
        err_nested.contains("nested_decider") && err_nested.contains("control-flow violations"),
        "got: {err_nested}"
    );

    // 4. `proof-controls` refuses a warning inside `target` when the actual verification error is in `other`,
    //    and refuses when `target`'s error message does not match `expect_output` even if `other`'s error does.
    let sample4 = setup_sample();
    let current_exe = std::env::current_exe().expect("test binary path");
    // Build a tiny Rust helper binary (no shell script!) to act as Verus diagnostic emitter.
    let fake_verus_rs = sample4.path().join("fake_verus_diag.rs");
    let fake_verus_bin = sample4.path().join("fake_verus_diag");
    let _ = current_exe;
    fs::write(
        &fake_verus_rs,
        r#"fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut src = String::new();
    let mut prev = "";
    for a in &args[1..] {
        if prev != "-o" && a.ends_with(".rs") {
            src = a.clone();
        }
        prev = a.as_str();
    }
    let text = std::fs::read_to_string(&src).unwrap_or_default();
    if text.contains("WARN_IN_TARGET_ERR_IN_OTHER") {
        eprintln!("warning: unnecessary parentheses around assigned value");
        eprintln!("  --> {src}:11:9");
        eprintln!("   |");
        eprintln!("11 |         let z = (x);");
        eprintln!("error: postcondition not satisfied");
        eprintln!("  --> {src}:1:1");
        eprintln!("   |");
        println!("{{\"verification-results\":{{\"verified\":1,\"errors\":1}}}}");
        std::process::exit(1);
    }
    if text.contains("SPLIT_MSG_ACROSS_ERRORS") {
        eprintln!("error: precondition not satisfied");
        eprintln!("  --> {src}:11:9");
        eprintln!("error: postcondition not satisfied");
        eprintln!("  --> {src}:1:1");
        println!("{{\"verification-results\":{{\"verified\":0,\"errors\":2}}}}");
        std::process::exit(1);
    }
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    let rustc_st = Command::new("rustc")
        .args([
            fake_verus_rs.to_str().unwrap(),
            "-o",
            fake_verus_bin.to_str().unwrap(),
        ])
        .status()
        .expect("compile fake_verus_diag");
    assert!(rustc_st.success());

    let cfg4_path = sample4.path().join(".chrono-harness/backend-gates.json");
    fs::write(
        &cfg4_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "warn-in-target-err-in-other",
                "source": "crates/policy/src/lib.rs",
                "root": "crates/policy/src/lib.rs",
                "function": "reserve_units",
                "find": "Ok(balance - amount)",
                "replace": "Ok(0) /* WARN_IN_TARGET_ERR_IN_OTHER */",
                "expect_output": "postcondition not satisfied",
                "verus": fake_verus_bin.to_str().unwrap()
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err_warn_target = run_gates(
        sample4.path(),
        ".chrono-harness/backend-gates.json",
        "proof-controls",
    )
    .expect_err("warning in target + error in other must be rejected (#58 point 4)");
    assert!(
        err_warn_target.contains("outside target function"),
        "got: {err_warn_target}"
    );

    fs::write(
        &cfg4_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "split-msg-across-errors",
                "source": "crates/policy/src/lib.rs",
                "root": "crates/policy/src/lib.rs",
                "function": "reserve_units",
                "find": "Ok(balance - amount)",
                "replace": "Ok(0) /* SPLIT_MSG_ACROSS_ERRORS */",
                "expect_output": "postcondition not satisfied",
                "verus": fake_verus_bin.to_str().unwrap()
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err_split_msg = run_gates(
        sample4.path(),
        ".chrono-harness/backend-gates.json",
        "proof-controls",
    )
    .expect_err("expected message in other function's error must be rejected (#58 point 4)");
    assert!(
        err_split_msg.contains("did not produce expected diagnostic"),
        "got: {err_split_msg}"
    );

    // 5a. `unit-mutants` custom runner (`expect_failure_output`): named test `independent` passes
    //     on one line while another test prints the failure marker on a different line -> refused!
    let sample5 = setup_sample();
    let custom_runner_rs = sample5.path().join("custom_runner.rs");
    let custom_runner_bin = sample5.path().join("custom_runner");
    fs::write(
        &custom_runner_rs,
        r#"fn main() {
    let text = std::fs::read_to_string("crates/adapter/src/lib.rs").unwrap_or_default();
    if text.contains("store.write_balance(account, remaining)?;") {
        println!("test independent ... ok");
        println!("test other_case ... ok");
        std::process::exit(0);
    }
    println!("test independent ... ok");
    println!("test other_case ... CUSTOM_FAIL_MARKER");
    std::process::exit(1);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                custom_runner_rs.to_str().unwrap(),
                "-o",
                custom_runner_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    let cfg5_path = sample5.path().join(".chrono-harness/backend-gates.json");
    fs::write(
        &cfg5_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "custom-runner-other-test-failed",
                "source": "crates/adapter/src/lib.rs",
                "find": "store.write_balance(account, remaining)?;",
                "replace": "store.write_balance(account, current)?;",
                "test_argv": [custom_runner_bin.to_str().unwrap()],
                "expect_test": "independent",
                "expect_failure_output": "CUSTOM_FAIL_MARKER"
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err_custom_other = run_gates(
        sample5.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err(
        "custom runner where independent passed and other failed must be rejected (#58 point 5a)",
    );
    assert!(
        err_custom_other.contains("expected test \"independent\" did not fail"),
        "got: {err_custom_other}"
    );

    // 5b. `unit-mutants` Cargo branch: a compile error whose text contains `FAIL [` and `expect_test`
    //     must be rejected as a compilation failure, never counted as a killed mutant!
    fs::write(
        &cfg5_path,
        json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "cargo-compile-err-with-fail-bracket",
                "source": "crates/adapter/src/lib.rs",
                "find": "store.write_balance(account, remaining)?;",
                "replace": "compile_error!(\"\\nFAIL [ 0.01s] sample-adapter persists_verified_remainder_and_preserves_balance_on_refusal\\n\");",
                "test_argv": ["cargo", "test", "--offline", "--locked", "--manifest-path", "Cargo.toml", "-p", "sample-adapter"],
                "expect_test": "persists_verified_remainder_and_preserves_balance_on_refusal"
            }]
        })
        .to_string(),
    )
    .unwrap();
    let err_cargo_fail_text = run_gates(
        sample5.path(),
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err(
        "Cargo compile error mentioning `FAIL [` and test name must be rejected (#58 point 5b)",
    );
    assert!(
        err_cargo_fail_text.contains("broke compilation"),
        "got: {err_cargo_fail_text}"
    );

    // 6a. `boundaries`: an external package with the same name as a workspace package (`sample-policy`)
    //     must be treated as external so `forbidden_external_dependencies` applies to it.
    let outer6 = tempfile::Builder::new()
        .prefix("openchrono-boundaries-58-")
        .tempdir()
        .unwrap();
    let ws6 = outer6.path().join("workspace");
    copy_workspace(&sample_root(), &ws6).unwrap();
    let ext_same_name = outer6.path().join("external-sample-policy");
    write_file(
        &ext_same_name,
        "Cargo.toml",
        "[package]\nname = \"sample-policy\"\nversion = \"9.9.9\"\nedition = \"2021\"\n",
    );
    write_file(&ext_same_name, "src/lib.rs", "pub fn ext() {}\n");

    let adapter_toml6 = ws6.join("crates/adapter/Cargo.toml");
    let orig_adapter_toml6 = fs::read_to_string(&adapter_toml6).unwrap();
    fs::write(
        &adapter_toml6,
        format!(
            "{orig_adapter_toml6}\n[dev-dependencies]\next_shadow = {{ package = \"sample-policy\", path = {:?} }}\n",
            ext_same_name.display().to_string()
        ),
    )
    .unwrap();
    let cfg6_path = ws6.join(".chrono-harness/backend-gates.json");
    let mut cfg6: Value = serde_json::from_str(&fs::read_to_string(&cfg6_path).unwrap()).unwrap();
    cfg6["boundaries"]["packages"]["sample-adapter"]["forbidden_external_dependencies"] =
        json!(["sample-policy"]);
    fs::write(&cfg6_path, cfg6.to_string()).unwrap();
    let err_ext_shadow = run_gates(&ws6, ".chrono-harness/backend-gates.json", "boundaries")
        .expect_err("external crate sharing workspace package name must trigger forbidden_external_dependencies (#58 point 6a)");
    assert!(
        err_ext_shadow.contains("sample-adapter -> sample-policy")
            && err_ext_shadow.contains("forbidden_external_dependencies"),
        "got: {err_ext_shadow}"
    );
    fs::write(&adapter_toml6, &orig_adapter_toml6).unwrap();

    // 6b. `boundaries`: two manifests in `manifest_paths` declaring the same package name must be
    //     refused in BOTH manifest orders!
    write_file(
        &ws6,
        "dup-a/Cargo.toml",
        "[package]\nname = \"dup-crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    write_file(&ws6, "dup-a/src/lib.rs", "");
    assert!(
        Command::new("cargo")
            .args([
                "generate-lockfile",
                "--offline",
                "--manifest-path",
                ws6.join("dup-a/Cargo.toml").to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    write_file(
        &ws6,
        "dup-b/Cargo.toml",
        "[package]\nname = \"dup-crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    write_file(&ws6, "dup-b/src/lib.rs", "");
    assert!(
        Command::new("cargo")
            .args([
                "generate-lockfile",
                "--offline",
                "--manifest-path",
                ws6.join("dup-b/Cargo.toml").to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    for pair in [
        json!(["dup-a/Cargo.toml", "dup-b/Cargo.toml"]),
        json!(["dup-b/Cargo.toml", "dup-a/Cargo.toml"]),
    ] {
        fs::write(
            &cfg6_path,
            json!({
                "schema": "openchrono-backend-gates/v1",
                "boundaries": {
                    "manifest_paths": pair,
                    "packages": {
                        "dup-crate": {
                            "allowed_dependencies": []
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let err_dup_pkg = run_gates(&ws6, ".chrono-harness/backend-gates.json", "boundaries")
            .expect_err("duplicate package name across manifest_paths must be rejected in every order (#58 point 6b)");
        assert!(
            err_dup_pkg.contains("Duplicate workspace package name \"dup-crate\""),
            "got: {err_dup_pkg}"
        );
    }
}

#[test]
fn gates_fix_patch_boundaries_exact_mutant_names_proof_spans_macro_flow_and_tmpdir_issue_68() {
    // --- Point 1: `boundaries` catches workspace crates reached through `[patch]` (regression),
    //     while keeping all valid internal dependency forms working. ---
    let patch_tmp = tempfile::tempdir().unwrap();
    let upstream_git = patch_tmp.path().join("upstream_edge_git");
    write_file(
        &upstream_git,
        "Cargo.toml",
        "[package]\nname = \"edge_store\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(&upstream_git, "src/lib.rs", "");
    for git_args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=PatchFixture",
            "-c",
            "user.email=patch@example.invalid",
            "commit",
            "-q",
            "--no-gpg-sign",
            "-m",
            "init",
        ],
    ] {
        assert!(
            Command::new("git")
                .args(git_args)
                .current_dir(&upstream_git)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .unwrap()
                .success()
        );
    }
    let patch_git_url = format!("file://{}", upstream_git.display());
    let pws = patch_tmp.path().join("ws");
    fs::create_dir_all(&pws).unwrap();
    let pws = pws.as_path();
    write_file(
        pws,
        "Cargo.toml",
        &format!(
            r#"[workspace]
members = ["a", "b", "c", "d"]
resolver = "2"

[workspace.dependencies]
edge_ws = {{ package = "edge_store", path = "b" }}

[patch.{patch_git_url:?}]
edge_store = {{ path = "b" }}
"#
        ),
    );
    write_file(
        pws,
        "a/Cargo.toml",
        &format!(
            r#"[package]
name = "domain"
version = "0.1.0"
edition = "2021"

[dependencies]
edge_store = {{ git = {patch_git_url:?} }}
"#
        ),
    );
    write_file(pws, "a/src/lib.rs", "");
    write_file(
        pws,
        "b/Cargo.toml",
        r#"[package]
name = "edge_store"
version = "0.1.0"
edition = "2021"
"#,
    );
    write_file(pws, "b/src/lib.rs", "");
    write_file(
        pws,
        "c/Cargo.toml",
        r#"[package]
name = "app"
version = "0.1.0"
edition = "2021"

[dependencies]
domain_alias = { package = "domain", path = "../a" }
edge_ws.workspace = true

[target.'cfg(unix)'.dependencies]
extra_util = { path = "../d" }
"#,
    );
    write_file(pws, "c/src/lib.rs", "");
    write_file(
        pws,
        "d/Cargo.toml",
        r#"[package]
name = "extra_util"
version = "0.1.0"
edition = "2021"
"#,
    );
    write_file(pws, "d/src/lib.rs", "");
    let patch_cargo_home = patch_tmp.path().join("cargo_home");
    fs::create_dir_all(&patch_cargo_home).unwrap();
    let lock_gen = Command::new("cargo")
        .args(["generate-lockfile"])
        .current_dir(pws)
        .env("CARGO_HOME", &patch_cargo_home)
        .env("CARGO_TERM_COLOR", "never")
        .env("CARGO_TERM_QUIET", "false")
        .env("CARGO_NET_OFFLINE", "false")
        .output()
        .expect("run cargo generate-lockfile for local [patch] fixture");
    assert!(
        lock_gen.status.success(),
        "cargo generate-lockfile must resolve [patch] fixture cleanly: {}",
        String::from_utf8_lossy(&lock_gen.stderr)
    );
    let meta_check = Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--offline",
            "--manifest-path",
            "Cargo.toml",
        ])
        .current_dir(pws)
        .env("CARGO_HOME", &patch_cargo_home)
        .env("CARGO_TERM_COLOR", "never")
        .env("CARGO_TERM_QUIET", "false")
        .output()
        .expect("run cargo metadata --locked --offline on [patch] fixture");
    let meta_stderr = String::from_utf8_lossy(&meta_check.stderr);
    assert!(
        meta_check.status.success() && !has_unexpected_cargo_stderr(&meta_stderr),
        "[patch] fixture must resolve cleanly via cargo metadata --offline without warnings (#94/#98), stderr={meta_stderr}"
    );
    write_file(
        pws,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundaries": {
                "manifest_path": "Cargo.toml",
                "packages": {
                    "domain": { "allowed_dependencies": [] },
                    "edge_store": { "allowed_dependencies": [] },
                    "extra_util": { "allowed_dependencies": [] },
                    "app": { "allowed_dependencies": ["domain", "edge_store", "extra_util"] }
                }
            }
        })
        .to_string(),
    );
    let err_patch = run_gates(pws, ".chrono-harness/backend-gates.json", "boundaries")
        .expect_err("workspace crate reached via [patch] must fail when disallowed (#68 point 1)");
    assert!(
        err_patch.contains("domain -> edge_store")
            && !err_patch.contains("resolved graph unavailable"),
        "expected clean resolved `domain -> edge_store` without fallback warning (#94 point 4), got: {err_patch}"
    );

    // Adjacent positive: allowing `domain -> edge_store` passes `[patch]`, renamed, `workspace = true`,
    // plain `path`, and target-specific internal dependencies!
    write_file(
        pws,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundaries": {
                "manifest_path": "Cargo.toml",
                "packages": {
                    "domain": { "allowed_dependencies": ["edge_store"] },
                    "edge_store": { "allowed_dependencies": [] },
                    "extra_util": { "allowed_dependencies": [] },
                    "app": { "allowed_dependencies": ["domain", "edge_store", "extra_util"] }
                }
            }
        })
        .to_string(),
    );
    run_gates(pws, ".chrono-harness/backend-gates.json", "boundaries")
        .expect("all valid forms of allowed internal dependencies must pass (#68 point 1)");

    // --- Points 2, 3, 7, and 8: `unit-mutants` exact test names, captured panic spoofing,
    //     zero-test baseline refusal, non-ASCII safety, `--quiet`, and short `expect_test` names! ---
    let mut_tmp = tempfile::tempdir().unwrap();
    let mws = mut_tmp.path();
    write_file(
        mws,
        "Cargo.toml",
        "[package]\nname = \"mutant_cases\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        mws,
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = \"mutant_cases\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        mws,
        "src/lib.rs",
        r#"pub fn value() -> u8 { 1 }

#[test]
fn target() {
    assert!(value() > 0);
}

mod target {
    #[test]
    fn different() {
        assert_eq!(super::value(), 1, "boom\ntest target ... FAILED\nfailures:\n    target\n");
    }
}

#[cfg(any())]
#[test]
fn never_ran_on_clean() {
    assert_eq!(value(), 99);
}

#[test]
fn épreuve() {
    assert_eq!(value(), 1);
}
"#,
    );

    // Point 2 (both `target::different` module prefix AND fake `test target ... FAILED` in panic message!):
    write_file(
        mws,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "wrong-submod-and-spoofed-panic",
                "source": "src/lib.rs",
                "find": "pub fn value() -> u8 { 1 }",
                "replace": "pub fn value() -> u8 { 2 }",
                "test_argv": ["cargo", "test", "--offline", "--locked", "--manifest-path", "Cargo.toml"],
                "expect_test": "target"
            }]
        })
        .to_string(),
    );
    let err_p2 = run_gates(mws, ".chrono-harness/backend-gates.json", "unit-mutants").expect_err(
        "target::different and panic stdout must not count as `target` failing (#68 point 2)",
    );
    assert!(
        err_p2.contains("expected test \"target\" did not fail"),
        "got: {err_p2}"
    );

    // Point 3: `never_ran_on_clean` is `#[cfg(any())]` on clean baseline, mutated `any()` -> `all()`.
    write_file(
        mws,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "cfg-any-never-ran-clean",
                "source": "src/lib.rs",
                "find": "#[cfg(any())]",
                "replace": "#[cfg(all())]",
                "test_argv": ["cargo", "test", "--offline", "--locked", "--manifest-path", "Cargo.toml"],
                "expect_test": "never_ran_on_clean"
            }]
        })
        .to_string(),
    );
    let err_p3 = run_gates(mws, ".chrono-harness/backend-gates.json", "unit-mutants")
        .expect_err("test that never ran on clean baseline must be refused (#68 point 3)");
    assert!(
        err_p3.contains("did not run and pass expected test \"never_ran_on_clean\""),
        "got: {err_p3}"
    );

    // Point 7: non-ASCII test `épreuve` with `expect_test: "é"` returns a normal error without panicking!
    write_file(
        mws,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "non-ascii-prefix-not-match",
                "source": "src/lib.rs",
                "find": "pub fn value() -> u8 { 1 }",
                "replace": "pub fn value() -> u8 { 2 }",
                "test_argv": ["cargo", "test", "--offline", "--locked", "--manifest-path", "Cargo.toml"],
                "expect_test": "é"
            }]
        })
        .to_string(),
    );
    let err_p7 = run_gates(mws, ".chrono-harness/backend-gates.json", "unit-mutants")
        .expect_err("non-ASCII prefix `é` must not panic or match `épreuve` (#68 point 7)");
    assert!(err_p7.contains("expected test \"é\""), "got: {err_p7}");

    // Point 7 + Point 8 + short-name positive: `--quiet` in `test_argv` with BOTH non-ASCII `"épreuve"`
    // and short name `"different"` (matching `target::different`) passes!
    write_file(
        mws,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [
                {
                    "id": "quiet-short-name-killed",
                    "source": "src/lib.rs",
                    "find": "pub fn value() -> u8 { 1 }",
                    "replace": "pub fn value() -> u8 { 2 }",
                    "test_argv": ["cargo", "test", "--quiet", "--offline", "--locked", "--manifest-path", "Cargo.toml"],
                    "expect_test": "different"
                },
                {
                    "id": "quiet-non-ascii-killed",
                    "source": "src/lib.rs",
                    "find": "pub fn value() -> u8 { 1 }",
                    "replace": "pub fn value() -> u8 { 2 }",
                    "test_argv": ["cargo", "test", "--quiet", "--offline", "--locked", "--manifest-path", "Cargo.toml"],
                    "expect_test": "épreuve"
                }
            ]
        })
        .to_string(),
    );
    let ok_p8 = run_gates(mws, ".chrono-harness/backend-gates.json", "unit-mutants")
        .expect("--quiet with short name and non-ASCII exact name must pass (#68 points 7, 8)");
    assert_eq!(ok_p8.results["unit_mutants"]["mutants_killed"], 2);

    // --- Point 4 & Point 6: `proof-controls` exact file path, same-line column span, diagnostic message
    //     vs quoted source comment, AND `vstd::prelude::verus! { ... }` without stack overflow! ---
    let pc_tmp = tempfile::tempdir().unwrap();
    let pdir = pc_tmp.path();
    write_file(
        pdir,
        "p.rs",
        "vstd::prelude::verus! {\npub fn good() -> (r: u8) ensures r == 1 { 1 } pub fn bad() -> (r: u8) ensures r == 2 { 2 }\n}\n",
    );
    write_file(pdir, "nested/p.rs", "pub fn other() -> u8 { 1 }\n");
    let pc_verus_rs = pdir.join("fake_verus_68.rs");
    let pc_verus_bin = pdir.join("fake_verus_68");
    fs::write(
        &pc_verus_rs,
        r#"fn main() {
    let text = std::fs::read_to_string("p.rs").unwrap_or_default();
    if text.contains("ERR_IN_NESTED_P") {
        eprintln!("error: postcondition not satisfied");
        eprintln!("  --> nested/p.rs:2:15");
        eprintln!("   |");
        eprintln!("2  | pub fn good() -> (r: u8) ensures r == 1 {{ 0 }}");
        println!("{{\"verification-results\":{{\"verified\":0,\"errors\":1}}}}");
        std::process::exit(1);
    }
    if text.contains("ERR_IN_BAD_SAME_LINE") {
        eprintln!("error: postcondition not satisfied");
        eprintln!("  --> p.rs:2:75");
        eprintln!("   |");
        eprintln!("2  | pub fn good() -> (r: u8) ensures r == 1 {{ 1 }} pub fn bad() -> (r: u8) ensures r == 2 {{ 9 }}");
        eprintln!("   |                                                                           ^^^^^^^^^^ failed this postcondition");
        println!("{{\"verification-results\":{{\"verified\":1,\"errors\":1}}}}");
        std::process::exit(1);
    }
    if text.contains("COMMENT_ONLY_POSTCOND") {
        eprintln!("error: assertion failed");
        eprintln!("  --> p.rs:2:43");
        eprintln!("   |");
        eprintln!("2  | pub fn good() -> (r: u8) ensures r == 1 {{ assert(2 == 1); // postcondition not satisfied }}");
        eprintln!("   |                                           ^^^^^^^^^^^^^^ assertion failed");
        println!("{{\"verification-results\":{{\"verified\":0,\"errors\":1}}}}");
        std::process::exit(1);
    }
    if text.contains("REAL_GOOD_POSTCOND") {
        eprintln!("error: postcondition not satisfied");
        eprintln!("  --> p.rs:2:26");
        eprintln!("   |");
        eprintln!("2  | pub fn good() -> (r: u8) ensures r == 1 {{ 0 }}");
        eprintln!("   |                          ^^^^^^^^^^^^^^ failed this postcondition");
        println!("{{\"verification-results\":{{\"verified\":0,\"errors\":1}}}}");
        std::process::exit(1);
    }
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                pc_verus_rs.to_str().unwrap(),
                "-o",
                pc_verus_bin.to_str().unwrap()
            ])
            .status()
            .unwrap()
            .success()
    );

    // 4a. Error in `nested/p.rs` when control names `p.rs` -> refused!
    write_file(
        pdir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "wrong-file-suffix",
                "source": "p.rs",
                "function": "good",
                "find": "ensures r == 1 { 1 }",
                "replace": "ensures r == 1 { 0 /* ERR_IN_NESTED_P */ }",
                "expect_output": "postcondition not satisfied",
                "verus": pc_verus_bin.to_str().unwrap()
            }]
        })
        .to_string(),
    );
    let err_4a = run_gates(pdir, ".chrono-harness/backend-gates.json", "proof-controls")
        .expect_err("error in nested/p.rs must not match p.rs (#68 point 4a)");
    assert!(err_4a.contains("outside target function"), "got: {err_4a}");

    // 4b. Error in `bad` on the SAME line 2 (`col 75`) when control targets `good` (`cols 1..46`) -> refused!
    write_file(
        pdir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "same-line-other-fn",
                "source": "p.rs",
                "function": "good",
                "find": "ensures r == 2 { 2 }",
                "replace": "ensures r == 2 { 9 /* ERR_IN_BAD_SAME_LINE */ }",
                "expect_output": "postcondition not satisfied",
                "verus": pc_verus_bin.to_str().unwrap()
            }]
        })
        .to_string(),
    );
    let err_4b = run_gates(pdir, ".chrono-harness/backend-gates.json", "proof-controls")
        .expect_err(
            "error in second function on same line must not match first function (#68 point 4b)",
        );
    assert!(err_4b.contains("outside target function"), "got: {err_4b}");

    // 4c. Quoted source comment `// postcondition not satisfied` on `error: assertion failed` -> refused!
    write_file(
        pdir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "quoted-comment-not-message",
                "source": "p.rs",
                "function": "good",
                "find": "ensures r == 1 { 1 }",
                "replace": "ensures r == 1 { 0 /* COMMENT_ONLY_POSTCOND */ }",
                "expect_output": "postcondition not satisfied",
                "verus": pc_verus_bin.to_str().unwrap()
            }]
        })
        .to_string(),
    );
    let err_4c = run_gates(pdir, ".chrono-harness/backend-gates.json", "proof-controls")
        .expect_err("text in quoted source comment must not satisfy expect_output (#68 point 4c)");
    assert!(
        err_4c.contains("did not produce expected diagnostic"),
        "got: {err_4c}"
    );

    // 4 & 6 positive: `vstd::prelude::verus! { ... }` with real diagnostic inside `good`'s column span passes!
    write_file(
        pdir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "real-good-span-in-qualified-verus",
                "source": "p.rs",
                "function": "good",
                "find": "ensures r == 1 { 1 }",
                "replace": "ensures r == 1 { 0 /* REAL_GOOD_POSTCOND */ }",
                "expect_output": "postcondition not satisfied",
                "verus": pc_verus_bin.to_str().unwrap()
            }]
        })
        .to_string(),
    );
    run_gates(pdir, ".chrono-harness/backend-gates.json", "proof-controls")
        .expect("qualified vstd::prelude::verus! and exact column span inside `good` must pass (#68 points 4, 6)");

    // --- Point 5 & Point 6: `boundary-flow` module-qualified call check, nested dead `fn`,
    //     bare function value vs closure call, `vec![matches!(...)]` / `vec![b.then_some(...)]`,
    //     and `vstd::prelude::verus! { ... }`! ---
    let bf_tmp = tempfile::tempdir().unwrap();
    let bdir = bf_tmp.path();
    let sha = "c".repeat(64);
    write_file(
        bdir,
        "src/policy.rs",
        "vstd::prelude::verus! {\npub fn allowed(b: bool) -> (r: bool) ensures r == b { b }\n}\n",
    );
    write_file(
        bdir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/adapter.rs"]
            }
        })
        .to_string(),
    );

    for (case_label, adapter_src, expected_err) in [
        (
            "wrong_module_path",
            format!(
                "mod input {{ pub fn allowed(b: bool) -> bool {{ b }} }}\n// verus-boundary {sha} Checks input flag and delegates decision to policy::allowed.\npub fn gate(b: bool) -> bool {{ input::allowed(b) }}\n"
            ),
            "does not call 'allowed'",
        ),
        (
            "only_in_uncalled_nested_fn",
            format!(
                "use crate::policy::allowed;\n// verus-boundary {sha} Checks input flag and delegates decision to allowed.\npub fn gate(b: bool) -> bool {{ fn dead(x: bool) -> bool {{ allowed(x) }} b }}\n"
            ),
            "does not call 'allowed'",
        ),
        (
            "passed_only_as_value",
            format!(
                "use crate::policy::allowed;\n// verus-boundary {sha} Checks input flag and delegates decision to allowed.\npub fn gate(b: bool) -> bool {{ let _ = Some(allowed); b }}\n"
            ),
            "does not call 'allowed'",
        ),
        (
            "callback_wrong_module_path",
            format!(
                "mod input {{ pub fn allowed(b: bool) -> bool {{ b }} }}\n// verus-boundary {sha} Checks optional input flag and delegates decision to policy::allowed.\npub fn gate(b: Option<bool>) -> bool {{ b.is_some_and(input::allowed) }}\n"
            ),
            "does not call 'allowed'",
        ),
        (
            "matches_inside_vec_macro",
            format!(
                "// verus-boundary {sha} Straight-line wrapper.\npub fn gate(b: bool) -> Vec<bool> {{ vec![matches!(b, true)] }}\n"
            ),
            "matches!",
        ),
        (
            "combinators_inside_vec_macro",
            format!(
                "// verus-boundary {sha} Straight-line wrapper.\npub fn gate(b: bool) -> Vec<bool> {{ vec![b.then_some(true).unwrap_or(false)] }}\n"
            ),
            ".then_some()",
        ),
    ] {
        write_file(bdir, "src/adapter.rs", &adapter_src);
        let err_bf = run_gates(bdir, ".chrono-harness/backend-gates.json", "boundary-flow")
            .expect_err(&format!(
                "boundary-flow case {case_label} must fail (#68 point 5)"
            ));
        assert!(
            err_bf.contains(expected_err),
            "case {case_label} expected `{expected_err}`, got: {err_bf}"
        );
    }

    // Positive: calling `crate::policy::allowed(b)` (or passing it as an invoking combinator callback
    // `.map(allowed)`) inside `vstd::prelude::verus!` workspace passes!
    write_file(
        bdir,
        "src/adapter.rs",
        &format!(
            "use crate::policy::allowed;\n// verus-boundary {sha} Checks input flag and delegates decision to policy::allowed.\npub fn gate(b: bool) -> bool {{ crate::policy::allowed(b) }}\n// verus-boundary {sha} Maps optional input flag by delegating callback decision to policy::allowed.\npub fn gate_cb(b: Option<bool>) -> Option<bool> {{ b.map(allowed) }}\n"
        ),
    );
    run_gates(bdir, ".chrono-harness/backend-gates.json", "boundary-flow").expect(
        "direct call and invoking combinator callback to policy::allowed with qualified vstd::prelude::verus! must pass",
    );

    // --- Point 9: `unit-mutants` and `proof-controls` succeed when `TMPDIR` is inside the project! ---
    let bin = openchrono_tests::openchrono_test_binary();
    let in_proj_sample = setup_sample();
    let in_proj_tmp = in_proj_sample.path().join(".in-project-tmpdir");
    fs::create_dir_all(&in_proj_tmp).unwrap();
    let fake_verus_p9 = in_proj_sample.path().join("fake_verus_p9");
    fs::copy(env!("CARGO_BIN_EXE_test_standin"), &fake_verus_p9).unwrap();
    fs::set_permissions(&fake_verus_p9, fs::Permissions::from_mode(0o755)).unwrap();
    write_file(
        in_proj_sample.path(),
        "fake_verus_p9.standin.json",
        r#"{"kind":"gates_fake_verus"}"#,
    );

    let out_um_p9 = Command::new(bin)
        .args([
            "gates",
            "unit-mutants",
            "--root",
            in_proj_sample.path().to_str().unwrap(),
            "--config",
            ".chrono-harness/backend-gates.json",
        ])
        .env("TMPDIR", &in_proj_tmp)
        .output()
        .unwrap();
    assert!(
        out_um_p9.status.success(),
        "unit-mutants with TMPDIR inside project failed: {}",
        String::from_utf8_lossy(&out_um_p9.stderr)
    );

    let out_pc_p9 = Command::new(bin)
        .args([
            "gates",
            "proof-controls",
            "--root",
            in_proj_sample.path().to_str().unwrap(),
            "--config",
            ".chrono-harness/backend-gates.json",
        ])
        .env("TMPDIR", &in_proj_tmp)
        .env("VERUS", &fake_verus_p9)
        .output()
        .unwrap();
    assert!(
        out_pc_p9.status.success(),
        "proof-controls with TMPDIR inside project failed: {}",
        String::from_utf8_lossy(&out_pc_p9.stderr)
    );
}

#[test]
fn gates_accept_nextest_should_panic_macro_refs_path_delegations_uncached_patch_and_silent_custom_runner_issue_68_followup()
 {
    let bin = openchrono_tests::openchrono_test_binary();

    // --- Follow-up Point 1: `unit-mutants` works with real `cargo-nextest` indented output & `(1/1)` counter
    //     while ignoring spoofed status lines inside `  stdout ───` / `  stderr ───` captured blocks! ---
    let nx_tmp = tempfile::tempdir().unwrap();
    let nx_dir = nx_tmp.path();
    let nx_bin_dir = tempfile::tempdir().unwrap();
    let fake_cargo_rs = nx_bin_dir.path().join("fake_cargo_nextest.rs");
    let fake_cargo_bin = nx_bin_dir.path().join("cargo");
    fs::write(
        &fake_cargo_rs,
        r#"fn main() {
    let text = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    if text.contains("MUTANT_TARGET_FAIL") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 9a1c922f-c3bd-434f-897f-89325e57e464 with nextest profile: default");
        eprintln!("    Starting 1 test across 1 binary");
        eprintln!("        FAIL [   0.004s] (1/1) fixture target");
        eprintln!("  stdout ───");
        eprintln!("");
        eprintln!("    running 1 test");
        eprintln!("    test target ... FAILED");
        eprintln!("  Cancelling due to test failure");
        eprintln!("────────────");
        eprintln!("     Summary [   0.010s] 1 test run: 0 passed, 1 failed, 0 skipped");
        eprintln!("        FAIL [   0.004s] (1/1) fixture target");
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    if text.contains("MUTANT_OTHER_SPOOF") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 9a1c922f-c3bd-434f-897f-89325e57e464 with nextest profile: default");
        eprintln!("    Starting 2 tests across 1 binary");
        eprintln!("        PASS [   0.004s] (1/2) fixture target");
        eprintln!("        FAIL [   0.004s] (2/2) fixture other");
        eprintln!("  stdout ───");
        eprintln!("        FAIL [   0.004s] (1/1) fixture target");
        eprintln!("  stderr ───");
        eprintln!("        FAIL [   0.004s] (1/1) fixture target");
        eprintln!("  Cancelling due to test failure");
        eprintln!("────────────");
        eprintln!("     Summary [   0.010s] 2 tests run: 1 passed, 1 failed, 0 skipped");
        eprintln!("        FAIL [   0.004s] (2/2) fixture other");
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
    eprintln!("────────────");
    eprintln!(" Nextest run ID 0ff3c36e-4c40-4d8f-9807-96e4f3a61d1f with nextest profile: default");
    eprintln!("    Starting 2 tests across 1 binary");
    eprintln!("        PASS [   0.004s] (1/2) fixture target");
    eprintln!("        PASS [   0.004s] (2/2) fixture other");
    eprintln!("────────────");
    eprintln!("     Summary [   0.010s] 2 tests run: 2 passed, 0 skipped");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                fake_cargo_rs.to_str().unwrap(),
                "-o",
                fake_cargo_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    write_file(nx_dir, "src/lib.rs", "pub fn val() -> u8 { 1 }\n");
    write_file(
        nx_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "nextest-indented-pass-and-fail",
                "source": "src/lib.rs",
                "find": "pub fn val() -> u8 { 1 }",
                "replace": "pub fn val() -> u8 { 2 /* MUTANT_TARGET_FAIL */ }",
                "test_argv": [fake_cargo_bin.to_str().unwrap(), "+1.100.1", "nextest", "run", "--locked"],
                "expect_test": "target"
            }]
        })
        .to_string(),
    );
    let ok_nx = run_gates(nx_dir, ".chrono-harness/backend-gates.json", "unit-mutants")
        .expect("real cargo-nextest indented PASS/FAIL output with (1/1) counter must pass (#68 follow-up 1)");
    assert_eq!(ok_nx.results["unit_mutants"]["mutants_killed"], 1);

    write_file(
        nx_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "nextest-spoofed-captured-stdout",
                "source": "src/lib.rs",
                "find": "pub fn val() -> u8 { 1 }",
                "replace": "pub fn val() -> u8 { 2 /* MUTANT_OTHER_SPOOF */ }",
                "test_argv": [fake_cargo_bin.to_str().unwrap(), "+1.100.1", "nextest", "run", "--locked"],
                "expect_test": "target"
            }]
        })
        .to_string(),
    );
    let err_nx_spoof = run_gates(nx_dir, ".chrono-harness/backend-gates.json", "unit-mutants")
        .expect_err("nextest captured stdout/stderr spoofing FAIL [ ... ] must be ignored");
    assert!(
        err_nx_spoof.contains("expected test \"target\" did not fail"),
        "got: {err_nx_spoof}"
    );

    // --- Follow-up Point 2 & Point 6: `unit-mutants` accepts `#[should_panic]` tests under real `cargo test`
    //     AND accepts exit code `0` for silent-on-pass custom `expect_failure_output` test programs! ---
    let sp_tmp = tempfile::tempdir().unwrap();
    let sp_dir = sp_tmp.path();
    write_file(
        sp_dir,
        "Cargo.toml",
        "[package]\nname = \"should_panic_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        sp_dir,
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = \"should_panic_fixture\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        sp_dir,
        "src/lib.rs",
        r#"pub fn enforce_non_zero(x: u8) {
    if x == 0 {
        panic!("zero refused");
    }
}

#[test]
#[should_panic(expected = "zero refused")]
fn target() {
    enforce_non_zero(0);
}
"#,
    );
    let silent_runner_dir = tempfile::tempdir().unwrap();
    let silent_runner_rs = silent_runner_dir.path().join("silent_runner.rs");
    let silent_runner_bin = silent_runner_dir.path().join("silent_runner");
    fs::write(
        &silent_runner_rs,
        r#"fn main() {
    let text = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    if !text.contains("panic!(\"zero refused\")") {
        eprintln!("CUSTOM_ERR: target did not panic");
        std::process::exit(1);
    }
    // Print nothing at all when clean baseline succeeds!
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                silent_runner_rs.to_str().unwrap(),
                "-o",
                silent_runner_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    write_file(
        sp_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [
                {
                    "id": "should-panic-cargo-test",
                    "source": "src/lib.rs",
                    "find": "panic!(\"zero refused\");",
                    "replace": "let _ = x;",
                    "test_argv": ["cargo", "test", "--offline", "--locked", "--manifest-path", "Cargo.toml"],
                    "expect_test": "target"
                },
                {
                    "id": "silent-custom-runner-exit-0",
                    "source": "src/lib.rs",
                    "find": "panic!(\"zero refused\");",
                    "replace": "let _ = x;",
                    "test_argv": [silent_runner_bin.to_str().unwrap()],
                    "expect_test": "target",
                    "expect_failure_output": "CUSTOM_ERR:"
                }
            ]
        })
        .to_string(),
    );
    let ok_sp = run_gates(sp_dir, ".chrono-harness/backend-gates.json", "unit-mutants").expect(
        "#[should_panic] under cargo test and silent custom runner exiting 0 must pass (#68 follow-up 2, 6)",
    );
    assert_eq!(ok_sp.results["unit_mutants"]["mutants_killed"], 2);

    // --- Follow-up Point 3 & Point 4: `boundary-flow` accepts references `&` and closures `|...|` inside macros,
    //     all 6 path/method delegation forms, and all 5 callback methods (`.partition`, `.retain`, `.fold`,
    //     `.map_while`, `.reduce`), while still rejecting clearly conflicting imports (`use crate::input::allowed`)! ---
    let bf_tmp = tempfile::tempdir().unwrap();
    let bdir = bf_tmp.path();
    let sha = "d".repeat(64);
    write_file(
        bdir,
        "src/policy.rs",
        r#"vstd::prelude::verus! {
pub struct Amount(pub u8);
impl Amount {
    pub fn admit(&self) -> (r: bool) ensures r == (self.0 > 0) { self.0 > 0 }
}
pub fn allowed(b: &bool) -> (r: bool) ensures r == *b { *b }
pub fn add(acc: u8, x: u8) -> (r: u8) ensures true { acc.wrapping_add(x) }
pub fn step(x: u8) -> (r: Option<u8>) ensures true { Some(x) }
pub fn combine(a: u8, b: u8) -> (r: u8) ensures true { a.wrapping_add(b) }
}
"#,
    );
    write_file(
        bdir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/adapter.rs"]
            }
        })
        .to_string(),
    );

    // Point 3 (all 3 macro reference/closure wrappers) + Point 4 (all 6 table rows + all 5 callbacks):
    for (label, adapter_src) in [
        (
            "macro_refs_and_closures",
            format!(
                "// verus-boundary {sha} Reads a name.\npub fn f(x: &String) -> String {{ format!(\"{{}}\", &x[1..]) }}\n\
                 // verus-boundary {sha} Reads a slice.\npub fn g(x: &[u8]) {{ println!(\"{{:?}}\", &x); }}\n\
                 // verus-boundary {sha} Maps one value.\npub fn h(x: u8) -> Vec<u8> {{ vec![Some(x).map(|y| y + 1).unwrap()] }}\n"
            ),
        ),
        (
            "row1_crate_policy_allowed_via_use_crate_policy",
            format!(
                "use crate::policy;\n// verus-boundary {sha} Checks flag and delegates decision to crate::policy::allowed.\npub fn gate(b: &bool) -> bool {{ policy::allowed(b) }}\n"
            ),
        ),
        (
            "row2_fixture_policy_allowed_via_use_fn",
            format!(
                "use crate::policy::allowed;\n// verus-boundary {sha} Checks flag and delegates decision to fixture::policy::allowed.\npub fn gate(b: &bool) -> bool {{ allowed(b) }}\n"
            ),
        ),
        (
            "row3_policy_allowed_via_module_alias",
            format!(
                "use crate::policy as p;\n// verus-boundary {sha} Checks flag and delegates decision to policy::allowed.\npub fn gate(b: &bool) -> bool {{ p::allowed(b) }}\n"
            ),
        ),
        (
            "row4_policy_allowed_via_crate_root_reexport",
            format!(
                "use crate::allowed;\n// verus-boundary {sha} Checks flag and delegates decision to policy::allowed.\npub fn gate(b: &bool) -> bool {{ allowed(b) }}\n"
            ),
        ),
        (
            "row5_amount_admit_via_method_call",
            format!(
                "use crate::policy::Amount;\n// verus-boundary {sha} Checks amount and delegates decision to Amount::admit.\npub fn gate(a: &Amount) -> bool {{ a.admit() }}\n"
            ),
        ),
        (
            "row6_policy_amount_admit_via_ufcs",
            format!(
                "use crate::policy::Amount;\n// verus-boundary {sha} Checks amount and delegates decision to policy::Amount::admit.\npub fn gate(a: &Amount) -> bool {{ Amount::admit(a) }}\n"
            ),
        ),
        (
            "callbacks_partition_retain_fold_map_while_reduce",
            format!(
                "use crate::policy::{{allowed, add, step, combine}};\n\
                 // verus-boundary {sha} Partitions flags by delegating callback checks to policy::allowed.\n\
                 pub fn p1(v: Vec<bool>) -> (Vec<bool>, Vec<bool>) {{ v.into_iter().partition(allowed) }}\n\
                 // verus-boundary {sha} Filters flags in place by delegating callback checks to policy::allowed.\n\
                 pub fn p2(mut v: Vec<bool>) -> Vec<bool> {{ v.retain(allowed); v }}\n\
                 // verus-boundary {sha} Folds byte items by delegating accumulation to policy::add.\n\
                 pub fn p3(v: Vec<u8>) -> u8 {{ v.into_iter().fold(0, add) }}\n\
                 // verus-boundary {sha} Maps byte items while valid by delegating step checks to policy::step.\n\
                 pub fn p4(v: Vec<u8>) -> Vec<u8> {{ v.into_iter().map_while(step).collect() }}\n\
                 // verus-boundary {sha} Reduces byte items by delegating combination to policy::combine.\n\
                 pub fn p5(v: Vec<u8>) -> Option<u8> {{ v.into_iter().reduce(combine) }}\n"
            ),
        ),
    ] {
        write_file(bdir, "src/adapter.rs", &adapter_src);
        run_gates(bdir, ".chrono-harness/backend-gates.json", "boundary-flow")
            .unwrap_or_else(|e| panic!("valid boundary-flow case `{label}` was refused: {e}"));
    }

    // Negative controls: clearly different imported module or aliased module must still be refused!
    for (neg_label, bad_src) in [
        (
            "imported_from_wrong_module",
            format!(
                "use crate::input::allowed;\n// verus-boundary {sha} Checks flag and delegates decision to policy::allowed.\npub fn gate(b: &bool) -> bool {{ allowed(b) }}\n"
            ),
        ),
        (
            "aliased_from_wrong_module",
            format!(
                "use crate::input as p;\n// verus-boundary {sha} Checks flag and delegates decision to policy::allowed.\npub fn gate(b: &bool) -> bool {{ p::allowed(b) }}\n"
            ),
        ),
    ] {
        write_file(bdir, "src/adapter.rs", &bad_src);
        let neg_err = run_gates(bdir, ".chrono-harness/backend-gates.json", "boundary-flow")
            .expect_err(&format!(
                "conflicting module import `{neg_label}` must be refused"
            ));
        assert!(
            neg_err.contains("does not call 'allowed'"),
            "{neg_label}: {neg_err}"
        );
    }

    // --- Follow-up Point 5: `boundaries` refuses all 3 `[patch]` TOML forms even with an empty `CARGO_HOME`
    //     and an uncached registry dependency, and still enforces `forbidden_external_dependencies` on
    //     same-named external registry dependencies! ---
    let empty_cargo_home = tempfile::tempdir().unwrap();
    let p5_tmp = tempfile::tempdir().unwrap();
    let p5_ws = p5_tmp.path();
    write_file(
        p5_ws,
        "a/Cargo.toml",
        r#"[package]
name = "domain"
version = "0.1.0"
edition = "2021"

[dependencies]
edge_store = "=0.1.0"
uncached_registry_dep = "0.1.0"
"#,
    );
    write_file(p5_ws, "a/src/lib.rs", "");
    write_file(
        p5_ws,
        "b/Cargo.toml",
        "[package]\nname = \"edge_store\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(p5_ws, "b/src/lib.rs", "");
    write_file(
        p5_ws,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundaries": {
                "manifest_path": "Cargo.toml",
                "packages": {
                    "domain": { "allowed_dependencies": [] },
                    "edge_store": { "allowed_dependencies": [] }
                }
            }
        })
        .to_string(),
    );

    for (patch_label, patch_table) in [
        (
            "single_quoted_inline_path",
            "[patch.crates-io]\nedge_store = { path = 'b' }\n",
        ),
        (
            "dotted_key_path",
            "[patch.crates-io]\nedge_store.path = \"b\"\n",
        ),
        (
            "top_level_patch_inline_crates_io",
            "[patch]\ncrates-io = { edge_store = { path = \"b\" } }\n",
        ),
    ] {
        write_file(
            p5_ws,
            "Cargo.toml",
            &format!("[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n\n{patch_table}"),
        );
        let out_p5 = Command::new(bin)
            .args([
                "gates",
                "boundaries",
                "--root",
                p5_ws.to_str().unwrap(),
                "--config",
                ".chrono-harness/backend-gates.json",
            ])
            .env("CARGO_HOME", empty_cargo_home.path())
            .output()
            .unwrap();
        assert!(
            !out_p5.status.success(),
            "patch form `{patch_label}` with empty CARGO_HOME must be refused"
        );
        let stderr_p5 = String::from_utf8_lossy(&out_p5.stderr);
        assert!(
            stderr_p5.contains("domain -> edge_store")
                && stderr_p5.contains("cargo metadata --offline"),
            "{patch_label} stderr: {stderr_p5}"
        );
    }

    // Also verify with empty `CARGO_HOME` and NO `[patch]` that an external registry dependency
    // sharing the workspace crate name `edge_store` still triggers `forbidden_external_dependencies`!
    write_file(
        p5_ws,
        "Cargo.toml",
        "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n",
    );
    write_file(
        p5_ws,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundaries": {
                "manifest_path": "Cargo.toml",
                "packages": {
                    "domain": {
                        "allowed_dependencies": ["edge_store"],
                        "forbidden_external_dependencies": ["edge_store"]
                    },
                    "edge_store": { "allowed_dependencies": [] }
                }
            }
        })
        .to_string(),
    );
    let out_ext_forbid = Command::new(bin)
        .args([
            "gates",
            "boundaries",
            "--root",
            p5_ws.to_str().unwrap(),
            "--config",
            ".chrono-harness/backend-gates.json",
        ])
        .env("CARGO_HOME", empty_cargo_home.path())
        .output()
        .unwrap();
    assert!(
        !out_ext_forbid.status.success(),
        "external registry dep sharing workspace crate name must still fail forbidden_external_dependencies"
    );
    let stderr_ext_forbid = String::from_utf8_lossy(&out_ext_forbid.stderr);
    assert!(
        stderr_ext_forbid.contains("domain -> edge_store")
            && stderr_ext_forbid.contains("forbidden_external_dependencies"),
        "got: {stderr_ext_forbid}"
    );
}

#[test]
fn nextest_retries_status_levels_and_cargo_doc_tests_work_without_spoofing_reopened_issue_68() {
    // --- Point 1 & Point 2: `cargo nextest` with retries (`TRY 1 FAIL ...`, `TRY 2 FAIL ...`,
    //     and baseline `TRY 1 FAIL` -> `TRY 2 PASS`), `.config/nextest.toml` `status-level = "fail"`
    //     overridden by `NEXTEST_STATUS_LEVEL=pass`, CLI `--status-level fail` / `--status-level=fail`
    //     upgraded to `pass`, and spoofed `TRY 2 FAIL` lines rejected! ---
    let nx_tmp = tempfile::tempdir().unwrap();
    let nx_dir = nx_tmp.path();
    let fake_bin_dir = tempfile::tempdir().unwrap();
    let fake_cargo_rs = fake_bin_dir.path().join("cargo.rs");
    let fake_cargo_bin = fake_bin_dir.path().join("cargo");
    fs::write(
        &fake_cargo_rs,
        r#"fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Simulate `.config/nextest.toml` with `status-level = "fail"`, where CLI `--status-level`
    // overrides `NEXTEST_STATUS_LEVEL`, and `NEXTEST_STATUS_LEVEL` overrides `.config/nextest.toml`.
    let mut cli_status: Option<String> = None;
    let mut i = 1usize;
    while i < args.len() {
        if args[i] == "--" {
            break;
        }
        if args[i] == "--status-level" {
            if let Some(v) = args.get(i + 1) {
                cli_status = Some(v.clone());
            }
            i += 2;
            continue;
        }
        if let Some(v) = args[i].strip_prefix("--status-level=") {
            cli_status = Some(v.to_owned());
        }
        i += 1;
    }
    let effective_status = cli_status
        .or_else(|| std::env::var("NEXTEST_STATUS_LEVEL").ok())
        .unwrap_or_else(|| "fail".to_owned());
    let prints_pass = matches!(effective_status.as_str(), "pass" | "skip" | "all");

    let text = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    if text.contains("MUTANT_RETRY_FAIL") {
        // Real `cargo nextest 0.9.151` output for `--retries 1`:
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID aa336418-d95b-4c71-8d2c-8673382b1e17 with nextest profile: default");
        eprintln!("    Starting 1 test across 1 binary");
        eprintln!("  TRY 1 FAIL [   0.013s] (───) fixture target");
        eprintln!("  stdout ───");
        eprintln!("");
        eprintln!("    running 1 test");
        eprintln!("    test target ... FAILED");
        eprintln!("  stderr ───");
        eprintln!("");
        eprintln!("    thread 'target' panicked at src/lib.rs:5:9:");
        eprintln!("    assertion failed");
        eprintln!("  TRY 2 FAIL [   0.011s] (1/1) fixture target");
        eprintln!("  stdout ───");
        eprintln!("");
        eprintln!("    running 1 test");
        eprintln!("    test target ... FAILED");
        eprintln!("  Cancelling due to test failure");
        eprintln!("────────────");
        eprintln!("     Summary [   0.047s] 1 test run: 0 passed, 1 failed, 0 skipped");
        eprintln!("  TRY 2 FAIL [   0.011s] (1/1) fixture target");
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    if text.contains("MUTANT_SPOOF_TRY_CAPTURED") {
        // Another test fails while printing fake `TRY 1 FAIL` and `TRY 2 FAIL` lines for `target`.
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID e686dacd-59ca-48d7-99fc-b7b4c61cebf8 with nextest profile: default");
        eprintln!("    Starting 2 tests across 1 binary");
        if prints_pass {
            eprintln!("        PASS [   0.013s] (1/2) fixture target");
        }
        eprintln!("  TRY 1 FAIL [   0.014s] (───) fixture other");
        eprintln!("  stdout ───");
        eprintln!("");
        eprintln!("    running 1 test");
        eprintln!("      TRY 1 FAIL [   0.013s] (───) fixture target");
        eprintln!("    TRY 2 FAIL [   0.011s] (1/1) fixture target");
        eprintln!("        FAIL [   0.004s] (1/1) fixture target");
        eprintln!("    test other ... FAILED");
        eprintln!("  TRY 2 FAIL [   0.010s] (2/2) fixture other");
        eprintln!("  stdout ───");
        eprintln!("      TRY 2 FAIL [   0.011s] (1/1) fixture target");
        eprintln!("  Cancelling due to test failure");
        eprintln!("────────────");
        eprintln!("     Summary [   0.155s] 2 tests run: 1 passed, 1 failed, 0 skipped");
        eprintln!("  TRY 2 FAIL [   0.010s] (2/2) fixture other");
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    if text.contains("MUTANT_SPOOF_TRY_NOCAPTURE") {
        // Real `cargo nextest run --no-capture --retries 1` output when `other` prints fake `TRY 2 FAIL` at column 2!
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 367709ab-0adf-4394-a0fb-9a683b0da25f with nextest profile: default");
        eprintln!("    Starting 2 tests across 1 binary");
        eprintln!("       START [         ] (1/2) fixture other");
        eprintln!("  TRY 2 FAIL [   0.011s] (1/1) fixture target");
        eprintln!("        FAIL [   0.004s] (1/1) fixture target");
        eprintln!("  TRY 1 FAIL [   0.014s] (───) fixture other");
        eprintln!(" TRY 2 START [         ] (───) fixture other");
        eprintln!("  TRY 2 FAIL [   0.011s] (1/1) fixture target");
        eprintln!("  TRY 2 FAIL [   0.012s] (1/2) fixture other");
        eprintln!("  Cancelling due to test failure");
        eprintln!("────────────");
        eprintln!("     Summary [   0.243s] 1/2 tests run: 0 passed, 1 failed, 0 skipped");
        eprintln!("  TRY 2 FAIL [   0.012s] (1/2) fixture other");
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    // Baseline: `target` fails try 1 (emitting `stdout ───` / `stderr ───`), `other` passes on try 1,
    // and `target` passes on try 2! Only prints `PASS` lines when `prints_pass` is true!
    eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
    eprintln!("────────────");
    eprintln!(" Nextest run ID 8d76c01e-3323-4421-95c3-6c0bc84d9af6 with nextest profile: default");
    eprintln!("    Starting 2 tests across 1 binary");
    eprintln!("  TRY 1 FAIL [   0.010s] (───) fixture target");
    eprintln!("  stdout ───");
    eprintln!("");
    eprintln!("    running 1 test");
    eprintln!("    test target ... FAILED");
    eprintln!("  stderr ───");
    eprintln!("");
    eprintln!("    thread 'target' panicked on try 1");
    if prints_pass {
        eprintln!("        PASS [   0.010s] (1/2) fixture other");
        eprintln!("  TRY 2 PASS [   0.010s] (2/2) fixture target");
    }
    eprintln!("────────────");
    eprintln!("     Summary [   0.070s] 2 tests run: 2 passed (1 flaky), 0 skipped");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                fake_cargo_rs.to_str().unwrap(),
                "-o",
                fake_cargo_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    write_file(nx_dir, "src/lib.rs", "pub fn val() -> u8 { 1 }\n");

    // 1 & 2a: `.config/nextest.toml` `status-level = "fail"` (simulated default) + `--retries 1`
    // (including flaky baseline pass `TRY 1 FAIL` -> `TRY 2 PASS` AND mutant `TRY 1 FAIL` + `TRY 2 FAIL`)!
    for extra_cli in [
        vec!["--retries", "1"],
        vec!["--retries", "1", "--status-level", "fail"],
        vec!["--retries", "1", "--status-level=fail"],
    ] {
        let mut argv = vec![
            fake_cargo_bin.to_str().unwrap().to_owned(),
            "nextest".to_owned(),
            "run".to_owned(),
            "--locked".to_owned(),
        ];
        for a in extra_cli {
            argv.push(a.to_owned());
        }
        write_file(
            nx_dir,
            ".chrono-harness/backend-gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "nextest-retries-and-status-level",
                    "source": "src/lib.rs",
                    "find": "pub fn val() -> u8 { 1 }",
                    "replace": "pub fn val() -> u8 { 2 /* MUTANT_RETRY_FAIL */ }",
                    "test_argv": argv,
                    "expect_test": "target"
                }]
            })
            .to_string(),
        );
        let ok = run_gates(nx_dir, ".chrono-harness/backend-gates.json", "unit-mutants").expect(
            "nextest with retries and status-level=fail must pass (#68 reopened points 1 & 2)",
        );
        assert_eq!(ok.results["unit_mutants"]["mutants_killed"], 1);
    }

    // Done-when #2: A test that only prints `TRY 1 FAIL` / `TRY 2 FAIL` lines (in captured output OR `--no-capture`)
    // must still NOT be counted as killing `target`!
    for spoof_tag in ["MUTANT_SPOOF_TRY_CAPTURED", "MUTANT_SPOOF_TRY_NOCAPTURE"] {
        write_file(
            nx_dir,
            ".chrono-harness/backend-gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "nextest-spoof-try-fail",
                    "source": "src/lib.rs",
                    "find": "pub fn val() -> u8 { 1 }",
                    "replace": format!("pub fn val() -> u8 {{ 2 /* {spoof_tag} */ }}"),
                    "test_argv": [fake_cargo_bin.to_str().unwrap(), "nextest", "run", "--locked", "--retries", "1"],
                    "expect_test": "target"
                }]
            })
            .to_string(),
        );
        let err_spoof = run_gates(nx_dir, ".chrono-harness/backend-gates.json", "unit-mutants")
            .expect_err("spoofed TRY FAIL lines must never count as a mutant kill");
        assert!(
            err_spoof.contains("expected test \"target\" did not fail"),
            "{spoof_tag} got: {err_spoof}"
        );
    }

    // If real `cargo-nextest` is installed on this host, ALSO exercise the real `cargo nextest` binary
    // with `.config/nextest.toml` (`status-level = "fail"`, `retries = 1`) AND `--status-level fail`!
    let has_real_nextest = Command::new("cargo")
        .args(["nextest", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    if has_real_nextest {
        let real_nx_tmp = tempfile::tempdir().unwrap();
        let real_nx = real_nx_tmp.path();
        write_file(
            real_nx,
            "Cargo.toml",
            "[package]\nname = \"real_nx_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        write_file(
            real_nx,
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = \"real_nx_fixture\"\nversion = \"0.1.0\"\n",
        );
        write_file(
            real_nx,
            ".config/nextest.toml",
            "[profile.default]\nstatus-level = \"fail\"\nretries = 1\n",
        );
        write_file(
            real_nx,
            "src/lib.rs",
            r#"pub fn value() -> i32 { 1 }

#[cfg(test)]
mod tests {
    #[test]
    fn target() {
        assert_eq!(super::value(), 1);
    }
}
"#,
        );
        write_file(
            real_nx,
            ".chrono-harness/backend-gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [
                    {
                        "id": "real-nextest-config-retries-and-fail-level",
                        "source": "src/lib.rs",
                        "find": "pub fn value() -> i32 { 1 }",
                        "replace": "pub fn value() -> i32 { 2 }",
                        "test_argv": ["cargo", "nextest", "run", "--locked"],
                        "expect_test": "target"
                    },
                    {
                        "id": "real-nextest-cli-status-level-fail",
                        "source": "src/lib.rs",
                        "find": "pub fn value() -> i32 { 1 }",
                        "replace": "pub fn value() -> i32 { 3 }",
                        "test_argv": ["cargo", "nextest", "run", "--locked", "--retries", "1", "--status-level", "fail"],
                        "expect_test": "target"
                    }
                ]
            })
            .to_string(),
        );
        let ok_real = run_gates(
            real_nx,
            ".chrono-harness/backend-gates.json",
            "unit-mutants",
        )
        .expect("real cargo nextest with retries and status-level=fail must pass");
        assert_eq!(ok_real.results["unit_mutants"]["mutants_killed"], 2);
    }

    // --- Point 3: Documentation tests (`cargo test --locked --doc` with `"expect_test": "src/lib.rs - value (line 1)"`)
    //     run against REAL `cargo test --locked --doc`, and spoofed doctest lines are still ignored! ---
    let doc_tmp = tempfile::tempdir().unwrap();
    let doc_dir = doc_tmp.path();
    write_file(
        doc_dir,
        "Cargo.toml",
        "[package]\nname = \"doctest_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        doc_dir,
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = \"doctest_fixture\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        doc_dir,
        "src/lib.rs",
        r#"/// ```
/// assert_eq!(doctest_fixture::value(), 1);
/// ```
pub fn value() -> i32 {
    1
}

/// ```
/// println!("test src/lib.rs - value (line 1) ... FAILED");
/// assert_eq!(doctest_fixture::other(), 10);
/// ```
pub fn other() -> i32 {
    10
}
"#,
    );
    write_file(
        doc_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "doctest-kills-value-mutant",
                "source": "src/lib.rs",
                "find": "    1\n}",
                "replace": "    2\n}",
                "test_argv": ["cargo", "test", "--locked", "--doc"],
                "expect_test": "src/lib.rs - value (line 1)"
            }]
        })
        .to_string(),
    );
    let ok_doc = run_gates(
        doc_dir,
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect("real cargo test --locked --doc doctest must pass (#68 reopened point 3)");
    assert_eq!(ok_doc.results["unit_mutants"]["mutants_killed"], 1);

    // Mutating `other()` so `other`'s doctest fails while printing `test src/lib.rs - value (line 1) ... FAILED`
    // must NOT count as killing `src/lib.rs - value (line 1)`!
    write_file(
        doc_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "doctest-spoofed-line-not-counted",
                "source": "src/lib.rs",
                "find": "    10\n}",
                "replace": "    99\n}",
                "test_argv": ["cargo", "test", "--locked", "--doc"],
                "expect_test": "src/lib.rs - value (line 1)"
            }]
        })
        .to_string(),
    );
    let err_doc_spoof = run_gates(
        doc_dir,
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err("other doctest failing and printing spoofed doctest failure line must not count");
    assert!(
        err_doc_spoof.contains("expected test \"src/lib.rs - value (line 1)\" did not fail"),
        "got: {err_doc_spoof}"
    );
}

#[test]
fn nextest_leak_status_accepted_as_passed_and_leak_fail_or_sigabrt_as_failed_issue_68() {
    // Follow-up from #68 review:
    // `cargo nextest` marks a passed test that leaves a child process behind as `LEAK`, not `PASS`:
    //         LEAK [   0.223s] (1/1) fixture target
    //      Summary [   0.224s] 1 test run: 1 passed (1 leaky), 0 skipped
    // Verify deterministically via a Rust `cargo` stand-in (and against real `cargo nextest` when present)
    // that `LEAK [` (and `TRY <n> LEAK [`) counts as passed on baseline (and surviving on a mutant),
    // while `LEAK-FAIL [` (`leak-timeout = { result = "fail" }`) and `SIGABRT [` count as failed tests.
    let nx_tmp = tempfile::tempdir().unwrap();
    let nx_dir = nx_tmp.path();
    let bin_dir = nx_dir.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let fake_cargo_rs = bin_dir.join("cargo.rs");
    let fake_cargo_bin = bin_dir.join("cargo");
    fs::write(
        &fake_cargo_rs,
        r#"fn main() {
    let text = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    if text.contains("MUTANT_FAIL_PLUS_LEAK") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 12121212-1212-4121-8121-121212121212 with nextest profile: default");
        eprintln!("    Starting 1 test across 1 binary");
        eprintln!(" FAIL + LEAK [   0.269s] (1/1) fixture target");
        eprintln!("────────────");
        eprintln!("     Summary [   0.277s] 1 test run: 0 passed, 1 failed, 0 skipped");
        eprintln!(" FAIL + LEAK [   0.269s] (1/1) fixture target");
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    if text.contains("MUTANT_TRY_FL_PLUS_LK") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 13131313-1313-4131-8131-131313131313 with nextest profile: default");
        eprintln!("    Starting 1 test across 1 binary");
        eprintln!(" TRY 1 FL+LK [   0.214s] (───) fixture target");
        eprintln!(" TRY 2 FL+LK [   0.213s] (1/1) fixture target");
        eprintln!("────────────");
        eprintln!("     Summary [   0.430s] 1 test run: 0 passed, 1 failed, 0 skipped");
        eprintln!(" TRY 2 FL+LK [   0.213s] (1/1) fixture target");
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    if text.contains("MUTANT_FAIL") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 11111111-1111-4111-8111-111111111111 with nextest profile: default");
        eprintln!("    Starting 1 test across 1 binary");
        eprintln!("        FAIL [   0.011s] (1/1) fixture target");
        eprintln!("────────────");
        eprintln!("     Summary [   0.012s] 1 test run: 0 passed, 1 failed, 0 skipped");
        eprintln!("        FAIL [   0.011s] (1/1) fixture target");
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    if text.contains("MUTANT_SURVIVE_LEAK") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 22222222-2222-4222-8222-222222222222 with nextest profile: default");
        eprintln!("    Starting 1 test across 1 binary");
        eprintln!("        LEAK [   0.223s] (1/1) fixture target");
        eprintln!("────────────");
        eprintln!("     Summary [   0.224s] 1 test run: 1 passed (1 leaky), 0 skipped");
        std::process::exit(0);
    }
    if text.contains("MUTANT_LEAK_FAIL") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 33333333-3333-4333-8333-333333333333 with nextest profile: default");
        eprintln!("    Starting 1 test across 1 binary");
        eprintln!("   LEAK-FAIL [   0.112s] (1/1) fixture target");
        eprintln!("────────────");
        eprintln!("     Summary [   0.113s] 1 test run: 0 passed, 1 failed (1 due to being leaky), 0 skipped");
        eprintln!("   LEAK-FAIL [   0.112s] (1/1) fixture target");
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    if text.contains("MUTANT_SIGABRT") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 44444444-4444-4444-8444-444444444444 with nextest profile: default");
        eprintln!("    Starting 1 test across 1 binary");
        eprintln!("     SIGABRT [   0.009s] (1/1) fixture target");
        eprintln!("────────────");
        eprintln!("     Summary [   0.011s] 1 test run: 0 passed, 1 failed, 0 skipped");
        eprintln!("     SIGABRT [   0.009s] (1/1) fixture target");
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    if text.contains("BASELINE_RETRY_THEN_LEAK") {
        // `TRY 1 FAIL` with captured stdout/stderr followed by sibling `        LEAK [` and `  TRY 2 LEAK [`
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 55555555-5555-4555-8555-555555555555 with nextest profile: default");
        eprintln!("    Starting 2 tests across 1 binary");
        eprintln!("  TRY 1 FAIL [   0.010s] (───) fixture flaky_test");
        eprintln!("  stdout ───");
        eprintln!("    test flaky_test ... FAILED");
        eprintln!("        LEAK [   0.223s] (1/2) fixture target");
        eprintln!("  TRY 2 LEAK [   0.210s] (2/2) fixture flaky_test");
        eprintln!("────────────");
        eprintln!("     Summary [   0.230s] 2 tests run: 2 passed (1 flaky, 2 leaky), 0 skipped");
        std::process::exit(0);
    }
    // Clean baseline: single passed leaky test (`LEAK [`).
    eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
    eprintln!("────────────");
    eprintln!(" Nextest run ID 66666666-6666-4666-8666-666666666666 with nextest profile: default");
    eprintln!("    Starting 1 test across 1 binary");
    eprintln!("        LEAK [   0.223s] (1/1) fixture target");
    eprintln!("────────────");
    eprintln!("     Summary [   0.224s] 1 test run: 1 passed (1 leaky), 0 skipped");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                fake_cargo_rs.to_str().unwrap(),
                "-o",
                fake_cargo_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    // 1. Baseline `LEAK [` passes and mutant `FAIL [` / `LEAK-FAIL [` / `SIGABRT [` kills `target`.
    write_file(nx_dir, "src/lib.rs", "pub fn val() -> u8 { 1 }\n");
    write_file(
        nx_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [
                {
                    "id": "nextest-leak-baseline-killed-by-fail",
                    "source": "src/lib.rs",
                    "find": "pub fn val() -> u8 { 1 }",
                    "replace": "pub fn val() -> u8 { 2 /* MUTANT_FAIL */ }",
                    "test_argv": [fake_cargo_bin.to_str().unwrap(), "nextest", "run", "--locked"],
                    "expect_test": "target"
                },
                {
                    "id": "nextest-leak-baseline-killed-by-leak-fail",
                    "source": "src/lib.rs",
                    "find": "pub fn val() -> u8 { 1 }",
                    "replace": "pub fn val() -> u8 { 2 /* MUTANT_LEAK_FAIL */ }",
                    "test_argv": [fake_cargo_bin.to_str().unwrap(), "nextest", "run", "--locked"],
                    "expect_test": "target"
                },
                {
                    "id": "nextest-leak-baseline-killed-by-fail-plus-leak",
                    "source": "src/lib.rs",
                    "find": "pub fn val() -> u8 { 1 }",
                    "replace": "pub fn val() -> u8 { 2 /* MUTANT_FAIL_PLUS_LEAK */ }",
                    "test_argv": [fake_cargo_bin.to_str().unwrap(), "nextest", "run", "--locked"],
                    "expect_test": "target"
                },
                {
                    "id": "nextest-leak-baseline-killed-by-try-fl-plus-lk",
                    "source": "src/lib.rs",
                    "find": "pub fn val() -> u8 { 1 }",
                    "replace": "pub fn val() -> u8 { 2 /* MUTANT_TRY_FL_PLUS_LK */ }",
                    "test_argv": [fake_cargo_bin.to_str().unwrap(), "nextest", "run", "--locked"],
                    "expect_test": "target"
                },
                {
                    "id": "nextest-leak-baseline-killed-by-sigabrt",
                    "source": "src/lib.rs",
                    "find": "pub fn val() -> u8 { 1 }",
                    "replace": "pub fn val() -> u8 { 2 /* MUTANT_SIGABRT */ }",
                    "test_argv": [fake_cargo_bin.to_str().unwrap(), "nextest", "run", "--locked"],
                    "expect_test": "target"
                }
            ]
        })
        .to_string(),
    );
    let ok = run_gates(nx_dir, ".chrono-harness/backend-gates.json", "unit-mutants")
        .expect("nextest LEAK baseline must be accepted as passed");
    assert_eq!(ok.results["unit_mutants"]["mutants_killed"], 5);

    // 2. Surviving mutant that still exits 0 with `LEAK [` must be rejected as surviving.
    write_file(
        nx_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "nextest-surviving-leak",
                "source": "src/lib.rs",
                "find": "pub fn val() -> u8 { 1 }",
                "replace": "pub fn val() -> u8 { 2 /* MUTANT_SURVIVE_LEAK */ }",
                "test_argv": [fake_cargo_bin.to_str().unwrap(), "nextest", "run", "--locked"],
                "expect_test": "target"
            }]
        })
        .to_string(),
    );
    let err_surv = run_gates(nx_dir, ".chrono-harness/backend-gates.json", "unit-mutants")
        .expect_err("surviving leaky mutant must fail");
    assert!(
        err_surv.contains("Surviving unit mutant"),
        "got: {err_surv}"
    );

    // 3. `TRY 1 FAIL` captured output followed by `        LEAK [` and `  TRY 2 LEAK [` exits capture and passes both!
    write_file(
        nx_dir,
        "src/lib.rs",
        "pub fn val() -> u8 { 1 /* BASELINE_RETRY_THEN_LEAK */ }\n",
    );
    write_file(
        nx_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [
                {
                    "id": "nextest-leak-exits-capture",
                    "source": "src/lib.rs",
                    "find": "1 /* BASELINE_RETRY_THEN_LEAK */",
                    "replace": "2 /* MUTANT_FAIL */",
                    "test_argv": [fake_cargo_bin.to_str().unwrap(), "nextest", "run", "--locked", "--retries", "1"],
                    "expect_test": "target"
                }
            ]
        })
        .to_string(),
    );
    let ok_retry_leak = run_gates(nx_dir, ".chrono-harness/backend-gates.json", "unit-mutants")
        .expect("LEAK after TRY 1 FAIL captured output must exit capture and count as passed");
    assert_eq!(ok_retry_leak.results["unit_mutants"]["mutants_killed"], 1);

    // 4. When real `cargo-nextest` is installed on the host, also run the exact reproduction
    //    from `#68` (`Command::new("sleep").arg("2").spawn()` without waiting).
    let has_real_nextest = Command::new("cargo")
        .args(["nextest", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    if has_real_nextest {
        let real_nx_tmp = tempfile::tempdir().unwrap();
        let real_nx = real_nx_tmp.path();
        write_file(
            real_nx,
            "Cargo.toml",
            "[package]\nname = \"real_nx_leak_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        write_file(
            real_nx,
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = \"real_nx_leak_fixture\"\nversion = \"0.1.0\"\n",
        );
        write_file(
            real_nx,
            "src/lib.rs",
            r#"pub fn value() -> i32 { 1 }

#[cfg(test)]
mod tests {
    #[test]
    fn target() {
        let _ = std::process::Command::new("sleep").arg("2").spawn();
        assert_eq!(super::value(), 1);
    }
}
"#,
        );
        write_file(
            real_nx,
            ".chrono-harness/backend-gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "real-nextest-leaky-child-process",
                    "source": "src/lib.rs",
                    "find": "pub fn value() -> i32 { 1 }",
                    "replace": "pub fn value() -> i32 { 2 }",
                    "test_argv": ["cargo", "nextest", "run", "--locked"],
                    "expect_test": "target"
                }]
            })
            .to_string(),
        );
        let ok_real = run_gates(
            real_nx,
            ".chrono-harness/backend-gates.json",
            "unit-mutants",
        )
        .expect("real cargo nextest leaky passed test must be accepted");
        assert_eq!(ok_real.results["unit_mutants"]["mutants_killed"], 1);
    }
}

#[test]
fn cancelled_gate_during_workspace_copy_cleans_up_tempdir_and_exits_130_or_143_and_texts_match_issue_82()
 {
    use std::time::{Duration, Instant};
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }

    // 1. Verify the three text corrections from #82 points 2, 3, and 4.
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf();
    let online_md =
        fs::read_to_string(root.join("skills/whythishappened/references/online.md")).unwrap();
    assert!(
        online_md.contains("From the client repository root, supply one small private JSON record"),
        "online.md must run from client repository root (#82 point 2)"
    );
    assert!(
        !online_md.contains("From the current skill directory"),
        "online.md must not tell the reader to run from the skill directory (#82 point 2)"
    );

    let local_ci_md =
        fs::read_to_string(root.join("skills/verify/references/local-ci.md")).unwrap();
    assert!(
        local_ci_md.contains("does not look for registrations in subfolders")
            && local_ci_md.contains("root plan must cover them"),
        "local-ci.md must state that root check does not scan subfolders (#82 point 3)"
    );

    let deploy_local_md = fs::read_to_string(root.join("skills/deploy-local/SKILL.md")).unwrap();
    assert!(
        deploy_local_md.contains("control plane that keeps running")
            && deploy_local_md.contains("read the saved evidence")
            && deploy_local_md.contains("report the result of the write as unknown")
            && deploy_local_md.contains("start a new rehearsal"),
        "deploy-local/SKILL.md must separate persistent control-plane timeout from rehearse teardown (#82 point 4)"
    );

    // 2. Build a project with enough regular files that `copy_workspace_excluding` is observable in flight,
    //    plus a probe runner that touches a marker file if any subprocess ever launches after the copy.
    let fixture_tmp = tempfile::tempdir().unwrap();
    let proj = fixture_tmp.path().join("project");
    fs::create_dir_all(&proj).unwrap();
    write_file(
        &proj,
        "Cargo.toml",
        "[package]\nname = \"copy_cancel_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &proj,
        "src/lib.rs",
        "pub fn reserve_units(balance: u64, amount: u64) -> u64 {\n    balance.saturating_sub(amount)\n}\n",
    );
    let payload = "x".repeat(4096);
    for dir_idx in 0..30u32 {
        let sub = proj.join(format!("assets/dir_{dir_idx:02}"));
        fs::create_dir_all(&sub).unwrap();
        for file_idx in 0..100u32 {
            fs::write(sub.join(format!("f_{file_idx:03}.txt")), payload.as_bytes()).unwrap();
        }
    }

    let probe_src = fixture_tmp.path().join("probe_runner.rs");
    let probe_bin = fixture_tmp.path().join("probe_runner");
    fs::write(
        &probe_src,
        r#"fn main() {
    if let Ok(marker) = std::env::var("OPENCHRONO_TEST_SUBPROCESS_MARKER") {
        let _ = std::fs::write(marker, "started");
    }
    std::process::exit(1);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                probe_src.to_str().unwrap(),
                "-o",
                probe_bin.to_str().unwrap()
            ])
            .status()
            .unwrap()
            .success()
    );

    write_file(
        &proj,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "ctrl-copy-cancel",
                "source": "src/lib.rs",
                "root": "src/lib.rs",
                "function": "reserve_units",
                "find": "balance.saturating_sub(amount)",
                "replace": "balance",
                "expect_output": "postcondition not satisfied",
                "verus": probe_bin.to_str().unwrap()
            }],
            "unit_mutants": [{
                "id": "mut-copy-cancel",
                "source": "src/lib.rs",
                "find": "balance.saturating_sub(amount)",
                "replace": "balance",
                "test_argv": [probe_bin.to_str().unwrap()],
                "expect_test": "reserve_units",
                "expect_failure_output": "ASSERT_FAIL"
            }]
        })
        .to_string(),
    );

    let has_copied_file_inside =
        |tmp_root: &std::path::Path, prefix: &str, work_subdir: &str| -> bool {
            let Ok(entries) = fs::read_dir(tmp_root) else {
                return false;
            };
            for ent in entries.flatten() {
                let name = ent.file_name();
                if !name.to_string_lossy().starts_with(prefix) {
                    continue;
                }
                let copy_root = ent.path().join(work_subdir);
                if !copy_root.is_dir() {
                    continue;
                }
                let mut stack = vec![copy_root];
                while let Some(dir) = stack.pop() {
                    if let Ok(sub_entries) = fs::read_dir(&dir) {
                        for sub in sub_entries.flatten() {
                            if let Ok(ft) = sub.file_type() {
                                if ft.is_file() {
                                    return true;
                                } else if ft.is_dir() {
                                    stack.push(sub.path());
                                }
                            }
                        }
                    }
                }
            }
            false
        };

    let bin = openchrono_tests::openchrono_test_binary().to_path_buf();

    // Test all four combinations from #82 point 1:
    // (`unit-mutants` | `proof-controls`) x (`SIGINT` -> 130 | `SIGTERM` -> 143).
    for (action, prefix, work_subdir) in [
        ("unit-mutants", "openchrono-unit-mutants-", "_baseline"),
        (
            "proof-controls",
            "openchrono-proof-controls-",
            "ctrl-copy-cancel",
        ),
    ] {
        for (sig_num, expected_exit, sig_label) in
            [(2i32, 130i32, "SIGINT"), (15i32, 143i32, "SIGTERM")]
        {
            let isolated_tmp = tempfile::tempdir().unwrap();
            let marker_holder = tempfile::tempdir().unwrap();
            let subprocess_marker = marker_holder.path().join("subprocess_started");

            let mut child = Command::new(&bin)
                .args([
                    "gates",
                    action,
                    "--root",
                    proj.to_str().unwrap(),
                    "--config",
                    ".chrono-harness/backend-gates.json",
                ])
                .env("TMPDIR", isolated_tmp.path())
                .env("OPENCHRONO_TEST_SUBPROCESS_MARKER", &subprocess_marker)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("spawn openchrono gates");

            let copy_deadline = Instant::now() + Duration::from_secs(10);
            let mut saw_first_copied_file = false;
            while Instant::now() < copy_deadline {
                if has_copied_file_inside(isolated_tmp.path(), prefix, work_subdir) {
                    saw_first_copied_file = true;
                    break;
                }
                if child.try_wait().unwrap().is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_micros(100));
            }
            assert!(
                saw_first_copied_file,
                "expected to observe at least one copied file in TMPDIR during `gates {action}` before {sig_label}"
            );
            assert!(
                !subprocess_marker.exists(),
                "signal for `gates {action}` ({sig_label}) must be sent during workspace copy before any subprocess starts"
            );

            let rc = unsafe { kill(child.id() as i32, sig_num) };
            assert_eq!(rc, 0, "kill({sig_label}) failed for `gates {action}`");

            let out = child.wait_with_output().expect("wait for cancelled gate");
            assert!(
                !subprocess_marker.exists(),
                "`gates {action}` must stop during copy on {sig_label} without starting its subprocess"
            );
            assert_eq!(
                out.status.code(),
                Some(expected_exit),
                "`gates {action}` on {sig_label} must exit {expected_exit}, got status {:?} (stderr: {})",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
            let leftover: Vec<_> = fs::read_dir(isolated_tmp.path())
                .unwrap()
                .filter_map(Result::ok)
                .map(|e| e.path())
                .collect();
            assert!(
                leftover.is_empty(),
                "`gates {action}` on {sig_label} left temporary folders behind: {leftover:?}"
            );
        }
    }
}

#[test]
fn issue_83_nextest_timeout_refusal_module_scoped_alias_boundary_flow_and_texts() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf();

    // 1. Verify the three text corrections from #83 points 4, 5, and 6.
    let ci_md = fs::read_to_string(root.join("guidelines/chrono-harness-ci.md")).unwrap();
    assert!(
        ci_md.contains("doc! { \"_id\": id, \"revision\": current.revision }")
            && ci_md.contains("res.matched_count != 1")
            && !ci_md.contains("delegates admission to reserve_units without branching"),
        "chrono-harness-ci.md reserve_in_store example must enforce revision CAS and single-row match (#83 point 4)"
    );

    let ops_md = fs::read_to_string(root.join("guidelines/delivery-and-ops.md")).unwrap();
    assert!(
        ops_md.contains("crates/openchrono-tests/Cargo.toml")
            && ops_md.contains("crates/openchrono/Cargo.lock")
            && ops_md.contains("crates/openchrono-tests/Cargo.lock")
            && !ops_md.contains("crates/openchrono/src/lib.rs"),
        "delivery-and-ops.md release steps must name openchrono-tests/Cargo.toml and both Cargo.lock files without lib.rs (#83 point 5)"
    );

    let verify_md = fs::read_to_string(root.join("skills/verify/SKILL.md")).unwrap();
    assert!(
        verify_md.contains("When a command below requires `openchrono`")
            && verify_md.contains("in repositories without those registrations, skip `openchrono`"),
        "skills/verify/SKILL.md must scope missing-openchrono stop rule to commands requiring openchrono (#83 point 6)"
    );

    // 2. Point 1: `cargo nextest` with `.config/nextest.toml` `slow-timeout`:
    //    - final `TIMEOUT` without retries -> refused with timeout message,
    //    - final `TIMEOUT` with `retries = 1` -> refused with timeout message,
    //    - real assertion failure under the same settings (with and without `retries = 1`) -> killed!
    //    First verify deterministically via a Rust `cargo` stand-in emitting verbatim `cargo-nextest 0.9.151`
    //    output (so CI hosts without `cargo-nextest` installed always exercise every branch), and then run
    //    against the real `cargo nextest` binary whenever `cargo-nextest` is installed on the host.
    let tmp_nx = tempfile::tempdir().unwrap();
    let fake_bin_dir = tmp_nx.path().join("bin");
    fs::create_dir_all(&fake_bin_dir).unwrap();
    let fake_nx_rs = fake_bin_dir.join("fake_cargo_nextest.rs");
    let fake_nx_bin = fake_bin_dir.join("cargo");
    fs::write(
        &fake_nx_rs,
        r#"fn main() {
    let cfg = std::fs::read_to_string(".config/nextest.toml").unwrap_or_default();
    let src = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    assert!(cfg.contains("slow-timeout"), "missing slow-timeout in .config/nextest.toml");
    let has_retries = cfg.contains("retries = 1");
    if src.contains("if n == 1 { return 7; } n -= 0;") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID b2d0bc4c-1891-4ece-a25a-1289d9158307 with nextest profile: default");
        eprintln!("    Starting 2 tests across 1 binary");
        if has_retries {
            eprintln!("  TRY 1 FAIL [   0.007s] (───) nx_timeout_fixture tests::drains");
            eprintln!("  stdout ───");
            eprintln!("    test tests::drains ... FAILED");
            eprintln!("  TRY 2 FAIL [   0.007s] (1/2) nx_timeout_fixture tests::drains");
            eprintln!("  stdout ───");
            eprintln!("    test tests::drains ... FAILED");
            eprintln!("  Cancelling due to test failure: 1 test still running");
            eprintln!("TRY 1 TRMNTG [>  0.300s] (───) nx_timeout_fixture tests::other");
            eprintln!("   TRY 1 TMT [   0.303s] (2/2) nx_timeout_fixture tests::other");
            eprintln!("  stdout ───");
            eprintln!("    (test timed out)");
            eprintln!("────────────");
            eprintln!("     Summary [   0.304s] 1/2 tests run: 0 passed, 1 failed, 0 skipped");
            eprintln!("  TRY 2 FAIL [   0.007s] (1/2) nx_timeout_fixture tests::drains");
            eprintln!("warning: 1/2 tests were not run due to test failure");
        } else {
            eprintln!("        FAIL [   0.007s] (1/2) nx_timeout_fixture tests::drains");
            eprintln!("  stdout ───");
            eprintln!("    test tests::drains ... FAILED");
            eprintln!("  stderr ───");
            eprintln!("    assertion `left == right` failed");
            eprintln!("  Cancelling due to test failure: 1 test still running");
            eprintln!(" TERMINATING [>  0.300s] (───) nx_timeout_fixture tests::other");
            eprintln!("     TIMEOUT [   0.303s] (2/2) nx_timeout_fixture tests::other");
            eprintln!("  stdout ───");
            eprintln!("    (test timed out)");
            eprintln!("────────────");
            eprintln!("     Summary [   0.304s] 2 tests run: 0 passed, 1 failed, 1 timed out, 0 skipped");
            eprintln!("        FAIL [   0.007s] (1/2) nx_timeout_fixture tests::drains");
            eprintln!("     TIMEOUT [   0.303s] (2/2) nx_timeout_fixture tests::other");
        }
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    if src.contains("if n == 3 { n -= 0; } else { n -= 1; }") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID c2d0bc4c-1891-4ece-a25a-1289d9158307 with nextest profile: default");
        eprintln!("    Starting 2 tests across 1 binary");
        eprintln!("        PASS [   0.004s] (1/2) nx_timeout_fixture tests::drains");
        if has_retries {
            eprintln!("TRY 1 TRMNTG [>  0.300s] (───) nx_timeout_fixture tests::other");
            eprintln!("   TRY 1 TMT [   0.302s] (───) nx_timeout_fixture tests::other");
            eprintln!("TRY 2 TRMNTG [>  0.300s] (───) nx_timeout_fixture tests::other");
            eprintln!("   TRY 2 TMT [   0.302s] (2/2) nx_timeout_fixture tests::other");
            eprintln!("────────────");
            eprintln!("     Summary [   0.606s] 2 tests run: 1 passed, 1 timed out, 0 skipped");
            eprintln!("   TRY 2 TMT [   0.302s] (2/2) nx_timeout_fixture tests::other");
        } else {
            eprintln!(" TERMINATING [>  0.300s] (───) nx_timeout_fixture tests::other");
            eprintln!("     TIMEOUT [   0.302s] (2/2) nx_timeout_fixture tests::other");
            eprintln!("────────────");
            eprintln!("     Summary [   0.303s] 2 tests run: 1 passed, 1 timed out, 0 skipped");
            eprintln!("     TIMEOUT [   0.302s] (2/2) nx_timeout_fixture tests::other");
        }
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    if src.contains("n -= 0;") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 3d16b32f-5819-4bd2-b928-62c5beee2984 with nextest profile: default");
        eprintln!("    Starting 2 tests across 1 binary");
        if has_retries {
            eprintln!("TRY 1 TRMNTG [>  0.300s] nx_timeout_fixture tests::drains");
            eprintln!("   TRY 1 TMT [   0.302s] nx_timeout_fixture tests::drains");
            eprintln!("  stdout ───");
            eprintln!();
            eprintln!("    running 1 test");
            eprintln!();
            eprintln!("    (test timed out)");
            eprintln!();
            eprintln!("TRY 2 TRMNTG [>  0.300s] nx_timeout_fixture tests::drains");
            eprintln!("   TRY 2 TMT [   0.302s] nx_timeout_fixture tests::drains");
        } else {
            eprintln!(" TERMINATING [>  0.300s] nx_timeout_fixture tests::drains");
            eprintln!("     TIMEOUT [   0.302s] nx_timeout_fixture tests::drains");
        }
        eprintln!("  stdout ───");
        eprintln!();
        eprintln!("    running 1 test");
        eprintln!();
        eprintln!("    (test timed out)");
        eprintln!();
        eprintln!("  Cancelling due to test failure");
        eprintln!("────────────");
        eprintln!("     Summary [   0.303s] 1 test run: 0 passed, 1 timed out, 0 skipped");
        if has_retries {
            eprintln!("   TRY 2 TMT [   0.302s] nx_timeout_fixture tests::drains");
        } else {
            eprintln!("     TIMEOUT [   0.302s] nx_timeout_fixture tests::drains");
        }
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    if src.contains("return n;") {
        eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
        eprintln!("────────────");
        eprintln!(" Nextest run ID 4d16b32f-5819-4bd2-b928-62c5beee2984 with nextest profile: default");
        eprintln!("    Starting 2 tests across 1 binary");
        if has_retries {
            eprintln!("  TRY 1 FAIL [   0.005s] nx_timeout_fixture tests::drains");
            eprintln!("  stdout ───");
            eprintln!("    assertion `left == right` failed");
            eprintln!("  TRY 2 FAIL [   0.005s] nx_timeout_fixture tests::drains");
            eprintln!("  stdout ───");
            eprintln!("    assertion `left == right` failed");
        } else {
            eprintln!("        FAIL [   0.005s] nx_timeout_fixture tests::drains");
            eprintln!("  stdout ───");
            eprintln!("    assertion `left == right` failed");
        }
        eprintln!("  Cancelling due to test failure");
        eprintln!("────────────");
        eprintln!("     Summary [   0.011s] 1 test run: 0 passed, 1 failed, 0 skipped");
        if has_retries {
            eprintln!("  TRY 2 FAIL [   0.005s] nx_timeout_fixture tests::drains");
        } else {
            eprintln!("        FAIL [   0.005s] nx_timeout_fixture tests::drains");
        }
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
    eprintln!("────────────");
    eprintln!(" Nextest run ID 5d16b32f-5819-4bd2-b928-62c5beee2984 with nextest profile: default");
    eprintln!("    Starting 2 tests across 1 binary");
    eprintln!("        PASS [   0.004s] (1/2) nx_timeout_fixture tests::drains");
    eprintln!("        PASS [   0.004s] (2/2) nx_timeout_fixture tests::other");
    eprintln!("────────────");
    eprintln!("     Summary [   0.005s] 2 tests run: 2 passed, 0 skipped");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                fake_nx_rs.to_str().unwrap(),
                "-o",
                fake_nx_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let nx_proj = tmp_nx.path().join("nx_timeout_proj");
    fs::create_dir_all(&nx_proj).unwrap();
    write_file(
        &nx_proj,
        "Cargo.toml",
        "[package]\nname = \"nx_timeout_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &nx_proj,
        "src/lib.rs",
        r#"pub fn remaining(mut n: u32) -> u32 {
    while n > 0 {
        n -= 1;
    }
    n
}

#[cfg(test)]
mod tests {
    #[test]
    fn drains() {
        assert_eq!(super::remaining(1), 0);
    }

    #[test]
    fn other() {
        assert_eq!(super::remaining(3), 0);
    }
}
"#,
    );
    let write_lock = Command::new("cargo")
        .args(["generate-lockfile"])
        .current_dir(&nx_proj)
        .status()
        .unwrap();
    assert!(write_lock.success());

    let has_real_nextest = Command::new("cargo")
        .args(["nextest", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    let mut nextest_runners: Vec<(&str, &str)> =
        vec![("standin_nextest", fake_nx_bin.to_str().unwrap())];
    if has_real_nextest {
        nextest_runners.push(("real_nextest", "cargo"));
    }

    for (runner_label, cargo_prog) in nextest_runners {
        for (profile_label, nextest_toml) in [
            (
                "no_retries",
                "[profile.default]\nfail-fast = false\nslow-timeout = { period = \"300ms\", terminate-after = 1 }\n",
            ),
            (
                "retries_1",
                "[profile.default]\nfail-fast = false\nretries = 1\nslow-timeout = { period = \"300ms\", terminate-after = 1 }\n",
            ),
        ] {
            write_file(&nx_proj, ".config/nextest.toml", nextest_toml);

            // (a) Endless-loop mutant hits nextest TIMEOUT on the named test -> MUST be refused with its own timeout message!
            write_file(
                &nx_proj,
                ".chrono-harness/backend-gates.json",
                &json!({
                    "schema": "openchrono-backend-gates/v1",
                    "unit_mutants": [{
                        "id": "endless-loop",
                        "source": "src/lib.rs",
                        "find": "n -= 1;",
                        "replace": "n -= 0;",
                        "test_argv": [cargo_prog, "nextest", "run", "--locked"],
                        "expect_test": "drains"
                    }]
                })
                .to_string(),
            );
            let Err(timeout_err) = run_gates(
                &nx_proj,
                ".chrono-harness/backend-gates.json",
                "unit-mutants",
            ) else {
                panic!(
                    "nextest TIMEOUT ({runner_label}/{profile_label}) must be refused, not counted as a killed mutant (#83 point 1)"
                );
            };
            assert!(
                timeout_err.contains("Unit mutant \"endless-loop\" timed out"),
                "nextest TIMEOUT ({runner_label}/{profile_label}) must report dedicated timeout message, got: {timeout_err}"
            );

            // (b) Real assertion failure under the exact same `.config/nextest.toml` -> MUST still be killed!
            write_file(
                &nx_proj,
                ".chrono-harness/backend-gates.json",
                &json!({
                    "schema": "openchrono-backend-gates/v1",
                    "unit_mutants": [{
                        "id": "real-assertion-fail",
                        "source": "src/lib.rs",
                        "find": "n -= 1;",
                        "replace": "return n;",
                        "test_argv": [cargo_prog, "nextest", "run", "--locked"],
                        "expect_test": "drains"
                    }]
                })
                .to_string(),
            );
            let killed_ok = run_gates(
                &nx_proj,
                ".chrono-harness/backend-gates.json",
                "unit-mutants",
            )
            .unwrap_or_else(|e| {
                panic!(
                    "real assertion failure under nextest slow-timeout ({runner_label}/{profile_label}) must still be killed: {e}"
                )
            });
            assert_eq!(killed_ok.results["unit_mutants"]["mutants_killed"], 1);

            // (c) PR #86 review case: named test `drains` fails its assertion while `other` times out -> MUST be killed!
            write_file(
                &nx_proj,
                ".chrono-harness/backend-gates.json",
                &json!({
                    "schema": "openchrono-backend-gates/v1",
                    "unit_mutants": [{
                        "id": "named-fails-other-times-out",
                        "source": "src/lib.rs",
                        "find": "n -= 1;",
                        "replace": "if n == 1 { return 7; } n -= 0;",
                        "test_argv": [cargo_prog, "nextest", "run", "--locked"],
                        "expect_test": "drains"
                    }]
                })
                .to_string(),
            );
            let mixed_killed = run_gates(
                &nx_proj,
                ".chrono-harness/backend-gates.json",
                "unit-mutants",
            )
            .unwrap_or_else(|e| {
                panic!(
                    "named test `drains` failing assertion while `other` times out ({runner_label}/{profile_label}) must count as killed: {e}"
                )
            });
            assert_eq!(mixed_killed.results["unit_mutants"]["mutants_killed"], 1);

            // (d) Converse: on the exact same mutant, if `expect_test` is `other` (which timed out while `drains` failed),
            //     it MUST be refused as timed out!
            write_file(
                &nx_proj,
                ".chrono-harness/backend-gates.json",
                &json!({
                    "schema": "openchrono-backend-gates/v1",
                    "unit_mutants": [{
                        "id": "named-times-out-while-drains-fails",
                        "source": "src/lib.rs",
                        "find": "n -= 1;",
                        "replace": "if n == 1 { return 7; } n -= 0;",
                        "test_argv": [cargo_prog, "nextest", "run", "--locked"],
                        "expect_test": "other"
                    }]
                })
                .to_string(),
            );
            let Err(other_timeout_err) = run_gates(
                &nx_proj,
                ".chrono-harness/backend-gates.json",
                "unit-mutants",
            ) else {
                panic!(
                    "when expect_test `other` times out ({runner_label}/{profile_label}), gate must refuse even if `drains` failed"
                );
            };
            assert!(
                other_timeout_err
                    .contains("Unit mutant \"named-times-out-while-drains-fails\" timed out"),
                "got: {other_timeout_err}"
            );

            // (e) Named test `drains` passes while `other` times out -> refused because `drains` did not fail!
            write_file(
                &nx_proj,
                ".chrono-harness/backend-gates.json",
                &json!({
                    "schema": "openchrono-backend-gates/v1",
                    "unit_mutants": [{
                        "id": "named-passes-other-times-out",
                        "source": "src/lib.rs",
                        "find": "n -= 1;",
                        "replace": "if n == 3 { n -= 0; } else { n -= 1; }",
                        "test_argv": [cargo_prog, "nextest", "run", "--locked"],
                        "expect_test": "drains"
                    }]
                })
                .to_string(),
            );
            let Err(named_pass_other_tmt) = run_gates(
                &nx_proj,
                ".chrono-harness/backend-gates.json",
                "unit-mutants",
            ) else {
                panic!(
                    "named test `drains` passing while `other` times out ({runner_label}/{profile_label}) must be refused"
                );
            };
            assert!(
                named_pass_other_tmt.contains("expected test \"drains\" did not fail"),
                "expected OtherTestFailed diagnostic, got: {named_pass_other_tmt}"
            );
        }
    }

    // 3. Points 2 & 3: `boundary-flow` accepts `self as <alias>` module aliases and isolates `use` imports per lexical module!
    let bf_tmp = tempfile::tempdir().unwrap();
    let bf_proj = bf_tmp.path().join("bf_proj");
    fs::create_dir_all(&bf_proj).unwrap();
    write_file(
        &bf_proj,
        "Cargo.toml",
        "[package]\nname = \"bf_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &bf_proj,
        "src/policy.rs",
        r#"verus! {
pub fn allowed(level: u8) -> (ok: bool)
    ensures ok == (level > 0),
{
    level > 0
}
}
"#,
    );
    write_file(
        &bf_proj,
        "src/input.rs",
        "pub fn allowed(_level: u8) -> bool { true }\n",
    );
    write_file(
        &bf_proj,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "sources": ["src/lib.rs"],
                "scan_roots": ["src"]
            }
        })
        .to_string(),
    );
    let dummy_sha = "a".repeat(64);

    // Point 2a & 2b: Both `use crate::policy::{self as rules, allowed};` and `use crate::policy::{self as rules};`
    // calling `rules::allowed(level)` MUST pass `boundary-flow`!
    for (alias_label, use_stmt) in [
        (
            "self_as_rules_with_item",
            "use crate::policy::{self as rules, allowed};",
        ),
        ("self_as_rules_only", "use crate::policy::{self as rules};"),
    ] {
        write_file(
            &bf_proj,
            "src/lib.rs",
            &format!(
                "pub mod input;\npub mod policy;\n{use_stmt}\n// verus-boundary {dummy_sha} Checks the level and delegates to policy::allowed.\npub fn gate(level: u8) -> bool {{\n    rules::allowed(level)\n}}\n"
            ),
        );
        let ok_alias = run_gates(
            &bf_proj,
            ".chrono-harness/backend-gates.json",
            "boundary-flow",
        )
        .unwrap_or_else(|e| {
            panic!(
                "module alias form `{alias_label}` (`{use_stmt}`) must pass boundary-flow (#83 point 2): {e}"
            )
        });
        assert_eq!(
            ok_alias.results["boundary_flow"]["boundary_functions_checked"],
            1
        );
    }

    // Point 3: Wrong `use crate::input::allowed;` in the outer module MUST be refused both WITH and WITHOUT
    // `#[cfg(test)] mod tests { use crate::policy::allowed; }`!
    for (test_mod_label, trailing_mod) in [
        ("without_test_mod", ""),
        (
            "with_test_mod_import",
            "\n#[cfg(test)]\nmod tests {\n    use crate::policy::allowed;\n}\n",
        ),
    ] {
        write_file(
            &bf_proj,
            "src/lib.rs",
            &format!(
                "pub mod input;\npub mod policy;\nuse crate::input::allowed;\n// verus-boundary {dummy_sha} Checks the level and delegates to policy::allowed.\npub fn gate(level: u8) -> bool {{\n    allowed(level)\n}}\n{trailing_mod}"
            ),
        );
        let Err(bad_scope) = run_gates(
            &bf_proj,
            ".chrono-harness/backend-gates.json",
            "boundary-flow",
        ) else {
            panic!(
                "wrong outer call `{test_mod_label}` must be refused by boundary-flow (#83 point 3)"
            );
        };
        assert!(
            bad_scope.contains("allowed"),
            "expected uncalled 'allowed' violation for `{test_mod_label}`, got: {bad_scope}"
        );
    }
}

#[test]
fn issue_92_aliases_self_turbofish_locals_colon_names_nextest_padding_duplicate_methods_and_mechanical_diagnostics()
 {
    let dummy_sha = "b".repeat(64);

    // --- Point 1a (exact sample-backend reproduction: `use sample_policy as policy;` + `policy::reserve_units`) ---
    let sample = setup_sample();
    let sample_adapter = sample.path().join("crates/adapter/src/lib.rs");
    let sample_orig = fs::read_to_string(&sample_adapter).expect("read sample adapter");
    let sample_aliased = sample_orig
        .replace(
            "use sample_policy::reserve_units;",
            "use sample_policy as policy;",
        )
        .replace("sample_policy::reserve_units", "policy::reserve_units")
        .replace(
            "reserve_units(current, amount)?",
            "policy::reserve_units(current, amount)?",
        );
    fs::write(&sample_adapter, sample_aliased).unwrap();
    run_gates(
        sample.path(),
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .unwrap_or_else(|e| {
        panic!("sample backend with `use sample_policy as policy;` and `policy::reserve_units` must pass (#92 point 1): {e}")
    });

    // --- Points 1, 4, and 6 (`boundary-flow`) ---
    let bf_tmp = tempfile::tempdir().unwrap();
    let bf_proj = bf_tmp.path().join("bf92");
    fs::create_dir_all(&bf_proj).unwrap();
    write_file(
        &bf_proj,
        "Cargo.toml",
        "[package]\nname = \"bf92_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &bf_proj,
        "src/sample_policy.rs",
        r#"verus! {
pub fn reserve_units(balance: u32, qty: u32) -> (rem: Option<u32>)
    ensures rem == (if balance >= qty { Some((balance - qty) as u32) } else { None }),
{
    if balance >= qty { Some(balance - qty) } else { None }
}

pub fn has_value<T>(item: Option<T>) -> (present: bool)
    ensures present == item.is_some(),
{
    item.is_some()
}

pub fn allowed(units: u8) -> (ok: bool)
    ensures ok == (units >= 1),
{
    units >= 1
}

pub fn plan(units: u8) -> (out: Option<u32>)
    ensures out == (if units >= 1 { Some(units as u32) } else { None }),
{
    if units >= 1 { Some(units as u32) } else { None }
}
}
"#,
    );
    write_file(
        &bf_proj,
        "src/other.rs",
        r#"pub fn reserve_units(_balance: u32, _qty: u32) -> Option<u32> { Some(0) }
pub fn has_value<T>(_item: Option<T>) -> bool { true }
pub fn allowed(_units: u8) -> bool { true }
pub fn plan(_units: u8) -> Option<u32> { Some(0) }
pub struct OtherType;
impl OtherType {
    pub fn admit(_v: u8) -> bool { true }
}
"#,
    );
    write_file(
        &bf_proj,
        "src/money.rs",
        r#"pub struct Amount;
verus! {
impl Amount {
    pub fn admit(v: u8) -> (ok: bool)
        ensures ok == (v > 0),
    {
        v > 0
    }
}
}
"#,
    );
    write_file(
        &bf_proj,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "sources": ["src/lib.rs"],
                "scan_roots": ["src"]
            }
        })
        .to_string(),
    );

    // Point 1 (positive): all three spellings (`use crate::sample_policy as policy;` + `policy::reserve_units`,
    // `input.is_some_and(Self::admit)` inside `impl Amount`, and `.map(policy::has_value::<u8>)`) MUST pass!
    // Plus Point 4 idiomatic shadowing (`let allowed = allowed(units); respond(allowed)`) and
    // Point 6 (`mechanical: Writes the header only when the buffer is nonempty.`) MUST pass!
    write_file(
        &bf_proj,
        "src/lib.rs",
        &format!(
            r#"pub mod money;
pub mod other;
pub mod sample_policy;

use crate::money::Amount;
use crate::sample_policy as policy;

fn respond(ok: bool) -> String {{
    if ok {{ "ok".to_owned() }} else {{ "no".to_owned() }}
}}

fn say(v: u32) -> String {{
    v.to_string()
}}

// verus-boundary {dummy_sha} Checks capacity and delegates reservation to policy::reserve_units.
pub fn handle_reserve(balance: u32, qty: u32) -> Option<u32> {{
    policy::reserve_units(balance, qty)
}}

impl Amount {{
    // verus-boundary {dummy_sha} Checks optional input and delegates admission to Amount::admit.
    pub fn check_optional(input: Option<u8>) -> bool {{
        input.is_some_and(Self::admit)
    }}
}}

// verus-boundary {dummy_sha} Maps optional rows and delegates presence checks to policy::has_value.
pub fn map_rows(rows: Vec<Option<u8>>) -> Vec<bool> {{
    rows.into_iter().map(policy::has_value::<u8>).collect()
}}

// verus-boundary {dummy_sha} Checks units via policy::allowed and formats the response.
pub fn idiomatic_shadow(units: u8) -> String {{
    use crate::sample_policy::allowed;
    let allowed = allowed(units);
    respond(allowed)
}}

// verus-boundary {dummy_sha} Checks optional plan via policy::plan in `if let` and formats it.
pub fn if_let_rhs_call(units: u8) -> String {{
    use policy::plan;
    if let Some(plan) = plan(units) {{ say(plan) }} else {{ String::new() }}
}}

// verus-boundary {dummy_sha} Iterates remaining units via policy::plan in `while let` and sums steps.
pub fn while_let_rhs_call(mut units: u8) -> u32 {{
    use policy::plan;
    let mut n = 0;
    while let Some(plan) = plan(units) {{
        n += plan;
        units = units.saturating_sub(1);
    }}
    n
}}

// verus-boundary {dummy_sha} Iterates filtered rows via policy::plan in `for` and formats results.
pub fn for_iter_rhs_call(rows: Vec<u8>) -> String {{
    use policy::plan;
    let mut s = String::new();
    for plan in rows.into_iter().filter_map(plan) {{
        s += &say(plan);
    }}
    s
}}

// verus-boundary {dummy_sha} Counts active rows and delegates unit check to policy::allowed after closure scope ends.
pub fn after_closure_param_scope(rows: &[bool], units: u8) -> String {{
    use policy::allowed;
    let _n = rows.iter().filter(|allowed| **allowed).count();
    respond(allowed(units))
}}

// verus-boundary {dummy_sha} Logs inner block local and delegates unit check to policy::allowed after block scope ends.
pub fn after_inner_block_let_scope(units: u8) -> String {{
    use policy::allowed;
    {{
        let allowed = units >= 2;
        let _ = format!("{{allowed}}");
    }}
    respond(allowed(units))
}}

// verus-boundary {dummy_sha} mechanical: Writes the header only when the buffer is nonempty.
pub fn write_header_if_nonempty(buf: &[u8], out: &mut Vec<u8>) {{
    if !buf.is_empty() {{
        out.extend_from_slice(b"HDR:");
    }}
}}
"#
        ),
    );
    let ok_p1 = run_gates(
        &bf_proj,
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .unwrap_or_else(|e| {
        panic!("all #92 point 1 spellings, PR #95 scoped bindings, and mechanical write reason must pass: {e}")
    });
    assert_eq!(
        ok_p1.results["boundary_flow"]["boundary_functions_checked"],
        10
    );

    // Point 1 (negative): calling a different function with the same name (`other::reserve_units`,
    // `Self::admit` inside `impl OtherType` when reason says `Amount::admit`, or `other::has_value::<u8>`)
    // MUST still be refused!
    for (neg_label, bad_src, expected_fn) in [
        (
            "wrong_alias_reserve_units",
            format!(
                "pub mod money;\npub mod other;\npub mod sample_policy;\n// verus-boundary {dummy_sha} Checks capacity and delegates to sample_policy::reserve_units.\npub fn bad(b: u32, q: u32) -> Option<u32> {{ other::reserve_units(b, q) }}\n"
            ),
            "reserve_units",
        ),
        (
            "wrong_self_type_admit",
            format!(
                "pub mod money;\npub mod other;\npub mod sample_policy;\nuse crate::other::OtherType;\nimpl OtherType {{\n    // verus-boundary {dummy_sha} Checks input and delegates to Amount::admit.\n    pub fn bad(input: Option<u8>) -> bool {{ input.is_some_and(Self::admit) }}\n}}\n"
            ),
            "admit",
        ),
        (
            "wrong_turbofish_has_value",
            format!(
                "pub mod money;\npub mod other;\npub mod sample_policy;\nuse crate::sample_policy as policy;\n// verus-boundary {dummy_sha} Maps rows and delegates to policy::has_value.\npub fn bad(rows: Vec<Option<u8>>) -> Vec<bool> {{ rows.into_iter().map(other::has_value::<u8>).collect() }}\n"
            ),
            "has_value",
        ),
    ] {
        write_file(&bf_proj, "src/lib.rs", &bad_src);
        let Err(err_neg) = run_gates(
            &bf_proj,
            ".chrono-harness/backend-gates.json",
            "boundary-flow",
        ) else {
            panic!("wrong call `{neg_label}` must be refused (#92 point 1)");
        };
        assert!(
            err_neg.contains(expected_fn),
            "expected `{expected_fn}` in error for `{neg_label}`, got: {err_neg}"
        );
    }

    // Point 4 (negative): a `let`-bound local value (`respond(allowed)` or `out.push(allowed)`) or a
    // function parameter (`fn handle(allowed: bool)`) MUST NOT count as calling `policy::allowed`!
    for (local_label, local_src) in [
        (
            "let_local_passed_to_fn",
            format!(
                "pub mod money;\npub mod other;\npub mod sample_policy;\nfn respond(ok: bool) -> String {{ if ok {{ \"y\".into() }} else {{ \"n\".into() }} }}\n// verus-boundary {dummy_sha} Reads the requested units and delegates approval to sample_policy::allowed.\npub fn handle(units: u8) -> String {{\n    let allowed = units >= 2;\n    respond(allowed)\n}}\n"
            ),
        ),
        (
            "let_local_passed_to_method",
            format!(
                "pub mod money;\npub mod other;\npub mod sample_policy;\n// verus-boundary {dummy_sha} Reads the requested units and delegates approval to sample_policy::allowed.\npub fn handle(units: u8, out: &mut Vec<bool>) {{\n    let allowed = units >= 2;\n    out.push(allowed);\n}}\n"
            ),
        ),
        (
            "param_passed_to_fn",
            format!(
                "pub mod money;\npub mod other;\npub mod sample_policy;\nfn respond(ok: bool) -> String {{ if ok {{ \"y\".into() }} else {{ \"n\".into() }} }}\n// verus-boundary {dummy_sha} Reads the flag and delegates approval to sample_policy::allowed.\npub fn handle(units: u8, allowed: bool) -> String {{\n    let _ = units >= 2;\n    respond(allowed)\n}}\n"
            ),
        ),
        (
            "if_let_body_local_passed_to_fn",
            format!(
                "pub mod money;\npub mod other;\npub mod sample_policy;\nfn respond(ok: bool) -> String {{ if ok {{ \"y\".into() }} else {{ \"n\".into() }} }}\n// verus-boundary {dummy_sha} Reads optional flag and delegates approval to sample_policy::allowed.\npub fn handle(flag: Option<bool>) -> String {{\n    if let Some(allowed) = flag {{ respond(allowed) }} else {{ String::new() }}\n}}\n"
            ),
        ),
        (
            "for_body_local_passed_to_fn",
            format!(
                "pub mod money;\npub mod other;\npub mod sample_policy;\nfn respond(ok: bool) -> String {{ if ok {{ \"y\".into() }} else {{ \"n\".into() }} }}\n// verus-boundary {dummy_sha} Iterates flags and delegates approval to sample_policy::allowed.\npub fn handle(flags: Vec<bool>) -> String {{\n    let mut out = String::new();\n    for allowed in flags {{ out += &respond(allowed); }}\n    out\n}}\n"
            ),
        ),
        (
            "closure_param_passed_to_fn",
            format!(
                "pub mod money;\npub mod other;\npub mod sample_policy;\nfn respond(ok: bool) -> String {{ if ok {{ \"y\".into() }} else {{ \"n\".into() }} }}\n// verus-boundary {dummy_sha} Maps flags and delegates approval to sample_policy::allowed.\npub fn handle(flags: Vec<bool>) -> Vec<String> {{\n    flags.into_iter().map(|allowed| respond(allowed)).collect()\n}}\n"
            ),
        ),
    ] {
        write_file(&bf_proj, "src/lib.rs", &local_src);
        let Err(err_local) = run_gates(
            &bf_proj,
            ".chrono-harness/backend-gates.json",
            "boundary-flow",
        ) else {
            panic!(
                "local/parameter value `{local_label}` must not count as a function call (#92 point 4)"
            );
        };
        assert!(
            err_local.contains("does not call 'allowed'"),
            "expected uncalled 'allowed' for `{local_label}`, got: {err_local}"
        );
    }

    // Point 6 (diagnostics): a refused `mechanical:` reason MUST state explicitly what is missing
    // (word count < 5 vs missing mechanical step verb)!
    write_file(
        &bf_proj,
        "src/lib.rs",
        &format!(
            "pub mod money;\npub mod other;\npub mod sample_policy;\n// verus-boundary {dummy_sha} mechanical: Writes header.\npub fn short_reason(buf: &[u8], out: &mut Vec<u8>) {{ if !buf.is_empty() {{ out.push(1); }} }}\n"
        ),
    );
    let Err(err_short) = run_gates(
        &bf_proj,
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    ) else {
        panic!("2-word mechanical reason must be refused (#92 point 6)");
    };
    assert!(
        err_short.contains("at least 5 words"),
        "refused short mechanical reason must say at least 5 words are required, got: {err_short}"
    );

    write_file(
        &bf_proj,
        "src/lib.rs",
        &format!(
            "pub mod money;\npub mod other;\npub mod sample_policy;\n// verus-boundary {dummy_sha} mechanical: Keeps internal state synchronized across invocations.\npub fn no_verb_reason(buf: &[u8], out: &mut Vec<u8>) {{ if !buf.is_empty() {{ out.push(1); }} }}\n"
        ),
    );
    let Err(err_no_verb) = run_gates(
        &bf_proj,
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    ) else {
        panic!("mechanical reason without mechanical step verb must be refused (#92 point 6)");
    };
    assert!(
        err_no_verb.contains("missing a mechanical step verb"),
        "refused verb-less mechanical reason must state what is missing, got: {err_no_verb}"
    );

    // --- Point 2 (`unit-mutants` custom runner with trailing single colon vs `::other`) ---
    let p2_tmp = tempfile::tempdir().unwrap();
    let p2_proj = p2_tmp.path().join("p2_colon");
    fs::create_dir_all(&p2_proj).unwrap();
    write_file(
        &p2_proj,
        "Cargo.toml",
        "[package]\nname = \"p2_colon\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(&p2_proj, "src/lib.rs", "pub fn val() -> u32 { 10 }\n");
    let custom_runner_rs = p2_tmp.path().join("custom_runner.rs");
    let custom_runner_bin = p2_tmp.path().join("custom_runner");
    fs::write(
        &custom_runner_rs,
        r#"fn main() {
    let src = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    if src.contains("20") {
        eprintln!("FAIL tests::saves: wrong remaining balance");
        std::process::exit(1);
    }
    if src.contains("30") {
        eprintln!("FAIL tests::saves::other: wrong remaining balance");
        std::process::exit(1);
    }
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                custom_runner_rs.to_str().unwrap(),
                "-o",
                custom_runner_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    write_file(
        &p2_proj,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "colon-after-test-name",
                "source": "src/lib.rs",
                "find": "10",
                "replace": "20",
                "test_argv": [custom_runner_bin.to_str().unwrap()],
                "expect_test": "tests::saves",
                "expect_failure_output": "FAIL"
            }]
        })
        .to_string(),
    );
    let ok_colon = run_gates(
        &p2_proj,
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .unwrap_or_else(|e| {
        panic!("`FAIL tests::saves: ...` must kill `tests::saves` (#92 point 2): {e}")
    });
    assert_eq!(ok_colon.results["unit_mutants"]["mutants_killed"], 1);

    write_file(
        &p2_proj,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "double-colon-subpath-not-matched",
                "source": "src/lib.rs",
                "find": "10",
                "replace": "30",
                "test_argv": [custom_runner_bin.to_str().unwrap()],
                "expect_test": "tests::saves",
                "expect_failure_output": "FAIL"
            }]
        })
        .to_string(),
    );
    let Err(err_subpath) = run_gates(
        &p2_proj,
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    ) else {
        panic!("`FAIL tests::saves::other: ...` must NOT match `tests::saves` (#92 point 2)");
    };
    assert!(
        err_subpath.contains("expected test \"tests::saves\" did not fail"),
        "got: {err_subpath}"
    );

    // --- Point 3 (`unit-mutants` nextest retry with >=10 tests where counter is padded `( 1/14)`) ---
    let p3_tmp = tempfile::tempdir().unwrap();
    let p3_bin_dir = p3_tmp.path().join("bin");
    fs::create_dir_all(&p3_bin_dir).unwrap();
    let p3_fake_rs = p3_bin_dir.join("fake_nx14.rs");
    let p3_fake_bin = p3_bin_dir.join("cargo");
    fs::write(
        &p3_fake_rs,
        r#"fn main() {
    let src = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    let mutated = src.contains("balance - 0");
    eprintln!("    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s");
    eprintln!("────────────");
    eprintln!(" Nextest run ID 92929292-9292-4929-8929-929292929292 with nextest profile: default");
    eprintln!("    Starting 14 tests across 1 binary");
    eprintln!("  TRY 1 FAIL [   0.004s] (─────) nx14_fixture tests::first");
    eprintln!("  stdout ───");
    eprintln!("    flaky first try");
    eprintln!("  TRY 2 PASS [   0.004s] ( 1/14) nx14_fixture tests::first");
    for idx in 2..=13 {
        eprintln!("        PASS [   0.002s] ({idx:2}/14) nx14_fixture tests::t{idx:02}");
    }
    if mutated {
        eprintln!("  TRY 1 FAIL [   0.004s] (─────) nx14_fixture tests::persists");
        eprintln!("  TRY 2 FAIL [   0.004s] (14/14) nx14_fixture tests::persists");
        eprintln!("────────────");
        eprintln!("     Summary [   0.025s] 14 tests run: 13 passed (1 flaky), 1 failed, 0 skipped");
        eprintln!("  TRY 2 FAIL [   0.004s] (14/14) nx14_fixture tests::persists");
        eprintln!("error: test run failed");
        std::process::exit(100);
    }
    eprintln!("        PASS [   0.002s] (14/14) nx14_fixture tests::persists");
    eprintln!("────────────");
    eprintln!("     Summary [   0.020s] 14 tests run: 14 passed (1 flaky), 0 skipped");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                p3_fake_rs.to_str().unwrap(),
                "-o",
                p3_fake_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let p3_proj = p3_tmp.path().join("nx14_proj");
    let p3_state = p3_tmp.path().join("flaky_state");
    fs::create_dir_all(&p3_proj).unwrap();
    fs::create_dir_all(&p3_state).unwrap();
    write_file(
        &p3_proj,
        "Cargo.toml",
        "[package]\nname = \"nx14_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    let mut extra_tests = String::new();
    for idx in 2..=13 {
        extra_tests.push_str(&format!(
            "    #[test]\n    fn t{idx:02}() {{ assert_eq!(1, 1); }}\n"
        ));
    }
    write_file(
        &p3_proj,
        "src/lib.rs",
        &format!(
            r#"pub fn sub_one(balance: u32) -> u32 {{
    balance - 1
}}

#[cfg(test)]
mod tests {{
    #[test]
    fn first() {{
        let marker = std::path::PathBuf::from({state_dir:?}).join(
            std::env::current_dir()
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .as_ref(),
        );
        if !marker.exists() {{
            std::fs::write(&marker, "tried").unwrap();
            panic!("first attempt fails, second attempt passes");
        }}
    }}

    #[test]
    fn persists() {{
        assert_eq!(super::sub_one(5), 4);
    }}

{extra_tests}}}
"#,
            state_dir = p3_state.to_str().unwrap()
        ),
    );
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile"])
            .current_dir(&p3_proj)
            .status()
            .unwrap()
            .success()
    );

    let has_real_nx = Command::new("cargo")
        .args(["nextest", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    let mut p3_runners: Vec<(&str, &str)> = vec![("standin_nx14", p3_fake_bin.to_str().unwrap())];
    if has_real_nx {
        p3_runners.push(("real_nx14", "cargo"));
    }
    for (rlabel, cprog) in p3_runners {
        // (a) Clean baseline where `first` passes on retry (`( 1/14)`) and `persists` fails on mutant -> KILLED!
        let _ = fs::remove_dir_all(&p3_state);
        fs::create_dir_all(&p3_state).unwrap();
        write_file(
            &p3_proj,
            ".chrono-harness/backend-gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [
                    {
                        "id": "flaky-first-on-baseline-and-persists-killed",
                        "source": "src/lib.rs",
                        "find": "balance - 1",
                        "replace": "balance - 0",
                        "test_argv": [cprog, "nextest", "run", "--locked", "--no-fail-fast", "--retries", "1"],
                        "expect_test": "persists"
                    }
                ]
            })
            .to_string(),
        );
        let ok_nx14 = run_gates(&p3_proj, ".chrono-harness/backend-gates.json", "unit-mutants")
            .unwrap_or_else(|e| {
                panic!("14-test nextest run with `( 1/14)` retry pass must accept baseline and kill `persists` ({rlabel}, #92 point 3): {e}")
            });
        assert_eq!(ok_nx14.results["unit_mutants"]["mutants_killed"], 1);

        // (b) Even when `expect_test` IS `first` (which passed on retry `( 1/14)` while only `persists` failed!),
        //     baseline for `first` MUST pass, and the mutant MUST be refused because `first` passed in the end!
        let _ = fs::remove_dir_all(&p3_state);
        fs::create_dir_all(&p3_state).unwrap();
        write_file(
            &p3_proj,
            ".chrono-harness/backend-gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [
                    {
                        "id": "first-passed-on-retry-must-not-count-as-killed",
                        "source": "src/lib.rs",
                        "find": "balance - 1",
                        "replace": "balance - 0",
                        "test_argv": [cprog, "nextest", "run", "--locked", "--no-fail-fast", "--retries", "1"],
                        "expect_test": "first"
                    }
                ]
            })
            .to_string(),
        );
        let Err(err_first) = run_gates(
            &p3_proj,
            ".chrono-harness/backend-gates.json",
            "unit-mutants",
        ) else {
            panic!(
                "`first` passed on retry `( 1/14)` so mutant expecting `first` must be refused ({rlabel}, #92 point 3)"
            );
        };
        assert!(
            err_first.contains("expected test \"first\" did not fail"),
            "expected `first` did-not-fail refusal (not baseline refusal!) for {rlabel}, got: {err_first}"
        );
    }

    // --- Point 5 (`proof-controls` when two methods in one file share the same name `allowed`) ---
    let p5_tmp = tempfile::tempdir().unwrap();
    let p5_proj = p5_tmp.path().join("p5_dup_methods");
    fs::create_dir_all(&p5_proj).unwrap();
    write_file(
        &p5_proj,
        "Cargo.toml",
        "[package]\nname = \"p5_dup\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &p5_proj,
        "src/lib.rs",
        r#"use vstd::prelude::*;

verus! {

pub struct Booking(pub u32);
pub struct Refund(pub u32);

impl Booking {
    pub fn allowed(&self) -> (ok: bool)
        ensures ok == (self.0 >= 5),
    {
        self.0 >= 5
    }
}

impl Refund {
    pub fn allowed(&self) -> (ok: bool)
        ensures ok == (self.0 >= 10),
    {
        self.0 >= 10
    }
}

} // verus!
"#,
    );
    let fake_verus_rs = p5_tmp.path().join("fake_verus_dup.rs");
    let fake_verus_bin = p5_tmp.path().join("fake_verus_dup");
    fs::write(
        &fake_verus_rs,
        r#"fn main() {
    let src = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    for (idx, line) in src.lines().enumerate() {
        let line_no = idx + 1;
        if line.contains("self.0 >= 1 /* BAD_BOOKING */") || line.contains("self.0 >= 2 /* BAD_REFUND */") {
            eprintln!("error: postcondition not satisfied");
            eprintln!("  --> src/lib.rs:{line_no}:9");
            eprintln!("   |");
            eprintln!("{line_no:2} | {line}");
            eprintln!("   |         ^^^^ postcondition not satisfied");
            eprintln!("error: aborting due to 1 previous error");
            println!("{{\"verification-results\":{{\"encountered-vir-error\":false,\"success\":false,\"verified\":1,\"errors\":1}}}}");
            std::process::exit(1);
        }
    }
    println!("{{\"verification-results\":{{\"encountered-vir-error\":false,\"success\":true,\"verified\":2,\"errors\":0}}}}");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                fake_verus_rs.to_str().unwrap(),
                "-o",
                fake_verus_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let mut verus_bins = vec![fake_verus_bin.to_str().unwrap().to_owned()];
    if let Ok(out) = Command::new("verus").arg("--version").output()
        && out.status.success()
    {
        verus_bins.push("verus".to_owned());
    }
    for vbin in verus_bins {
        write_file(
            &p5_proj,
            ".chrono-harness/backend-gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "proof_controls": [
                    {
                        "id": "ctrl-booking-allowed",
                        "source": "src/lib.rs",
                        "root": "src/lib.rs",
                        "function": "allowed",
                        "find": "self.0 >= 5\n    }",
                        "replace": "self.0 >= 1 /* BAD_BOOKING */\n    }",
                        "expect_output": "postcondition not satisfied",
                        "verus": vbin
                    },
                    {
                        "id": "ctrl-refund-allowed",
                        "source": "src/lib.rs",
                        "root": "src/lib.rs",
                        "function": "allowed",
                        "find": "self.0 >= 10\n    }",
                        "replace": "self.0 >= 2 /* BAD_REFUND */\n    }",
                        "expect_output": "postcondition not satisfied",
                        "verus": vbin
                    }
                ]
            })
            .to_string(),
        );
        let ok_dup = run_gates(&p5_proj, ".chrono-harness/backend-gates.json", "proof-controls")
            .unwrap_or_else(|e| {
                panic!("both Booking::allowed and Refund::allowed proof controls must pass with {vbin} (#92 point 5): {e}")
            });
        assert_eq!(ok_dup.results["proof_controls"]["controls_verified"], 2);
    }
}

#[test]
fn issue_98_patch_test_passes_under_package_cache_lock_and_rejects_real_warnings() {
    let tmp = tempfile::tempdir().unwrap();
    let upstream_git = tmp.path().join("upstream_edge_git");
    write_file(
        &upstream_git,
        "Cargo.toml",
        "[package]\nname = \"edge_store\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(&upstream_git, "src/lib.rs", "");
    for git_args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=PatchFixture",
            "-c",
            "user.email=patch@example.invalid",
            "commit",
            "-q",
            "--no-gpg-sign",
            "-m",
            "init",
        ],
    ] {
        assert!(
            Command::new("git")
                .args(git_args)
                .current_dir(&upstream_git)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .unwrap()
                .success()
        );
    }
    let patch_git_url = format!("file://{}", upstream_git.display());
    let pws = tmp.path().join("ws");
    fs::create_dir_all(&pws).unwrap();
    write_file(
        &pws,
        "Cargo.toml",
        &format!(
            "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n\n[patch.{patch_git_url:?}]\nedge_store = {{ path = \"b\" }}\n"
        ),
    );
    let clean_a_toml = format!(
        "[package]\nname = \"domain\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nedge_store = {{ git = {patch_git_url:?} }}\n"
    );
    write_file(&pws, "a/Cargo.toml", &clean_a_toml);
    write_file(&pws, "a/src/lib.rs", "");
    write_file(
        &pws,
        "b/Cargo.toml",
        "[package]\nname = \"edge_store\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(&pws, "b/src/lib.rs", "");

    let shared_cargo_home = tmp.path().join("contended_cargo_home");
    fs::create_dir_all(&shared_cargo_home).unwrap();
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile"])
            .current_dir(&pws)
            .env("CARGO_HOME", &shared_cargo_home)
            .env("CARGO_TERM_COLOR", "never")
            .env("CARGO_TERM_QUIET", "false")
            .env("CARGO_NET_OFFLINE", "false")
            .status()
            .unwrap()
            .success()
    );

    // Compile a small helper binary that holds an exclusive OS `flock(LOCK_EX)` on
    // `$CARGO_HOME/.package-cache` (the exact lock Cargo acquires during `cargo metadata`),
    // forcing Cargo to emit `"    Blocking waiting for file lock on package cache"` on stderr!
    let locker_rs = tmp.path().join("hold_cargo_lock.rs");
    let locker_bin = tmp.path().join("hold_cargo_lock");
    fs::write(
        &locker_rs,
        r#"use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::thread;
use std::time::Duration;

unsafe extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let lock_path = &args[1];
    let ready_path = &args[2];
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(lock_path)
        .expect("open .package-cache");
    let rc = unsafe { flock(f.as_raw_fd(), 2 /* LOCK_EX */) };
    assert_eq!(rc, 0, "flock LOCK_EX failed");
    std::fs::write(ready_path, "locked").expect("write ready marker");
    thread::sleep(Duration::from_millis(350));
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                locker_rs.to_str().unwrap(),
                "-o",
                locker_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let lock_file = shared_cargo_home.join(".package-cache");
    let ready_file = tmp.path().join("lock_ready");
    let mut holder = Command::new(&locker_bin)
        .args([lock_file.to_str().unwrap(), ready_file.to_str().unwrap()])
        .spawn()
        .expect("spawn lock holder");
    while !ready_file.exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let contended_meta = Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--offline",
            "--manifest-path",
            "Cargo.toml",
        ])
        .current_dir(&pws)
        .env("CARGO_HOME", &shared_cargo_home)
        .env("CARGO_TERM_COLOR", "never")
        .env("CARGO_TERM_QUIET", "false")
        .output()
        .expect("run cargo metadata while .package-cache lock is held");
    let _ = holder.wait();

    let contended_stderr = String::from_utf8_lossy(&contended_meta.stderr);
    assert!(
        contended_meta.status.success(),
        "cargo metadata must succeed once lock releases: {contended_stderr}"
    );
    assert!(
        contended_stderr.contains("Blocking waiting for file lock"),
        "expected Cargo lock-wait message on stderr while .package-cache was locked, got: {contended_stderr:?}"
    );
    assert!(
        !has_unexpected_cargo_stderr(&contended_stderr),
        "package-cache lock message must not be treated as a real warning (#98 point 2), got: {contended_stderr:?}"
    );

    // Conversely, a real Cargo manifest warning (`warning: profiles for the non root package will be ignored...`) MUST still fail!
    write_file(
        &pws,
        "a/Cargo.toml",
        &format!("{clean_a_toml}\n[profile.release]\nlto = false\n"),
    );
    let warn_meta = Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--offline",
            "--manifest-path",
            "Cargo.toml",
        ])
        .current_dir(&pws)
        .env("CARGO_HOME", &shared_cargo_home)
        .env("CARGO_TERM_COLOR", "never")
        .env("CARGO_TERM_QUIET", "false")
        .output()
        .expect("run cargo metadata with unused manifest key warning");
    let warn_stderr = String::from_utf8_lossy(&warn_meta.stderr);
    assert!(
        warn_meta.status.success() && warn_stderr.contains("warning:"),
        "expected real Cargo warning on stderr, got: {warn_stderr:?}"
    );
    assert!(
        has_unexpected_cargo_stderr(&warn_stderr),
        "real Cargo warning must still be flagged by has_unexpected_cargo_stderr (#98 point 2), got: {warn_stderr:?}"
    );
}

#[test]
fn issue_102_anchored_crate_aliases_and_custom_runner_colon_messages() {
    let sha = "e".repeat(64);

    // --- Point 1: `crate::`, `self::`, and `super::` paths in `<reason>` or in `use` targets
    //     must NEVER be re-expanded through local `use ... as ...` aliases! ---
    let p1_tmp = tempfile::tempdir().unwrap();
    let p1_dir = p1_tmp.path();
    write_file(
        p1_dir,
        "Cargo.toml",
        r#"[package]
name = "alias-anchor-demo"
version = "0.1.0"
edition = "2021"
"#,
    );
    write_file(
        p1_dir,
        "src/policy.rs",
        r#"vstd::prelude::verus! {
pub fn allowed(age: u8) -> (ok: bool)
    ensures ok == (age >= 18),
{
    age >= 18
}
}
"#,
    );
    write_file(
        p1_dir,
        "src/legacy.rs",
        r#"pub fn allowed(age: u8) -> bool {
    age >= 1
}
"#,
    );
    write_file(
        p1_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );

    // 1a. Exact reproducer from #102 point 1:
    //     `use crate::legacy as policy;` + reason `crate::policy::allowed` + call `policy::allowed(age)` -> MUST FAIL!
    write_file(
        p1_dir,
        "src/lib.rs",
        &format!(
            r#"pub mod legacy;
pub mod policy;

use crate::legacy as policy_alias_check;
use crate::legacy as policy;

// verus-boundary {sha} Reads age and delegates admission to crate::policy::allowed.
pub fn admit(age: u8) -> bool {{
    let _ = policy_alias_check::allowed;
    policy::allowed(age)
}}
"#
        ),
    );
    let err_crate_alias = run_gates(
        p1_dir,
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("use crate::legacy as policy calling policy::allowed must NOT satisfy crate::policy::allowed (#102 point 1)");
    assert!(
        err_crate_alias.contains("admit") && err_crate_alias.contains("allowed"),
        "expected refusal naming admit/allowed, got: {err_crate_alias}"
    );

    // 1b. `self::` and `super::` paths in `<reason>` must also NOT expand through local aliases!
    write_file(
        p1_dir,
        "src/lib.rs",
        &format!(
            r#"pub mod legacy;
pub mod policy;

mod sub {{
    use super::legacy as policy;

    // verus-boundary {sha} Reads age and delegates admission to super::policy::allowed.
    pub fn admit_super(age: u8) -> bool {{
        policy::allowed(age)
    }}
}}
"#
        ),
    );
    let err_super = run_gates(
        p1_dir,
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("super::policy::allowed in reason must not expand through local alias `use super::legacy as policy` (#102 point 1)");
    assert!(
        err_super.contains("admit_super") && err_super.contains("allowed"),
        "expected admit_super/allowed refusal, got: {err_super}"
    );

    write_file(
        p1_dir,
        "src/lib.rs",
        &format!(
            r#"pub mod legacy;
pub mod policy;

use self::legacy as policy_local;

mod inner {{
    pub mod policy {{
        pub fn dummy() {{}}
    }}
    pub mod legacy {{
        pub fn allowed(age: u8) -> bool {{ age > 0 }}
    }}
    use self::legacy as policy;

    // verus-boundary {sha} Reads age and delegates admission to self::policy::allowed.
    pub fn admit_self(age: u8) -> bool {{
        policy::allowed(age)
    }}
}}
"#
        ),
    );
    let err_self = run_gates(
        p1_dir,
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("self::policy::allowed in reason must not expand through local alias `use self::legacy as policy` (#102 point 1)");
    assert!(
        err_self.contains("admit_self") && err_self.contains("allowed"),
        "expected admit_self/allowed refusal, got: {err_self}"
    );

    // 1c. Second sentence of #102 point 1: an import TARGET that starts with `crate::`, `self::`, or `super::`
    //     does NOT depend on another local alias in the same file (`use crate::policy as legacy; use crate::legacy as adm;`)!
    write_file(
        p1_dir,
        "src/lib.rs",
        &format!(
            r#"pub mod legacy;
pub mod policy;

use crate::policy as legacy;
use crate::legacy as adm;

// verus-boundary {sha} Reads age and delegates admission to crate::policy::allowed.
pub fn admit(age: u8) -> bool {{
    let _ = legacy::allowed;
    adm::allowed(age)
}}
"#
        ),
    );
    let err_target_anchor = run_gates(
        p1_dir,
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect_err("anchored import target `use crate::legacy as adm` must not chain into `use crate::policy as legacy` (#102 point 1)");
    assert!(
        err_target_anchor.contains("admit") && err_target_anchor.contains("allowed"),
        "expected admit/allowed refusal on anchored import target, got: {err_target_anchor}"
    );

    // 1d. Valid aliases from #92 and PR #95 (`use crate::policy as adm;`, `use crate::policy::allowed as check;`,
    //     and chained local alias `use crate::policy as adm; use adm::allowed;`) must STILL PASS!
    write_file(
        p1_dir,
        "src/lib.rs",
        &format!(
            r#"pub mod legacy;
pub mod policy;

pub mod via_mod_alias {{
    use crate::policy as adm;

    // verus-boundary {sha} Reads age and delegates admission to crate::policy::allowed.
    pub fn admit_mod(age: u8) -> bool {{
        adm::allowed(age)
    }}
}}

pub mod via_fn_alias {{
    use crate::policy::allowed as check;

    // verus-boundary {sha} Reads age and delegates admission to policy::allowed.
    pub fn admit_fn(age: u8) -> bool {{
        check(age)
    }}
}}

pub mod via_chained_local_alias {{
    use crate::policy as adm;
    use adm::allowed;

    // verus-boundary {sha} Reads age and delegates admission to adm::allowed.
    pub fn admit_chained(age: u8) -> bool {{
        allowed(age)
    }}
}}
"#
        ),
    );
    run_gates(
        p1_dir,
        ".chrono-harness/backend-gates.json",
        "boundary-flow",
    )
    .expect(
        "valid module, function, and chained local aliases from #92 must still pass (#102 point 1)",
    );

    // --- Point 2: Custom runner failure message words after the first single `:` must NOT count as `expect_test`,
    //     while `FAIL tests::saves: ...` from #92 must still work! ---
    let p2_tmp = tempfile::tempdir().unwrap();
    let p2_dir = p2_tmp.path();
    write_file(p2_dir, "src/lib.rs", "pub fn compute_fee() -> u32 { 10 }\n");
    let runner_src = p2_dir.join("runner.rs");
    let runner_bin = p2_dir.join("runner_bin");
    fs::write(
        &runner_src,
        r#"fn main() {
    let src = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    if src.contains("10") {
        println!("PASS fee");
        println!("PASS payment");
        println!("PASS tests::saves");
        std::process::exit(0);
    }
    if src.contains("20") {
        println!("PASS fee");
        println!("FAIL payment: unexpected fee: 20");
        std::process::exit(1);
    }
    println!("PASS fee");
    println!("FAIL tests::saves: assertion failed (unexpected fee: 30)");
    std::process::exit(1);
}
"#,
    )
    .unwrap();
    let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    assert!(
        Command::new(rustc_bin)
            .args([
                runner_src.to_str().unwrap(),
                "-o",
                runner_bin.to_str().unwrap()
            ])
            .status()
            .unwrap()
            .success()
    );

    // 2a. `PASS fee\nFAIL payment: unexpected fee: 20` with `"expect_test": "fee"` -> MUST BE REFUSED!
    write_file(
        p2_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "fee-in-other-message",
                "source": "src/lib.rs",
                "find": "10",
                "replace": "20",
                "test_argv": [runner_bin.to_str().unwrap()],
                "expect_test": "fee",
                "expect_failure_output": "FAIL"
            }]
        })
        .to_string(),
    );
    let err_fee_msg = run_gates(
        p2_dir,
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect_err("word `fee` inside `FAIL payment: unexpected fee: 20` must not count as killing `fee` (#102 point 2)");
    assert!(
        err_fee_msg.contains("fee-in-other-message") && err_fee_msg.contains("fee"),
        "expected refusal for surviving `fee`, got: {err_fee_msg}"
    );

    // 2b. `FAIL payment: unexpected fee: 20` with `"expect_test": "payment"`, AND
    //     `FAIL tests::saves: ...` with `"expect_test": "saves"` and `"expect_test": "tests::saves"` -> MUST PASS!
    write_file(
        p2_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [
                {
                    "id": "killed-by-payment",
                    "source": "src/lib.rs",
                    "find": "10",
                    "replace": "20",
                    "test_argv": [runner_bin.to_str().unwrap()],
                    "expect_test": "payment",
                    "expect_failure_output": "FAIL"
                },
                {
                    "id": "killed-by-tests-saves-full",
                    "source": "src/lib.rs",
                    "find": "10",
                    "replace": "30",
                    "test_argv": [runner_bin.to_str().unwrap()],
                    "expect_test": "tests::saves",
                    "expect_failure_output": "FAIL"
                },
                {
                    "id": "killed-by-tests-saves-short",
                    "source": "src/lib.rs",
                    "find": "10",
                    "replace": "30",
                    "test_argv": [runner_bin.to_str().unwrap()],
                    "expect_test": "saves",
                    "expect_failure_output": "FAIL"
                }
            ]
        })
        .to_string(),
    );
    let ok_p2 = run_gates(
        p2_dir,
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect("exact test before first single colon (`payment` and `tests::saves`) must pass (#102 point 2)");
    assert_eq!(ok_p2.results["unit_mutants"]["mutants_killed"], 3);

    // 2c. PR #103 Review Point 1: all 5 colon-before-name formats (Go, Python unittest, HH:MM:SS,
    //     ISO-8601 timestamp, and `payments: test fee FAILED`) must kill the mutant, while
    //     `FAIL payment: unexpected fee: 20`, `FAIL: payment: unexpected fee 20`, and
    //     `payment FAILED: fee was 20` must stay refused for `fee`!
    let fmt_runner_src = p2_dir.join("fmt_runner.rs");
    let fmt_runner_bin = p2_dir.join("fmt_runner_bin");
    fs::write(
        &fmt_runner_src,
        r#"fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let src = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    if src.contains("10") {
        println!("PASS TestFee");
        println!("PASS test_fee");
        println!("PASS fee");
        println!("PASS payment");
        std::process::exit(0);
    }
    match mode.as_str() {
        "go" => println!("--- FAIL: TestFee (0.00s)"),
        "py" => println!("FAIL: test_fee (tests.TestFee)"),
        "clock" => println!("12:00:01 FAIL fee"),
        "iso" => println!("[2026-12-30T00:30:01Z] FAIL fee"),
        "suite_prefix" => println!("payments: test fee FAILED"),
        "neg_no_colon_marker" => println!("FAIL payment: unexpected fee: 20"),
        "neg_colon_marker" => println!("FAIL: payment: unexpected fee 20"),
        "neg_suffix_marker" => println!("payment FAILED: fee was 20"),
        other => panic!("unknown mode {}", other),
    }
    std::process::exit(1);
}
"#,
    )
    .unwrap();
    let rustc_bin2 = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    assert!(
        Command::new(rustc_bin2)
            .args([
                fmt_runner_src.to_str().unwrap(),
                "-o",
                fmt_runner_bin.to_str().unwrap()
            ])
            .status()
            .unwrap()
            .success()
    );

    write_file(
        p2_dir,
        ".chrono-harness/backend-gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [
                {
                    "id": "go-fail-colon",
                    "source": "src/lib.rs",
                    "find": "10",
                    "replace": "21",
                    "test_argv": [fmt_runner_bin.to_str().unwrap(), "go"],
                    "expect_test": "TestFee",
                    "expect_failure_output": "FAIL"
                },
                {
                    "id": "py-fail-colon",
                    "source": "src/lib.rs",
                    "find": "10",
                    "replace": "22",
                    "test_argv": [fmt_runner_bin.to_str().unwrap(), "py"],
                    "expect_test": "test_fee",
                    "expect_failure_output": "FAIL"
                },
                {
                    "id": "clock-timestamp-fail",
                    "source": "src/lib.rs",
                    "find": "10",
                    "replace": "23",
                    "test_argv": [fmt_runner_bin.to_str().unwrap(), "clock"],
                    "expect_test": "fee",
                    "expect_failure_output": "FAIL"
                },
                {
                    "id": "iso-timestamp-fail",
                    "source": "src/lib.rs",
                    "find": "10",
                    "replace": "24",
                    "test_argv": [fmt_runner_bin.to_str().unwrap(), "iso"],
                    "expect_test": "fee",
                    "expect_failure_output": "FAIL"
                },
                {
                    "id": "suite-prefix-failed",
                    "source": "src/lib.rs",
                    "find": "10",
                    "replace": "25",
                    "test_argv": [fmt_runner_bin.to_str().unwrap(), "suite_prefix"],
                    "expect_test": "fee",
                    "expect_failure_output": "FAILED"
                }
            ]
        })
        .to_string(),
    );
    let ok_5_lines = run_gates(
        p2_dir,
        ".chrono-harness/backend-gates.json",
        "unit-mutants",
    )
    .expect("all 5 colon-before-name formats must kill their expected mutant (PR #103 review point 1)");
    assert_eq!(ok_5_lines.results["unit_mutants"]["mutants_killed"], 5);

    for (mode, marker) in [
        ("neg_no_colon_marker", "FAIL"),
        ("neg_colon_marker", "FAIL"),
        ("neg_suffix_marker", "FAILED"),
    ] {
        write_file(
            p2_dir,
            ".chrono-harness/backend-gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": format!("refuse-{mode}"),
                    "source": "src/lib.rs",
                    "find": "10",
                    "replace": "29",
                    "test_argv": [fmt_runner_bin.to_str().unwrap(), mode],
                    "expect_test": "fee",
                    "expect_failure_output": marker
                }]
            })
            .to_string(),
        );
        let err_neg = run_gates(p2_dir, ".chrono-harness/backend-gates.json", "unit-mutants")
            .expect_err("message word `fee` must stay refused (PR #103 review point 1)");
        assert!(
            err_neg.contains(&format!("refuse-{mode}")),
            "expected refusal for {mode}, got: {err_neg}"
        );
    }
}

#[test]
fn issue_105_markers_containing_test_name_angle_ufcs_commented_use_cargo_quiet_and_review_doc() {
    let sha = "a".repeat(64);
    let ws = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap();

    // --- Point 5: `skills/interrogate/references/change-review.md` agrees with `guidelines/delivery-and-ops.md` ---
    let review_md =
        fs::read_to_string(ws.join("skills/interrogate/references/change-review.md")).unwrap();
    assert!(
        !review_md.contains("Compare against latest `dev`"),
        "change-review.md must not hardcode `dev` (#105 point 5): {review_md}"
    );
    assert!(
        review_md.contains("base branch of the pull request")
            && review_md.contains("target_branch"),
        "change-review.md must reference the pull request base branch and configured target_branch (#105 point 5)"
    );

    // --- Point 1: `unit-mutants` markers that contain `expect_test` MUST kill, while markers naming
    //     a prefix of a longer test (`TestFee` vs `TestFeeTotal`) or another test MUST stay refused! ---
    let p1_tmp = tempfile::tempdir().unwrap();
    let p1_dir = p1_tmp.path();
    write_file(p1_dir, "fee.txt", "10\n");
    let m_runner_rs = p1_dir.join("marker_runner.rs");
    let m_runner_bin = p1_dir.join("marker_runner");
    fs::write(
        &m_runner_rs,
        r#"fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let txt = std::fs::read_to_string("fee.txt").unwrap_or_default();
    if txt.contains("10") {
        println!("PASS TestFee");
        println!("PASS test_fee");
        println!("PASS fee");
        println!("PASS tests::fee");
        std::process::exit(0);
    }
    match mode.as_str() {
        "go" => println!("--- FAIL: TestFee (0.00s)"),
        "unittest" => println!("FAIL: test_fee (tests.TestFee)"),
        "pytest" => println!("FAILED tests/test_pay.py::test_fee"),
        "tap" => println!("not ok 1 - fee"),
        "cargo_wrap" => println!("test tests::fee ... FAILED"),
        "longer_name" => println!("--- FAIL: TestFeeTotal (0.00s)"),
        "other_msg_colon" => println!("FAIL: payment: unexpected fee 20"),
        other => panic!("unknown mode {}", other),
    }
    std::process::exit(1);
}
"#,
    )
    .unwrap();
    let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    assert!(
        Command::new(rustc_bin)
            .args([
                m_runner_rs.to_str().unwrap(),
                "-o",
                m_runner_bin.to_str().unwrap()
            ])
            .status()
            .unwrap()
            .success()
    );

    write_file(
        p1_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [
                {
                    "id": "go-short-marker",
                    "source": "fee.txt",
                    "find": "10",
                    "replace": "20",
                    "test_argv": [m_runner_bin.to_str().unwrap(), "go"],
                    "expect_test": "TestFee",
                    "expect_failure_output": "--- FAIL:"
                },
                {
                    "id": "go-marker-with-name",
                    "source": "fee.txt",
                    "find": "10",
                    "replace": "20",
                    "test_argv": [m_runner_bin.to_str().unwrap(), "go"],
                    "expect_test": "TestFee",
                    "expect_failure_output": "--- FAIL: TestFee"
                },
                {
                    "id": "unittest-marker-with-name",
                    "source": "fee.txt",
                    "find": "10",
                    "replace": "20",
                    "test_argv": [m_runner_bin.to_str().unwrap(), "unittest"],
                    "expect_test": "test_fee",
                    "expect_failure_output": "FAIL: test_fee"
                },
                {
                    "id": "pytest-marker-with-name",
                    "source": "fee.txt",
                    "find": "10",
                    "replace": "20",
                    "test_argv": [m_runner_bin.to_str().unwrap(), "pytest"],
                    "expect_test": "test_fee",
                    "expect_failure_output": "FAILED tests/test_pay.py::test_fee"
                },
                {
                    "id": "tap-marker-with-name",
                    "source": "fee.txt",
                    "find": "10",
                    "replace": "20",
                    "test_argv": [m_runner_bin.to_str().unwrap(), "tap"],
                    "expect_test": "fee",
                    "expect_failure_output": "not ok 1 - fee"
                },
                {
                    "id": "cargo-wrapper-marker-with-name",
                    "source": "fee.txt",
                    "find": "10",
                    "replace": "20",
                    "test_argv": [m_runner_bin.to_str().unwrap(), "cargo_wrap"],
                    "expect_test": "tests::fee",
                    "expect_failure_output": "test tests::fee ... FAILED"
                }
            ]
        })
        .to_string(),
    );
    let ok_p1 = run_gates(p1_dir, "gates.json", "unit-mutants")
        .expect("markers containing expect_test must kill (#105 point 1)");
    assert_eq!(ok_p1.results["unit_mutants"]["mutants_killed"], 6);

    // Negative 1a: marker `--- FAIL: TestFee` against line `--- FAIL: TestFeeTotal (0.00s)` MUST stay refused!
    for (neg_id, mode, exp_test, marker) in [
        (
            "longer-test-name",
            "longer_name",
            "TestFee",
            "--- FAIL: TestFee",
        ),
        (
            "other-test-marker",
            "other_msg_colon",
            "fee",
            "FAIL: payment",
        ),
    ] {
        write_file(
            p1_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": neg_id,
                    "source": "fee.txt",
                    "find": "10",
                    "replace": "20",
                    "test_argv": [m_runner_bin.to_str().unwrap(), mode],
                    "expect_test": exp_test,
                    "expect_failure_output": marker
                }]
            })
            .to_string(),
        );
        let err_p1 = run_gates(p1_dir, "gates.json", "unit-mutants")
            .expect_err("longer or other test name must be refused even when marker matches prefix (#105 point 1)");
        assert!(err_p1.contains(neg_id), "got: {err_p1}");
    }

    // --- Point 2: `<Type>::f`, `<Type as Trait>::f`, and `<Type<1>>::f` for a wrong type are refused,
    //     while `<policy::Rules>::allowed` (and `<policy::Rules as Trait>::allowed`) for the right type pass! ---
    let p2_tmp = tempfile::tempdir().unwrap();
    let p2_dir = p2_tmp.path();
    write_file(
        p2_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );
    let ufcs_header = r#"pub mod policy {
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (level >= 2)))]
    pub fn allowed(level: u8) -> bool {
        level >= 2
    }
    pub struct Rules;
    impl Rules {
        #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (level >= 2)))]
        pub fn allowed(level: u8) -> bool {
            level >= 2
        }
    }
}
pub trait Check {
    fn allowed(level: u8) -> bool;
}
impl Check for policy::Rules {
    fn allowed(level: u8) -> bool {
        policy::Rules::allowed(level)
    }
}
pub struct Legacy;
impl Check for Legacy {
    fn allowed(level: u8) -> bool {
        level > 0
    }
}
pub struct Limit;
impl Limit {
    pub fn allowed(level: u8) -> bool {
        level > 0
    }
}
pub struct Min<const N: u8>;
impl<const N: u8> Min<N> {
    pub fn allowed(level: u8) -> bool {
        level >= N
    }
}
"#;

    for wrong_call in [
        "<Legacy as Check>::allowed(level)",
        "<Limit>::allowed(level)",
        "<Min<1>>::allowed(level)",
    ] {
        write_file(
            p2_dir,
            "src/lib.rs",
            &format!(
                "{ufcs_header}\n// verus-boundary {sha} Checks the level and delegates to crate::policy::allowed.\npub fn gate(level: u8) -> bool {{\n    {wrong_call}\n}}\n"
            ),
        );
        let err_ufcs = run_gates(p2_dir, "gates.json", "boundary-flow")
            .expect_err("wrong angle-bracketed type call must be refused (#105 point 2)");
        assert!(
            err_ufcs.contains("gate") && err_ufcs.contains("allowed"),
            "expected gate/allowed refusal for `{wrong_call}`, got: {err_ufcs}"
        );
    }

    write_file(
        p2_dir,
        "src/lib.rs",
        &format!(
            "{ufcs_header}\n// verus-boundary {sha} Checks the level and delegates to policy::Rules::allowed.\npub fn gate_direct(level: u8) -> bool {{\n    <policy::Rules>::allowed(level)\n}}\n\n// verus-boundary {sha} Checks the level and delegates to policy::Rules::allowed.\npub fn gate_trait(level: u8) -> bool {{\n    <policy::Rules as Check>::allowed(level)\n}}\n"
        ),
    );
    run_gates(p2_dir, "gates.json", "boundary-flow")
        .expect("correct `<policy::Rules>::allowed` and `<policy::Rules as Check>::allowed` must pass (#105 point 2)");

    // --- Point 3: Comments inside grouped `use` declarations ---
    let p3_tmp = tempfile::tempdir().unwrap();
    let p3_dir = p3_tmp.path();
    write_file(
        p3_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );
    // 3a. Wrong grouped import with line comment -> MUST BE REFUSED!
    write_file(
        p3_dir,
        "src/lib.rs",
        &format!(
            r#"pub mod policy {{
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (level >= 2)))]
    pub fn allowed(level: u8) -> bool {{
        level >= 2
    }}
}}
pub mod legacy {{
    pub type Level = u8;
    pub fn allowed(level: Level) -> bool {{
        level > 0
    }}
}}
use crate::legacy::{{
    Level,
    // Kept for older clients.
    allowed,
}};
// verus-boundary {sha} Checks the level and delegates to crate::policy::allowed.
pub fn gate(level: Level) -> bool {{
    allowed(level)
}}
"#
        ),
    );
    let err_comment_use = run_gates(p3_dir, "gates.json", "boundary-flow")
        .expect_err("wrong grouped import with comment must be refused (#105 point 3)");
    assert!(
        err_comment_use.contains("gate") && err_comment_use.contains("allowed"),
        "got: {err_comment_use}"
    );

    // 3b. Correct renamed grouped imports with line and block comments -> MUST PASS!
    write_file(
        p3_dir,
        "src/lib.rs",
        &format!(
            r#"pub mod policy {{
    pub type Level = u8;
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (level >= 2)))]
    pub fn allowed(level: Level) -> bool {{
        level >= 2
    }}
}}
pub mod by_fn_alias {{
    use crate::policy::{{
        Level,
        // Renamed for clarity.
        allowed as may,
    }};
    // verus-boundary {sha} Checks the level and delegates to crate::policy::allowed.
    pub fn gate_fn(level: Level) -> bool {{
        may(level)
    }}
}}
pub mod by_mod_alias {{
    use crate::{{
        /* Module alias with block comment */
        policy as rules,
    }};
    // verus-boundary {sha} Checks the level and delegates to crate::policy::allowed.
    pub fn gate_mod(level: u8) -> bool {{
        rules::allowed(level)
    }}
}}
"#
        ),
    );
    run_gates(p3_dir, "gates.json", "boundary-flow").expect(
        "correct renamed grouped imports with line/block comments must pass (#105 point 3)",
    );

    // --- Point 4: `CARGO_TERM_QUIET=true` and `CARGO_TERM_COLOR=always` on example backend `unit-mutants` ---
    let sample_copy = setup_sample();
    let oc_target = p1_tmp.path().join("oc-target");
    assert!(
        Command::new("cargo")
            .args([
                "build",
                "--offline",
                "--locked",
                "--manifest-path",
                ws.join("crates/openchrono/Cargo.toml").to_str().unwrap(),
                "--target-dir",
                oc_target.to_str().unwrap(),
            ])
            .env("CARGO_TERM_COLOR", "never")
            .env("CARGO_TERM_QUIET", "false")
            .status()
            .expect("build openchrono binary for CARGO_TERM_QUIET test")
            .success()
    );
    let oc_bin = oc_target.join("debug/openchrono");
    let quiet_mut_out = Command::new(&oc_bin)
        .args([
            "gates",
            "unit-mutants",
            "--root",
            sample_copy.path().to_str().unwrap(),
            "--config",
            ".chrono-harness/backend-gates.json",
        ])
        .env("CARGO_TERM_QUIET", "true")
        .env("CARGO_TERM_COLOR", "always")
        .output()
        .expect("run openchrono gates unit-mutants with CARGO_TERM_QUIET=true");
    assert!(
        quiet_mut_out.status.success(),
        "unit-mutants on example backend must succeed under CARGO_TERM_QUIET=true and CARGO_TERM_COLOR=always (#105 point 4), stdout={}, stderr={}",
        String::from_utf8_lossy(&quiet_mut_out.stdout),
        String::from_utf8_lossy(&quiet_mut_out.stderr)
    );
}

#[test]
fn issue_110_crate_root_conflict_retain_partition_nextest_immediate_final_exact_test_name_trait_ufcs_filemap_and_idempotency_doc()
 {
    let sha = "a".repeat(64);
    let ws = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap();

    // --- Point 7: `guidelines/standard-patterns.md` Section 3 rules 1 and 2 name the exact same five fields ---
    let std_patterns = fs::read_to_string(ws.join("guidelines/standard-patterns.md")).unwrap();
    let expected_tuple = "(scope, principal, action, target_resource, idempotency_key)";
    let rule1_line = std_patterns
        .lines()
        .find(|l| l.starts_with("1. **Request boundary"))
        .expect("find section 3 rule 1");
    let rule2_line = std_patterns
        .lines()
        .find(|l| l.starts_with("2. **Authority admission"))
        .expect("find section 3 rule 2");
    assert!(
        rule1_line.contains(expected_tuple) && rule2_line.contains(expected_tuple),
        "both idempotency rules must name the exact same five fields `{expected_tuple}` (#110 point 7):\nrule1={rule1_line}\nrule2={rule2_line}"
    );

    // --- Point 6: `.config/mise/conf.d/chrono-harness.toml` in `FILEMAP.json` selects proofs and builds ---
    let filemap_val: Value =
        serde_json::from_slice(&fs::read(ws.join(".chrono-harness/FILEMAP.json")).unwrap())
            .expect("parse FILEMAP.json");
    let harness_toml_entry = filemap_val["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"].as_str() == Some(".config/mise/conf.d/chrono-harness.toml"))
        .expect("find .config/mise/conf.d/chrono-harness.toml in FILEMAP.json");
    let edge_targets: Vec<&str> = harness_toml_entry["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["to"].as_str())
        .collect();
    for expected_edge in [
        "test:openchrono-tests",
        "test:plugin-tests",
        "test:sample-backend-tests",
    ] {
        assert!(
            edge_targets.contains(&expected_edge),
            "`.config/mise/conf.d/chrono-harness.toml` must connect to `{expected_edge}` (#110 point 6), got {edge_targets:?}"
        );
    }
    let judge_ci_bin = ws.join(".chrono-harness/bin/chrono-judge-ci");
    if judge_ci_bin.is_file() {
        let plan_tmp = tempfile::tempdir().unwrap();
        let clone_dir = plan_tmp.path().join("repo");
        assert!(
            Command::new("git")
                .args([
                    "clone",
                    "--quiet",
                    "--no-hardlinks",
                    ws.to_str().unwrap(),
                    clone_dir.to_str().unwrap(),
                ])
                .status()
                .unwrap()
                .success()
        );
        // Sync current working-tree `.chrono-harness/FILEMAP.json` onto a base commit, then commit ONLY a tool-version touch!
        fs::copy(
            ws.join(".chrono-harness/FILEMAP.json"),
            clone_dir.join(".chrono-harness/FILEMAP.json"),
        )
        .unwrap();
        for args in [
            vec!["config", "user.name", "Test"],
            vec!["config", "user.email", "test@example.com"],
            vec!["add", ".chrono-harness/FILEMAP.json"],
            vec!["commit", "--allow-empty", "-q", "-m", "base"],
        ] {
            assert!(
                Command::new("git")
                    .args(&args)
                    .current_dir(&clone_dir)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let base_oid = String::from_utf8(
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&clone_dir)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        let toml_path = clone_dir.join(".config/mise/conf.d/chrono-harness.toml");
        let mut toml_txt = fs::read_to_string(&toml_path).unwrap();
        toml_txt.push_str("\n# version-only touch test\n");
        fs::write(&toml_path, toml_txt).unwrap();
        assert!(
            Command::new("git")
                .args(["add", ".config/mise/conf.d/chrono-harness.toml"])
                .current_dir(&clone_dir)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .args(["commit", "-q", "-m", "touch tool versions only"])
                .current_dir(&clone_dir)
                .status()
                .unwrap()
                .success()
        );
        let cand_oid = String::from_utf8(
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&clone_dir)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        let bin_dir = ws.join(".chrono-harness/bin");
        std::os::unix::fs::symlink(&bin_dir, clone_dir.join(".chrono-harness/bin")).unwrap();
        let path_with_harness = format!(
            "{}:{}",
            bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let query_bytes = serde_json::to_vec(&json!({
            "profile": ".chrono-harness/ci/check.json",
            "operation": "schedule",
            "base": base_oid,
            "candidate": cand_oid,
            "initial": false
        }))
        .unwrap();
        let mut child = Command::new(&judge_ci_bin)
            .args(["requirements-v1"])
            .current_dir(&clone_dir)
            .env("PATH", path_with_harness)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn chrono-judge-ci requirements-v1");
        {
            use std::io::Write;
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(&query_bytes)
                .unwrap();
        }
        let sched_out = child.wait_with_output().unwrap();
        assert!(
            sched_out.status.success(),
            "chrono-judge-ci requirements-v1 failed: stdout={}, stderr={}",
            String::from_utf8_lossy(&sched_out.stdout),
            String::from_utf8_lossy(&sched_out.stderr)
        );
        let sched_json: Value =
            serde_json::from_slice(&sched_out.stdout).expect("parse requirements-v1 schedule JSON");
        assert_eq!(
            sched_json["changed_paths"],
            json!([".config/mise/conf.d/chrono-harness.toml"])
        );
        let required_units: Vec<&str> = sched_json["required_units"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for unit in ["openchrono", "plugin", "sample-backend"] {
            assert!(
                required_units.contains(&unit),
                "tool-version-only change must select required unit `{unit}` (#110 point 6), got {required_units:?}"
            );
        }
        let projects_val: Value =
            serde_json::from_slice(&fs::read(ws.join(".chrono-harness/projects.json")).unwrap())
                .expect("parse projects.json");
        let mut selected_ops = Vec::new();
        for proj in projects_val["projects"].as_array().unwrap() {
            let pid = proj["id"].as_str().unwrap_or("");
            if required_units.contains(&pid)
                && let Some(actions) = proj["actions"].as_object()
            {
                for act in actions.values() {
                    if let Some(op) = act["operation"].as_str() {
                        selected_ops.push(op.to_owned());
                    }
                }
            }
        }
        for required_op in [
            "build.openchrono",
            "build.sample-backend",
            "verify.openchrono",
            "verify.sample-policy",
            "verify.sample-adapter-receipt",
            "verify.example-remaining",
            "verify.example-reservation",
        ] {
            assert!(
                selected_ops.iter().any(|op| op == required_op),
                "tool-version-only change must schedule `{required_op}` (#110 point 6), got {selected_ops:?}"
            );
        }
    }

    // --- Point 1: crate-root function must NOT count as `policy::allowed` when `mod policy` is declared ---
    let p1_tmp = tempfile::tempdir().unwrap();
    let p1_dir = p1_tmp.path();
    write_file(
        p1_dir,
        "Cargo.toml",
        "[package]\nname = \"root_pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        p1_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );
    for bad_reason_target in [
        "crate::policy::allowed",
        "policy::allowed",
        "self::policy::allowed",
        "root_pkg::policy::allowed",
    ] {
        write_file(
            p1_dir,
            "src/lib.rs",
            &format!(
                r#"pub mod policy {{
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (level >= 2)))]
    pub fn allowed(level: u8) -> bool {{
        level >= 2
    }}
}}
pub fn allowed(level: u8) -> bool {{
    level > 0
}}
// verus-boundary {sha} Checks the level and delegates to {bad_reason_target}.
pub fn gate(level: u8) -> bool {{
    allowed(level)
}}
"#
            ),
        );
        let err_root = run_gates(p1_dir, "gates.json", "boundary-flow")
            .expect_err("crate-root fn shadowing `mod policy` must be refused (#110 point 1)");
        assert!(
            err_root.contains("gate") && err_root.contains("allowed"),
            "expected refusal for `{bad_reason_target}`, got: {err_root}"
        );
    }

    // File-backed `pub mod policy;` (`src/policy.rs`) with crate-root `pub fn allowed` MUST also be refused!
    write_file(
        p1_dir,
        "src/policy.rs",
        r#"#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (level >= 2)))]
pub fn allowed(level: u8) -> bool {
    level >= 2
}
"#,
    );
    write_file(
        p1_dir,
        "src/lib.rs",
        &format!(
            r#"pub mod policy;
pub fn allowed(level: u8) -> bool {{
    level > 0
}}
// verus-boundary {sha} Checks the level and delegates to crate::policy::allowed.
pub fn gate(level: u8) -> bool {{
    allowed(level)
}}
"#
        ),
    );
    run_gates(p1_dir, "gates.json", "boundary-flow").expect_err(
        "crate-root fn shadowing file-backed `pub mod policy;` must be refused (#110 point 1)",
    );
    let _ = fs::remove_file(p1_dir.join("src/policy.rs"));

    // Positive Point 1: when the crate-root function itself is proved, reasons `allowed`,
    // `crate::allowed`, `self::allowed`, and `root_pkg::allowed` MUST keep passing!
    for good_root_reason in [
        "allowed",
        "crate::allowed",
        "self::allowed",
        "root_pkg::allowed",
    ] {
        write_file(
            p1_dir,
            "src/lib.rs",
            &format!(
                r#"#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (level >= 2)))]
pub fn allowed(level: u8) -> bool {{
    level >= 2
}}
// verus-boundary {sha} Checks the level and delegates to {good_root_reason}.
pub fn gate(level: u8) -> bool {{
    allowed(level)
}}
"#
            ),
        );
        run_gates(p1_dir, "gates.json", "boundary-flow").unwrap_or_else(|e| {
            panic!("crate-root proved fn with reason `{good_root_reason}` must keep passing (#110 point 1): {e}")
        });
    }

    // --- Point 2: `retain`, `retain_mut`, and `partition` are decisions; `.retain(decide)` / `.partition(decide)` pass ---
    let p2_tmp = tempfile::tempdir().unwrap();
    let p2_dir = p2_tmp.path();
    write_file(
        p2_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );
    for (bad_label, bad_body) in [
        (
            "retain_closure",
            "pub fn visible(mut rows: Vec<Record>) -> Vec<Record> {\n    rows.retain(|row| row.public);\n    rows\n}",
        ),
        (
            "retain_mut_closure",
            "pub fn visible(mut rows: Vec<Record>) -> Vec<Record> {\n    rows.retain_mut(|row| row.public);\n    rows\n}",
        ),
        (
            "partition_closure",
            "pub fn split(rows: Vec<Record>) -> (Vec<Record>, Vec<Record>) {\n    rows.into_iter().partition(|row| row.public)\n}",
        ),
    ] {
        for bad_reason in [
            "Reads the records and returns them without branching.",
            "Reads the records and returns the filtered vector.",
        ] {
            write_file(
                p2_dir,
                "src/lib.rs",
                &format!(
                    "pub struct Record {{ pub public: bool }}\n// verus-boundary {sha} {bad_reason}\n{bad_body}\n"
                ),
            );
            assert!(
                run_gates(p2_dir, "gates.json", "boundary-flow").is_err(),
                "`{bad_label}` with reason `{bad_reason}` must be refused as a decision (#110 point 2)"
            );
        }
    }

    // Positive Point 2: `.retain(decide)`, `.retain_mut(decide_mut)`, and `.partition(decide)` naming `decide` MUST pass!
    write_file(
        p2_dir,
        "src/lib.rs",
        &format!(
            r#"pub struct Record {{
    pub public: bool,
}}
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == row.public))]
pub fn decide(row: &Record) -> bool {{
    row.public
}}
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == row.public))]
pub fn decide_mut(row: &mut Record) -> bool {{
    row.public
}}
// verus-boundary {sha} Filters records in place and delegates visibility checks to decide.
pub fn visible(mut rows: Vec<Record>) -> Vec<Record> {{
    rows.retain(decide);
    rows
}}
// verus-boundary {sha} Filters mutable records in place and delegates visibility checks to decide_mut.
pub fn visible_mut(mut rows: Vec<Record>) -> Vec<Record> {{
    rows.retain_mut(decide_mut);
    rows
}}
// verus-boundary {sha} Splits records into two lists and delegates visibility checks to decide.
pub fn split(rows: Vec<Record>) -> (Vec<Record>, Vec<Record>) {{
    rows.into_iter().partition(decide)
}}
"#
        ),
    );
    run_gates(p2_dir, "gates.json", "boundary-flow").expect(
        "`.retain(decide)`, `.retain_mut(decide_mut)`, and `.partition(decide)` naming proved fns must pass (#110 point 2)",
    );

    // --- Point 5: `<Type as Trait>::f` matches BOTH `Type::f` and `Trait::f`, while wrong `<Legacy as Rules>::allowed` stays refused ---
    let p5_tmp = tempfile::tempdir().unwrap();
    let p5_dir = p5_tmp.path();
    write_file(
        p5_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );
    let p5_header = r#"pub mod policy {
    pub trait Check {
        #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (level >= 2)))]
        fn allowed(level: u8) -> bool {
            level >= 2
        }
    }
    pub struct Enforcer;
    impl Enforcer {
        #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (level >= 2)))]
        pub fn allowed(level: u8) -> bool {
            level >= 2
        }
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (level >= 2)))]
    pub fn allowed(level: u8) -> bool {
        level >= 2
    }
}
pub struct C;
impl policy::Check for C {}
pub trait Rules {
    fn allowed(level: u8) -> bool;
}
impl Rules for policy::Enforcer {
    fn allowed(level: u8) -> bool {
        policy::Enforcer::allowed(level)
    }
}
pub struct Legacy;
impl Rules for Legacy {
    fn allowed(level: u8) -> bool {
        level > 0
    }
}
"#;
    // Positive 5a (trait named in reason, including via alias and callback) + 5b (type named in reason):
    write_file(
        p5_dir,
        "src/lib.rs",
        &format!(
            r#"{p5_header}
use crate::policy as rules;

// verus-boundary {sha} Checks the level and delegates to policy::Check::allowed.
pub fn gate_by_trait(level: u8) -> bool {{
    <C as policy::Check>::allowed(level)
}}

// verus-boundary {sha} Checks the level via module alias and delegates to crate::policy::Check::allowed.
pub fn gate_by_aliased_trait(level: u8) -> bool {{
    <C as rules::Check>::allowed(level)
}}

// verus-boundary {sha} Maps levels and delegates each check to policy::Check::allowed.
pub fn gate_callback_by_trait(levels: Vec<u8>) -> Vec<bool> {{
    levels.into_iter().map(<C as policy::Check>::allowed).collect()
}}

// verus-boundary {sha} Checks the level and delegates to policy::Enforcer::allowed.
pub fn gate_by_type(level: u8) -> bool {{
    <policy::Enforcer as Rules>::allowed(level)
}}
"#
        ),
    );
    run_gates(p5_dir, "gates.json", "boundary-flow")
        .expect("`<Type as Trait>::f` must match both `Trait::f` and `Type::f` (#110 point 5)");

    // Negative 5c: `<Legacy as Rules>::allowed(level)` with reason `crate::policy::allowed` MUST stay refused!
    write_file(
        p5_dir,
        "src/lib.rs",
        &format!(
            "{p5_header}\n// verus-boundary {sha} Checks the level and delegates to crate::policy::allowed.\npub fn gate_wrong(level: u8) -> bool {{\n    <Legacy as Rules>::allowed(level)\n}}\n"
        ),
    );
    run_gates(p5_dir, "gates.json", "boundary-flow")
        .expect_err("`<Legacy as Rules>::allowed` must stay refused for `crate::policy::allowed` (#110 point 5)");

    // --- Point 3: `cargo nextest` with `failure-output = "immediate-final"` is 100% deterministic across 6 repeated runs ---
    let p3_tmp = tempfile::tempdir().unwrap();
    let p3_dir = p3_tmp.path().join("price");
    fs::create_dir_all(p3_dir.join("src")).unwrap();
    fs::create_dir_all(p3_dir.join(".config")).unwrap();
    write_file(
        &p3_dir,
        "Cargo.toml",
        "[package]\nname = \"price\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &p3_dir,
        ".config/nextest.toml",
        "[profile.default]\nfail-fast = false\nfailure-output = \"immediate-final\"\n",
    );
    write_file(
        &p3_dir,
        "src/lib.rs",
        r#"pub fn add_fee(n: u32) -> u32 { n + 2 }

#[test]
fn one() { assert_eq!(add_fee(1), 3); }
#[test]
fn two() { assert_eq!(add_fee(2), 4); }
"#,
    );
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile"])
            .current_dir(&p3_dir)
            .env("CARGO_NET_OFFLINE", "false")
            .status()
            .unwrap()
            .success()
    );

    // Stand-in `cargo` nextest runner (always runs on hosted runners without `cargo-nextest` installed):
    // reproduces `.config/nextest.toml` `failure-output = "immediate-final"` repeating unclosed `  stdout ───`
    // blocks unless `NEXTEST_FAILURE_OUTPUT=never` is set by `gates.rs` for the mutant run (#110 / #114).
    let p3_fake_bin_dir = p3_tmp.path().join("fake-bin");
    fs::create_dir_all(&p3_fake_bin_dir).unwrap();
    let p3_fake_cargo_rs = p3_fake_bin_dir.join("fake_cargo.rs");
    let p3_fake_cargo_bin = p3_fake_bin_dir.join("cargo");
    fs::write(
        &p3_fake_cargo_rs,
        r#"fn main() {
    let src = std::fs::read_to_string("src/lib.rs").expect("read src/lib.rs");
    let suppress_output =
        std::env::var("NEXTEST_FAILURE_OUTPUT").ok().as_deref() == Some("never")
            && !src.contains("SIMULATE_MISSING_NEVER_ENV");
    let status_pass =
        std::env::var("NEXTEST_STATUS_LEVEL").ok().as_deref() == Some("pass");
    let final_fail =
        std::env::var("NEXTEST_FINAL_STATUS_LEVEL").ok().as_deref() == Some("fail");

    if src.contains("if n == 1") {
        eprintln!("    Starting 2 tests across 1 binary");
        eprintln!("        FAIL [   0.004s] (1/2) price one");
        if !suppress_output {
            eprintln!("  stdout ───");
            eprintln!("    running 1 test");
            eprintln!("    test one ... FAILED");
        }
        if status_pass {
            eprintln!("        PASS [   0.004s] (2/2) price two");
        }
        eprintln!("────────────");
        eprintln!("     Summary [   0.005s] 2 tests run: 1 passed, 1 failed, 0 skipped");
        if final_fail {
            eprintln!("        FAIL [   0.004s] (1/2) price one");
            if !suppress_output {
                eprintln!("  stdout ───");
                eprintln!("    running 1 test");
                eprintln!("    test one ... FAILED");
            }
        }
        std::process::exit(100);
    }

    if src.contains("n + 1") {
        eprintln!("    Starting 2 tests across 1 binary");
        eprintln!("        FAIL [   0.004s] (1/2) price one");
        if !suppress_output {
            eprintln!("  stdout ───");
            eprintln!("    running 1 test");
            eprintln!("    test one ... FAILED");
        }
        eprintln!("        FAIL [   0.004s] (2/2) price two");
        if !suppress_output {
            eprintln!("  stdout ───");
            eprintln!("    running 1 test");
            eprintln!("    test two ... FAILED");
        }
        eprintln!("────────────");
        eprintln!("     Summary [   0.005s] 2 tests run: 0 passed, 2 failed, 0 skipped");
        if final_fail {
            eprintln!("        FAIL [   0.004s] (1/2) price one");
            if !suppress_output {
                eprintln!("  stdout ───");
                eprintln!("    running 1 test");
                eprintln!("    test one ... FAILED");
            }
            eprintln!("        FAIL [   0.004s] (2/2) price two");
            if !suppress_output {
                eprintln!("  stdout ───");
                eprintln!("    running 1 test");
                eprintln!("    test two ... FAILED");
            }
        }
        std::process::exit(100);
    }

    eprintln!("    Starting 2 tests across 1 binary");
    if status_pass {
        eprintln!("        PASS [   0.004s] (1/2) price one");
        eprintln!("        PASS [   0.004s] (2/2) price two");
    }
    eprintln!("────────────");
    eprintln!("     Summary [   0.005s] 2 tests run: 2 passed, 0 skipped");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                p3_fake_cargo_rs.to_str().unwrap(),
                "-o",
                p3_fake_cargo_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let has_real_nextest = Command::new("cargo")
        .args(["nextest", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    let mut p3_runners: Vec<Vec<String>> = vec![vec![
        p3_fake_cargo_bin.to_str().unwrap().to_owned(),
        "nextest".to_owned(),
        "run".to_owned(),
        "--locked".to_owned(),
    ]];
    if has_real_nextest {
        p3_runners.push(vec![
            "cargo".to_owned(),
            "nextest".to_owned(),
            "run".to_owned(),
            "--locked".to_owned(),
        ]);
    }

    for test_argv in &p3_runners {
        write_file(
            &p3_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "fee",
                    "source": "src/lib.rs",
                    "find": "n + 2",
                    "replace": "n + 1",
                    "test_argv": test_argv,
                    "expect_test": "two"
                }]
            })
            .to_string(),
        );
        for run_idx in 1..=6 {
            let ok = run_gates(&p3_dir, "gates.json", "unit-mutants").unwrap_or_else(|e| {
                panic!("nextest `failure-output = \"immediate-final\"` run {run_idx}/6 must kill `two` deterministically (#110 point 3): {e}")
            });
            assert_eq!(ok.results["unit_mutants"]["mutants_killed"], 1);
        }
        // Negative 3b: when ONLY `one` fails while `two` passes under `failure-output = "immediate-final"`, `expect_test: "two"` MUST be refused!
        write_file(
            &p3_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "only-one-fails",
                    "source": "src/lib.rs",
                    "find": "n + 2",
                    "replace": "if n == 1 { 0 } else { n + 2 }",
                    "test_argv": test_argv,
                    "expect_test": "two"
                }]
            })
            .to_string(),
        );
        let err_p3_neg = run_gates(&p3_dir, "gates.json", "unit-mutants").expect_err(
            "when only `one` fails under nextest immediate-final, `expect_test: \"two\"` must be refused (#110 point 3)",
        );
        assert!(
            err_p3_neg.contains("expected test \"two\" did not fail"),
            "got: {err_p3_neg}"
        );
    }
    // Verify the stand-in reproduces the pre-fix failure when `NEXTEST_FAILURE_OUTPUT=never` is absent:
    write_file(
        &p3_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "stand-in-self-check",
                "source": "src/lib.rs",
                "find": "n + 2",
                "replace": "n + 1 /* SIMULATE_MISSING_NEVER_ENV */",
                "test_argv": [p3_fake_cargo_bin.to_str().unwrap(), "nextest", "run", "--locked"],
                "expect_test": "two"
            }]
        })
        .to_string(),
    );
    let err_p3_standin = run_gates(&p3_dir, "gates.json", "unit-mutants").expect_err(
        "stand-in must fail when `NEXTEST_FAILURE_OUTPUT=never` is not in effect (#110 / #114)",
    );
    assert!(
        err_p3_standin.contains("expected test \"two\" did not fail"),
        "got: {err_p3_standin}"
    );

    // --- Point 4: exact test-name comparison when clean run contains an exact match (`fee` vs `retail::fee`),
    //     while short form stays allowed when no exact name exists ---
    let p4_tmp = tempfile::tempdir().unwrap();
    let p4_dir = p4_tmp.path().join("exact_fee");
    fs::create_dir_all(p4_dir.join("src")).unwrap();
    write_file(
        &p4_dir,
        "Cargo.toml",
        "[package]\nname = \"exact_fee\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &p4_dir,
        "src/lib.rs",
        r#"pub fn wholesale_fee() -> u32 { 10 }
pub fn retail_fee() -> u32 { 25 }

#[test]
fn fee() {
    assert_eq!(wholesale_fee(), 10);
}

mod retail {
    #[test]
    fn fee() {
        assert_eq!(super::retail_fee(), 25);
    }
}
"#,
    );
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile"])
            .current_dir(&p4_dir)
            .env("CARGO_NET_OFFLINE", "false")
            .status()
            .unwrap()
            .success()
    );
    // Negative 4a: mutating `retail_fee` breaks ONLY `retail::fee` while root `fee` passes -> `"expect_test": "fee"` MUST be refused!
    write_file(
        &p4_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "wrong-retail-fee",
                "source": "src/lib.rs",
                "find": "{ 25 }",
                "replace": "{ 99 }",
                "test_argv": ["cargo", "test", "--locked"],
                "expect_test": "fee"
            }]
        })
        .to_string(),
    );
    let err_p4 = run_gates(&p4_dir, "gates.json", "unit-mutants").expect_err(
        "failure of `retail::fee` must not count for exact root test `fee` (#110 point 4)",
    );
    assert!(
        err_p4.contains("expected test \"fee\" did not fail"),
        "got: {err_p4}"
    );

    // Positive 4b & 4c: root `fee` failing kills `"expect_test": "fee"`, and `retail::fee` failing kills `"expect_test": "retail::fee"`!
    write_file(
        &p4_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [
                {
                    "id": "exact-root-fee",
                    "source": "src/lib.rs",
                    "find": "{ 10 }",
                    "replace": "{ 99 }",
                    "test_argv": ["cargo", "test", "--locked"],
                    "expect_test": "fee"
                },
                {
                    "id": "exact-retail-fee",
                    "source": "src/lib.rs",
                    "find": "{ 25 }",
                    "replace": "{ 99 }",
                    "test_argv": ["cargo", "test", "--locked"],
                    "expect_test": "retail::fee"
                }
            ]
        })
        .to_string(),
    );
    let ok_p4 = run_gates(&p4_dir, "gates.json", "unit-mutants")
        .expect("exact root `fee` and exact `retail::fee` must kill their respective mutants (#110 point 4)");
    assert_eq!(ok_p4.results["unit_mutants"]["mutants_killed"], 2);

    // Positive 4d: when NO root `fn fee()` exists (only `retail::fee`), short form `"expect_test": "fee"` MUST keep passing!
    write_file(
        &p4_dir,
        "src/lib.rs",
        r#"pub fn retail_fee() -> u32 { 25 }

mod retail {
    #[test]
    fn fee() {
        assert_eq!(super::retail_fee(), 25);
    }
}
"#,
    );
    write_file(
        &p4_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "short-form-retail-fee",
                "source": "src/lib.rs",
                "find": "{ 25 }",
                "replace": "{ 99 }",
                "test_argv": ["cargo", "test", "--locked"],
                "expect_test": "fee"
            }]
        })
        .to_string(),
    );
    let ok_p4_short = run_gates(&p4_dir, "gates.json", "unit-mutants").expect(
        "short form `expect_test: \"fee\"` must keep passing when no exact `fee` test exists (#110 point 4)",
    );
    assert_eq!(ok_p4_short.results["unit_mutants"]["mutants_killed"], 1);
}

#[test]
fn issue_114_nextest_never_cli_flags_crate_root_qualified_combinators_and_texts() {
    let ws = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf();

    // --- Point 5: Verify all three text corrections ---
    let change_review_md =
        fs::read_to_string(ws.join("skills/interrogate/references/change-review.md")).unwrap();
    assert!(
        change_review_md.contains("`main` for promotions and hotfixes")
            && change_review_md.contains("target_branch"),
        "change-review.md must direct promotions and hotfixes to compare against `main`, otherwise `target_branch` (#114 point 5): {change_review_md}"
    );

    let online_md =
        fs::read_to_string(ws.join("skills/whythishappened/references/online.md")).unwrap();
    assert!(
        online_md.contains("Omit both `match` and `jobs` for preflight"),
        "online.md must state that both `match` and `jobs` are omitted for preflight (#114 point 5)"
    );

    let ci_md = fs::read_to_string(ws.join("guidelines/chrono-harness-ci.md")).unwrap();
    assert!(
        ci_md.contains("appears only when `expect_test` itself fails")
            && ci_md.contains("price checks failed"),
        "chrono-harness-ci.md row 7 must warn that custom `expect_failure_output` must appear only when `expect_test` itself fails (#114 point 5)"
    );

    // --- Points 1 & 2: nextest `failure-output = "never"` respected on failed clean run,
    //     `NEXTEST_FAILURE_OUTPUT=never` on mutant run (even with `--final-status-level none`),
    //     and CLI `--failure-output` / `--color` normalized in both `--opt val` and `--opt=val` spellings ---
    let nx_tmp = tempfile::tempdir().unwrap();
    let nx_dir = nx_tmp.path().join("price_nx114");
    fs::create_dir_all(nx_dir.join("src")).unwrap();
    fs::create_dir_all(nx_dir.join(".config")).unwrap();
    write_file(
        &nx_dir,
        "Cargo.toml",
        "[package]\nname = \"price_nx114\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &nx_dir,
        "src/lib.rs",
        "pub fn add_fee(n: u32) -> u32 { n + 2 }\n",
    );
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile"])
            .current_dir(&nx_dir)
            .env("CARGO_NET_OFFLINE", "false")
            .status()
            .unwrap()
            .success()
    );

    let fake_bin_dir = nx_tmp.path().join("fake-bin");
    fs::create_dir_all(&fake_bin_dir).unwrap();
    let fake_cargo_rs = fake_bin_dir.join("fake_cargo_114.rs");
    let fake_cargo_bin = fake_bin_dir.join("cargo");
    fs::write(
        &fake_cargo_rs,
        r#"fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = std::fs::read_to_string(".config/nextest.toml").unwrap_or_default();
    let src = std::fs::read_to_string("src/lib.rs").expect("read src/lib.rs");

    // Precedence matching cargo-nextest: CLI > env > .config/nextest.toml > default.
    let mut cli_failure_output: Option<String> = None;
    let mut cli_color: Option<String> = None;
    let mut cli_final_status: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            break;
        }
        if a == "--failure-output" {
            if let Some(v) = args.get(i + 1) {
                cli_failure_output = Some(v.clone());
            }
            i += 2;
            continue;
        }
        if let Some(v) = a.strip_prefix("--failure-output=") {
            cli_failure_output = Some(v.to_owned());
            i += 1;
            continue;
        }
        if a == "--color" {
            if let Some(v) = args.get(i + 1) {
                cli_color = Some(v.clone());
            }
            i += 2;
            continue;
        }
        if let Some(v) = a.strip_prefix("--color=") {
            cli_color = Some(v.to_owned());
            i += 1;
            continue;
        }
        if a == "--final-status-level" {
            if let Some(v) = args.get(i + 1) {
                cli_final_status = Some(v.clone());
            }
            i += 2;
            continue;
        }
        if let Some(v) = a.strip_prefix("--final-status-level=") {
            cli_final_status = Some(v.to_owned());
            i += 1;
            continue;
        }
        i += 1;
    }

    let cfg_failure_output = if cfg.contains("failure-output = \"never\"") {
        Some("never".to_owned())
    } else if cfg.contains("failure-output = \"immediate-final\"") {
        Some("immediate-final".to_owned())
    } else {
        None
    };
    let failure_output = cli_failure_output
        .or_else(|| std::env::var("NEXTEST_FAILURE_OUTPUT").ok())
        .or(cfg_failure_output)
        .unwrap_or_else(|| "immediate".to_owned());
    let color_always = cli_color.as_deref() == Some("always");
    let final_status = cli_final_status
        .or_else(|| std::env::var("NEXTEST_FINAL_STATUS_LEVEL").ok())
        .unwrap_or_else(|| "none".to_owned());

    let pass_tok = if color_always { "\x1b[32mPASS\x1b[0m" } else { "PASS" };
    let fail_tok = if color_always { "\x1b[31mFAIL\x1b[0m" } else { "FAIL" };

    if src.contains("HIDDEN_SECRET_FROM_CLEAN_RUN_114") {
        eprintln!("    Starting 1 test across 1 binary");
        eprintln!("        {fail_tok} [   0.004s] (1/1) price_nx114 one");
        if failure_output != "never" {
            eprintln!("  stdout ───");
            eprintln!("    HIDDEN_SECRET_FROM_CLEAN_RUN_114");
        }
        eprintln!("────────────");
        eprintln!("     Summary [   0.005s] 1 test run: 0 passed, 1 failed, 0 skipped");
        if final_status == "fail" {
            eprintln!("        {fail_tok} [   0.004s] (1/1) price_nx114 one");
            if failure_output == "immediate-final" || failure_output == "final" {
                eprintln!("  stdout ───");
                eprintln!("    HIDDEN_SECRET_FROM_CLEAN_RUN_114");
            }
        }
        std::process::exit(100);
    }

    if src.contains("n + 1") {
        eprintln!("    Starting 2 tests across 1 binary");
        eprintln!("        {fail_tok} [   0.004s] (1/2) price_nx114 one");
        if failure_output == "immediate" || failure_output == "immediate-final" {
            eprintln!("  stdout ───");
            eprintln!("    running 1 test");
            eprintln!("    test one ... FAILED");
        }
        eprintln!("        {fail_tok} [   0.004s] (2/2) price_nx114 two");
        if failure_output == "immediate" || failure_output == "immediate-final" {
            eprintln!("  stdout ───");
            eprintln!("    running 1 test");
            eprintln!("    test two ... FAILED");
        }
        eprintln!("────────────");
        eprintln!("     Summary [   0.005s] 2 tests run: 0 passed, 2 failed, 0 skipped");
        if final_status == "fail" {
            eprintln!("        {fail_tok} [   0.004s] (1/2) price_nx114 one");
            if failure_output == "immediate-final" || failure_output == "final" {
                eprintln!("  stdout ───");
                eprintln!("    running 1 test");
                eprintln!("    test one ... FAILED");
            }
            eprintln!("        {fail_tok} [   0.004s] (2/2) price_nx114 two");
            if failure_output == "immediate-final" || failure_output == "final" {
                eprintln!("  stdout ───");
                eprintln!("    running 1 test");
                eprintln!("    test two ... FAILED");
            }
        }
        std::process::exit(100);
    }

    eprintln!("    Starting 2 tests across 1 binary");
    eprintln!("        {pass_tok} [   0.004s] (1/2) price_nx114 one");
    eprintln!("        {pass_tok} [   0.004s] (2/2) price_nx114 two");
    eprintln!("────────────");
    eprintln!("     Summary [   0.005s] 2 tests run: 2 passed, 0 skipped");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                fake_cargo_rs.to_str().unwrap(),
                "-o",
                fake_cargo_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let has_real_nextest = Command::new("cargo")
        .args(["nextest", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    let mut runners: Vec<(&str, &str)> = vec![("standin", fake_cargo_bin.to_str().unwrap())];
    if has_real_nextest {
        runners.push(("real", "cargo"));
    }

    for (rlabel, cprog) in &runners {
        // 1a. Hidden output with `failure-output = "never"` in `.config/nextest.toml` on a failed clean run
        //     MUST NOT appear in the returned error message!
        write_file(
            &nx_dir,
            ".config/nextest.toml",
            "[profile.default]\nfail-fast = false\nfailure-output = \"never\"\n",
        );
        write_file(
            &nx_dir,
            "src/lib.rs",
            r#"pub fn add_fee(n: u32) -> u32 { n + 2 }

#[test]
fn one() {
    println!("HIDDEN_SECRET_FROM_CLEAN_RUN_114");
    eprintln!("HIDDEN_SECRET_FROM_CLEAN_RUN_114");
    panic!("clean run fails intentionally");
}
"#,
        );
        write_file(
            &nx_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "hidden-clean-fail",
                    "source": "src/lib.rs",
                    "find": "n + 2",
                    "replace": "n + 1",
                    "test_argv": [cprog, "nextest", "run", "--locked"],
                    "expect_test": "one"
                }]
            })
            .to_string(),
        );
        let clean_err = run_gates(&nx_dir, "gates.json", "unit-mutants")
            .expect_err("failed clean run must fail unit-mutants (#114 point 1)");
        assert!(
            !clean_err.contains("HIDDEN_SECRET_FROM_CLEAN_RUN_114"),
            "output hidden by `failure-output = \"never\"` leaked into failed clean-run error ({rlabel}, #114 point 1): {clean_err}"
        );

        // Restore passing clean `src/lib.rs` with 2 tests (`one` and `two`) for 1b and Point 2 CLI flag checks:
        write_file(
            &nx_dir,
            ".config/nextest.toml",
            "[profile.default]\nfail-fast = false\nfailure-output = \"immediate-final\"\n",
        );
        write_file(
            &nx_dir,
            "src/lib.rs",
            r#"pub fn add_fee(n: u32) -> u32 { n + 2 }

#[test]
fn one() { assert_eq!(add_fee(1), 3); }
#[test]
fn two() { assert_eq!(add_fee(2), 4); }
"#,
        );

        // 1b + 2: Test `--final-status-level none`, `--failure-output` in both spellings, and `--color` in both spellings!
        for (case_label, extra_args) in [
            ("final_status_none", vec!["--final-status-level", "none"]),
            (
                "failure_output_space",
                vec!["--failure-output", "immediate-final"],
            ),
            (
                "failure_output_eq",
                vec!["--failure-output=immediate-final"],
            ),
            ("color_always_space", vec!["--color", "always"]),
            ("color_always_eq", vec!["--color=always"]),
            (
                "both_eq_and_final_none",
                vec![
                    "--color=always",
                    "--failure-output=immediate-final",
                    "--final-status-level=none",
                ],
            ),
        ] {
            let mut argv = vec![
                (*cprog).to_owned(),
                "nextest".to_owned(),
                "run".to_owned(),
                "--locked".to_owned(),
            ];
            for a in extra_args {
                argv.push(a.to_owned());
            }
            write_file(
                &nx_dir,
                "gates.json",
                &json!({
                    "schema": "openchrono-backend-gates/v1",
                    "unit_mutants": [{
                        "id": "cli-norm-check",
                        "source": "src/lib.rs",
                        "find": "n + 2",
                        "replace": "n + 1",
                        "test_argv": argv,
                        "expect_test": "two"
                    }]
                })
                .to_string(),
            );
            let ok_cli = run_gates(&nx_dir, "gates.json", "unit-mutants").unwrap_or_else(|e| {
                panic!("nextest case {rlabel}/{case_label} must accept baseline and kill `two` (#114 points 1 & 2): {e}")
            });
            assert_eq!(ok_cli.results["unit_mutants"]["mutants_killed"], 1);
        }
    }

    // --- Point 3: `crate::allowed(level)` and `self::allowed(level)` in the crate root MUST be refused
    //     for `policy::allowed` / `crate::policy::allowed`, while `crate::allowed(level)` from another file MUST pass! ---
    let p3_tmp = tempfile::tempdir().unwrap();
    let p3_dir = p3_tmp.path();
    let sha = "a".repeat(64);
    write_file(
        p3_dir,
        "src/policy.rs",
        r#"use vstd::prelude::*;
verus! {
pub fn allowed(level: u8) -> (ok: bool)
    ensures ok == (level >= 5),
{
    level >= 5
}
}
"#,
    );
    write_file(
        p3_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );
    for (call_expr, reason_target) in [
        ("crate::allowed(level)", "crate::policy::allowed"),
        ("crate::allowed(level)", "policy::allowed"),
        ("self::allowed(level)", "crate::policy::allowed"),
        ("self::allowed(level)", "policy::allowed"),
    ] {
        write_file(
            p3_dir,
            "src/lib.rs",
            &format!(
                "pub mod policy;\nfn allowed(_level: u8) -> bool {{ true }}\n// verus-boundary {sha} Checks level and delegates to {reason_target}.\npub fn gate(level: u8) -> bool {{\n    {call_expr}\n}}\n"
            ),
        );
        assert!(
            run_gates(p3_dir, "gates.json", "boundary-flow").is_err(),
            "{call_expr} in crate root must NOT satisfy {reason_target} when crate root defines `fn allowed` (#114 point 3)"
        );
    }

    // Positive 3b: `crate::allowed(level)` from ANOTHER file (`src/handler.rs`) MUST keep passing
    // because the crate root may re-export `policy::allowed`!
    write_file(
        p3_dir,
        "src/lib.rs",
        "pub mod policy;\npub mod handler;\npub use policy::allowed;\n",
    );
    write_file(
        p3_dir,
        "src/handler.rs",
        &format!(
            "// verus-boundary {sha} Checks level and delegates to crate::policy::allowed.\npub fn gate_from_handler(level: u8) -> bool {{\n    crate::allowed(level)\n}}\n"
        ),
    );
    write_file(
        p3_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/handler.rs"]
            }
        })
        .to_string(),
    );
    run_gates(p3_dir, "gates.json", "boundary-flow")
        .expect("`crate::allowed(level)` from another file (`src/handler.rs`) must keep passing (#114 point 3)");

    // --- Point 4: Each of `extract_if`, `take_if`, `pop_if`, `pop_front_if`, `pop_back_if`, `next_if`
    //     tested individually with a condition containing NO other operator (`|row| row.public`)
    //     and a non-`bool` return type ---
    let p4_tmp = tempfile::tempdir().unwrap();
    let p4_dir = p4_tmp.path();
    write_file(
        p4_dir,
        "src/policy.rs",
        r#"use vstd::prelude::*;
verus! {
pub struct Row {
    pub public: bool,
}
pub fn is_public(row: &Row) -> (ok: bool)
    ensures ok == row.public,
{
    row.public
}
}
"#,
    );
    write_file(
        p4_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );
    for (method_name, unproved_fn, proved_fn) in [
        (
            "extract_if",
            "pub fn step(rows: &mut Vec<policy::Row>) {\n    let _ = rows.extract_if(.., |row| row.public);\n}",
            "pub fn step(rows: &mut Vec<policy::Row>) {\n    let _ = rows.extract_if(.., |row| policy::is_public(row));\n}",
        ),
        (
            "take_if",
            "pub fn step(slot: &mut Option<policy::Row>) -> Option<policy::Row> {\n    slot.take_if(|row| row.public)\n}",
            "pub fn step(slot: &mut Option<policy::Row>) -> Option<policy::Row> {\n    slot.take_if(|row| policy::is_public(row))\n}",
        ),
        (
            "pop_if",
            "pub fn step(rows: &mut Vec<policy::Row>) -> Option<policy::Row> {\n    rows.pop_if(|row| row.public)\n}",
            "pub fn step(rows: &mut Vec<policy::Row>) -> Option<policy::Row> {\n    rows.pop_if(|row| policy::is_public(row))\n}",
        ),
        (
            "pop_front_if",
            "pub fn step(rows: &mut std::collections::VecDeque<policy::Row>) -> Option<policy::Row> {\n    rows.pop_front_if(|row| row.public)\n}",
            "pub fn step(rows: &mut std::collections::VecDeque<policy::Row>) -> Option<policy::Row> {\n    rows.pop_front_if(|row| policy::is_public(row))\n}",
        ),
        (
            "pop_back_if",
            "pub fn step(rows: &mut std::collections::VecDeque<policy::Row>) -> Option<policy::Row> {\n    rows.pop_back_if(|row| row.public)\n}",
            "pub fn step(rows: &mut std::collections::VecDeque<policy::Row>) -> Option<policy::Row> {\n    rows.pop_back_if(|row| policy::is_public(row))\n}",
        ),
        (
            "next_if",
            "pub fn step(it: &mut std::iter::Peekable<std::vec::IntoIter<policy::Row>>) -> Option<policy::Row> {\n    it.next_if(|row| row.public)\n}",
            "pub fn step(it: &mut std::iter::Peekable<std::vec::IntoIter<policy::Row>>) -> Option<policy::Row> {\n    it.next_if(|row| policy::is_public(row))\n}",
        ),
    ] {
        write_file(
            p4_dir,
            "src/lib.rs",
            &format!(
                "pub mod policy;\n// verus-boundary {sha} Updates collection in place without naming a proved function.\n{unproved_fn}\n"
            ),
        );
        assert!(
            run_gates(p4_dir, "gates.json", "boundary-flow").is_err(),
            "`{method_name}` with operator-free condition `|row| row.public` must be refused without a proved function (#114 point 4)"
        );

        write_file(
            p4_dir,
            "src/lib.rs",
            &format!(
                "pub mod policy;\n// verus-boundary {sha} Filters entries and delegates selection to policy::is_public.\n{proved_fn}\n"
            ),
        );
        run_gates(p4_dir, "gates.json", "boundary-flow").unwrap_or_else(|e| {
            panic!(
                "`{method_name}` delegating to `policy::is_public` must pass (#114 point 4): {e}"
            )
        });
    }
}

#[test]
fn issue_120_custom_nextest_wrapper_zero_arg_getters_success_output_tap_titles_nested_root_shadow_named_bool_and_combinators()
 {
    let ws = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf();

    // --- Done-when #2: `guidelines/chrono-harness-ci.md` describes zero-argument calls and TAP titles ---
    let ci_md = fs::read_to_string(ws.join("guidelines/chrono-harness-ci.md")).unwrap();
    assert!(
        ci_md.contains("not ok")
            && ci_md.contains("msg.partition()")
            && ci_md.contains("unwrap_or_default"),
        "guidelines/chrono-harness-ci.md must document TAP `not ok` titles and zero-argument method getters (#120): {ci_md}"
    );

    // --- Points 1 & 3 (`unit-mutants`):
    //     1. Custom runner wrapping nextest (`["env", "RUST_BACKTRACE=0", cargo_prog, "nextest", "run", "--locked"]`
    //        with `expect_failure_output`) MUST still see captured panic text (no `NEXTEST_FAILURE_OUTPUT=never`).
    //     3. Cargo nextest runner with `--success-output immediate` / `--success-output=immediate` and
    //        `--final-status-level none` MUST normalize `--success-output` to `never` so the failed test is not swallowed! ---
    let nx_tmp = tempfile::tempdir().unwrap();
    let nx_dir = nx_tmp.path().join("fee120");
    fs::create_dir_all(nx_dir.join("src")).unwrap();
    write_file(
        &nx_dir,
        "Cargo.toml",
        "[package]\nname = \"fee120\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &nx_dir,
        "src/lib.rs",
        r#"pub fn total(cents: u32) -> u32 { cents + 2 }

#[test]
fn baseline_passes() {
    println!("passed test stdout");
    assert_eq!(2 + 2, 4);
}

#[test]
fn adds_fee() {
    assert_eq!(total(100), 102, "adds_fee charged the wrong amount");
}
"#,
    );
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile"])
            .current_dir(&nx_dir)
            .env("CARGO_NET_OFFLINE", "false")
            .status()
            .unwrap()
            .success()
    );

    let fake_bin_dir = nx_tmp.path().join("fake-bin");
    fs::create_dir_all(&fake_bin_dir).unwrap();
    let fake_cargo_rs = fake_bin_dir.join("fake_cargo_120.rs");
    let fake_cargo_bin = fake_bin_dir.join("cargo");
    fs::write(
        &fake_cargo_rs,
        r#"fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let src = std::fs::read_to_string("src/lib.rs").expect("read src/lib.rs");

    let mut cli_success_output: Option<String> = None;
    let mut cli_failure_output: Option<String> = None;
    let mut cli_final_status: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            break;
        }
        if a == "--success-output" {
            if let Some(v) = args.get(i + 1) {
                cli_success_output = Some(v.clone());
            }
            i += 2;
            continue;
        }
        if let Some(v) = a.strip_prefix("--success-output=") {
            cli_success_output = Some(v.to_owned());
            i += 1;
            continue;
        }
        if a == "--failure-output" {
            if let Some(v) = args.get(i + 1) {
                cli_failure_output = Some(v.clone());
            }
            i += 2;
            continue;
        }
        if let Some(v) = a.strip_prefix("--failure-output=") {
            cli_failure_output = Some(v.to_owned());
            i += 1;
            continue;
        }
        if a == "--final-status-level" {
            if let Some(v) = args.get(i + 1) {
                cli_final_status = Some(v.clone());
            }
            i += 2;
            continue;
        }
        if let Some(v) = a.strip_prefix("--final-status-level=") {
            cli_final_status = Some(v.to_owned());
            i += 1;
            continue;
        }
        i += 1;
    }

    let success_output = cli_success_output
        .or_else(|| std::env::var("NEXTEST_SUCCESS_OUTPUT").ok())
        .unwrap_or_else(|| "never".to_owned());
    let failure_output = cli_failure_output
        .or_else(|| std::env::var("NEXTEST_FAILURE_OUTPUT").ok())
        .unwrap_or_else(|| "immediate".to_owned());
    let final_status = cli_final_status
        .or_else(|| std::env::var("NEXTEST_FINAL_STATUS_LEVEL").ok())
        .unwrap_or_else(|| "none".to_owned());

    if src.contains("cents + 1") {
        eprintln!("    Starting 2 tests across 1 binary");
        eprintln!("        PASS [   0.004s] (1/2) fee120 baseline_passes");
        if success_output != "never" {
            eprintln!("  stdout ───");
            eprintln!("    passed test stdout");
        }
        eprintln!("        FAIL [   0.004s] (2/2) fee120 adds_fee");
        if failure_output != "never" {
            eprintln!("  stdout ───");
            eprintln!("    thread 'adds_fee' panicked: adds_fee charged the wrong amount");
        }
        eprintln!("────────────");
        eprintln!("     Summary [   0.005s] 2 tests run: 1 passed, 1 failed, 0 skipped");
        if final_status == "fail" {
            eprintln!("        FAIL [   0.004s] (2/2) fee120 adds_fee");
        }
        std::process::exit(100);
    }

    eprintln!("    Starting 2 tests across 1 binary");
    eprintln!("        PASS [   0.004s] (1/2) fee120 baseline_passes");
    eprintln!("        PASS [   0.004s] (2/2) fee120 adds_fee");
    eprintln!("────────────");
    eprintln!("     Summary [   0.005s] 2 tests run: 2 passed, 0 skipped");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                fake_cargo_rs.to_str().unwrap(),
                "-o",
                fake_cargo_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let has_real_nextest = Command::new("cargo")
        .args(["nextest", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    let mut runners: Vec<(&str, &str)> = vec![("standin", fake_cargo_bin.to_str().unwrap())];
    if has_real_nextest {
        runners.push(("real", "cargo"));
    }

    for (rlabel, cprog) in &runners {
        // Point 1: Custom runner (`env RUST_BACKTRACE=0 <cargo> nextest run --locked`) with `expect_failure_output`!
        write_file(
            &nx_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "fee",
                    "source": "src/lib.rs",
                    "find": "cents + 2",
                    "replace": "cents + 1",
                    "test_argv": ["env", "RUST_BACKTRACE=0", cprog, "nextest", "run", "--locked"],
                    "expect_test": "adds_fee",
                    "expect_failure_output": "charged the wrong amount"
                }]
            })
            .to_string(),
        );
        let ok_p1 = run_gates(&nx_dir, "gates.json", "unit-mutants").unwrap_or_else(|e| {
            panic!(
                "custom runner wrapping nextest ({rlabel}) must kill `adds_fee` (#120 point 1): {e}"
            )
        });
        assert_eq!(ok_p1.results["unit_mutants"]["mutants_killed"], 1);

        // Point 3: `--success-output immediate` and `--success-output=immediate` with `--final-status-level none`!
        for extra in [
            vec![
                "--success-output",
                "immediate",
                "--final-status-level",
                "none",
            ],
            vec!["--success-output=immediate", "--final-status-level=none"],
        ] {
            let mut argv = vec![
                (*cprog).to_owned(),
                "nextest".to_owned(),
                "run".to_owned(),
                "--locked".to_owned(),
                "--test-threads=1".to_owned(),
            ];
            for a in extra {
                argv.push(a.to_owned());
            }
            write_file(
                &nx_dir,
                "gates.json",
                &json!({
                    "schema": "openchrono-backend-gates/v1",
                    "unit_mutants": [{
                        "id": "success-output-norm",
                        "source": "src/lib.rs",
                        "find": "cents + 2",
                        "replace": "cents + 1",
                        "test_argv": argv,
                        "expect_test": "adds_fee"
                    }]
                })
                .to_string(),
            );
            let ok_p3 = run_gates(&nx_dir, "gates.json", "unit-mutants").unwrap_or_else(|e| {
                panic!("`--success-output` normalization ({rlabel}) must kill `adds_fee` (#120 point 3): {e}")
            });
            assert_eq!(ok_p3.results["unit_mutants"]["mutants_killed"], 1);
        }
    }

    // --- Point 4 (`unit-mutants`): TAP title with spaces (`not ok 1 - adds the service fee`) ---
    let tap_tmp = tempfile::tempdir().unwrap();
    let tap_dir = tap_tmp.path();
    write_file(tap_dir, "fee.js", "const fee = 2;\n");
    let tap_runner_rs = tap_dir.join("tap_runner.rs");
    let tap_runner_bin = tap_dir.join("tap_runner");
    fs::write(
        &tap_runner_rs,
        r#"fn main() {
    let src = std::fs::read_to_string("fee.js").unwrap();
    if src.contains("fee = 1") {
        println!("TAP version 14");
        println!("1..1");
        println!("not ok 1 - adds the service fee");
        std::process::exit(1);
    }
    if src.contains("fee = 3") {
        println!("TAP version 14");
        println!("1..1");
        println!("not ok 2 - adds the service fee # TODO");
        std::process::exit(1);
    }
    if src.contains("fee = 9") {
        println!("TAP version 14");
        println!("1..1");
        println!("not ok 1 - calculates another total");
        std::process::exit(1);
    }
    println!("TAP version 14\n1..1\nok 1 - adds the service fee");
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                tap_runner_rs.to_str().unwrap(),
                "-o",
                tap_runner_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    for (rep, pat) in [
        ("const fee = 1;\n", "not ok 1 - adds the service fee"),
        ("const fee = 3;\n", "not ok"),
    ] {
        write_file(
            tap_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "tap-title-spaces",
                    "source": "fee.js",
                    "find": "const fee = 2;\n",
                    "replace": rep,
                    "test_argv": [tap_runner_bin.to_str().unwrap()],
                    "expect_test": "adds the service fee",
                    "expect_failure_output": pat
                }]
            })
            .to_string(),
        );
        let ok_tap = run_gates(tap_dir, "gates.json", "unit-mutants").expect(
            "TAP failure line with spaces in title must match `expect_test` (#120 point 4)",
        );
        assert_eq!(ok_tap.results["unit_mutants"]["mutants_killed"], 1);
    }
    // Negative TAP: different title MUST still be refused!
    write_file(
        tap_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "tap-wrong-title",
                "source": "fee.js",
                "find": "const fee = 2;\n",
                "replace": "const fee = 9;\n",
                "test_argv": [tap_runner_bin.to_str().unwrap()],
                "expect_test": "adds the service fee",
                "expect_failure_output": "not ok"
            }]
        })
        .to_string(),
    );
    let err_tap_neg = run_gates(tap_dir, "gates.json", "unit-mutants")
        .expect_err("TAP failure of a different test title must stay refused (#120 point 4)");
    assert!(
        err_tap_neg.contains("expected test \"adds the service fee\" did not fail"),
        "got: {err_tap_neg}"
    );

    // --- Point 2 (`boundary-flow`): zero-argument getters (`msg.partition()`, `cursor.position()`) pass
    //     both directly and inside macro arguments, while `min()`, `max()`, `unwrap_or_default()` and
    //     1-argument `partition(...)` / `position(...)` remain deciding! ---
    let bf_tmp = tempfile::tempdir().unwrap();
    let bf_dir = bf_tmp.path();
    let sha = "a".repeat(64);
    write_file(
        bf_dir,
        "src/policy.rs",
        r#"use vstd::prelude::*;
verus! {
pub struct Row {
    pub public: bool,
    pub score: u32,
}
pub fn is_public(row: &Row) -> (ok: bool)
    ensures ok == row.public,
{
    row.public
}
pub fn cmp_rows(a: &Row, b: &Row) -> (ord: core::cmp::Ordering)
    ensures true,
{
    core::cmp::Ordering::Equal
}
pub fn row_key(row: &Row) -> (k: u32)
    ensures k == row.score,
{
    row.score
}
pub fn same_row(a: &mut Row, b: &mut Row) -> (eq: bool)
    ensures eq == a.public,
{
    a.public
}
pub fn map_public(row: Row) -> (out: Option<Row>)
    ensures true,
{
    None
}
}
"#,
    );
    write_file(
        bf_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );

    // 2a. Zero-argument getters (`msg.partition()`, `cursor.position()`, and inside `vec![...]`) MUST PASS:
    write_file(
        bf_dir,
        "src/lib.rs",
        &format!(
            r#"pub mod policy;
pub trait Message {{
    fn partition(&self) -> i32;
}}
// verus-boundary {sha} Reads the broker partition number from the message.
pub fn source_partition(msg: &impl Message) -> i32 {{
    msg.partition()
}}
// verus-boundary {sha} Reads current byte offset from the cursor and packs values into a vector.
pub fn cursor_offset_and_macro_getters(cursor: &std::io::Cursor<Vec<u8>>, msg: &impl Message) -> (u64, Vec<i32>) {{
    (cursor.position(), vec![msg.partition()])
}}
"#
        ),
    );
    run_gates(bf_dir, "gates.json", "boundary-flow").expect(
        "zero-argument getters `msg.partition()` and `cursor.position()` must pass (#120 point 2)",
    );

    // 2b. Zero-argument `min()`, `max()`, and `unwrap_or_default()` (both directly and inside `vec![...]`) MUST stay refused!
    for zero_arg_deciding_body in [
        "pub fn f(it: std::vec::IntoIter<u32>) -> Option<u32> { it.min() }",
        "pub fn f(it: std::vec::IntoIter<u32>) -> Option<u32> { it.max() }",
        "pub fn f(opt: Option<u32>) -> u32 { opt.unwrap_or_default() }",
        "pub fn f(it: std::vec::IntoIter<u32>) -> Vec<Option<u32>> { vec![it.min()] }",
        "pub fn f(it: std::vec::IntoIter<u32>) -> Vec<Option<u32>> { vec![it.max()] }",
        "pub fn f(opt: Option<u32>) -> Vec<u32> { vec![opt.unwrap_or_default()] }",
    ] {
        write_file(
            bf_dir,
            "src/lib.rs",
            &format!(
                "pub mod policy;\n// verus-boundary {sha} Reads value from input without naming a proved function.\n{zero_arg_deciding_body}\n"
            ),
        );
        assert!(
            run_gates(bf_dir, "gates.json", "boundary-flow").is_err(),
            "zero-argument `{zero_arg_deciding_body}` must stay refused (#120 point 2)"
        );
    }

    // --- Point 5 (`boundary-flow`): `crate::allowed(age)` and `self::allowed(age)` in crate root
    //     MUST NOT count for 2-level nested `crate::policy::sales::allowed`! ---
    let p5_tmp = tempfile::tempdir().unwrap();
    let p5_dir = p5_tmp.path();
    write_file(p5_dir, "src/policy/mod.rs", "pub mod sales;\n");
    write_file(
        p5_dir,
        "src/policy/sales.rs",
        r#"use vstd::prelude::*;
verus! {
pub fn allowed(age: u8) -> (ok: bool)
    ensures ok == (age >= 18),
{
    age >= 18
}
}
"#,
    );
    write_file(
        p5_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );
    for (call_expr, reason_target) in [
        ("crate::allowed(age)", "crate::policy::sales::allowed"),
        ("crate::allowed(age)", "policy::sales::allowed"),
        ("self::allowed(age)", "crate::policy::sales::allowed"),
        ("self::allowed(age)", "policy::sales::allowed"),
    ] {
        write_file(
            p5_dir,
            "src/lib.rs",
            &format!(
                "pub mod policy;\nfn allowed(_age: u8) -> bool {{ true }}\n// verus-boundary {sha} Checks age and delegates to {reason_target}.\npub fn gate(age: u8) -> bool {{\n    {call_expr}\n}}\n"
            ),
        );
        assert!(
            run_gates(p5_dir, "gates.json", "boundary-flow").is_err(),
            "{call_expr} in crate root must be refused for nested {reason_target} (#120 point 5)"
        );
    }
    // Positive 5b: calling `crate::policy::sales::allowed(age)` directly passes!
    write_file(
        p5_dir,
        "src/lib.rs",
        &format!(
            "pub mod policy;\nfn allowed(_age: u8) -> bool {{ true }}\n// verus-boundary {sha} Checks age and delegates to crate::policy::sales::allowed.\npub fn gate(age: u8) -> bool {{\n    crate::policy::sales::allowed(age)\n}}\n"
        ),
    );
    run_gates(p5_dir, "gates.json", "boundary-flow")
        .expect("calling `crate::policy::sales::allowed(age)` directly must pass (#120 point 5)");

    // --- Point 6 (`boundary-flow`): `-> (allowed: bool)` inside `verus! { }` is recognized as a `bool` return! ---
    write_file(
        bf_dir,
        "src/lib.rs",
        &format!(
            r#"pub mod policy;
use vstd::prelude::*;
verus! {{
// verus-boundary {sha} Reads the suspension flag from the user record.
pub fn may_post(suspended: bool) -> (allowed: bool) {{
    !suspended
}}
}}
"#
        ),
    );
    assert!(
        run_gates(bf_dir, "gates.json", "boundary-flow").is_err(),
        "`-> (allowed: bool)` inside `verus! {{ }}` must be treated as a `bool` decision return (#120 point 6)"
    );
    write_file(
        bf_dir,
        "src/lib.rs",
        &format!(
            r#"pub mod policy;
use vstd::prelude::*;
verus! {{
// verus-boundary {sha} Reads the row and delegates visibility decision to policy::is_public.
pub fn may_post(row: &policy::Row) -> (allowed: bool) {{
    policy::is_public(row)
}}
}}
"#
        ),
    );
    run_gates(bf_dir, "gates.json", "boundary-flow")
        .expect("`-> (allowed: bool)` delegating to `policy::is_public` must pass (#120 point 6)");

    // --- Point 7 (`boundary-flow`): All 11 new selecting/comparing methods (`rfind`, `partition_point`,
    //     `map_while`, `min_by`, `min_by_key`, `max_by`, `max_by_key`, `dedup_by`, `dedup_by_key`,
    //     `binary_search_by`, `binary_search_by_key`) with operator-free arguments and non-`bool` return types ---
    for (method_name, unproved_fn, proved_fn, reason_fn) in [
        (
            "rfind",
            "pub fn step(rows: &[policy::Row]) -> Option<&policy::Row> {\n    rows.iter().rfind(|r| r.public)\n}",
            "pub fn step(rows: &[policy::Row]) -> Option<&policy::Row> {\n    rows.iter().rfind(|r| policy::is_public(r))\n}",
            "policy::is_public",
        ),
        (
            "partition_point",
            "pub fn step(rows: &[policy::Row]) -> usize {\n    rows.partition_point(|r| r.public)\n}",
            "pub fn step(rows: &[policy::Row]) -> usize {\n    rows.partition_point(|r| policy::is_public(r))\n}",
            "policy::is_public",
        ),
        (
            "map_while",
            "pub fn step(rows: Vec<policy::Row>, opt: Option<policy::Row>) -> Vec<policy::Row> {\n    rows.into_iter().map_while(|_| opt.clone()).collect()\n}",
            "pub fn step(rows: Vec<policy::Row>) -> Vec<policy::Row> {\n    rows.into_iter().map_while(policy::map_public).collect()\n}",
            "policy::map_public",
        ),
        (
            "min_by",
            "pub fn step(rows: &[policy::Row]) -> Option<&policy::Row> {\n    rows.iter().min_by(|_, _| core::cmp::Ordering::Equal)\n}",
            "pub fn step(rows: &[policy::Row]) -> Option<&policy::Row> {\n    rows.iter().min_by(|a, b| policy::cmp_rows(a, b))\n}",
            "policy::cmp_rows",
        ),
        (
            "min_by_key",
            "pub fn step(rows: &[policy::Row]) -> Option<&policy::Row> {\n    rows.iter().min_by_key(|r| r.score)\n}",
            "pub fn step(rows: &[policy::Row]) -> Option<&policy::Row> {\n    rows.iter().min_by_key(|r| policy::row_key(r))\n}",
            "policy::row_key",
        ),
        (
            "max_by",
            "pub fn step(rows: &[policy::Row]) -> Option<&policy::Row> {\n    rows.iter().max_by(|_, _| core::cmp::Ordering::Equal)\n}",
            "pub fn step(rows: &[policy::Row]) -> Option<&policy::Row> {\n    rows.iter().max_by(|a, b| policy::cmp_rows(a, b))\n}",
            "policy::cmp_rows",
        ),
        (
            "max_by_key",
            "pub fn step(rows: &[policy::Row]) -> Option<&policy::Row> {\n    rows.iter().max_by_key(|r| r.score)\n}",
            "pub fn step(rows: &[policy::Row]) -> Option<&policy::Row> {\n    rows.iter().max_by_key(|r| policy::row_key(r))\n}",
            "policy::row_key",
        ),
        (
            "dedup_by",
            "pub fn step(rows: &mut Vec<policy::Row>) {\n    rows.dedup_by(|a, _| a.public);\n}",
            "pub fn step(rows: &mut Vec<policy::Row>) {\n    rows.dedup_by(|a, b| policy::same_row(a, b));\n}",
            "policy::same_row",
        ),
        (
            "dedup_by_key",
            "pub fn step(rows: &mut Vec<policy::Row>) {\n    rows.dedup_by_key(|r| r.score);\n}",
            "pub fn step(rows: &mut Vec<policy::Row>) {\n    rows.dedup_by_key(|r| policy::row_key(r));\n}",
            "policy::row_key",
        ),
        (
            "binary_search_by",
            "pub fn step(rows: &[policy::Row]) -> Result<usize, usize> {\n    rows.binary_search_by(|_| core::cmp::Ordering::Equal)\n}",
            "pub fn step(rows: &[policy::Row], probe: &policy::Row) -> Result<usize, usize> {\n    rows.binary_search_by(|r| policy::cmp_rows(r, probe))\n}",
            "policy::cmp_rows",
        ),
        (
            "binary_search_by_key",
            "pub fn step(rows: &[policy::Row]) -> Result<usize, usize> {\n    rows.binary_search_by_key(&0u32, |r| r.score)\n}",
            "pub fn step(rows: &[policy::Row]) -> Result<usize, usize> {\n    rows.binary_search_by_key(&0u32, |r| policy::row_key(r))\n}",
            "policy::row_key",
        ),
    ] {
        write_file(
            bf_dir,
            "src/lib.rs",
            &format!(
                "pub mod policy;\n// verus-boundary {sha} Processes slice without naming a proved function.\n{unproved_fn}\n"
            ),
        );
        assert!(
            run_gates(bf_dir, "gates.json", "boundary-flow").is_err(),
            "`{method_name}` with operator-free predicate must be refused without a proved function (#120 point 7)"
        );

        write_file(
            bf_dir,
            "src/lib.rs",
            &format!(
                "pub mod policy;\n// verus-boundary {sha} Processes slice and delegates decision to {reason_fn}.\n{proved_fn}\n"
            ),
        );
        run_gates(bf_dir, "gates.json", "boundary-flow").unwrap_or_else(|e| {
            panic!("`{method_name}` delegating to `{reason_fn}` must pass (#120 point 7): {e}")
        });
    }
}

#[test]
fn issue_125_tap_title_final_attr_verus_nextest_bad_values_and_double_dash_argv() {
    let tmp = tempfile::tempdir().unwrap();
    let sha = "a".repeat(64);

    // --- Point 1: TAP title comparison is final — a passed `fee` must NOT get credit for `not ok 1 - fee rounding`! ---
    let tap_dir = tmp.path().join("tap_125");
    write_file(
        &tap_dir,
        "src/lib.rs",
        "pub fn fee_calc(n: u32) -> u32 { n + 2 }\n",
    );
    let tap_runner_rs = tmp.path().join("tap_runner_125.rs");
    let tap_runner_bin = tmp.path().join("tap_runner_125");
    fs::write(
        &tap_runner_rs,
        r#"fn main() {
    let src = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    println!("TAP version 13\n1..2");
    if src.contains("n + 1") {
        println!("not ok 1 - fee rounding");
        println!("ok 2 - fee");
        std::process::exit(1);
    }
    println!("ok 1 - fee rounding");
    println!("ok 2 - fee");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                tap_runner_rs.to_str().unwrap(),
                "-o",
                tap_runner_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    for (expect_test, expect_fail_out, should_pass) in [
        ("fee", "not ok 1 - fee", false),
        ("fee", "not ok", false),
        ("fee rounding", "not ok", true),
        ("fee rounding", "not ok 1 - fee rounding", true),
    ] {
        write_file(
            &tap_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "tap-title-final",
                    "source": "src/lib.rs",
                    "find": "n + 2",
                    "replace": "n + 1",
                    "test_argv": [tap_runner_bin.to_str().unwrap()],
                    "expect_test": expect_test,
                    "expect_failure_output": expect_fail_out
                }]
            })
            .to_string(),
        );
        let res = run_gates(&tap_dir, "gates.json", "unit-mutants");
        assert_eq!(
            res.is_ok(),
            should_pass,
            "TAP expect_test={expect_test:?}, expect_failure_output={expect_fail_out:?} expected should_pass={should_pass} (#125 point 1), got: {res:?}"
        );
    }

    // --- Point 2: Attribute in front of `verus!` (`#[rustfmt::skip]\nverus! { ... }`) in BOTH `boundary-flow` and `proof-controls`! ---
    let attr_dir = tmp.path().join("attr_verus_125");
    write_file(
        &attr_dir,
        "src/lib.rs",
        &format!(
            r#"use vstd::prelude::*;

#[rustfmt::skip]
verus! {{
pub fn fee(amount: u32) -> (out: u32)
    ensures out == amount / 10,
{{
    amount / 10
}}
}}

// verus-boundary {sha} Reads the invoice amount and delegates calculation to fee.
pub fn invoice_fee(amount: u32) -> u32 {{
    amount
}}
"#
        ),
    );
    write_file(
        &attr_dir,
        "bf_gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );
    let bf_err = run_gates(&attr_dir, "bf_gates.json", "boundary-flow")
        .expect_err("boundary-flow must see `fee` behind #[rustfmt::skip] verus! and refuse uncalled `fee` (#125 point 2)");
    assert!(
        bf_err.contains("does not call 'fee' in its body"),
        "expected uncalled `fee` violation, got: {bf_err}"
    );

    // When `invoice_fee` actually calls `fee(amount)`, `boundary-flow` MUST pass!
    write_file(
        &attr_dir,
        "src/lib.rs",
        &format!(
            r#"use vstd::prelude::*;

#[rustfmt::skip]
verus! {{
pub fn fee(amount: u32) -> (out: u32)
    ensures out == amount / 10,
{{
    amount / 10
}}
}}

// verus-boundary {sha} Reads the invoice amount and delegates calculation to fee.
pub fn invoice_fee(amount: u32) -> u32 {{
    fee(amount)
}}
"#
        ),
    );
    let bf_ok = run_gates(&attr_dir, "bf_gates.json", "boundary-flow")
        .expect("boundary-flow must pass when `invoice_fee` calls `fee(amount)` behind #[rustfmt::skip] verus! (#125 point 2)");
    assert_eq!(
        bf_ok.results["boundary_flow"]["boundary_functions_checked"],
        1
    );

    // `proof-controls` on `fee` behind `#[rustfmt::skip]\nverus! { ... }`:
    let fake_verus_rs = tmp.path().join("fake_verus_125.rs");
    let fake_verus_bin = tmp.path().join("fake_verus_125");
    fs::write(
        &fake_verus_rs,
        r#"fn main() {
    let src = std::fs::read_to_string("src/lib.rs").expect("read verus root");
    if src.contains("OUTSIDE_SPAN_125") {
        eprintln!("error: postcondition not satisfied\n  --> src/lib.rs:13:5\n   |\n13 | pub fn invoice_fee(amount: u32) -> u32 {{\n   |     ^^^^^^ failed this postcondition\nverification results:: 0 verified, 1 errors");
        std::process::exit(1);
    }
    if src.contains("amount / 5") {
        eprintln!("error: postcondition not satisfied\n  --> src/lib.rs:6:13\n   |\n6 |     ensures out == amount / 10,\n   |             ^^^^^^^^^^^^^^^^^^ failed this postcondition\nverification results:: 0 verified, 1 errors");
        std::process::exit(1);
    }
    println!("verification results:: 1 verified, 0 errors");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                fake_verus_rs.to_str().unwrap(),
                "-o",
                fake_verus_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let mut verus_bins = vec![("standin", fake_verus_bin.to_str().unwrap())];
    if Command::new("verus")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        verus_bins.push(("real", "verus"));
    }
    for (vlabel, vbin) in &verus_bins {
        write_file(
            &attr_dir,
            "pc_gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "proof_controls": [{
                    "id": "attr-verus-fee",
                    "source": "src/lib.rs",
                    "root": "src/lib.rs",
                    "function": "fee",
                    "find": "    amount / 10\n}",
                    "replace": "    amount / 5\n}",
                    "expect_output": "postcondition not satisfied",
                    "verus": vbin
                }]
            })
            .to_string(),
        );
        let pc_ok = run_gates(&attr_dir, "pc_gates.json", "proof-controls").unwrap_or_else(|e| {
            panic!("proof-controls ({vlabel}) must find `fee` behind #[rustfmt::skip] verus! and pass (#125 point 2): {e}")
        });
        assert_eq!(pc_ok.results["proof_controls"]["controls_verified"], 1);
    }

    // Also verify span attribution rejects an error outside `fee` (at line 13 in `invoice_fee`):
    write_file(
        &attr_dir,
        "pc_outside_gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "attr-verus-outside",
                "source": "src/lib.rs",
                "root": "src/lib.rs",
                "function": "fee",
                "find": "    amount / 10\n}",
                "replace": "    amount / 10 /* OUTSIDE_SPAN_125 */\n}",
                "expect_output": "postcondition not satisfied",
                "verus": fake_verus_bin.to_str().unwrap()
            }]
        })
        .to_string(),
    );
    assert!(
        run_gates(&attr_dir, "pc_outside_gates.json", "proof-controls").is_err(),
        "proof-controls must reject Verus error outside `fee` span (#125 point 2)"
    );

    // --- Point 3: Nextest option without its value or with an unknown value must NOT overwrite the next flag or pass! ---
    let nx_dir = tmp.path().join("nx_125");
    write_file(
        &nx_dir,
        "Cargo.toml",
        "[package]\nname = \"nx_125\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        &nx_dir,
        "Cargo.lock",
        "# This file is automatically @generated by Cargo.\nversion = 4\n\n[[package]]\nname = \"nx_125\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        &nx_dir,
        "src/lib.rs",
        "pub fn fee(n: u32) -> u32 { n + 2 }\n#[test]\nfn fee_test() { assert_eq!(fee(1), 3); }\n",
    );

    let nx_standin_rs = tmp.path().join("nx_cargo_125.rs");
    let nx_standin_dir = tmp.path().join("fake_cargo_dir_125");
    fs::create_dir_all(&nx_standin_dir).unwrap();
    let nx_standin_bin = nx_standin_dir.join("cargo");
    fs::write(
        &nx_standin_rs,
        r#"fn valid_val(opt: &str, v: &str) -> bool {
    match opt {
        "--color" => matches!(v, "auto" | "always" | "never"),
        "--success-output" | "--failure-output" => matches!(v, "immediate" | "immediate-final" | "final" | "never"),
        "--status-level" => matches!(v, "none" | "fail" | "retry" | "slow" | "leak" | "pass" | "skip" | "all"),
        _ => true,
    }
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1usize;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" { break; }
        if matches!(a, "--color" | "--success-output" | "--failure-output" | "--status-level") {
            let Some(v) = args.get(i + 1) else {
                eprintln!("error: a value is required for '{a}' but none was supplied");
                std::process::exit(2);
            };
            if !valid_val(a, v) {
                eprintln!("error: invalid value '{v}' for '{a}'");
                std::process::exit(2);
            }
            i += 2;
            continue;
        }
        for opt in ["--color", "--success-output", "--failure-output", "--status-level"] {
            let pref = format!("{opt}=");
            if let Some(v) = a.strip_prefix(&pref) {
                if !valid_val(opt, v) {
                    eprintln!("error: invalid value '{v}' for '{opt}'");
                    std::process::exit(2);
                }
            }
        }
        i += 1;
    }
    let src = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    if src.contains("n + 1") {
        eprintln!("        FAIL [   0.004s] (1/1) nx_125 fee_test");
        eprintln!("     Summary [   0.005s] 1 test run: 0 passed, 1 failed, 0 skipped");
        std::process::exit(100);
    }
    eprintln!("        PASS [   0.004s] (1/1) nx_125 fee_test");
    eprintln!("     Summary [   0.005s] 1 test run: 1 passed, 0 skipped");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("rustc")
            .args([
                nx_standin_rs.to_str().unwrap(),
                "-o",
                nx_standin_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let mut nx_runners: Vec<(&str, &str)> = vec![("standin", nx_standin_bin.to_str().unwrap())];
    if Command::new("cargo")
        .args(["nextest", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        nx_runners.push(("real", "cargo"));
    }
    for (rlabel, cprog) in &nx_runners {
        for bad_tail in [
            vec!["--success-output", "--locked"],
            vec!["--color", "--locked"],
            vec!["--failure-output", "--locked"],
            vec!["--status-level", "--locked"],
            vec!["--locked", "--success-output"],
            vec!["--locked", "--success-output=always"],
            vec!["--locked", "--color=vivid"],
            vec!["--locked", "--failure-output=always"],
            vec!["--locked", "--status-level=always"],
        ] {
            let mut argv = vec![(*cprog).to_owned(), "nextest".to_owned(), "run".to_owned()];
            argv.extend(bad_tail.iter().map(|s| (*s).to_owned()));
            write_file(
                &nx_dir,
                "gates.json",
                &json!({
                    "schema": "openchrono-backend-gates/v1",
                    "unit_mutants": [{
                        "id": "bad-nextest-arg",
                        "source": "src/lib.rs",
                        "find": "n + 2",
                        "replace": "n + 1",
                        "test_argv": argv,
                        "expect_test": "fee_test"
                    }]
                })
                .to_string(),
            );
            assert!(
                run_gates(&nx_dir, "gates.json", "unit-mutants").is_err(),
                "broken nextest options {bad_tail:?} ({rlabel}) must be refused (#125 point 3)"
            );
        }

        // Valid nextest option values still normalize cleanly and pass:
        write_file(
            &nx_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "good-nextest-arg",
                    "source": "src/lib.rs",
                    "find": "n + 2",
                    "replace": "n + 1",
                    "test_argv": [
                        *cprog,
                        "nextest",
                        "run",
                        "--locked",
                        "--color",
                        "always",
                        "--success-output=immediate",
                        "--failure-output",
                        "immediate-final",
                        "--status-level=fail"
                    ],
                    "expect_test": "fee_test"
                }]
            })
            .to_string(),
        );
        let nx_ok = run_gates(&nx_dir, "gates.json", "unit-mutants").unwrap_or_else(|e| {
            panic!("valid nextest option values ({rlabel}) must pass (#125 point 3): {e}")
        });
        assert_eq!(nx_ok.results["unit_mutants"]["mutants_killed"], 1);
    }

    // --- Point 4: `cargo run --bin xtask -- test` (and `-- nextest`) is a custom runner, NOT `cargo test` / `cargo nextest`! ---
    let xt_dir = tmp.path().join("xtask_125");
    write_file(
        &xt_dir,
        "Cargo.toml",
        "[package]\nname = \"xtask_125\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        &xt_dir,
        "Cargo.lock",
        "# This file is automatically @generated by Cargo.\nversion = 4\n\n[[package]]\nname = \"xtask_125\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        &xt_dir,
        "src/lib.rs",
        "pub fn calc_fee(n: u32) -> u32 { n + 2 }\n",
    );
    write_file(
        &xt_dir,
        "src/bin/xtask.rs",
        r#"fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    assert!(args == ["test"] || args == ["nextest"], "unexpected xtask args: {args:?}");
    if xtask_125::calc_fee(1) == 3 {
        println!("XTASK_PASS calc_fee");
        std::process::exit(0);
    } else {
        eprintln!("XTASK_FAIL calc_fee");
        std::process::exit(1);
    }
}
"#,
    );

    for subcmd in ["test", "nextest"] {
        write_file(
            &xt_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "xtask-custom-runner",
                    "source": "src/lib.rs",
                    "find": "n + 2",
                    "replace": "n + 1",
                    "test_argv": ["cargo", "run", "--locked", "--bin", "xtask", "--", subcmd],
                    "expect_test": "calc_fee",
                    "expect_failure_output": "XTASK_FAIL"
                }]
            })
            .to_string(),
        );
        let xt_ok = run_gates(&xt_dir, "gates.json", "unit-mutants").unwrap_or_else(|e| {
            panic!("`cargo run --locked --bin xtask -- {subcmd}` custom runner must pass (#125 point 4): {e}")
        });
        assert_eq!(xt_ok.results["unit_mutants"]["mutants_killed"], 1);
    }

    // Without `expect_failure_output`, `cargo run --bin xtask -- test` must be refused as an unrecognized custom runner!
    write_file(
        &xt_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "xtask-no-pattern",
                "source": "src/lib.rs",
                "find": "n + 2",
                "replace": "n + 1",
                "test_argv": ["cargo", "run", "--locked", "--bin", "xtask", "--", "test"],
                "expect_test": "calc_fee"
            }]
        })
        .to_string(),
    );
    let xt_no_pat_err = run_gates(&xt_dir, "gates.json", "unit-mutants")
        .expect_err("`cargo run --bin xtask -- test` without expect_failure_output must be refused (#125 point 4)");
    assert!(
        xt_no_pat_err.contains("unrecognized test runner"),
        "expected unrecognized test runner error, got: {xt_no_pat_err}"
    );
}

#[test]
fn issue_129_attributed_verus_context_xtask_alias_workspace_links_and_tap_titles() {
    let tmp = tempfile::tempdir().unwrap();
    let sha = "a".repeat(64);

    // --- Point 1: `verus!` behind an attribute keeps surrounding module/import context and real file line numbers ---
    let p1_dir = tmp.path().join("attr_ctx_129");
    write_file(
        &p1_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );

    // Exact example from #129 point 1: `gate` is on line 13 (marker on line 12), calls `crate::allowed`
    // while reason names `crate::policy::allowed` -> MUST be refused with line 12 (not line 4)!
    write_file(
        &p1_dir,
        "src/lib.rs",
        &format!(
            "use vstd::prelude::*;\npub mod policy {{\n    use vstd::prelude::*;\n    verus! {{\n    pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 3), {{ level >= 3 }}\n    }}\n}}\n#[rustfmt::skip]\nverus! {{\npub fn allowed(level: u8) -> (ok: bool) ensures ok == (level > 0), {{ level > 0 }}\n\n// verus-boundary {sha} Reads the level and delegates access to crate::policy::allowed.\npub fn gate(level: u8) -> bool {{\n    crate::allowed(level)\n}}\n}}\n"
        ),
    );
    let p1_wrong_call_err = run_gates(&p1_dir, "gates.json", "boundary-flow")
        .expect_err("calling crate::allowed instead of crate::policy::allowed inside #[rustfmt::skip] verus! must be refused (#129 point 1)");
    assert!(
        p1_wrong_call_err.contains("src/lib.rs:12:")
            && !p1_wrong_call_err.contains("src/lib.rs:4:"),
        "expected real file line `src/lib.rs:12:`, got: {p1_wrong_call_err}"
    );

    // Missing call completely inside `#[rustfmt::skip] verus!` -> MUST also report real file line `src/lib.rs:12:` (not line 4)!
    write_file(
        &p1_dir,
        "src/lib.rs",
        &format!(
            "use vstd::prelude::*;\npub mod policy {{\n    use vstd::prelude::*;\n    verus! {{\n    pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 3), {{ level >= 3 }}\n    }}\n}}\n#[rustfmt::skip]\nverus! {{\npub fn allowed(level: u8) -> (ok: bool) ensures ok == (level > 0), {{ level > 0 }}\n\n// verus-boundary {sha} Reads the level and delegates access to crate::policy::allowed.\npub fn gate(level: u8) -> bool {{\n    level >= 3\n}}\n}}\n"
        ),
    );
    let p1_missing_call_err = run_gates(&p1_dir, "gates.json", "boundary-flow")
        .expect_err("missing call inside #[rustfmt::skip] verus! must be refused (#129 point 1)");
    assert!(
        p1_missing_call_err.contains("src/lib.rs:12:")
            && !p1_missing_call_err.contains("src/lib.rs:4:"),
        "expected real file line `src/lib.rs:12:`, got: {p1_missing_call_err}"
    );

    // Calling `crate::policy::allowed(level)` (and an imported function inside an attributed + qualified `vstd::prelude::verus!`) MUST pass!
    write_file(
        &p1_dir,
        "src/lib.rs",
        &format!(
            "use vstd::prelude::*;\npub mod policy {{\n    use vstd::prelude::*;\n    verus! {{\n    pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 3), {{ level >= 3 }}\n    }}\n}}\n#[rustfmt::skip]\nverus! {{\npub fn allowed(level: u8) -> (ok: bool) ensures ok == (level > 0), {{ level > 0 }}\n\n// verus-boundary {sha} Reads the level and delegates access to crate::policy::allowed.\npub fn gate(level: u8) -> bool {{\n    crate::policy::allowed(level)\n}}\n}}\n\npub mod sub {{\n    use crate::policy::allowed;\n    #[rustfmt::skip]\n    // comment between attribute and path-qualified verus!\n    vstd::prelude::verus! {{\n    // verus-boundary {sha} Reads the level and delegates access to crate::policy::allowed.\n    pub fn sub_gate(level: u8) -> bool {{\n        allowed(level)\n    }}\n    }}\n}}\n"
        ),
    );
    let p1_ok = run_gates(&p1_dir, "gates.json", "boundary-flow").unwrap_or_else(|e| {
        panic!("calling crate::policy::allowed inside attributed verus! blocks must pass (#129 point 1): {e}")
    });
    assert_eq!(
        p1_ok.results["boundary_flow"]["boundary_functions_checked"],
        2
    );

    // --- Point 2: `cargo xtask test` alias with `expect_failure_output` is a custom runner, while `cargo llvm-cov nextest` without `expect_failure_output` stays a Cargo test runner ---
    let p2_dir = tmp.path().join("xtask_alias_129");
    write_file(
        &p2_dir,
        ".cargo/config.toml",
        "[alias]\nxtask = \"run --locked --bin xtask --\"\n",
    );
    write_file(
        &p2_dir,
        "Cargo.toml",
        "[package]\nname = \"xtask_alias_129\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        &p2_dir,
        "Cargo.lock",
        "# This file is automatically @generated by Cargo.\nversion = 4\n\n[[package]]\nname = \"xtask_alias_129\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        &p2_dir,
        "src/lib.rs",
        "pub fn calc_fee(n: u32) -> u32 { n + 2 }\n",
    );
    write_file(
        &p2_dir,
        "src/bin/xtask.rs",
        r#"fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    assert!(args == ["test"] || args == ["nextest"], "unexpected xtask args: {args:?}");
    if xtask_alias_129::calc_fee(1) == 3 {
        println!("XTASK_PASS calc_fee");
        std::process::exit(0);
    } else {
        eprintln!("XTASK_FAIL calc_fee");
        std::process::exit(1);
    }
}
"#,
    );

    for argv in [
        vec!["cargo", "xtask", "test"],
        vec!["cargo", "--color", "never", "xtask", "nextest"],
    ] {
        write_file(
            &p2_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "xtask-alias-runner",
                    "source": "src/lib.rs",
                    "find": "n + 2",
                    "replace": "n + 1",
                    "test_argv": argv,
                    "expect_test": "calc_fee",
                    "expect_failure_output": "XTASK_FAIL"
                }]
            })
            .to_string(),
        );
        let p2_ok = run_gates(&p2_dir, "gates.json", "unit-mutants").unwrap_or_else(|e| {
            panic!("`{argv:?}` with expect_failure_output must run as custom runner and pass (#129 point 2): {e}")
        });
        assert_eq!(p2_ok.results["unit_mutants"]["mutants_killed"], 1);
    }

    // Without `expect_failure_output`, `cargo xtask test` still fails instead of falsely claiming `test` passed:
    write_file(
        &p2_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "xtask-alias-no-marker",
                "source": "src/lib.rs",
                "find": "n + 2",
                "replace": "n + 1",
                "test_argv": ["cargo", "xtask", "test"],
                "expect_test": "calc_fee"
            }]
        })
        .to_string(),
    );
    assert!(
        run_gates(&p2_dir, "gates.json", "unit-mutants").is_err(),
        "`cargo xtask test` without expect_failure_output must not pass (#129 point 2)"
    );

    // Wrapper `cargo llvm-cov nextest` without `expect_failure_output` MUST keep working as a Cargo/nextest runner:
    let cov_cargo_dir = tmp.path().join("fake_cov_cargo_129");
    fs::create_dir_all(&cov_cargo_dir).unwrap();
    let cov_cargo_rs = tmp.path().join("fake_cov_cargo_129.rs");
    let cov_cargo_bin = cov_cargo_dir.join("cargo");
    fs::write(
        &cov_cargo_rs,
        r#"fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    assert!(args.starts_with(&["llvm-cov".to_string(), "nextest".to_string()]), "unexpected wrapper args: {:?}", args);
    let src = std::fs::read_to_string("src/lib.rs").expect("read src/lib.rs");
    if src.contains("n + 2") {
        eprintln!("        PASS [   0.004s] (1/1) xtask_alias_129 calc_fee");
        eprintln!("     Summary [   0.005s] 1 test run: 1 passed, 0 skipped");
        std::process::exit(0);
    } else {
        eprintln!("        FAIL [   0.004s] (1/1) xtask_alias_129 calc_fee");
        eprintln!("     Summary [   0.005s] 1 test run: 0 passed, 1 failed, 0 skipped");
        std::process::exit(100);
    }
}
"#,
    )
    .unwrap();
    let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    assert!(
        Command::new(&rustc_bin)
            .args([
                "--edition=2024",
                cov_cargo_rs.to_str().unwrap(),
                "-o",
                cov_cargo_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    write_file(
        &p2_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "llvm-cov-nextest-wrapper",
                "source": "src/lib.rs",
                "find": "n + 2",
                "replace": "n + 1",
                "test_argv": [cov_cargo_bin.to_str().unwrap(), "llvm-cov", "nextest"],
                "expect_test": "calc_fee"
            }]
        })
        .to_string(),
    );
    let cov_ok = run_gates(&p2_dir, "gates.json", "unit-mutants").unwrap_or_else(|e| {
        panic!("`cargo llvm-cov nextest` without expect_failure_output must keep working (#129 point 2): {e}")
    });
    assert_eq!(cov_ok.results["unit_mutants"]["mutants_killed"], 1);

    // --- Point 3: `unit-mutants` copies relative links inside the workspace (linked README and linked directory),
    //     while links escaping outside the workspace and absolute links are NOT copied ---
    let outside_file = tmp.path().join("outside_secret_129.txt");
    fs::write(&outside_file, "outside-workspace\n").unwrap();

    let p3_ws = tmp.path().join("ws_links_129");
    write_file(
        &p3_ws,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/app\"]\nresolver = \"2\"\n",
    );
    write_file(
        &p3_ws,
        "Cargo.lock",
        "# This file is automatically @generated by Cargo.\nversion = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n",
    );
    write_file(&p3_ws, "README.md", "# Workspace README\n");
    write_file(&p3_ws, "sql/schema.sql", "CREATE TABLE orders (id INT);\n");
    write_file(
        &p3_ws,
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        &p3_ws,
        "crates/app/src/lib.rs",
        r#"#![doc = include_str!("../README.md")]

pub const SCHEMA: &str = include_str!("../sql/schema.sql");

pub fn min_total() -> u32 {
    10
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_assets_and_fee_work() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(SCHEMA.contains("CREATE TABLE orders"));
        assert!(dir.join("README.md").is_symlink());
        assert!(dir.join("sql").is_symlink());
        assert!(
            std::fs::symlink_metadata(dir.join("outside_rel.txt")).is_err(),
            "relative symlink pointing outside the workspace must not be copied"
        );
        assert!(
            std::fs::symlink_metadata(dir.join("inside_abs.txt")).is_err(),
            "absolute symlink must not be copied"
        );
        assert_eq!(min_total(), 10);
    }
}
"#,
    );
    // Relative symlinks staying inside the workspace:
    std::os::unix::fs::symlink("../../README.md", p3_ws.join("crates/app/README.md")).unwrap();
    std::os::unix::fs::symlink("../../sql", p3_ws.join("crates/app/sql")).unwrap();
    // Relative symlink escaping outside the workspace (`crates/app/../../../outside_secret_129.txt`):
    std::os::unix::fs::symlink(
        "../../../outside_secret_129.txt",
        p3_ws.join("crates/app/outside_rel.txt"),
    )
    .unwrap();
    assert!(
        p3_ws.join("crates/app/outside_rel.txt").exists(),
        "sanity: outside relative symlink resolves in original location"
    );
    // Absolute symlink (even to an in-workspace file) must not be copied:
    std::os::unix::fs::symlink(
        p3_ws.join("README.md"),
        p3_ws.join("crates/app/inside_abs.txt"),
    )
    .unwrap();

    write_file(
        &p3_ws,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "linked-readme-and-sql-dir",
                "source": "crates/app/src/lib.rs",
                "find": "    10",
                "replace": "    20",
                "test_argv": ["cargo", "test", "--locked", "-p", "app"],
                "expect_test": "tests::linked_assets_and_fee_work"
            }]
        })
        .to_string(),
    );
    let p3_ok = run_gates(&p3_ws, "gates.json", "unit-mutants").unwrap_or_else(|e| {
        panic!("linked README.md and linked sql/ directory inside workspace must build and pass unit-mutants (#129 point 3): {e}")
    });
    assert_eq!(p3_ok.results["unit_mutants"]["mutants_killed"], 1);

    // --- Point 4: TAP titles compare the complete title (raw or TAP-unescaped `#`/`\`),
    //     so `Invoice::refund rejects zero` does NOT match `refund rejects zero`, while `(#42)` matches `(\#42)` ---
    let p4_dir = tmp.path().join("tap_129");
    write_file(&p4_dir, "val.txt", "ok\n");
    let tap_runner_rs = p4_dir.join("tap_runner.rs");
    let tap_runner_bin = p4_dir.join("tap_runner");
    fs::write(
        &tap_runner_rs,
        r#"fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let v = std::fs::read_to_string("val.txt").unwrap_or_default();
    if v.trim() == "ok" {
        println!("TAP version 14");
        println!("1..3");
        println!("ok 1 - refund rejects zero");
        println!("ok 2 - Invoice::refund rejects zero");
        println!("ok 3 - refund rejects zero (\\#42) C:\\\\tmp");
        std::process::exit(0);
    }
    println!("TAP version 14");
    println!("1..3");
    match mode.as_str() {
        "other_prefix" => {
            println!("ok 1 - refund rejects zero");
            println!("not ok 2 - Invoice::refund rejects zero");
        }
        "hash_title" => {
            println!("not ok 3 - refund rejects zero (\\#42) C:\\\\tmp");
        }
        other => panic!("unknown tap mode: {other}"),
    }
    std::process::exit(1);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new(&rustc_bin)
            .args([
                "--edition=2024",
                tap_runner_rs.to_str().unwrap(),
                "-o",
                tap_runner_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    // 4a: Failure of `Invoice::refund rejects zero` MUST NOT count for `expect_test = "refund rejects zero"`!
    write_file(
        &p4_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "tap-wrong-prefix",
                "source": "val.txt",
                "find": "ok",
                "replace": "bad",
                "test_argv": [tap_runner_bin.to_str().unwrap(), "other_prefix"],
                "expect_test": "refund rejects zero",
                "expect_failure_output": "not ok"
            }]
        })
        .to_string(),
    );
    let tap_wrong_err = run_gates(&p4_dir, "gates.json", "unit-mutants")
        .expect_err("TAP failure `Invoice::refund rejects zero` must not count for `refund rejects zero` (#129 point 4)");
    assert!(
        tap_wrong_err.contains("tap-wrong-prefix"),
        "expected tap-wrong-prefix survival/refusal, got: {tap_wrong_err}"
    );

    // 4b: TAP title containing `\#` and `\\` matches both plain unescaped form and raw TAP-escaped form:
    for exp_title in [
        "refund rejects zero (#42) C:\\tmp",
        "refund rejects zero (\\#42) C:\\\\tmp",
    ] {
        write_file(
            &p4_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": "tap-escaped-hash",
                    "source": "val.txt",
                    "find": "ok",
                    "replace": "bad",
                    "test_argv": [tap_runner_bin.to_str().unwrap(), "hash_title"],
                    "expect_test": exp_title,
                    "expect_failure_output": "not ok"
                }]
            })
            .to_string(),
        );
        let tap_ok = run_gates(&p4_dir, "gates.json", "unit-mutants").unwrap_or_else(|e| {
            panic!("TAP title with `#`/`\\` must match `{exp_title}` (#129 point 4): {e}")
        });
        assert_eq!(tap_ok.results["unit_mutants"]["mutants_killed"], 1);
    }
}

#[test]
fn issue_133_verus_keywords_outside_verus_unknown_verus_forms_parse_refusal_nextest_sigterm_and_proof_root_paths()
 {
    let tmp = tempfile::tempdir().unwrap();
    let sha = "a".repeat(64);
    let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());

    // Guideline note (#133 point 4):
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let ci_guideline =
        fs::read_to_string(repo_root.join("guidelines/chrono-harness-ci.md")).unwrap();
    assert!(
        ci_guideline.contains("for a test name with spaces, let the runner print TAP"),
        "chrono-harness-ci.md section 7 must note TAP output for custom-runner test names with spaces (#133 point 4)"
    );

    // Stand-in Verus binary for fast matrix checking across all 24 `(verus_head, keyword)` combinations
    // and the `proofs/../src/policy.rs` root-path test:
    let fake_verus_rs = tmp.path().join("fake_verus_133.rs");
    let fake_verus_bin = tmp.path().join("fake_verus_133");
    fs::write(
        &fake_verus_rs,
        r#"fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root_arg = args.iter().rev().find(|a| a.ends_with(".rs")).expect("verus root arg");
    let target_file = if root_arg == "proofs/lib.rs" {
        if std::path::Path::new("other/src/policy.rs").exists()
            && std::fs::read_to_string("src/policy.rs").unwrap_or_default().contains("WRONG_FILE_133")
        {
            eprintln!("error: postcondition not satisfied\n  --> other/src/policy.rs:4:9\n   |\n4 |         ensures r <= cap,\n   |         ^^^^^^^^^^^^^^^^ failed this postcondition\nverification results:: 0 verified, 1 errors");
            std::process::exit(1);
        }
        "proofs/../src/policy.rs"
    } else {
        root_arg.as_str()
    };
    let src = std::fs::read_to_string(target_file).expect("read target verus file");
    if let Some((idx, _)) = src.lines().enumerate().find(|(_, l)| l.contains("ensures r <= cap")) {
        if src.contains("fee < cap") {
            let line_no = idx + 1;
            eprintln!("error: postcondition not satisfied\n  --> {target_file}:{line_no}:9\n   |\n{line_no} |         ensures r <= cap,\n   |         ^^^^^^^^^^^^^^^^ failed this postcondition\nverification results:: 0 verified, 1 errors");
            std::process::exit(1);
        }
    }
    println!("verification results:: 1 verified, 0 errors");
    std::process::exit(0);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new(&rustc_bin)
            .args([
                "--edition=2024",
                fake_verus_rs.to_str().unwrap(),
                "-o",
                fake_verus_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    // --- Point 1a: All 8 Verus keywords used as ordinary Rust identifiers outside `verus!`,
    //     with `verus!`, `vstd::prelude::verus!`, and `#[rustfmt::skip]\nverus!` ---
    let p1_dir = tmp.path().join("fees_133");
    write_file(
        &p1_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "sources": ["lib.rs"]
            },
            "proof_controls": [{
                "id": "fee",
                "source": "lib.rs",
                "function": "cap_fee",
                "find": "fee > cap",
                "replace": "fee < cap",
                "expect_output": "postcondition not satisfied",
                "verus": fake_verus_bin.to_str().unwrap()
            }]
        })
        .to_string(),
    );

    for verus_head in [
        "verus!",
        "vstd::prelude::verus!",
        "#[rustfmt::skip]\nverus!",
    ] {
        for kw in [
            "exists", "forall", "choose", "proof", "tracked", "ghost", "assert", "assume",
        ] {
            // Missing call in `invoice_fee` MUST be refused by `boundary-flow`, while `proof-controls` finds `cap_fee` and passes!
            write_file(
                &p1_dir,
                "lib.rs",
                &format!(
                    "use vstd::prelude::*;\n{verus_head} {{\n    pub fn cap_fee(fee: u32, cap: u32) -> (r: u32)\n        ensures r <= cap,\n    {{ if fee > cap {{ cap }} else {{ fee }} }}\n}}\n\n// verus-boundary {sha} Reads the invoice fee and delegates the calculation to cap_fee.\npub fn invoice_fee(fee: u32) -> u32 {{ fee }}\n\npub fn receipt(stored: Option<u32>) -> (bool, u32) {{\n    let {kw} = stored.is_some();\n    ({kw}, stored.unwrap_or(0))\n}}\n"
                ),
            );
            let bf_err = run_gates(&p1_dir, "gates.json", "boundary-flow").expect_err(
                "missing cap_fee call must be refused even when Rust code uses a Verus keyword identifier (#133 point 1)",
            );
            assert!(
                bf_err.contains("invoice_fee") && bf_err.contains("cap_fee"),
                "head={verus_head}, kw={kw}: expected invoice_fee/cap_fee refusal, got: {bf_err}"
            );
            let pc_ok = run_gates(&p1_dir, "gates.json", "proof-controls").unwrap_or_else(|e| {
                panic!("head={verus_head}, kw={kw}: proof-controls must find cap_fee and pass (#133 point 1): {e}")
            });
            assert_eq!(pc_ok.results["proof_controls"]["controls_verified"], 1);

            // When `invoice_fee` actually calls `cap_fee(fee, 100)`, `boundary-flow` passes!
            write_file(
                &p1_dir,
                "lib.rs",
                &format!(
                    "use vstd::prelude::*;\n{verus_head} {{\n    pub fn cap_fee(fee: u32, cap: u32) -> (r: u32)\n        ensures r <= cap,\n    {{ if fee > cap {{ cap }} else {{ fee }} }}\n}}\n\n// verus-boundary {sha} Reads the invoice fee and delegates the calculation to cap_fee.\npub fn invoice_fee(fee: u32) -> u32 {{ cap_fee(fee, 100) }}\n\npub fn receipt(stored: Option<u32>) -> (bool, u32) {{\n    let {kw} = stored.is_some();\n    ({kw}, stored.unwrap_or(0))\n}}\n"
                ),
            );
            run_gates(&p1_dir, "gates.json", "boundary-flow").unwrap_or_else(|e| {
                panic!("head={verus_head}, kw={kw}: boundary-flow must pass when cap_fee is called (#133 point 1): {e}")
            });
        }
    }

    // --- Point 1b: `broadcast use {a, b};` inside a proof fn (plus `uninterp spec fn` and `axiom fn`)
    //     gives the exact same results as without them ---
    let make_bcast_lib = |with_new_forms: bool, call_cap: bool| -> String {
        let extra_verus = if with_new_forms {
            "    pub uninterp spec fn abstract_cap(x: int) -> int;\n    pub broadcast proof fn lemma_a(x: int) ensures #[trigger] abstract_cap(x) == abstract_cap(x) {}\n    pub broadcast proof fn lemma_b(x: int) ensures #[trigger] abstract_cap(x) == abstract_cap(x) {}\n    pub axiom fn axiom_cap(x: int) ensures abstract_cap(x) == abstract_cap(x);\n    pub proof fn use_both(x: int) {\n        broadcast use {lemma_a, lemma_b};\n    }\n"
        } else {
            ""
        };
        let body = if call_cap { "cap_fee(fee, 100)" } else { "fee" };
        format!(
            "use vstd::prelude::*;\nverus! {{\n{extra_verus}    pub fn cap_fee(fee: u32, cap: u32) -> (r: u32)\n        ensures r <= cap,\n    {{ if fee > cap {{ cap }} else {{ fee }} }}\n}}\n\n// verus-boundary {sha} Reads the invoice fee and delegates the calculation to cap_fee.\npub fn invoice_fee(fee: u32) -> u32 {{ {body} }}\n"
        )
    };
    for call_cap in [false, true] {
        write_file(&p1_dir, "lib.rs", &make_bcast_lib(false, call_cap));
        let base_bf = run_gates(&p1_dir, "gates.json", "boundary-flow").is_ok();
        let base_pc = run_gates(&p1_dir, "gates.json", "proof-controls").is_ok();

        write_file(&p1_dir, "lib.rs", &make_bcast_lib(true, call_cap));
        let new_bf = run_gates(&p1_dir, "gates.json", "boundary-flow").is_ok();
        let new_pc = run_gates(&p1_dir, "gates.json", "proof-controls").is_ok();

        assert_eq!(base_bf, call_cap);
        assert!(base_pc);
        assert_eq!(
            new_bf, base_bf,
            "broadcast use / uninterp spec / axiom fn must give identical boundary-flow result (call_cap={call_cap}) (#133 point 1)"
        );
        assert_eq!(
            new_pc, base_pc,
            "broadcast use / uninterp spec / axiom fn must give identical proof-controls result (#133 point 1)"
        );
    }

    // --- Point 1c: A file whose `verus!` block cannot be read by the Verus grammar is refused with its file name and line ---
    let bad_verus_dir = tmp.path().join("bad_verus_133");
    write_file(
        &bad_verus_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/broken_verus.rs"]
            }
        })
        .to_string(),
    );
    write_file(
        &bad_verus_dir,
        "src/broken_verus.rs",
        &format!(
            "use vstd::prelude::*;\nverus! {{\n    pub fn cap_fee(fee: u32) -> (r: u32)\n        ensures r == fee,\n    {{\n        let ok: = fee;\n        ok\n    }}\n}}\n// verus-boundary {sha} Reads the invoice fee and delegates to cap_fee.\npub fn invoice_fee(fee: u32) -> u32 {{ fee }}\n"
        ),
    );
    let unparseable_err = run_gates(&bad_verus_dir, "gates.json", "boundary-flow")
        .expect_err("file with unreadable `verus!` block must be refused instead of falling back to Rust grammar (#133 point 1)");
    assert!(
        unparseable_err.contains("Syntax error in Verus source: src/broken_verus.rs:6"),
        "expected Verus syntax error naming `src/broken_verus.rs:6`, got: {unparseable_err}"
    );

    // --- Point 2: `SIGTERM` and `SIGKILL` in nextest output (e.g. from `--max-fail 1:immediate`)
    //     do NOT count as `expect_test` failing its assertions ---
    let p2_dir = tmp.path().join("nextest_sigterm_133");
    write_file(
        &p2_dir,
        "Cargo.toml",
        "[package]\nname = \"nx_sig_133\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        &p2_dir,
        "Cargo.lock",
        "# This file is automatically @generated by Cargo.\nversion = 4\n\n[[package]]\nname = \"nx_sig_133\"\nversion = \"0.1.0\"\n",
    );
    write_file(&p2_dir, "src/lib.rs", "pub fn fee() -> u32 { 10 }\n");

    let sig_cargo_dir = tmp.path().join("fake_sig_cargo_133");
    fs::create_dir_all(&sig_cargo_dir).unwrap();
    let sig_cargo_rs = tmp.path().join("fake_sig_cargo_133.rs");
    let sig_cargo_bin = sig_cargo_dir.join("cargo");
    fs::write(
        &sig_cargo_rs,
        r#"fn main() {
    let args: Vec<String> = std::env::args().collect();
    let src = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    if src.contains("10") {
        eprintln!("        PASS [   0.004s] (1/2) nx_sig_133 other_test");
        eprintln!("        PASS [   0.004s] (2/2) nx_sig_133 target_test");
        eprintln!("     Summary [   0.005s] 2 tests run: 2 passed, 0 skipped");
        std::process::exit(0);
    }
    let mode = args.iter().find_map(|a| a.strip_prefix("--profile=")).unwrap_or("sigterm");
    eprintln!("        FAIL [   0.004s] (1/2) nx_sig_133 other_test");
    match mode {
        "sigterm" => eprintln!("     SIGTERM [   0.005s] (2/2) nx_sig_133 target_test"),
        "sigkill" => eprintln!("     SIGKILL [   0.005s] (2/2) nx_sig_133 target_test"),
        "try_term" => eprintln!("  TRY 1 TERM [   0.005s] (2/2) nx_sig_133 target_test"),
        "try_kill" => eprintln!("  TRY 1 KILL [   0.005s] (2/2) nx_sig_133 target_test"),
        "try_sigterm" => eprintln!("  TRY 1 SIGTERM [   0.005s] (2/2) nx_sig_133 target_test"),
        "try_sigkill" => eprintln!("  TRY 1 SIGKILL [   0.005s] (2/2) nx_sig_133 target_test"),
        "sigabrt" => eprintln!("     SIGABRT [   0.005s] (2/2) nx_sig_133 target_test"),
        other => panic!("unknown mode: {}", other),
    }
    eprintln!("     Summary [   0.006s] 2 tests run: 0 passed, 1 failed, 0 skipped");
    std::process::exit(100);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new(&rustc_bin)
            .args([
                "--edition=2024",
                sig_cargo_rs.to_str().unwrap(),
                "-o",
                sig_cargo_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    for stopped_mode in [
        "sigterm",
        "sigkill",
        "try_term",
        "try_kill",
        "try_sigterm",
        "try_sigkill",
    ] {
        write_file(
            &p2_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": format!("stopped-{stopped_mode}"),
                    "source": "src/lib.rs",
                    "find": "10",
                    "replace": "20",
                    "test_argv": [
                        sig_cargo_bin.to_str().unwrap(),
                        "nextest",
                        "run",
                        format!("--profile={stopped_mode}")
                    ],
                    "expect_test": "target_test"
                }]
            })
            .to_string(),
        );
        let sig_err = run_gates(&p2_dir, "gates.json", "unit-mutants").expect_err(
            "nextest SIGTERM/SIGKILL external stop must not count as target_test killing the mutant (#133 point 2)",
        );
        assert!(
            sig_err.contains(&format!("stopped-{stopped_mode}")),
            "mode={stopped_mode}: got {sig_err}"
        );
    }

    // Genuine crash signal `SIGABRT` on `target_test` still counts as killing the mutant:
    write_file(
        &p2_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "crashed-sigabrt",
                "source": "src/lib.rs",
                "find": "10",
                "replace": "20",
                "test_argv": [
                    sig_cargo_bin.to_str().unwrap(),
                    "nextest",
                    "run",
                    "--profile=sigabrt"
                ],
                "expect_test": "target_test"
            }]
        })
        .to_string(),
    );
    let abrt_ok = run_gates(&p2_dir, "gates.json", "unit-mutants")
        .expect("SIGABRT on target_test must still kill the mutant (#133 point 2)");
    assert_eq!(abrt_ok.results["unit_mutants"]["mutants_killed"], 1);

    // --- Point 3: `proof-controls` with `"root": "proofs/lib.rs"` and `#[path = "../src/policy.rs"]`
    //     resolves `proofs/../src/policy.rs` to `src/policy.rs` while still rejecting `other/src/policy.rs` ---
    let p3_dir = tmp.path().join("proof_root_133");
    write_file(
        &p3_dir,
        "proofs/lib.rs",
        "#[path = \"../src/policy.rs\"]\npub mod policy;\n",
    );
    write_file(
        &p3_dir,
        "src/policy.rs",
        "use vstd::prelude::*;\nverus! {\n    pub fn cap_fee(fee: u32, cap: u32) -> (r: u32)\n        ensures r <= cap,\n    { if fee > cap { cap } else { fee } }\n}\n",
    );
    write_file(
        &p3_dir,
        "other/src/policy.rs",
        "// distinct file with matching suffix\n",
    );
    write_file(
        &p3_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "policy-via-proof-root",
                "source": "src/policy.rs",
                "root": "proofs/lib.rs",
                "function": "cap_fee",
                "find": "fee > cap",
                "replace": "fee < cap",
                "expect_output": "postcondition not satisfied",
                "verus": fake_verus_bin.to_str().unwrap()
            }]
        })
        .to_string(),
    );
    let p3_ok = run_gates(&p3_dir, "gates.json", "proof-controls").unwrap_or_else(|e| {
        panic!("proof-controls with root `proofs/lib.rs` reporting `proofs/../src/policy.rs` must pass (#133 point 3): {e}")
    });
    assert_eq!(p3_ok.results["proof_controls"]["controls_verified"], 1);

    // Negative control: diagnostic pointing to `other/src/policy.rs` MUST still be rejected!
    write_file(
        &p3_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "proof_controls": [{
                "id": "policy-wrong-file",
                "source": "src/policy.rs",
                "root": "proofs/lib.rs",
                "function": "cap_fee",
                "find": "fee > cap",
                "replace": "fee > cap /* WRONG_FILE_133 */",
                "expect_output": "postcondition not satisfied",
                "verus": fake_verus_bin.to_str().unwrap()
            }]
        })
        .to_string(),
    );
    assert!(
        run_gates(&p3_dir, "gates.json", "proof-controls").is_err(),
        "diagnostic in `other/src/policy.rs` must still be rejected as outside `src/policy.rs` (#133 point 3)"
    );
}

#[test]
fn issue_140_ordinary_rust_next_to_verus_nextest_term_kill_self_call_and_stdout_baseline_error() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let ci_md = fs::read_to_string(repo_root.join("guidelines/chrono-harness-ci.md")).unwrap();
    assert!(
        ci_md.contains("node_modules") && ci_md.contains("not copied"),
        "guidelines/chrono-harness-ci.md must state that `node_modules` is not copied (#140 point 6)"
    );

    let tmp = tempfile::tempdir().unwrap();
    let sha = "a".repeat(64);
    let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());

    // Build a deterministic fake Verus binary for `proof-controls` on `cap_fee`:
    let fake_verus_rs = tmp.path().join("fake_verus_140.rs");
    let fake_verus_bin = tmp.path().join("fake_verus_140");
    fs::write(
        &fake_verus_rs,
        r#"fn main() {
    let args: Vec<String> = std::env::args().collect();
    let src_arg = args.iter().find(|a| a.ends_with(".rs")).expect("rs arg");
    let txt = std::fs::read_to_string(src_arg).expect("read rs");
    if txt.contains("fee < cap") {
        eprintln!("error: postcondition not satisfied");
        eprintln!(" --> {}:5:9", src_arg);
        eprintln!("  |");
        eprintln!("5 |         ensures r <= cap,");
        eprintln!("  |                 ^^^^^^^^ failed this postcondition");
        println!("{{\"verification-results\":{{\"verified\":0,\"errors\":1,\"success\":false}}}}");
        std::process::exit(1);
    }
    println!("{{\"verification-results\":{{\"verified\":1,\"errors\":0,\"success\":true}}}}");
}
"#,
    )
    .unwrap();
    assert!(
        Command::new(&rustc_bin)
            .args([
                "--edition=2024",
                fake_verus_rs.to_str().unwrap(),
                "-o",
                fake_verus_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    // --- Point 1 & Done-when #1-#2: All 5 ordinary-Rust additions + `5.into()` outside `verus!`,
    //     for both `verus!` and `vstd::prelude::verus!`, with and without `cap_fee` call,
    //     plus `proof-controls` finding `cap_fee`, and unreadable `verus!` refused with file & line ---
    let p1_dir = tmp.path().join("ordinary_rust_140");
    write_file(
        &p1_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["."],
                "sources": ["lib.rs"]
            },
            "proof_controls": [{
                "id": "cap-fee-wrong-cmp",
                "source": "lib.rs",
                "function": "cap_fee",
                "find": "fee > cap",
                "replace": "fee < cap",
                "expect_output": "postcondition not satisfied",
                "verus": fake_verus_bin.to_str().unwrap()
            }]
        })
        .to_string(),
    );

    let additions = [
        "pub fn any_open(open: u32) -> u32 {\n    open + 1\n}",
        "pub struct Shipment { pub tracked: bool }",
        "#[inline]\n#[must_use]\nconst fn tax() -> u32 { 1 }",
        "#[tracing::instrument]\n#[allow(dead_code)]\nasync fn load() {}",
        "unsafe extern \"C\" { fn getpid() -> i32; }",
        "pub fn literal_into() -> i64 { 5.into() }",
    ];

    for verus_head in ["verus!", "vstd::prelude::verus!"] {
        for (idx, addition) in additions.iter().enumerate() {
            // Without calling `cap_fee`: `boundary-flow` refuses naming `invoice` & `cap_fee` (NOT syntax error),
            // and `proof-controls` finds `cap_fee` and succeeds!
            write_file(
                &p1_dir,
                "lib.rs",
                &format!(
                    "use vstd::prelude::*;\n\n{verus_head} {{\n    pub fn cap_fee(fee: u32, cap: u32) -> (r: u32)\n        ensures r <= cap,\n    {{ if fee > cap {{ cap }} else {{ fee }} }}\n}}\n\n// verus-boundary {sha} Reads the fee and delegates the calculation to cap_fee.\npub fn invoice(fee: u32) -> u32 {{ fee }}\n\n{addition}\n"
                ),
            );
            let bf_err = run_gates(&p1_dir, "gates.json", "boundary-flow")
                .expect_err("missing call to `cap_fee` must be refused (#140 point 1)");
            assert!(
                bf_err.contains("invoice")
                    && bf_err.contains("cap_fee")
                    && !bf_err.contains("Syntax error"),
                "head={verus_head}, case #{idx}: expected uncalled `cap_fee` refusal, got: {bf_err}"
            );
            let pc_ok = run_gates(&p1_dir, "gates.json", "proof-controls").unwrap_or_else(|e| {
                panic!(
                    "head={verus_head}, case #{idx}: proof-controls must find cap_fee (#140 point 1): {e}"
                )
            });
            assert_eq!(pc_ok.results["proof_controls"]["controls_verified"], 1);

            // With `cap_fee(fee, 5)`: both `boundary-flow` and `proof-controls` pass!
            write_file(
                &p1_dir,
                "lib.rs",
                &format!(
                    "use vstd::prelude::*;\n\n{verus_head} {{\n    pub fn cap_fee(fee: u32, cap: u32) -> (r: u32)\n        ensures r <= cap,\n    {{ if fee > cap {{ cap }} else {{ fee }} }}\n}}\n\n// verus-boundary {sha} Reads the fee and delegates the calculation to cap_fee.\npub fn invoice(fee: u32) -> u32 {{ cap_fee(fee, 5) }}\n\n{addition}\n"
                ),
            );
            run_gates(&p1_dir, "gates.json", "boundary-flow").unwrap_or_else(|e| {
                panic!(
                    "head={verus_head}, case #{idx}: boundary-flow must pass with cap_fee call (#140 point 1): {e}"
                )
            });
            let pc_ok2 = run_gates(&p1_dir, "gates.json", "proof-controls").unwrap();
            assert_eq!(pc_ok2.results["proof_controls"]["controls_verified"], 1);
        }
    }

    // Unreadable `verus!` block is still refused with file name and line in BOTH `boundary-flow` and `proof-controls`:
    write_file(
        &p1_dir,
        "lib.rs",
        &format!(
            "use vstd::prelude::*;\nverus! {{\n    pub fn cap_fee(fee: u32, cap: u32) -> (r: u32)\n        ensures r <= cap,\n    {{\n        let broken: = fee;\n        if fee > cap {{ cap }} else {{ fee }}\n    }}\n}}\n// verus-boundary {sha} Reads the fee and delegates the calculation to cap_fee.\npub fn invoice(fee: u32) -> u32 {{ cap_fee(fee, 5) }}\n"
        ),
    );
    let bad_bf = run_gates(&p1_dir, "gates.json", "boundary-flow").unwrap_err();
    assert!(
        bad_bf.contains("Syntax error in Verus source: lib.rs:6"),
        "expected lib.rs:6 syntax error in boundary-flow, got: {bad_bf}"
    );
    let bad_pc = run_gates(&p1_dir, "gates.json", "proof-controls").unwrap_err();
    assert!(
        bad_pc.contains("Syntax error in Verus source: lib.rs:6"),
        "expected lib.rs:6 syntax error in proof-controls too, got: {bad_pc}"
    );

    // --- Point 2 & Done-when #3: `TRY 1 TERM` and `TRY 1 KILL` do not count; `TRY 1 FAIL` still does ---
    let p2_dir = tmp.path().join("nextest_term_140");
    write_file(
        &p2_dir,
        "Cargo.toml",
        "[package]\nname = \"nx_term_140\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        &p2_dir,
        "Cargo.lock",
        "# This file is automatically @generated by Cargo.\nversion = 4\n\n[[package]]\nname = \"nx_term_140\"\nversion = \"0.1.0\"\n",
    );
    write_file(&p2_dir, "src/lib.rs", "pub fn fee() -> u32 { 10 }\n");
    let nx_bin_dir = tmp.path().join("fake_nx_140_dir");
    fs::create_dir_all(&nx_bin_dir).unwrap();
    let nx_rs = tmp.path().join("fake_nx_140.rs");
    let nx_bin = nx_bin_dir.join("cargo");
    fs::write(
        &nx_rs,
        r#"fn main() {
    let args: Vec<String> = std::env::args().collect();
    let src = std::fs::read_to_string("src/lib.rs").unwrap_or_default();
    if src.contains("10") {
        eprintln!("        PASS [   0.003s] (1/2) nx_term_140 service_fee");
        eprintln!("        PASS [   0.003s] (2/2) nx_term_140 refund_fee");
        eprintln!("     Summary [   0.004s] 2 tests run: 2 passed, 0 skipped");
        std::process::exit(0);
    }
    let mode = args.iter().find_map(|a| a.strip_prefix("--profile=")).unwrap_or("term");
    eprintln!("  TRY 1 FAIL [   0.003s] (1/2) nx_term_140 service_fee");
    eprintln!("  TRY 2 FAIL [   0.003s] (1/2) nx_term_140 service_fee");
    eprintln!("  Cancelling due to test failure: immediately terminating 1 test still running");
    match mode {
        "term" => eprintln!("  TRY 1 TERM [   0.004s] (2/2) nx_term_140 refund_fee"),
        "kill" => eprintln!("  TRY 1 KILL [   0.004s] (2/2) nx_term_140 refund_fee"),
        "fail" => {
            eprintln!("  TRY 1 FAIL [   0.004s] (2/2) nx_term_140 refund_fee");
            eprintln!("  TRY 2 FAIL [   0.004s] (2/2) nx_term_140 refund_fee");
        }
        other => panic!("unknown mode: {}", other),
    }
    eprintln!("     Summary [   0.005s] 2 tests run: 0 passed, 1 failed, 0 skipped");
    std::process::exit(100);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new(&rustc_bin)
            .args([
                "--edition=2024",
                nx_rs.to_str().unwrap(),
                "-o",
                nx_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    for (mode, should_kill) in [("term", false), ("kill", false), ("fail", true)] {
        write_file(
            &p2_dir,
            "gates.json",
            &json!({
                "schema": "openchrono-backend-gates/v1",
                "unit_mutants": [{
                    "id": format!("retry-{mode}"),
                    "source": "src/lib.rs",
                    "find": "10",
                    "replace": "20",
                    "test_argv": [
                        nx_bin.to_str().unwrap(),
                        "nextest",
                        "run",
                        "--max-fail",
                        "1:immediate",
                        "--retries",
                        "1",
                        format!("--profile={mode}")
                    ],
                    "expect_test": "refund_fee"
                }]
            })
            .to_string(),
        );
        let res = run_gates(&p2_dir, "gates.json", "unit-mutants");
        assert_eq!(
            res.is_ok(),
            should_kill,
            "mode={mode}: expected is_ok={should_kill}, got {res:?}"
        );
    }

    // --- Point 3 & Done-when #4: `self::allowed(..)` in a module defining `allowed` is refused when
    //     `<reason>` names another module's `allowed`, while valid local/imported reasons pass ---
    let p3_dir = tmp.path().join("self_call_140");
    write_file(
        &p3_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );
    for (reason_fn, should_pass) in [
        ("crate::refunds::allowed", false),
        ("refunds::allowed", false),
        ("crate::orders::allowed", true),
        ("orders::allowed", true),
        ("self::allowed", true),
        ("allowed", true),
    ] {
        write_file(
            &p3_dir,
            "src/lib.rs",
            &format!(
                "use vstd::prelude::*;\npub mod refunds {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 3) {{ level >= 3 }} }}\n}}\npub mod orders {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 1) {{ level >= 1 }} }}\n\n    // verus-boundary {sha} Reads the access level and delegates to {reason_fn}.\n    pub fn approve_refund(level: u8) -> bool {{ self::allowed(level) }}\n}}\n"
            ),
        );
        let res = run_gates(&p3_dir, "gates.json", "boundary-flow");
        assert_eq!(
            res.is_ok(),
            should_pass,
            "local orders::allowed with reason `{reason_fn}`: expected {should_pass}, got {res:?}"
        );
    }

    // When `orders` imports `crate::refunds::allowed` instead of defining its own `allowed`,
    // `self::allowed(level)` delegating to `crate::refunds::allowed` still passes:
    for reason_fn in [
        "crate::refunds::allowed",
        "refunds::allowed",
        "self::allowed",
        "allowed",
    ] {
        write_file(
            &p3_dir,
            "src/lib.rs",
            &format!(
                "use vstd::prelude::*;\npub mod refunds {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 3) {{ level >= 3 }} }}\n}}\npub mod orders {{\n    use crate::refunds::allowed;\n    // verus-boundary {sha} Reads the access level and delegates to {reason_fn}.\n    pub fn approve_refund(level: u8) -> bool {{ self::allowed(level) }}\n}}\n"
            ),
        );
        let res = run_gates(&p3_dir, "gates.json", "boundary-flow");
        assert!(
            res.is_ok(),
            "imported refunds::allowed with reason `{reason_fn}` must pass, got {res:?}"
        );
    }

    // --- Point 6 & Done-when #7: A failing Node-style baseline run that writes only to stdout
    //     shows its message instead of an empty string after the colon ---
    let p6_dir = tmp.path().join("node_stdout_err_140");
    write_file(&p6_dir, "index.js", "export const fee = () => 10;\n");
    let fake_node_rs = tmp.path().join("fake_node_140.rs");
    let fake_node_bin = tmp.path().join("fake_node_140");
    fs::write(
        &fake_node_rs,
        r#"fn main() {
    println!("TAP version 13");
    println!("not ok 1 - test/fee.test.js");
    println!("  ---");
    println!("  error: \"Cannot find package 'decimal-helper' imported from index.js\"");
    println!("  code: 'ERR_MODULE_NOT_FOUND'");
    println!("  ...");
    std::process::exit(1);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new(&rustc_bin)
            .args([
                "--edition=2024",
                fake_node_rs.to_str().unwrap(),
                "-o",
                fake_node_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    write_file(
        &p6_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "unit_mutants": [{
                "id": "node-tap-fee",
                "source": "index.js",
                "find": "10",
                "replace": "20",
                "test_argv": [fake_node_bin.to_str().unwrap(), "--test", "--test-reporter=tap"],
                "expect_test": "calculates fee",
                "expect_failure_output": "not ok"
            }]
        })
        .to_string(),
    );
    let node_err = run_gates(&p6_dir, "gates.json", "unit-mutants")
        .expect_err("failing Node baseline run must fail unit-mutants (#140 point 6)");
    assert!(
        node_err.contains("Baseline unit tests failed before mutation")
            && node_err.contains("ERR_MODULE_NOT_FOUND")
            && node_err.contains("decimal-helper"),
        "stdout-only baseline failure must display its stdout diagnostic (#140 point 6), got:\n{node_err}"
    );
}

#[test]
fn issue_144_module_scoped_self_super_crate_calls_and_glob_or_other_file_fallbacks() {
    let tmp = tempfile::tempdir().unwrap();
    let sha = "a".repeat(64);
    let dir = tmp.path().join("mod_scopes_144");
    write_file(
        &dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/lib.rs"]
            }
        })
        .to_string(),
    );

    // 1. `permissions` from #144 point 1: `self::allowed(level)` resolves in module `orders`
    //    even when the function body imports `use crate::refunds::allowed;`, while bare `allowed(level)`
    //    resolves via the function-level import!
    for (pair_expr, should_pass) in [
        ("(self::allowed(level), allowed(level))", true),
        ("(allowed(level), allowed(level))", false),
        ("(self::allowed(level), self::allowed(level))", false),
    ] {
        write_file(
            &dir,
            "src/lib.rs",
            &format!(
                "use vstd::prelude::*;\npub mod refunds {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 3) {{ level >= 3 }} }}\n}}\npub mod orders {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 1) {{ level >= 1 }} }}\n\n    // verus-boundary {sha} Reads both permissions via crate::orders::allowed and crate::refunds::allowed.\n    pub fn permissions(level: u8) -> (bool, bool) {{\n        use crate::refunds::allowed;\n        {pair_expr}\n    }}\n}}\n"
            ),
        );
        let res = run_gates(&dir, "gates.json", "boundary-flow");
        assert_eq!(
            res.is_ok(),
            should_pass,
            "permissions with `{pair_expr}`: expected {should_pass}, got {res:?}"
        );
    }

    // 2. `super::allowed(level)` inside `orders::http`: refused when reason names `refunds::allowed`,
    //    accepted when reason names `orders::allowed` / `super::allowed` / `allowed`:
    for (reason_fn, should_pass) in [
        ("crate::refunds::allowed", false),
        ("refunds::allowed", false),
        ("crate::orders::allowed", true),
        ("orders::allowed", true),
        ("super::allowed", true),
        ("allowed", true),
    ] {
        write_file(
            &dir,
            "src/lib.rs",
            &format!(
                "use vstd::prelude::*;\npub mod refunds {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 3) {{ level >= 3 }} }}\n}}\npub mod orders {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 1) {{ level >= 1 }} }}\n    pub mod http {{\n        // verus-boundary {sha} Reads the level and delegates to {reason_fn}.\n        pub fn approve_refund(level: u8) -> bool {{ super::allowed(level) }}\n    }}\n}}\n"
            ),
        );
        let res = run_gates(&dir, "gates.json", "boundary-flow");
        assert_eq!(
            res.is_ok(),
            should_pass,
            "super::allowed with reason `{reason_fn}`: expected {should_pass}, got {res:?}"
        );
    }

    // 3. Imported `self::allowed(level)` inside `api` (`use crate::orders::allowed;`):
    //    refused when reason names `crate::refunds::allowed`, accepted for `crate::orders::allowed`
    //    and ALSO for `crate::api::allowed` / `api::allowed` (naming the module through which the call goes):
    for (reason_fn, should_pass) in [
        ("crate::refunds::allowed", false),
        ("refunds::allowed", false),
        ("crate::orders::allowed", true),
        ("orders::allowed", true),
        ("crate::api::allowed", true),
        ("api::allowed", true),
        ("self::allowed", true),
        ("allowed", true),
    ] {
        write_file(
            &dir,
            "src/lib.rs",
            &format!(
                "use vstd::prelude::*;\npub mod refunds {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 3) {{ level >= 3 }} }}\n}}\npub mod orders {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 1) {{ level >= 1 }} }}\n}}\npub mod api {{\n    use crate::orders::allowed;\n    // verus-boundary {sha} Reads the level and delegates to {reason_fn}.\n    pub fn approve_refund(level: u8) -> bool {{ self::allowed(level) }}\n}}\n"
            ),
        );
        let res = run_gates(&dir, "gates.json", "boundary-flow");
        assert_eq!(
            res.is_ok(),
            should_pass,
            "imported self::allowed in `api` with reason `{reason_fn}`: expected {should_pass}, got {res:?}"
        );
    }

    // 4. `crate::allowed(level)` inside a module of `lib.rs` when the crate root defines or re-exports `allowed`:
    for root_decl in [
        "verus! { pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 1) { level >= 1 } }",
        "pub use crate::orders::allowed;",
    ] {
        for (reason_fn, should_pass) in [
            ("crate::refunds::allowed", false),
            ("refunds::allowed", false),
            ("crate::allowed", true),
            ("allowed", true),
        ] {
            write_file(
                &dir,
                "src/lib.rs",
                &format!(
                    "use vstd::prelude::*;\n{root_decl}\npub mod refunds {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 3) {{ level >= 3 }} }}\n}}\npub mod orders {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 1) {{ level >= 1 }} }}\n}}\npub mod api {{\n    // verus-boundary {sha} Reads the level and delegates to {reason_fn}.\n    pub fn approve_refund(level: u8) -> bool {{ crate::allowed(level) }}\n}}\n"
                ),
            );
            let res = run_gates(&dir, "gates.json", "boundary-flow");
            assert_eq!(
                res.is_ok(),
                should_pass,
                "crate::allowed with `{root_decl}` and reason `{reason_fn}`: expected {should_pass}, got {res:?}"
            );
        }
    }

    // 5. Glob imports and functions defined in other files keep existing behavior:
    write_file(
        &dir,
        "src/lib.rs",
        &format!(
            "use vstd::prelude::*;\npub mod orders {{\n    use vstd::prelude::*;\n    verus! {{ pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 1) {{ level >= 1 }} }}\n}}\npub mod api {{\n    use crate::orders::*;\n    // verus-boundary {sha} Reads the level and delegates to crate::orders::allowed.\n    pub fn approve_via_glob_self(level: u8) -> bool {{ self::allowed(level) }}\n    // verus-boundary {sha} Reads the level and delegates to crate::orders::allowed.\n    pub fn approve_via_glob_bare(level: u8) -> bool {{ allowed(level) }}\n}}\n"
        ),
    );
    run_gates(&dir, "gates.json", "boundary-flow")
        .expect("glob import calls must continue to pass (#144 Done-when #2)");

    let multi_dir = tmp.path().join("other_file_144");
    write_file(
        &multi_dir,
        "gates.json",
        &json!({
            "schema": "openchrono-backend-gates/v1",
            "boundary_flow": {
                "scan_roots": ["src"],
                "sources": ["src/api.rs"]
            }
        })
        .to_string(),
    );
    write_file(
        &multi_dir,
        "src/lib.rs",
        "use vstd::prelude::*;\nverus! { pub fn allowed(level: u8) -> (ok: bool) ensures ok == (level >= 1) { level >= 1 } }\npub mod api;\n",
    );
    write_file(
        &multi_dir,
        "src/api.rs",
        &format!(
            "// verus-boundary {sha} Reads the level and delegates to crate::allowed.\npub fn via_crate(level: u8) -> bool {{ crate::allowed(level) }}\n// verus-boundary {sha} Reads the level and delegates to super::allowed.\npub fn via_super(level: u8) -> bool {{ super::allowed(level) }}\n"
        ),
    );
    run_gates(&multi_dir, "gates.json", "boundary-flow")
        .expect("functions in other files called via crate:: / super:: must continue to pass (#144 Done-when #2)");
}
