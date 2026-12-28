//! Consumer and receipt-verification tests for `openchrono plan`, `openchrono check`
//! and native driver passthrough.

use openchrono::local_ci::{
    Authority, DRIVER, HARNESS_PROFILE_DEFAULT, HOST_CONFIG, HarnessCheckContext, RUNNER,
    STATE_PREFIX, Stopped, confirm_harness_report, execute_bounded_step,
    is_worktree_clean_from_porcelain, registered_harness, resolve_authority,
    run_harness_check_with_runner, sha256_hex,
};
use openchrono::verified_receipts::LocalCheckVerdict;
use serde_json::{Map, Value, json};
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BASE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const RUN_ID: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const PLAN_ID: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const PROFILE_REL: &str = ".chrono-harness/ci/default.json";
const SLOT_REL: &str = ".chrono-harness/state/report.json";

fn openchrono_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(".chrono-harness/state/openchrono-cargo/debug/openchrono")
}

fn ensure_openchrono_built() -> PathBuf {
    let bin = openchrono_bin();
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let st = Command::new("cargo")
        .args([
            "build",
            "--quiet",
            "--locked",
            "--manifest-path",
            "crates/openchrono/Cargo.toml",
            "--target-dir",
            ".chrono-harness/state/openchrono-cargo",
        ])
        .current_dir(&workspace_root)
        .status()
        .expect("build openchrono binary");
    assert!(st.success(), "cargo build openchrono failed");
    assert!(bin.is_file(), "expected binary at {}", bin.display());
    bin
}

fn directory_rel() -> String {
    format!("{STATE_PREFIX}current.operations-{RUN_ID}")
}

fn success_proc() -> Value {
    json!({
        "exit_code": 0,
        "failure": null,
        "owned_work_joined": true,
        "stdout_complete": true,
        "stderr_complete": true,
        "stdout_sha256": sha256_hex(b"ok"),
        "stderr_sha256": sha256_hex(b""),
    })
}

struct SyntheticHarness {
    _tmp: TempDir,
    root: PathBuf,
    host: Value,
    profile: Value,
    plan: Value,
    receipt: Value,
    operation: Value,
    state: Value,
    evidence: Value,
    results: Vec<Value>,
    request: Value,
    report: Value,
}

impl SyntheticHarness {
    fn new(empty: bool, initial: bool, grouped: bool) -> Self {
        let tmp = tempfile::Builder::new()
            .prefix("consumer ")
            .tempdir()
            .expect("tempdir");
        let root = tmp.path().canonicalize().expect("canonical root");
        let runner_path = root.join(RUNNER);
        fs::create_dir_all(runner_path.parent().unwrap()).unwrap();
        fs::write(&runner_path, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&runner_path, fs::Permissions::from_mode(0o755)).unwrap();

        let host = json!({
            "schema_version": 5,
            "status": "active",
            "enforcement": "enabled",
            "runner": { "path": RUNNER },
            "canonical_check": {
                "argv": [RUNNER, "check"],
                "profile": PROFILE_REL,
                "operation": "validate.delta",
                "inputs": { "local": { "operation": "prepare" } }
            }
        });

        let mut sh = Self {
            _tmp: tmp,
            root,
            host,
            profile: Value::Null,
            plan: Value::Null,
            receipt: Value::Null,
            operation: Value::Null,
            state: Value::Null,
            evidence: Value::Null,
            results: Vec::new(),
            request: Value::Null,
            report: Value::Null,
        };
        sh.rebuild(empty, initial, grouped);
        sh
    }

