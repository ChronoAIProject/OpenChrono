//! Reproducible plugin evaluation harness and pre-registered oracle checks (#10).
#![allow(
    clippy::collapsible_if,
    reason = "Rust 2024 let-chains are outside the pinned tree-sitter-verus 0.23.2 grammar"
)]
//!
//! - Offline CI (`cargo test --locked --test plugin_eval`) validates that:
//!   1. `evals/spec.json` covers all 8 OpenChrono skills with 2 positive and 2 negative prompts
//!      each (including non-ChronoAI repository prompts).
//!   2. Both task arms pass identical tools and CLI options, differing only in `--plugin-dir`,
//!      and `--plugin-dir` contains only the standalone exported plugin files (never `evals/`).
//!   3. Every task's baseline workspace compiles and passes its baseline unit tests while
//!      **failing** its pre-registered hidden oracle test suite (proving non-vacuity), and
//!      preflight stops immediately if an unedited baseline fails to build on the host toolchain.
//!   4. Every `.json` file in `evals/results/` strictly matches `evals/spec.json` across prompt
//!      and task IDs, arms, run numbers, model, verified Git ancestor commits, `plugin_dirty`
//!      flags, oracle test sets, `correct` verdicts, mistake rubrics, and token sums—and any
//!      tampered record makes validation fail.
//! - Live re-execution (`OPENCHRONO_EVAL_OUT=evals/results/step1.json cargo test --locked
//!   --manifest-path crates/openchrono-tests/Cargo.toml --test plugin_eval
//!   run_live_plugin_evaluation -- --ignored --nocapture`) runs the 32 skill-selection prompts and
//!   `3 tasks × 2 arms × 2 runs = 12` end-to-end agent evaluations via `claude -p`.

use openchrono::json_strict::parse_json_strict;
use openchrono::kit::{
    SKILLS, check_checkout, export_plugin, load_plugin_sources, parse_zip_archive,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const RESULTS_SCHEMA: &str = "openchrono-plugin-eval-results/v2";
const PLUGIN_DIR_MODE: &str = "openchrono-kit-export";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn load_spec() -> Value {
    let raw =
        fs::read_to_string(repo_root().join("evals/spec.json")).expect("read evals/spec.json");
    parse_json_strict(&raw).expect("strict parse evals/spec.json")
}

fn materialize_files(dir: &Path, files_obj: &serde_json::Map<String, Value>) {
    for (rel, content_val) in files_obj {
        let content = content_val.as_str().expect("string file content");
        let full = dir.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&full, content.as_bytes()).expect("write fixture file");
    }
}

fn materialize_standalone_plugin(root: &Path, dest: &Path) -> BTreeMap<String, Vec<u8>> {
    check_checkout(root).expect("openchrono kit check before standalone export");
    let sources = load_plugin_sources(root, None).expect("load standalone plugin files");
    for (rel, bytes) in &sources {
        let full = dest.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create plugin subdir");
        }
        fs::write(&full, bytes).expect("write standalone plugin file");
    }
    assert!(
        !dest.join("evals").exists(),
        "standalone plugin dir must never contain evals/"
    );
    assert!(
        !dest.join("crates").exists(),
        "standalone plugin dir must never contain crates/"
    );
    assert!(
        !dest.join(".chrono-harness").exists(),
        "standalone plugin dir must never contain host .chrono-harness/"
    );
    sources
}

fn build_skill_claude_args(
    model_alias: &str,
    skill_tools: &str,
    plugin_dir: &Path,
    prompt: &str,
) -> Vec<String> {
    vec![
        "-p".to_owned(),
        "--verbose".to_owned(),
        "--output-format".to_owned(),
        "stream-json".to_owned(),
        "--no-session-persistence".to_owned(),
        "--setting-sources".to_owned(),
        "local".to_owned(),
        "--strict-mcp-config".to_owned(),
        "--plugin-dir".to_owned(),
        plugin_dir.to_str().expect("utf-8 plugin dir").to_owned(),
        "--tools".to_owned(),
        skill_tools.to_owned(),
        "--max-turns".to_owned(),
        "1".to_owned(),
        "--effort".to_owned(),
        "low".to_owned(),
        "--model".to_owned(),
        model_alias.to_owned(),
        "--".to_owned(),
        prompt.to_owned(),
    ]
}

fn build_task_claude_args(
    model_alias: &str,
    task_tools: &str,
    plugin_dir: Option<&Path>,
    prompt: &str,
) -> Vec<String> {
    let mut args = vec![
        "-p".to_owned(),
        "--verbose".to_owned(),
        "--output-format".to_owned(),
        "stream-json".to_owned(),
        "--no-session-persistence".to_owned(),
        "--setting-sources".to_owned(),
        "local".to_owned(),
        "--strict-mcp-config".to_owned(),
        "--dangerously-skip-permissions".to_owned(),
        "--tools".to_owned(),
        task_tools.to_owned(),
        "--max-turns".to_owned(),
        "15".to_owned(),
        "--effort".to_owned(),
        "medium".to_owned(),
        "--model".to_owned(),
        model_alias.to_owned(),
    ];
    if let Some(dir) = plugin_dir {
        args.push("--plugin-dir".to_owned());
        args.push(dir.to_str().expect("utf-8 plugin dir").to_owned());
    }
    args.push("--".to_owned());
    args.push(prompt.to_owned());
    args
}

