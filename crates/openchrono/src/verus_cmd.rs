//! Direct supplemental Verus proof runner (`openchrono verus`).
//!
//! Inspects `.chrono-harness/projects.json` and `.chrono-harness/FILEMAP.json` without
//! evaluating shell strings, verifies `--no-cheating` and `--no-external-by-default`,
//! writes compiler artifacts into a `0700` private temporary directory with exact
//! `<op_name>.{json,stderr,exit,summary,rlib}` filenames, and checks pinned
//! Verus version/commit outputs.

use crate::json_strict::parse_json_strict;
use crate::process_runner::run_bounded_process;
use crate::verified_paths::{is_valid_relative_path, is_valid_safe_id};
use crate::verified_receipts::{is_git_commit_oid, is_verus_run_verified};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str =
    "Usage: openchrono verus <--list | --all | --operation NAME | --source FILE.rs>";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerusPin {
    pub version: String,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredVerusOp {
    pub name: String,
    pub source: String,
    pub threads: String,
    pub pin: VerusPin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerusMode {
    Help,
    List,
    All,
    Operation(String),
    Source(String),
}

// verus-boundary 12b6763aee4b73e3b483f41d6d6d5f58cffb4dc840dfd6e2afb9817e54b49321 mechanical: parses `openchrono verus` CLI flags and rejects ambiguous or dash-prefixed source arguments.
pub fn parse_verus_args(args: &[String]) -> Result<VerusMode, String> {
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        return Ok(VerusMode::Help);
    }
    match (args.len(), args.first().map(String::as_str)) {
        (1, Some("--list")) => Ok(VerusMode::List),
        (1, Some("--all")) => Ok(VerusMode::All),
        (2, Some("--operation")) => Ok(VerusMode::Operation(args[1].clone())),
        (2, Some("--source")) => {
            let target = &args[1];
            if target.starts_with('-') {
                return Err("Use ./ for a source name starting with a dash".to_owned());
            }
            if !target.ends_with(".rs") {
                return Err(USAGE.to_owned());
            }
            Ok(VerusMode::Source(target.clone()))
        }
        _ => Err(USAGE.to_owned()),
    }
}

// verus-boundary 5d93ff50264f17d9a0a6750c8ceb0a2a03bddf2bd195c9b954300f17c1d66209 Validates `.chrono-harness/projects.json` and `.chrono-harness/FILEMAP.json` direct Verus library recipes via verified_paths::is_valid_safe_id, verified_paths::is_valid_relative_path and verified_receipts::is_git_commit_oid.
pub fn load_verus_registry(root: &Path) -> Result<Vec<RegisteredVerusOp>, String> {
    let projects_path = root.join(".chrono-harness/projects.json");
    let filemap_path = root.join(".chrono-harness/FILEMAP.json");
    if !projects_path.is_file() || !filemap_path.is_file() {
        return Err(
            "Run from a project with a Chrono Harness registry, or use --source FILE.rs".to_owned(),
        );
    }
    let bad = || "Inspect the project registration and run its supported procedure".to_owned();
    let projects_txt = fs::read_to_string(&projects_path).map_err(|_| bad())?;
    let filemap_txt = fs::read_to_string(&filemap_path).map_err(|_| bad())?;
    let projects_val: Value = parse_json_strict(&projects_txt).map_err(|_| bad())?;
    let filemap_val: Value = parse_json_strict(&filemap_txt).map_err(|_| bad())?;

    let projects_arr = projects_val
        .get("projects")
        .and_then(Value::as_array)
        .ok_or_else(bad)?;
    let plans_obj = filemap_val
        .get("execution_plans")
        .and_then(Value::as_object)
        .ok_or_else(bad)?;
    let files_arr = filemap_val
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(bad)?;

    let mut filemap_roots: BTreeSet<(String, String)> = BTreeSet::new();
    for f in files_arr {
        if let Some(roots_arr) = f
            .get("verification")
            .and_then(Value::as_object)
            .and_then(|v| v.get("roots"))
            .and_then(Value::as_array)
        {
            for r in roots_arr {
                let op = r.get("operation").and_then(Value::as_str).ok_or_else(bad)?;
                let p = r.get("path").and_then(Value::as_str).ok_or_else(bad)?;
                filemap_roots.insert((op.to_owned(), p.to_owned()));
            }
        }
    }

    let mut all_op_names: Vec<String> = Vec::new();
    let mut direct_actions: Vec<(String, Value)> = Vec::new();
    for proj in projects_arr {
        let proj_id = proj.get("id").and_then(Value::as_str).ok_or_else(bad)?;
        let test_proj = proj
            .get("test_project")
            .and_then(Value::as_str)
            .unwrap_or(proj_id);
        let plan_key = format!("test:{test_proj}");
        let actions_val = proj.get("actions").ok_or_else(bad)?;
        let action_items: Vec<&Value> = if let Some(obj) = actions_val.as_object() {
            obj.values().collect()
        } else if let Some(arr) = actions_val.as_array() {
            arr.iter().collect()
        } else {
            return Err(bad());
        };
        for act in action_items {
            if let Some(op_name) = act.get("operation").and_then(Value::as_str) {
                all_op_names.push(op_name.to_owned());
            }
            if act.get("tool").and_then(Value::as_str) == Some("verus") {
                direct_actions.push((plan_key.clone(), act.clone()));
            }
        }
    }

    if direct_actions.is_empty() {
        return Err(bad());
    }

    let mut direct_roots: BTreeSet<(String, String)> = BTreeSet::new();
    let mut ops = Vec::with_capacity(direct_actions.len());

    for (plan_key, act) in direct_actions {
        let name = act
            .get("operation")
            .and_then(Value::as_str)
            .ok_or_else(bad)?;
        let Some(suffix) = name.strip_prefix("verify.") else {
            return Err(bad());
        };
        if !is_valid_safe_id(suffix) {
            return Err(bad());
        }
        if all_op_names.iter().filter(|n| n.as_str() == name).count() != 1 {
            return Err(bad());
        }
        let in_plan = plans_obj
            .get(&plan_key)
            .and_then(|p| p.get("operations"))
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(name)));
        if !in_plan {
            return Err(bad());
        }

        let argv_arr = act.get("argv").and_then(Value::as_array).ok_or_else(bad)?;
        if argv_arr.len() != 12 {
            return Err(bad());
        }
        let argv: Vec<&str> = argv_arr
            .iter()
            .map(|v| v.as_str().ok_or_else(bad))
            .collect::<Result<Vec<_>, _>>()?;
        let threads = argv[4];
        let src = argv[8];
        let out = argv[10];

        let threads_ok = !threads.is_empty()
            && !threads.starts_with('0')
            && threads.bytes().all(|b| b.is_ascii_digit());
        let src_chars_ok = src
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'/'));
        if !threads_ok
            || !src.ends_with(".rs")
            || src.starts_with('-')
            || !src_chars_ok
            || !is_valid_relative_path(src, false)
            || !out.ends_with(&format!("/{name}.rlib"))
        {
            return Err(bad());
        }

        let expected_emit = format!("--emit=link={out},dep-info={out}.d");
        let expected_argv = [
            "--crate-type=lib",
            "--no-cheating",
            "--no-external-by-default",
            "--num-threads",
            threads,
            "--output-json",
            "--compile",
            expected_emit.as_str(),
            src,
            "-o",
            out,
            "-Zchecksum-hash-algorithm=sha256",
        ];
        if argv.as_slice() != expected_argv {
            return Err(bad());
        }

        let contract = act
            .get("output_contract")
            .and_then(Value::as_object)
            .ok_or_else(bad)?;
        let version = contract
            .get("version")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(bad)?;
        let commit = contract
            .get("commit")
            .and_then(Value::as_str)
            .ok_or_else(bad)?;
        if commit.len() != 40 || !is_git_commit_oid(commit) {
            return Err(bad());
        }

        if !direct_roots.insert((name.to_owned(), src.to_owned())) {
            return Err(bad());
        }
        ops.push(RegisteredVerusOp {
            name: name.to_owned(),
            source: src.to_owned(),
            threads: threads.to_owned(),
            pin: VerusPin {
                version: version.to_owned(),
                commit: commit.to_owned(),
            },
        });
    }

    if direct_roots != filemap_roots {
        return Err(bad());
    }
    Ok(ops)
}