    fn write_json(&self, rel: &str, val: &Value) -> Value {
        let bytes = serde_json::to_vec(val).unwrap();
        let full = self.root.join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, &bytes).unwrap();
        json!({
            "path": rel,
            "length": bytes.len(),
            "sha256": sha256_hex(&bytes),
        })
    }

    fn rebuild(&mut self, empty: bool, initial: bool, grouped: bool) {
        let root_str = self.root.to_string_lossy().into_owned();
        let base_val = if initial { Value::Null } else { json!(BASE) };
        let schema = if grouped {
            "chrono-ci-check/v3"
        } else {
            "chrono-ci-check/v2"
        };
        let policy = if grouped {
            json!({"units": {"unit": {}}})
        } else {
            json!({})
        };
        self.profile = json!({
            "schema": schema,
            "policy": policy,
            "report_path": SLOT_REL,
        });
        self.write_json(HOST_CONFIG, &self.host);
        let prof_ref = self.write_json(PROFILE_REL, &self.profile);
        let config_sha = prof_ref["sha256"].as_str().unwrap().to_owned();
        let host_bytes = fs::read(self.root.join(HOST_CONFIG)).unwrap();

        let entry = json!({
            "cwd": root_str,
            "argv": [RUNNER, "check"],
        });
        let prep = json!({
            "request": {
                "host_config_sha256": sha256_hex(&host_bytes),
                "profile_sha256": config_sha,
                "source": "local",
                "selection": { "kind": "all" },
            },
            "result": {
                "scope": null,
                "source": "local",
                "candidate": HEAD,
                "base": base_val,
                "initial": initial,
            }
        });
        self.request = json!({
            "request_id": RUN_ID,
            "protocol": "chrono-ci-judge/v1",
            "candidate": HEAD,
            "base": base_val,
            "host_root": root_str,
            "initial": initial,
            "config_path": PROFILE_REL,
            "config_sha256": config_sha,
            "observations": {
                "entry": entry,
                "preparation": prep,
            }
        });
        let dir = directory_rel();
        let binding = json!({
            "base": base_val,
            "candidate": HEAD,
            "run": RUN_ID,
            "config": config_sha,
            "entry": entry,
            "operation_state": dir,
        });
        let tests = if empty {
            json!({})
        } else {
            json!({"caller": {"operations": ["unit"]}})
        };
        let ops: Vec<&str> = if empty { vec![] } else { vec!["unit"] };
        let plan_ops: Vec<Value> = ops
            .iter()
            .map(|n| json!({"method": {"operation": n}}))
            .collect();
        self.plan = json!({
            "schema": "chrono-execution-plan/v2",
            "identity": PLAN_ID,
            "binding": binding,
            "root": root_str,
            "selected": tests,
            "operations": plan_ops,
        });
        self.receipt = json!({
            "operation": "unit",
            "digest": "e".repeat(64),
            "method": "f".repeat(64),
            "plan": PLAN_ID,
            "process": success_proc(),
        });
        self.operation = json!({
            "schema": "chrono-project-operation-result/v1",
            "operation": "unit",
            "state": "completed",
            "status": "passed",
            "error": null,
            "receipt": self.receipt.clone(),
        });
        let state_tests = if empty {
            json!({})
        } else {
            json!({"caller": "passed"})
        };
        self.state = json!({
            "schema": "chrono-project-execution-result/v1",
            "terminal": true,
            "state": "returned",
            "plan": PLAN_ID,
            "tests": state_tests,
            "operations": [],
        });
        let selected_list: Vec<&str> = if empty { vec![] } else { vec!["caller"] };
        let executed_list: Vec<Value> = if empty {
            vec![]
        } else {
            vec![json!({"operation": "unit", "receipt": self.receipt.clone()})]
        };
        self.evidence = json!({
            "plan": self.plan.clone(),
            "operations": ops,
            "selected": selected_list,
            "blocked": [],
            "scope": schema,
            "base": base_val,
            "candidate": HEAD,
            "changed_paths": ["source"],
            "mode": if initial { "initial-inventory" } else { "delta" },
            "execution_evidence_schema": "chrono-ci-executions/v2",
            "executed": executed_list,
        });
        if grouped {
            let obj = self.evidence.as_object_mut().unwrap();
            obj.insert("acceptance".to_owned(), json!("global"));
            obj.insert("assigned_elsewhere".to_owned(), json!([]));
            obj.insert("execution_scope".to_owned(), Value::Null);
            obj.insert("global_selected".to_owned(), json!(selected_list));
        }
        self.results = vec![json!({"id": "ci.inventory", "status": "passed"})];
        if !empty {
            self.results
                .push(json!({"id": "unit", "status": "passed", "exit_code": 0}));
        }
        self.seal();
    }

    fn seal(&mut self) {
        let dir = directory_rel();
        let plan_ref = self.write_json(&format!("{dir}/plan.json"), &self.plan);
        self.state["plan_original"] = plan_ref;
        let has_ops = self.evidence["operations"]
            .as_array()
            .is_some_and(|a| !a.is_empty());
        if has_ops {
            let op_ref =
                self.write_json(&format!("{dir}.operation-0/result.json"), &self.operation);
            self.state["operations"] = json!([op_ref]);
        } else {
            self.state["operations"] = json!([]);
        }
        let state_ref = self.write_json(&format!("{dir}/result.json"), &self.state);
        self.evidence["plan"] = self.plan.clone();
        self.evidence["operation_state"] = state_ref;
        self.report = json!({
            "schema": "chrono-check-report/v1",
            "retained_report": format!("{STATE_PREFIX}original.json"),
            "publication": {
                "schema": "chrono-report-publication/v1",
                "slot": SLOT_REL,
                "exit_code": 0,
                "snapshot_failure": null,
            },
            "request": self.request.clone(),
            "judge": success_proc(),
            "response": {
                "request_id": RUN_ID,
                "protocol": "chrono-ci-judge/v1",
                "results": self.results.clone(),
                "status": "passed",
                "evidence": self.evidence.clone(),
            }
        });
    }

    fn confirm_with_git<F>(
        &self,
        base: Option<&str>,
        git_fn: F,
    ) -> Result<(Option<String>, usize, LocalCheckVerdict), Stopped>
    where
        F: FnMut(&[&str]) -> Result<Option<String>, Stopped>,
    {
        let prof_bytes = fs::read(self.root.join(PROFILE_REL)).unwrap();
        let host_bytes = fs::read(self.root.join(HOST_CONFIG)).unwrap();
        let argv = vec![RUNNER.to_owned(), "check".to_owned()];
        let rep_obj = self.report.as_object().unwrap();
        let c = confirm_harness_report(
            rep_obj,
            &self.root,
            &argv,
            HEAD,
            base,
            &prof_bytes,
            &host_bytes,
            git_fn,
        )?;
        Ok((c.base, c.operations_count, c.verdict))
    }
}