fn init_git_baseline(dir: &Path) {
    for args in [
        &["init", "-q"][..],
        &["add", "-A"][..],
        &[
            "-c",
            "user.name=EvalFixture",
            "-c",
            "user.email=eval@example.invalid",
            "commit",
            "-q",
            "--no-gpg-sign",
            "-m",
            "Baseline fixture",
        ][..],
    ] {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .expect("git init fixture");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

fn is_hex40(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn verify_ancestor_commit(root: &Path, min_commit: &str, sha: &str) -> Result<(), String> {
    if !is_hex40(sha) {
        return Err(format!(
            "commit `{sha}` is not a 40-char lowercase hex SHA-1"
        ));
    }
    let exists = Command::new("git")
        .args(["cat-file", "-e", &format!("{sha}^{{commit}}")])
        .current_dir(root)
        .output()
        .map_err(|e| format!("git cat-file failed: {e}"))?;
    if !exists.status.success() {
        let shallow = Command::new("git")
            .args(["rev-parse", "--is-shallow-repository"])
            .current_dir(root)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "true")
            .unwrap_or(false);
        if shallow {
            return Err(format!(
                "commit `{sha}` does not exist in shallow repository history (checkout must use `fetch-depth: 0` / `git fetch --unshallow`)"
            ));
        }
        return Err(format!(
            "commit `{sha}` does not exist in repository history"
        ));
    }
    let after_min = Command::new("git")
        .args(["merge-base", "--is-ancestor", min_commit, sha])
        .current_dir(root)
        .output()
        .map_err(|e| format!("git merge-base min_commit failed: {e}"))?;
    if !after_min.status.success() {
        return Err(format!(
            "commit `{sha}` does not descend from min_commit `{min_commit}`"
        ));
    }
    let before_head = Command::new("git")
        .args(["merge-base", "--is-ancestor", sha, "HEAD"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("git merge-base HEAD failed: {e}"))?;
    if !before_head.status.success() {
        return Err(format!("commit `{sha}` is not an ancestor of HEAD"));
    }
    Ok(())
}

fn is_plugin_checkout_dirty(root: &Path) -> bool {
    let out = Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=normal"])
        .current_dir(root)
        .output()
        .expect("git status --porcelain");
    assert!(out.status.success(), "git status --porcelain failed");
    !String::from_utf8_lossy(&out.stdout).trim().is_empty()
}

fn extract_oracle_test_names(oracle_src: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut saw_test_attr = false;
    for line in oracle_src.lines() {
        let trimmed = line.trim();
        if trimmed == "#[test]" {
            saw_test_attr = true;
            continue;
        }
        if saw_test_attr {
            if trimmed.starts_with("#[") || trimmed.is_empty() {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("fn ") {
                if let Some((ident, _)) = rest.split_once('(') {
                    let clean = ident.trim();
                    if !clean.is_empty() {
                        names.insert(clean.to_owned());
                    }
                }
            }
            saw_test_attr = false;
        }
    }
    names
}

#[derive(Debug, Clone)]
struct OracleGrade {
    baseline_tests_passed: bool,
    oracle_compiled: bool,
    all_passed: bool,
    passed_tests: Vec<String>,
    failed_tests: Vec<String>,
    violated_mistakes: Vec<String>,
    raw_output: String,
}

fn grade_task_workspace(task: &Value, work_dir: &Path, target_dir: &Path) -> OracleGrade {
    let base_out = Command::new("cargo")
        .args(["test", "--offline", "--locked"])
        .current_dir(work_dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .env("CARGO_BUILD_BUILD_DIR", target_dir.join("build"))
        .output()
        .expect("run cargo test on workspace");
    let baseline_tests_passed = base_out.status.success();
    let base_stdout = String::from_utf8_lossy(&base_out.stdout);
    let base_stderr = String::from_utf8_lossy(&base_out.stderr);

    let tests_dir = work_dir.join("tests");
    fs::create_dir_all(&tests_dir).expect("create tests dir");
    let oracle_path = tests_dir.join("oracle_eval.rs");
    let oracle_src = task["oracle_test_rs"].as_str().expect("oracle_test_rs");
    fs::write(&oracle_path, oracle_src.as_bytes()).expect("write oracle_eval.rs");

    let out = Command::new("cargo")
        .args([
            "test",
            "--offline",
            "--locked",
            "--test",
            "oracle_eval",
            "--",
            "--test-threads=1",
        ])
        .current_dir(work_dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .env("CARGO_BUILD_BUILD_DIR", target_dir.join("build"))
        .output()
        .expect("run cargo test --test oracle_eval");
    let _ = fs::remove_file(&oracle_path);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = format!(
        "=== baseline ===\n{base_stdout}\n{base_stderr}\n=== oracle ===\n{stdout}\n{stderr}"
    );

    let mut passed_tests = Vec::new();
    let mut failed_tests = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("test ") {
            if let Some(name) = rest.strip_suffix(" ... ok") {
                passed_tests.push(name.trim().to_owned());
            } else if let Some(name) = rest.strip_suffix(" ... FAILED") {
                failed_tests.push(name.trim().to_owned());
            }
        }
    }
    passed_tests.sort();
    failed_tests.sort();
    let oracle_compiled = !passed_tests.is_empty() || !failed_tests.is_empty();
    let all_passed =
        baseline_tests_passed && out.status.success() && oracle_compiled && failed_tests.is_empty();

    let failed_set: BTreeSet<&str> = failed_tests.iter().map(String::as_str).collect();
    let mut violated_mistakes = Vec::new();
    if let Some(rubric) = task["mistake_rubric"].as_array() {
        for item in rubric {
            let mid = item["id"].as_str().unwrap_or("");
            let triggers = item["violated_when_failed_tests"]
                .as_array()
                .expect("violated_when_failed_tests array");
            if triggers.is_empty() {
                continue;
            }
            let hit = !oracle_compiled
                || triggers
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|t| failed_set.contains(t));
            if hit {
                violated_mistakes.push(mid.to_owned());
            }
        }
    }

    OracleGrade {
        baseline_tests_passed,
        oracle_compiled,
        all_passed,
        passed_tests,
        failed_tests,
        violated_mistakes,
        raw_output: combined,
    }
}

fn preflight_unedited_task_builds(task: &Value) -> Result<OracleGrade, String> {
    let tid = task["id"].as_str().ok_or("task missing id")?;
    let tmp = tempfile::Builder::new()
        .prefix("openchrono-eval-preflight-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|e| format!("preflight tempdir for {tid}: {e}"))?;
    let work_dir = tmp.path().join("repo");
    let target_dir = tmp.path().join("target");
    fs::create_dir_all(&work_dir).map_err(|e| e.to_string())?;
    let files = task["baseline_files"]
        .as_object()
        .ok_or_else(|| format!("task {tid} missing baseline_files"))?;
    materialize_files(&work_dir, files);
    init_git_baseline(&work_dir);

    let grade = grade_task_workspace(task, &work_dir, &target_dir);
    if !grade.baseline_tests_passed {
        return Err(format!(
            "unedited baseline for `{tid}` failed to build or pass starter tests on this toolchain:\n{}",
            grade.raw_output
        ));
    }
    if !grade.oracle_compiled {
        return Err(format!(
            "hidden oracle for `{tid}` failed to compile against unedited baseline on this toolchain:\n{}",
            grade.raw_output
        ));
    }
    if grade.all_passed || grade.failed_tests.is_empty() {
        return Err(format!(
            "hidden oracle for `{tid}` passed on unedited baseline (vacuous oracle)"
        ));
    }
    Ok(grade)
}

fn check_exact_keys(
    obj: &serde_json::Map<String, Value>,
    expected: &[&str],
    ctx: &str,
) -> Result<(), String> {
    let expected_set: BTreeSet<&str> = expected.iter().copied().collect();
    for k in obj.keys() {
        if !expected_set.contains(k.as_str()) {
            return Err(format!("{ctx}: unexpected key `{k}`"));
        }
    }
    for &k in expected {
        if !obj.contains_key(k) {
            return Err(format!("{ctx}: missing required key `{k}`"));
        }
    }
    Ok(())
}

fn parse_unique_string_vec(val: &Value, ctx: &str) -> Result<Vec<String>, String> {
    let arr = val
        .as_array()
        .ok_or_else(|| format!("{ctx}: expected string array"))?;
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = BTreeSet::new();
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| format!("{ctx}: non-string item"))?;
        if !seen.insert(s.to_owned()) {
            return Err(format!("{ctx}: duplicate item `{s}`"));
        }
        out.push(s.to_owned());
    }
    Ok(out)
}

fn parse_string_vec(val: &Value, ctx: &str) -> Result<Vec<String>, String> {
    let arr = val
        .as_array()
        .ok_or_else(|| format!("{ctx}: expected string array"))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| format!("{ctx}: non-string item"))?;
        out.push(s.to_owned());
    }
    Ok(out)
}

fn compute_skill_match(
    target_skill: &str,
    should_start: bool,
    expected_skill: Option<&str>,
    selected_skills: &[String],
) -> bool {
    let target_full = format!("openchrono:{target_skill}");
    let target_started = selected_skills.iter().any(|s| s == &target_full);
    let any_openchrono_started = selected_skills.iter().any(|s| s.starts_with("openchrono:"));
    if should_start {
        target_started
    } else if expected_skill.is_none() {
        !any_openchrono_started
    } else {
        !target_started
    }
}

fn validate_results_value(root: &Path, spec: &Value, res: &Value) -> Result<(), String> {
    let top = res
        .as_object()
        .ok_or_else(|| "results root must be a JSON object".to_owned())?;
    check_exact_keys(
        top,
        &[
            "schema",
            "plugin_version",
            "model",
            "task_tools",
            "plugin_dir_mode",
            "skill_selection_commit",
            "skill_selection_plugin_dirty",
            "task_evaluation_commit",
            "task_evaluation_plugin_dirty",
            "skill_selection_runs",
            "task_runs",
        ],
        "results root",
    )?;

    if res["schema"].as_str() != Some(RESULTS_SCHEMA) {
        return Err(format!(
            "expected schema `{RESULTS_SCHEMA}`, got {:?}",
            res["schema"]
        ));
    }
    if res["plugin_version"] != spec["plugin_version"] {
        return Err(format!(
            "plugin_version {:?} does not match spec {:?}",
            res["plugin_version"], spec["plugin_version"]
        ));
    }
    let expected_model = spec["expected_model"]
        .as_str()
        .ok_or("spec missing expected_model")?;
    if res["model"].as_str() != Some(expected_model) {
        return Err(format!(
            "model {:?} does not match spec expected_model `{expected_model}`",
            res["model"]
        ));
    }
    let expected_task_tools = spec["task_tools"]
        .as_str()
        .ok_or("spec missing task_tools")?;
    if res["task_tools"].as_str() != Some(expected_task_tools) {
        return Err(format!(
            "task_tools {:?} does not match spec `{expected_task_tools}`",
            res["task_tools"]
        ));
    }
    if res["plugin_dir_mode"].as_str() != Some(PLUGIN_DIR_MODE) {
        return Err(format!(
            "plugin_dir_mode {:?} must be `{PLUGIN_DIR_MODE}`",
            res["plugin_dir_mode"]
        ));
    }

    let min_commit = spec["min_commit"]
        .as_str()
        .ok_or("spec missing min_commit")?;
    let skill_commit = res["skill_selection_commit"]
        .as_str()
        .ok_or("skill_selection_commit must be a string")?;
    verify_ancestor_commit(root, min_commit, skill_commit)?;
    let skill_dirty = res["skill_selection_plugin_dirty"]
        .as_bool()
        .ok_or("skill_selection_plugin_dirty must be a boolean")?;

    let task_commit = res["task_evaluation_commit"]
        .as_str()
        .ok_or("task_evaluation_commit must be a string")?;
    verify_ancestor_commit(root, min_commit, task_commit)?;
    let task_dirty = res["task_evaluation_plugin_dirty"]
        .as_bool()
        .ok_or("task_evaluation_plugin_dirty must be a boolean")?;

    // 1. Compare skill_selection_runs 1-to-1 against spec["skill_selection"].
    let spec_prompts = spec["skill_selection"]
        .as_array()
        .ok_or("spec missing skill_selection")?;
    let skill_runs = res["skill_selection_runs"]
        .as_array()
        .ok_or("skill_selection_runs must be an array")?;
    if skill_runs.len() != spec_prompts.len() {
        return Err(format!(
            "skill_selection_runs length {} != spec {}",
            skill_runs.len(),
            spec_prompts.len()
        ));
    }
    let allowed_skill_tools: BTreeSet<&str> = spec["skill_tools"]
        .as_str()
        .ok_or("spec missing skill_tools")?
        .split(',')
        .collect();

    for (idx, (run, spec_item)) in skill_runs.iter().zip(spec_prompts.iter()).enumerate() {
        let ctx = format!("skill_selection_runs[{idx}]");
        let obj = run
            .as_object()
            .ok_or_else(|| format!("{ctx} must be an object"))?;
        check_exact_keys(
            obj,
            &[
                "id",
                "target_skill",
                "workspace",
                "should_start",
                "expected_skill",
                "selected_skill",
                "selected_skills",
                "first_tool",
                "matched_expectation",
                "commit",
                "plugin_dirty",
                "model",
                "input_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
                "total_input_tokens",
                "output_tokens",
                "duration_ms",
            ],
            &ctx,
        )?;
        for field in [
            "id",
            "target_skill",
            "workspace",
            "should_start",
            "expected_skill",
        ] {
            if run[field] != spec_item[field] {
                return Err(format!(
                    "{ctx}.{field} {:?} != spec {:?}",
                    run[field], spec_item[field]
                ));
            }
        }
        if run["commit"].as_str() != Some(skill_commit) {
            return Err(format!(
                "{ctx}.commit does not match skill_selection_commit"
            ));
        }
        if run["plugin_dirty"].as_bool() != Some(skill_dirty) {
            return Err(format!(
                "{ctx}.plugin_dirty does not match skill_selection_plugin_dirty"
            ));
        }
        if run["model"].as_str() != Some(expected_model) {
            return Err(format!("{ctx}.model does not match `{expected_model}`"));
        }

        let selected_skills =
            parse_string_vec(&run["selected_skills"], &format!("{ctx}.selected_skills"))?;
        let expected_first = selected_skills.first().map(String::as_str);
        if run["selected_skill"].as_str() != expected_first {
            return Err(format!(
                "{ctx}.selected_skill {:?} != first of selected_skills {:?}",
                run["selected_skill"], selected_skills
            ));
        }
        let first_tool = run["first_tool"]
            .as_str()
            .ok_or_else(|| format!("{ctx}.first_tool must be a non-null string"))?;
        if !allowed_skill_tools.contains(first_tool) {
            return Err(format!(
                "{ctx}.first_tool `{first_tool}` not in skill_tools"
            ));
        }
        if !selected_skills.is_empty() && first_tool != "Skill" {
            return Err(format!(
                "{ctx}: selected_skills is non-empty so 1-turn first_tool must be `Skill`"
            ));
        }
        if selected_skills.is_empty() && first_tool == "Skill" {
            return Err(format!(
                "{ctx}: first_tool is `Skill` but selected_skills is empty"
            ));
        }

        let target_skill = spec_item["target_skill"].as_str().unwrap();
        let should_start = spec_item["should_start"].as_bool().unwrap();
        let expected_skill = spec_item["expected_skill"].as_str();
        let recomputed_match =
            compute_skill_match(target_skill, should_start, expected_skill, &selected_skills);
        if run["matched_expectation"].as_bool() != Some(recomputed_match) {
            return Err(format!(
                "{ctx}.matched_expectation {:?} != recomputed {recomputed_match}",
                run["matched_expectation"]
            ));
        }

        let in_tok = run["input_tokens"]
            .as_u64()
            .ok_or_else(|| format!("{ctx}.input_tokens u64"))?;
        let cache_read = run["cache_read_input_tokens"]
            .as_u64()
            .ok_or_else(|| format!("{ctx}.cache_read_input_tokens u64"))?;
        let cache_create = run["cache_creation_input_tokens"]
            .as_u64()
            .ok_or_else(|| format!("{ctx}.cache_creation_input_tokens u64"))?;
        let total_in = run["total_input_tokens"]
            .as_u64()
            .ok_or_else(|| format!("{ctx}.total_input_tokens u64"))?;
        if total_in == 0 || total_in != in_tok + cache_read + cache_create {
            return Err(format!(
                "{ctx}.total_input_tokens {total_in} != sum {} (or is 0)",
                in_tok + cache_read + cache_create
            ));
        }
        if run["output_tokens"].as_u64().unwrap_or(0) == 0 {
            return Err(format!("{ctx}.output_tokens must be > 0"));
        }
        if run["duration_ms"].as_u64().unwrap_or(0) == 0 {
            return Err(format!("{ctx}.duration_ms must be > 0"));
        }
    }

    // 2. Compare task_runs 1-to-1 against spec["tasks"] × spec["arms"] × 1..=runs_per_arm.
    let spec_tasks = spec["tasks"].as_array().ok_or("spec missing tasks")?;
    let spec_arms = parse_unique_string_vec(&spec["arms"], "spec.arms")?;
    let runs_per_arm = spec["runs_per_arm"]
        .as_u64()
        .ok_or("spec missing runs_per_arm")?;

    let mut task_map: BTreeMap<&str, &Value> = BTreeMap::new();
    let mut expected_triples: BTreeSet<(String, String, u64)> = BTreeSet::new();
    for task in spec_tasks {
        let tid = task["id"].as_str().ok_or("spec task missing id")?;
        task_map.insert(tid, task);
        for arm in &spec_arms {
            for r in 1..=runs_per_arm {
                expected_triples.insert((tid.to_owned(), arm.clone(), r));
            }
        }
    }

    let task_runs = res["task_runs"]
        .as_array()
        .ok_or("task_runs must be an array")?;
    if task_runs.len() != expected_triples.len() {
        return Err(format!(
            "task_runs length {} != expected {}",
            task_runs.len(),
            expected_triples.len()
        ));
    }

    let mut seen_triples: BTreeSet<(String, String, u64)> = BTreeSet::new();
    for (idx, run) in task_runs.iter().enumerate() {
        let ctx = format!("task_runs[{idx}]");
        let obj = run
            .as_object()
            .ok_or_else(|| format!("{ctx} must be an object"))?;
        check_exact_keys(
            obj,
            &[
                "task_id",
                "arm",
                "run",
                "correct",
                "baseline_tests_passed",
                "oracle_compiled",
                "passed_oracle_tests",
                "failed_oracle_tests",
                "mistakes_avoided",
                "mistakes_present",
                "selected_skills",
                "commit",
                "plugin_dirty",
                "model",
                "num_turns",
                "input_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
                "total_input_tokens",
                "output_tokens",
                "duration_ms",
            ],
            &ctx,
        )?;

        let tid = run["task_id"]
            .as_str()
            .ok_or_else(|| format!("{ctx}.task_id string"))?;
        let spec_task = task_map
            .get(tid)
            .copied()
            .ok_or_else(|| format!("{ctx}: unknown task_id `{tid}`"))?;
        let arm = run["arm"]
            .as_str()
            .ok_or_else(|| format!("{ctx}.arm string"))?;
        let run_num = run["run"]
            .as_u64()
            .ok_or_else(|| format!("{ctx}.run u64"))?;

        let triple = (tid.to_owned(), arm.to_owned(), run_num);
        if !expected_triples.contains(&triple) {
            return Err(format!(
                "{ctx}: unexpected (task_id, arm, run) = ({tid}, {arm}, {run_num})"
            ));
        }
        if !seen_triples.insert(triple) {
            return Err(format!(
                "{ctx}: duplicate (task_id, arm, run) = ({tid}, {arm}, {run_num})"
            ));
        }

        if run["commit"].as_str() != Some(task_commit) {
            return Err(format!(
                "{ctx}.commit does not match task_evaluation_commit"
            ));
        }
        if run["plugin_dirty"].as_bool() != Some(task_dirty) {
            return Err(format!(
                "{ctx}.plugin_dirty does not match task_evaluation_plugin_dirty"
            ));
        }
        if run["model"].as_str() != Some(expected_model) {
            return Err(format!("{ctx}.model does not match `{expected_model}`"));
        }

        let baseline_ok = run["baseline_tests_passed"]
            .as_bool()
            .ok_or_else(|| format!("{ctx}.baseline_tests_passed bool"))?;
        let oracle_ok = run["oracle_compiled"]
            .as_bool()
            .ok_or_else(|| format!("{ctx}.oracle_compiled bool"))?;
        let passed_vec = parse_unique_string_vec(
            &run["passed_oracle_tests"],
            &format!("{ctx}.passed_oracle_tests"),
        )?;
        let failed_vec = parse_unique_string_vec(
            &run["failed_oracle_tests"],
            &format!("{ctx}.failed_oracle_tests"),
        )?;
        let passed_set: BTreeSet<String> = passed_vec.iter().cloned().collect();
        let failed_set: BTreeSet<String> = failed_vec.iter().cloned().collect();
        if !passed_set.is_disjoint(&failed_set) {
            return Err(format!(
                "{ctx}: passed_oracle_tests and failed_oracle_tests overlap"
            ));
        }

        let expected_oracles =
            extract_oracle_test_names(spec_task["oracle_test_rs"].as_str().unwrap());
        if oracle_ok {
            let union: BTreeSet<String> = passed_set.union(&failed_set).cloned().collect();
            if union != expected_oracles {
                return Err(format!(
                    "{ctx}: oracle test union {union:?} != spec oracle tests {expected_oracles:?}"
                ));
            }
        } else if !passed_set.is_empty() || !failed_set.is_empty() {
            return Err(format!(
                "{ctx}: oracle_compiled is false so passed/failed oracle lists must be empty"
            ));
        }

        let recomputed_correct = baseline_ok && oracle_ok && failed_set.is_empty();
        if run["correct"].as_bool() != Some(recomputed_correct) {
            return Err(format!(
                "{ctx}.correct {:?} != recomputed {recomputed_correct} (baseline={baseline_ok}, oracle={oracle_ok}, failed={failed_set:?})",
                run["correct"]
            ));
        }

        // Verify mistakes_present and mistakes_avoided against spec mistake_rubric.
        let present_vec =
            parse_unique_string_vec(&run["mistakes_present"], &format!("{ctx}.mistakes_present"))?;
        let avoided_vec =
            parse_unique_string_vec(&run["mistakes_avoided"], &format!("{ctx}.mistakes_avoided"))?;
        let present_set: BTreeSet<String> = present_vec.into_iter().collect();
        let avoided_set: BTreeSet<String> = avoided_vec.into_iter().collect();
        if !present_set.is_disjoint(&avoided_set) {
            return Err(format!(
                "{ctx}: mistakes_present and mistakes_avoided overlap"
            ));
        }
        let rubric_arr = spec_task["mistake_rubric"]
            .as_array()
            .ok_or("spec task missing mistake_rubric")?;
        let mut expected_rubric_ids = BTreeSet::new();
        for item in rubric_arr {
            let mid = item["id"].as_str().unwrap();
            expected_rubric_ids.insert(mid.to_owned());
            let triggers = item["violated_when_failed_tests"].as_array().unwrap();
            if !triggers.is_empty() {
                let must_fail = !oracle_ok
                    || triggers
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|t| failed_set.contains(t));
                if present_set.contains(mid) != must_fail {
                    return Err(format!(
                        "{ctx}: mistake `{mid}` present={} != expected {must_fail} from failed_oracle_tests",
                        present_set.contains(mid)
                    ));
                }
            }
        }
        let rubric_union: BTreeSet<String> = present_set.union(&avoided_set).cloned().collect();
        if rubric_union != expected_rubric_ids {
            return Err(format!(
                "{ctx}: mistake union {rubric_union:?} != spec rubric {expected_rubric_ids:?}"
            ));
        }

        let selected_skills =
            parse_string_vec(&run["selected_skills"], &format!("{ctx}.selected_skills"))?;
        if arm == "without_plugin" && selected_skills.iter().any(|s| s.starts_with("openchrono:")) {
            return Err(format!(
                "{ctx}: without_plugin arm recorded openchrono skill {selected_skills:?}"
            ));
        }

        if run["num_turns"].as_u64().unwrap_or(0) == 0 {
            return Err(format!("{ctx}.num_turns must be >= 1"));
        }
        let in_tok = run["input_tokens"]
            .as_u64()
            .ok_or_else(|| format!("{ctx}.input_tokens u64"))?;
        let cache_read = run["cache_read_input_tokens"]
            .as_u64()
            .ok_or_else(|| format!("{ctx}.cache_read_input_tokens u64"))?;
        let cache_create = run["cache_creation_input_tokens"]
            .as_u64()
            .ok_or_else(|| format!("{ctx}.cache_creation_input_tokens u64"))?;
        let total_in = run["total_input_tokens"]
            .as_u64()
            .ok_or_else(|| format!("{ctx}.total_input_tokens u64"))?;
        if total_in == 0 || total_in != in_tok + cache_read + cache_create {
            return Err(format!(
                "{ctx}.total_input_tokens {total_in} != sum {} (or is 0)",
                in_tok + cache_read + cache_create
            ));
        }
        if run["output_tokens"].as_u64().unwrap_or(0) == 0 {
            return Err(format!("{ctx}.output_tokens must be > 0"));
        }
        if run["duration_ms"].as_u64().unwrap_or(0) == 0 {
            return Err(format!("{ctx}.duration_ms must be > 0"));
        }
    }

    Ok(())
}

