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
const HOST_BLOB_OID: &str = "1111111111111111111111111111111111111111";
const PROF_BLOB_OID: &str = "2222222222222222222222222222222222222222";
const RUN_ID: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const PLAN_ID: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const PROFILE_REL: &str = ".chrono-harness/ci/default.json";
const SLOT_REL: &str = ".chrono-harness/state/report.json";

fn default_mock_git(args: &[&str]) -> Result<Option<String>, Stopped> {
    match args {
        ["cat-file", "commit", _] => Ok(Some(format!("tree {HOST_BLOB_OID}\n\ninitial"))),
        ["rev-parse", "--verify", "--end-of-options", spec] => {
            if let Some(oid) = spec.strip_suffix("^{commit}")
                && (oid == BASE || oid == HEAD)
            {
                return Ok(Some(oid.to_owned()));
            }
            Ok(None)
        }
        ["ls-files", "-v", "-z"] => Ok(Some("H src/lib.rs\0".to_owned())),
        ["status", "--porcelain=v1", ..] => Ok(Some(String::new())),
        ["ls-tree", "HEAD", "--", host_rel, prof_rel]
            if *host_rel == HOST_CONFIG && *prof_rel == PROFILE_REL =>
        {
            Ok(Some(format!(
                "100644 blob {HOST_BLOB_OID}\t{HOST_CONFIG}\n100644 blob {PROF_BLOB_OID}\t{PROFILE_REL}"
            )))
        }
        ["hash-object", "--", rel] if *rel == HOST_CONFIG => Ok(Some(HOST_BLOB_OID.to_owned())),
        ["hash-object", "--", rel] if *rel == PROFILE_REL => Ok(Some(PROF_BLOB_OID.to_owned())),
        _ => Ok(None),
    }
}