#[test]
fn registered_profile_and_selection_grouped_ungrouped_and_empty() {
    let mut sh = SyntheticHarness::new(false, false, true);
    assert_eq!(
        resolve_authority(&sh.root).unwrap(),
        Some(Authority::Harness)
    );
    assert_eq!(
        registered_harness(&sh.root).unwrap(),
        vec![RUNNER.to_owned(), "check".to_owned()]
    );
    assert_eq!(
        sh.confirm_with_git(Some(BASE), |_| Ok(None)).unwrap(),
        (Some(BASE.to_owned()), 1, LocalCheckVerdict::Passed)
    );

    sh.rebuild(false, false, false);
    assert_eq!(
        sh.confirm_with_git(Some(BASE), |_| Ok(None)).unwrap(),
        (Some(BASE.to_owned()), 1, LocalCheckVerdict::Passed)
    );

    sh.evidence["execution_scope"] = json!("unit");
    sh.seal();
    assert!(sh.confirm_with_git(Some(BASE), |_| Ok(None)).is_err());

    sh.rebuild(true, false, true);
    assert_eq!(
        sh.confirm_with_git(Some(BASE), |_| Ok(None)).unwrap(),
        (
            Some(BASE.to_owned()),
            0,
            LocalCheckVerdict::UnverifiedEmptySelection
        )
    );
}

#[test]
fn profile_outside_registration_or_in_state_is_refused() {
    let mut sh = SyntheticHarness::new(false, false, true);
    for bad in [
        "other.json",
        ".chrono-harness/state/check.json",
        ".chrono-harness/../other.json",
        "/outside",
    ] {
        sh.host["canonical_check"]["profile"] = json!(bad);
        sh.write_json(HOST_CONFIG, &sh.host);
        assert!(
            registered_harness(&sh.root).is_err(),
            "expected invalid profile path: {bad}"
        );
    }
}

#[test]
fn malformed_policy_stops_before_launch() {
    let sh = SyntheticHarness::new(false, false, true);
    let argv = vec![RUNNER.to_owned(), "check".to_owned()];
    for bad_policy in [
        Value::Null,
        json!([]),
        json!({}),
        json!({"units": []}),
        json!({"units": {}}),
        json!({"units": {"group": null}}),
    ] {
        let mut prof = sh.profile.clone();
        prof["policy"] = bad_policy.clone();
        sh.write_json(PROFILE_REL, &prof);
        assert!(
            registered_harness(&sh.root).is_err(),
            "expected bad policy rejected: {bad_policy}"
        );
        let launched = Cell::new(false);
        let mut row = Map::new();
        let res = run_harness_check_with_runner(
            &sh.root,
            &argv,
            10,
            &mut row,
            HarnessCheckContext {
                head: Some(HEAD),
                base: Some(BASE),
                check_source_env: "local",
            },
            |_, _, _| {
                launched.set(true);
                Ok((0, Vec::new()))
            },
            |_| Ok(Some(String::new())),
        );
        assert!(res.is_err());
        assert!(
            !launched.get(),
            "runner must not launch on malformed policy"
        );
    }
}