// verus-boundary 44e2a26d90de8af3832b51e94b13aa9e801f12845e25a2a56765b4aef7d8c0cf Validates one Verus `--output-json` report against optional version/commit pins via verified_receipts::is_verus_run_verified.
pub fn parse_and_verify_verus_json(
    exit_code: i32,
    json_bytes: &[u8],
    op_name: &str,
    source: &str,
    pin: Option<&VerusPin>,
) -> Option<Value> {
    let text = std::str::from_utf8(json_bytes).ok()?;
    let parsed: Value = parse_json_strict(text.trim()).ok()?;
    let verus_obj = parsed.get("verus")?.as_object()?;
    let res_obj = parsed.get("verification-results")?.as_object()?;

    let version = verus_obj
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("");
    let commit = verus_obj
        .get("commit")
        .and_then(Value::as_str)
        .unwrap_or("");
    let pin_ok = match pin {
        None => true,
        Some(p) => p.version == version && p.commit == commit,
    };
    let success = res_obj.get("success") == Some(&Value::Bool(true));
    let errors_zero = res_obj.get("errors").and_then(Value::as_u64) == Some(0);
    let entire_crate = res_obj.get("is-verifying-entire-crate") == Some(&Value::Bool(true));
    let no_err = res_obj.get("encountered-error") == Some(&Value::Bool(false));
    let no_vir_err = res_obj.get("encountered-vir-error") == Some(&Value::Bool(false));
    let verified_u64 = res_obj.get("verified").and_then(Value::as_u64).unwrap_or(0);

    if !is_verus_run_verified(
        exit_code == 0,
        !version.is_empty(),
        !commit.is_empty(),
        pin_ok,
        success,
        errors_zero,
        entire_crate,
        no_err,
        no_vir_err,
        verified_u64 as usize,
    ) {
        return None;
    }

    Some(json!({
        "operation": op_name,
        "source": source,
        "version": version,
        "commit": commit,
        "verified": verified_u64,
        "errors": 0,
    }))
}