fn ensure_openchrono_built() -> PathBuf {
    openchrono_tests::openchrono_test_binary().to_path_buf()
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

fn install_standin(dst: &Path, cfg: Option<Value>) {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::copy(env!("CARGO_BIN_EXE_test_standin"), dst).unwrap();
    fs::set_permissions(dst, fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg_os = dst.as_os_str().to_os_string();
    cfg_os.push(".standin.json");
    let cfg_path = PathBuf::from(cfg_os);
    if let Some(val) = cfg {
        fs::write(cfg_path, serde_json::to_vec(&val).unwrap()).unwrap();
    } else {
        let _ = fs::remove_file(cfg_path);
    }
}

impl SyntheticHarness {
    fn new(empty: bool, initial: bool, grouped: bool) -> Self {
        let tmp = tempfile::Builder::new()
            .prefix("consumer ")
            .tempdir()
            .expect("tempdir");
        let root = tmp.path().canonicalize().expect("canonical root");
        let runner_path = root.join(RUNNER);
        install_standin(&runner_path, None);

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
    fn confirm_default(
        &self,
        base: Option<&str>,
    ) -> Result<(Option<String>, usize, LocalCheckVerdict), Stopped> {
        self.confirm_with_git(base, default_mock_git)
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
        sh.confirm_default(Some(BASE)).unwrap(),
        (Some(BASE.to_owned()), 1, LocalCheckVerdict::Passed)
    );

    sh.rebuild(false, false, false);
    assert_eq!(
        sh.confirm_default(Some(BASE)).unwrap(),
        (Some(BASE.to_owned()), 1, LocalCheckVerdict::Passed)
    );

    sh.evidence["execution_scope"] = json!("unit");
    sh.seal();
    assert!(sh.confirm_default(Some(BASE)).is_err());

    sh.rebuild(true, false, true);
    assert_eq!(
        sh.confirm_default(Some(BASE)).unwrap(),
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
            default_mock_git,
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
        default_mock_git,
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
        default_mock_git,
    )
    .unwrap_err();
    assert_eq!(row2.get("exit"), Some(&json!(7)));
    assert!(!row2.contains_key("diagnostic_sha256"));

    // Fresh passing run succeeds even when `.chrono-harness/bin/chrono-harness` is a symlink (as created by `bootstrap.sh`)
    let mise_bin_tmp = tempfile::tempdir().unwrap();
    let mise_runner = mise_bin_tmp.path().join("chrono-harness");
    install_standin(&mise_runner, None);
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
        default_mock_git,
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
        default_mock_git,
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
        default_mock_git,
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
            let last = args.last().unwrap().to_string();
            queried.push(last.clone());
            if last.ends_with("^{commit}") {
                Ok(Some(BASE.to_owned()))
            } else {
                Ok(Some("1".repeat(40)))
            }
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
        vec![
            format!("{BASE}^{{commit}}"),
            format!("{BASE}^{{tree}}"),
            format!("{HEAD}^{{tree}}")
        ]
    );

    for (t1, t2) in [
        (None, None),
        (Some(String::new()), Some(String::new())),
        (Some("bad".to_owned()), Some("bad".to_owned())),
        (Some("1".repeat(40)), Some("2".repeat(40))),
    ] {
        let mut seq = vec![t1, t2].into_iter();
        assert!(
            sh.confirm_with_git(Some(BASE), |args| {
                if args.last().is_some_and(|a| a.ends_with("^{commit}")) {
                    Ok(Some(BASE.to_owned()))
                } else {
                    Ok(seq.next().unwrap())
                }
            })
            .is_err()
        );
    }

    // Empty changed_paths with non-empty operations must fail
    sh.rebuild(false, false, true);
    sh.evidence["changed_paths"] = json!([]);
    sh.seal();
    assert!(
        sh.confirm_with_git(Some(BASE), |args| {
            if args.last().is_some_and(|a| a.ends_with("^{commit}")) {
                Ok(Some(BASE.to_owned()))
            } else {
                Ok(Some("1".repeat(40)))
            }
        })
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
            sh.confirm_default(Some(BASE)).is_err(),
            "expected tamper rejected: {target}.{field} = {val}"
        );
    }

    // Wrong expected `--base`
    sh.rebuild(false, false, true);
    assert!(sh.confirm_default(Some(&"0".repeat(40))).is_err());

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
        assert!(sh.confirm_default(Some(BASE)).is_err());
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
            sh.confirm_default(Some(BASE)).is_err(),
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
        assert!(sh.confirm_default(Some(BASE)).is_err());
        fs::remove_file(&p).unwrap();
        assert!(sh.confirm_default(Some(BASE)).is_err());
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

    let standin = env!("CARGO_BIN_EXE_test_standin");
    let err_timeout = execute_bounded_step(
        &[
            standin.to_owned(),
            "--standin-sleep-ms".to_owned(),
            "30000".to_owned(),
        ],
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
            standin.to_owned(),
            "--standin-zeros-stdout".to_owned(),
            (9 * 1024 * 1024).to_string(),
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
    install_standin(
        &driver,
        Some(json!({
            "kind": "verify_passthrough",
            "exit_code": 3
        })),
    );
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o644)).unwrap();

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

#[test]
fn single_field_report_and_receipt_mutations_are_all_refused_issue_13() {
    let baseline = SyntheticHarness::new(false, false, true);
    assert_eq!(
        baseline.confirm_default(Some(BASE)).unwrap(),
        (Some(BASE.to_owned()), 1, LocalCheckVerdict::Passed)
    );

    type Mutator = (&'static str, Box<dyn Fn(&mut SyntheticHarness)>);
    let mutations: Vec<Mutator> = vec![
        (
            "report.schema",
            Box::new(|sh| {
                sh.report["schema"] = json!("chrono-check-report/v0");
            }),
        ),
        (
            "report.transport_failure",
            Box::new(|sh| {
                sh.report["transport_failure"] = json!("interrupted");
            }),
        ),
        (
            "publication.schema",
            Box::new(|sh| {
                sh.report["publication"]["schema"] = json!("chrono-report-publication/v0");
            }),
        ),
        (
            "publication.exit_code_nonzero",
            Box::new(|sh| {
                sh.report["publication"]["exit_code"] = json!(1);
            }),
        ),
        (
            "publication.exit_code_bool",
            Box::new(|sh| {
                sh.report["publication"]["exit_code"] = json!(false);
            }),
        ),
        (
            "publication.snapshot_failure",
            Box::new(|sh| {
                sh.report["publication"]["snapshot_failure"] = json!("io");
            }),
        ),
        (
            "publication.slot",
            Box::new(|sh| {
                sh.report["publication"]["slot"] = json!(".chrono-harness/state/other.json");
            }),
        ),
        (
            "response.request_id_mismatch",
            Box::new(|sh| {
                sh.report["response"]["request_id"] = json!("0".repeat(64));
            }),
        ),
        (
            "request_id_not_hex64",
            Box::new(|sh| {
                sh.request["request_id"] = json!("not-a-64-char-hex-digest");
                sh.plan["binding"]["run"] = json!("not-a-64-char-hex-digest");
                sh.seal();
                sh.report["response"]["request_id"] = json!("not-a-64-char-hex-digest");
            }),
        ),
        (
            "request.protocol",
            Box::new(|sh| {
                sh.report["request"]["protocol"] = json!("chrono-ci-judge/v0");
            }),
        ),
        (
            "response.protocol",
            Box::new(|sh| {
                sh.report["response"]["protocol"] = json!("chrono-ci-judge/v0");
            }),
        ),
        (
            "request.scope_non_null",
            Box::new(|sh| {
                sh.report["request"]["scope"] = json!("unit");
            }),
        ),
        (
            "request.candidate",
            Box::new(|sh| {
                sh.report["request"]["candidate"] = json!(BASE);
            }),
        ),
        (
            "entry.cwd",
            Box::new(|sh| {
                sh.request["observations"]["entry"]["cwd"] = json!("/outside");
                sh.plan["binding"]["entry"]["cwd"] = json!("/outside");
                sh.seal();
            }),
        ),
        (
            "request.host_root",
            Box::new(|sh| {
                sh.report["request"]["host_root"] = json!("/outside");
            }),
        ),
        (
            "entry.argv",
            Box::new(|sh| {
                sh.request["observations"]["entry"]["argv"] = json!([RUNNER, "plan"]);
                sh.plan["binding"]["entry"]["argv"] = json!([RUNNER, "plan"]);
                sh.seal();
            }),
        ),
        (
            "request.config_path",
            Box::new(|sh| {
                sh.report["request"]["config_path"] = json!(".chrono-harness/ci/other.json");
            }),
        ),
        (
            "request.config_sha256",
            Box::new(|sh| {
                sh.request["config_sha256"] = json!("0".repeat(64));
                sh.plan["binding"]["config"] = json!("0".repeat(64));
                sh.seal();
            }),
        ),
        (
            "preparation.request.host_config_sha256",
            Box::new(|sh| {
                sh.report["request"]["observations"]["preparation"]["request"]["host_config_sha256"] =
                    json!("0".repeat(64));
            }),
        ),
        (
            "preparation.request.profile_sha256",
            Box::new(|sh| {
                sh.report["request"]["observations"]["preparation"]["request"]["profile_sha256"] =
                    json!("0".repeat(64));
            }),
        ),
        (
            "preparation.request.selection_not_all",
            Box::new(|sh| {
                sh.report["request"]["observations"]["preparation"]["request"]["selection"] =
                    json!({"kind": "changed"});
            }),
        ),
        (
            "preparation.result.scope_non_null",
            Box::new(|sh| {
                sh.report["request"]["observations"]["preparation"]["result"]["scope"] =
                    json!("unit");
            }),
        ),
        (
            "preparation.request.source_not_local",
            Box::new(|sh| {
                sh.report["request"]["observations"]["preparation"]["request"]["source"] =
                    json!("github");
            }),
        ),
        (
            "preparation.result.source_not_local",
            Box::new(|sh| {
                sh.report["request"]["observations"]["preparation"]["result"]["source"] =
                    json!("github");
            }),
        ),
        (
            "preparation.result.candidate_wrong_commit",
            Box::new(|sh| {
                sh.report["request"]["observations"]["preparation"]["result"]["candidate"] =
                    json!(BASE);
            }),
        ),
        (
            "preparation.result.base_wrong_commit",
            Box::new(|sh| {
                sh.report["request"]["observations"]["preparation"]["result"]["base"] =
                    json!("1".repeat(40));
            }),
        ),
        (
            "preparation.result.initial_mismatch",
            Box::new(|sh| {
                sh.report["request"]["observations"]["preparation"]["result"]["initial"] =
                    json!(true);
            }),
        ),
        (
            "response.status_not_passed",
            Box::new(|sh| {
                sh.report["response"]["status"] = json!("failed");
            }),
        ),
        (
            "judge.exit_code_nonzero",
            Box::new(|sh| {
                sh.report["judge"]["exit_code"] = json!(1);
            }),
        ),
        (
            "judge.failure_non_null",
            Box::new(|sh| {
                sh.report["judge"]["failure"] = json!("timeout");
            }),
        ),
        (
            "judge.exit_signal_non_null",
            Box::new(|sh| {
                sh.report["judge"]["exit_signal"] = json!(15);
            }),
        ),
        (
            "judge.owned_work_joined_false",
            Box::new(|sh| {
                sh.report["judge"]["owned_work_joined"] = json!(false);
            }),
        ),
        (
            "judge.stdout_complete_false",
            Box::new(|sh| {
                sh.report["judge"]["stdout_complete"] = json!(false);
            }),
        ),
        (
            "judge.stderr_complete_false",
            Box::new(|sh| {
                sh.report["judge"]["stderr_complete"] = json!(false);
            }),
        ),
        (
            "judge.stdout_sha256_invalid",
            Box::new(|sh| {
                sh.report["judge"]["stdout_sha256"] = json!("invalid");
            }),
        ),
        (
            "evidence.base_mismatch",
            Box::new(|sh| {
                sh.evidence["base"] = json!("1".repeat(40));
                sh.seal();
            }),
        ),
        (
            "evidence.candidate_mismatch",
            Box::new(|sh| {
                sh.evidence["candidate"] = json!(BASE);
                sh.seal();
            }),
        ),
        (
            "evidence.mode_mismatch",
            Box::new(|sh| {
                sh.evidence["mode"] = json!("initial-inventory");
                sh.seal();
            }),
        ),
        (
            "evidence.execution_evidence_schema",
            Box::new(|sh| {
                sh.evidence["execution_evidence_schema"] = json!("chrono-ci-executions/v1");
                sh.seal();
            }),
        ),
        (
            "evidence.scope_mismatch",
            Box::new(|sh| {
                sh.evidence["scope"] = json!("chrono-ci-check/v2");
                sh.seal();
            }),
        ),
        (
            "evidence.blocked_nonempty",
            Box::new(|sh| {
                sh.evidence["blocked"] = json!(["caller"]);
                sh.seal();
            }),
        ),
        (
            "evidence.acceptance_not_global",
            Box::new(|sh| {
                sh.evidence["acceptance"] = json!("partial");
                sh.seal();
            }),
        ),
        (
            "evidence.assigned_elsewhere_nonempty",
            Box::new(|sh| {
                sh.evidence["assigned_elsewhere"] = json!(["other"]);
                sh.seal();
            }),
        ),
        (
            "evidence.execution_scope_non_null",
            Box::new(|sh| {
                sh.evidence["execution_scope"] = json!("unit");
                sh.seal();
            }),
        ),
        (
            "evidence.global_selected_mismatch",
            Box::new(|sh| {
                sh.evidence["global_selected"] = json!(["other"]);
                sh.seal();
            }),
        ),
        (
            "plan.schema",
            Box::new(|sh| {
                sh.plan["schema"] = json!("chrono-execution-plan/v1");
                sh.seal();
            }),
        ),
        (
            "plan.binding.base",
            Box::new(|sh| {
                sh.plan["binding"]["base"] = json!("1".repeat(40));
                sh.seal();
            }),
        ),
        (
            "plan.binding.candidate",
            Box::new(|sh| {
                sh.plan["binding"]["candidate"] = json!(BASE);
                sh.seal();
            }),
        ),
        (
            "plan.binding.run",
            Box::new(|sh| {
                sh.plan["binding"]["run"] = json!("1".repeat(64));
                sh.seal();
            }),
        ),
        (
            "plan.binding.config",
            Box::new(|sh| {
                sh.plan["binding"]["config"] = json!("1".repeat(64));
                sh.seal();
            }),
        ),
        (
            "plan.binding.entry",
            Box::new(|sh| {
                sh.plan["binding"]["entry"] = json!({"cwd": "/", "argv": []});
                sh.seal();
            }),
        ),
        (
            "plan.root",
            Box::new(|sh| {
                sh.plan["root"] = json!("/outside");
                sh.seal();
            }),
        ),
        (
            "plan.selected_disagrees_with_selected",
            Box::new(|sh| {
                sh.plan["selected"] = json!({"other": {"operations": ["unit"]}});
                sh.seal();
            }),
        ),
        (
            "plan.operations_disagrees_with_operations",
            Box::new(|sh| {
                sh.plan["operations"] = json!([{"method": {"operation": "other"}}]);
                sh.seal();
            }),
        ),
        (
            "plan.selected_test_uncovered_operation",
            Box::new(|sh| {
                sh.plan["selected"] = json!({"caller": {"operations": ["unscheduled"]}});
                sh.seal();
            }),
        ),
        (
            "plan.selected_test_empty_operations",
            Box::new(|sh| {
                sh.plan["selected"] = json!({"caller": {"operations": []}});
                sh.seal();
            }),
        ),
        (
            "results.duplicate_id",
            Box::new(|sh| {
                sh.results
                    .push(json!({"id": "ci.inventory", "status": "passed"}));
                sh.seal();
            }),
        ),
        (
            "results.ci_inventory_not_passed",
            Box::new(|sh| {
                sh.results[0]["status"] = json!("not-required");
                sh.seal();
            }),
        ),
        (
            "results.ci_inventory_missing",
            Box::new(|sh| {
                sh.results.remove(0);
                sh.seal();
            }),
        ),
        (
            "results.extra_failed_entry",
            Box::new(|sh| {
                sh.results.push(json!({"id": "extra", "status": "failed"}));
                sh.seal();
            }),
        ),
        (
            "results.extra_skipped_entry",
            Box::new(|sh| {
                sh.results.push(json!({"id": "extra", "status": "skipped"}));
                sh.seal();
            }),
        ),
        (
            "results.executed_op_not_required",
            Box::new(|sh| {
                sh.results[1]["status"] = json!("not-required");
                sh.seal();
            }),
        ),
        (
            "results.executed_op_nonzero_exit",
            Box::new(|sh| {
                sh.results[1]["exit_code"] = json!(1);
                sh.seal();
            }),
        ),
        (
            "executed.disagrees_with_plan_operations",
            Box::new(|sh| {
                let mut rec = sh.receipt.clone();
                rec["operation"] = json!("other");
                sh.evidence["executed"] = json!([{"operation": "other", "receipt": rec}]);
                sh.seal();
            }),
        ),
        (
            "state.op_state_path_mismatch",
            Box::new(|sh| {
                let wrong_ref =
                    sh.write_json(&format!("{STATE_PREFIX}other-state-result.json"), &sh.state);
                sh.report["response"]["evidence"]["operation_state"] = wrong_ref;
            }),
        ),
        (
            "state.schema",
            Box::new(|sh| {
                sh.state["schema"] = json!("chrono-project-execution-result/v0");
                sh.seal();
            }),
        ),
        (
            "state.not_terminal",
            Box::new(|sh| {
                sh.state["terminal"] = json!(false);
                sh.seal();
            }),
        ),
        (
            "state.not_returned",
            Box::new(|sh| {
                sh.state["state"] = json!("running");
                sh.seal();
            }),
        ),
        (
            "state.plan_id_mismatch",
            Box::new(|sh| {
                sh.state["plan"] = json!("1".repeat(64));
                sh.seal();
            }),
        ),
        (
            "state.plan_original_wrong_path",
            Box::new(|sh| {
                let dir = directory_rel();
                let wrong_plan_ref = sh.write_json(&format!("{dir}/other-plan.json"), &sh.plan);
                sh.state["plan_original"] = wrong_plan_ref;
                let state_ref = sh.write_json(&format!("{dir}/result.json"), &sh.state);
                sh.report["response"]["evidence"]["operation_state"] = state_ref;
            }),
        ),
        (
            "state.stored_plan_differs_from_embedded",
            Box::new(|sh| {
                let dir = directory_rel();
                let mut tampered_plan = sh.plan.clone();
                tampered_plan["root"] = json!("/different");
                let plan_ref = sh.write_json(&format!("{dir}/plan.json"), &tampered_plan);
                sh.state["plan_original"] = plan_ref;
                let state_ref = sh.write_json(&format!("{dir}/result.json"), &sh.state);
                sh.report["response"]["evidence"]["operation_state"] = state_ref;
            }),
        ),
        (
            "state.tests_status_failed",
            Box::new(|sh| {
                sh.state["tests"] = json!({"caller": "failed"});
                sh.seal();
            }),
        ),
        (
            "state.operations_count_mismatch",
            Box::new(|sh| {
                let dir = directory_rel();
                sh.state["operations"] = json!([]);
                let state_ref = sh.write_json(&format!("{dir}/result.json"), &sh.state);
                sh.report["response"]["evidence"]["operation_state"] = state_ref;
            }),
        ),
        (
            "stored_operation.invalid_result_path",
            Box::new(|sh| {
                let dir = directory_rel();
                let bad_op_ref =
                    sh.write_json(&format!("{dir}.operation-abc/result.json"), &sh.operation);
                sh.state["operations"] = json!([bad_op_ref]);
                let state_ref = sh.write_json(&format!("{dir}/result.json"), &sh.state);
                sh.report["response"]["evidence"]["operation_state"] = state_ref;
            }),
        ),
        (
            "stored_operation.schema",
            Box::new(|sh| {
                sh.operation["schema"] = json!("chrono-project-operation-result/v0");
                sh.seal();
            }),
        ),
        (
            "stored_operation.state_not_completed",
            Box::new(|sh| {
                sh.operation["state"] = json!("running");
                sh.seal();
            }),
        ),
        (
            "stored_operation.status_not_passed",
            Box::new(|sh| {
                sh.operation["status"] = json!("failed");
                sh.seal();
            }),
        ),
        (
            "stored_operation.error_non_null",
            Box::new(|sh| {
                sh.operation["error"] = json!("exit status 1");
                sh.seal();
            }),
        ),
        (
            "stored_operation.operation_not_in_executed",
            Box::new(|sh| {
                sh.operation["operation"] = json!("other");
                sh.seal();
            }),
        ),
        (
            "stored_operation.receipt_digest_mismatch",
            Box::new(|sh| {
                sh.operation["receipt"]["digest"] = json!("0".repeat(64));
                sh.seal();
            }),
        ),
        (
            "stored_operation.process_failed",
            Box::new(|sh| {
                sh.operation["receipt"]["process"]["exit_code"] = json!(1);
                sh.seal();
            }),
        ),
        (
            "stored_operation.process_stdout_digest_mismatch",
            Box::new(|sh| {
                sh.operation["receipt"]["process"]["stdout_sha256"] = json!("1".repeat(64));
                sh.seal();
            }),
        ),
    ];

    for (name, mutate_fn) in &mutations {
        let mut sh = SyntheticHarness::new(false, false, true);
        mutate_fn(&mut sh);
        assert!(
            sh.confirm_default(Some(BASE)).is_err(),
            "single-field report mutation '{name}' was NOT refused!"
        );
    }

    // Ungrouped v2 report carrying forbidden unit-grouping fields must also be refused
    for forbidden_key in [
        "acceptance",
        "assigned_elsewhere",
        "execution_scope",
        "global_selected",
        "required_units",
    ] {
        let mut sh = SyntheticHarness::new(false, false, false);
        sh.evidence[forbidden_key] = Value::Null;
        sh.seal();
        assert!(
            sh.confirm_default(Some(BASE)).is_err(),
            "ungrouped v2 report with '{forbidden_key}' must be refused"
        );
    }
}

#[test]
fn interrupt_message_and_unchanged_checkout_exit_3_issue_29() {
    use std::time::{Duration, Instant};

    let bin = ensure_openchrono_built();

    // 1. Point 7: a clean checkout with no changes (`base == candidate == HEAD`, `changed_paths: []`)
    //    must return `unverified` (exit 3) with "No changes to check between candidate and comparison base."
    let repo = tempfile::tempdir().unwrap();
    let repo_root = repo.path().canonicalize().unwrap();
    git_in(&repo_root, &["init", "-q"]);
    write_valid_harness_files(&repo_root);
    fs::write(
        repo_root.join(".chrono-harness/.gitignore"),
        "/bin/\n/state/\n",
    )
    .unwrap();
    git_in(
        &repo_root,
        &[
            "add",
            "--",
            ".chrono-harness/.gitignore",
            HOST_CONFIG,
            HARNESS_PROFILE_DEFAULT,
        ],
    );
    git_in(
        &repo_root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--no-gpg-sign",
            "-m",
            "Initial main commit",
        ],
    );
    let head_sha = git_in(&repo_root, &["rev-parse", "HEAD"]);
    let host_bytes = fs::read(repo_root.join(HOST_CONFIG)).unwrap();
    let prof_bytes = fs::read(repo_root.join(HARNESS_PROFILE_DEFAULT)).unwrap();
    let host_sha = sha256_hex(&host_bytes);
    let prof_sha = sha256_hex(&prof_bytes);

    let dir_rel = format!("{STATE_PREFIX}current.operations-{RUN_ID}");
    let root_str = repo_root.to_string_lossy().into_owned();
    let entry_val = json!({"cwd": root_str, "argv": [RUNNER, "check"]});
    let plan_val = json!({
        "schema": "chrono-execution-plan/v2",
        "identity": PLAN_ID,
        "binding": {
            "base": head_sha,
            "candidate": head_sha,
            "run": RUN_ID,
            "config": prof_sha,
            "entry": entry_val,
            "operation_state": dir_rel,
        },
        "root": root_str,
        "selected": {},
        "operations": [],
    });
    let plan_bytes = serde_json::to_vec(&plan_val).unwrap();
    let plan_rel = format!("{dir_rel}/plan.json");
    let state_val = json!({
        "schema": "chrono-project-execution-result/v1",
        "terminal": true,
        "state": "returned",
        "plan": PLAN_ID,
        "plan_original": {
            "path": plan_rel,
            "length": plan_bytes.len(),
            "sha256": sha256_hex(&plan_bytes),
        },
        "tests": {},
        "operations": [],
    });
    let state_bytes = serde_json::to_vec(&state_val).unwrap();
    let state_rel = format!("{dir_rel}/result.json");
    let retained_rel = format!("{STATE_PREFIX}retained-no-change.json");
    let slot_rel = ".chrono-harness/state/collection/check.json";
    let report_val = json!({
        "schema": "chrono-check-report/v1",
        "retained_report": retained_rel,
        "publication": {
            "schema": "chrono-report-publication/v1",
            "slot": slot_rel,
            "exit_code": 0,
            "snapshot_failure": null,
        },
        "request": {
            "request_id": RUN_ID,
            "protocol": "chrono-ci-judge/v1",
            "candidate": head_sha,
            "base": head_sha,
            "host_root": root_str,
            "initial": false,
            "config_path": HARNESS_PROFILE_DEFAULT,
            "config_sha256": prof_sha,
            "observations": {
                "entry": entry_val,
                "preparation": {
                    "request": {
                        "host_config_sha256": host_sha,
                        "profile_sha256": prof_sha,
                        "source": "local",
                        "selection": {"kind": "all"},
                    },
                    "result": {
                        "scope": null,
                        "source": "local",
                        "candidate": head_sha,
                        "base": head_sha,
                        "initial": false,
                    }
                }
            }
        },
        "judge": success_proc(),
        "response": {
            "request_id": RUN_ID,
            "protocol": "chrono-ci-judge/v1",
            "results": [{"id": "ci.inventory", "status": "passed"}],
            "status": "passed",
            "evidence": {
                "plan": plan_val,
                "operation_state": {
                    "path": state_rel,
                    "length": state_bytes.len(),
                    "sha256": sha256_hex(&state_bytes),
                },
                "operations": [],
                "selected": [],
                "blocked": [],
                "scope": "chrono-ci-check/v3",
                "base": head_sha,
                "candidate": head_sha,
                "changed_paths": [],
                "mode": "delta",
                "execution_evidence_schema": "chrono-ci-executions/v2",
                "executed": [],
                "acceptance": "global",
                "assigned_elsewhere": [],
                "execution_scope": null,
                "global_selected": [],
            }
        }
    });
    let report_bytes = serde_json::to_vec(&report_val).unwrap();

    let stage_payloads = tempfile::tempdir().unwrap();
    let p_plan = stage_payloads.path().join("plan.json");
    let p_state = stage_payloads.path().join("state.json");
    let p_report = stage_payloads.path().join("report.json");
    fs::write(&p_plan, &plan_bytes).unwrap();
    fs::write(&p_state, &state_bytes).unwrap();
    fs::write(&p_report, &report_bytes).unwrap();

    let runner_bin = repo_root.join(RUNNER);
    install_standin(
        &runner_bin,
        Some(json!({
            "kind": "harness_runner",
            "mkdirs": [dir_rel, ".chrono-harness/state/collection"],
            "copies": [
                [p_plan.to_str().unwrap(), plan_rel],
                [p_state.to_str().unwrap(), state_rel],
                [p_report.to_str().unwrap(), retained_rel],
                [p_report.to_str().unwrap(), slot_rel]
            ],
            "stdout_line": format!("Original report: {retained_rel}")
        })),
    );

    let ci_src_out = Command::new(&bin)
        .args(["check", "--json"])
        .current_dir(&repo_root)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .env("CHRONO_CHECK_SOURCE", "ci")
        .output()
        .unwrap();
    assert_eq!(ci_src_out.status.code(), Some(1));
    let ci_src_json: Value = serde_json::from_slice(&ci_src_out.stdout).unwrap();
    assert_eq!(ci_src_json["error"], "Use the local Harness input source.");

    let no_change_out = Command::new(&bin)
        .args(["check", "--json"])
        .current_dir(&repo_root)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .env_remove("CHRONO_CHECK_SOURCE")
        .output()
        .unwrap();
    assert_eq!(
        no_change_out.status.code(),
        Some(3),
        "unchanged checkout must exit 3, got stdout={}",
        String::from_utf8_lossy(&no_change_out.stdout)
    );
    let no_change_json: Value = serde_json::from_slice(&no_change_out.stdout).unwrap();
    assert_eq!(no_change_json["status"], "unverified");
    assert_eq!(
        no_change_json["error"],
        "No changes to check between candidate and comparison base."
    );

    // 1b. `#94` point 4: passing `--base <sha>` on the CLI must be forwarded into `HarnessCheckContext.base`
    //     so a runner report recorded against a different base commit (`head_sha` instead of `second_sha`) is refused!
    git_in(
        &repo_root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "Second commit",
        ],
    );
    let second_sha = git_in(&repo_root, &["rev-parse", "HEAD"]);
    assert_ne!(second_sha, head_sha);
    let mut plan_c2 = plan_val.clone();
    plan_c2["binding"]["candidate"] = json!(second_sha);
    plan_c2["binding"]["base"] = json!(head_sha);
    let plan_c2_bytes = serde_json::to_vec(&plan_c2).unwrap();
    let mut state_c2 = state_val.clone();
    state_c2["plan_original"]["length"] = json!(plan_c2_bytes.len());
    state_c2["plan_original"]["sha256"] = json!(sha256_hex(&plan_c2_bytes));
    let state_c2_bytes = serde_json::to_vec(&state_c2).unwrap();
    let mut report_c2 = report_val.clone();
    report_c2["request"]["candidate"] = json!(second_sha);
    report_c2["request"]["observations"]["preparation"]["result"]["candidate"] = json!(second_sha);
    report_c2["response"]["evidence"]["plan"] = plan_c2;
    report_c2["response"]["evidence"]["candidate"] = json!(second_sha);
    report_c2["response"]["evidence"]["operation_state"]["length"] = json!(state_c2_bytes.len());
    report_c2["response"]["evidence"]["operation_state"]["sha256"] =
        json!(sha256_hex(&state_c2_bytes));
    fs::write(&p_plan, &plan_c2_bytes).unwrap();
    fs::write(&p_state, &state_c2_bytes).unwrap();
    fs::write(&p_report, serde_json::to_vec(&report_c2).unwrap()).unwrap();

    // Matching `--base <head_sha>` aligns with `report.base == head_sha` (unverified empty delta -> exit 3):
    let _ = fs::remove_file(repo_root.join(slot_rel));
    let matching_base_out = Command::new(&bin)
        .args(["check", "--base", &head_sha, "--json"])
        .current_dir(&repo_root)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .env_remove("CHRONO_CHECK_SOURCE")
        .output()
        .unwrap();
    assert_eq!(
        matching_base_out.status.code(),
        Some(3),
        "matching --base must be accepted as empty delta, got: {}",
        String::from_utf8_lossy(&matching_base_out.stdout)
    );

    // Mismatched `--base <second_sha>` while report recorded `base == head_sha` MUST fail (exit 1)!
    // Remove `slot_rel` first so the report is fresh and ONLY `HarnessCheckContext.base` catches the mismatch!
    let _ = fs::remove_file(repo_root.join(slot_rel));
    let mismatched_base_out = Command::new(&bin)
        .args(["check", "--base", &second_sha, "--json"])
        .current_dir(&repo_root)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .env_remove("CHRONO_CHECK_SOURCE")
        .output()
        .unwrap();
    assert_eq!(
        mismatched_base_out.status.code(),
        Some(1),
        "mismatched --base must be refused (fails if `base: None` drops `--base`), got: {}",
        String::from_utf8_lossy(&mismatched_base_out.stdout)
    );

    // 2. Point 6: SIGINT while `openchrono check` is running must report
    //    "Interrupted. Rerun the checks." (never "Cannot start this check...")
    let ready_marker = stage_payloads.path().join("runner_started");
    install_standin(
        &runner_bin,
        Some(json!({
            "kind": "harness_runner",
            "write_pid_and_sleep": ready_marker.to_str().unwrap()
        })),
    );

    let int_child = Command::new(&bin)
        .args(["check", "--json"])
        .current_dir(&repo_root)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .env_remove("CHRONO_CHECK_SOURCE")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let int_pid = int_child.id();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready_marker.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ready_marker.is_file(), "runner stub should have started");

    let send_int = Command::new("/bin/kill")
        .args(["-INT", &int_pid.to_string()])
        .status()
        .unwrap();
    assert!(send_int.success());

    let int_out = int_child.wait_with_output().unwrap();
    assert_eq!(int_out.status.code(), Some(130));
    let int_json: Value = serde_json::from_slice(&int_out.stdout).unwrap();
    assert_eq!(int_json["status"], "failed");
    assert_eq!(int_json["error"], "Interrupted. Rerun the checks.");
}