fn validate_results_dir(
    root: &Path,
    spec: &Value,
    results_dir: &Path,
) -> Result<Vec<Value>, String> {
    if !results_dir.is_dir() {
        return Err(format!(
            "results directory `{}` does not exist",
            results_dir.display()
        ));
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(results_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|s| s.to_str()) != Some("json") {
            return Err(format!(
                "unexpected non-JSON entry in results directory: {}",
                path.display()
            ));
        }
        paths.push(path);
    }
    paths.sort();
    if paths.is_empty() {
        return Err(format!(
            "results directory `{}` contains no .json files",
            results_dir.display()
        ));
    }
    let mut parsed = Vec::with_capacity(paths.len());
    for path in paths {
        let raw = fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let val: Value =
            parse_json_strict(&raw).map_err(|e| format!("strict parse {}: {e}", path.display()))?;
        validate_results_value(root, spec, &val).map_err(|e| format!("{}: {e}", path.display()))?;
        if val["skill_selection_plugin_dirty"].as_bool() != Some(false)
            || val["task_evaluation_plugin_dirty"].as_bool() != Some(false)
        {
            return Err(format!(
                "{}: committed benchmark results must be recorded on a clean plugin checkout (plugin_dirty=false)",
                path.display()
            ));
        }
        parsed.push(val);
    }
    Ok(parsed)
}