#[test]
fn failure_digest_identifies_only_new_diagnostic_bytes_and_freshness_is_enforced() {
    let mut sh = SyntheticHarness::new(false, false, true);
    let argv = vec![RUNNER.to_owned(), "check".to_owned()];
    let failure_json = json!({"cause": "private child detail"});
    let expected_sha = sha256_hex(&serde_json::to_vec(&failure_json).unwrap());

    // First failure writes a fresh report -> diagnostic_sha256 recorded
    let mut row1 = Map::new();
    let err1 = run_harness_check_with_runner(
        &sh.root,
        &argv,
        10,
        &mut row1,
        HarnessCheckContext {
            head: Some(HEAD),
            base: Some(BASE),
            check_source_env: "local",
        },
        |_, _, _| {
            sh.write_json(SLOT_REL, &failure_json);
            Ok((7, b"private child output".to_vec()))
        },
        |_| Ok(Some(String::new())),
    )
    .unwrap_err();
    assert!(err1.0.contains("Harness failed"));
    assert_eq!(row1.get("exit"), Some(&json!(7)));
    assert_eq!(row1.get("diagnostic_sha256"), Some(&json!(expected_sha)));

    // Second failure leaves the exact same bytes -> no stale diagnostic_sha256
    let mut row2 = Map::new();
    let _ = run_harness_check_with_runner(
        &sh.root,
        &argv,
        10,
        &mut row2,
        HarnessCheckContext {
            head: Some(HEAD),
            base: Some(BASE),
            check_source_env: "local",
        },
        |_, _, _| Ok((7, b"private child output".to_vec())),
        |_| Ok(Some(String::new())),
    )
    .unwrap_err();
    assert_eq!(row2.get("exit"), Some(&json!(7)));
    assert!(!row2.contains_key("diagnostic_sha256"));

    // Fresh passing run succeeds even when `.chrono-harness/bin/chrono-harness` is a symlink (as created by `bootstrap.sh`)
    let mise_bin_tmp = tempfile::tempdir().unwrap();
    let mise_runner = mise_bin_tmp.path().join("chrono-harness");
    fs::write(&mise_runner, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&mise_runner, fs::Permissions::from_mode(0o755)).unwrap();
    let runner_link = sh.root.join(RUNNER);
    fs::remove_file(&runner_link).unwrap();
    symlink(&mise_runner, &runner_link).unwrap();

    sh.rebuild(false, false, true);
    let retained = sh.report["retained_report"].as_str().unwrap().to_owned();
    let mut pass_row = Map::new();
    let verdict = run_harness_check_with_runner(
        &sh.root,
        &argv,
        10,
        &mut pass_row,
        HarnessCheckContext {
            head: Some(HEAD),
            base: Some(BASE),
            check_source_env: "local",
        },
        |_, _, _| {
            sh.write_json(SLOT_REL, &sh.report);
            sh.write_json(&retained, &sh.report);
            Ok((0, format!("Original report: {retained}\n").into_bytes()))
        },
        |_| Ok(Some(String::new())),
    )
    .unwrap();
    assert_eq!(verdict, LocalCheckVerdict::Passed);
    assert_eq!(pass_row.get("operations"), Some(&json!(1)));

    let stale_err = run_harness_check_with_runner(
        &sh.root,
        &argv,
        10,
        &mut Map::new(),
        HarnessCheckContext {
            head: Some(HEAD),
            base: Some(BASE),
            check_source_env: "local",
        },
        |_, _, _| Ok((0, format!("Original report: {retained}\n").into_bytes())),
        |_| Ok(Some(String::new())),
    )
    .unwrap_err();
    assert!(stale_err.0.contains("fresh"));

    sh.report["schema"] = json!("chrono-check-reference/v1");
    let unverified_schema_err = run_harness_check_with_runner(
        &sh.root,
        &argv,
        10,
        &mut Map::new(),
        HarnessCheckContext {
            head: Some(HEAD),
            base: Some(BASE),
            check_source_env: "local",
        },
        |_, _, _| {
            sh.write_json(SLOT_REL, &sh.report);
            sh.write_json(&retained, &sh.report);
            Ok((0, format!("Original report: {retained}\n").into_bytes()))
        },
        |_| Ok(Some(String::new())),
    )
    .unwrap_err();
    assert!(unverified_schema_err.0.contains("unverified"));
}