/// Per-fact end-to-end tests for `openchrono plan` and `openchrono check` (`#34`).
///
/// Documented logical implications where one extracted fact cannot flip an invalid input alone:
/// - `HarnessRegistrationFacts::{profile_under_harness_dir, profile_outside_state_dir, profile_not_host_config}`:
///   `resolve_profile_path` validates `is_admitted_profile_rel_path(profile_rel)` (proved in Verus)
///   before `registered_harness` constructs `HarnessRegistrationFacts`.
/// - `HarnessPublicationFacts::report_identity_changed`: `before_id` and `after_id` compare full
///   POSIX `(dev, ino, size, mtime, mtime_nsec, ctime, ctime_nsec)` metadata; writing different
///   bytes (`report_sha_changed == true`) advances file metadata or inode identity.
/// - `TerminalExecutionFacts::operations_count_matches_executed`: `admit_harness_report` also
///   verifies `executed_matches_operations` (`executed.len() == operations_count`) and
///   `ops.len() == f.operations_count`, which together imply `ops.len() == executed.len()`.
/// - `OperationReceiptFacts::in_executed_set`: when `executed.get(name)` is `None`,
///   `collect_terminal_receipt_facts` also sets `receipt_fields_match_executed = false` and
///   `process_receipt_passed = false`.
/// - `is_strict_zero_i64::is_integer`: `is_json_zero` passes `(v.is_some_and(Value::is_i64),
///   v.and_then(Value::as_i64))`; in `serde_json`, `Value::as_i64` returns `None` for every
///   non-integer JSON value (`false`, `0.0`, `"0"`, `null`), so `value == Some(0)` already implies
///   `is_integer == true`.
/// - `admit_unchanged_ci_state::authority_unchanged`: `perform_local_ci` only runs `verify_unchanged`
///   when `entry == Some(Authority::Harness)`, so `original_host_id` is `Some(...)`; changing
///   `resolve_authority` to `Ok(None)` or `Ok(Some(Authority::Driver))` requires removing
///   `.chrono-harness/config.json`, which simultaneously flips `host_id_unchanged` to `false`.
#[test]
fn every_extracted_fact_in_local_ci_is_enforced_end_to_end_issue_34() {
    use openchrono::local_ci::resolve_checkout;
    use std::collections::BTreeMap;

    let bin = ensure_openchrono_built();

    // 1. `CheckoutResolutionFacts`: override env var, untracked directory, and mismatched `--show-toplevel`.
    {
        let repo = tempfile::tempdir().unwrap();
        let repo_root = repo.path().canonicalize().unwrap();
        git_in(&repo_root, &["init", "-q"]);
        write_valid_harness_files(&repo_root);
        let mut env_ov = BTreeMap::new();
        env_ov.insert("OPENCHRONO_PROJECT_DISPATCH".to_owned(), "1".to_owned());
        assert_eq!(
            resolve_checkout(&repo_root, &env_ov),
            Err(Stopped(
                "Remove Git overrides or recursive dispatch.".to_owned()
            ))
        );

        let untracked = tempfile::tempdir().unwrap();
        let untracked_root = untracked.path().canonicalize().unwrap();
        let drv = untracked_root.join(DRIVER);
        install_standin(&drv, None);
        assert_eq!(
            resolve_checkout(&untracked_root, &BTreeMap::new()).unwrap(),
            (untracked_root.clone(), false)
        );
        let untracked_out = Command::new(&bin)
            .args(["check", "--json"])
            .current_dir(&untracked_root)
            .env_remove("OPENCHRONO_PROJECT_DISPATCH")
            .env_remove("CHRONO_CHECK_SOURCE")
            .output()
            .unwrap();
        assert_eq!(untracked_out.status.code(), Some(1));
        let untracked_json: Value = serde_json::from_slice(&untracked_out.stdout).unwrap();
        assert_eq!(
            untracked_json["error"],
            "The native project verifier requires a Git checkout."
        );

        // Empty `.git` directory (not a valid Git repo) -> `is_git_tracked == true` and
        // `toplevel_matches_git_folder == false`.
        let fake_git = tempfile::tempdir().unwrap();
        let fake_git_root = fake_git.path().canonicalize().unwrap();
        fs::create_dir_all(fake_git_root.join(".git")).unwrap();
        write_valid_harness_files(&fake_git_root);
        assert_eq!(
            resolve_checkout(&fake_git_root, &BTreeMap::new()),
            Err(Stopped("Cannot establish this checkout's root.".to_owned()))
        );
    }

    // 2. `AuthorityFacts`: corrupt `.git/index`, missing `HEAD` tree object, orphan `check.json`,
    //    directory in place of `config.json`, and non-executable `.agents/skills/verify/verify`.
    {
        let bad_idx = tempfile::tempdir().unwrap();
        let bad_idx_root = bad_idx.path().canonicalize().unwrap();
        git_in(&bad_idx_root, &["init", "-q"]);
        write_valid_harness_files(&bad_idx_root);
        fs::write(bad_idx_root.join(".git/index"), b"corrupt-index").unwrap();
        assert_eq!(
            resolve_authority(&bad_idx_root),
            Err(Stopped(
                "Cannot check the local CI registrations in Git.".to_owned()
            ))
        );

        let bad_head = tempfile::tempdir().unwrap();
        let bad_head_root = bad_head.path().canonicalize().unwrap();
        git_in(&bad_head_root, &["init", "-q"]);
        write_valid_harness_files(&bad_head_root);
        git_in(
            &bad_head_root,
            &["add", "--", HOST_CONFIG, HARNESS_PROFILE_DEFAULT],
        );
        git_in(
            &bad_head_root,
            &[
                "-c",
                "user.name=Example",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-q",
                "--no-gpg-sign",
                "-m",
                "Init",
            ],
        );
        let tree_oid = git_in(&bad_head_root, &["rev-parse", "HEAD^{tree}"]);
        let loose_tree = bad_head_root
            .join(".git/objects")
            .join(&tree_oid[..2])
            .join(&tree_oid[2..]);
        let mut perms = fs::metadata(&loose_tree).unwrap().permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&loose_tree, perms).unwrap();
        fs::remove_file(&loose_tree).unwrap();
        assert_eq!(
            resolve_authority(&bad_head_root),
            Err(Stopped(
                "Cannot check committed CI registrations.".to_owned()
            ))
        );

        let orphan_prof = tempfile::tempdir().unwrap();
        let orphan_root = orphan_prof.path().canonicalize().unwrap();
        let def_prof = orphan_root.join(HARNESS_PROFILE_DEFAULT);
        fs::create_dir_all(def_prof.parent().unwrap()).unwrap();
        fs::write(&def_prof, "{}").unwrap();
        assert_eq!(
            resolve_authority(&orphan_root),
            Err(Stopped(
                "Incomplete Harness registration. Check the host config and CI profile.".to_owned()
            ))
        );

        let dir_cfg = tempfile::tempdir().unwrap();
        let dir_cfg_root = dir_cfg.path().canonicalize().unwrap();
        fs::create_dir_all(dir_cfg_root.join(HOST_CONFIG)).unwrap();
        assert_eq!(
            resolve_authority(&dir_cfg_root),
            Err(Stopped("The registered check is missing.".to_owned()))
        );

        let non_exec_drv = tempfile::tempdir().unwrap();
        let non_exec_root = non_exec_drv.path().canonicalize().unwrap();
        git_in(&non_exec_root, &["init", "-q"]);
        let drv_file = non_exec_root.join(DRIVER);
        install_standin(&drv_file, None);
        fs::set_permissions(&drv_file, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            resolve_authority(&non_exec_root),
            Err(Stopped(
                "The registered project verifier must be executable.".to_owned()
            ))
        );
        let drv_cli = Command::new(&bin)
            .args(["plan", "--json"])
            .current_dir(&non_exec_root)
            .env_remove("OPENCHRONO_PROJECT_DISPATCH")
            .output()
            .unwrap();
        assert_eq!(drv_cli.status.code(), Some(1));
        let drv_json: Value = serde_json::from_slice(&drv_cli.stdout).unwrap();
        assert_eq!(
            drv_json["error"],
            "The registered project verifier must be executable."
        );
    }

    // 3. `HarnessRegistrationFacts`: valid v2 profile + every single-field host/profile refusal.
    {
        let sh_v2 = SyntheticHarness::new(false, false, false);
        assert_eq!(
            registered_harness(&sh_v2.root).unwrap(),
            vec![RUNNER.to_owned(), "check".to_owned()]
        );

        // v2 with non-object policy (`policy_is_object=true`) and v2 with empty `units` (`has_units_key=false`).
        for (label, bad_v2_policy) in [
            ("v2_policy_null", Value::Null),
            ("v2_empty_units", json!({"units": {}})),
        ] {
            let sh = SyntheticHarness::new(false, false, false);
            let mut p = sh.profile.clone();
            p["policy"] = bad_v2_policy;
            sh.write_json(PROFILE_REL, &p);
            assert!(
                registered_harness(&sh.root).is_err(),
                "expected {label} rejected"
            );
        }

        for (label, mutate_reg) in [
            (
                "schema_not_v5",
                Box::new(|sh: &mut SyntheticHarness| sh.host["schema_version"] = json!(4))
                    as Box<dyn Fn(&mut SyntheticHarness)>,
            ),
            (
                "status_not_active",
                Box::new(|sh| sh.host["status"] = json!("disabled")),
            ),
            (
                "enforcement_not_enabled",
                Box::new(|sh| sh.host["enforcement"] = json!("advisory")),
            ),
            (
                "runner_path_mismatch",
                Box::new(|sh| sh.host["runner"]["path"] = json!("bin/other")),
            ),
            (
                "operation_not_validate_delta",
                Box::new(|sh| sh.host["canonical_check"]["operation"] = json!("other")),
            ),
            (
                "argv_mismatch",
                Box::new(|sh| sh.host["canonical_check"]["argv"] = json!([RUNNER, "plan"])),
            ),
            (
                "empty_local_input_operation",
                Box::new(|sh| {
                    sh.host["canonical_check"]["inputs"]["local"]["operation"] = json!("")
                }),
            ),
            (
                "profile_equals_host_config",
                Box::new(|sh| sh.host["canonical_check"]["profile"] = json!(HOST_CONFIG)),
            ),
            (
                "profile_schema_v1",
                Box::new(|sh| sh.profile["schema"] = json!("chrono-ci-check/v1")),
            ),
            (
                "report_path_outside_state_dir",
                Box::new(|sh| sh.profile["report_path"] = json!(".chrono-harness/report.json")),
            ),
        ] {
            let mut sh = SyntheticHarness::new(false, false, true);
            mutate_reg(&mut sh);
            sh.write_json(HOST_CONFIG, &sh.host);
            sh.write_json(PROFILE_REL, &sh.profile);
            assert!(
                registered_harness(&sh.root).is_err(),
                "HarnessRegistrationFacts case {label} was not refused"
            );
        }
    }

    // 4. `HarnessPreflightFacts`, `HarnessPublicationFacts` and `admit_post_check_stability`
    //    (#34 table: dirty worktree before run, dirty worktree after run, kept report != published report).
    {
        let argv = vec![RUNNER.to_owned(), "check".to_owned()];

        // 4a. Dirty worktree before run (`worktree_is_clean=true`): runner must NOT launch.
        let sh_dirty = SyntheticHarness::new(false, false, true);
        let launched = Cell::new(false);
        let err_dirty = run_harness_check_with_runner(
            &sh_dirty.root,
            &argv,
            10,
            &mut Map::new(),
            HarnessCheckContext {
                head: Some(HEAD),
                base: Some(BASE),
                check_source_env: "local",
            },
            |_, _, _| {
                launched.set(true);
                Ok((0, Vec::new()))
            },
            |args| {
                if args.first() == Some(&"status") {
                    Ok(Some(" M dirty.rs\0".to_owned()))
                } else {
                    default_mock_git(args)
                }
            },
        )
        .unwrap_err();
        assert!(!launched.get(), "runner must not launch on dirty worktree");
        assert!(
            err_dirty.0.contains("clean committed candidate"),
            "got: {}",
            err_dirty.0
        );

        // 4b. Wrong `step_argv` (`argv_matches_registered=true`).
        let bad_argv = vec![RUNNER.to_owned(), "plan".to_owned()];
        let err_argv = run_harness_check_with_runner(
            &sh_dirty.root,
            &bad_argv,
            10,
            &mut Map::new(),
            HarnessCheckContext {
                head: Some(HEAD),
                base: Some(BASE),
                check_source_env: "local",
            },
            |_, _, _| {
                launched.set(true);
                Ok((0, Vec::new()))
            },
            default_mock_git,
        )
        .unwrap_err();
        assert!(!launched.get());
        assert!(err_argv.0.contains("Harness registration"));

        // 4c. Non-executable runner binary (`runner_is_executable_file=true`).
        let sh_nonexec = SyntheticHarness::new(false, false, true);
        fs::set_permissions(
            sh_nonexec.root.join(RUNNER),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let err_nonexec = run_harness_check_with_runner(
            &sh_nonexec.root,
            &argv,
            10,
            &mut Map::new(),
            HarnessCheckContext {
                head: Some(HEAD),
                base: Some(BASE),
                check_source_env: "local",
            },
            |_, _, _| {
                launched.set(true);
                Ok((0, Vec::new()))
            },
            default_mock_git,
        )
        .unwrap_err();
        assert!(!launched.get());
        assert!(
            err_nonexec
                .0
                .contains("Prepare the registered Harness executable"),
            "got: {}",
            err_nonexec.0
        );

        // 4d. `HarnessPublicationFacts::report_sha_changed`: new inode (`remove_file` + write) with
        //     identical prior report bytes must be rejected as stale.
        let sh_pub = SyntheticHarness::new(false, false, true);
        let retained = sh_pub.report["retained_report"]
            .as_str()
            .unwrap()
            .to_owned();
        sh_pub.write_json(SLOT_REL, &sh_pub.report);
        let err_same_sha = run_harness_check_with_runner(
            &sh_pub.root,
            &argv,
            10,
            &mut Map::new(),
            HarnessCheckContext {
                head: Some(HEAD),
                base: Some(BASE),
                check_source_env: "local",
            },
            |_, _, _| {
                fs::remove_file(sh_pub.root.join(SLOT_REL)).unwrap();
                sh_pub.write_json(SLOT_REL, &sh_pub.report);
                sh_pub.write_json(&retained, &sh_pub.report);
                Ok((0, format!("Original report: {retained}\n").into_bytes()))
            },
            default_mock_git,
        )
        .unwrap_err();
        assert!(err_same_sha.0.contains("fresh"), "got: {}", err_same_sha.0);

        // 4e. Missing or duplicate `Original report:` locator (`single_matching_locator=true`, #34).
        let sh_loc = SyntheticHarness::new(false, false, true);
        let err_no_loc = run_harness_check_with_runner(
            &sh_loc.root,
            &argv,
            10,
            &mut Map::new(),
            HarnessCheckContext {
                head: Some(HEAD),
                base: Some(BASE),
                check_source_env: "local",
            },
            |_, _, _| {
                sh_loc.write_json(SLOT_REL, &sh_loc.report);
                sh_loc.write_json(&retained, &sh_loc.report);
                Ok((0, b"no locator line\n".to_vec()))
            },
            default_mock_git,
        )
        .unwrap_err();
        assert!(err_no_loc.0.contains("Cannot confirm"));

        let sh_dup_loc = SyntheticHarness::new(false, false, true);
        let err_dup_loc = run_harness_check_with_runner(
            &sh_dup_loc.root,
            &argv,
            10,
            &mut Map::new(),
            HarnessCheckContext {
                head: Some(HEAD),
                base: Some(BASE),
                check_source_env: "local",
            },
            |_, _, _| {
                sh_dup_loc.write_json(SLOT_REL, &sh_dup_loc.report);
                sh_dup_loc.write_json(&retained, &sh_dup_loc.report);
                Ok((
                    0,
                    format!("Original report: {retained}\nOriginal report: {retained}\n")
                        .into_bytes(),
                ))
            },
            default_mock_git,
        )
        .unwrap_err();
        assert!(
            err_dup_loc.0.contains("Cannot confirm"),
            "duplicate Original report: lines must be refused, got: {}",
            err_dup_loc.0
        );

        // 4f. `retained_report` outside `.chrono-harness/state/` (`retained_under_state_dir=true`).
        let mut sh_out_state = SyntheticHarness::new(false, false, true);
        let bad_ret = ".chrono-harness/outside-state.json";
        sh_out_state.report["retained_report"] = json!(bad_ret);
        let err_out_state = run_harness_check_with_runner(
            &sh_out_state.root,
            &argv,
            10,
            &mut Map::new(),
            HarnessCheckContext {
                head: Some(HEAD),
                base: Some(BASE),
                check_source_env: "local",
            },
            |_, _, _| {
                sh_out_state.write_json(SLOT_REL, &sh_out_state.report);
                sh_out_state.write_json(bad_ret, &sh_out_state.report);
                Ok((0, format!("Original report: {bad_ret}\n").into_bytes()))
            },
            default_mock_git,
        )
        .unwrap_err();
        assert!(err_out_state.0.contains("Cannot confirm"));

        // 4g. Kept report differs from published report (#34 table, `retained_bytes_match_slot=true`).
        let sh_diff_ret = SyntheticHarness::new(false, false, true);
        let err_diff_ret = run_harness_check_with_runner(
            &sh_diff_ret.root,
            &argv,
            10,
            &mut Map::new(),
            HarnessCheckContext {
                head: Some(HEAD),
                base: Some(BASE),
                check_source_env: "local",
            },
            |_, _, _| {
                sh_diff_ret.write_json(SLOT_REL, &sh_diff_ret.report);
                let mut altered = sh_diff_ret.report.clone();
                altered["extra_note"] = json!("diverged");
                sh_diff_ret.write_json(&retained, &altered);
                Ok((0, format!("Original report: {retained}\n").into_bytes()))
            },
            default_mock_git,
        )
        .unwrap_err();
        assert!(err_diff_ret.0.contains("Cannot confirm"));

        // 4h. `admit_post_check_stability`: worktree dirtied during run (#34 table),
        //     tracked file flagged during run (#53), `HOST_CONFIG` modified during run,
        //     and `PROFILE_REL` modified during run.
        let sh_post_dirty = SyntheticHarness::new(false, false, true);
        let status_calls = Cell::new(0usize);
        let err_post_dirty = run_harness_check_with_runner(
            &sh_post_dirty.root,
            &argv,
            10,
            &mut Map::new(),
            HarnessCheckContext {
                head: Some(HEAD),
                base: Some(BASE),
                check_source_env: "local",
            },
            |_, _, _| {
                sh_post_dirty.write_json(SLOT_REL, &sh_post_dirty.report);
                sh_post_dirty.write_json(&retained, &sh_post_dirty.report);
                Ok((0, format!("Original report: {retained}\n").into_bytes()))
            },
            |args| {
                if args.first() == Some(&"status") {
                    let c = status_calls.get();
                    status_calls.set(c + 1);
                    if c == 0 {
                        Ok(Some(String::new()))
                    } else {
                        Ok(Some("?? leaked-by-runner.tmp\0".to_owned()))
                    }
                } else {
                    default_mock_git(args)
                }
            },
        )
        .unwrap_err();
        assert!(err_post_dirty.0.contains("Cannot confirm"));

        let sh_post_flag = SyntheticHarness::new(false, false, true);
        let ls_vz_calls = Cell::new(0usize);
        let err_post_flag = run_harness_check_with_runner(
            &sh_post_flag.root,
            &argv,
            10,
            &mut Map::new(),
            HarnessCheckContext {
                head: Some(HEAD),
                base: Some(BASE),
                check_source_env: "local",
            },
            |_, _, _| {
                sh_post_flag.write_json(SLOT_REL, &sh_post_flag.report);
                sh_post_flag.write_json(&retained, &sh_post_flag.report);
                Ok((0, format!("Original report: {retained}\n").into_bytes()))
            },
            |args| {
                if args == ["ls-files", "-v", "-z"] {
                    let c = ls_vz_calls.get();
                    ls_vz_calls.set(c + 1);
                    if c == 0 {
                        Ok(Some("H src/lib.rs\0".to_owned()))
                    } else {
                        Ok(Some("S src/lib.rs\0".to_owned()))
                    }
                } else {
                    default_mock_git(args)
                }
            },
        )
        .unwrap_err();
        assert!(err_post_flag.0.contains("Cannot confirm"));

        for target_rel in [HOST_CONFIG, PROFILE_REL] {
            let sh_mod = SyntheticHarness::new(false, false, true);
            let err_mod = run_harness_check_with_runner(
                &sh_mod.root,
                &argv,
                10,
                &mut Map::new(),
                HarnessCheckContext {
                    head: Some(HEAD),
                    base: Some(BASE),
                    check_source_env: "local",
                },
                |_, _, _| {
                    sh_mod.write_json(SLOT_REL, &sh_mod.report);
                    sh_mod.write_json(&retained, &sh_mod.report);
                    let p = sh_mod.root.join(target_rel);
                    let mut bytes = fs::read(&p).unwrap();
                    bytes.push(b'\n');
                    fs::write(&p, bytes).unwrap();
                    Ok((0, format!("Original report: {retained}\n").into_bytes()))
                },
                default_mock_git,
            )
            .unwrap_err();
            assert!(
                err_mod.0.contains("Cannot confirm"),
                "modifying {target_rel} during check must fail"
            );
        }
    }

    // 5. `admit_unchanged_ci_state`: end-to-end CLI tests where the runner moves `HEAD` (#34 table)
    //    or replaces `.chrono-harness/config.json` with a new inode carrying identical bytes.
    for (mode, expected_err) in [
        ("move_head", "HEAD changed during this run."),
        (
            "replace_host_inode",
            "The project or its CI registration changed during this run.",
        ),
        (
            "change_enclosing_checkout",
            "The project or its CI registration changed during this run.",
        ),
        (
            "dirty_before",
            "Harness requires a clean committed candidate. Keep edits intact and follow the project guide.",
        ),
    ] {
        let repo = tempfile::tempdir().unwrap();
        let repo_root = repo.path().canonicalize().unwrap();
        git_in(&repo_root, &["init", "-q"]);
        write_valid_harness_files(&repo_root);
        fs::write(
            repo_root.join(".chrono-harness/.gitignore"),
            "/bin/\n/state/\n",
        )
        .unwrap();
        fs::write(repo_root.join(".gitignore"), "/sub/\n").unwrap();
        let sub_cwd = repo_root.join("sub");
        fs::create_dir_all(&sub_cwd).unwrap();
        git_in(
            &repo_root,
            &[
                "add",
                "--",
                ".gitignore",
                ".chrono-harness/.gitignore",
                HOST_CONFIG,
                HARNESS_PROFILE_DEFAULT,
            ],
        );
        git_in(
            &repo_root,
            &[
                "-c",
                "user.name=Example",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-q",
                "--no-gpg-sign",
                "-m",
                "Initial commit",
            ],
        );
        let head_sha = git_in(&repo_root, &["rev-parse", "HEAD"]);
        let host_bytes = fs::read(repo_root.join(HOST_CONFIG)).unwrap();
        let prof_bytes = fs::read(repo_root.join(HARNESS_PROFILE_DEFAULT)).unwrap();
        let host_sha = sha256_hex(&host_bytes);
        let prof_sha = sha256_hex(&prof_bytes);

        let dir_rel = format!("{STATE_PREFIX}current.operations-{RUN_ID}");
        let root_str = repo_root.to_string_lossy().into_owned();
        let entry_val = json!({"cwd": root_str, "argv": [RUNNER, "check"]});
        let plan_val = json!({
            "schema": "chrono-execution-plan/v2",
            "identity": PLAN_ID,
            "binding": {
                "base": Value::Null,
                "candidate": head_sha,
                "run": RUN_ID,
                "config": prof_sha,
                "entry": entry_val,
                "operation_state": dir_rel,
            },
            "root": root_str,
            "selected": {"caller": {"operations": ["unit"]}},
            "operations": [{"method": {"operation": "unit"}}],
        });
        let plan_bytes = serde_json::to_vec(&plan_val).unwrap();
        let plan_rel = format!("{dir_rel}/plan.json");
        let rec_val = json!({
            "operation": "unit",
            "digest": "e".repeat(64),
            "method": "f".repeat(64),
            "plan": PLAN_ID,
            "process": success_proc(),
        });
        let op_val = json!({
            "schema": "chrono-project-operation-result/v1",
            "operation": "unit",
            "state": "completed",
            "status": "passed",
            "error": null,
            "receipt": rec_val,
        });
        let op_bytes = serde_json::to_vec(&op_val).unwrap();
        let op_rel = format!("{dir_rel}.operation-0/result.json");
        let state_val = json!({
            "schema": "chrono-project-execution-result/v1",
            "terminal": true,
            "state": "returned",
            "plan": PLAN_ID,
            "plan_original": {
                "path": plan_rel,
                "length": plan_bytes.len(),
                "sha256": sha256_hex(&plan_bytes),
            },
            "tests": {"caller": "passed"},
            "operations": [{
                "path": op_rel,
                "length": op_bytes.len(),
                "sha256": sha256_hex(&op_bytes),
            }],
        });
        let state_bytes = serde_json::to_vec(&state_val).unwrap();
        let state_rel = format!("{dir_rel}/result.json");
        let retained_rel = format!("{STATE_PREFIX}retained-stability.json");
        let slot_rel = ".chrono-harness/state/collection/check.json";
        let report_val = json!({
            "schema": "chrono-check-report/v1",
            "retained_report": retained_rel,
            "publication": {
                "schema": "chrono-report-publication/v1",
                "slot": slot_rel,
                "exit_code": 0,
                "snapshot_failure": null,
            },
            "request": {
                "request_id": RUN_ID,
                "protocol": "chrono-ci-judge/v1",
                "candidate": head_sha,
                "base": Value::Null,
                "host_root": root_str,
                "initial": true,
                "config_path": HARNESS_PROFILE_DEFAULT,
                "config_sha256": prof_sha,
                "observations": {
                    "entry": entry_val,
                    "preparation": {
                        "request": {
                            "host_config_sha256": host_sha,
                            "profile_sha256": prof_sha,
                            "source": "local",
                            "selection": {"kind": "all"},
                        },
                        "result": {
                            "scope": null,
                            "source": "local",
                            "candidate": head_sha,
                            "base": Value::Null,
                            "initial": true,
                        }
                    }
                }
            },
            "judge": success_proc(),
            "response": {
                "request_id": RUN_ID,
                "protocol": "chrono-ci-judge/v1",
                "results": [
                    {"id": "ci.inventory", "status": "passed"},
                    {"id": "unit", "status": "passed", "exit_code": 0}
                ],
                "status": "passed",
                "evidence": {
                    "plan": plan_val,
                    "operation_state": {
                        "path": state_rel,
                        "length": state_bytes.len(),
                        "sha256": sha256_hex(&state_bytes),
                    },
                    "operations": ["unit"],
                    "selected": ["caller"],
                    "blocked": [],
                    "scope": "chrono-ci-check/v3",
                    "base": Value::Null,
                    "candidate": head_sha,
                    "changed_paths": ["src/lib.rs"],
                    "mode": "initial-inventory",
                    "execution_evidence_schema": "chrono-ci-executions/v2",
                    "executed": [{"operation": "unit", "receipt": rec_val}],
                    "acceptance": "global",
                    "assigned_elsewhere": [],
                    "execution_scope": null,
                    "global_selected": ["caller"],
                }
            }
        });
        let report_bytes = serde_json::to_vec(&report_val).unwrap();
        let payloads = tempfile::tempdir().unwrap();
        let p_plan = payloads.path().join("plan.json");
        let p_op = payloads.path().join("op.json");
        let p_state = payloads.path().join("state.json");
        let p_rep = payloads.path().join("rep.json");
        fs::write(&p_plan, &plan_bytes).unwrap();
        fs::write(&p_op, &op_bytes).unwrap();
        fs::write(&p_state, &state_bytes).unwrap();
        fs::write(&p_rep, &report_bytes).unwrap();

        if mode == "dirty_before" {
            fs::write(repo_root.join("uncommitted.txt"), b"dirty").unwrap();
        }

        let runner_bin = repo_root.join(RUNNER);
        install_standin(
            &runner_bin,
            Some(json!({
                "kind": "harness_runner",
                "mkdirs": [dir_rel, format!("{dir_rel}.operation-0"), ".chrono-harness/state/collection"],
                "copies": [
                    [p_plan.to_str().unwrap(), plan_rel],
                    [p_op.to_str().unwrap(), op_rel],
                    [p_state.to_str().unwrap(), state_rel],
                    [p_rep.to_str().unwrap(), retained_rel],
                    [p_rep.to_str().unwrap(), slot_rel]
                ],
                "post_action": mode,
                "host_config_path": HOST_CONFIG,
                "stdout_line": format!("Original report: {retained_rel}")
            })),
        );

        let invoke_cwd = if mode == "change_enclosing_checkout" {
            &sub_cwd
        } else {
            &repo_root
        };
        let out = Command::new(&bin)
            .args(["check", "--json"])
            .current_dir(invoke_cwd)
            .env_remove("OPENCHRONO_PROJECT_DISPATCH")
            .env_remove("CHRONO_CHECK_SOURCE")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "mode {mode} must exit 1");
        let out_json: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out_json["status"], "failed", "mode {mode} status");
        assert_eq!(
            out_json["checks"][0]["status"], "failed",
            "mode {mode} checks[0].status must remain failed (#53)"
        );
        assert_eq!(
            out_json["error"], expected_err,
            "mode {mode} unexpected error"
        );
    }

    // 6. Remaining `admit_referenced_state_blob`, `HarnessReportFacts`, `TerminalExecutionFacts`,
    //    and `OperationReceiptFacts` single-field mutations.
    {
        // 6a. `admit_referenced_state_blob`:
        //     - `under_state_dir` alone: set `plan.binding.operation_state` to `"outside-ops"` so
        //       `op_state_path_matches`, `plan_orig_path_matches` and `is_operation_result_path`
        //       all hold, making `under_state_dir == false` the sole failing fact.
        //     - `length_matches` and `sha256_matches` (both together AND individually): overwrite
        //       the referenced `result.json` on disk with valid passing JSON bytes whose length
        //       and/or SHA-256 differ from `evidence.operation_state`.
        let mut sh_outside = SyntheticHarness::new(false, false, true);
        let out_dir = "outside-ops";
        sh_outside.plan["binding"]["operation_state"] = json!(out_dir);
        let out_plan_ref = sh_outside.write_json(&format!("{out_dir}/plan.json"), &sh_outside.plan);
        let out_op_ref = sh_outside.write_json(
            &format!("{out_dir}.operation-0/result.json"),
            &sh_outside.operation,
        );
        sh_outside.state["plan_original"] = out_plan_ref;
        sh_outside.state["operations"] = json!([out_op_ref]);
        let out_state_ref =
            sh_outside.write_json(&format!("{out_dir}/result.json"), &sh_outside.state);
        sh_outside.evidence["plan"] = sh_outside.plan.clone();
        sh_outside.evidence["operation_state"] = out_state_ref;
        sh_outside.report["response"]["evidence"] = sh_outside.evidence.clone();
        assert!(sh_outside.confirm_default(Some(BASE)).is_err());

        let dir = directory_rel();
        let state_disk_path = format!("{dir}/result.json");

        // Swapped valid JSON evidence file on disk (both length AND sha256 differ from descriptor,
        // while the swapped file itself is 100% valid passing `chrono-project-execution-result/v1` JSON!).
        let sh_swapped = SyntheticHarness::new(false, false, true);
        let mut padded_bytes = fs::read(sh_swapped.root.join(&state_disk_path)).unwrap();
        padded_bytes.extend_from_slice(b"    \n");
        fs::write(sh_swapped.root.join(&state_disk_path), &padded_bytes).unwrap();
        assert!(
            sh_swapped.confirm_default(Some(BASE)).is_err(),
            "exchanged valid JSON evidence file with stale length+sha256 must be refused"
        );

        // `length_matches` false ALONE (`sha256` updated to match padded valid JSON, `length` left stale).
        let mut sh_len_only = SyntheticHarness::new(false, false, true);
        let mut padded2 = fs::read(sh_len_only.root.join(&state_disk_path)).unwrap();
        padded2.extend_from_slice(b"    \n");
        fs::write(sh_len_only.root.join(&state_disk_path), &padded2).unwrap();
        sh_len_only.report["response"]["evidence"]["operation_state"]["sha256"] =
            json!(sha256_hex(&padded2));
        assert!(
            sh_len_only.confirm_default(Some(BASE)).is_err(),
            "stale length with matching sha256 on valid JSON must be refused"
        );

        // `sha256_matches` false ALONE (exact same byte length valid passing JSON on disk).
        let mut sh_sha_only = SyntheticHarness::new(false, false, true);
        sh_sha_only.state["note"] = json!("a");
        let orig_ref = sh_sha_only.write_json(&state_disk_path, &sh_sha_only.state);
        sh_sha_only.report["response"]["evidence"]["operation_state"] = orig_ref;
        let mut swapped_same_len = sh_sha_only.state.clone();
        swapped_same_len["note"] = json!("b");
        let same_len_bytes = serde_json::to_vec(&swapped_same_len).unwrap();
        fs::write(sh_sha_only.root.join(&state_disk_path), &same_len_bytes).unwrap();
        assert!(
            sh_sha_only.confirm_default(Some(BASE)).is_err(),
            "same-length valid JSON evidence swap with stale sha256 must be refused"
        );

        // `HarnessReportFacts::delta_base_is_valid_oid=true` (when caller `base` is `None`,
        // `delta_base_matches_caller` is `true`, so `delta_base_is_valid_oid == false` is sole failing fact).
        let mut sh_bad_base = SyntheticHarness::new(false, false, true);
        sh_bad_base.request["base"] = json!("not-a-valid-40-hex-oid");
        sh_bad_base.request["observations"]["preparation"]["result"]["base"] =
            json!("not-a-valid-40-hex-oid");
        sh_bad_base.evidence["base"] = json!("not-a-valid-40-hex-oid");
        sh_bad_base.plan["binding"]["base"] = json!("not-a-valid-40-hex-oid");
        sh_bad_base.seal();
        assert!(
            sh_bad_base.confirm_default(None).is_err(),
            "non-OID delta base without caller base pin must be refused"
        );

        // `HarnessReportFacts::delta_base_commit_exists=true` (#53 point 3): 40-hex `base` that is
        // not a commit in the repository returns `"Harness compared a different or unknown base."`
        let sh_unknown_base = SyntheticHarness::new(false, false, true);
        assert_eq!(
            sh_unknown_base.confirm_with_git(None, |_| Ok(None)),
            Err(Stopped(
                "Harness compared a different or unknown base.".to_owned()
            ))
        );

        // 6b. `TerminalExecutionFacts::tests_count_matches_selected=true`
        let mut sh = SyntheticHarness::new(false, false, true);
        sh.state["tests"] = json!({"caller": "passed", "extra_unselected": "passed"});
        let state_ref = sh.write_json(&format!("{dir}/result.json"), &sh.state);
        sh.report["response"]["evidence"]["operation_state"] = state_ref;
        assert!(sh.confirm_default(Some(BASE)).is_err());

        // 6c. `OperationReceiptFacts::unique_operation=true` (2 scheduled/executed ops, stored
        //     `operation-0` and `operation-1` both duplicate `"unit"`).
        let mut sh = SyntheticHarness::new(false, false, true);
        let mut lint_rec = sh.receipt.clone();
        lint_rec["operation"] = json!("lint");
        sh.plan["operations"] =
            json!([{"method": {"operation": "unit"}}, {"method": {"operation": "lint"}}]);
        sh.evidence["operations"] = json!(["unit", "lint"]);
        sh.evidence["executed"] = json!([
            {"operation": "unit", "receipt": sh.receipt.clone()},
            {"operation": "lint", "receipt": lint_rec}
        ]);
        sh.results
            .push(json!({"id": "lint", "status": "passed", "exit_code": 0}));
        sh.seal();
        let op0 = sh.write_json(&format!("{dir}.operation-0/result.json"), &sh.operation);
        let op1 = sh.write_json(&format!("{dir}.operation-1/result.json"), &sh.operation);
        sh.state["operations"] = json!([op0, op1]);
        let state_ref = sh.write_json(&format!("{dir}/result.json"), &sh.state);
        sh.report["response"]["evidence"]["operation_state"] = state_ref;
        assert!(sh.confirm_default(Some(BASE)).is_err());

        // 6d. `HarnessReportFacts::executed_ops_unique=true`
        let mut sh = SyntheticHarness::new(false, false, true);
        sh.evidence["executed"] = json!([
            {"operation": "unit", "receipt": sh.receipt.clone()},
            {"operation": "unit", "receipt": sh.receipt.clone()}
        ]);
        sh.seal();
        assert!(sh.confirm_default(Some(BASE)).is_err());

        // 6e. `HarnessReportFacts::executed_matches_operations=true` (without breaking
        //     `executed_results_and_receipts_valid` or `in_executed_set`).
        let mut sh = SyntheticHarness::new(false, false, true);
        let mut other_rec = sh.receipt.clone();
        other_rec["operation"] = json!("other");
        sh.evidence["executed"] = json!([{"operation": "other", "receipt": other_rec.clone()}]);
        sh.operation["operation"] = json!("other");
        sh.operation["receipt"] = other_rec;
        sh.results
            .push(json!({"id": "other", "status": "passed", "exit_code": 0}));
        sh.seal();
        assert!(sh.confirm_default(Some(BASE)).is_err());

        // 6f. `HarnessReportFacts::plan_selected_matches_selected=true` (keeping `"caller"` covered
        //     so `selected_tests_covered_by_operations` stays `true`).
        let mut sh = SyntheticHarness::new(false, false, true);
        sh.plan["selected"] = json!({
            "caller": {"operations": ["unit"]},
            "extra": {"operations": ["unit"]}
        });
        sh.seal();
        assert!(sh.confirm_default(Some(BASE)).is_err());

        // 6g. `HarnessReportFacts::initial_commit_has_tree_header=true` and `req_base_is_null=true`
        let sh_init = SyntheticHarness::new(false, true, true);
        assert!(
            sh_init
                .confirm_with_git(None, |_| Ok(Some("author Example\n\nno tree".to_owned())))
                .is_err()
        );

        let mut sh_init_base = SyntheticHarness::new(false, true, true);
        sh_init_base.request["base"] = json!(BASE);
        sh_init_base.request["observations"]["preparation"]["result"]["base"] = json!(BASE);
        sh_init_base.evidence["base"] = json!(BASE);
        sh_init_base.plan["binding"]["base"] = json!(BASE);
        sh_init_base.seal();
        assert!(
            sh_init_base
                .confirm_with_git(None, |_| Ok(Some("tree abc\n\nroot".to_owned())))
                .is_err()
        );

        // Initial inventory with empty `changed_paths` / zero operations is refused (`is_initial`).
        let mut sh_init_empty = SyntheticHarness::new(true, true, true);
        sh_init_empty.evidence["changed_paths"] = json!([]);
        sh_init_empty.seal();
        assert!(
            sh_init_empty
                .confirm_with_git(None, |_| Ok(Some("tree abc\n\nroot".to_owned())))
                .is_err()
        );

        // 6h. `HarnessReportFacts::ungrouped_schema_is_v2=true` and `units_object_nonempty=true`.
        let mut sh_ug = SyntheticHarness::new(false, false, false);
        sh_ug.profile["schema"] = json!("chrono-ci-check/v3");
        let prof_ref = sh_ug.write_json(PROFILE_REL, &sh_ug.profile);
        let new_sha = prof_ref["sha256"].as_str().unwrap().to_owned();
        sh_ug.request["config_sha256"] = json!(new_sha);
        sh_ug.request["observations"]["preparation"]["request"]["profile_sha256"] = json!(new_sha);
        sh_ug.plan["binding"]["config"] = json!(new_sha);
        sh_ug.evidence["scope"] = json!("chrono-ci-check/v3");
        sh_ug.seal();
        assert!(sh_ug.confirm_default(Some(BASE)).is_err());

        let mut sh_empty_units = SyntheticHarness::new(false, false, true);
        sh_empty_units.profile["policy"]["units"] = json!({});
        let prof_ref2 = sh_empty_units.write_json(PROFILE_REL, &sh_empty_units.profile);
        let new_sha2 = prof_ref2["sha256"].as_str().unwrap().to_owned();
        sh_empty_units.request["config_sha256"] = json!(new_sha2);
        sh_empty_units.request["observations"]["preparation"]["request"]["profile_sha256"] =
            json!(new_sha2);
        sh_empty_units.plan["binding"]["config"] = json!(new_sha2);
        sh_empty_units.seal();
        assert!(sh_empty_units.confirm_default(Some(BASE)).is_err());
    }
}

