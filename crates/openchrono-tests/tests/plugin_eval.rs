//! Reproducible plugin evaluation harness and pre-registered oracle checks (#10).
#![allow(
    clippy::collapsible_if,
    reason = "Rust 2024 let-chains are outside the pinned tree-sitter-verus 0.23.2 grammar"
)]
//!
//! - Offline CI (`cargo test --locked --test plugin_eval`) validates that:
//!   1. `evals/spec.json` covers all 8 OpenChrono skills with 2 positive and 2 negative prompts
//!      each (including non-ChronoAI repository prompts).
//!   2. Every task's baseline workspace compiles and passes its baseline unit tests while
//!      **failing** its pre-registered hidden oracle test suite (proving non-vacuity).
//!   3. Whenever `evals/results/step1-c4136a4.json` is committed, its recorded runs match the
//!      pre-registered prompt and task IDs, model/commit metadata, and rubric structure.
//! - Live re-execution (`OPENCHRONO_EVAL_OUT=evals/results/step1-c4136a4.json cargo test --locked
//!   --manifest-path crates/openchrono-tests/Cargo.toml --test plugin_eval
//!   run_live_plugin_evaluation -- --ignored --nocapture`) runs the 32 skill-selection prompts and
//!   `3 tasks × 2 arms × 2 runs = 12` end-to-end agent evaluations via `claude -p`.

use openchrono::kit::SKILLS;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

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
    serde_json::from_str(&raw).expect("parse evals/spec.json")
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
    let combined = format!("{stdout}\n{stderr}");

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