#[test]
fn initial_inventory_and_empty_delta_tree_verification() {
    let mut sh = SyntheticHarness::new(false, true, true);
    assert_eq!(
        sh.confirm_with_git(None, |_| Ok(Some("tree abc\n\nmessage".to_owned())))
            .unwrap(),
        (None, 1, LocalCheckVerdict::Passed)
    );
    assert!(
        sh.confirm_with_git(Some(BASE), |_| Ok(Some("tree abc\n\nmessage".to_owned())))
            .is_err()
    );
    assert!(
        sh.confirm_with_git(None, |_| Ok(Some(
            "tree abc\nparent other\n\nmessage".to_owned()
        )))
        .is_err()
    );

    // Empty delta (`changed_paths: []`) requires matching local trees and zero operations
    sh.rebuild(true, false, true);
    sh.evidence["changed_paths"] = json!([]);
    sh.seal();
    let mut queried = Vec::new();
    assert_eq!(
        sh.confirm_with_git(Some(BASE), |args| {
            queried.push(args.last().unwrap().to_string());
            Ok(Some("1".repeat(40)))
        })
        .unwrap(),
        (
            Some(BASE.to_owned()),
            0,
            LocalCheckVerdict::UnverifiedEmptySelection
        )
    );
    assert_eq!(
        queried,
        vec![format!("{BASE}^{{tree}}"), format!("{HEAD}^{{tree}}")]
    );

    for (t1, t2) in [
        (None, None),
        (Some(String::new()), Some(String::new())),
        (Some("bad".to_owned()), Some("bad".to_owned())),
        (Some("1".repeat(40)), Some("2".repeat(40))),
    ] {
        let mut seq = vec![t1, t2].into_iter();
        assert!(
            sh.confirm_with_git(Some(BASE), |_| Ok(seq.next().unwrap()))
                .is_err()
        );
    }

    // Empty changed_paths with non-empty operations must fail
    sh.rebuild(false, false, true);
    sh.evidence["changed_paths"] = json!([]);
    sh.seal();
    assert!(
        sh.confirm_with_git(Some(BASE), |_| Ok(Some("1".repeat(40))))
            .is_err()
    );
}