#[test]
fn hidden_index_flags_uncommitted_registrations_unknown_base_and_unborn_head_issue_53_and_34() {
    let bin = ensure_openchrono_built();

    // 1. Unborn `HEAD` (#34 table): repository initialized without any commit yet must fail
    //    `openchrono check` with `"Harness needs a committed Git candidate. Preserve all local edits."`
    //    without launching the runner, while `openchrono plan` remains usable during bootstrap.
    {
        let unborn = tempfile::tempdir().unwrap();
        let unborn_root = unborn.path().canonicalize().unwrap();
        git_in(&unborn_root, &["init", "-q"]);
        write_valid_harness_files(&unborn_root);
        let marker = unborn_root.join("runner-launched");
        let runner_bin = unborn_root.join(RUNNER);
        install_standin(
            &runner_bin,
            Some(json!({
                "kind": "harness_runner",
                "touch_marker": marker.to_str().unwrap()
            })),
        );

        let plan_out = Command::new(&bin)
            .args(["plan", "--json"])
            .current_dir(&unborn_root)
            .env_remove("OPENCHRONO_PROJECT_DISPATCH")
            .env_remove("CHRONO_CHECK_SOURCE")
            .output()
            .unwrap();
        assert_eq!(plan_out.status.code(), Some(0));
        let plan_json: Value = serde_json::from_slice(&plan_out.stdout).unwrap();
        assert_eq!(plan_json["status"], "planned");

        let check_out = Command::new(&bin)
            .args(["check", "--json"])
            .current_dir(&unborn_root)
            .env_remove("OPENCHRONO_PROJECT_DISPATCH")
            .env_remove("CHRONO_CHECK_SOURCE")
            .output()
            .unwrap();
        assert_eq!(check_out.status.code(), Some(1));
        assert!(!marker.exists(), "runner must not launch on unborn HEAD");
        let check_json: Value = serde_json::from_slice(&check_out.stdout).unwrap();
        assert_eq!(check_json["status"], "failed");
        assert_eq!(check_json["checks"][0]["status"], "failed");
        assert_eq!(
            check_json["error"],
            "Harness needs a committed Git candidate. Preserve all local edits."
        );
    }

    // 2. Untracked / ignored `.chrono-harness/config.json` and CI profile (#53 point 2):
    //    even when `.gitignore` hides them from `git status --porcelain`, `openchrono plan`
    //    succeeds while `openchrono check` refuses because they do not match `HEAD`.
    {
        let repo = tempfile::tempdir().unwrap();
        let repo_root = repo.path().canonicalize().unwrap();
        git_in(&repo_root, &["init", "-q"]);
        fs::write(repo_root.join(".gitignore"), "/.chrono-harness/\n").unwrap();
        fs::create_dir_all(repo_root.join("src")).unwrap();
        fs::write(repo_root.join("src/lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();
        git_in(&repo_root, &["add", "--", ".gitignore", "src/lib.rs"]);
        git_in(
            &repo_root,
            &[
                "-c",
                "user.name=Example",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-q",
                "--no-gpg-sign",
                "-m",
                "Initial commit without harness",
            ],
        );

        write_valid_harness_files(&repo_root);
        let marker = repo_root.join(".chrono-harness/state/launched");
        let runner_bin = repo_root.join(RUNNER);
        install_standin(
            &runner_bin,
            Some(json!({
                "kind": "harness_runner",
                "touch_marker": marker.to_str().unwrap()
            })),
        );

        assert_eq!(
            git_in(&repo_root, &["status", "--porcelain=v1"]),
            "",
            "gitignored untracked harness files leave git status clean"
        );

        let plan_out = Command::new(&bin)
            .args(["plan", "--json"])
            .current_dir(&repo_root)
            .env_remove("OPENCHRONO_PROJECT_DISPATCH")
            .env_remove("CHRONO_CHECK_SOURCE")
            .output()
            .unwrap();
        assert_eq!(plan_out.status.code(), Some(0));
        let plan_json: Value = serde_json::from_slice(&plan_out.stdout).unwrap();
        assert_eq!(plan_json["status"], "planned");

        let check_out = Command::new(&bin)
            .args(["check", "--json"])
            .current_dir(&repo_root)
            .env_remove("OPENCHRONO_PROJECT_DISPATCH")
            .env_remove("CHRONO_CHECK_SOURCE")
            .output()
            .unwrap();
        assert_eq!(check_out.status.code(), Some(1));
        assert!(
            !marker.exists(),
            "runner must not launch on untracked registration"
        );
        let check_json: Value = serde_json::from_slice(&check_out.stdout).unwrap();
        assert_eq!(check_json["status"], "failed");
        assert_eq!(check_json["checks"][0]["status"], "failed");
        assert_eq!(
            check_json["error"],
            "Global Harness checks require .chrono-harness/config.json and the selected CI profile to match HEAD."
        );
    }

    // 3. `--skip-worktree` and `--assume-unchanged` (#53 point 1) + delta report with unknown
    //    or non-commit 40-hex `base` (#53 point 3) on a real committed Git repository.
    {
        let repo = tempfile::tempdir().unwrap();
        let repo_root = repo.path().canonicalize().unwrap();
        git_in(&repo_root, &["init", "-q"]);
        write_valid_harness_files(&repo_root);
        fs::write(
            repo_root.join(".chrono-harness/.gitignore"),
            "/bin/\n/state/\n/ci/local-override.json\n",
        )
        .unwrap();
        fs::create_dir_all(repo_root.join("src")).unwrap();
        let tracked_src = repo_root.join("src/lib.rs");
        fs::write(&tracked_src, "pub fn answer() -> i32 { 42 }\n").unwrap();
        git_in(
            &repo_root,
            &[
                "add",
                "--",
                ".chrono-harness/.gitignore",
                HOST_CONFIG,
                HARNESS_PROFILE_DEFAULT,
                "src/lib.rs",
            ],
        );
        git_in(
            &repo_root,
            &[
                "-c",
                "user.name=Example",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-q",
                "--no-gpg-sign",
                "-m",
                "Commit harness and src",
            ],
        );

        let payloads = tempfile::tempdir().unwrap();
        let marker = payloads.path().join("launched");
        let runner_bin = repo_root.join(RUNNER);
        install_standin(
            &runner_bin,
            Some(json!({
                "kind": "harness_runner",
                "touch_marker": marker.to_str().unwrap()
            })),
        );

        // 3a. `--skip-worktree` and `--assume-unchanged`: refuse, name `src/lib.rs`, do not touch index or edits.
        let edited_bytes = b"pub fn answer() -> i32 { 999 }\n";
        fs::write(&tracked_src, edited_bytes).unwrap();
        for (set_flag, clear_flag, expected_tag) in [
            ("--skip-worktree", "--no-skip-worktree", "S src/lib.rs"),
            (
                "--assume-unchanged",
                "--no-assume-unchanged",
                "h src/lib.rs",
            ),
        ] {
            git_in(&repo_root, &["update-index", set_flag, "--", "src/lib.rs"]);
            assert_eq!(git_in(&repo_root, &["status", "--porcelain=v1"]), "");

            let out = Command::new(&bin)
                .args(["check", "--json"])
                .current_dir(&repo_root)
                .env_remove("OPENCHRONO_PROJECT_DISPATCH")
                .env_remove("CHRONO_CHECK_SOURCE")
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(1), "flag {set_flag} must fail");
            assert!(
                !marker.exists(),
                "runner must not launch when {set_flag} is set"
            );
            let out_json: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(out_json["status"], "failed");
            assert_eq!(out_json["checks"][0]["status"], "failed");
            let err_msg = out_json["error"].as_str().unwrap();
            assert!(
                err_msg.contains("src/lib.rs")
                    && err_msg.contains("assume-unchanged or skip-worktree"),
                "expected flagged path in error, got: {err_msg}"
            );

            // Confirm neither the index flag nor the local file edits were altered
            let ls_v = git_in(&repo_root, &["ls-files", "-v", "--", "src/lib.rs"]);
            assert_eq!(ls_v, expected_tag, "index flag must remain untouched");
            assert_eq!(
                fs::read(&tracked_src).unwrap(),
                edited_bytes,
                "local edits must remain untouched"
            );

            git_in(
                &repo_root,
                &["update-index", clear_flag, "--", "src/lib.rs"],
            );
        }
        git_in(&repo_root, &["checkout", "--", "src/lib.rs"]);

        // 3b. Ignored modified CI profile (e.g. `--skip-worktree` cleared, `check.json` committed,
        //     then `local-override.json` written untracked while ignored): if `config.json` in `HEAD`
        //     pointed at an ignored profile or if `check.json` bytes diverged, `registrations_match_head`
        //     catches it. Verify delta report with non-existent OID AND existing tree OID (`HEAD^{tree}`).
        let head_sha = git_in(&repo_root, &["rev-parse", "HEAD"]);
        let head_tree_oid = git_in(&repo_root, &["rev-parse", "HEAD^{tree}"]);
        let missing_oid = "9".repeat(40);
        let host_bytes = fs::read(repo_root.join(HOST_CONFIG)).unwrap();
        let prof_bytes = fs::read(repo_root.join(HARNESS_PROFILE_DEFAULT)).unwrap();
        let host_sha = sha256_hex(&host_bytes);
        let prof_sha = sha256_hex(&prof_bytes);
        let root_str = repo_root.to_string_lossy().into_owned();
        let entry_val = json!({"cwd": root_str, "argv": [RUNNER, "check"]});
        let slot_rel = ".chrono-harness/state/collection/check.json";

        for (idx, bogus_base) in [missing_oid.as_str(), head_tree_oid.as_str()]
            .into_iter()
            .enumerate()
        {
            let run_id = format!("{idx:064x}");
            let dir_rel = format!("{STATE_PREFIX}current.operations-{run_id}");
            let plan_val = json!({
                "schema": "chrono-execution-plan/v2",
                "identity": PLAN_ID,
                "binding": {
                    "base": bogus_base,
                    "candidate": head_sha,
                    "run": run_id,
                    "config": prof_sha,
                    "entry": entry_val,
                    "operation_state": dir_rel,
                },
                "root": root_str,
                "selected": {"caller": {"operations": ["unit"]}},
                "operations": [{"method": {"operation": "unit"}}],
            });
            let plan_bytes = serde_json::to_vec(&plan_val).unwrap();
            let plan_rel = format!("{dir_rel}/plan.json");
            let rec_val = json!({
                "operation": "unit",
                "digest": "e".repeat(64),
                "method": "f".repeat(64),
                "plan": PLAN_ID,
                "process": success_proc(),
            });
            let op_val = json!({
                "schema": "chrono-project-operation-result/v1",
                "operation": "unit",
                "state": "completed",
                "status": "passed",
                "error": null,
                "receipt": rec_val,
            });
            let op_bytes = serde_json::to_vec(&op_val).unwrap();
            let op_rel = format!("{dir_rel}.operation-0/result.json");
            let state_val = json!({
                "schema": "chrono-project-execution-result/v1",
                "terminal": true,
                "state": "returned",
                "plan": PLAN_ID,
                "plan_original": {
                    "path": plan_rel,
                    "length": plan_bytes.len(),
                    "sha256": sha256_hex(&plan_bytes),
                },
                "tests": {"caller": "passed"},
                "operations": [{
                    "path": op_rel,
                    "length": op_bytes.len(),
                    "sha256": sha256_hex(&op_bytes),
                }],
            });
            let state_bytes = serde_json::to_vec(&state_val).unwrap();
            let state_rel = format!("{dir_rel}/result.json");
            let retained_rel = format!("{STATE_PREFIX}retained-bogus-base-{idx}.json");
            let report_val = json!({
                "schema": "chrono-check-report/v1",
                "retained_report": retained_rel,
                "publication": {
                    "schema": "chrono-report-publication/v1",
                    "slot": slot_rel,
                    "exit_code": 0,
                    "snapshot_failure": null,
                },
                "request": {
                    "request_id": run_id,
                    "protocol": "chrono-ci-judge/v1",
                    "candidate": head_sha,
                    "base": bogus_base,
                    "host_root": root_str,
                    "initial": false,
                    "config_path": HARNESS_PROFILE_DEFAULT,
                    "config_sha256": prof_sha,
                    "observations": {
                        "entry": entry_val,
                        "preparation": {
                            "request": {
                                "host_config_sha256": host_sha,
                                "profile_sha256": prof_sha,
                                "source": "local",
                                "selection": {"kind": "all"},
                            },
                            "result": {
                                "scope": null,
                                "source": "local",
                                "candidate": head_sha,
                                "base": bogus_base,
                                "initial": false,
                            }
                        }
                    }
                },
                "judge": success_proc(),
                "response": {
                    "request_id": run_id,
                    "protocol": "chrono-ci-judge/v1",
                    "results": [
                        {"id": "ci.inventory", "status": "passed"},
                        {"id": "unit", "status": "passed", "exit_code": 0}
                    ],
                    "status": "passed",
                    "evidence": {
                        "plan": plan_val,
                        "operation_state": {
                            "path": state_rel,
                            "length": state_bytes.len(),
                            "sha256": sha256_hex(&state_bytes),
                        },
                        "operations": ["unit"],
                        "selected": ["caller"],
                        "blocked": [],
                        "scope": "chrono-ci-check/v3",
                        "base": bogus_base,
                        "candidate": head_sha,
                        "changed_paths": ["src/lib.rs"],
                        "mode": "delta",
                        "execution_evidence_schema": "chrono-ci-executions/v2",
                        "executed": [{"operation": "unit", "receipt": rec_val}],
                        "acceptance": "global",
                        "assigned_elsewhere": [],
                        "execution_scope": null,
                        "global_selected": ["caller"],
                    }
                }
            });
            let report_bytes = serde_json::to_vec(&report_val).unwrap();
            let p_plan = payloads.path().join(format!("plan-{idx}.json"));
            let p_op = payloads.path().join(format!("op-{idx}.json"));
            let p_state = payloads.path().join(format!("state-{idx}.json"));
            let p_rep = payloads.path().join(format!("rep-{idx}.json"));
            fs::write(&p_plan, &plan_bytes).unwrap();
            fs::write(&p_op, &op_bytes).unwrap();
            fs::write(&p_state, &state_bytes).unwrap();
            fs::write(&p_rep, &report_bytes).unwrap();

            install_standin(
                &runner_bin,
                Some(json!({
                    "kind": "harness_runner",
                    "mkdirs": [dir_rel, format!("{dir_rel}.operation-0"), ".chrono-harness/state/collection"],
                    "copies": [
                        [p_plan.to_str().unwrap(), plan_rel],
                        [p_op.to_str().unwrap(), op_rel],
                        [p_state.to_str().unwrap(), state_rel],
                        [p_rep.to_str().unwrap(), retained_rel],
                        [p_rep.to_str().unwrap(), slot_rel]
                    ],
                    "stdout_line": format!("Original report: {retained_rel}")
                })),
            );

            let out = Command::new(&bin)
                .args(["check", "--json"])
                .current_dir(&repo_root)
                .env_remove("OPENCHRONO_PROJECT_DISPATCH")
                .env_remove("CHRONO_CHECK_SOURCE")
                .output()
                .unwrap();
            assert_eq!(
                out.status.code(),
                Some(1),
                "bogus delta base {bogus_base} must fail"
            );
            let out_json: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(out_json["status"], "failed");
            assert_eq!(out_json["checks"][0]["status"], "failed");
            assert_eq!(
                out_json["error"],
                "Harness compared a different or unknown base."
            );
        }
    }
}

#[test]
fn openchrono_test_binary_builds_once_into_private_temp_copy_issue_65() {
    let handles: Vec<_> = (0..8)
        .map(|_| {
            std::thread::spawn(|| {
                let bin = ensure_openchrono_built();
                let out = Command::new(&bin)
                    .arg("--version")
                    .output()
                    .expect("start private openchrono test binary copy");
                assert!(
                    out.status.success(),
                    "openchrono --version failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                bin
            })
        })
        .collect();

    let mut paths = Vec::with_capacity(handles.len());
    for h in handles {
        paths.push(h.join().expect("join worker thread"));
    }
    let first = &paths[0];
    for p in &paths[1..] {
        assert_eq!(
            p, first,
            "all threads in process must share one private binary copy"
        );
    }
    assert_eq!(
        openchrono_tests::openchrono_test_build_count(),
        1,
        "openchrono must be built once per test process"
    );
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap();
    let canon_bin = first.canonicalize().unwrap();
    assert!(
        !canon_bin.starts_with(workspace_root.join(".chrono-harness")),
        "test must not start binary directly from shared .chrono-harness folder: {}",
        canon_bin.display()
    );
}

#[test]
fn leftover_gitignored_legacy_driver_and_merge_conflict_give_right_refusals_issue_69() {
    let bin = ensure_openchrono_built();

    // --- Point 1: Base commit has Chrono Harness registration, next commit removes it, and an
    //     untracked/gitignored `.agents/skills/verify/verify` executable is left behind -> MUST refuse
    //     with "The comparison base had a verifier. Register its replacement before running checks."! ---
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path().canonicalize().unwrap();
    git_in(&root, &["init", "-q"]);
    write_valid_harness_files(&root);
    fs::write(root.join(".gitignore"), ".agents/\n").unwrap();
    git_in(
        &root,
        &[
            "add",
            "--",
            ".gitignore",
            HOST_CONFIG,
            HARNESS_PROFILE_DEFAULT,
        ],
    );
    git_in(
        &root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--no-gpg-sign",
            "-m",
            "Base with Harness registration",
        ],
    );

    git_in(&root, &["rm", "-rf", "-q", "--", ".chrono-harness"]);
    fs::write(root.join("README.md"), "# removed harness\n").unwrap();
    git_in(&root, &["add", "--", "README.md"]);
    git_in(
        &root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--no-gpg-sign",
            "-m",
            "Remove Harness registration",
        ],
    );

    let driver = root.join(DRIVER);
    install_standin(
        &driver,
        Some(json!({
            "kind": "verify_passthrough",
            "exit_code": 0
        })),
    );
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();

    for args in [
        vec!["check", "--base", "HEAD^", "--json"],
        vec!["plan", "--base=HEAD^", "--json"],
    ] {
        let out = Command::new(&bin)
            .args(&args)
            .current_dir(&root)
            .env_remove("OPENCHRONO_PROJECT_DISPATCH")
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(1),
            "leftover gitignored legacy driver must be refused for {args:?}"
        );
        let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            parsed["error"]
                .as_str()
                .unwrap_or("")
                .contains("The comparison base had a verifier"),
            "expected removed-verifier error, got: {parsed}"
        );
    }

    // Once the replacement driver IS committed cleanly in HEAD, `--base HEAD^` passes through!
    git_in(&root, &["add", "-f", "--", DRIVER]);
    git_in(
        &root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--no-gpg-sign",
            "--amend",
            "-m",
            "Migrate to committed legacy driver",
        ],
    );
    let ok_migrated = Command::new(&bin)
        .args(["check", "--base", "HEAD^"])
        .current_dir(&root)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .output()
        .unwrap();
    assert_eq!(
        ok_migrated.status.code(),
        Some(0),
        "committed driver replacement must pass through: {}",
        String::from_utf8_lossy(&ok_migrated.stderr)
    );

    // Reopened #69 Point B: When `.agents/skills/verify/verify` IS in `HEAD` (and in `HEAD^`),
    // editing it on disk without committing MUST still run the edited driver with `--base HEAD^`
    // instead of claiming the verifier was removed!
    git_in(
        &root,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "Second commit with driver in both base and HEAD",
        ],
    );
    // Modify the tracked driver binary in-place (append a trailing byte so `git status` shows `M`,
    // and change its stand-in exit code to `3` so we prove the edited driver actually ran!).
    let mut edited_driver_bytes = fs::read(&driver).unwrap();
    edited_driver_bytes.push(0);
    fs::write(&driver, edited_driver_bytes).unwrap();
    fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();
    let mut drv_cfg = driver.as_os_str().to_os_string();
    drv_cfg.push(".standin.json");
    fs::write(
        PathBuf::from(drv_cfg),
        serde_json::to_vec(&json!({
            "kind": "verify_passthrough",
            "exit_code": 3
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(
        !git_in(&root, &["status", "--porcelain=v1", "--", DRIVER]).is_empty(),
        "driver must be dirty in working tree"
    );
    let edited_out = Command::new(&bin)
        .args(["check", "--base", "HEAD^"])
        .current_dir(&root)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .output()
        .unwrap();
    assert_eq!(
        edited_out.status.code(),
        Some(3),
        "edited driver present in HEAD must execute with --base HEAD^: {}",
        String::from_utf8_lossy(&edited_out.stderr)
    );

    // --- Point 2: Unresolved merge conflict (`git ls-files -v` tag `M`) reports a dirty candidate
    //     rather than `assume-unchanged or skip-worktree index flags`! ---
    let mrepo = tempfile::tempdir().unwrap();
    let mroot = mrepo.path().canonicalize().unwrap();
    git_in(&mroot, &["init", "-q", "-b", "main"]);
    write_valid_harness_files(&mroot);
    fs::write(mroot.join(".chrono-harness/.gitignore"), "/bin/\n/state/\n").unwrap();
    fs::write(mroot.join("conflict.txt"), "base\n").unwrap();
    git_in(
        &mroot,
        &[
            "add",
            "--",
            ".chrono-harness/.gitignore",
            HOST_CONFIG,
            HARNESS_PROFILE_DEFAULT,
            "conflict.txt",
        ],
    );
    git_in(
        &mroot,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--no-gpg-sign",
            "-m",
            "Base",
        ],
    );
    git_in(&mroot, &["checkout", "-q", "-b", "side"]);
    fs::write(mroot.join("conflict.txt"), "side\n").unwrap();
    git_in(
        &mroot,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-a",
            "--no-gpg-sign",
            "-m",
            "Side",
        ],
    );
    git_in(&mroot, &["checkout", "-q", "main"]);
    fs::write(mroot.join("conflict.txt"), "main\n").unwrap();
    git_in(
        &mroot,
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-a",
            "--no-gpg-sign",
            "-m",
            "Main",
        ],
    );

    let merge_attempt = Command::new("git")
        .args([
            "-C",
            mroot.to_str().unwrap(),
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.invalid",
            "merge",
            "--no-gpg-sign",
            "side",
        ])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        !merge_attempt.status.success(),
        "conflicting merge must exit non-zero"
    );
    let ls_v = git_in(&mroot, &["ls-files", "-v", "--", "conflict.txt"]);
    assert!(
        ls_v.starts_with("M "),
        "expected unmerged `M` tag in git ls-files -v, got: {ls_v}"
    );
    let runner_bin = mroot.join(RUNNER);
    install_standin(&runner_bin, None);

    let merge_out = Command::new(&bin)
        .args(["check", "--json"])
        .current_dir(&mroot)
        .env_remove("OPENCHRONO_PROJECT_DISPATCH")
        .env_remove("CHRONO_CHECK_SOURCE")
        .output()
        .unwrap();
    assert_eq!(merge_out.status.code(), Some(1));
    let merge_json: Value = serde_json::from_slice(&merge_out.stdout).unwrap();
    let merge_err = merge_json["error"].as_str().unwrap_or("");
    assert!(
        !merge_err.contains("assume-unchanged") && !merge_err.contains("skip-worktree"),
        "merge conflict must not claim hidden index flags: {merge_err}"
    );
    assert!(
        merge_err.contains("Harness requires a clean committed candidate"),
        "expected clean committed candidate advice, got: {merge_err}"
    );
}