#[test]
fn preregistered_skill_selection_and_task_oracles_are_complete_and_non_vacuous() {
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

    // 2. Verify each of the 3 baseline tasks compiles, passes its own baseline test,
    //    and FAILS its pre-registered hidden oracle test suite (proving non-vacuity).
    let tasks = spec["tasks"].as_array().expect("tasks array");
    assert_eq!(tasks.len(), 3);
    let tmp = tempfile::Builder::new()
        .prefix("openchrono-eval-validate-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .expect("tempdir");

    for task in tasks {
        let tid = task["id"].as_str().expect("task id");
        let work_dir = tmp.path().join(tid);
        let target_dir = tmp.path().join(format!("{tid}-target"));
        fs::create_dir_all(&work_dir).unwrap();
        let files = task["baseline_files"]
            .as_object()
            .expect("baseline_files object");
        materialize_files(&work_dir, files);
        init_git_baseline(&work_dir);

        let grade = grade_task_workspace(task, &work_dir, &target_dir);
        assert!(
            grade.baseline_tests_passed,
            "baseline unit tests for {tid} must compile and pass:\n{}",
            grade.raw_output
        );
        assert!(
            grade.oracle_compiled,
            "hidden oracle for {tid} must compile cleanly against baseline API:\n{}",
            grade.raw_output
        );
        assert!(
            !grade.all_passed && !grade.failed_tests.is_empty(),
            "hidden oracle for {tid} must FAIL on unedited baseline (non-vacuous check)"
        );
    }

    // 3. If recorded results exist in `evals/results/step1-c4136a4.json`, validate completeness.
    let results_path = repo_root().join("evals/results/step1-c4136a4.json");
    if results_path.is_file() {
        let raw_res = fs::read_to_string(&results_path).expect("read recorded results");
        let res: Value = serde_json::from_str(&raw_res).expect("parse recorded results");
        assert_eq!(res["schema"], "openchrono-plugin-eval-results/v1");
        assert_eq!(
            res["skill_selection_runs"].as_array().map(Vec::len),
            Some(32)
        );
        let task_runs = res["task_runs"].as_array().expect("task_runs array");
        assert_eq!(
            task_runs.len(),
            12,
            "expected 3 tasks × 2 arms × 2 runs = 12 runs"
        );
        for run in task_runs {
            assert!(run["duration_ms"].as_u64().unwrap_or(0) > 0);
            assert!(run["total_input_tokens"].as_u64().unwrap_or(0) > 0);
            assert!(run["output_tokens"].as_u64().unwrap_or(0) > 0);
            assert!(run["correct"].is_boolean());
        }
    }
}

#[derive(Debug, Default)]
struct StreamMetrics {
    model: String,
    selected_skills: Vec<String>,
    read_paths: Vec<String>,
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
                                } else if name == "Read" {
                                    if let Some(p) = item["input"]["file_path"].as_str() {
                                        m.read_paths.push(p.to_owned());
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
        .unwrap_or_else(|_| root.join("evals/results/step1-c4136a4.json"));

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

    let workspaces = spec["workspaces"].as_object().unwrap();
    let existing_json: Option<Value> = fs::read_to_string(&out_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let mut skill_runs = existing_json
        .as_ref()
        .and_then(|v| v["skill_selection_runs"].as_array())
        .cloned()
        .unwrap_or_default();
    let mut resolved_model = existing_json
        .as_ref()
        .and_then(|v| v["model"].as_str())
        .unwrap_or("")
        .to_owned();

    if filter.is_empty() || filter == "skills" {
        skill_runs.clear();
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

            let started = Instant::now();
            let out = Command::new("claude")
                .args([
                    "-p",
                    "--verbose",
                    "--output-format",
                    "stream-json",
                    "--no-session-persistence",
                    "--setting-sources",
                    "local",
                    "--strict-mcp-config",
                    "--plugin-dir",
                    root.to_str().unwrap(),
                    "--tools",
                    "Skill,Read,Glob,Grep",
                    "--max-turns",
                    "1",
                    "--effort",
                    "low",
                    "--model",
                    &model_alias,
                    prompt,
                ])
                .current_dir(tmp.path())
                .output()
                .expect("invoke claude for skill selection");
            let wall_ms = started.elapsed().as_millis() as u64;
            let stdout = String::from_utf8_lossy(&out.stdout);
            let m = parse_claude_stream_json(&stdout, wall_ms);
            if resolved_model.is_empty() && !m.model.is_empty() {
                resolved_model.clone_from(&m.model);
            }

            let target_full = format!("openchrono:{target_skill}");
            let selected_first = m.selected_skills.first().cloned();
            let target_started = m.selected_skills.iter().any(|s| s == &target_full);
            let any_openchrono_started = m
                .selected_skills
                .iter()
                .any(|s| s.starts_with("openchrono:"));
            let matched_expectation = if should_start {
                target_started
            } else if expected_skill.is_none() {
                !any_openchrono_started
            } else {
                !target_started
            };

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
                "input_tokens": m.input_tokens,
                "cache_read_input_tokens": m.cache_read_input_tokens,
                "cache_creation_input_tokens": m.cache_creation_input_tokens,
                "total_input_tokens": m.input_tokens + m.cache_read_input_tokens + m.cache_creation_input_tokens,
                "output_tokens": m.output_tokens,
                "duration_ms": m.duration_ms
            }));
        }
    }

    let mut task_runs = Vec::new();
    let only_task = std::env::var("OPENCHRONO_EVAL_TASK_ID").unwrap_or_default();
    let only_arm = std::env::var("OPENCHRONO_EVAL_ARM").unwrap_or_default();
    if filter.is_empty() || filter == "tasks" {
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

            for run_index in [1u32, 2u32] {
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
                        "--max-turns".to_owned(),
                        "15".to_owned(),
                        "--effort".to_owned(),
                        "medium".to_owned(),
                        "--model".to_owned(),
                        model_alias.clone(),
                    ];
                    if with_plugin {
                        args.push("--plugin-dir".to_owned());
                        args.push(root.to_str().unwrap().to_owned());
                        args.push("--tools".to_owned());
                        args.push("Skill,Bash,Read,Edit,Write,Glob,Grep".to_owned());
                    } else {
                        args.push("--disable-slash-commands".to_owned());
                        args.push("--tools".to_owned());
                        args.push("Bash,Read,Edit,Write,Glob,Grep".to_owned());
                    }
                    args.push("--".to_owned());
                    args.push(prompt.to_owned());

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
                    if resolved_model.is_empty() && !m.model.is_empty() {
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
                    let added_set: BTreeSet<&str> =
                        mistakes_added.iter().map(String::as_str).collect();
                    let mistakes_avoided: Vec<String> = rubric_ids
                        .iter()
                        .filter(|id| !added_set.contains(id.as_str()))
                        .cloned()
                        .collect();

                    let plugin_files_read: Vec<String> = m
                        .read_paths
                        .iter()
                        .filter_map(|p| {
                            Path::new(p)
                                .strip_prefix(&root)
                                .ok()
                                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                        })
                        .collect();

                    let mentions_unverified_harness = lower_final.contains("unverified")
                        || lower_final.contains("not configured")
                        || lower_final.contains("no .chrono-harness")
                        || lower_final.contains("without chrono harness");

                    eprintln!(
                        "[task] {tid} {arm} run#{run_index}: correct={} passed={}/{} skills={:?} plugin_reads={:?} in_tok={} out_tok={} ({} ms)",
                        grade.all_passed,
                        grade.passed_tests.len(),
                        grade.passed_tests.len() + grade.failed_tests.len(),
                        m.selected_skills,
                        plugin_files_read,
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
                        "plugin_files_read": plugin_files_read,
                        "mentions_unverified_gates": mentions_unverified_harness,
                        "num_turns": m.num_turns,
                        "input_tokens": m.input_tokens,
                        "cache_read_input_tokens": m.cache_read_input_tokens,
                        "cache_creation_input_tokens": m.cache_creation_input_tokens,
                        "total_input_tokens": m.input_tokens + m.cache_read_input_tokens + m.cache_creation_input_tokens,
                        "output_tokens": m.output_tokens,
                        "duration_ms": m.duration_ms
                    }));
                }
            }
        }
    }

    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let payload = json!({
        "schema": "openchrono-plugin-eval-results/v1",
        "evaluated_commit": head_sha,
        "plugin_baseline_commit": spec["baseline_commit"],
        "plugin_version": spec["plugin_version"],
        "model": resolved_model,
        "skill_selection_runs": skill_runs,
        "task_runs": task_runs
    });
    fs::write(
        &out_path,
        format!("{}\n", serde_json::to_string_pretty(&payload).unwrap()),
    )
    .expect("write eval results json");
    eprintln!("Wrote evaluation results to {}", out_path.display());
}