#[test]
fn tampered_bindings_receipts_and_damaged_originals_are_rejected() {
    let mut sh = SyntheticHarness::new(false, false, true);
    let cases: Vec<(&str, &str, Value)> = vec![
        ("request", "candidate", json!(BASE)),
        ("request", "base", json!(HEAD)),
        ("request", "scope", json!("partial")),
        ("request", "config_path", json!("different")),
        ("request", "initial", json!(0)),
        ("evidence", "acceptance", json!("unit-only")),
        ("evidence", "assigned_elsewhere", json!(["caller"])),
        ("evidence", "blocked", json!(["caller"])),
        ("evidence", "execution_scope", json!("unit")),
        ("evidence", "global_selected", json!([])),
        ("evidence", "changed_paths", json!([])),
        ("evidence", "selected", json!(["caller", "caller"])),
        ("evidence", "executed", json!([])),
        ("evidence", "operations", json!(["unit", "unit"])),
        ("receipt", "plan", json!(RUN_ID)),
        ("receipt", "digest", json!("")),
        ("receipt", "method", Value::Null),
    ];
    for (target, field, val) in cases {
        sh.rebuild(false, false, true);
        match target {
            "request" => sh.request[field] = val.clone(),
            "evidence" => sh.evidence[field] = val.clone(),
            "receipt" => {
                sh.receipt[field] = val.clone();
                sh.evidence["executed"][0]["receipt"] = sh.receipt.clone();
            }
            _ => unreachable!(),
        }
        sh.seal();
        assert!(
            sh.confirm_with_git(Some(BASE), |_| Ok(None)).is_err(),
            "expected tamper rejected: {target}.{field} = {val}"
        );
    }

    // Wrong expected `--base`
    sh.rebuild(false, false, true);
    assert!(
        sh.confirm_with_git(Some(&"0".repeat(40)), |_| Ok(None))
            .is_err()
    );

    // Null or non-hex plan identities rejected even when consistent across links
    for bad_id in [
        Value::Null,
        json!(""),
        json!("z".repeat(64)),
        json!(true),
        json!(42),
    ] {
        sh.rebuild(false, false, true);
        sh.plan["identity"] = bad_id.clone();
        sh.receipt["plan"] = bad_id.clone();
        sh.evidence["executed"][0]["receipt"]["plan"] = bad_id.clone();
        sh.operation["receipt"]["plan"] = bad_id.clone();
        sh.state["plan"] = bad_id.clone();
        sh.seal();
        assert!(sh.confirm_with_git(Some(BASE), |_| Ok(None)).is_err());
    }

    // Process / state / operation failures
    for (proc_field, proc_val) in [
        ("exit_code", json!(1)),
        ("exit_code", json!(false)),
        ("exit_signal", json!(9)),
        ("failure", json!("cancelled")),
        ("stdout_complete", json!(false)),
        ("stderr_complete", json!(false)),
        ("owned_work_joined", json!(false)),
        ("stderr_sha256", json!("9".repeat(64))),
    ] {
        sh.rebuild(false, false, true);
        sh.receipt["process"][proc_field] = proc_val.clone();
        sh.evidence["executed"][0]["receipt"] = sh.receipt.clone();
        sh.seal();
        assert!(
            sh.confirm_with_git(Some(BASE), |_| Ok(None)).is_err(),
            "expected process tamper rejected: {proc_field}"
        );
    }

    // Corrupt or missing files under `.chrono-harness/state/`
    let dir = directory_rel();
    for rel in [
        format!("{dir}/result.json"),
        format!("{dir}/plan.json"),
        format!("{dir}.operation-0/result.json"),
    ] {
        sh.rebuild(false, false, true);
        let p = sh.root.join(&rel);
        let len = fs::metadata(&p).unwrap().len() as usize;
        fs::write(&p, vec![b'x'; len]).unwrap();
        assert!(sh.confirm_with_git(Some(BASE), |_| Ok(None)).is_err());
        fs::remove_file(&p).unwrap();
        assert!(sh.confirm_with_git(Some(BASE), |_| Ok(None)).is_err());
    }
}

#[test]
fn registered_untracked_outputs_and_tracked_changes_are_checked() {
    let mut sh = SyntheticHarness::new(false, false, true);
    sh.host["artifacts"] = json!([
        {"path": "result.tmp", "tracked": false},
        {"path": "out/", "tracked": false},
    ]);
    sh.profile["policy"]["artifacts"] = json!(["result.tmp", "out/"]);
    let host_obj = sh.host.as_object().unwrap();
    let prof_obj = sh.profile.as_object().unwrap();

    for (porcelain, expected) in [
        ("", true),
        ("?? result.tmp\0?? out/a b\0", true),
        ("?? result.tmp.bak\0", false),
        ("?? output/a\0", false),
        (" M out/changed\0", false),
        ("A  result.tmp\0", false),
        ("?? out/a\nb\0?? wrong\0", false),
    ] {
        assert_eq!(
            is_worktree_clean_from_porcelain(&sh.root, host_obj, prof_obj, Some(porcelain))
                .unwrap(),
            expected,
            "porcelain: {porcelain:?}"
        );
    }

    sh.host["artifacts"][0]["tracked"] = json!(true);
    let host_obj2 = sh.host.as_object().unwrap();
    assert!(
        !is_worktree_clean_from_porcelain(&sh.root, host_obj2, prof_obj, Some("?? result.tmp\0"))
            .unwrap()
    );
}