// verus-boundary 1754592e7800d64f48e3beba30a63cb63f9322bf28fd5bb689f5e8dec4e0e2a6 mechanical: executes `openchrono verus` in `cwd` using `verus_program`, writing per-operation `<op_name>.{json,stderr,exit,summary}` files into a `0700` private temporary directory and removing temporary `.rlib` and `.rlib.d` outputs.
pub fn run_verus_in_dir(args: &[String], cwd: &Path, verus_program: &str) -> ExitCode {
    let mode = match parse_verus_args(args) {
        Ok(VerusMode::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(m) => m,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };

    enum PlannedRun {
        Source(String),
        Registered(RegisteredVerusOp),
    }

    let planned: Vec<PlannedRun> = match mode {
        VerusMode::Help => unreachable!(),
        VerusMode::Source(src) => {
            if !cwd.join(&src).is_file() {
                eprintln!("Source not found: {src}");
                return ExitCode::from(2);
            }
            vec![PlannedRun::Source(src)]
        }
        VerusMode::List | VerusMode::All | VerusMode::Operation(_) => {
            let registry = match load_verus_registry(cwd) {
                Ok(r) => r,
                Err(msg) => {
                    eprintln!("{msg}");
                    return ExitCode::from(2);
                }
            };
            if matches!(mode, VerusMode::List) {
                for op in &registry {
                    println!("{}\t{}\t{}", op.name, op.source, op.pin.version);
                }
                return ExitCode::SUCCESS;
            }
            let selected: Vec<PlannedRun> = registry
                .into_iter()
                .filter(|op| match &mode {
                    VerusMode::All => true,
                    VerusMode::Operation(target) => &op.name == target,
                    _ => false,
                })
                .map(PlannedRun::Registered)
                .collect();
            if selected.is_empty() {
                eprintln!("Unknown direct Verus operation. Use --list.");
                return ExitCode::from(2);
            }
            for item in &selected {
                if let PlannedRun::Registered(op) = item {
                    if !cwd.join(&op.source).is_file() {
                        eprintln!("Missing proof source: {}", op.source);
                        return ExitCode::from(2);
                    }
                }
            }
            selected
        }
    };

    let verus_probe = run_bounded_process(
        &[verus_program.to_owned(), "--version".to_owned()],
        Some(cwd),
        &[],
        Duration::from_secs(15),
        65536,
        65536,
    );
    if verus_probe.is_err() {
        eprintln!("Run with the project Verus executable on PATH");
        return ExitCode::from(2);
    }

    let stage = match tempfile::Builder::new()
        .prefix("verus-local.")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
    {
        Ok(d) => d.keep(),
        Err(e) => {
            eprintln!("Failed creating local evidence directory: {e}");
            return ExitCode::from(2);
        }
    };
    eprintln!("Local evidence: {}", stage.display());

    let mut count = 0usize;
    let mut failed = 0usize;

    for run_item in &planned {
        let op_name = match run_item {
            PlannedRun::Source(_) => "source".to_owned(),
            PlannedRun::Registered(op) => op.name.clone(),
        };
        let json_path = stage.join(format!("{op_name}.json"));
        let stderr_path = stage.join(format!("{op_name}.stderr"));
        let exit_path = stage.join(format!("{op_name}.exit"));
        let summary_path = stage.join(format!("{op_name}.summary"));
        let rlib_path = stage.join(format!("{op_name}.rlib"));
        let dep_path = stage.join(format!("{op_name}.rlib.d"));
        let rlib_str = rlib_path.to_string_lossy().into_owned();
        let dep_str = dep_path.to_string_lossy().into_owned();

        let (src, pin_opt, argv) = match run_item {
            PlannedRun::Source(s) => (
                s.clone(),
                None,
                vec![
                    verus_program.to_owned(),
                    "--crate-type=lib".to_owned(),
                    "--no-cheating".to_owned(),
                    "--no-external-by-default".to_owned(),
                    "--output-json".to_owned(),
                    "-o".to_owned(),
                    rlib_str,
                    s.clone(),
                ],
            ),
            PlannedRun::Registered(op) => {
                let emit = format!("--emit=link={rlib_str},dep-info={dep_str}");
                (
                    op.source.clone(),
                    Some(&op.pin),
                    vec![
                        verus_program.to_owned(),
                        "--crate-type=lib".to_owned(),
                        "--no-cheating".to_owned(),
                        "--no-external-by-default".to_owned(),
                        "--num-threads".to_owned(),
                        op.threads.clone(),
                        "--output-json".to_owned(),
                        "--compile".to_owned(),
                        emit,
                        op.source.clone(),
                        "-o".to_owned(),
                        rlib_str,
                        "-Zchecksum-hash-algorithm=sha256".to_owned(),
                    ],
                )
            }
        };

        count += 1;
        let proc_out = match run_bounded_process(
            &argv,
            Some(cwd),
            &[],
            Duration::from_secs(600),
            8 * 1024 * 1024,
            8 * 1024 * 1024,
        ) {
            Ok(o) => o,
            Err(e) => {
                failed += 1;
                eprintln!("{op_name}: failed starting verus: {e}");
                continue;
            }
        };
        let rc = if proc_out.timed_out {
            124
        } else {
            proc_out.exit_code.unwrap_or(1)
        };
        let _ = fs::write(&json_path, &proc_out.stdout);
        let _ = fs::write(&stderr_path, &proc_out.stderr);
        let _ = fs::write(&exit_path, format!("{rc}\n"));
        let _ = fs::remove_file(&rlib_path);
        let _ = fs::remove_file(&dep_path);

        if let Some(summary) =
            parse_and_verify_verus_json(rc, &proc_out.stdout, &op_name, &src, pin_opt)
        {
            let compact = serde_json::to_string(&summary).unwrap_or_else(|_| "{}".to_owned());
            let _ = fs::write(&summary_path, format!("{compact}\n"));
            println!("{compact}");
        } else {
            failed += 1;
            eprintln!(
                "{op_name}: proof or evidence check failed (Verus exit {rc}). Inspect {} and {}",
                json_path.display(),
                stderr_path.display()
            );
        }
    }

    eprintln!(
        "Direct Verus runs: {count}, failed: {failed}. Check separate models and caller tests independently."
    );
    if count > 0 && failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

// verus-boundary fa3ddfbc62b6f355d8a2790495ab803c3e1435dab726206e9c50ac5e4f0b6b0f mechanical: resolves the current working directory and dispatches `openchrono verus` using `"verus"` on PATH.
pub fn cli_main(args: &[String]) -> ExitCode {
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Cannot determine working directory: {e}");
            return ExitCode::from(2);
        }
    };
    run_verus_in_dir(args, &cwd, "verus")
}