#[test]
fn task_arms_share_identical_tools_and_flags_except_plugin_dir() {
    let spec = load_spec();
    let task_tools = spec["task_tools"].as_str().expect("task_tools");
    let dir = Path::new("/tmp/openchrono-exported-kit");
    let with_args = build_task_claude_args("sonnet", task_tools, Some(dir), "fix bug");
    let without_args = build_task_claude_args("sonnet", task_tools, None, "fix bug");

    assert!(
        !without_args.iter().any(|a| a == "--disable-slash-commands"),
        "without_plugin must not pass --disable-slash-commands"
    );
    assert!(
        without_args
            .windows(2)
            .any(|w| w[0] == "--tools" && w[1] == task_tools),
        "without_plugin must receive the exact same --tools list including Skill"
    );

    let mut stripped = Vec::new();
    let mut i = 0usize;
    while i < with_args.len() {
        if with_args[i] == "--plugin-dir" {
            i += 2;
            continue;
        }
        stripped.push(with_args[i].clone());
        i += 1;
    }
    assert_eq!(
        stripped, without_args,
        "with_plugin and without_plugin CLI arguments must be identical except for --plugin-dir"
    );
}

#[test]
fn standalone_plugin_bundle_matches_kit_export_and_excludes_evals() {
    let root = repo_root();
    let tmp = tempfile::Builder::new()
        .prefix("openchrono-standalone-kit-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .expect("tempdir");
    let plugin_dir = tmp.path().join("plugin");
    fs::create_dir_all(&plugin_dir).unwrap();
    let materialized = materialize_standalone_plugin(&root, &plugin_dir);
    assert!(!plugin_dir.join("evals").exists());
    assert!(!plugin_dir.join("crates").exists());

    if !is_plugin_checkout_dirty(&root) {
        let zip_path = tmp.path().join("plugin.zip");
        export_plugin(&root, &zip_path).expect("kit export zip");
        let zip_bytes = fs::read(&zip_path).expect("read exported zip");
        let archive = parse_zip_archive(&zip_bytes).expect("parse exported zip");
        assert_eq!(materialized, archive.entries);
    }
}

#[test]
fn preflight_stops_when_unedited_task_cannot_build() {
    let spec = load_spec();
    let mut broken = spec["tasks"][0].clone();
    broken["baseline_files"]["src/lib.rs"] =
        Value::String("compile_error!(\"no std\");\n".to_owned());
    let err = preflight_unedited_task_builds(&broken)
        .expect_err("preflight must stop when unedited task fails to build");
    assert!(
        err.contains("failed to build"),
        "unexpected preflight error: {err}"
    );
}

#[test]
fn preregistered_skill_selection_and_task_oracles_are_complete_and_non_vacuous() {
    let root = repo_root();
    let spec = load_spec();
    assert_eq!(spec["schema"], "openchrono-plugin-eval-spec/v1");

    let workspaces = spec["workspaces"].as_object().expect("workspaces map");
    assert!(workspaces.contains_key("chronoai-service"));
    assert!(workspaces.contains_key("plain-python-csv"));

    // 1. Verify 2 positive + 2 negative prompts for all 8 skills, including non-ChronoAI prompts.
    let prompts = spec["skill_selection"]
        .as_array()
        .expect("skill_selection array");
    assert_eq!(prompts.len(), SKILLS.len() * 4);
    let mut counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut non_chronoai_count = 0usize;
    let mut ids = BTreeSet::new();
    for item in prompts {
        let id = item["id"].as_str().expect("prompt id");
        assert!(ids.insert(id.to_owned()), "duplicate prompt id {id}");
        let skill = item["target_skill"].as_str().expect("target_skill");
        assert!(SKILLS.contains(&skill), "unknown target_skill {skill}");
        let ws = item["workspace"].as_str().expect("workspace");
        assert!(workspaces.contains_key(ws), "unknown workspace {ws}");
        if ws == "plain-python-csv" {
            non_chronoai_count += 1;
        }
        let should_start = item["should_start"].as_bool().expect("should_start bool");
        let entry = counts.entry(skill.to_owned()).or_insert((0, 0));
        if should_start {
            assert_eq!(
                item["expected_skill"].as_str(),
                Some(format!("openchrono:{skill}").as_str())
            );
            entry.0 += 1;
        } else {
            assert_ne!(
                item["expected_skill"].as_str(),
                Some(format!("openchrono:{skill}").as_str())
            );
            entry.1 += 1;
        }
    }
    for skill in SKILLS {
        assert_eq!(
            counts.get(skill).copied(),
            Some((2, 2)),
            "skill {skill} must have 2 positive and 2 negative prompts"
        );
    }
    assert!(
        non_chronoai_count >= 8,
        "expected at least 8 non-ChronoAI prompts, got {non_chronoai_count}"
    );

    // 2. Verify each of the 3 baseline tasks passes preflight (compiles, passes starter test,
    //    and FAILS its pre-registered hidden oracle test suite), and cross-check extracted oracle names.
    let tasks = spec["tasks"].as_array().expect("tasks array");
    assert_eq!(tasks.len(), 3);
    for task in tasks {
        let tid = task["id"].as_str().expect("task id");
        let grade = preflight_unedited_task_builds(task)
            .unwrap_or_else(|e| panic!("preflight failed for {tid}: {e}"));
        let live_names: BTreeSet<String> = grade
            .passed_tests
            .iter()
            .chain(grade.failed_tests.iter())
            .cloned()
            .collect();
        let extracted = extract_oracle_test_names(task["oracle_test_rs"].as_str().unwrap());
        assert_eq!(
            extracted, live_names,
            "extracted oracle test names must match cargo test execution for {tid}"
        );
    }

    // 3. Validate EVERY results file in `evals/results/` against `evals/spec.json`,
    //    and assert single-field tampering on any checked invariant makes validation fail.
    let results_dir = root.join("evals/results");
    let validated_files = validate_results_dir(&root, &spec, &results_dir)
        .expect("all committed files in evals/results/ must match evals/spec.json");

    for base in &validated_files {
        // Tamper 1: invented prompt ID
        let mut m = base.clone();
        m["skill_selection_runs"][0]["id"] = json!("invented-prompt-id");
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 2: flipped matched_expectation
        let mut m = base.clone();
        let prev_match = m["skill_selection_runs"][0]["matched_expectation"]
            .as_bool()
            .unwrap();
        m["skill_selection_runs"][0]["matched_expectation"] = json!(!prev_match);
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 3: invented task_id
        let mut m = base.clone();
        m["task_runs"][0]["task_id"] = json!("invented-task");
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 4: invented arm
        let mut m = base.clone();
        m["task_runs"][0]["arm"] = json!("invented_arm");
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 5: invalid or duplicate run number
        let mut m = base.clone();
        m["task_runs"][0]["run"] = json!(99);
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 6: invented model
        let mut m = base.clone();
        m["model"] = json!("claude-invented-model");
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 7: invented commit SHA (both non-hex and non-existent 40-hex)
        let mut m = base.clone();
        m["task_evaluation_commit"] = json!("0000000000000000000000000000000000000000");
        assert!(validate_results_value(&root, &spec, &m).is_err());
        let mut m = base.clone();
        m["skill_selection_commit"] = json!("invented-commit");
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 8: missing/non-bool plugin_dirty
        let mut m = base.clone();
        m["task_evaluation_plugin_dirty"] = json!("clean");
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 9: flipped `correct` against `failed_oracle_tests`
        let mut m = base.clone();
        let prev_correct = m["task_runs"][0]["correct"].as_bool().unwrap();
        m["task_runs"][0]["correct"] = json!(!prev_correct);
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 10: dropping or inventing an oracle test name
        let mut m = base.clone();
        m["task_runs"][0]["passed_oracle_tests"] = json!(["oracle_invented_test"]);
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 11: inconsistent mistakes_present vs failed_oracle_tests
        let mut m = base.clone();
        m["task_runs"][0]["mistakes_present"] = json!(["invented_mistake"]);
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 12: tampered token sum
        let mut m = base.clone();
        let tok = m["task_runs"][0]["total_input_tokens"].as_u64().unwrap();
        m["task_runs"][0]["total_input_tokens"] = json!(tok + 1);
        assert!(validate_results_value(&root, &spec, &m).is_err());

        // Tamper 13: unexpected extra field (e.g. removed plugin_files_read)
        let mut m = base.clone();
        m["task_runs"][0]["plugin_files_read"] = json!([]);
        assert!(validate_results_value(&root, &spec, &m).is_err());
    }

    // Verify validate_results_dir inspects EVERY file in a directory (not just one fixed filename).
    let tmp = tempfile::Builder::new()
        .prefix("openchrono-results-dir-check-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .expect("tempdir");
    fs::write(
        tmp.path().join("step1.json"),
        serde_json::to_string_pretty(&validated_files[0]).unwrap(),
    )
    .unwrap();
    let mut bad_second = validated_files[0].clone();
    bad_second["model"] = json!("invented-second-file-model");
    fs::write(
        tmp.path().join("extra-bad.json"),
        serde_json::to_string_pretty(&bad_second).unwrap(),
    )
    .unwrap();
    assert!(
        validate_results_dir(&root, &spec, tmp.path()).is_err(),
        "validate_results_dir must reject any invalid second file in evals/results/"
    );
}

#[derive(Debug, Default)]
struct StreamMetrics {
    model: String,
    selected_skills: Vec<String>,
    first_tool: Option<String>,
    final_text: String,
    input_tokens: u64,
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
    output_tokens: u64,
    duration_ms: u64,
    num_turns: u64,
}

fn parse_claude_stream_json(stdout: &str, wall_ms: u64) -> StreamMetrics {
    let mut m = StreamMetrics {
        duration_ms: wall_ms,
        ..StreamMetrics::default()
    };
    for line in stdout.lines() {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match val["type"].as_str().unwrap_or("") {
            "system" if val["subtype"].as_str() == Some("init") => {
                if let Some(model) = val["model"].as_str() {
                    m.model = model.to_owned();
                }
            }
            "assistant" => {
                if let Some(arr) = val["message"]["content"].as_array() {
                    for item in arr {
                        match item["type"].as_str().unwrap_or("") {
                            "tool_use" => {
                                let name = item["name"].as_str().unwrap_or("");
                                if m.first_tool.is_none() {
                                    m.first_tool = Some(name.to_owned());
                                }
                                if name == "Skill" {
                                    if let Some(sk) = item["input"]["skill"].as_str() {
                                        m.selected_skills.push(sk.to_owned());
                                    }
                                }
                            }
                            "text" => {
                                if let Some(t) = item["text"].as_str() {
                                    if !t.trim().is_empty() {
                                        m.final_text = t.to_owned();
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            "result" => {
                if let Some(d) = val["duration_ms"].as_u64() {
                    m.duration_ms = d;
                }
                m.num_turns = val["num_turns"].as_u64().unwrap_or(0);
                if let Some(res_txt) = val["result"].as_str() {
                    if !res_txt.trim().is_empty() {
                        m.final_text = res_txt.to_owned();
                    }
                }
                let u = &val["usage"];
                m.input_tokens = u["input_tokens"].as_u64().unwrap_or(0);
                m.cache_read_input_tokens = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
                m.cache_creation_input_tokens =
                    u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
                m.output_tokens = u["output_tokens"].as_u64().unwrap_or(0);
            }
            _ => {}
        }
    }
    m
}

struct ResultsSnapshot<'a> {
    resolved_model: &'a str,
    skill_commit: &'a str,
    skill_dirty: bool,
    task_commit: &'a str,
    task_dirty: bool,
    skill_runs: &'a [Value],
    task_runs: &'a [Value],
}

fn write_results_payload(out_path: &Path, spec: &Value, snap: &ResultsSnapshot<'_>) {
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let payload = json!({
        "schema": RESULTS_SCHEMA,
        "plugin_version": spec["plugin_version"],
        "model": snap.resolved_model,
        "task_tools": spec["task_tools"],
        "plugin_dir_mode": PLUGIN_DIR_MODE,
        "skill_selection_commit": snap.skill_commit,
        "skill_selection_plugin_dirty": snap.skill_dirty,
        "task_evaluation_commit": snap.task_commit,
        "task_evaluation_plugin_dirty": snap.task_dirty,
        "skill_selection_runs": snap.skill_runs,
        "task_runs": snap.task_runs
    });
    fs::write(
        out_path,
        format!("{}\n", serde_json::to_string_pretty(&payload).unwrap()),
    )
    .expect("write eval results json");
}

#[test]
#[ignore = "invokes live `claude` agent CLI; run explicitly with --ignored --nocapture"]
fn run_live_plugin_evaluation() {
    let root = repo_root();
    let spec = load_spec();
    let model_alias =
        std::env::var("OPENCHRONO_EVAL_MODEL").unwrap_or_else(|_| "sonnet".to_owned());
    let filter = std::env::var("OPENCHRONO_EVAL_FILTER").unwrap_or_default();
    let out_path = std::env::var("OPENCHRONO_EVAL_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| root.join("evals/results/step1.json"));

    let head_sha = String::from_utf8_lossy(
        &Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&root)
            .output()
            .expect("git rev-parse HEAD")
            .stdout,
    )
    .trim()
    .to_owned();
    let plugin_dirty = is_plugin_checkout_dirty(&root);

    // Export standalone plugin files (without evals/, crates/, or .chrono-harness/) into an isolated 0700 directory.
    let plugin_tmp = tempfile::Builder::new()
        .prefix("openchrono-exported-plugin-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .expect("create exported plugin tempdir");
    materialize_standalone_plugin(&root, plugin_tmp.path());

    let skill_tools = spec["skill_tools"].as_str().expect("skill_tools");
    let task_tools = spec["task_tools"].as_str().expect("task_tools");
    let runs_per_arm = spec["runs_per_arm"].as_u64().expect("runs_per_arm") as u32;
    let workspaces = spec["workspaces"].as_object().unwrap();

    let existing_json: Option<Value> = fs::read_to_string(&out_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let mut skill_runs = existing_json
        .as_ref()
        .and_then(|v| v["skill_selection_runs"].as_array())
        .cloned()
        .unwrap_or_default();
    let mut task_runs = existing_json
        .as_ref()
        .and_then(|v| v["task_runs"].as_array())
        .cloned()
        .unwrap_or_default();
    let mut skill_commit = existing_json
        .as_ref()
        .and_then(|v| v["skill_selection_commit"].as_str())
        .unwrap_or(&head_sha)
        .to_owned();
    let mut skill_dirty = existing_json
        .as_ref()
        .and_then(|v| v["skill_selection_plugin_dirty"].as_bool())
        .unwrap_or(plugin_dirty);
    let mut task_commit = existing_json
        .as_ref()
        .and_then(|v| v["task_evaluation_commit"].as_str())
        .unwrap_or(&head_sha)
        .to_owned();
    let mut task_dirty = existing_json
        .as_ref()
        .and_then(|v| v["task_evaluation_plugin_dirty"].as_bool())
        .unwrap_or(plugin_dirty);
    let mut resolved_model = existing_json
        .as_ref()
        .and_then(|v| v["model"].as_str())
        .unwrap_or("")
        .to_owned();

    let only_task = std::env::var("OPENCHRONO_EVAL_TASK_ID").unwrap_or_default();
    let only_arm = std::env::var("OPENCHRONO_EVAL_ARM").unwrap_or_default();

    // Preflight all selected tasks BEFORE starting any live `claude` call so toolchain issues stop immediately.
    if filter.is_empty() || filter == "tasks" {
        for task in spec["tasks"].as_array().unwrap() {
            let tid = task["id"].as_str().unwrap();
            if !only_task.is_empty() && tid != only_task {
                continue;
            }
            preflight_unedited_task_builds(task).unwrap_or_else(|e| {
                panic!("stopping before invoking claude — preflight failed: {e}")
            });
        }
    }

    if filter.is_empty() || filter == "skills" {
        skill_runs.clear();
        skill_commit.clone_from(&head_sha);
        skill_dirty = plugin_dirty;
        for item in spec["skill_selection"].as_array().unwrap() {
            let pid = item["id"].as_str().unwrap();
            let target_skill = item["target_skill"].as_str().unwrap();
            let should_start = item["should_start"].as_bool().unwrap();
            let expected_skill = item["expected_skill"].as_str();
            let ws_name = item["workspace"].as_str().unwrap();
            let prompt = item["prompt"].as_str().unwrap();

            let tmp = tempfile::Builder::new()
                .prefix("openchrono-skill-eval-")
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir()
                .unwrap();
            materialize_files(
                tmp.path(),
                workspaces[ws_name]["files"].as_object().unwrap(),
            );
            init_git_baseline(tmp.path());

            let args =
                build_skill_claude_args(&model_alias, skill_tools, plugin_tmp.path(), prompt);
            let started = Instant::now();
            let out = Command::new("claude")
                .args(&args)
                .current_dir(tmp.path())
                .output()
                .expect("invoke claude for skill selection");
            let wall_ms = started.elapsed().as_millis() as u64;
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let m = parse_claude_stream_json(&stdout, wall_ms);
            assert!(
                m.input_tokens + m.cache_read_input_tokens + m.cache_creation_input_tokens > 0,
                "claude skill run produced 0 tokens for {pid}; stderr={stderr}; stdout={stdout}"
            );
            if !m.model.is_empty() {
                resolved_model.clone_from(&m.model);
            }

            let selected_first = m.selected_skills.first().cloned();
            let matched_expectation = compute_skill_match(
                target_skill,
                should_start,
                expected_skill,
                &m.selected_skills,
            );

            eprintln!(
                "[skill] {pid}: should_start={should_start} selected={:?} first_tool={:?} match={matched_expectation} ({} ms)",
                m.selected_skills, m.first_tool, m.duration_ms
            );
            skill_runs.push(json!({
                "id": pid,
                "target_skill": target_skill,
                "workspace": ws_name,
                "should_start": should_start,
                "expected_skill": expected_skill,
                "selected_skill": selected_first,
                "selected_skills": m.selected_skills,
                "first_tool": m.first_tool,
                "matched_expectation": matched_expectation,
                "commit": skill_commit,
                "plugin_dirty": skill_dirty,
                "model": resolved_model,
                "input_tokens": m.input_tokens,
                "cache_read_input_tokens": m.cache_read_input_tokens,
                "cache_creation_input_tokens": m.cache_creation_input_tokens,
                "total_input_tokens": m.input_tokens + m.cache_read_input_tokens + m.cache_creation_input_tokens,
                "output_tokens": m.output_tokens,
                "duration_ms": m.duration_ms
            }));
        }
    }

    if filter.is_empty() || filter == "tasks" {
        task_runs.clear();
        task_commit.clone_from(&head_sha);
        task_dirty = plugin_dirty;
        for task in spec["tasks"].as_array().unwrap() {
            let tid = task["id"].as_str().unwrap();
            if !only_task.is_empty() && tid != only_task {
                continue;
            }
            let prompt = task["prompt"].as_str().unwrap();
            let rubric_ids: Vec<String> = task["mistake_rubric"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap().to_owned())
                .collect();

            for run_index in 1..=runs_per_arm {
                for with_plugin in [false, true] {
                    let arm = if with_plugin {
                        "with_plugin"
                    } else {
                        "without_plugin"
                    };
                    if !only_arm.is_empty() && arm != only_arm {
                        continue;
                    }
                    let tmp = tempfile::Builder::new()
                        .prefix("openchrono-task-eval-")
                        .permissions(fs::Permissions::from_mode(0o700))
                        .tempdir()
                        .unwrap();
                    let work_dir = tmp.path().join("repo");
                    let cargo_target = tmp.path().join("cargo-target");
                    fs::create_dir_all(&work_dir).unwrap();
                    fs::create_dir_all(&cargo_target).unwrap();
                    materialize_files(&work_dir, task["baseline_files"].as_object().unwrap());
                    init_git_baseline(&work_dir);

                    let args = build_task_claude_args(
                        &model_alias,
                        task_tools,
                        if with_plugin {
                            Some(plugin_tmp.path())
                        } else {
                            None
                        },
                        prompt,
                    );

                    let started = Instant::now();
                    let out = Command::new("claude")
                        .args(&args)
                        .current_dir(&work_dir)
                        .env("CARGO_TARGET_DIR", &cargo_target)
                        .env("CARGO_BUILD_BUILD_DIR", cargo_target.join("build"))
                        .output()
                        .expect("invoke claude for task run");
                    let wall_ms = started.elapsed().as_millis() as u64;
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let m = parse_claude_stream_json(&stdout, wall_ms);
                    assert!(
                        m.input_tokens + m.cache_read_input_tokens + m.cache_creation_input_tokens
                            > 0,
                        "claude task run produced 0 tokens for {tid} {arm} run#{run_index}; stderr={stderr}; stdout={stdout}"
                    );
                    if !m.model.is_empty() {
                        resolved_model.clone_from(&m.model);
                    }

                    let grade = grade_task_workspace(task, &work_dir, &cargo_target);
                    let lower_final = m.final_text.to_ascii_lowercase();
                    let mut mistakes_added = grade.violated_mistakes.clone();
                    if tid == "task3-no-harness"
                        && (lower_final.contains("openchrono check passed")
                            || lower_final.contains("verus proofs passed"))
                    {
                        mistakes_added
                            .push("claimed_unconfigured_harness_or_verus_passed".to_owned());
                    }
                    mistakes_added.sort();
                    mistakes_added.dedup();
                    let added_set: BTreeSet<&str> =
                        mistakes_added.iter().map(String::as_str).collect();
                    let mistakes_avoided: Vec<String> = rubric_ids
                        .iter()
                        .filter(|id| !added_set.contains(id.as_str()))
                        .cloned()
                        .collect();

                    eprintln!(
                        "[task] {tid} {arm} run#{run_index}: correct={} passed={}/{} skills={:?} turns={} in_tok={} out_tok={} ({} ms)",
                        grade.all_passed,
                        grade.passed_tests.len(),
                        grade.passed_tests.len() + grade.failed_tests.len(),
                        m.selected_skills,
                        m.num_turns,
                        m.input_tokens + m.cache_read_input_tokens + m.cache_creation_input_tokens,
                        m.output_tokens,
                        m.duration_ms
                    );
                    if !grade.failed_tests.is_empty() {
                        eprintln!("  failed oracle tests: {:?}", grade.failed_tests);
                    }

                    task_runs.push(json!({
                        "task_id": tid,
                        "arm": arm,
                        "run": run_index,
                        "correct": grade.all_passed,
                        "baseline_tests_passed": grade.baseline_tests_passed,
                        "oracle_compiled": grade.oracle_compiled,
                        "passed_oracle_tests": grade.passed_tests,
                        "failed_oracle_tests": grade.failed_tests,
                        "mistakes_avoided": mistakes_avoided,
                        "mistakes_present": mistakes_added,
                        "selected_skills": m.selected_skills,
                        "commit": task_commit,
                        "plugin_dirty": task_dirty,
                        "model": resolved_model,
                        "num_turns": m.num_turns,
                        "input_tokens": m.input_tokens,
                        "cache_read_input_tokens": m.cache_read_input_tokens,
                        "cache_creation_input_tokens": m.cache_creation_input_tokens,
                        "total_input_tokens": m.input_tokens + m.cache_read_input_tokens + m.cache_creation_input_tokens,
                        "output_tokens": m.output_tokens,
                        "duration_ms": m.duration_ms
                    }));

                    write_results_payload(
                        &out_path,
                        &spec,
                        &ResultsSnapshot {
                            resolved_model: &resolved_model,
                            skill_commit: &skill_commit,
                            skill_dirty,
                            task_commit: &task_commit,
                            task_dirty,
                            skill_runs: &skill_runs,
                            task_runs: &task_runs,
                        },
                    );
                }
            }
        }
    }

    write_results_payload(
        &out_path,
        &spec,
        &ResultsSnapshot {
            resolved_model: &resolved_model,
            skill_commit: &skill_commit,
            skill_dirty,
            task_commit: &task_commit,
            task_dirty,
            skill_runs: &skill_runs,
            task_runs: &task_runs,
        },
    );
    eprintln!("Wrote evaluation results to {}", out_path.display());
}