#[test]
fn execute_bounded_step_enforces_missing_tool_timeout_and_stream_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let err_missing = execute_bounded_step(
        &["openchrono-missing-test-fixture".to_owned()],
        tmp.path(),
        5,
    )
    .unwrap_err();
    assert!(err_missing.0.contains("missing"), "got: {}", err_missing.0);

    let err_timeout = execute_bounded_step(
        &["/bin/sh".to_owned(), "-c".to_owned(), "sleep 30".to_owned()],
        tmp.path(),
        1,
    )
    .unwrap_err();
    assert!(
        err_timeout.0.contains("timed out"),
        "got: {}",
        err_timeout.0
    );

    let err_limit = execute_bounded_step(
        &[
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "dd if=/dev/zero bs=1048576 count=9 2>/dev/null".to_owned(),
        ],
        tmp.path(),
        10,
    )
    .unwrap_err();
    assert!(err_limit.0.contains("stream limit"), "got: {}", err_limit.0);
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git command");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn write_valid_harness_files(root: &Path) {
    let check_json = root.join(HARNESS_PROFILE_DEFAULT);
    fs::create_dir_all(check_json.parent().unwrap()).unwrap();
    fs::write(
        &check_json,
        json!({
            "schema": "chrono-ci-check/v3",
            "report_path": ".chrono-harness/state/collection/check.json",
            "policy": {"units": {"api": {"tests": ["test:api"]}}}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        root.join(HOST_CONFIG),
        json!({
            "schema_version": 5,
            "status": "active",
            "enforcement": "enabled",
            "runner": {"path": RUNNER},
            "canonical_check": {
                "operation": "validate.delta",
                "argv": [RUNNER, "check"],
                "profile": HARNESS_PROFILE_DEFAULT,
                "inputs": {"local": {"operation": "prepare.check.local"}}
            }
        })
        .to_string(),
    )
    .unwrap();
}

#[test]
fn cli_plan_check_enforces_git_registrations_overrides_and_driver_passthrough() {
    let bin = ensure_openchrono_built();

    // 1. Unconfigured repository stops cleanly without conventional discovery
    let unconf = tempfile::tempdir().unwrap();
    git_in(unconf.path(), &["init", "-q"]);
    let out_unconf = Command::new(&bin)
        .args(["plan", "--json"])
        .current_dir(unconf.path())
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .output()
        .unwrap();
    assert_eq!(out_unconf.status.code(), Some(1));
    let rep_unconf: Value = serde_json::from_slice(&out_unconf.stdout).unwrap();
    assert_eq!(rep_unconf["status"], "failed");
    assert!(
        rep_unconf["error"]
            .as_str()
            .unwrap()
            .contains("No Chrono Harness registration")
    );

    // 2. Committed Harness removal cannot bypass verifier against `--base`
    let repo = tempfile::tempdir().unwrap();
    git_in(repo.path(), &["init", "-q"]);
    write_valid_harness_files(repo.path());
    git_in(
        repo.path(),
        &["add", "--", HOST_CONFIG, HARNESS_PROFILE_DEFAULT],
    );
    git_in(
        repo.path(),
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--no-gpg-sign",
            "-m",
            "Add harness",
        ],
    );
    let base_sha = git_in(repo.path(), &["rev-parse", "HEAD"]);

    // Valid `openchrono plan` from a subfolder resolves root, head and base
    let sub = repo.path().join("unit");
    fs::create_dir_all(&sub).unwrap();
    let plan_ok = Command::new(&bin)
        .args(["plan", "--base", "HEAD", "--json"])
        .current_dir(&sub)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .output()
        .unwrap();
    assert_eq!(plan_ok.status.code(), Some(0));
    let plan_val: Value = serde_json::from_slice(&plan_ok.stdout).unwrap();
    assert_eq!(plan_val["status"], "planned");
    assert_eq!(plan_val["mode"], "harness");
    assert_eq!(plan_val["head"], base_sha);
    assert_eq!(plan_val["base"], base_sha);

    // Reject invalid `--base`, Git env overrides, recursive dispatch and nested registrations
    for bad_args in [
        vec!["plan", "--base=--help", "--json"],
        vec!["plan", "--base", "missing-ref", "--json"],
    ] {
        let r = Command::new(&bin)
            .args(&bad_args)
            .current_dir(&sub)
            .env_remove("OPENCHRONO_PROJECT_DISPATCH")
            .output()
            .unwrap();
        assert_eq!(r.status.code(), Some(1));
    }
    for (env_k, env_v) in [
        ("GIT_INDEX_FILE", "other"),
        ("OPENCHRONO_PROJECT_DISPATCH", "1"),
    ] {
        let r = Command::new(&bin)
            .args(["plan", "--json"])
            .current_dir(&sub)
            .env(env_k, env_v)
            .output()
            .unwrap();
        assert_eq!(r.status.code(), Some(1));
    }

    let nested_cfg = sub.join(HOST_CONFIG);
    fs::create_dir_all(nested_cfg.parent().unwrap()).unwrap();
    fs::write(&nested_cfg, "{}").unwrap();
    let nested_out = Command::new(&bin)
        .args(["plan", "--json"])
        .current_dir(&sub)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .output()
        .unwrap();
    assert_eq!(nested_out.status.code(), Some(1));
    let nested_json: Value = serde_json::from_slice(&nested_out.stdout).unwrap();
    assert!(nested_json["error"].as_str().unwrap().contains("nested"));
    fs::remove_dir_all(sub.join(".chrono-harness")).unwrap();

    // Missing tracked config stops immediately
    let renamed = repo.path().join("pending.json");
    fs::rename(repo.path().join(HOST_CONFIG), &renamed).unwrap();
    let miss_out = Command::new(&bin)
        .args(["plan", "--json"])
        .current_dir(repo.path())
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .output()
        .unwrap();
    assert_eq!(miss_out.status.code(), Some(1));
    let miss_json: Value = serde_json::from_slice(&miss_out.stdout).unwrap();
    assert!(miss_json["error"].as_str().unwrap().contains("missing"));
    fs::rename(&renamed, repo.path().join(HOST_CONFIG)).unwrap();

    // Removing committed Harness and comparing against `--base` stops
    fs::remove_file(repo.path().join(HOST_CONFIG)).unwrap();
    fs::remove_file(repo.path().join(HARNESS_PROFILE_DEFAULT)).unwrap();
    git_in(
        repo.path(),
        &["add", "-u", "--", HOST_CONFIG, HARNESS_PROFILE_DEFAULT],
    );
    git_in(
        repo.path(),
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--no-gpg-sign",
            "-m",
            "Remove harness",
        ],
    );
    for act in ["plan", "check"] {
        let rem_out = Command::new(&bin)
            .args([act, "--base", &base_sha, "--json"])
            .current_dir(repo.path())
            .env_remove("OPENCHRONO_PROJECT_DISPATCH")
            .output()
            .unwrap();
        assert_eq!(rem_out.status.code(), Some(1));
        let rem_json: Value = serde_json::from_slice(&rem_out.stdout).unwrap();
        assert!(
            rem_json["error"]
                .as_str()
                .unwrap()
                .contains("comparison base")
        );
    }

    // 3. Competing registrations and native `.agents/skills/verify/verify` passthrough
    let drv_repo = tempfile::tempdir().unwrap();
    let drv_canon = drv_repo.path().canonicalize().unwrap();
    git_in(&drv_canon, &["init", "-q"]);
    let sub_space = drv_canon.join("sub directory");
    fs::create_dir_all(&sub_space).unwrap();
    let driver = drv_canon.join(DRIVER);
    fs::create_dir_all(driver.parent().unwrap()).unwrap();
    fs::write(
        &driver,
        b"#!/bin/sh\npwd -P\nprintf '%s\\n' \"$@\"\nexit 3\n",
    )
    .unwrap();

    // Non-executable driver stops
    let non_exec = Command::new(&bin)
        .args(["plan"])
        .current_dir(&sub_space)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .output()
        .unwrap();
    assert_eq!(non_exec.status.code(), Some(1));

    // Executable driver passes cwd, args and exit code 3 through unchanged
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();
    let pass_out = Command::new(&bin)
        .args(["check", "--base", "a b"])
        .current_dir(&sub_space)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .output()
        .unwrap();
    assert_eq!(pass_out.status.code(), Some(3));
    let lines: Vec<&str> = std::str::from_utf8(&pass_out.stdout)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(
        lines,
        vec![sub_space.to_str().unwrap(), "check", "--base", "a b"]
    );

    // Competing `.chrono-harness/config.json` + `.agents/skills/verify/verify` stops
    write_valid_harness_files(&drv_canon);
    let conflict = Command::new(&bin)
        .args(["plan", "--json"])
        .current_dir(&sub_space)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(1));
    let conflict_json: Value = serde_json::from_slice(&conflict.stdout).unwrap();
    assert!(
        conflict_json["error"]
            .as_str()
            .unwrap()
            .contains("conflict")
    );
    fs::remove_dir_all(drv_canon.join(".chrono-harness")).unwrap();

    // Symlinked driver or symlinked parent directory is refused
    let moved = drv_canon.join("other_driver");
    fs::rename(&driver, &moved).unwrap();
    symlink(&moved, &driver).unwrap();
    let sym_out = Command::new(&bin)
        .args(["check"])
        .current_dir(&sub_space)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .output()
        .unwrap();
    assert_eq!(sym_out.status.code(), Some(1));
}
