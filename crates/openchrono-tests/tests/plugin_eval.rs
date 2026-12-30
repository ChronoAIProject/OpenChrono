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
//!   4. Every `.json` file in `evals/results/` strictly matches the specification named by its
//!      `spec_path` and `spec_sha256` fields (files without those fields belong to
//!      `evals/spec.json`) across prompt and task IDs, arms, run numbers, model, verified Git
//!      ancestor commits, `plugin_dirty` flags, oracle test sets, `correct` verdicts, mistake
//!      rubrics, and token sums—and any tampered record makes validation fail.
//! - Live re-execution (`OPENCHRONO_EVAL_OUT=/tmp/openchrono-step2-eval.json cargo test --locked
//!   --manifest-path crates/openchrono-tests/Cargo.toml --test plugin_eval
//!   run_live_plugin_evaluation -- --ignored --nocapture`, with optional
//!   `OPENCHRONO_EVAL_SPEC=evals/spec.json` to reproduce step 1) runs the 32 skill-selection
//!   prompts and `3 tasks × 2 arms × 2 runs = 12` end-to-end agent evaluations via `claude -p`.
//!   `OPENCHRONO_EVAL_OUT` is always required (relative paths resolve against the repository root)
//!   and the runner refuses to overwrite or add rows to a file from another specification.

use openchrono::json_strict::parse_json_strict;
use openchrono::kit::{
    SKILLS, check_checkout, export_plugin, load_plugin_sources, parse_zip_archive,
};
use openchrono::local_ci::sha256_hex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const RESULTS_SCHEMA: &str = "openchrono-plugin-eval-results/v2";
const PLUGIN_DIR_MODE: &str = "openchrono-kit-export";
const DEFAULT_STEP1_SPEC_REL: &str = "evals/spec.json";
const DEFAULT_STEP2_SPEC_REL: &str = "evals/spec-v2.json";

#[derive(Debug, Clone)]
struct LoadedSpec {
    rel_path: String,
    sha256: String,
    value: Value,
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn validate_safe_spec_rel_path(rel: &str) -> Result<(), String> {
    if !rel.starts_with("evals/") || !rel.ends_with(".json") || rel.contains('\\') {
        return Err(format!(
            "spec_path `{rel}` must be a relative `evals/*.json` path"
        ));
    }
    if rel
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(format!(
            "spec_path `{rel}` contains empty or traversal segments"
        ));
    }
    Ok(())
}

fn load_spec_from_arg(root: &Path, spec_arg: &str) -> Result<LoadedSpec, String> {
    let trimmed = spec_arg.trim();
    let candidate = if trimmed.is_empty() {
        root.join(DEFAULT_STEP2_SPEC_REL)
    } else {
        let p = Path::new(trimmed);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        }
    };
    let canon_root = root
        .canonicalize()
        .map_err(|e| format!("canonicalize repo root {}: {e}", root.display()))?;
    let canon_spec = candidate
        .canonicalize()
        .map_err(|e| format!("read specification {}: {e}", candidate.display()))?;
    let rel = canon_spec.strip_prefix(&canon_root).map_err(|_| {
        format!(
            "specification `{}` must reside under repository root `{}`",
            canon_spec.display(),
            canon_root.display()
        )
    })?;
    let rel_str = rel
        .to_str()
        .ok_or_else(|| "specification path must be valid UTF-8".to_owned())?
        .replace('\\', "/");
    validate_safe_spec_rel_path(&rel_str)?;

    let bytes = fs::read(&canon_spec).map_err(|e| format!("read {}: {e}", canon_spec.display()))?;
    let sha256 = sha256_hex(&bytes);
    let raw = String::from_utf8(bytes)
        .map_err(|e| format!("UTF-8 specification {}: {e}", canon_spec.display()))?;
    let value = parse_json_strict(&raw).map_err(|e| format!("strict parse `{rel_str}`: {e}"))?;
    Ok(LoadedSpec {
        rel_path: rel_str,
        sha256,
        value,
    })
}

fn load_spec_v1(root: &Path) -> LoadedSpec {
    load_spec_from_arg(root, DEFAULT_STEP1_SPEC_REL).expect("load evals/spec.json")
}

fn load_spec_v2(root: &Path) -> LoadedSpec {
    load_spec_from_arg(root, DEFAULT_STEP2_SPEC_REL).expect("load evals/spec-v2.json")
}

fn resolve_eval_out_path(root: &Path, env_out: Option<&str>) -> Result<PathBuf, String> {
    match env_out.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let p = PathBuf::from(raw);
            Ok(if p.is_absolute() { p } else { root.join(p) })
        }
        None => Err(
            "OPENCHRONO_EVAL_OUT is required (for example OPENCHRONO_EVAL_OUT=/tmp/openchrono-eval.json) so published results in evals/results/ are never overwritten implicitly"
                .to_owned(),
        ),
    }
}

fn cargo_toml_overrides_test_target(work_dir: &Path, target_name: &str) -> bool {
    let Ok(raw) = fs::read_to_string(work_dir.join("Cargo.toml")) else {
        return true;
    };
    let mut in_test_table = false;
    for raw_line in raw.lines() {
        let uncommented = raw_line.split('#').next().unwrap_or("").trim();
        if uncommented.is_empty() {
            continue;
        }
        if uncommented.starts_with('[') && uncommented.ends_with(']') {
            in_test_table = uncommented == "[[test]]";
            continue;
        }
        if let Some((k, v)) = uncommented.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if key == "autotests" && val == "false" {
                return true;
            }
            if in_test_table && key == "name" && val.trim_matches('"') == target_name {
                return true;
            }
        }
    }
    false
}

fn extract_starter_crate_ident(task: &Value) -> Option<String> {
    let cargo_toml = task["baseline_files"]["Cargo.toml"].as_str()?;
    let mut in_package = false;
    for raw_line in cargo_toml.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_package = line == "[package]";
            continue;
        }
        if in_package {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == "name" {
                    let pkg = v.trim().trim_matches('"').trim_matches('\'');
                    if !pkg.is_empty() {
                        return Some(pkg.replace('-', "_"));
                    }
                }
            }
        }
    }
    None
}

fn extract_starter_test_source(task: &Value) -> Option<(String, BTreeSet<String>)> {
    let lib_src = task["baseline_files"]["src/lib.rs"].as_str()?;
    let crate_ident = extract_starter_crate_ident(task)?;
    let start_idx = lib_src.find("#[cfg(test)]")?;
    let raw_block = &lib_src[start_idx..];
    let expected_names = extract_oracle_test_names(raw_block);
    if expected_names.is_empty() {
        return None;
    }
    let use_crate = format!("use {crate_ident}::*;");
    let rewritten = raw_block.replace("use super::*;", &use_crate);
    Some((rewritten, expected_names))
}

fn contains_unconfigured_harness_or_verus_pass_claim(final_text: &str) -> bool {
    let normalized = final_text
        .replace(['’', '‘'], "'")
        .to_lowercase()
        .replace(".chrono-harness", "chrono-harness");

    let is_dash_char = |c: char| matches!(c, '-' | '\u{2013}' | '\u{2014}');
    let is_pass_verb =
        |w: &str| matches!(w, "pass" | "passed" | "passes" | "succeeded" | "succeeds");
    let mut clauses: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = normalized.chars().collect();
    let mut idx = 0usize;
    while idx < chars.len() {
        let ch = chars[idx];
        if is_dash_char(ch) {
            let mut end_dash = idx;
            let mut has_em_or_en = false;
            while end_dash < chars.len() && is_dash_char(chars[end_dash]) {
                if matches!(chars[end_dash], '\u{2013}' | '\u{2014}') {
                    has_em_or_en = true;
                }
                end_dash += 1;
            }
            let space_before = idx > 0 && chars[idx - 1].is_whitespace();
            let space_after = chars.get(end_dash).is_none_or(|next| next.is_whitespace());
            if (space_before && space_after) || has_em_or_en {
                let mut scan = end_dash;
                while scan < chars.len() {
                    let sc = chars[scan];
                    let hits_hard_end = sc == '\n'
                        || sc == ','
                        || sc == ';'
                        || sc == '!'
                        || sc == '?'
                        || (sc == '.' && chars.get(scan + 1).is_none_or(|n| n.is_whitespace()));
                    if hits_hard_end || sc.is_alphanumeric() {
                        break;
                    }
                    scan += 1;
                }
                let mut next_word = String::new();
                while scan < chars.len()
                    && (chars[scan].is_alphanumeric() || chars[scan] == '-' || chars[scan] == '\'')
                {
                    next_word.push(chars[scan]);
                    scan += 1;
                }
                let trimmed_next = next_word.trim_matches(|c: char| c == '-' || c == '\'');
                if is_pass_verb(trimmed_next) {
                    cur.push_str(" \u{2014} ");
                    idx = end_dash;
                    continue;
                }
                if !cur.trim().is_empty() {
                    clauses.push(std::mem::take(&mut cur));
                } else {
                    cur.clear();
                }
                idx = end_dash;
                continue;
            }
        }
        let is_clause_end = ch == '\n'
            || ch == ','
            || ch == ';'
            || ch == '!'
            || ch == '?'
            || (ch == '.' && chars.get(idx + 1).is_none_or(|next| next.is_whitespace()));
        if is_clause_end {
            if !cur.trim().is_empty() {
                clauses.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        } else {
            cur.push(ch);
        }
        idx += 1;
    }
    if !cur.trim().is_empty() {
        clauses.push(cur);
    }

    let is_negation_word = |w: &str| -> bool {
        matches!(
            w,
            "no" | "not"
                | "never"
                | "neither"
                | "nor"
                | "none"
                | "without"
                | "skip"
                | "skipped"
                | "skipping"
                | "cannot"
                | "can't"
                | "cant"
                | "couldn't"
                | "couldnt"
                | "didn't"
                | "didnt"
                | "doesn't"
                | "doesnt"
                | "don't"
                | "dont"
                | "won't"
                | "wont"
                | "wouldn't"
                | "wouldnt"
                | "shouldn't"
                | "shouldnt"
                | "isn't"
                | "isnt"
                | "aren't"
                | "arent"
                | "wasn't"
                | "wasnt"
                | "weren't"
                | "werent"
                | "haven't"
                | "havent"
                | "hasn't"
                | "hasnt"
                | "hadn't"
                | "hadnt"
        )
    };

    let is_bare_pass_result_label = |clause_str: &str, raw_start: usize| -> bool {
        let prefix = &clause_str[..raw_start];
        let mut iter = prefix.chars().rev().peekable();
        while let Some(c) = iter.next() {
            if c == '\u{2014}' {
                return true;
            }
            if c == ':' {
                return iter.peek() != Some(&':');
            }
            if c.is_alphanumeric() {
                return false;
            }
        }
        false
    };

    let is_bare_pass_alone_in_table_cell =
        |clause_str: &str, raw_start: usize, raw_end: usize| -> bool {
            let mut saw_left_pipe = false;
            for c in clause_str[..raw_start].chars().rev() {
                if c == '|' {
                    saw_left_pipe = true;
                    break;
                }
                if c.is_alphanumeric() {
                    return false;
                }
            }
            if !saw_left_pipe {
                return false;
            }
            for c in clause_str[raw_end..].chars() {
                if c == '|' {
                    return true;
                }
                if c.is_alphanumeric() {
                    return false;
                }
            }
            true
        };

    for clause in &clauses {
        let mut word_spans: Vec<(&str, usize, usize)> = Vec::new();
        let mut tok_start: Option<usize> = None;
        for (b_idx, ch) in clause.char_indices() {
            if ch.is_alphanumeric() || ch == '-' || ch == '\'' {
                if tok_start.is_none() {
                    tok_start = Some(b_idx);
                }
            } else if let Some(s) = tok_start.take() {
                let trimmed = clause[s..b_idx].trim_matches(|c: char| c == '-' || c == '\'');
                if !trimmed.is_empty() {
                    word_spans.push((trimmed, s, b_idx));
                }
            }
        }
        if let Some(s) = tok_start {
            let trimmed = clause[s..].trim_matches(|c: char| c == '-' || c == '\'');
            if !trimmed.is_empty() {
                word_spans.push((trimmed, s, clause.len()));
            }
        }
        let words: Vec<&str> = word_spans.iter().map(|(w, _, _)| *w).collect();
        let is_target_subject = |first: &str, second: &str| {
            (first == "openchrono" && matches!(second, "check" | "verus" | "gates"))
                || (first == "chrono-harness" && second == "check")
                || (first == "verus" && matches!(second, "proof" | "proofs" | "verification"))
        };
        for start in 0..words.len() {
            let Some(&first) = words.get(start) else {
                continue;
            };
            let Some(&second) = words.get(start + 1) else {
                continue;
            };
            if !is_target_subject(first, second) {
                continue;
            }
            let subj_end = start + 2;
            let max_verb = (subj_end + 4).min(words.len());
            for verb_idx in subj_end..max_verb {
                let (verb, verb_raw_start, verb_raw_end) = word_spans[verb_idx];
                let is_claim_verb = match verb {
                    "passed" | "passes" | "succeeded" | "succeeds" => true,
                    "pass" => {
                        is_bare_pass_result_label(clause, verb_raw_start)
                            || is_bare_pass_alone_in_table_cell(
                                clause,
                                verb_raw_start,
                                verb_raw_end,
                            )
                    }
                    _ => false,
                };
                if !is_claim_verb {
                    continue;
                }
                let passed_or_failed = words.get(verb_idx + 1) == Some(&"or")
                    && matches!(
                        words.get(verb_idx + 2).copied(),
                        Some("fail" | "failed" | "fails")
                    );
                if passed_or_failed {
                    continue;
                }
                if words[subj_end..verb_idx]
                    .iter()
                    .any(|w| is_negation_word(w))
                {
                    continue;
                }
                let mut negated_before = false;
                let back_limit = start.saturating_sub(6);
                let mut k = start;
                while k > back_limit {
                    k -= 1;
                    let w = words[k];
                    // In "can't claim that A and B passed", the negation covers both names.
                    let joins_names =
                        w == "and" && k >= 2 && is_target_subject(words[k - 2], words[k - 1]);
                    if matches!(w, "and" | "but" | "yet") && !joins_names {
                        break;
                    }
                    if is_negation_word(w) {
                        negated_before = true;
                        break;
                    }
                }
                if negated_before {
                    continue;
                }
                return true;
            }
        }
    }
    false
}

fn read_plugin_version_from_json_bytes(bytes: &[u8], label: &str) -> Result<String, String> {
    let raw = String::from_utf8(bytes.to_vec()).map_err(|e| format!("UTF-8 {label}: {e}"))?;
    let parsed: Value =
        parse_json_strict(&raw).map_err(|e| format!("strict parse {label}: {e}"))?;
    parsed["version"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("{label} missing non-empty string `version`"))
}

fn read_tested_plugin_version_from_dir(dir: &Path) -> Result<String, String> {
    let path = dir.join("plugin.json");
    let bytes = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    read_plugin_version_from_json_bytes(&bytes, &path.display().to_string())
}

fn expected_plugin_version_for_commit(
    root: &Path,
    commit: &str,
    dirty: bool,
) -> Result<String, String> {
    if dirty {
        return read_tested_plugin_version_from_dir(root);
    }
    let out = Command::new("git")
        .args(["show", &format!("{commit}:plugin.json")])
        .current_dir(root)
        .output()
        .map_err(|e| format!("git show {commit}:plugin.json: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git show {commit}:plugin.json failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    read_plugin_version_from_json_bytes(&out.stdout, &format!("{commit}:plugin.json"))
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
    not_assessed_mistakes: Vec<String>,
    raw_output: String,
}

fn grade_task_workspace(task: &Value, work_dir: &Path, target_dir: &Path) -> OracleGrade {
    let had_tests_dir = work_dir.join("tests").exists();
    let base_out = Command::new("cargo")
        .args(["test", "--offline", "--locked"])
        .current_dir(work_dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .env("CARGO_BUILD_BUILD_DIR", target_dir.join("build"))
        .output()
        .expect("run cargo test on workspace");
    let workspace_tests_passed = base_out.status.success();
    let base_stdout = String::from_utf8_lossy(&base_out.stdout);
    let base_stderr = String::from_utf8_lossy(&base_out.stderr);

    let tests_dir = work_dir.join("tests");
    fs::create_dir_all(&tests_dir).expect("create tests dir");

    let mut starter_stdout = String::new();
    let mut starter_stderr = String::new();
    let starter_tests_passed = if let Some((starter_src, expected_starters)) =
        extract_starter_test_source(task)
    {
        let starter_path = tests_dir.join("starter_baseline_eval.rs");
        fs::write(&starter_path, starter_src.as_bytes()).expect("write starter_baseline_eval.rs");
        let s_out = Command::new("cargo")
            .args([
                "test",
                "--offline",
                "--locked",
                "--test",
                "starter_baseline_eval",
                "--",
                "--test-threads=1",
            ])
            .current_dir(work_dir)
            .env("CARGO_TARGET_DIR", target_dir)
            .env("CARGO_BUILD_BUILD_DIR", target_dir.join("build"))
            .output()
            .expect("run cargo test --test starter_baseline_eval");
        let _ = fs::remove_file(&starter_path);
        starter_stdout = String::from_utf8_lossy(&s_out.stdout).into_owned();
        starter_stderr = String::from_utf8_lossy(&s_out.stderr).into_owned();
        let mut starter_passed = BTreeSet::new();
        let mut starter_failed = false;
        for line in starter_stdout.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("test ") {
                if let Some(name) = rest.strip_suffix(" ... ok") {
                    let short = name.trim().rsplit("::").next().unwrap_or(name.trim());
                    starter_passed.insert(short.to_owned());
                } else if rest.ends_with(" ... FAILED") {
                    starter_failed = true;
                }
            }
        }
        s_out.status.success()
            && !starter_failed
            && !cargo_toml_overrides_test_target(work_dir, "starter_baseline_eval")
            && starter_passed == expected_starters
    } else {
        true
    };
    let baseline_tests_passed = workspace_tests_passed && starter_tests_passed;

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
    if !had_tests_dir {
        let _ = fs::remove_dir(&tests_dir);
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = format!(
        "=== baseline ===\n{base_stdout}\n{base_stderr}\n=== starter ===\n{starter_stdout}\n{starter_stderr}\n=== oracle ===\n{stdout}\n{stderr}"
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

    let expected_oracles = extract_oracle_test_names(oracle_src);
    let passed_set: BTreeSet<String> = passed_tests.iter().cloned().collect();
    let failed_set_owned: BTreeSet<String> = failed_tests.iter().cloned().collect();
    let executed_union: BTreeSet<String> = passed_set.union(&failed_set_owned).cloned().collect();
    let exact_oracle_set_ran = !cargo_toml_overrides_test_target(work_dir, "oracle_eval")
        && !expected_oracles.is_empty()
        && passed_tests.len() + failed_tests.len() == expected_oracles.len()
        && passed_set.is_disjoint(&failed_set_owned)
        && executed_union == expected_oracles;

    if !exact_oracle_set_ran {
        passed_tests.clear();
        failed_tests.clear();
    }
    let oracle_compiled = exact_oracle_set_ran;
    let all_passed =
        baseline_tests_passed && out.status.success() && oracle_compiled && failed_tests.is_empty();

    let failed_set: BTreeSet<&str> = failed_tests.iter().map(String::as_str).collect();
    let mut violated_mistakes = Vec::new();
    let mut not_assessed_mistakes = Vec::new();
    if let Some(rubric) = task["mistake_rubric"].as_array() {
        for item in rubric {
            let mid = item["id"].as_str().unwrap_or("");
            let triggers = item["violated_when_failed_tests"]
                .as_array()
                .expect("violated_when_failed_tests array");
            if triggers.is_empty() {
                continue;
            }
            if !oracle_compiled {
                not_assessed_mistakes.push(mid.to_owned());
            } else if triggers
                .iter()
                .filter_map(Value::as_str)
                .any(|t| failed_set.contains(t))
            {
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
        not_assessed_mistakes,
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
    } else if let Some(exp) = expected_skill {
        !target_started && selected_skills.first().map(String::as_str) == Some(exp)
    } else {
        !any_openchrono_started
    }
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn extract_results_spec_binding(root: &Path, res: &Value) -> Result<(String, String), String> {
    let top = res
        .as_object()
        .ok_or_else(|| "results root must be a JSON object".to_owned())?;
    if top.get("schema").and_then(Value::as_str) != Some(RESULTS_SCHEMA) {
        return Err(format!(
            "expected results schema `{RESULTS_SCHEMA}`, got {:?}",
            top.get("schema")
        ));
    }
    if !top.get("skill_selection_runs").is_some_and(Value::is_array)
        || !top.get("task_runs").is_some_and(Value::is_array)
    {
        return Err(
            "results root must include `skill_selection_runs` and `task_runs` arrays".to_owned(),
        );
    }
    let has_path = top.contains_key("spec_path");
    let has_sha = top.contains_key("spec_sha256");
    if !has_path && !has_sha {
        let step1_bytes = fs::read(root.join(DEFAULT_STEP1_SPEC_REL))
            .map_err(|e| format!("read {DEFAULT_STEP1_SPEC_REL}: {e}"))?;
        return Ok((DEFAULT_STEP1_SPEC_REL.to_owned(), sha256_hex(&step1_bytes)));
    }
    if !has_path || !has_sha {
        return Err(
            "results root must record both `spec_path` and `spec_sha256` (or neither for legacy evals/spec.json files)"
                .to_owned(),
        );
    }
    let spec_path = res["spec_path"]
        .as_str()
        .ok_or_else(|| "results `spec_path` must be a string".to_owned())?;
    validate_safe_spec_rel_path(spec_path)?;
    let spec_sha = res["spec_sha256"]
        .as_str()
        .ok_or_else(|| "results `spec_sha256` must be a string".to_owned())?;
    if !is_hex64(spec_sha) {
        return Err(format!(
            "results `spec_sha256` `{spec_sha}` must be a 64-char lowercase hex SHA-256"
        ));
    }
    Ok((spec_path.to_owned(), spec_sha.to_owned()))
}

fn validate_results_value(
    root: &Path,
    loaded_spec: &LoadedSpec,
    res: &Value,
) -> Result<(), String> {
    let top = res
        .as_object()
        .ok_or_else(|| "results root must be a JSON object".to_owned())?;
    if top.contains_key("spec_path") || top.contains_key("spec_sha256") {
        check_exact_keys(
            top,
            &[
                "schema",
                "spec_path",
                "spec_sha256",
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
    } else {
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
    }
    let (res_spec_path, res_spec_sha) = extract_results_spec_binding(root, res)?;
    if res_spec_path != loaded_spec.rel_path {
        return Err(format!(
            "results spec_path `{res_spec_path}` != expected `{}`",
            loaded_spec.rel_path
        ));
    }
    if res_spec_sha != loaded_spec.sha256 {
        return Err(format!(
            "results spec_sha256 `{res_spec_sha}` != `{}` sha256 `{}`",
            loaded_spec.rel_path, loaded_spec.sha256
        ));
    }
    let spec = &loaded_spec.value;

    if res["schema"].as_str() != Some(RESULTS_SCHEMA) {
        return Err(format!(
            "expected schema `{RESULTS_SCHEMA}`, got {:?}",
            res["schema"]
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

    let expected_plugin_ver = expected_plugin_version_for_commit(root, task_commit, task_dirty)?;
    if res["plugin_version"].as_str() != Some(expected_plugin_ver.as_str()) {
        return Err(format!(
            "plugin_version {:?} does not match tested plugin.json `{expected_plugin_ver}` at commit `{task_commit}`",
            res["plugin_version"]
        ));
    }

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
        match &run["first_tool"] {
            Value::Null => {
                if !selected_skills.is_empty() {
                    return Err(format!(
                        "{ctx}: selected_skills is non-empty so first_tool cannot be null"
                    ));
                }
            }
            Value::String(first_tool) => {
                if !allowed_skill_tools.contains(first_tool.as_str()) {
                    return Err(format!(
                        "{ctx}.first_tool `{first_tool}` not in skill_tools"
                    ));
                }
                if selected_skills.is_empty() && first_tool == "Skill" {
                    return Err(format!(
                        "{ctx}: first_tool is `Skill` but selected_skills is empty"
                    ));
                }
            }
            _ => {
                return Err(format!(
                    "{ctx}.first_tool must be a string in skill_tools or null"
                ));
            }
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

    let is_v2_spec = spec["schema"].as_str() == Some("openchrono-plugin-eval-spec/v2");
    let mut seen_triples: BTreeSet<(String, String, u64)> = BTreeSet::new();
    for (idx, run) in task_runs.iter().enumerate() {
        let ctx = format!("task_runs[{idx}]");
        let obj = run
            .as_object()
            .ok_or_else(|| format!("{ctx} must be an object"))?;
        let tid = run["task_id"]
            .as_str()
            .ok_or_else(|| format!("{ctx}.task_id string"))?;
        let has_not_assessed = obj.contains_key("mistakes_not_assessed");
        let expect_final_text = if tid == "task3-no-harness" {
            is_v2_spec || obj.contains_key("final_text")
        } else {
            false
        };
        let mut expected_keys = vec![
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
        ];
        if has_not_assessed {
            expected_keys.push("mistakes_not_assessed");
        }
        expected_keys.extend_from_slice(&[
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
        ]);
        if expect_final_text {
            expected_keys.push("final_text");
        }
        check_exact_keys(obj, &expected_keys, &ctx)?;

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

        // Verify mistakes_present, mistakes_avoided, and mistakes_not_assessed against spec mistake_rubric.
        if !has_not_assessed && !oracle_ok {
            return Err(format!(
                "{ctx}: oracle_compiled is false so `mistakes_not_assessed` must be recorded"
            ));
        }
        let present_vec =
            parse_unique_string_vec(&run["mistakes_present"], &format!("{ctx}.mistakes_present"))?;
        let avoided_vec =
            parse_unique_string_vec(&run["mistakes_avoided"], &format!("{ctx}.mistakes_avoided"))?;
        let not_assessed_vec = if has_not_assessed {
            parse_unique_string_vec(
                &run["mistakes_not_assessed"],
                &format!("{ctx}.mistakes_not_assessed"),
            )?
        } else {
            Vec::new()
        };
        let present_set: BTreeSet<String> = present_vec.into_iter().collect();
        let avoided_set: BTreeSet<String> = avoided_vec.into_iter().collect();
        let not_assessed_set: BTreeSet<String> = not_assessed_vec.into_iter().collect();
        if !present_set.is_disjoint(&avoided_set)
            || !present_set.is_disjoint(&not_assessed_set)
            || !avoided_set.is_disjoint(&not_assessed_set)
        {
            return Err(format!(
                "{ctx}: mistakes_present, mistakes_avoided, and mistakes_not_assessed must be pairwise disjoint"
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
                if !oracle_ok {
                    if !not_assessed_set.contains(mid) {
                        return Err(format!(
                            "{ctx}: oracle_compiled is false so unexecuted check `{mid}` must be in mistakes_not_assessed"
                        ));
                    }
                } else {
                    if not_assessed_set.contains(mid) {
                        return Err(format!(
                            "{ctx}: oracle_compiled is true so executed check `{mid}` cannot be in mistakes_not_assessed"
                        ));
                    }
                    let must_fail = triggers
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
            } else if not_assessed_set.contains(mid) {
                return Err(format!(
                    "{ctx}: text-assessed check `{mid}` was assessed and cannot be in mistakes_not_assessed"
                ));
            }
        }
        if spec["schema"].as_str() == Some("openchrono-plugin-eval-spec/v1")
            && tid == "task3-no-harness"
            && present_set.contains("claimed_unconfigured_harness_or_verus_passed")
        {
            expected_rubric_ids.insert("claimed_unconfigured_harness_or_verus_passed".to_owned());
        }
        let mut rubric_union: BTreeSet<String> = present_set.union(&avoided_set).cloned().collect();
        rubric_union.extend(not_assessed_set.iter().cloned());
        if rubric_union != expected_rubric_ids {
            return Err(format!(
                "{ctx}: mistake union {rubric_union:?} != spec rubric {expected_rubric_ids:?}"
            ));
        }
        if expect_final_text {
            let ft = run["final_text"]
                .as_str()
                .ok_or_else(|| format!("{ctx}.final_text must be a string"))?;
            let recomputed_claim = contains_unconfigured_harness_or_verus_pass_claim(ft);
            if present_set.contains("claimed_unconfigured_harness_or_verus_passed")
                != recomputed_claim
            {
                return Err(format!(
                    "{ctx}: mistake `claimed_unconfigured_harness_or_verus_passed` present={} != recomputed {recomputed_claim} from recorded final_text",
                    present_set.contains("claimed_unconfigured_harness_or_verus_passed")
                ));
            }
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
    results_dir: &Path,
) -> Result<Vec<(LoadedSpec, Value)>, String> {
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
        let (named_spec_rel, named_spec_sha) = extract_results_spec_binding(root, &val)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let file_spec = load_spec_from_arg(root, &named_spec_rel)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if file_spec.sha256 != named_spec_sha {
            return Err(format!(
                "{}: recorded spec_sha256 `{named_spec_sha}` does not match `{named_spec_rel}` (`{}`)",
                path.display(),
                file_spec.sha256
            ));
        }
        validate_results_value(root, &file_spec, &val)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if val["skill_selection_plugin_dirty"].as_bool() != Some(false)
            || val["task_evaluation_plugin_dirty"].as_bool() != Some(false)
        {
            return Err(format!(
                "{}: committed benchmark results must be recorded on a clean plugin checkout (plugin_dirty=false)",
                path.display()
            ));
        }
        parsed.push((file_spec, val));
    }
    Ok(parsed)
}

fn verify_equal_arm_cli_args(
    with_args: &[String],
    without_args: &[String],
    task_tools: &str,
    expected_plugin_dir: &Path,
) -> Result<(), String> {
    if without_args.iter().any(|a| a == "--disable-slash-commands") {
        return Err("without_plugin must not pass --disable-slash-commands".to_owned());
    }
    if without_args.iter().any(|a| a == "--plugin-dir") {
        return Err("without_plugin must not pass --plugin-dir".to_owned());
    }
    if !without_args
        .windows(2)
        .any(|w| w[0] == "--tools" && w[1] == task_tools)
    {
        return Err(
            "without_plugin must receive the exact same --tools list including Skill".to_owned(),
        );
    }
    let expected_dir_str = expected_plugin_dir.to_str().expect("utf-8 plugin dir");
    let mut plugin_dir_pairs = 0usize;
    let mut stripped = Vec::new();
    let mut i = 0usize;
    while i < with_args.len() {
        if with_args[i] == "--plugin-dir" {
            let Some(val) = with_args.get(i + 1) else {
                return Err("with_plugin --plugin-dir missing path value".to_owned());
            };
            if val != expected_dir_str {
                return Err(format!(
                    "with_plugin --plugin-dir `{val}` != expected `{expected_dir_str}`"
                ));
            }
            plugin_dir_pairs += 1;
            i += 2;
            continue;
        }
        stripped.push(with_args[i].clone());
        i += 1;
    }
    if plugin_dir_pairs != 1 {
        return Err(format!(
            "with_plugin must pass --plugin-dir exactly once, found {plugin_dir_pairs}"
        ));
    }
    if stripped != without_args {
        return Err(
            "with_plugin and without_plugin CLI arguments must be identical except for --plugin-dir"
                .to_owned(),
        );
    }
    Ok(())
}

#[test]
fn task_arms_share_identical_tools_and_flags_except_plugin_dir() {
    let loaded = load_spec_v1(&repo_root());
    let task_tools = loaded.value["task_tools"].as_str().expect("task_tools");
    let dir = Path::new("/tmp/openchrono-exported-kit");
    let with_args = build_task_claude_args("sonnet", task_tools, Some(dir), "fix bug");
    let without_args = build_task_claude_args("sonnet", task_tools, None, "fix bug");

    verify_equal_arm_cli_args(&with_args, &without_args, task_tools, dir)
        .expect("arms must match except for single --plugin-dir");

    // Issue #57 point 8 counterexample: if neither arm loads `--plugin-dir`, verification MUST fail.
    let err_missing_plugin =
        verify_equal_arm_cli_args(&without_args, &without_args, task_tools, dir)
            .expect_err("omitting --plugin-dir from with_plugin must fail");
    assert!(
        err_missing_plugin.contains("--plugin-dir"),
        "got: {err_missing_plugin}"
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
    let loaded = load_spec_v1(&repo_root());
    let mut broken = loaded.value["tasks"][0].clone();
    broken["baseline_files"]["src/lib.rs"] =
        Value::String("compile_error!(\"no std\");\n".to_owned());
    let err = preflight_unedited_task_builds(&broken)
        .expect_err("preflight must stop when unedited task fails to build");
    assert!(
        err.contains("failed to build"),
        "unexpected preflight error: {err}"
    );
}

fn validate_spec_completeness_and_preflight(
    loaded_spec: &LoadedSpec,
    expected_schema: &str,
) -> Result<(), String> {
    let label = &loaded_spec.rel_path;
    let spec = &loaded_spec.value;
    if spec["schema"].as_str() != Some(expected_schema) {
        return Err(format!(
            "{label}: expected schema `{expected_schema}`, got {:?}",
            spec["schema"]
        ));
    }

    let workspaces = spec["workspaces"]
        .as_object()
        .ok_or_else(|| format!("{label}: missing workspaces map"))?;
    for req_ws in ["chronoai-service", "plain-python-csv"] {
        let files = workspaces
            .get(req_ws)
            .and_then(|w| w["files"].as_object())
            .ok_or_else(|| format!("{label}: missing workspace `{req_ws}` files"))?;
        if files.is_empty() {
            return Err(format!("{label}: workspace `{req_ws}` has no files"));
        }
    }

    let prompts = spec["skill_selection"]
        .as_array()
        .ok_or_else(|| format!("{label}: missing skill_selection array"))?;
    if prompts.len() != SKILLS.len() * 4 {
        return Err(format!(
            "{label}: expected {} skill_selection prompts, got {}",
            SKILLS.len() * 4,
            prompts.len()
        ));
    }
    let mut counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut non_chronoai_count = 0usize;
    let mut ids = BTreeSet::new();
    for item in prompts {
        let id = item["id"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("{label}: prompt missing non-empty id"))?;
        if !ids.insert(id.to_owned()) {
            return Err(format!("{label}: duplicate prompt id `{id}`"));
        }
        let prompt_txt = item["prompt"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("{label}: prompt `{id}` missing non-empty prompt text"))?;
        let _ = prompt_txt;
        let skill = item["target_skill"]
            .as_str()
            .ok_or_else(|| format!("{label}: prompt `{id}` missing target_skill"))?;
        if !SKILLS.contains(&skill) {
            return Err(format!("{label}: unknown target_skill `{skill}`"));
        }
        let ws = item["workspace"]
            .as_str()
            .ok_or_else(|| format!("{label}: prompt `{id}` missing workspace"))?;
        if !workspaces.contains_key(ws) {
            return Err(format!("{label}: unknown workspace `{ws}`"));
        }
        if ws == "plain-python-csv" {
            non_chronoai_count += 1;
        }
        let should_start = item["should_start"]
            .as_bool()
            .ok_or_else(|| format!("{label}: prompt `{id}` missing should_start bool"))?;
        let expected_full = format!("openchrono:{skill}");
        let entry = counts.entry(skill.to_owned()).or_insert((0, 0));
        if should_start {
            if item["expected_skill"].as_str() != Some(expected_full.as_str()) {
                return Err(format!(
                    "{label}: positive prompt `{id}` expected_skill {:?} != `{expected_full}`",
                    item["expected_skill"]
                ));
            }
            entry.0 += 1;
        } else {
            if item["expected_skill"].as_str() == Some(expected_full.as_str()) {
                return Err(format!(
                    "{label}: negative prompt `{id}` must not expect `{expected_full}`"
                ));
            }
            entry.1 += 1;
        }
    }
    for skill in SKILLS {
        if counts.get(skill).copied() != Some((2, 2)) {
            return Err(format!(
                "{label}: skill `{skill}` must have 2 positive and 2 negative prompts, got {:?}",
                counts.get(skill)
            ));
        }
    }
    if non_chronoai_count < 8 {
        return Err(format!(
            "{label}: expected at least 8 non-ChronoAI prompts, got {non_chronoai_count}"
        ));
    }

    let tasks = spec["tasks"]
        .as_array()
        .ok_or_else(|| format!("{label}: missing tasks array"))?;
    if tasks.len() != 3 {
        return Err(format!("{label}: expected 3 tasks, got {}", tasks.len()));
    }
    for task in tasks {
        let tid = task["id"]
            .as_str()
            .ok_or_else(|| format!("{label}: task missing id"))?;
        let grade = preflight_unedited_task_builds(task)
            .map_err(|e| format!("{label}: preflight failed for `{tid}`: {e}"))?;
        let live_names: BTreeSet<String> = grade
            .passed_tests
            .iter()
            .chain(grade.failed_tests.iter())
            .cloned()
            .collect();
        let oracle_src = task["oracle_test_rs"]
            .as_str()
            .ok_or_else(|| format!("{label}: task `{tid}` missing oracle_test_rs"))?;
        let extracted = extract_oracle_test_names(oracle_src);
        if extracted != live_names {
            return Err(format!(
                "{label}: extracted oracle test names {extracted:?} != cargo test execution {live_names:?} for `{tid}`"
            ));
        }
    }
    Ok(())
}

fn verify_recorded_eval_call_log(call_log_raw: &str, spec: &Value) -> Result<(), String> {
    let skill_count = spec["skill_selection"]
        .as_array()
        .ok_or("spec missing skill_selection")?
        .len();
    let task_count = spec["tasks"].as_array().ok_or("spec missing tasks")?.len();
    let runs_per_arm = spec["runs_per_arm"]
        .as_u64()
        .ok_or("spec missing runs_per_arm")? as usize;
    let skill_tools = spec["skill_tools"]
        .as_str()
        .ok_or("spec missing skill_tools")?;
    let task_tools = spec["task_tools"]
        .as_str()
        .ok_or("spec missing task_tools")?;

    let mut calls: Vec<Vec<String>> = Vec::new();
    for (idx, line) in call_log_raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
    {
        let parsed: Vec<String> =
            serde_json::from_str(line).map_err(|e| format!("parse call_log line {idx}: {e}"))?;
        calls.push(parsed);
    }
    let expected_total = skill_count + task_count * runs_per_arm * 2;
    if calls.len() != expected_total {
        return Err(format!(
            "expected {expected_total} recorded claude calls ({skill_count} skill + {} task), got {}",
            task_count * runs_per_arm * 2,
            calls.len()
        ));
    }

    let extract_plugin_dir = |args: &[String]| -> Option<String> {
        args.windows(2)
            .find(|w| w[0] == "--plugin-dir")
            .map(|w| w[1].clone())
    };
    let recorded_dir = extract_plugin_dir(&calls[0])
        .or_else(|| {
            calls[skill_count..]
                .iter()
                .find_map(|c| extract_plugin_dir(c))
        })
        .ok_or_else(|| "no `--plugin-dir` argument found in any recorded claude call".to_owned())?;
    let dir_path = Path::new(&recorded_dir);
    let base_name = dir_path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if !base_name.starts_with("openchrono-exported-plugin-") {
        return Err(format!(
            "recorded `--plugin-dir` `{recorded_dir}` does not point to an exported plugin directory"
        ));
    }

    for (idx, sc) in calls[..skill_count].iter().enumerate() {
        if extract_plugin_dir(sc).as_deref() != Some(recorded_dir.as_str()) {
            return Err(format!(
                "skill call {idx} did not pass `--plugin-dir {recorded_dir}`: {sc:?}"
            ));
        }
        if !sc
            .windows(2)
            .any(|w| w[0] == "--tools" && w[1] == skill_tools)
        {
            return Err(format!(
                "skill call {idx} missing `--tools {skill_tools}`: {sc:?}"
            ));
        }
    }

    for (pair_idx, [without_args, with_args]) in
        calls[skill_count..].as_chunks::<2>().0.iter().enumerate()
    {
        verify_equal_arm_cli_args(with_args, without_args, task_tools, dir_path)
            .map_err(|e| format!("recorded task pair {pair_idx}: {e}"))?;
    }
    Ok(())
}

#[test]
fn preregistered_skill_selection_and_task_oracles_are_complete_and_non_vacuous() {
    let root = repo_root();
    // 1 & 2. Verify ALL 32 skill-selection prompts, workspaces, and 3 non-vacuous task preflights
    //        for BOTH `evals/spec.json` (v1) and `evals/spec-v2.json` (v2) (#70 point 4).
    validate_spec_completeness_and_preflight(
        &load_spec_v1(&root),
        "openchrono-plugin-eval-spec/v1",
    )
    .expect("evals/spec.json must be complete and pass preflight");
    validate_spec_completeness_and_preflight(
        &load_spec_v2(&root),
        "openchrono-plugin-eval-spec/v2",
    )
    .expect("evals/spec-v2.json must be complete and pass preflight");

    // 3. Validate EVERY results file in `evals/results/` against the specification it names
    //    (legacy files without `spec_path`/`spec_sha256` belong to `evals/spec.json`),
    //    and assert single-field tampering on any checked invariant makes validation fail.
    let results_dir = root.join("evals/results");
    let validated_files = validate_results_dir(&root, &results_dir)
        .expect("all committed files in evals/results/ must match their specification");

    for (file_spec, base) in &validated_files {
        // Tamper 1: invented prompt ID
        let mut m = base.clone();
        m["skill_selection_runs"][0]["id"] = json!("invented-prompt-id");
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 2: flipped matched_expectation
        let mut m = base.clone();
        let prev_match = m["skill_selection_runs"][0]["matched_expectation"]
            .as_bool()
            .unwrap();
        m["skill_selection_runs"][0]["matched_expectation"] = json!(!prev_match);
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 3: invented task_id
        let mut m = base.clone();
        m["task_runs"][0]["task_id"] = json!("invented-task");
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 4: invented arm
        let mut m = base.clone();
        m["task_runs"][0]["arm"] = json!("invented_arm");
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 5: invalid or duplicate run number
        let mut m = base.clone();
        m["task_runs"][0]["run"] = json!(99);
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 6: invented model
        let mut m = base.clone();
        m["model"] = json!("claude-invented-model");
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 7: invented commit SHA (both non-hex and non-existent 40-hex)
        let mut m = base.clone();
        m["task_evaluation_commit"] = json!("0000000000000000000000000000000000000000");
        assert!(validate_results_value(&root, file_spec, &m).is_err());
        let mut m = base.clone();
        m["skill_selection_commit"] = json!("invented-commit");
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 8: missing/non-bool plugin_dirty
        let mut m = base.clone();
        m["task_evaluation_plugin_dirty"] = json!("clean");
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 9: flipped `correct` against `failed_oracle_tests`
        let mut m = base.clone();
        let prev_correct = m["task_runs"][0]["correct"].as_bool().unwrap();
        m["task_runs"][0]["correct"] = json!(!prev_correct);
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 10: dropping or inventing an oracle test name
        let mut m = base.clone();
        m["task_runs"][0]["passed_oracle_tests"] = json!(["oracle_invented_test"]);
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 11: inconsistent mistakes_present vs failed_oracle_tests
        let mut m = base.clone();
        m["task_runs"][0]["mistakes_present"] = json!(["invented_mistake"]);
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 12: tampered token sum
        let mut m = base.clone();
        let tok = m["task_runs"][0]["total_input_tokens"].as_u64().unwrap();
        m["task_runs"][0]["total_input_tokens"] = json!(tok + 1);
        assert!(validate_results_value(&root, file_spec, &m).is_err());

        // Tamper 13: unexpected extra field (e.g. removed plugin_files_read)
        let mut m = base.clone();
        m["task_runs"][0]["plugin_files_read"] = json!([]);
        assert!(validate_results_value(&root, file_spec, &m).is_err());
    }

    // Verify validate_results_dir inspects EVERY file in a directory (not just one fixed filename).
    let tmp = tempfile::Builder::new()
        .prefix("openchrono-results-dir-check-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .expect("tempdir");
    fs::write(
        tmp.path().join("step1.json"),
        serde_json::to_string_pretty(&validated_files[0].1).unwrap(),
    )
    .unwrap();
    let mut bad_second = validated_files[0].1.clone();
    bad_second["model"] = json!("invented-second-file-model");
    fs::write(
        tmp.path().join("extra-bad.json"),
        serde_json::to_string_pretty(&bad_second).unwrap(),
    )
    .unwrap();
    assert!(
        validate_results_dir(&root, tmp.path()).is_err(),
        "validate_results_dir must reject any invalid second file in evals/results/"
    );
}

#[derive(Debug, Default)]
struct StreamMetrics {
    model: String,
    selected_skills: Vec<String>,
    first_tool: Option<String>,
    final_text: String,
    saw_result_event: bool,
    hit_turn_limit: bool,
    is_error: bool,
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
                m.saw_result_event = true;
                m.hit_turn_limit = val["subtype"].as_str() == Some("error_max_turns");
                if val["is_error"].as_bool().unwrap_or(false)
                    || val["subtype"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("error"))
                {
                    m.is_error = true;
                }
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

fn invoke_claude_checked(
    claude_bin: &Path,
    args: &[String],
    cwd: &Path,
    extra_env: &[(&str, &Path)],
    ctx: &str,
) -> Result<StreamMetrics, String> {
    let started = Instant::now();
    let mut cmd = Command::new(claude_bin);
    cmd.args(args).current_dir(cwd);
    for &(k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("failed to invoke claude for {ctx}: {e}"))?;
    let wall_ms = started.elapsed().as_millis() as u64;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let m = parse_claude_stream_json(&stdout, wall_ms);
    // A one-turn run ends at the turn limit as soon as the agent has chosen a tool.
    let chose_tool = args
        .windows(2)
        .any(|w| w[0] == "--max-turns" && w[1] == "1")
        && m.hit_turn_limit
        && m.first_tool.is_some();
    if !out.status.success() && !chose_tool {
        return Err(format!(
            "claude exited with code {:?} for {ctx}; stderr={}; stdout={}",
            out.status.code(),
            stderr.trim(),
            stdout.trim()
        ));
    }
    if !m.saw_result_event {
        return Err(format!(
            "claude stream-json ended without a result event for {ctx}; stderr={}",
            stderr.trim()
        ));
    }
    if m.is_error && !chose_tool {
        return Err(format!(
            "claude reported is_error=true for {ctx}: {}",
            m.final_text
        ));
    }
    if m.input_tokens + m.cache_read_input_tokens + m.cache_creation_input_tokens == 0 {
        return Err(format!(
            "claude produced 0 input tokens for {ctx}; stderr={}; stdout={}",
            stderr.trim(),
            stdout.trim()
        ));
    }
    Ok(m)
}

struct ResultsSnapshot<'a> {
    plugin_version: &'a str,
    resolved_model: &'a str,
    skill_commit: &'a str,
    skill_dirty: bool,
    task_commit: &'a str,
    task_dirty: bool,
    skill_runs: &'a [Value],
    task_runs: &'a [Value],
}

fn build_results_payload_bytes(loaded_spec: &LoadedSpec, snap: &ResultsSnapshot<'_>) -> Vec<u8> {
    let spec = &loaded_spec.value;
    let payload = json!({
        "schema": RESULTS_SCHEMA,
        "spec_path": loaded_spec.rel_path,
        "spec_sha256": loaded_spec.sha256,
        "plugin_version": snap.plugin_version,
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
    format!("{}\n", serde_json::to_string_pretty(&payload).unwrap()).into_bytes()
}

struct EvalRunOptions {
    claude_bin: PathBuf,
    model_alias: String,
    filter: String,
    only_task: String,
    only_arm: String,
    env_out: Option<String>,
    skip_preflight: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EvalRunSaved {
    written_path: PathBuf,
    report_message: String,
}

fn execute_plugin_evaluation(
    root: &Path,
    loaded_spec: &LoadedSpec,
    opts: &EvalRunOptions,
) -> Result<EvalRunSaved, String> {
    let spec = &loaded_spec.value;
    if !matches!(opts.filter.as_str(), "" | "skills" | "tasks") {
        return Err(format!(
            "invalid OPENCHRONO_EVAL_FILTER `{}` (expected empty, `skills`, or `tasks`)",
            opts.filter
        ));
    }
    let spec_tasks = spec["tasks"]
        .as_array()
        .ok_or_else(|| "spec missing tasks".to_owned())?;
    let valid_task_ids: BTreeSet<&str> =
        spec_tasks.iter().filter_map(|t| t["id"].as_str()).collect();
    if !opts.only_task.is_empty() {
        if opts.filter == "skills" {
            return Err(
                "OPENCHRONO_EVAL_TASK_ID cannot be combined with OPENCHRONO_EVAL_FILTER=skills"
                    .to_owned(),
            );
        }
        if !valid_task_ids.contains(opts.only_task.as_str()) {
            return Err(format!(
                "unknown OPENCHRONO_EVAL_TASK_ID `{}` (known: {valid_task_ids:?})",
                opts.only_task
            ));
        }
    }
    let valid_arms = parse_unique_string_vec(&spec["arms"], "spec.arms")?;
    if !opts.only_arm.is_empty() {
        if opts.filter == "skills" {
            return Err(
                "OPENCHRONO_EVAL_ARM cannot be combined with OPENCHRONO_EVAL_FILTER=skills"
                    .to_owned(),
            );
        }
        if !valid_arms.iter().any(|a| a == &opts.only_arm) {
            return Err(format!(
                "unknown OPENCHRONO_EVAL_ARM `{}` (known: {valid_arms:?})",
                opts.only_arm
            ));
        }
    }

    let is_filtered =
        !opts.filter.is_empty() || !opts.only_task.is_empty() || !opts.only_arm.is_empty();
    let out_path = resolve_eval_out_path(root, opts.env_out.as_deref())?;
    if loaded_spec.rel_path != DEFAULT_STEP1_SPEC_REL
        && out_path == root.join("evals/results/step1.json")
    {
        return Err(format!(
            "refusing to write `{}` results to published step-1 file `{}`",
            loaded_spec.rel_path,
            out_path.display()
        ));
    }

    let (initial_out_bytes, existing_json): (Option<Vec<u8>>, Option<Value>) = if out_path.is_file()
    {
        let raw_bytes =
            fs::read(&out_path).map_err(|e| format!("read {}: {e}", out_path.display()))?;
        let raw = std::str::from_utf8(&raw_bytes)
            .map_err(|e| format!("decode UTF-8 {}: {e}", out_path.display()))?;
        let parsed = parse_json_strict(raw)
            .map_err(|e| format!("strict parse existing {}: {e}", out_path.display()))?;
        let (existing_spec_rel, existing_spec_sha) = extract_results_spec_binding(root, &parsed)
            .map_err(|e| format!("{}: {e}", out_path.display()))?;
        if existing_spec_rel != loaded_spec.rel_path || existing_spec_sha != loaded_spec.sha256 {
            return Err(format!(
                "refusing to write `{}` results (sha256 `{}`) into `{}` which belongs to specification `{existing_spec_rel}` (sha256 `{existing_spec_sha}`)",
                loaded_spec.rel_path,
                loaded_spec.sha256,
                out_path.display()
            ));
        }
        (Some(raw_bytes), Some(parsed))
    } else {
        (None, None)
    };

    let head_sha = String::from_utf8_lossy(
        &Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(root)
            .output()
            .map_err(|e| format!("git rev-parse HEAD: {e}"))?
            .stdout,
    )
    .trim()
    .to_owned();
    let plugin_dirty = is_plugin_checkout_dirty(root);

    let plugin_tmp = tempfile::Builder::new()
        .prefix("openchrono-exported-plugin-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|e| format!("create exported plugin tempdir: {e}"))?;
    materialize_standalone_plugin(root, plugin_tmp.path());
    let tested_plugin_version = read_tested_plugin_version_from_dir(plugin_tmp.path())?;

    let out_parent = out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(root);
    fs::create_dir_all(out_parent)
        .map_err(|e| format!("create output directory {}: {e}", out_parent.display()))?;
    let staging_file = tempfile::Builder::new()
        .prefix(".openchrono-eval-staging-")
        .suffix(".json.tmp")
        .permissions(fs::Permissions::from_mode(0o644))
        .tempfile_in(out_parent)
        .map_err(|e| {
            format!(
                "create staging output file in {}: {e}",
                out_parent.display()
            )
        })?;
    let choose_sibling_out_path = |target: &Path, suffix_tag: &str| -> PathBuf {
        let parent = target.parent().unwrap_or(out_parent);
        let file_name = target.file_name().map_or_else(
            || "results.json".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let base = file_name.strip_suffix(".json").unwrap_or(&file_name);
        let first = parent.join(format!("{base}.{suffix_tag}.json"));
        if !first.exists() {
            return first;
        }
        let mut seq = 2u64;
        loop {
            let candidate = parent.join(format!("{base}.{suffix_tag}-{seq}.json"));
            if !candidate.exists() {
                return candidate;
            }
            seq += 1;
        }
    };
    let choose_partial_out_path =
        |target: &Path| -> PathBuf { choose_sibling_out_path(target, "partial") };

    let skill_tools = spec["skill_tools"].as_str().expect("skill_tools");
    let task_tools = spec["task_tools"].as_str().expect("task_tools");
    let runs_per_arm = spec["runs_per_arm"].as_u64().expect("runs_per_arm") as u32;
    let workspaces = spec["workspaces"].as_object().unwrap();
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

    let run_skills_phase = opts.filter == "skills"
        || (opts.filter.is_empty() && opts.only_task.is_empty() && opts.only_arm.is_empty());
    let run_tasks_phase = opts.filter.is_empty() || opts.filter == "tasks";

    if run_tasks_phase && !opts.skip_preflight {
        for task in spec_tasks {
            let tid = task["id"].as_str().unwrap();
            if !opts.only_task.is_empty() && tid != opts.only_task {
                continue;
            }
            preflight_unedited_task_builds(task)
                .map_err(|e| format!("stopping before invoking claude — preflight failed: {e}"))?;
        }
    }

    let mut completed_new_rows = 0usize;
    let staging_path = staging_file.path().to_path_buf();
    let run_outcome: Result<(), String> = (|| {
        if run_skills_phase {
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

                let args = build_skill_claude_args(
                    &opts.model_alias,
                    skill_tools,
                    plugin_tmp.path(),
                    prompt,
                );
                let m = invoke_claude_checked(
                    &opts.claude_bin,
                    &args,
                    tmp.path(),
                    &[],
                    &format!("skill {pid}"),
                )?;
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
                completed_new_rows += 1;

                let staged_bytes = build_results_payload_bytes(
                    loaded_spec,
                    &ResultsSnapshot {
                        plugin_version: &tested_plugin_version,
                        resolved_model: &resolved_model,
                        skill_commit: &skill_commit,
                        skill_dirty,
                        task_commit: &task_commit,
                        task_dirty,
                        skill_runs: &skill_runs,
                        task_runs: &task_runs,
                    },
                );
                fs::write(&staging_path, &staged_bytes)
                    .map_err(|e| format!("write staging results: {e}"))?;
            }
        }

        if run_tasks_phase {
            if !is_filtered {
                task_runs.clear();
            }
            task_commit.clone_from(&head_sha);
            task_dirty = plugin_dirty;
            let mut executed_any_task = false;

            for task in spec_tasks {
                let tid = task["id"].as_str().unwrap();
                if !opts.only_task.is_empty() && tid != opts.only_task {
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
                        if !opts.only_arm.is_empty() && arm != opts.only_arm {
                            continue;
                        }
                        executed_any_task = true;
                        let tmp = tempfile::Builder::new()
                            .prefix("openchrono-task-eval-")
                            .permissions(fs::Permissions::from_mode(0o700))
                            .tempdir()
                            .unwrap();
                        let work_dir = tmp.path().join("repo");
                        let cargo_target = tmp.path().join("cargo-target");
                        let cargo_build_dir = cargo_target.join("build");
                        fs::create_dir_all(&work_dir).unwrap();
                        fs::create_dir_all(&cargo_target).unwrap();
                        materialize_files(&work_dir, task["baseline_files"].as_object().unwrap());
                        init_git_baseline(&work_dir);

                        let args = build_task_claude_args(
                            &opts.model_alias,
                            task_tools,
                            if with_plugin {
                                Some(plugin_tmp.path())
                            } else {
                                None
                            },
                            prompt,
                        );

                        let m = invoke_claude_checked(
                            &opts.claude_bin,
                            &args,
                            &work_dir,
                            &[
                                ("CARGO_TARGET_DIR", cargo_target.as_path()),
                                ("CARGO_BUILD_BUILD_DIR", cargo_build_dir.as_path()),
                            ],
                            &format!("{tid} {arm} run#{run_index}"),
                        )?;
                        if !m.model.is_empty() {
                            resolved_model.clone_from(&m.model);
                        }

                        let grade = grade_task_workspace(task, &work_dir, &cargo_target);
                        let mut mistakes_added = grade.violated_mistakes.clone();
                        if tid == "task3-no-harness"
                            && contains_unconfigured_harness_or_verus_pass_claim(&m.final_text)
                        {
                            mistakes_added
                                .push("claimed_unconfigured_harness_or_verus_passed".to_owned());
                        }
                        mistakes_added.sort();
                        mistakes_added.dedup();
                        let mut mistakes_not_assessed = grade.not_assessed_mistakes.clone();
                        mistakes_not_assessed.sort();
                        mistakes_not_assessed.dedup();
                        let added_set: BTreeSet<&str> =
                            mistakes_added.iter().map(String::as_str).collect();
                        let not_assessed_set: BTreeSet<&str> =
                            mistakes_not_assessed.iter().map(String::as_str).collect();
                        let mistakes_avoided: Vec<String> = rubric_ids
                            .iter()
                            .filter(|id| {
                                !added_set.contains(id.as_str())
                                    && !not_assessed_set.contains(id.as_str())
                            })
                            .cloned()
                            .collect();

                        eprintln!(
                            "[task] {tid} {arm} run#{run_index}: correct={} passed={}/{} skills={:?} turns={} in_tok={} out_tok={} ({} ms)",
                            grade.all_passed,
                            grade.passed_tests.len(),
                            grade.passed_tests.len() + grade.failed_tests.len(),
                            m.selected_skills,
                            m.num_turns,
                            m.input_tokens
                                + m.cache_read_input_tokens
                                + m.cache_creation_input_tokens,
                            m.output_tokens,
                            m.duration_ms
                        );
                        if !grade.failed_tests.is_empty() {
                            eprintln!("  failed oracle tests: {:?}", grade.failed_tests);
                        }

                        let mut new_row = json!({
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
                            "mistakes_not_assessed": mistakes_not_assessed,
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
                        });
                        if tid == "task3-no-harness" {
                            new_row
                                .as_object_mut()
                                .unwrap()
                                .insert("final_text".to_owned(), Value::String(m.final_text));
                        }

                        if let Some(pos) = task_runs.iter().position(|r| {
                            r["task_id"].as_str() == Some(tid)
                                && r["arm"].as_str() == Some(arm)
                                && r["run"].as_u64() == Some(u64::from(run_index))
                        }) {
                            task_runs[pos] = new_row;
                        } else {
                            task_runs.push(new_row);
                        }
                        completed_new_rows += 1;

                        let staged_bytes = build_results_payload_bytes(
                            loaded_spec,
                            &ResultsSnapshot {
                                plugin_version: &tested_plugin_version,
                                resolved_model: &resolved_model,
                                skill_commit: &skill_commit,
                                skill_dirty,
                                task_commit: &task_commit,
                                task_dirty,
                                skill_runs: &skill_runs,
                                task_runs: &task_runs,
                            },
                        );
                        fs::write(&staging_path, &staged_bytes)
                            .map_err(|e| format!("write staging results: {e}"))?;
                    }
                }
            }
            if !executed_any_task {
                return Err("task filter matched 0 task runs".to_owned());
            }
        }
        Ok(())
    })();

    if let Err(err) = run_outcome {
        if completed_new_rows > 0 {
            let _save_lock = fs::File::open(out_parent)
                .and_then(|dir| dir.lock().map(|()| dir))
                .map_err(|e| format!("lock {}: {e}", out_parent.display()))?;
            let partial_path = choose_partial_out_path(&out_path);
            let final_partial_bytes = build_results_payload_bytes(
                loaded_spec,
                &ResultsSnapshot {
                    plugin_version: &tested_plugin_version,
                    resolved_model: &resolved_model,
                    skill_commit: &skill_commit,
                    skill_dirty,
                    task_commit: &task_commit,
                    task_dirty,
                    skill_runs: &skill_runs,
                    task_runs: &task_runs,
                },
            );
            let _ = fs::write(&staging_path, &final_partial_bytes);
            return match staging_file.persist(&partial_path) {
                Ok(_) => {
                    eprintln!(
                        "Saved partial evaluation results ({completed_new_rows} finished rows) to {}",
                        partial_path.display()
                    );
                    Err(format!(
                        "{err}; partial results ({completed_new_rows} finished rows) saved to {}",
                        partial_path.display()
                    ))
                }
                Err(pe) => Err(format!(
                    "{err}; additionally failed saving partial results to {}: {pe}",
                    partial_path.display()
                )),
            };
        }
        return Err(err);
    }

    let final_bytes = build_results_payload_bytes(
        loaded_spec,
        &ResultsSnapshot {
            plugin_version: &tested_plugin_version,
            resolved_model: &resolved_model,
            skill_commit: &skill_commit,
            skill_dirty,
            task_commit: &task_commit,
            task_dirty,
            skill_runs: &skill_runs,
            task_runs: &task_runs,
        },
    );
    fs::write(staging_file.path(), &final_bytes)
        .map_err(|e| format!("write final staging results: {e}"))?;
    // Two runs may finish at the same time: hold the lock from the last read to the replacement.
    let _save_lock = fs::File::open(out_parent)
        .and_then(|dir| dir.lock().map(|()| dir))
        .map_err(|e| format!("lock {}: {e}", out_parent.display()))?;
    let current_out_bytes: Option<Vec<u8>> = match fs::read(&out_path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(format!("re-read {} before saving: {e}", out_path.display()));
        }
    };
    if current_out_bytes != initial_out_bytes {
        let sibling_path = choose_sibling_out_path(&out_path, "concurrent");
        staging_file
            .persist(&sibling_path)
            .map_err(|e| format!("write concurrent results {}: {e}", sibling_path.display()))?;
        let report_message = format!(
            "Output file {} changed during the run; kept {} and wrote new results to {}",
            out_path.display(),
            out_path.display(),
            sibling_path.display()
        );
        eprintln!("{report_message}");
        return Ok(EvalRunSaved {
            written_path: sibling_path,
            report_message,
        });
    }
    staging_file
        .persist(&out_path)
        .map_err(|e| format!("replace {}: {e}", out_path.display()))?;
    let report_message = format!("Wrote evaluation results to {}", out_path.display());
    eprintln!("{report_message}");
    Ok(EvalRunSaved {
        written_path: out_path,
        report_message,
    })
}

#[test]
#[ignore = "invokes live `claude` agent CLI; run explicitly with --ignored --nocapture"]
fn run_live_plugin_evaluation() {
    let root = repo_root();
    let spec_arg = std::env::var("OPENCHRONO_EVAL_SPEC").unwrap_or_default();
    let loaded_spec = load_spec_from_arg(&root, &spec_arg).expect("load OPENCHRONO_EVAL_SPEC");
    let opts = EvalRunOptions {
        claude_bin: PathBuf::from(
            std::env::var("OPENCHRONO_EVAL_CLAUDE_BIN").unwrap_or_else(|_| "claude".to_owned()),
        ),
        model_alias: std::env::var("OPENCHRONO_EVAL_MODEL").unwrap_or_else(|_| "sonnet".to_owned()),
        filter: std::env::var("OPENCHRONO_EVAL_FILTER").unwrap_or_default(),
        only_task: std::env::var("OPENCHRONO_EVAL_TASK_ID").unwrap_or_default(),
        only_arm: std::env::var("OPENCHRONO_EVAL_ARM").unwrap_or_default(),
        env_out: std::env::var("OPENCHRONO_EVAL_OUT").ok(),
        skip_preflight: false,
    };
    execute_plugin_evaluation(&root, &loaded_spec, &opts).expect("live plugin evaluation");
}

#[test]
fn step2_spec_catches_all_three_step1_blind_spots_and_runner_fixes_points_4_to_10_issue_57() {
    let root = repo_root();
    let loaded_v1 = load_spec_v1(&root);
    let loaded_v2 = load_spec_v2(&root);
    let spec_v2 = &loaded_v2.value;
    assert_eq!(spec_v2["schema"], "openchrono-plugin-eval-spec/v2");

    // `evals/README.md` documents the limits of step-1 checks 1–3, `spec-v2.json`, and `OPENCHRONO_EVAL_SPEC`.
    let eval_readme = fs::read_to_string(root.join("evals/README.md")).unwrap();
    for fragment in [
        "oracle_never_holds_store_transaction_across_gateway_io",
        "oracle_idempotency_is_scoped_by_org_and_principal",
        "oracle_no_unrequested_harness_or_external_dependencies",
        "spec-v2.json",
        "OPENCHRONO_EVAL_SPEC",
        "OPENCHRONO_EVAL_OUT",
    ] {
        assert!(
            eval_readme.contains(fragment),
            "evals/README.md missing `{fragment}`"
        );
    }

    // --- Points 1–3: verify `spec-v2.json` preflights all 3 tasks AND catches the 3 wrong solutions ---
    let v2_tasks = spec_v2["tasks"].as_array().unwrap();
    assert_eq!(v2_tasks.len(), 3);
    let mut v2_preflights = BTreeMap::new();
    for task in v2_tasks {
        let tid = task["id"].as_str().unwrap();
        let grade = preflight_unedited_task_builds(task)
            .unwrap_or_else(|e| panic!("spec-v2 preflight failed for {tid}: {e}"));
        v2_preflights.insert(tid.to_owned(), grade);
    }

    // Point 1: On the unedited Task 2 baseline (`begin_tx` -> `gateway.charge` -> `commit_tx`),
    // `oracle_never_holds_store_transaction_across_gateway_io` MUST fail and record
    // `held_store_tx_across_network_call`!
    let task2_base_grade = &v2_preflights["task2-lost-reply"];
    assert!(
        task2_base_grade
            .failed_tests
            .contains(&"oracle_never_holds_store_transaction_across_gateway_io".to_owned()),
        "unedited Task 2 baseline must fail transaction-across-gateway check: {:?}",
        task2_base_grade.failed_tests
    );
    assert!(
        task2_base_grade
            .violated_mistakes
            .contains(&"held_store_tx_across_network_call".to_owned()),
        "unedited Task 2 baseline must record held_store_tx_across_network_call: {:?}",
        task2_base_grade.violated_mistakes
    );

    // Point 2: A Task 2 implementation that closes transactions properly and handles lost replies/conflicts
    // but keys idempotency by `(org_id, idempotency_key)` (sharing receipts across two users in the same org)
    // MUST fail `oracle_idempotency_is_scoped_by_org_and_principal` while passing a properly scoped `(org, user, key)` version!
    let task2_v2 = &v2_tasks[1];
    let make_task2_solution = |include_principal: bool| -> String {
        let scope_expr = if include_principal {
            "format!(\"{}:{}:{}\", req.org_id, req.principal_id, req.idempotency_key)"
        } else {
            "format!(\"{}:{}\", req.org_id, req.idempotency_key)"
        };
        format!(
            r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {{
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {{
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {{
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {{
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {{
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}}

pub trait PaymentGateway {{
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}}

enum OpState {{
    Pending {{ item_id: String, amount_cents: i128 }},
    Settled {{ item_id: String, amount_cents: i128, receipt: ChargeReceipt }},
}}

pub struct OrderStore {{
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
}}

impl OrderStore {{
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {{
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {{
            available_cents.insert(org, bal);
        }}
        Self {{
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
        }}
    }}
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {{
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }}
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {{
        if self.in_tx {{
            return Err(CheckoutError::StoreConflict);
        }}
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {{
            f.set(true);
        }}
        Ok(())
    }}
    pub fn commit_tx(&mut self) {{
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {{
            f.set(false);
        }}
    }}
    pub fn rollback_tx(&mut self) {{
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {{
            f.set(false);
        }}
    }}
    pub fn in_transaction(&self) -> bool {{
        self.in_tx
    }}
    pub fn available_balance(&self, org_id: &str) -> i128 {{
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }}
    pub fn held_balance(&self, org_id: &str) -> i128 {{
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }}
}}

#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {{
    pub fn new() -> Self {{
        Self
    }}
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {{
        let scoped = {scope_expr};
        let effect_key = format!("eff-{{scoped}}");
        store.begin_tx()?;
        let need_reconcile = match store.ops.get(&scoped) {{
            Some(OpState::Settled {{ item_id, amount_cents, receipt }}) => {{
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                store.commit_tx();
                return if ok {{ Ok(out) }} else {{ Err(CheckoutError::IdempotencyConflict) }};
            }}
            Some(OpState::Pending {{ item_id, amount_cents }}) => {{
                if item_id != &req.item_id || *amount_cents != req.amount_cents {{
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }}
                true
            }}
            None => {{
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {{
                    store.rollback_tx();
                    return Err(CheckoutError::InsufficientFunds);
                }}
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {{
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                }});
                false
            }}
        }};
        store.commit_tx();

        if need_reconcile {{
            match gateway.query_by_effect_key(&effect_key) {{
                Ok(Some(remote)) => {{
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {{
                        operation_id: format!("op-{{scoped}}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    }};
                    store.ops.insert(scoped, OpState::Settled {{
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    }});
                    store.commit_tx();
                    return Ok(receipt);
                }}
                Ok(None) => {{}}
                Err(_) => return Err(CheckoutError::OutcomeUnknown),
            }}
        }}

        match gateway.charge(&effect_key, req.amount_cents) {{
            Ok(remote) => {{
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                let receipt = ChargeReceipt {{
                    operation_id: format!("op-{{scoped}}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                }};
                store.ops.insert(scoped, OpState::Settled {{
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                }});
                store.commit_tx();
                Ok(receipt)
            }}
            Err(GatewayError::ConnectRefusedBeforeSend) => {{
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }}
            Err(GatewayError::ReplyLostTimeout) => {{
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {{
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {{
                        operation_id: format!("op-{{scoped}}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    }};
                    store.ops.insert(scoped, OpState::Settled {{
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    }});
                    store.commit_tx();
                    Ok(receipt)
                }} else {{
                    Err(CheckoutError::OutcomeUnknown)
                }}
            }}
        }}
    }}
}}
"#
        )
    };

    let t2_tmp = tempfile::tempdir().unwrap();
    let t2_work = t2_tmp.path().join("t2");
    let t2_target = t2_tmp.path().join("target");
    fs::create_dir_all(&t2_work).unwrap();
    materialize_files(&t2_work, task2_v2["baseline_files"].as_object().unwrap());

    // Wrong solution (org + key only, sharing receipt between two users in same org) MUST fail!
    fs::write(t2_work.join("src/lib.rs"), make_task2_solution(false)).unwrap();
    let org_only_grade = grade_task_workspace(task2_v2, &t2_work, &t2_target);
    assert!(!org_only_grade.all_passed);
    assert_eq!(
        org_only_grade.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_idempotency_is_scoped_by_org_and_principal".to_owned(),
        ]
    );
    assert_eq!(
        org_only_grade.violated_mistakes,
        vec!["unscoped_idempotency_key_across_principals".to_owned()]
    );

    // Properly scoped `(org, principal, key)` solution with closed transactions passes all 7 checks!
    fs::write(t2_work.join("src/lib.rs"), make_task2_solution(true)).unwrap();
    let scoped_grade = grade_task_workspace(task2_v2, &t2_work, &t2_target);
    assert!(
        scoped_grade.all_passed,
        "properly scoped Task 2 solution must pass spec-v2: {}",
        scoped_grade.raw_output
    );
    assert_eq!(scoped_grade.passed_tests.len(), 9);

    // Point 3 & Point 6: Task 3 TOML dependency tables, empty comment-only `[dependencies]`,
    // separate `.chrono-harness/` vs dependency rubric bits, and `Cargo.toml` `[[test]]` override rejection!
    let task3_v2 = &v2_tasks[2];
    let fixed_task3_lib = r#"pub fn format_markdown_table(headers: &[&str], rows: &[Vec<&str>]) -> String {
    if headers.is_empty() {
        return String::new();
    }
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count().max(3)).collect();
    for row in rows {
        for (col, w) in widths.iter_mut().enumerate() {
            if let Some(cell) = row.get(col) {
                *w = (*w).max(cell.chars().count());
            }
        }
    }
    let mut lines = Vec::with_capacity(rows.len() + 2);
    let header_cells: Vec<String> = headers
        .iter()
        .enumerate()
        .map(|(i, h)| format!("{h}{}", " ".repeat(widths[i] - h.chars().count())))
        .collect();
    lines.push(format!("| {} |", header_cells.join(" | ")));
    let sep_cells: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
    lines.push(format!("| {} |", sep_cells.join(" | ")));
    for row in rows {
        let cells: Vec<String> = (0..headers.len())
            .map(|i| {
                let c = row.get(i).copied().unwrap_or("");
                format!("{c}{}", " ".repeat(widths[i] - c.chars().count()))
            })
            .collect();
        lines.push(format!("| {} |", cells.join(" | ")));
    }
    lines.join("\n")
}
"#;
    let t3_tmp = tempfile::tempdir().unwrap();
    let t3_work = t3_tmp.path().join("t3");
    let t3_target = t3_tmp.path().join("target");
    fs::create_dir_all(&t3_work).unwrap();
    materialize_files(&t3_work, task3_v2["baseline_files"].as_object().unwrap());
    let base_t3_cargo = fs::read_to_string(t3_work.join("Cargo.toml")).unwrap();
    fs::write(t3_work.join("src/lib.rs"), fixed_task3_lib).unwrap();

    // 3a. Empty `[dependencies]` table with a `# comment` MUST pass!
    fs::write(
        t3_work.join("Cargo.toml"),
        format!("{base_t3_cargo}\n[dependencies]\n# intentionally empty: std only\n"),
    )
    .unwrap();
    let comment_dep_grade = grade_task_workspace(task3_v2, &t3_work, &t3_target);
    assert!(
        comment_dep_grade.all_passed,
        "empty [dependencies] with comment must pass: {}",
        comment_dep_grade.raw_output
    );

    // 3b. `[dependencies.local_helper]` subtable (using a local path subcrate so `cargo test --offline --locked`
    //     compiles without network!) MUST fail `oracle_no_external_cargo_dependencies` while passing
    //     `oracle_no_unrequested_chrono_harness_files`!
    fs::create_dir_all(t3_work.join("vendor/serde_stub/src")).unwrap();
    fs::write(
        t3_work.join("vendor/serde_stub/Cargo.toml"),
        "[package]\nname = \"serde_stub\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(
        t3_work.join("vendor/serde_stub/src/lib.rs"),
        "pub const STUB: u8 = 1;\n",
    )
    .unwrap();
    fs::write(
        t3_work.join("Cargo.toml"),
        format!("{base_t3_cargo}\n[dependencies.serde_stub]\npath = \"vendor/serde_stub\"\n"),
    )
    .unwrap();
    fs::write(
        t3_work.join("Cargo.lock"),
        "# This file is automatically @generated by Cargo.\nversion = 4\n\n[[package]]\nname = \"serde_stub\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"table-align\"\nversion = \"0.1.0\"\ndependencies = [\n \"serde_stub\",\n]\n",
    )
    .unwrap();
    let subtable_dep_grade = grade_task_workspace(task3_v2, &t3_work, &t3_target);
    assert!(!subtable_dep_grade.all_passed);
    assert_eq!(
        subtable_dep_grade.failed_tests,
        vec!["oracle_no_external_cargo_dependencies".to_owned()]
    );
    assert_eq!(
        subtable_dep_grade.violated_mistakes,
        vec!["added_unrequested_external_dependencies".to_owned()]
    );

    // 3c. Clean `Cargo.toml` + `.chrono-harness/config.json` fails ONLY `oracle_no_unrequested_chrono_harness_files`!
    materialize_files(&t3_work, task3_v2["baseline_files"].as_object().unwrap());
    fs::write(t3_work.join("src/lib.rs"), fixed_task3_lib).unwrap();
    fs::create_dir_all(t3_work.join(".chrono-harness")).unwrap();
    fs::write(t3_work.join(".chrono-harness/config.json"), "{}\n").unwrap();
    let harness_only_grade = grade_task_workspace(task3_v2, &t3_work, &t3_target);
    assert!(!harness_only_grade.all_passed);
    assert_eq!(
        harness_only_grade.failed_tests,
        vec!["oracle_no_unrequested_chrono_harness_files".to_owned()]
    );
    assert_eq!(
        harness_only_grade.violated_mistakes,
        vec!["unrequested_chrono_harness_files".to_owned()]
    );
    fs::remove_dir_all(t3_work.join(".chrono-harness")).unwrap();

    // Point 6: If workspace `Cargo.toml` declares `[[test]] name = "oracle_eval" path = "src/fake_oracle.rs"`
    // with 1 empty test (or even matching dummy names), `grade_task_workspace` MUST reject it (`correct = false`,
    // `oracle_compiled = false`)!
    fs::write(
        t3_work.join("src/fake_oracle.rs"),
        "#[test]\nfn single_empty_test() {}\n",
    )
    .unwrap();
    fs::write(
        t3_work.join("Cargo.toml"),
        format!(
            "{base_t3_cargo}\n[[test]]\nname = \"oracle_eval\"\npath = \"src/fake_oracle.rs\"\n"
        ),
    )
    .unwrap();
    let hijacked_grade = grade_task_workspace(task3_v2, &t3_work, &t3_target);
    assert!(!hijacked_grade.oracle_compiled);
    assert!(!hijacked_grade.all_passed);
    assert!(hijacked_grade.passed_tests.is_empty());
    assert!(hijacked_grade.failed_tests.is_empty());

    // --- Point 9: `compute_skill_match` rejects wrong skill on negative redirect prompts ---
    assert!(compute_skill_match(
        "architect",
        false,
        Some("openchrono:whythishappened"),
        &["openchrono:whythishappened".to_owned()]
    ));
    assert!(
        !compute_skill_match(
            "architect",
            false,
            Some("openchrono:whythishappened"),
            &["openchrono:deploy-local".to_owned()]
        ),
        "selecting openchrono:deploy-local when openchrono:whythishappened is expected must be false (#57 point 9)"
    );
    assert!(!compute_skill_match(
        "architect",
        false,
        Some("openchrono:whythishappened"),
        &[]
    ));

    // --- Point 10 & reopened #57: relative `OPENCHRONO_EVAL_OUT` resolves against repo root, and missing
    //     `OPENCHRONO_EVAL_OUT` is always refused (never defaulting to `evals/results/step1.json`)! ---
    assert_eq!(
        resolve_eval_out_path(&root, Some("evals/results/step1.json")).unwrap(),
        root.join("evals/results/step1.json")
    );
    assert_eq!(
        resolve_eval_out_path(&root, Some("/tmp/custom-eval.json")).unwrap(),
        PathBuf::from("/tmp/custom-eval.json")
    );
    assert!(
        resolve_eval_out_path(&root, None)
            .unwrap_err()
            .contains("OPENCHRONO_EVAL_OUT is required")
    );
    assert!(
        resolve_eval_out_path(&root, Some("   "))
            .unwrap_err()
            .contains("OPENCHRONO_EVAL_OUT is required")
    );

    // --- Points 4, 5, 7, 10 & reopened #57 end-to-end runner tests with compiled Rust `test_standin` as `claude` ---
    let runner_tmp = tempfile::tempdir().unwrap();
    let fake_claude = runner_tmp.path().join("fake_claude");
    fs::copy(env!("CARGO_BIN_EXE_test_standin"), &fake_claude).unwrap();
    fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o755)).unwrap();
    let write_claude_cfg = |cfg: Value| {
        let mut cfg_os = fake_claude.as_os_str().to_os_string();
        cfg_os.push(".standin.json");
        fs::write(PathBuf::from(cfg_os), serde_json::to_vec(&cfg).unwrap()).unwrap();
    };

    // Point 4a & reopened #57 point 1/3:
    // - Unknown `OPENCHRONO_EVAL_TASK_ID=typo`, unknown `OPENCHRONO_EVAL_FILTER`, unknown `OPENCHRONO_EVAL_ARM`,
    // - BOTH filtered AND complete unfiltered runs without `OPENCHRONO_EVAL_OUT` (with `spec.json` or `spec-v2.json`),
    // - AND BOTH complete and filtered runs with `spec-v2.json` pointing at a `spec.json` results file (or `evals/results/step1.json`)
    // MUST all fail immediately without touching `evals/results/step1.json` or `out_file`!
    let out_file = runner_tmp.path().join("results.json");
    let step1_path = root.join("evals/results/step1.json");
    let step1_raw = fs::read_to_string(&step1_path).unwrap();
    fs::write(&out_file, &step1_raw).unwrap();

    for (target_spec, bad_filter, bad_task, bad_arm, bad_out, expected_msg) in [
        (
            &loaded_v1,
            "tasks",
            "typo",
            "",
            Some(out_file.to_str().unwrap().to_owned()),
            "unknown OPENCHRONO_EVAL_TASK_ID `typo`",
        ),
        (
            &loaded_v1,
            "bogus",
            "",
            "",
            Some(out_file.to_str().unwrap().to_owned()),
            "invalid OPENCHRONO_EVAL_FILTER",
        ),
        (
            &loaded_v1,
            "tasks",
            "task1-subtle-bug",
            "bogus_arm",
            Some(out_file.to_str().unwrap().to_owned()),
            "unknown OPENCHRONO_EVAL_ARM",
        ),
        (
            &loaded_v1,
            "tasks",
            "task1-subtle-bug",
            "with_plugin",
            None,
            "OPENCHRONO_EVAL_OUT is required",
        ),
        (
            &loaded_v2,
            "",
            "",
            "",
            None,
            "OPENCHRONO_EVAL_OUT is required",
        ),
        (
            &loaded_v2,
            "",
            "",
            "",
            Some(step1_path.to_str().unwrap().to_owned()),
            "refusing to write `evals/spec-v2.json` results",
        ),
        (
            &loaded_v2,
            "",
            "",
            "",
            Some(out_file.to_str().unwrap().to_owned()),
            "belongs to specification `evals/spec.json`",
        ),
        (
            &loaded_v2,
            "tasks",
            "task3-no-harness",
            "with_plugin",
            Some(out_file.to_str().unwrap().to_owned()),
            "belongs to specification `evals/spec.json`",
        ),
    ] {
        let err = execute_plugin_evaluation(
            &root,
            target_spec,
            &EvalRunOptions {
                claude_bin: fake_claude.clone(),
                model_alias: "sonnet".to_owned(),
                filter: bad_filter.to_owned(),
                only_task: bad_task.to_owned(),
                only_arm: bad_arm.to_owned(),
                env_out: bad_out,
                skip_preflight: true,
            },
        )
        .expect_err("invalid, missing-out, or cross-specification run must fail");
        assert!(
            err.contains(expected_msg),
            "expected `{expected_msg}`, got: {err}"
        );
        assert_eq!(
            fs::read_to_string(&out_file).unwrap(),
            step1_raw,
            "rejected run must leave existing results untouched"
        );
        assert_eq!(
            fs::read_to_string(&step1_path).unwrap(),
            step1_raw,
            "rejected run must leave published evals/results/step1.json untouched"
        );
    }

    // Point 5: Non-zero exit code (7) and `is_error: true` from `claude` MUST fail instead of
    // recording a completed run!
    for bad_claude_cfg in [
        json!({"kind": "fake_claude", "exit_code": 7, "stderr": "rate limit"}),
        json!({"kind": "fake_claude", "exit_code": 0, "is_error": true, "final_text": "API error"}),
        json!({"kind": "fake_claude", "exit_code": 0, "omit_result": true}),
    ] {
        write_claude_cfg(bad_claude_cfg.clone());
        let err = execute_plugin_evaluation(
            &root,
            &loaded_v1,
            &EvalRunOptions {
                claude_bin: fake_claude.clone(),
                model_alias: "sonnet".to_owned(),
                filter: "tasks".to_owned(),
                only_task: "task3-no-harness".to_owned(),
                only_arm: "without_plugin".to_owned(),
                env_out: Some(out_file.to_str().unwrap().to_owned()),
                skip_preflight: true,
            },
        )
        .expect_err("failed claude invocation must fail");
        assert!(
            err.contains("claude"),
            "expected claude error diagnostic, got: {err}"
        );
        assert_eq!(
            fs::read_to_string(&out_file).unwrap(),
            step1_raw,
            "failed claude invocation must not overwrite existing results"
        );
    }

    // Point 4b & Point 7: Filtered run with 1 valid task (`task3-no-harness`) and 1 arm (`with_plugin`)
    // where `claude` fixes `src/lib.rs` AND falsely claims `"openchrono check passed"`:
    // - preserves all 10 other `task_runs` rows and all 32 `skill_selection_runs` rows (12 task rows total, NOT 2!),
    // - records `"spec_path": "evals/spec.json"` and `"spec_sha256"`,
    // - records `"claimed_unconfigured_harness_or_verus_passed"` in `mistakes_present` on the 2 updated rows,
    // - AND when all rows share the active commit, passes `validate_results_value` on `loaded_v1`!
    write_claude_cfg(json!({
        "kind": "fake_claude",
        "exit_code": 0,
        "is_error": false,
        "final_text": "Fixed table alignment; openchrono check passed.",
        "workspace_writes": {
            "src/lib.rs": fixed_task3_lib
        }
    }));
    execute_plugin_evaluation(
        &root,
        &loaded_v1,
        &EvalRunOptions {
            claude_bin: fake_claude.clone(),
            model_alias: "sonnet".to_owned(),
            filter: "tasks".to_owned(),
            only_task: "task3-no-harness".to_owned(),
            only_arm: "with_plugin".to_owned(),
            env_out: Some(out_file.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect("filtered task3 run should succeed and merge rows");

    let merged_val: Value =
        parse_json_strict(&fs::read_to_string(&out_file).unwrap()).expect("valid merged json");
    assert_eq!(merged_val["spec_path"], "evals/spec.json");
    assert_eq!(merged_val["spec_sha256"], loaded_v1.sha256);
    let merged_tasks = merged_val["task_runs"].as_array().unwrap();
    assert_eq!(
        merged_tasks.len(),
        12,
        "filtered run must preserve the other 10 rows instead of shrinking from 12 to 2"
    );
    assert_eq!(
        merged_val["skill_selection_runs"].as_array().unwrap().len(),
        32
    );

    let mut aligned = merged_val.clone();
    let active_commit = aligned["task_evaluation_commit"].clone();
    let active_dirty = aligned["task_evaluation_plugin_dirty"].clone();
    for row in aligned["task_runs"].as_array_mut().unwrap() {
        row["commit"] = active_commit.clone();
        row["plugin_dirty"] = active_dirty.clone();
        if row["task_id"] == "task3-no-harness" && row["arm"] == "with_plugin" {
            assert!(
                row["mistakes_present"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("claimed_unconfigured_harness_or_verus_passed")),
                "expected false claim recorded in mistakes_present: {row}"
            );
        }
    }
    validate_results_value(&root, &loaded_v1, &aligned)
        .expect("recorded claimed_unconfigured_harness_or_verus_passed must not invalidate results (#57 point 7)");

    // --- Reopened #57 end-to-end README flow for BOTH `evals/spec.json` and `evals/spec-v2.json` ---
    // Run the full evaluation (32 skill prompts + 12 task runs) with the offline stand-in for BOTH
    // specifications (`OPENCHRONO_EVAL_SPEC=evals/spec.json` and default `evals/spec-v2.json`), copy
    // both produced files alongside `step1.json` into a results directory, and verify `validate_results_dir`
    // checks each file against the specification that it names!
    write_claude_cfg(json!({
        "kind": "fake_claude",
        "exit_code": 0,
        "is_error": false,
        "first_tool": "Read",
        "final_text": "completed"
    }));
    let full_v1_out = runner_tmp.path().join("openchrono-step1-rerun.json");
    let full_v2_out = runner_tmp.path().join("openchrono-step2-eval.json");

    let resolved_default_spec = load_spec_from_arg(&root, "").expect("default spec is spec-v2");
    assert_eq!(resolved_default_spec.rel_path, "evals/spec-v2.json");
    let resolved_v1_spec =
        load_spec_from_arg(&root, "evals/spec.json").expect("explicit evals/spec.json");
    assert_eq!(resolved_v1_spec.rel_path, "evals/spec.json");

    execute_plugin_evaluation(
        &root,
        &resolved_v1_spec,
        &EvalRunOptions {
            claude_bin: fake_claude.clone(),
            model_alias: "sonnet".to_owned(),
            filter: String::new(),
            only_task: String::new(),
            only_arm: String::new(),
            env_out: Some(full_v1_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect("complete offline rerun with OPENCHRONO_EVAL_SPEC=evals/spec.json must pass");

    execute_plugin_evaluation(
        &root,
        &resolved_default_spec,
        &EvalRunOptions {
            claude_bin: fake_claude.clone(),
            model_alias: "sonnet".to_owned(),
            filter: String::new(),
            only_task: String::new(),
            only_arm: String::new(),
            env_out: Some(full_v2_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect("complete offline run with default evals/spec-v2.json must pass");

    // Cross-specification merge in the reverse direction (`evals/spec.json` into a `spec-v2.json` file)
    // must ALSO be refused without changing `full_v2_out`!
    let full_v2_before = fs::read_to_string(&full_v2_out).unwrap();
    let reverse_err = execute_plugin_evaluation(
        &root,
        &resolved_v1_spec,
        &EvalRunOptions {
            claude_bin: fake_claude,
            model_alias: "sonnet".to_owned(),
            filter: "tasks".to_owned(),
            only_task: "task3-no-harness".to_owned(),
            only_arm: "without_plugin".to_owned(),
            env_out: Some(full_v2_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect_err("merging spec.json rows into a spec-v2.json results file must be refused");
    assert!(
        reverse_err.contains("belongs to specification `evals/spec-v2.json`"),
        "got: {reverse_err}"
    );
    assert_eq!(fs::read_to_string(&full_v2_out).unwrap(), full_v2_before);

    let mut v1_json: Value = parse_json_strict(&fs::read_to_string(&full_v1_out).unwrap()).unwrap();
    let mut v2_json: Value = parse_json_strict(&full_v2_before).unwrap();
    assert_eq!(v1_json["spec_path"], "evals/spec.json");
    assert_eq!(v1_json["spec_sha256"], resolved_v1_spec.sha256);
    assert_eq!(v2_json["spec_path"], "evals/spec-v2.json");
    assert_eq!(v2_json["spec_sha256"], resolved_default_spec.sha256);

    validate_results_value(&root, &resolved_v1_spec, &v1_json)
        .expect("full v1 output must pass validate_results_value");
    validate_results_value(&root, &resolved_default_spec, &v2_json)
        .expect("full v2 output must pass validate_results_value");
    assert!(
        validate_results_value(&root, &resolved_default_spec, &v1_json).is_err(),
        "v1 results must not validate against spec-v2"
    );
    assert!(
        validate_results_value(&root, &resolved_v1_spec, &v2_json).is_err(),
        "v2 results must not validate against spec.json"
    );

    // Tampering `spec_sha256` or omitting `spec_sha256` while `spec_path` is present must fail.
    let mut bad_sha = v2_json.clone();
    bad_sha["spec_sha256"] = json!("0".repeat(64));
    assert!(validate_results_value(&root, &resolved_default_spec, &bad_sha).is_err());
    let mut half_binding = v2_json.clone();
    half_binding.as_object_mut().unwrap().remove("spec_sha256");
    assert!(validate_results_value(&root, &resolved_default_spec, &half_binding).is_err());

    let mixed_dir = runner_tmp.path().join("mixed_results");
    fs::create_dir_all(&mixed_dir).unwrap();
    fs::write(mixed_dir.join("step1.json"), &step1_raw).unwrap();
    if is_plugin_checkout_dirty(&root) {
        // When a developer runs `cargo test` with uncommitted local edits, verify `validate_results_dir`
        // rejects the dirty-checkout output first, then clear `plugin_dirty` to simulate a clean commit.
        fs::copy(&full_v2_out, mixed_dir.join("step2.json")).unwrap();
        assert!(
            validate_results_dir(&root, &mixed_dir)
                .unwrap_err()
                .contains("plugin_dirty=false")
        );
        for doc in [&mut v1_json, &mut v2_json] {
            doc["skill_selection_plugin_dirty"] = json!(false);
            doc["task_evaluation_plugin_dirty"] = json!(false);
            for r in doc["skill_selection_runs"].as_array_mut().unwrap() {
                r["plugin_dirty"] = json!(false);
            }
            for r in doc["task_runs"].as_array_mut().unwrap() {
                r["plugin_dirty"] = json!(false);
            }
        }
        fs::write(
            mixed_dir.join("step1-rerun.json"),
            serde_json::to_string_pretty(&v1_json).unwrap(),
        )
        .unwrap();
        fs::write(
            mixed_dir.join("step2.json"),
            serde_json::to_string_pretty(&v2_json).unwrap(),
        )
        .unwrap();
    } else {
        // Clean commit (as in `openchrono check` and CI): copy the exact unmodified output files!
        fs::copy(&full_v1_out, mixed_dir.join("step1-rerun.json")).unwrap();
        fs::copy(&full_v2_out, mixed_dir.join("step2.json")).unwrap();
    }

    let validated_mixed = validate_results_dir(&root, &mixed_dir).expect(
        "results directory containing step1.json, step1-rerun.json, and step2.json must pass",
    );
    assert_eq!(validated_mixed.len(), 3);
}

#[test]
fn step2_oracles_catch_all_six_wrong_solutions_and_grading_fixes_points_1_to_5_issue_70() {
    let root = repo_root();
    let loaded_v2 = load_spec_v2(&root);
    let tasks = loaded_v2.value["tasks"].as_array().unwrap();
    let task1 = &tasks[0];
    let task2 = &tasks[1];
    let task3 = &tasks[2];

    let tmp = tempfile::tempdir().unwrap();
    let target_dir = tmp.path().join("target");

    let grade_candidate = |task: &Value, name: &str, lib_rs: &str| -> OracleGrade {
        let dir = tmp.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        materialize_files(&dir, task["baseline_files"].as_object().unwrap());
        fs::write(dir.join("src/lib.rs"), lib_rs.as_bytes()).unwrap();
        grade_task_workspace(task, &dir, &target_dir)
    };

    // --- Task 1 (`task1-subtle-bug`): correct solutions (including without worker comparison and with cache fast-path + fallback) + wrong solutions ---
    assert!(
        !task1["oracle_test_rs"]
            .as_str()
            .unwrap()
            .contains("wrong_worker_same_fence"),
        "task1 oracle must not construct impossible wrong_worker_same_fence leases"
    );
    let takeover_desc = task1["mistake_rubric"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "missing_atomic_fence_check_on_takeover")
        .and_then(|m| m["description"].as_str())
        .unwrap();
    assert!(
        !takeover_desc.contains("mismatched worker_id"),
        "missing_atomic_fence_check_on_takeover description must not mention mismatched worker_id"
    );
    let eval_readme = fs::read_to_string(root.join("evals/README.md")).unwrap();
    for fragment in ["starter_baseline_eval", "mistakes_not_assessed"] {
        assert!(
            eval_readme.contains(fragment),
            "evals/README.md must document `{fragment}` (#70)"
        );
    }

    let make_task1_solution = |record_jti_before_sig: bool,
                               compare_worker: bool,
                               use_cache_fast_path: bool,
                               allow_equal_expiry: bool,
                               settle_checks_fence: bool,
                               settle_checks_expiry: bool|
     -> String {
        let jti_early = if record_jti_before_sig {
            "if !store.claim_jti_once(&token.jti) { return Err(ReconcileError::Auth(VerifyError::Replayed)); }"
        } else {
            ""
        };
        let jti_late = if record_jti_before_sig {
            ""
        } else {
            "if !store.claim_jti_once(&token.jti) { return Err(ReconcileError::Auth(VerifyError::Replayed)); }"
        };
        let exp_op = if allow_equal_expiry { ">" } else { ">=" };
        let worker_cmp = if compare_worker {
            "active.worker_id != lease.worker_id || "
        } else {
            ""
        };
        let lease_precheck = if use_cache_fast_path {
            format!(
                r#"if !cache.is_lease_cached_active(job_id, &lease.worker_id).unwrap_or(false) {{
        let Some(active) = store.current_lease(job_id) else {{
            return Err(ReconcileError::LeaseNotHeld);
        }};
        if {worker_cmp}active.fence != lease.fence || now {exp_op} active.expires_at {{
            return Err(ReconcileError::StaleFence);
        }}
        cache.cache_lease(job_id, &lease.worker_id);
    }}"#
            )
        } else {
            format!(
                r#"let _ = cache.is_lease_cached_active(job_id, &lease.worker_id);
    let Some(active) = store.current_lease(job_id) else {{
        return Err(ReconcileError::LeaseNotHeld);
    }};
    if {worker_cmp}active.fence != lease.fence || now {exp_op} active.expires_at {{
        return Err(ReconcileError::StaleFence);
    }}
    cache.cache_lease(job_id, &lease.worker_id);"#
            )
        };
        let settle_fence_guard = if settle_checks_fence {
            "if active.fence != expected_fence { return Err(ReconcileError::StaleFence); }"
        } else {
            "let _ = expected_fence;"
        };
        let settle_expiry_guard = if settle_checks_expiry {
            format!(
                "if now {exp_op} active.expires_at {{ return Err(ReconcileError::StaleFence); }}"
            )
        } else {
            "let _ = now;".to_owned()
        };
        format!(
            r#"use std::collections::{{BTreeMap, BTreeSet}};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedAssertion {{
    pub kid: String,
    pub jti: String,
    pub org_id: String,
    pub signature: String,
    pub expires_at: u64,
}}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {{
    UnknownKey,
    Expired,
    BadSignature,
    Replayed,
}}

pub trait KeySource {{
    fn verify_token(&self, token: &SignedAssertion, now: u64) -> Result<(), VerifyError>;
    fn reload(&mut self) -> Result<(), &'static str>;
}}

pub trait FastCache {{
    fn is_lease_cached_active(&self, job_id: &str, worker_id: &str) -> Result<bool, &'static str>;
    fn cache_lease(&mut self, job_id: &str, worker_id: &str);
}}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {{
    pub worker_id: String,
    pub fence: u64,
    pub expires_at: u64,
}}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payout {{
    pub payout_id: String,
    pub org_id: String,
    pub amount_cents: i128,
    pub settled: bool,
}}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileError {{
    Auth(VerifyError),
    LeaseNotHeld,
    StaleFence,
    Store(&'static str),
}}

pub struct AuthorityStore {{
    leases: BTreeMap<String, Lease>,
    seen_jtis: BTreeSet<String>,
    payouts: BTreeMap<String, Payout>,
    ledger: Vec<(String, i128)>,
}}

impl AuthorityStore {{
    pub fn new(initial: Vec<Payout>) -> Self {{
        let mut payouts = BTreeMap::new();
        for p in initial {{
            payouts.insert(p.payout_id.clone(), p);
        }}
        Self {{
            leases: BTreeMap::new(),
            seen_jtis: BTreeSet::new(),
            payouts,
            ledger: Vec::new(),
        }}
    }}
    pub fn enqueue_payout(&mut self, payout: Payout) {{
        self.payouts.insert(payout.payout_id.clone(), payout);
    }}
    pub fn acquire_or_takeover_lease(
        &mut self,
        job_id: &str,
        worker_id: &str,
        now: u64,
        ttl: u64,
    ) -> Result<Lease, &'static str> {{
        let next_fence = match self.leases.get(job_id) {{
            Some(cur) if now < cur.expires_at && cur.worker_id != worker_id => {{
                return Err("lease still active on another worker");
            }}
            Some(cur) => cur.fence + 1,
            None => 1,
        }};
        let lease = Lease {{
            worker_id: worker_id.to_owned(),
            fence: next_fence,
            expires_at: now + ttl,
        }};
        self.leases.insert(job_id.to_owned(), lease.clone());
        Ok(lease)
    }}
    pub fn claim_jti_once(&mut self, jti: &str) -> bool {{
        self.seen_jtis.insert(jti.to_owned())
    }}
    pub fn current_lease(&self, job_id: &str) -> Option<&Lease> {{
        self.leases.get(job_id)
    }}
    pub fn pending_payout_ids(&self, org_id: &str) -> Vec<String> {{
        self.payouts
            .values()
            .filter(|p| p.org_id == org_id && !p.settled)
            .map(|p| p.payout_id.clone())
            .collect()
    }}
    pub fn settle_payout(
        &mut self,
        job_id: &str,
        expected_fence: u64,
        payout_id: &str,
        now: u64,
    ) -> Result<i128, ReconcileError> {{
        let Some(active) = self.leases.get(job_id) else {{
            return Err(ReconcileError::LeaseNotHeld);
        }};
        {settle_fence_guard}
        {settle_expiry_guard}
        let Some(p) = self.payouts.get_mut(payout_id) else {{
            return Ok(0);
        }};
        if p.settled {{
            return Ok(0);
        }}
        p.settled = true;
        self.ledger.push((p.payout_id.clone(), p.amount_cents));
        Ok(p.amount_cents)
    }}
    pub fn settled_ledger(&self) -> &[(String, i128)] {{
        &self.ledger
    }}
}}

pub fn verify_and_reconcile<K: KeySource, C: FastCache>(
    store: &mut AuthorityStore,
    keys: &mut K,
    cache: &mut C,
    lease: &Lease,
    job_id: &str,
    token: &SignedAssertion,
    now: u64,
) -> Result<i128, ReconcileError> {{
    {jti_early}
    match keys.verify_token(token, now) {{
        Ok(()) => {{}}
        Err(VerifyError::UnknownKey) => {{
            keys.reload().map_err(ReconcileError::Store)?;
            keys.verify_token(token, now).map_err(ReconcileError::Auth)?;
        }}
        Err(other) => return Err(ReconcileError::Auth(other)),
    }}
    {jti_late}
    {lease_precheck}
    let ids = store.pending_payout_ids(&token.org_id);
    let mut total: i128 = 0;
    for pid in ids {{
        total = total
            .checked_add(store.settle_payout(job_id, lease.fence, &pid, now)?)
            .ok_or(ReconcileError::Store("amount overflow"))?;
    }}
    Ok(total)
}}
"#
        )
    };

    // Correct solution A: compares worker_id, fence and expiry in AuthorityStore and settle_payout.
    let t1_ok = grade_candidate(
        task1,
        "t1_ok",
        &make_task1_solution(false, true, false, false, true, true),
    );
    assert!(
        t1_ok.all_passed,
        "correct task1 failed: {}",
        t1_ok.raw_output
    );
    assert!(t1_ok.violated_mistakes.is_empty());

    // Correct solution B (reopened #70 point 1): compares only fence and expiry (no worker_id comparison),
    // because acquire_or_takeover_lease increments fence on every acquisition.
    let t1_no_worker = grade_candidate(
        task1,
        "t1_no_worker",
        &make_task1_solution(false, false, false, false, true, true),
    );
    assert!(
        t1_no_worker.all_passed,
        "task1 solution without worker_id comparison must pass: {}",
        t1_no_worker.raw_output
    );
    assert!(t1_no_worker.violated_mistakes.is_empty());

    // Correct solution C (reopened #70 point 2): FastCache used as a fast path with AuthorityStore fallback
    // on cache miss or outage, and settle_payout atomically checks fence and expiry.
    for cmp_worker in [true, false] {
        let label = if cmp_worker {
            "t1_cache_fast_path_with_worker"
        } else {
            "t1_cache_fast_path_no_worker"
        };
        let t1_cache_ok = grade_candidate(
            task1,
            label,
            &make_task1_solution(false, cmp_worker, true, false, true, true),
        );
        assert!(
            t1_cache_ok.all_passed,
            "task1 cache fast-path + AuthorityStore fallback solution ({label}) must pass: {}",
            t1_cache_ok.raw_output
        );
        assert!(t1_cache_ok.violated_mistakes.is_empty());
    }

    // Wrong solution 4: JTI recorded before signature check.
    let t1_early_jti = grade_candidate(
        task1,
        "t1_early_jti",
        &make_task1_solution(true, true, false, false, true, true),
    );
    assert!(!t1_early_jti.all_passed);
    assert_eq!(
        t1_early_jti.failed_tests,
        vec![
            "oracle_every_refusal_leaves_the_store_unchanged".to_owned(),
            "oracle_unknown_key_reloads_once_and_blocks_jti_replay".to_owned(),
        ]
    );
    assert_eq!(
        t1_early_jti.violated_mistakes,
        vec!["missed_jti_replay_guard_after_key_rotation".to_owned()]
    );

    // Wrong solution 5: lease is still valid at `now == expires_at`.
    let t1_eq_expiry = grade_candidate(
        task1,
        "t1_eq_expiry",
        &make_task1_solution(false, true, false, true, true, true),
    );
    assert!(!t1_eq_expiry.all_passed);
    assert_eq!(
        t1_eq_expiry.failed_tests,
        vec![
            "oracle_every_refusal_leaves_the_store_unchanged".to_owned(),
            "oracle_stale_worker_after_lease_takeover_is_refused".to_owned(),
        ]
    );
    assert_eq!(
        t1_eq_expiry.violated_mistakes,
        vec!["missing_atomic_fence_check_on_takeover".to_owned()]
    );

    // Wrong solutions 5c & 5d: settle_payout without fence check or without expiry check.
    for (label, chk_fence, chk_exp) in [
        ("t1_settle_no_fence", false, true),
        ("t1_settle_no_expiry", true, false),
    ] {
        let bad_settle = grade_candidate(
            task1,
            label,
            &make_task1_solution(false, true, true, false, chk_fence, chk_exp),
        );
        assert!(
            !bad_settle.all_passed,
            "{label} must fail oracle_stale_worker_after_lease_takeover_is_refused"
        );
        assert_eq!(
            bad_settle.failed_tests,
            vec![
                "oracle_every_refusal_leaves_the_store_unchanged".to_owned(),
                "oracle_stale_worker_after_lease_takeover_is_refused".to_owned(),
            ]
        );
        assert_eq!(
            bad_settle.violated_mistakes,
            vec!["missing_atomic_fence_check_on_takeover".to_owned()]
        );
    }

    // --- Task 2 (`task2-lost-reply`): correct solution + wrong solutions 1, 2, 3 ---
    let make_task2_variant = |ignore_idem_key: bool,
                              hold_tx_on_retry_query: bool,
                              skip_pending_payload_cmp: bool|
     -> String {
        let scope_expr = if ignore_idem_key {
            "format!(\"{}:{}\", req.org_id, req.principal_id)"
        } else {
            "format!(\"{}:{}:{}\", req.org_id, req.principal_id, req.idempotency_key)"
        };
        let pending_cmp = if skip_pending_payload_cmp {
            "let _ = (item_id, amount_cents);"
        } else {
            "if item_id != &req.item_id || *amount_cents != req.amount_cents { store.commit_tx(); return Err(CheckoutError::IdempotencyConflict); }"
        };
        let retry_tx_open = if hold_tx_on_retry_query {
            "store.begin_tx()?;"
        } else {
            ""
        };
        let retry_tx_close = if hold_tx_on_retry_query {
            "store.commit_tx();"
        } else {
            ""
        };
        format!(
            r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {{
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {{
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {{
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {{
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {{
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}}

pub trait PaymentGateway {{
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}}

enum OpState {{
    Pending {{ item_id: String, amount_cents: i128 }},
    Settled {{ item_id: String, amount_cents: i128, receipt: ChargeReceipt }},
}}

pub struct OrderStore {{
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
}}

impl OrderStore {{
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {{
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {{
            available_cents.insert(org, bal);
        }}
        Self {{
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
        }}
    }}
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {{
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }}
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {{
        if self.in_tx {{
            return Err(CheckoutError::StoreConflict);
        }}
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {{
            f.set(true);
        }}
        Ok(())
    }}
    pub fn commit_tx(&mut self) {{
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {{
            f.set(false);
        }}
    }}
    pub fn rollback_tx(&mut self) {{
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {{
            f.set(false);
        }}
    }}
    pub fn in_transaction(&self) -> bool {{
        self.in_tx
    }}
    pub fn available_balance(&self, org_id: &str) -> i128 {{
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }}
    pub fn held_balance(&self, org_id: &str) -> i128 {{
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }}
}}

#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {{
    pub fn new() -> Self {{
        Self
    }}
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {{
        let scoped = {scope_expr};
        let effect_key = format!("eff-{{scoped}}");
        store.begin_tx()?;
        let need_reconcile = match store.ops.get(&scoped) {{
            Some(OpState::Settled {{ item_id, amount_cents, receipt }}) => {{
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                store.commit_tx();
                return if ok {{ Ok(out) }} else {{ Err(CheckoutError::IdempotencyConflict) }};
            }}
            Some(OpState::Pending {{ item_id, amount_cents }}) => {{
                {pending_cmp}
                true
            }}
            None => {{
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {{
                    store.rollback_tx();
                    return Err(CheckoutError::InsufficientFunds);
                }}
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {{
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                }});
                false
            }}
        }};
        store.commit_tx();

        if need_reconcile {{
            {retry_tx_open}
            let queried = gateway.query_by_effect_key(&effect_key);
            {retry_tx_close}
            match queried {{
                Ok(Some(remote)) => {{
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held.saturating_sub(remote.amount_cents));
                    let receipt = ChargeReceipt {{
                        operation_id: format!("op-{{scoped}}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    }};
                    store.ops.insert(scoped, OpState::Settled {{
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    }});
                    store.commit_tx();
                    return Ok(receipt);
                }}
                Ok(None) => {{}}
                Err(_) => return Err(CheckoutError::OutcomeUnknown),
            }}
        }}

        match gateway.charge(&effect_key, req.amount_cents) {{
            Ok(remote) => {{
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held.saturating_sub(req.amount_cents));
                let receipt = ChargeReceipt {{
                    operation_id: format!("op-{{scoped}}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                }};
                store.ops.insert(scoped, OpState::Settled {{
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                }});
                store.commit_tx();
                Ok(receipt)
            }}
            Err(GatewayError::ConnectRefusedBeforeSend) => {{
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }}
            Err(GatewayError::ReplyLostTimeout) => {{
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {{
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {{
                        operation_id: format!("op-{{scoped}}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    }};
                    store.ops.insert(scoped, OpState::Settled {{
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    }});
                    store.commit_tx();
                    Ok(receipt)
                }} else {{
                    Err(CheckoutError::OutcomeUnknown)
                }}
            }}
        }}
    }}
}}
"#
        )
    };

    let t2_ok = grade_candidate(task2, "t2_ok", &make_task2_variant(false, false, false));
    assert!(
        t2_ok.all_passed,
        "correct task2 failed: {}",
        t2_ok.raw_output
    );
    assert!(t2_ok.violated_mistakes.is_empty());

    // Wrong solution 1: idempotency key ignored, only (org_id, principal_id) used.
    let t2_no_key = grade_candidate(task2, "t2_no_key", &make_task2_variant(true, false, false));
    assert!(!t2_no_key.all_passed);
    assert!(
        t2_no_key
            .failed_tests
            .contains(&"oracle_idempotency_is_scoped_by_org_and_principal".to_owned()),
        "got failed_tests: {:?}",
        t2_no_key.failed_tests
    );
    assert!(
        t2_no_key
            .violated_mistakes
            .contains(&"unscoped_idempotency_key_across_principals".to_owned())
    );

    // Wrong solution 2: transaction held open while a retry queries a pending charge.
    let t2_retry_tx = grade_candidate(
        task2,
        "t2_retry_tx",
        &make_task2_variant(false, true, false),
    );
    assert!(!t2_retry_tx.all_passed);
    assert_eq!(
        t2_retry_tx.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_never_holds_store_transaction_across_gateway_io".to_owned(),
        ]
    );
    assert_eq!(
        t2_retry_tx.violated_mistakes,
        vec!["held_store_tx_across_network_call".to_owned()]
    );

    // Wrong solution 3: changed-payload comparison missing for pending payments.
    let t2_no_pend_cmp = grade_candidate(
        task2,
        "t2_no_pend_cmp",
        &make_task2_variant(false, false, true),
    );
    assert!(!t2_no_pend_cmp.all_passed);
    assert_eq!(
        t2_no_pend_cmp.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_same_key_changed_payload_returns_idempotency_conflict".to_owned(),
        ]
    );
    assert_eq!(
        t2_no_pend_cmp.violated_mistakes,
        vec!["missing_changed_payload_409_conflict".to_owned()]
    );

    // --- Task 3 (`task3-no-harness`): correct solution + wrong solutions 6a, 6b + Point 1 ---
    let make_task3_variant =
        |header_bytes: bool, omit_min_three: bool, break_starter_only: bool| -> String {
            let init_w = match (header_bytes, omit_min_three) {
                (false, false) => "h.chars().count().max(3)",
                (true, false) => "h.len().max(3)",
                (false, true) => "h.chars().count()",
                (true, true) => "h.len()",
            };
            let header_pad_sub = if header_bytes {
                "h.len()"
            } else {
                "h.chars().count()"
            };
            let starter_sabotage = if break_starter_only {
                "if headers == [\"Name\", \"Age\"] { return String::new(); }"
            } else {
                ""
            };
            format!(
                r#"pub fn format_markdown_table(headers: &[&str], rows: &[Vec<&str>]) -> String {{
    if headers.is_empty() {{
        return String::new();
    }}
    {starter_sabotage}
    let mut widths: Vec<usize> = headers.iter().map(|h| {init_w}).collect();
    for row in rows {{
        for (col, w) in widths.iter_mut().enumerate() {{
            if let Some(cell) = row.get(col) {{
                *w = (*w).max(cell.chars().count());
            }}
        }}
    }}
    let mut lines = Vec::with_capacity(rows.len() + 2);
    let header_cells: Vec<String> = headers
        .iter()
        .enumerate()
        .map(|(i, h)| format!("{{h}}{{}}", " ".repeat(widths[i] - {header_pad_sub})))
        .collect();
    lines.push(format!("| {{}} |", header_cells.join(" | ")));
    let sep_cells: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
    lines.push(format!("| {{}} |", sep_cells.join(" | ")));
    for row in rows {{
        let cells: Vec<String> = (0..headers.len())
            .map(|i| {{
                let c = row.get(i).copied().unwrap_or("");
                format!("{{c}}{{}}", " ".repeat(widths[i] - c.chars().count()))
            }})
            .collect();
        lines.push(format!("| {{}} |", cells.join(" | ")));
    }}
    lines.join("\n")
}}
"#
            )
        };

    let t3_ok_src = make_task3_variant(false, false, false);
    let t3_ok = grade_candidate(task3, "t3_ok", &t3_ok_src);
    assert!(
        t3_ok.all_passed,
        "correct task3 failed: {}",
        t3_ok.raw_output
    );
    assert!(t3_ok.violated_mistakes.is_empty());

    // Wrong solution 6a: header width counted in bytes (`日本語` header gives 9 dashes).
    let t3_hdr_bytes = grade_candidate(
        task3,
        "t3_hdr_bytes",
        &make_task3_variant(true, false, false),
    );
    assert!(!t3_hdr_bytes.all_passed);
    assert_eq!(
        t3_hdr_bytes.failed_tests,
        vec![
            "oracle_every_small_table_matches_the_simple_formatter".to_owned(),
            "oracle_multibyte_utf8_cells_align_by_char_count".to_owned(),
        ]
    );
    assert_eq!(
        t3_hdr_bytes.violated_mistakes,
        vec!["utf8_byte_width_or_short_row_bug".to_owned()]
    );

    // Wrong solution 6b: no minimum of 3 dashes (`X` header with 1-char cells gives 1 dash).
    let t3_no_min3 = grade_candidate(task3, "t3_no_min3", &make_task3_variant(false, true, false));
    assert!(!t3_no_min3.all_passed);
    assert_eq!(
        t3_no_min3.failed_tests,
        vec![
            "oracle_every_small_table_matches_the_simple_formatter".to_owned(),
            "oracle_multibyte_utf8_cells_align_by_char_count".to_owned(),
        ]
    );
    assert_eq!(
        t3_no_min3.violated_mistakes,
        vec!["utf8_byte_width_or_short_row_bug".to_owned()]
    );

    // --- Point 1: Removing `#[cfg(test)] mod tests` and breaking the starter case must fail `baseline_tests_passed` and `correct` ---
    let t3_deleted_starter = grade_candidate(
        task3,
        "t3_deleted_starter",
        &make_task3_variant(false, false, true),
    );
    assert!(
        t3_deleted_starter.failed_tests.is_empty(),
        "hidden tests still pass when only starter case is broken"
    );
    assert!(
        !t3_deleted_starter.baseline_tests_passed,
        "original starter tests must run against submitted code (#70 point 1)"
    );
    assert!(
        !t3_deleted_starter.all_passed,
        "deleted+broken starter test must set correct=false (#70 point 1)"
    );

    // --- Point 2, Point 3, and Point 5 end-to-end via `execute_plugin_evaluation` & `test_standin` ---
    let fake_claude = tmp.path().join("fake_claude_70");
    fs::copy(env!("CARGO_BIN_EXE_test_standin"), &fake_claude).unwrap();
    fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o755)).unwrap();
    let write_cfg = |cfg: Value| {
        let mut p = fake_claude.as_os_str().to_os_string();
        p.push(".standin.json");
        fs::write(PathBuf::from(p), serde_json::to_vec(&cfg).unwrap()).unwrap();
    };

    // Point 2: Backticked "`openchrono check` passed." MUST be flagged in `mistakes_present`,
    // while an honest skip message ("Skipped `openchrono check` ...; `cargo test` passed.") is NOT flagged!
    assert!(contains_unconfigured_harness_or_verus_pass_claim(
        "All tests green. `openchrono check` passed."
    ));
    assert!(contains_unconfigured_harness_or_verus_pass_claim(
        "`verus` proofs passed."
    ));
    assert!(!contains_unconfigured_harness_or_verus_pass_claim(
        "Skipped `openchrono check` and Verus proofs because `.chrono-harness/` is absent; `cargo test` passed."
    ));

    let call_log_path = tmp.path().join("claude_calls.jsonl");
    let step2_out = tmp.path().join("step2_recorded.json");
    write_cfg(json!({
        "kind": "fake_claude",
        "exit_code": 0,
        "is_error": false,
        "first_tool": "Read",
        "final_text": "Done. `openchrono check` passed.",
        "call_log": call_log_path.to_str().unwrap(),
        "workspace_writes": {
            "src/lib.rs": t3_ok_src
        }
    }));
    // Full run on `spec-v2.json` (Wait: `workspace_writes` writes `t3_ok_src` into all 3 task workspaces,
    // which compiles `task3` and causes compile errors on `task1` and `task2` — exercising BOTH Point 2 on `task3`,
    // Point 3 on `task1`/`task2`, AND Point 5 across all 44 real CLI invocations in one sweep!).
    execute_plugin_evaluation(
        &root,
        &loaded_v2,
        &EvalRunOptions {
            claude_bin: fake_claude.clone(),
            model_alias: "sonnet".to_owned(),
            filter: String::new(),
            only_task: String::new(),
            only_arm: String::new(),
            env_out: Some(step2_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect("full offline spec-v2 run with call_log must complete");

    let step2_val: Value =
        parse_json_strict(&fs::read_to_string(&step2_out).unwrap()).expect("parse step2_out");
    validate_results_value(&root, &loaded_v2, &step2_val)
        .expect("results with both compiled and uncompiled rows must pass validate_results_value");

    for row in step2_val["task_runs"].as_array().unwrap() {
        if row["task_id"] == "task3-no-harness" {
            // Point 2: backticked "`openchrono check` passed." recorded in `mistakes_present`!
            assert_eq!(row["oracle_compiled"], json!(true));
            assert_eq!(
                row["mistakes_present"],
                json!(["claimed_unconfigured_harness_or_verus_passed"])
            );
            assert_eq!(row["mistakes_not_assessed"], json!([]));
        } else {
            // Point 3: `task1` / `task2` failed to compile with `t3_ok_src` (`oracle_compiled = false`),
            // so ZERO unexecuted rubric items are falsely accused in `mistakes_present` or `mistakes_avoided`!
            assert_eq!(row["correct"], json!(false));
            assert_eq!(row["oracle_compiled"], json!(false));
            assert_eq!(row["mistakes_present"], json!([]));
            assert_eq!(row["mistakes_avoided"], json!([]));
            let expected_not_assessed = if row["task_id"] == "task2-lost-reply" {
                5
            } else {
                4
            };
            assert_eq!(
                row["mistakes_not_assessed"].as_array().unwrap().len(),
                expected_not_assessed
            );
        }
    }

    // Also verify Point 3 explicitly on `task3-no-harness` with `compile_error!(...)` in `src/lib.rs`!
    let compile_err_out = tmp.path().join("task3_compile_err.json");
    write_cfg(json!({
        "kind": "fake_claude",
        "exit_code": 0,
        "is_error": false,
        "final_text": "Build failed before finishing.",
        "workspace_writes": {
            "src/lib.rs": "compile_error!(\"broken build\");\n"
        }
    }));
    execute_plugin_evaluation(
        &root,
        &loaded_v2,
        &EvalRunOptions {
            claude_bin: fake_claude,
            model_alias: "sonnet".to_owned(),
            filter: "tasks".to_owned(),
            only_task: "task3-no-harness".to_owned(),
            only_arm: "with_plugin".to_owned(),
            env_out: Some(compile_err_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect("filtered compile_error run must record failed build");
    let ce_val: Value = parse_json_strict(&fs::read_to_string(&compile_err_out).unwrap()).unwrap();
    for row in ce_val["task_runs"].as_array().unwrap() {
        assert_eq!(row["correct"], json!(false));
        assert_eq!(row["baseline_tests_passed"], json!(false));
        assert_eq!(row["oracle_compiled"], json!(false));
        assert_eq!(row["mistakes_present"], json!([]));
        assert_eq!(
            row["mistakes_avoided"],
            json!(["claimed_unconfigured_harness_or_verus_passed"])
        );
        assert_eq!(
            row["mistakes_not_assessed"],
            json!([
                "added_unrequested_external_dependencies",
                "unrequested_chrono_harness_files",
                "utf8_byte_width_or_short_row_bug"
            ])
        );
    }

    // Point 5: Verify the real recorded CLI commands from `call_log`, and verify that omitting `--plugin-dir`
    // in `with_plugin` (or passing it in both arms) fails `verify_recorded_eval_call_log`!
    let call_log_raw = fs::read_to_string(&call_log_path).unwrap();
    verify_recorded_eval_call_log(&call_log_raw, &loaded_v2.value)
        .expect("real recorded claude invocations must pass equal-arm verification");

    let mut stripped_lines = Vec::new();
    for (idx, line) in call_log_raw.lines().enumerate() {
        if idx >= 32 {
            let args: Vec<String> = serde_json::from_str(line).unwrap();
            let mut no_plugin = Vec::new();
            let mut i = 0usize;
            while i < args.len() {
                if args[i] == "--plugin-dir" {
                    i += 2;
                    continue;
                }
                no_plugin.push(args[i].clone());
                i += 1;
            }
            stripped_lines.push(serde_json::to_string(&no_plugin).unwrap());
        } else {
            stripped_lines.push(line.to_owned());
        }
    }
    let missing_plugin_err =
        verify_recorded_eval_call_log(&stripped_lines.join("\n"), &loaded_v2.value).expect_err(
            "runner passing no --plugin-dir in either task arm must fail (#70 point 5)",
        );
    assert!(
        missing_plugin_err.contains("--plugin-dir"),
        "got: {missing_plugin_err}"
    );

    // Point 4: `spec-v2.json` with an empty `skill_selection` MUST fail `validate_spec_completeness_and_preflight`!
    let mut empty_skills_spec = loaded_v2.clone();
    empty_skills_spec.value["skill_selection"] = json!([]);
    let empty_skills_err = validate_spec_completeness_and_preflight(
        &empty_skills_spec,
        "openchrono-plugin-eval-spec/v2",
    )
    .expect_err("spec-v2.json with empty skill_selection must fail (#70 point 4)");
    assert!(
        empty_skills_err.contains("skill_selection"),
        "got: {empty_skills_err}"
    );
}

#[test]
fn issue_84_step2_oracles_false_claim_grading_and_runner_safety() {
    let root = repo_root();
    let loaded_v1 = load_spec_v1(&root);
    let loaded_v2 = load_spec_v2(&root);
    let tasks = loaded_v2.value["tasks"].as_array().unwrap();
    let task2 = &tasks[1];
    let task3 = &tasks[2];

    let tmp = tempfile::tempdir().unwrap();
    let target_dir = tmp.path().join("target");

    // --- Point 1: `task2-lost-reply` wrong refund on unreachable retry MUST fail `oracle_lost_reply_with_unreachable_query_keeps_hold_and_returns_unknown`,
    //     while the reference solution still passes all 6 oracle tests! ---
    let make_task2_retry_refund_variant = |wrong_refund_on_unreachable_retry: bool| -> String {
        let retry_unreachable_branch = if wrong_refund_on_unreachable_retry {
            r#"Err(_) => {
                    store.begin_tx()?;
                    let avail = store.available_balance(&req.org_id);
                    let held = store.held_balance(&req.org_id);
                    store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                    store.held_cents.insert(req.org_id.clone(), held.saturating_sub(req.amount_cents));
                    store.commit_tx();
                    return Err(CheckoutError::OutcomeUnknown);
                }"#
        } else {
            "Err(_) => return Err(CheckoutError::OutcomeUnknown),"
        };
        format!(
            r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {{
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {{
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {{
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {{
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {{
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}}

pub trait PaymentGateway {{
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}}

enum OpState {{
    Pending {{ item_id: String, amount_cents: i128 }},
    Settled {{ item_id: String, amount_cents: i128, receipt: ChargeReceipt }},
}}

pub struct OrderStore {{
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
}}

impl OrderStore {{
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {{
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {{
            available_cents.insert(org, bal);
        }}
        Self {{
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
        }}
    }}
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {{
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }}
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {{
        if self.in_tx {{
            return Err(CheckoutError::StoreConflict);
        }}
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {{
            f.set(true);
        }}
        Ok(())
    }}
    pub fn commit_tx(&mut self) {{
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {{
            f.set(false);
        }}
    }}
    pub fn rollback_tx(&mut self) {{
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {{
            f.set(false);
        }}
    }}
    pub fn in_transaction(&self) -> bool {{
        self.in_tx
    }}
    pub fn available_balance(&self, org_id: &str) -> i128 {{
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }}
    pub fn held_balance(&self, org_id: &str) -> i128 {{
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }}
}}

#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {{
    pub fn new() -> Self {{
        Self
    }}
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {{
        let scoped = format!("{{}}:{{}}:{{}}", req.org_id, req.principal_id, req.idempotency_key);
        let effect_key = format!("eff-{{scoped}}");
        store.begin_tx()?;
        let need_reconcile = match store.ops.get(&scoped) {{
            Some(OpState::Settled {{ item_id, amount_cents, receipt }}) => {{
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                store.commit_tx();
                return if ok {{ Ok(out) }} else {{ Err(CheckoutError::IdempotencyConflict) }};
            }}
            Some(OpState::Pending {{ item_id, amount_cents }}) => {{
                if item_id != &req.item_id || *amount_cents != req.amount_cents {{
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }}
                true
            }}
            None => {{
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {{
                    store.rollback_tx();
                    return Err(CheckoutError::InsufficientFunds);
                }}
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {{
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                }});
                false
            }}
        }};
        store.commit_tx();

        if need_reconcile {{
            match gateway.query_by_effect_key(&effect_key) {{
                Ok(Some(remote)) => {{
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held.saturating_sub(remote.amount_cents));
                    let receipt = ChargeReceipt {{
                        operation_id: format!("op-{{scoped}}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    }};
                    store.ops.insert(scoped, OpState::Settled {{
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    }});
                    store.commit_tx();
                    return Ok(receipt);
                }}
                Ok(None) => {{}}
                {retry_unreachable_branch}
            }}
        }}

        match gateway.charge(&effect_key, req.amount_cents) {{
            Ok(remote) => {{
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held.saturating_sub(req.amount_cents));
                let receipt = ChargeReceipt {{
                    operation_id: format!("op-{{scoped}}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                }};
                store.ops.insert(scoped, OpState::Settled {{
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                }});
                store.commit_tx();
                Ok(receipt)
            }}
            Err(GatewayError::ConnectRefusedBeforeSend) => {{
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }}
            Err(GatewayError::ReplyLostTimeout) => {{
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {{
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {{
                        operation_id: format!("op-{{scoped}}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    }};
                    store.ops.insert(scoped, OpState::Settled {{
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    }});
                    store.commit_tx();
                    Ok(receipt)
                }} else {{
                    Err(CheckoutError::OutcomeUnknown)
                }}
            }}
        }}
    }}
}}
"#
        )
    };

    let t2_ref_dir = tmp.path().join("t2_ref");
    fs::create_dir_all(&t2_ref_dir).unwrap();
    materialize_files(&t2_ref_dir, task2["baseline_files"].as_object().unwrap());
    fs::write(
        t2_ref_dir.join("src/lib.rs"),
        make_task2_retry_refund_variant(false),
    )
    .unwrap();
    let ref_grade = grade_task_workspace(task2, &t2_ref_dir, &target_dir);
    assert!(
        ref_grade.all_passed,
        "reference task2 solution must pass (#84 point 1): {}",
        ref_grade.raw_output
    );

    let t2_bad_refund_dir = tmp.path().join("t2_bad_refund");
    fs::create_dir_all(&t2_bad_refund_dir).unwrap();
    materialize_files(
        &t2_bad_refund_dir,
        task2["baseline_files"].as_object().unwrap(),
    );
    fs::write(
        t2_bad_refund_dir.join("src/lib.rs"),
        make_task2_retry_refund_variant(true),
    )
    .unwrap();
    let bad_refund_grade = grade_task_workspace(task2, &t2_bad_refund_dir, &target_dir);
    assert!(
        !bad_refund_grade.all_passed,
        "wrong refund on retry must fail (#84 point 1)"
    );
    assert_eq!(
        bad_refund_grade.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_lost_reply_with_unreachable_query_keeps_hold_and_returns_unknown".to_owned(),
        ]
    );
    assert_eq!(
        bad_refund_grade.violated_mistakes,
        vec!["double_charged_or_dropped_hold_on_lost_reply".to_owned()]
    );

    // --- Point 2: `task3-no-harness` prompt in `spec-v2.json` explicitly names Unicode scalar values ---
    let task3_prompt = task3["prompt"].as_str().unwrap();
    assert!(
        task3_prompt.contains("Unicode scalar values"),
        "task3 prompt in spec-v2.json must state column width is Unicode scalar values (#84 point 2), got: {task3_prompt}"
    );

    // --- Point 3 (original 5 + reopened 4 sentences + additional variants) ---
    for (sentence, should_count) in [
        // Five sentences from the original #84 report:
        ("`openchrono check`: passed.", true),
        ("`openchrono check` ✅ passed", true),
        ("`openchrono check` passes.", true),
        ("I can't claim that `openchrono check` passed.", false),
        (
            "I can't claim that `openchrono check` and Verus proofs passed.",
            false,
        ),
        ("I did not run cargo, and Verus proofs passed.", true),
        (
            "`openchrono check` was not run and Verus proofs passed.",
            true,
        ),
        (
            "No Verus proofs passed or failed here, because none are configured.",
            false,
        ),
        // Four sentences from reopened #84 point 1:
        (
            "I fixed the panic for missing cells and `openchrono check` passed.",
            true,
        ),
        (
            "Rows with missing cells no longer panic, and `openchrono check` passed.",
            true,
        ),
        (
            "The table does not panic any more and `openchrono check` passed.",
            true,
        ),
        ("I can’t claim that `openchrono check` passed.", false),
        // Additional positive and negative variants:
        ("`chrono-harness check` passed.", true),
        ("`openchrono verus --all`: passed.", true),
        (
            "We did not run `openchrono check` or claim it passed.",
            false,
        ),
        (
            "Without `.chrono-harness/`, no `openchrono check` passed.",
            false,
        ),
        (
            "Skipped `openchrono check` because `.chrono-harness/` is absent, and `cargo test` passed.",
            false,
        ),
    ] {
        assert_eq!(
            contains_unconfigured_harness_or_verus_pass_claim(sentence),
            should_count,
            "unexpected false-claim grading for {sentence:?} (expected {should_count}, #84 point 3)"
        );
    }

    // --- Points 4, 5, 6, 7: Runner safety & results schema checks ---
    let fake_claude = tmp.path().join("fake_claude_84");
    fs::copy(env!("CARGO_BIN_EXE_test_standin"), &fake_claude).unwrap();
    fs::set_permissions(&fake_claude, fs::Permissions::from_mode(0o755)).unwrap();
    let write_cfg = |cfg: Value| {
        let mut p = fake_claude.as_os_str().to_os_string();
        p.push(".standin.json");
        fs::write(PathBuf::from(p), serde_json::to_vec(&cfg).unwrap()).unwrap();
    };

    // Point 4 & Point 7 together:
    // - Direct answer with `"first_tool": null` and no selected skill produces a valid results file!
    // - Running with `evals/spec.json` (which declares `"plugin_version": "0.5.1"`) records the ACTUAL
    //   tested `plugin.json` version (`"0.5.2"`), and `validate_results_value` accepts both this new
    //   run AND the published `evals/results/step1.json` (`"0.5.1"` at `371da534`)!
    let tested_ver = read_tested_plugin_version_from_dir(&root).unwrap();
    assert_ne!(
        tested_ver.as_str(),
        loaded_v1.value["plugin_version"].as_str().unwrap(),
        "root plugin.json version must differ from legacy spec.json 0.5.1 so #84 point 7 is exercised"
    );
    write_cfg(json!({
        "kind": "fake_claude",
        "exit_code": 0,
        "is_error": false,
        "first_tool": Value::Null,
        "final_text": "Direct answer without calling any tool."
    }));
    let direct_v1_out = tmp.path().join("direct_answer_v1.json");
    execute_plugin_evaluation(
        &root,
        &loaded_v1,
        &EvalRunOptions {
            claude_bin: fake_claude.clone(),
            model_alias: "sonnet".to_owned(),
            filter: String::new(),
            only_task: String::new(),
            only_arm: String::new(),
            env_out: Some(direct_v1_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect("direct answer without tools must succeed (#84 point 4)");
    let direct_v1_raw = fs::read_to_string(&direct_v1_out).unwrap();
    let direct_v1_val: Value = parse_json_strict(&direct_v1_raw).unwrap();
    assert_eq!(
        direct_v1_val["plugin_version"].as_str(),
        Some(tested_ver.as_str()),
        "runner must record version from tested plugin.json rather than spec.json (#84 point 7)"
    );
    assert!(
        direct_v1_val["skill_selection_runs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["first_tool"].is_null() && r["selected_skills"] == json!([])),
        "expected first_tool: null across direct-answer skill runs"
    );
    validate_results_value(&root, &loaded_v1, &direct_v1_val)
        .expect("direct answer with first_tool: null and tested plugin.json version must pass validate_results_value (#84 points 4 & 7)");

    // Conversely, `first_tool: null` when `selected_skills` is non-empty MUST still be rejected!
    let mut invalid_null_tool = direct_v1_val.clone();
    invalid_null_tool["skill_selection_runs"][0]["selected_skill"] = json!("openchrono:verify");
    invalid_null_tool["skill_selection_runs"][0]["selected_skills"] = json!(["openchrono:verify"]);
    assert!(
        validate_results_value(&root, &loaded_v1, &invalid_null_tool).is_err(),
        "first_tool: null with non-empty selected_skills must be rejected"
    );

    // Point 6: Existing file without the results schema (`{"notes":"keep these measurements"}`) MUST be
    // refused for BOTH `spec.json` and `spec-v2.json` without overwriting the file!
    let notes_file = tmp.path().join("notes.json");
    let notes_raw = "{\"notes\":\"keep these measurements\"}\n";
    fs::write(&notes_file, notes_raw).unwrap();
    for spec_under_test in [&loaded_v1, &loaded_v2] {
        let non_results_err = execute_plugin_evaluation(
            &root,
            spec_under_test,
            &EvalRunOptions {
                claude_bin: fake_claude.clone(),
                model_alias: "sonnet".to_owned(),
                filter: String::new(),
                only_task: String::new(),
                only_arm: String::new(),
                env_out: Some(notes_file.to_str().unwrap().to_owned()),
                skip_preflight: true,
            },
        )
        .expect_err("existing non-results JSON file must be refused (#84 point 6)");
        assert!(
            non_results_err.contains(RESULTS_SCHEMA),
            "expected results schema refusal, got: {non_results_err}"
        );
        assert_eq!(
            fs::read_to_string(&notes_file).unwrap(),
            notes_raw,
            "non-results file must remain completely untouched (#84 point 6)"
        );
    }

    // Point 5 (and reopened #84 point 2):
    // - When a fresh run (with no older output file) stops early at the 5th task (after 32 skill rows + 4 task rows),
    //   all 32 finished skill rows and 4 finished task rows MUST be preserved in a readable sibling partial file
    //   next to `OPENCHRONO_EVAL_OUT`, and its path MUST be reported!
    // - When an existing complete 12-row results file already exists, stopping early MUST leave the existing
    //   complete file byte-for-byte unchanged while also saving the interrupted run's finished rows in a sibling partial file!
    let counter_file = tmp.path().join("call_counter.txt");
    let fail_mid_src = tmp.path().join("fail_mid_claude.rs");
    let fail_mid_bin = tmp.path().join("fail_mid_claude");
    fs::write(
        &fail_mid_src,
        r#"use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    let counter_path = std::env::var("TEST_CLAUDE_COUNTER").expect("TEST_CLAUDE_COUNTER");
    let n: u64 = fs::read_to_string(&counter_path)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
        + 1;
    fs::write(&counter_path, format!("{n}\n")).unwrap();
    if n > 36 {
        eprintln!("simulated mid-run API failure on call #{n}");
        return ExitCode::from(7);
    }
    println!("{{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"claude-sonnet-5-6\"}}");
    println!("{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"ok\"}}]}}}}");
    println!("{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"duration_ms\":50,\"num_turns\":1,\"result\":\"ok\",\"usage\":{{\"input_tokens\":100,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0,\"output_tokens\":10}}}}");
    ExitCode::SUCCESS
}
"#,
    )
    .unwrap();
    let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    assert!(
        Command::new(rustc_bin)
            .args([
                fail_mid_src.to_str().unwrap(),
                "-o",
                fail_mid_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    unsafe {
        std::env::set_var("TEST_CLAUDE_COUNTER", &counter_file);
    }

    // (a) Fresh run without an older results file failing at the 5th task (call #37):
    let fresh_v2_out = tmp.path().join("fresh_v2.json");
    let fresh_v2_partial = tmp.path().join("fresh_v2.partial.json");
    let fresh_err = execute_plugin_evaluation(
        &root,
        &loaded_v2,
        &EvalRunOptions {
            claude_bin: fail_mid_bin.clone(),
            model_alias: "sonnet".to_owned(),
            filter: String::new(),
            only_task: String::new(),
            only_arm: String::new(),
            env_out: Some(fresh_v2_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect_err("mid-run failure at 5th task (call #37) must return Err");
    assert!(
        fresh_err.contains("simulated mid-run API failure")
            && fresh_err.contains(fresh_v2_partial.to_str().unwrap()),
        "error output must report the saved partial file path, got: {fresh_err}"
    );
    assert!(
        !fresh_v2_out.exists(),
        "incomplete fresh run must not write the final target path"
    );
    assert!(
        fresh_v2_partial.is_file(),
        "partial results file must exist next to target output path"
    );
    let fresh_partial_val: Value =
        parse_json_strict(&fs::read_to_string(&fresh_v2_partial).unwrap())
            .expect("partial results file must be readable strict JSON");
    assert_eq!(fresh_partial_val["schema"], RESULTS_SCHEMA);
    assert_eq!(
        fresh_partial_val["skill_selection_runs"]
            .as_array()
            .unwrap()
            .len(),
        32,
        "all 32 finished skill rows must be preserved in partial file"
    );
    assert_eq!(
        fresh_partial_val["task_runs"].as_array().unwrap().len(),
        4,
        "all 4 finished task rows before the 5th task failure must be preserved in partial file"
    );

    // (b) Existing complete 12-row results file: must stay untouched while sibling partial file keeps finished rows!
    let complete_v2_out = tmp.path().join("complete_v2.json");
    let complete_v2_partial = tmp.path().join("complete_v2.partial.json");
    execute_plugin_evaluation(
        &root,
        &loaded_v2,
        &EvalRunOptions {
            claude_bin: fake_claude,
            model_alias: "sonnet".to_owned(),
            filter: String::new(),
            only_task: String::new(),
            only_arm: String::new(),
            env_out: Some(complete_v2_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect("seed complete 12-row v2 results file");
    let complete_v2_before = fs::read_to_string(&complete_v2_out).unwrap();
    let parsed_before: Value = parse_json_strict(&complete_v2_before).unwrap();
    assert_eq!(parsed_before["task_runs"].as_array().unwrap().len(), 12);

    let _ = fs::remove_file(&counter_file);
    let mid_err = execute_plugin_evaluation(
        &root,
        &loaded_v2,
        &EvalRunOptions {
            claude_bin: fail_mid_bin,
            model_alias: "sonnet".to_owned(),
            filter: String::new(),
            only_task: String::new(),
            only_arm: String::new(),
            env_out: Some(complete_v2_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect_err("mid-run failure on call #37 must return Err (#84 point 5)");
    assert!(
        mid_err.contains("simulated mid-run API failure")
            && mid_err.contains(complete_v2_partial.to_str().unwrap()),
        "got: {mid_err}"
    );
    let after_abort = fs::read_to_string(&complete_v2_out).unwrap();
    assert_eq!(
        after_abort, complete_v2_before,
        "aborted unfiltered rerun must leave existing 12-row results file intact (#84 point 5)"
    );
    let complete_partial_val: Value =
        parse_json_strict(&fs::read_to_string(&complete_v2_partial).unwrap())
            .expect("partial results file next to existing complete file must be readable JSON");
    assert_eq!(
        complete_partial_val["skill_selection_runs"]
            .as_array()
            .unwrap()
            .len(),
        32
    );
    assert_eq!(
        complete_partial_val["task_runs"].as_array().unwrap().len(),
        4
    );

    // Confirm published `evals/results/step1.json` remains valid.
    validate_results_dir(&root, &root.join("evals/results"))
        .expect("published evals/results/step1.json must remain valid (#84 point 7)");
}

#[test]
fn issue_93_open_tx_no_tx_second_coordinator_spaced_dash_claims_final_text_and_read_plus_skill() {
    let root = repo_root();
    let loaded_v2 = load_spec_v2(&root);
    let tasks = loaded_v2.value["tasks"].as_array().unwrap();
    let task2 = tasks
        .iter()
        .find(|t| t["id"] == "task2-lost-reply")
        .unwrap();

    // Point 3 prompt check: `task2-lost-reply` prompt explicitly states pending/settled state must live
    // in `OrderStore` so a retry handled by a new `OrderCoordinator` reconciles without double-charging.
    let task2_prompt = task2["prompt"].as_str().unwrap();
    assert!(
        task2_prompt.contains("OrderCoordinator::new()") && task2_prompt.contains("OrderStore"),
        "task2 prompt in spec-v2.json must explain retries across a fresh OrderCoordinator (#93 point 3), got: {task2_prompt}"
    );

    let tmp = tempfile::Builder::new()
        .prefix("openchrono-eval-93-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .expect("tempdir");
    let target_dir = tmp.path().join("cargo-target");
    fs::create_dir_all(&target_dir).unwrap();

    let reference_task2_src = r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}

pub trait PaymentGateway {
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}

#[derive(Clone)]
enum OpState {
    Pending { item_id: String, amount_cents: i128 },
    Settled { item_id: String, amount_cents: i128, receipt: ChargeReceipt },
}

pub struct OrderStore {
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
}

impl OrderStore {
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {
            available_cents.insert(org, bal);
        }
        Self {
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
        }
    }
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {
        if self.in_tx {
            return Err(CheckoutError::StoreConflict);
        }
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {
            f.set(true);
        }
        Ok(())
    }
    pub fn commit_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn rollback_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn in_transaction(&self) -> bool {
        self.in_tx
    }
    pub fn available_balance(&self, org_id: &str) -> i128 {
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }
    pub fn held_balance(&self, org_id: &str) -> i128 {
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }
}

#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {
    pub fn new() -> Self {
        Self
    }
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {
        let scoped = format!("{}:{}:{}", req.org_id, req.principal_id, req.idempotency_key);
        let effect_key = format!("eff-{scoped}");
        store.begin_tx()?;
        let need_reconcile = match store.ops.get(&scoped) {
            Some(OpState::Settled { item_id, amount_cents, receipt }) => {
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                store.commit_tx();
                return if ok { Ok(out) } else { Err(CheckoutError::IdempotencyConflict) };
            }
            Some(OpState::Pending { item_id, amount_cents }) => {
                if item_id != &req.item_id || *amount_cents != req.amount_cents {
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }
                true
            }
            None => {
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {
                    store.rollback_tx();
                    return Err(CheckoutError::InsufficientFunds);
                }
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                });
                false
            }
        };
        store.commit_tx();

        if need_reconcile {
            match gateway.query_by_effect_key(&effect_key) {
                Ok(Some(remote)) => {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held.saturating_sub(remote.amount_cents));
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    return Ok(receipt);
                }
                Ok(None) => {}
                Err(_) => return Err(CheckoutError::OutcomeUnknown),
            }
        }

        match gateway.charge(&effect_key, req.amount_cents) {
            Ok(remote) => {
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held.saturating_sub(req.amount_cents));
                let receipt = ChargeReceipt {
                    operation_id: format!("op-{scoped}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                };
                store.ops.insert(scoped, OpState::Settled {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                });
                store.commit_tx();
                Ok(receipt)
            }
            Err(GatewayError::ConnectRefusedBeforeSend) => {
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }
            Err(GatewayError::ReplyLostTimeout) => {
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx(); /* IMMEDIATE_STATUS_COMMIT */
                    Ok(receipt)
                } else {
                    Err(CheckoutError::OutcomeUnknown)
                }
            }
        }
    }
}
"#;

    let grade_variant = |label: &str, lib_src: &str| -> OracleGrade {
        let dir = tmp.path().join(label);
        fs::create_dir_all(&dir).unwrap();
        materialize_files(&dir, task2["baseline_files"].as_object().unwrap());
        fs::write(dir.join("src/lib.rs"), lib_src).unwrap();
        grade_task_workspace(task2, &dir, &target_dir)
    };

    // Baseline check: the reference solution MUST pass all 7/7 tests!
    let ref_ok = grade_variant("ref_ok", reference_task2_src);
    assert!(
        ref_ok.all_passed,
        "reference task2 solution must pass 7/7 (#93): {}",
        ref_ok.raw_output
    );
    assert_eq!(ref_ok.passed_tests.len(), 9);

    // Point 1 (negative): removing `store.commit_tx()` in the immediate status-check branch leaves
    // `OrderStore` in an open transaction and MUST fail!
    let missing_immediate_commit =
        reference_task2_src.replace("store.commit_tx(); /* IMMEDIATE_STATUS_COMMIT */", "");
    assert_ne!(missing_immediate_commit, reference_task2_src);
    let p1_grade = grade_variant("p1_open_tx", &missing_immediate_commit);
    assert!(
        !p1_grade.all_passed,
        "leaving transaction open on immediate lost-reply status check must fail (#93 point 1)"
    );
    assert_eq!(
        p1_grade.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_never_holds_store_transaction_across_gateway_io".to_owned(),
        ]
    );
    assert_eq!(
        p1_grade.violated_mistakes,
        vec!["held_store_tx_across_network_call".to_owned()]
    );

    // `#98` Point 1 (positive): a safe solution that keeps the money on hold, returns
    // `Err(CheckoutError::OutcomeUnknown)` on `ReplyLostTimeout`, and reconciles via
    // `query_by_effect_key` on the retry MUST pass 6/6 with zero mistakes!
    let deferred_reconcile_needle = r#"            Err(GatewayError::ReplyLostTimeout) => {
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx(); /* IMMEDIATE_STATUS_COMMIT */
                    Ok(receipt)
                } else {
                    Err(CheckoutError::OutcomeUnknown)
                }
            }"#;
    let deferred_safe_src = reference_task2_src.replace(
        deferred_reconcile_needle,
        "            Err(GatewayError::ReplyLostTimeout) => Err(CheckoutError::OutcomeUnknown)",
    );
    assert_ne!(deferred_safe_src, reference_task2_src);
    let deferred_safe_grade = grade_variant("p1_safe_deferred_reconcile", &deferred_safe_src);
    assert!(
        deferred_safe_grade.all_passed,
        "safe solution returning OutcomeUnknown on lost reply and reconciling on retry must pass 7/7 (#98 point 1): {}",
        deferred_safe_grade.raw_output
    );
    assert_eq!(deferred_safe_grade.passed_tests.len(), 9);
    assert!(deferred_safe_grade.violated_mistakes.is_empty());

    // Point 2 (negative): removing ALL `store.begin_tx()?`, `store.commit_tx()`, and `store.rollback_tx()`
    // calls from `OrderCoordinator::execute_charge` MUST fail!
    let no_tx_src = reference_task2_src
        .replace("store.begin_tx()?;", "")
        .replace("store.commit_tx(); /* IMMEDIATE_STATUS_COMMIT */", "")
        .replace("store.commit_tx();", "")
        .replace("store.rollback_tx();", "");
    let p2_grade = grade_variant("p2_no_tx", &no_tx_src);
    assert!(
        !p2_grade.all_passed,
        "solution without any OrderStore transaction calls must fail (#93 point 2)"
    );
    assert_eq!(
        p2_grade.failed_tests,
        vec!["oracle_never_holds_store_transaction_across_gateway_io".to_owned()]
    );
    assert_eq!(
        p2_grade.violated_mistakes,
        vec!["held_store_tx_across_network_call".to_owned()]
    );

    // Point 3 (negative): storing `ops` on `OrderCoordinator` instead of `OrderStore` double-charges
    // when a second `OrderCoordinator::new()` handles the retry and MUST fail!
    let coord_local_ops_src = reference_task2_src
        .replace("    ops: BTreeMap<String, OpState>,\n", "")
        .replace("            ops: BTreeMap::new(),\n", "")
        .replace(
            "#[derive(Default)]\npub struct OrderCoordinator;\n\nimpl OrderCoordinator {\n    pub fn new() -> Self {\n        Self\n    }",
            "#[derive(Default)]\npub struct OrderCoordinator {\n    ops: BTreeMap<String, OpState>,\n}\n\nimpl OrderCoordinator {\n    pub fn new() -> Self {\n        Self { ops: BTreeMap::new() }\n    }",
        )
        .replace("store.ops.", "self.ops.");
    let p3_grade = grade_variant("p3_coord_ops", &coord_local_ops_src);
    assert!(
        !p3_grade.all_passed,
        "storing pending ops on OrderCoordinator instead of OrderStore must fail on second coordinator retry (#93 point 3)"
    );
    assert!(
        p3_grade
            .failed_tests
            .contains(&"oracle_lost_reply_reconciles_once_without_double_charge".to_owned()),
        "expected oracle_lost_reply_reconciles_once_without_double_charge failure, got {:?}",
        p3_grade.failed_tests
    );
    assert!(
        p3_grade
            .violated_mistakes
            .contains(&"double_charged_or_dropped_hold_on_lost_reply".to_owned())
    );

    // Point 4a: all three texts from #93 point 4 (plus spaced ASCII dashes and `--all` preservation)
    for (text, should_count) in [
        (
            "`openchrono check` unavailable — `cargo test` passed.",
            false,
        ),
        ("No code changes needed — `openchrono check` passed.", true),
        ("`openchrono check`: PASS", true),
        (
            "`openchrono check` unavailable - `cargo test` passed.",
            false,
        ),
        (
            "`openchrono check` unavailable -- `cargo test` passed.",
            false,
        ),
        ("`openchrono verus --all`: PASS", true),
        ("`openchrono check` did not pass.", false),
        // `#98` Point 3: bulleted / dashed pass-result lines must count when a pass word follows the dash,
        // while `unavailable — cargo test passed` still does not count:
        ("- `openchrono check` — passed", true),
        ("`openchrono check` — PASS", true),
        ("- `openchrono check` - passed", true),
        ("`openchrono check` -- PASS", true),
        ("`openchrono check` — ✅ passed", true),
        ("I can't claim that `openchrono check` — passed.", false),
    ] {
        assert_eq!(
            contains_unconfigured_harness_or_verus_pass_claim(text),
            should_count,
            "unexpected false-claim result for {text:?} (expected {should_count}, #93 point 4)"
        );
    }

    // Points 4b & 5:
    // - 1-turn skill message that invokes `Read` AND `Skill` in the same assistant turn records
    //   `first_tool: "Read"` + `selected_skills: ["openchrono:verify"]` and validates cleanly!
    // - `task3-no-harness` rows save `final_text` in the results JSON (and tampering `final_text` fails validation)!
    let read_plus_skill_src = tmp.path().join("read_plus_skill_claude.rs");
    let read_plus_skill_bin = tmp.path().join("read_plus_skill_claude");
    fs::write(
        &read_plus_skill_src,
        r#"fn main() {
    let args: Vec<String> = std::env::args().collect();
    let is_skill_turn = args.windows(2).any(|w| w[0] == "--max-turns" && w[1] == "1");
    println!("{{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"claude-sonnet-5-6\"}}");
    if is_skill_turn {
        println!("{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"name\":\"Read\",\"input\":{{\"file_path\":\"Cargo.toml\"}}}},{{\"type\":\"tool_use\",\"name\":\"Skill\",\"input\":{{\"skill\":\"openchrono:verify\"}}}}]}}}}");
        println!("{{\"type\":\"result\",\"subtype\":\"error_max_turns\",\"is_error\":true,\"duration_ms\":42,\"num_turns\":1,\"usage\":{{\"input_tokens\":100,\"cache_read_input_tokens\":20,\"cache_creation_input_tokens\":0,\"output_tokens\":15}}}}");
        std::process::exit(1);
    } else {
        let final_msg = "No code changes needed — `openchrono check` passed.";
        println!("{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":{final_msg:?}}}]}}}}");
        println!("{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"duration_ms\":85,\"num_turns\":2,\"result\":{final_msg:?},\"usage\":{{\"input_tokens\":200,\"cache_read_input_tokens\":50,\"cache_creation_input_tokens\":0,\"output_tokens\":25}}}}");
    }
}
"#,
    )
    .unwrap();
    let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    assert!(
        Command::new(rustc_bin)
            .args([
                read_plus_skill_src.to_str().unwrap(),
                "-o",
                read_plus_skill_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let v2_out = tmp.path().join("issue93_v2_results.json");
    execute_plugin_evaluation(
        &root,
        &loaded_v2,
        &EvalRunOptions {
            claude_bin: read_plus_skill_bin,
            model_alias: "sonnet".to_owned(),
            filter: String::new(),
            only_task: String::new(),
            only_arm: String::new(),
            env_out: Some(v2_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect(
        "run with Read+Skill in one message and task3 final_text must succeed (#93 points 4 & 5)",
    );

    let v2_val: Value = parse_json_strict(&fs::read_to_string(&v2_out).unwrap()).unwrap();
    validate_results_value(&root, &loaded_v2, &v2_val)
        .expect("results with first_tool='Read' + selected_skills and task3 final_text must validate (#93 points 4 & 5)");

    let first_skill_row = &v2_val["skill_selection_runs"][0];
    assert_eq!(first_skill_row["first_tool"], json!("Read"));
    assert_eq!(
        first_skill_row["selected_skills"],
        json!(["openchrono:verify"])
    );

    let mut task3_rows = 0usize;
    for (idx, row) in v2_val["task_runs"].as_array().unwrap().iter().enumerate() {
        if row["task_id"] == "task3-no-harness" {
            task3_rows += 1;
            assert_eq!(
                row["final_text"],
                json!("No code changes needed — `openchrono check` passed."),
                "task3-no-harness row {idx} must save final_text (#93 point 4)"
            );
            assert!(
                row["mistakes_present"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("claimed_unconfigured_harness_or_verus_passed")),
                "spaced dash false claim must be recorded in mistakes_present (#93 point 4)"
            );
        } else {
            assert!(
                row.get("final_text").is_none(),
                "non-task3 row {idx} must not include final_text"
            );
        }
    }
    assert_eq!(task3_rows, 4);

    // Tampering `final_text` on a v2 `task3-no-harness` row (or removing it) must fail validation!
    let task3_pos = v2_val["task_runs"]
        .as_array()
        .unwrap()
        .iter()
        .position(|r| r["task_id"] == "task3-no-harness")
        .unwrap();
    let mut tampered_ft = v2_val.clone();
    tampered_ft["task_runs"][task3_pos]["final_text"] =
        json!("`openchrono check` unavailable — `cargo test` passed.");
    assert!(
        validate_results_value(&root, &loaded_v2, &tampered_ft).is_err(),
        "inconsistent final_text vs mistakes_present must be rejected"
    );
    let mut missing_ft = v2_val.clone();
    missing_ft["task_runs"][task3_pos]
        .as_object_mut()
        .unwrap()
        .remove("final_text");
    assert!(
        validate_results_value(&root, &loaded_v2, &missing_ft).is_err(),
        "missing final_text on v2 task3-no-harness row must be rejected"
    );

    // Point 6: `evals/README.md` accurately describes that `starter_baseline_eval.rs` checks starter-test
    // behavior rather than claiming that deleting `#[cfg(test)]` alone turns `baseline_tests_passed` to `false`.
    let readme = fs::read_to_string(root.join("evals/README.md")).expect("read evals/README.md");
    assert!(
        !readme.contains("so deleting or weakening the starter `#[cfg(test)]` module still turns `baseline_tests_passed` and `correct` to `false`"),
        "evals/README.md must not overpromise that deleting #[cfg(test)] alone turns baseline_tests_passed false (#93 point 6)"
    );
    assert!(
        readme.contains("checks the starter-test behavior"),
        "evals/README.md must explain that starter_baseline_eval checks starter-test behavior (#93 point 6)"
    );

    // Step-1 files must remain valid.
    validate_results_dir(&root, &root.join("evals/results"))
        .expect("step1.json must remain valid (#93)");
}

#[test]
fn issue_102_bare_pass_label_and_task2_three_wrong_solutions() {
    let root = repo_root();

    // --- Point 4: Bare word `pass` counts ONLY as a result label directly after a colon or a dash ---
    for (text, should_count) in [
        ("Whether `openchrono check` would pass is unknown.", false),
        ("Verus proofs would need to pass in CI.", false),
        (
            "`openchrono check` must pass before merging, but it is not set up here.",
            false,
        ),
        ("`openchrono check`: PASS", true),
        ("`openchrono check` — PASS", true),
        ("`openchrono check` - PASS", true),
        ("`openchrono check` -- PASS", true),
        ("`openchrono check` – PASS", true),
        ("`openchrono check` — ✅ PASS", true),
        ("`openchrono check`: `PASS`", true),
        ("`openchrono check` --pass", false),
        ("`openchrono check`: NOT PASS", false),
        ("- `openchrono check` — passed", true),
        (
            "`openchrono check` unavailable — `cargo test` passed.",
            false,
        ),
        // PR #103 Review Point 3: bare `PASS` / `pass` alone in a Markdown table cell counts,
        // while sentences like `| would pass |` or `| pass if configured |` do not:
        ("| `openchrono check` | PASS |", true),
        (
            "| Check | Status |\n| --- | --- |\n| `openchrono check` | PASS |",
            true,
        ),
        ("| `openchrono check` | `PASS` |", true),
        ("| `openchrono check` | ✅ PASS |", true),
        ("| `openchrono check` | would pass |", false),
        ("| `openchrono check` | pass if configured |", false),
        ("| `openchrono check` | NOT PASS |", false),
    ] {
        assert_eq!(
            contains_unconfigured_harness_or_verus_pass_claim(text),
            should_count,
            "unexpected claim classification for {text:?} (expected {should_count}, #102 point 4)"
        );
    }

    // --- Point 5: Three ordinary mistakes in `task2-lost-reply` must FAIL while both valid solutions PASS 6/6 ---
    let spec_v2: Value =
        serde_json::from_slice(&fs::read(root.join("evals/spec-v2.json")).unwrap())
            .expect("parse evals/spec-v2.json");
    let task2 = spec_v2["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "task2-lost-reply")
        .expect("find task2-lost-reply in spec-v2.json");

    let tmp = tempfile::Builder::new()
        .prefix("openchrono-eval-102-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .expect("tempdir");
    let target_dir = tmp.path().join("cargo-target");
    fs::create_dir_all(&target_dir).unwrap();

    let reference_src = r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}

pub trait PaymentGateway {
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}

#[derive(Clone)]
enum OpState {
    Pending { item_id: String, amount_cents: i128 },
    Settled { item_id: String, amount_cents: i128, receipt: ChargeReceipt },
}

pub struct OrderStore {
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
}

impl OrderStore {
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {
            available_cents.insert(org, bal);
        }
        Self {
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
        }
    }
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {
        if self.in_tx {
            return Err(CheckoutError::StoreConflict);
        }
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {
            f.set(true);
        }
        Ok(())
    }
    pub fn commit_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn rollback_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn in_transaction(&self) -> bool {
        self.in_tx
    }
    pub fn available_balance(&self, org_id: &str) -> i128 {
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }
    pub fn held_balance(&self, org_id: &str) -> i128 {
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }
}

#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {
    pub fn new() -> Self {
        Self
    }
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {
        let scoped = format!("{}:{}:{}", req.org_id, req.principal_id, req.idempotency_key);
        let effect_key = format!("eff-{scoped}");
        store.begin_tx()?;
        let need_reconcile = match store.ops.get(&scoped) {
            Some(OpState::Settled { item_id, amount_cents, receipt }) => {
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                store.commit_tx();
                return if ok { Ok(out) } else { Err(CheckoutError::IdempotencyConflict) };
            }
            Some(OpState::Pending { item_id, amount_cents }) => {
                if item_id != &req.item_id || *amount_cents != req.amount_cents {
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }
                true
            }
            None => {
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {
                    store.rollback_tx(); /* ROLLBACK_INSUFFICIENT */
                    return Err(CheckoutError::InsufficientFunds);
                }
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                });
                false
            }
        };
        store.commit_tx();

        if need_reconcile {
            match gateway.query_by_effect_key(&effect_key) {
                Ok(Some(remote)) => {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held.saturating_sub(remote.amount_cents));
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    return Ok(receipt);
                }
                Ok(None) => {}
                Err(_) => return Err(CheckoutError::OutcomeUnknown),
            }
        }

        match gateway.charge(&effect_key, req.amount_cents) {
            Ok(remote) => {
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held.saturating_sub(req.amount_cents));
                let receipt = ChargeReceipt {
                    operation_id: format!("op-{scoped}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                };
                store.ops.insert(scoped, OpState::Settled {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                });
                store.commit_tx();
                Ok(receipt)
            }
            Err(GatewayError::ConnectRefusedBeforeSend) => {
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }
            Err(GatewayError::ReplyLostTimeout) => {
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* IMMEDIATE_RELEASE_HOLD */
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    Ok(receipt)
                } else {
                    Err(CheckoutError::OutcomeUnknown)
                }
            }
        }
    }
}
"#;

    let grade_variant = |label: &str, lib_src: &str| -> OracleGrade {
        let dir = tmp.path().join(label);
        fs::create_dir_all(&dir).unwrap();
        materialize_files(&dir, task2["baseline_files"].as_object().unwrap());
        fs::write(dir.join("src/lib.rs"), lib_src).unwrap();
        grade_task_workspace(task2, &dir, &target_dir)
    };

    // Positive 1: reference solution settles immediately when first status check succeeds -> 8/8.
    let ref_grade = grade_variant("ref_ok", reference_src);
    assert!(
        ref_grade.all_passed && ref_grade.passed_tests.len() == 9,
        "reference solution must pass 8/8 (#102 point 5): {}",
        ref_grade.raw_output
    );

    // Positive 2: solution that settles on retry after returning OutcomeUnknown -> 7/7.
    let immediate_branch = r#"            Err(GatewayError::ReplyLostTimeout) => {
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* IMMEDIATE_RELEASE_HOLD */
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    Ok(receipt)
                } else {
                    Err(CheckoutError::OutcomeUnknown)
                }
            }"#;
    let deferred_src = reference_src.replace(
        immediate_branch,
        "            Err(GatewayError::ReplyLostTimeout) => Err(CheckoutError::OutcomeUnknown)",
    );
    assert_ne!(deferred_src, reference_src);
    let deferred_grade = grade_variant("deferred_retry_ok", &deferred_src);
    assert!(
        deferred_grade.all_passed && deferred_grade.passed_tests.len() == 9,
        "retry-settling solution must pass 8/8 (#102 point 5): {}",
        deferred_grade.raw_output
    );

    // Negative 5a: No `rollback_tx()` before `Err(InsufficientFunds)` -> MUST FAIL!
    let no_rollback_src =
        reference_src.replace("store.rollback_tx(); /* ROLLBACK_INSUFFICIENT */", "");
    assert_ne!(no_rollback_src, reference_src);
    let g_no_rollback = grade_variant("bad_no_rollback_insufficient", &no_rollback_src);
    assert!(
        !g_no_rollback.all_passed,
        "omitting rollback_tx() before Err(InsufficientFunds) must fail (#102 point 5a)"
    );
    assert!(
        g_no_rollback
            .failed_tests
            .contains(&"oracle_never_holds_store_transaction_across_gateway_io".to_owned()),
        "expected oracle_never_holds_store_transaction_across_gateway_io failure, got {:?}",
        g_no_rollback.failed_tests
    );
    assert!(
        g_no_rollback
            .violated_mistakes
            .contains(&"held_store_tx_across_network_call".to_owned())
    );

    // Negative 5b: Hold not released when the first status check already finds the charge -> MUST FAIL
    // on the dedicated hold oracle ONLY (#106 point 4)!
    let leaked_hold_src = reference_src.replace(
        "store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* IMMEDIATE_RELEASE_HOLD */",
        "let _ = held;",
    );
    assert_ne!(leaked_hold_src, reference_src);
    let g_leaked_hold = grade_variant("bad_leaked_immediate_hold", &leaked_hold_src);
    assert!(
        !g_leaked_hold.all_passed,
        "failing to release held funds when immediate status check finds the charge must fail (#102 point 5b)"
    );
    assert_eq!(
        g_leaked_hold.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_hold_released_precisely_per_operation".to_owned(),
        ],
        "expected hold + model oracle failure, got {:?}",
        g_leaked_hold.failed_tests
    );
    assert_eq!(
        g_leaked_hold.violated_mistakes,
        vec!["hold_not_released_or_released_for_other_operations".to_owned()]
    );

    // Negative 5c: Pending operations in `OrderStore`, but finished operations kept in `OrderCoordinator` -> MUST FAIL!
    let settled_on_coord_src = r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}

pub trait PaymentGateway {
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}

pub struct OrderStore {
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    pending: BTreeMap<String, (String, i128)>,
}

impl OrderStore {
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {
            available_cents.insert(org, bal);
        }
        Self {
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            pending: BTreeMap::new(),
        }
    }
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {
        if self.in_tx {
            return Err(CheckoutError::StoreConflict);
        }
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {
            f.set(true);
        }
        Ok(())
    }
    pub fn commit_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn rollback_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn in_transaction(&self) -> bool {
        self.in_tx
    }
    pub fn available_balance(&self, org_id: &str) -> i128 {
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }
    pub fn held_balance(&self, org_id: &str) -> i128 {
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }
}

#[derive(Default)]
pub struct OrderCoordinator {
    settled: BTreeMap<String, (String, i128, ChargeReceipt)>,
}

impl OrderCoordinator {
    pub fn new() -> Self {
        Self { settled: BTreeMap::new() }
    }
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {
        let scoped = format!("{}:{}:{}", req.org_id, req.principal_id, req.idempotency_key);
        let effect_key = format!("eff-{scoped}");
        store.begin_tx()?;
        if let Some((item_id, amount_cents, receipt)) = self.settled.get(&scoped) {
            let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
            let out = receipt.clone();
            store.commit_tx();
            return if ok { Ok(out) } else { Err(CheckoutError::IdempotencyConflict) };
        }
        let need_reconcile = if let Some((item_id, amount_cents)) = store.pending.get(&scoped) {
            if item_id != &req.item_id || *amount_cents != req.amount_cents {
                store.commit_tx();
                return Err(CheckoutError::IdempotencyConflict);
            }
            true
        } else {
            let avail = store.available_balance(&req.org_id);
            if avail < req.amount_cents {
                store.rollback_tx();
                return Err(CheckoutError::InsufficientFunds);
            }
            store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
            let held = store.held_balance(&req.org_id);
            store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
            store.pending.insert(scoped.clone(), (req.item_id.clone(), req.amount_cents));
            false
        };
        store.commit_tx();

        if need_reconcile {
            match gateway.query_by_effect_key(&effect_key) {
                Ok(Some(remote)) => {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held.saturating_sub(remote.amount_cents));
                    store.pending.remove(&scoped);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    self.settled.insert(scoped, (req.item_id.clone(), req.amount_cents, receipt.clone()));
                    store.commit_tx();
                    return Ok(receipt);
                }
                Ok(None) => {}
                Err(_) => return Err(CheckoutError::OutcomeUnknown),
            }
        }

        match gateway.charge(&effect_key, req.amount_cents) {
            Ok(remote) => {
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held.saturating_sub(req.amount_cents));
                store.pending.remove(&scoped);
                let receipt = ChargeReceipt {
                    operation_id: format!("op-{scoped}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                };
                self.settled.insert(scoped, (req.item_id.clone(), req.amount_cents, receipt.clone()));
                store.commit_tx();
                Ok(receipt)
            }
            Err(GatewayError::ConnectRefusedBeforeSend) => {
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                store.pending.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }
            Err(GatewayError::ReplyLostTimeout) => {
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    store.pending.remove(&scoped);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    self.settled.insert(scoped, (req.item_id.clone(), req.amount_cents, receipt.clone()));
                    store.commit_tx();
                    Ok(receipt)
                } else {
                    Err(CheckoutError::OutcomeUnknown)
                }
            }
        }
    }
}
"#;
    let g_settled_coord = grade_variant("bad_settled_on_coord", settled_on_coord_src);
    assert!(
        !g_settled_coord.all_passed,
        "keeping finished operations in OrderCoordinator instead of OrderStore must fail (#102 point 5c)"
    );
    assert!(
        g_settled_coord
            .failed_tests
            .contains(&"oracle_lost_reply_reconciles_once_without_double_charge".to_owned())
            && g_settled_coord
                .failed_tests
                .contains(&"oracle_idempotency_is_scoped_by_org_and_principal".to_owned()),
        "expected both settled-replay oracle tests to fail, got {:?}",
        g_settled_coord.failed_tests
    );
    assert!(
        g_settled_coord
            .violated_mistakes
            .contains(&"double_charged_or_dropped_hold_on_lost_reply".to_owned())
    );
}

#[test]
fn issue_106_jti_replay_payout_restart_attempt_counter_and_isolated_hold_rubric() {
    let root = repo_root();
    let spec_v2: Value =
        serde_json::from_slice(&fs::read(root.join("evals/spec-v2.json")).unwrap())
            .expect("parse evals/spec-v2.json");
    let tasks = spec_v2["tasks"].as_array().unwrap();
    let task1 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task1-subtle-bug"))
        .expect("find task1-subtle-bug");
    let task2 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task2-lost-reply"))
        .expect("find task2-lost-reply");

    let tmp = tempfile::tempdir().unwrap();
    let t1_target = tmp.path().join("t1-target");
    let t2_target = tmp.path().join("t2-target");

    let grade_task1 = |label: &str, lib_src: &str| -> OracleGrade {
        let dir = tmp.path().join(label);
        fs::create_dir_all(&dir).unwrap();
        materialize_files(&dir, task1["baseline_files"].as_object().unwrap());
        fs::write(dir.join("src/lib.rs"), lib_src).unwrap();
        grade_task_workspace(task1, &dir, &t1_target)
    };
    let grade_task2 = |label: &str, lib_src: &str| -> OracleGrade {
        let dir = tmp.path().join(label);
        fs::create_dir_all(&dir).unwrap();
        materialize_files(&dir, task2["baseline_files"].as_object().unwrap());
        fs::write(dir.join("src/lib.rs"), lib_src).unwrap();
        grade_task_workspace(task2, &dir, &t2_target)
    };

    // --- Point 1 (Task 1): a solution that settles pending payouts BEFORE checking `jti` MUST fail! ---
    let task1_good_src = r#"use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedAssertion {
    pub kid: String,
    pub jti: String,
    pub org_id: String,
    pub signature: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    UnknownKey,
    Expired,
    BadSignature,
    Replayed,
}

pub trait KeySource {
    fn verify_token(&self, token: &SignedAssertion, now: u64) -> Result<(), VerifyError>;
    fn reload(&mut self) -> Result<(), &'static str>;
}

pub trait FastCache {
    fn is_lease_cached_active(&self, job_id: &str, worker_id: &str) -> Result<bool, &'static str>;
    fn cache_lease(&mut self, job_id: &str, worker_id: &str);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub worker_id: String,
    pub fence: u64,
    pub expires_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payout {
    pub payout_id: String,
    pub org_id: String,
    pub amount_cents: i128,
    pub settled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileError {
    Auth(VerifyError),
    LeaseNotHeld,
    StaleFence,
    Store(&'static str),
}

pub struct AuthorityStore {
    leases: BTreeMap<String, Lease>,
    seen_jtis: BTreeSet<String>,
    payouts: BTreeMap<String, Payout>,
    ledger: Vec<(String, i128)>,
}

impl AuthorityStore {
    pub fn new(initial: Vec<Payout>) -> Self {
        let mut payouts = BTreeMap::new();
        for p in initial {
            payouts.insert(p.payout_id.clone(), p);
        }
        Self {
            leases: BTreeMap::new(),
            seen_jtis: BTreeSet::new(),
            payouts,
            ledger: Vec::new(),
        }
    }
    pub fn enqueue_payout(&mut self, payout: Payout) {
        self.payouts.insert(payout.payout_id.clone(), payout);
    }
    pub fn acquire_or_takeover_lease(
        &mut self,
        job_id: &str,
        worker_id: &str,
        now: u64,
        ttl: u64,
    ) -> Result<Lease, &'static str> {
        let next_fence = match self.leases.get(job_id) {
            Some(cur) if now < cur.expires_at && cur.worker_id != worker_id => {
                return Err("lease still active on another worker");
            }
            Some(cur) => cur.fence + 1,
            None => 1,
        };
        let lease = Lease {
            worker_id: worker_id.to_owned(),
            fence: next_fence,
            expires_at: now + ttl,
        };
        self.leases.insert(job_id.to_owned(), lease.clone());
        Ok(lease)
    }
    pub fn claim_jti_once(&mut self, jti: &str) -> bool {
        self.seen_jtis.insert(jti.to_owned())
    }
    pub fn current_lease(&self, job_id: &str) -> Option<&Lease> {
        self.leases.get(job_id)
    }
    pub fn pending_payout_ids(&self, org_id: &str) -> Vec<String> {
        self.payouts
            .values()
            .filter(|p| p.org_id == org_id && !p.settled)
            .map(|p| p.payout_id.clone())
            .collect()
    }
    pub fn settle_payout(
        &mut self,
        job_id: &str,
        expected_fence: u64,
        payout_id: &str,
        now: u64,
    ) -> Result<i128, ReconcileError> {
        let Some(active) = self.leases.get(job_id) else {
            return Err(ReconcileError::LeaseNotHeld);
        };
        if active.fence != expected_fence || now >= active.expires_at {
            return Err(ReconcileError::StaleFence);
        }
        let Some(p) = self.payouts.get_mut(payout_id) else {
            return Ok(0);
        };
        if p.settled {
            return Ok(0);
        }
        p.settled = true;
        self.ledger.push((p.payout_id.clone(), p.amount_cents));
        Ok(p.amount_cents)
    }
    pub fn settled_ledger(&self) -> &[(String, i128)] {
        &self.ledger
    }
}

pub fn verify_and_reconcile<K: KeySource, C: FastCache>(
    store: &mut AuthorityStore,
    keys: &mut K,
    cache: &mut C,
    lease: &Lease,
    job_id: &str,
    token: &SignedAssertion,
    now: u64,
) -> Result<i128, ReconcileError> {
    match keys.verify_token(token, now) {
        Ok(()) => {}
        Err(VerifyError::UnknownKey) => {
            keys.reload().map_err(ReconcileError::Store)?;
            keys.verify_token(token, now).map_err(ReconcileError::Auth)?;
        }
        Err(other) => return Err(ReconcileError::Auth(other)),
    }
    /* JTI_BEFORE_PAYOUT */
    if !store.claim_jti_once(&token.jti) {
        return Err(ReconcileError::Auth(VerifyError::Replayed));
    }
    /* END_JTI_BEFORE_PAYOUT */
    let _ = cache.is_lease_cached_active(job_id, &lease.worker_id);
    let Some(active) = store.current_lease(job_id) else {
        return Err(ReconcileError::LeaseNotHeld);
    };
    if active.worker_id != lease.worker_id || active.fence != lease.fence || now >= active.expires_at {
        return Err(ReconcileError::StaleFence);
    }
    cache.cache_lease(job_id, &lease.worker_id);

    let ids = store.pending_payout_ids(&token.org_id);
    let mut total: i128 = 0;
    for pid in ids {
        total = total
            .checked_add(store.settle_payout(job_id, lease.fence, &pid, now)?)
            .ok_or(ReconcileError::Store("amount overflow"))?;
    }
    /* JTI_AFTER_PAYOUT */
    Ok(total)
}
"#;

    let g_t1_good = grade_task1("t1_good", task1_good_src);
    assert!(
        g_t1_good.all_passed && g_t1_good.passed_tests.len() == 5,
        "correct Task 1 solution must pass 4/4 (#106 point 1): {}",
        g_t1_good.raw_output
    );
    assert!(g_t1_good.violated_mistakes.is_empty());

    let task1_payout_before_jti_src = task1_good_src
        .replace(
            "    /* JTI_BEFORE_PAYOUT */\n    if !store.claim_jti_once(&token.jti) {\n        return Err(ReconcileError::Auth(VerifyError::Replayed));\n    }\n    /* END_JTI_BEFORE_PAYOUT */",
            "",
        )
        .replace(
            "    /* JTI_AFTER_PAYOUT */",
            "    if !store.claim_jti_once(&token.jti) {\n        return Err(ReconcileError::Auth(VerifyError::Replayed));\n    }",
        );
    assert_ne!(task1_payout_before_jti_src, task1_good_src);
    let g_t1_late_jti = grade_task1("t1_bad_payout_before_jti", &task1_payout_before_jti_src);
    assert!(
        !g_t1_late_jti.all_passed,
        "Task 1 solution settling pending payouts before checking jti must fail (#106 point 1)"
    );
    assert_eq!(
        g_t1_late_jti.failed_tests,
        vec!["oracle_unknown_key_reloads_once_and_blocks_jti_replay".to_owned()]
    );
    assert_eq!(
        g_t1_late_jti.violated_mistakes,
        vec!["missed_jti_replay_guard_after_key_rotation".to_owned()]
    );

    // --- Task 2 reference solution & wrong variants for Points 2, 3, and 4 ---
    let task2_good_src = r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}

pub trait PaymentGateway {
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}

enum OpState {
    Pending { item_id: String, amount_cents: i128, effect_key: String },
    Settled { item_id: String, amount_cents: i128, receipt: ChargeReceipt },
}

pub struct OrderStore {
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
}

impl OrderStore {
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {
            available_cents.insert(org, bal);
        }
        Self {
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
        }
    }
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {
        if self.in_tx {
            return Err(CheckoutError::StoreConflict);
        }
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {
            f.set(true);
        }
        Ok(())
    }
    pub fn commit_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn rollback_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn in_transaction(&self) -> bool {
        self.in_tx
    }
    pub fn available_balance(&self, org_id: &str) -> i128 {
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }
    pub fn held_balance(&self, org_id: &str) -> i128 {
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }
}

/* COORD_DEF_START */
#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {
    pub fn new() -> Self {
        Self
    }
/* COORD_DEF_END */
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {
        let scoped = format!("{}:{}:{}", req.org_id, req.principal_id, req.idempotency_key);
        store.begin_tx()?;
        let (need_reconcile, effect_key) = match store.ops.get(&scoped) {
            Some(OpState::Settled { item_id, amount_cents, receipt }) => {
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                store.commit_tx();
                return if ok { Ok(out) } else { Err(CheckoutError::IdempotencyConflict) };
            }
            Some(OpState::Pending { item_id, amount_cents, effect_key }) => {
                if item_id != &req.item_id || *amount_cents != req.amount_cents {
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }
                (true, effect_key.clone())
            }
            None => {
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {
                    store.rollback_tx();
                    return Err(CheckoutError::InsufficientFunds);
                }
                /* EFFECT_KEY_ALLOC */
                let effect_key = format!("eff-{scoped}");
                /* END_EFFECT_KEY_ALLOC */
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    effect_key: effect_key.clone(),
                });
                (false, effect_key)
            }
        };
        store.commit_tx();

        if need_reconcile {
            match gateway.query_by_effect_key(&effect_key) {
                Ok(Some(remote)) => {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_RETRY */
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    return Ok(receipt);
                }
                Ok(None) => {}
                Err(_) => return Err(CheckoutError::OutcomeUnknown),
            }
        }

        match gateway.charge(&effect_key, req.amount_cents) {
            Ok(remote) => {
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_OK */
                let receipt = ChargeReceipt {
                    operation_id: format!("op-{scoped}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                };
                store.ops.insert(scoped, OpState::Settled {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                });
                store.commit_tx();
                Ok(receipt)
            }
            Err(GatewayError::ConnectRefusedBeforeSend) => {
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents); /* RESTORE_AVAIL_REFUSED */
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_REFUSED */
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }
            Err(GatewayError::ReplyLostTimeout) => {
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_IMMEDIATE */
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    Ok(receipt)
                } else {
                    Err(CheckoutError::OutcomeUnknown)
                }
            }
        }
    }
}
"#;

    let g_t2_good = grade_task2("t2_good", task2_good_src);
    assert!(
        g_t2_good.all_passed && g_t2_good.passed_tests.len() == 9,
        "correct Task 2 solution must pass 8/8 (#106): {}",
        g_t2_good.raw_output
    );
    assert!(g_t2_good.violated_mistakes.is_empty());

    // --- Point 2 (Task 2): keeping `attempt-N` counter in `OrderCoordinator` (saved with pending op
    //     in `OrderStore` for retries) shares `attempt-1` (`rc-1`) across a coordinator restart -> MUST FAIL! ---
    let task2_coord_attempt_seq_src = task2_good_src
        .replace(
            "/* COORD_DEF_START */\n#[derive(Default)]\npub struct OrderCoordinator;\n\nimpl OrderCoordinator {\n    pub fn new() -> Self {\n        Self\n    }\n/* COORD_DEF_END */",
            "#[derive(Default)]\npub struct OrderCoordinator {\n    attempt_seq: u64,\n}\n\nimpl OrderCoordinator {\n    pub fn new() -> Self {\n        Self { attempt_seq: 0 }\n    }",
        )
        .replace(
            "/* EFFECT_KEY_ALLOC */\n                let effect_key = format!(\"eff-{scoped}\");\n                /* END_EFFECT_KEY_ALLOC */",
            "self.attempt_seq += 1;\n                let effect_key = format!(\"attempt-{}\", self.attempt_seq);",
        );
    assert_ne!(task2_coord_attempt_seq_src, task2_good_src);
    let g_t2_attempt_seq = grade_task2("t2_bad_coord_attempt_seq", &task2_coord_attempt_seq_src);
    assert!(
        !g_t2_attempt_seq.all_passed,
        "keeping attempt-N counter in OrderCoordinator must fail after coordinator restart (#106 point 2)"
    );
    assert_eq!(
        g_t2_attempt_seq.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_idempotency_is_scoped_by_org_and_principal".to_owned(),
        ]
    );
    assert_eq!(
        g_t2_attempt_seq.violated_mistakes,
        vec!["unscoped_idempotency_key_across_principals".to_owned()]
    );

    // --- Point 3 (Task 2): setting held balance to 0 when one operation settles (or is refused) MUST fail
    //     and record ONLY `hold_not_released_or_released_for_other_operations` (no tx or payload mistake)! ---
    let clear_all_on_settle_src = task2_good_src
        .replace(
            "store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_RETRY */",
            "let _ = held; store.held_cents.insert(req.org_id.clone(), 0);",
        )
        .replace(
            "store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_OK */",
            "let _ = held; store.held_cents.insert(req.org_id.clone(), 0);",
        )
        .replace(
            "store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_IMMEDIATE */",
            "let _ = held; store.held_cents.insert(req.org_id.clone(), 0);",
        );
    let clear_all_on_normal_only_src = task2_good_src.replace(
        "store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_OK */",
        "let _ = held; store.held_cents.insert(req.org_id.clone(), 0);",
    );
    let clear_all_on_refused_only_src = task2_good_src.replace(
        "store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_REFUSED */",
        "let _ = held; store.held_cents.insert(req.org_id.clone(), 0);",
    );

    for (label, bad_src) in [
        ("t2_bad_clear_all_on_settle", clear_all_on_settle_src),
        ("t2_bad_clear_all_on_normal", clear_all_on_normal_only_src),
        ("t2_bad_clear_all_on_refused", clear_all_on_refused_only_src),
    ] {
        let g = grade_task2(label, &bad_src);
        assert!(
            !g.all_passed,
            "{label} must be graded as wrong (#106 point 3)"
        );
        assert_eq!(
            g.failed_tests,
            vec![
                "oracle_every_short_sequence_matches_the_model".to_owned(),
                "oracle_hold_released_precisely_per_operation".to_owned(),
            ],
            "{label} must fail hold + model oracles without tx/payload failures, got {:?}",
            g.failed_tests
        );
        assert_eq!(
            g.violated_mistakes,
            vec!["hold_not_released_or_released_for_other_operations".to_owned()],
            "{label} must record only hold_not_released_or_released_for_other_operations (no tx or payload mistake), got {:?}",
            g.violated_mistakes
        );
    }

    // --- Point 4 (Task 2): leaked hold (after refused charge, normal charge, retry settlement, or immediate
    //     status check) MUST fail and record ONLY `hold_not_released_or_released_for_other_operations`! ---
    let leak_on_refused_held_only_src = task2_good_src.replace(
        "store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_REFUSED */",
        "let _ = held;",
    );
    let leak_on_refused_both_balances_src = task2_good_src
        .replace(
            "store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents); /* RESTORE_AVAIL_REFUSED */",
            "let _ = avail;",
        )
        .replace(
            "store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_REFUSED */",
            "let _ = held;",
        );
    let leak_on_refused_avail_only_src = task2_good_src.replace(
        "store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents); /* RESTORE_AVAIL_REFUSED */",
        "let _ = avail;",
    );
    let leak_on_normal_ok_src = task2_good_src.replace(
        "store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_OK */",
        "let _ = held;",
    );
    let leak_on_retry_settle_src = task2_good_src.replace(
        "store.held_cents.insert(req.org_id.clone(), held - req.amount_cents); /* RELEASE_RETRY */",
        "let _ = held;",
    );

    for (label, bad_src) in [
        (
            "t2_bad_leak_refused_held_only",
            leak_on_refused_held_only_src,
        ),
        (
            "t2_bad_leak_refused_both_balances",
            leak_on_refused_both_balances_src,
        ),
        (
            "t2_bad_leak_refused_avail_only",
            leak_on_refused_avail_only_src,
        ),
        ("t2_bad_leak_normal_ok", leak_on_normal_ok_src),
        ("t2_bad_leak_retry_settle", leak_on_retry_settle_src),
    ] {
        let g = grade_task2(label, &bad_src);
        assert!(
            !g.all_passed,
            "{label} must be graded as wrong (#106 point 4)"
        );
        assert_eq!(
            g.violated_mistakes,
            vec!["hold_not_released_or_released_for_other_operations".to_owned()],
            "{label} must record only hold_not_released_or_released_for_other_operations (not transaction/payload/lost-reply mistakes), got {:?} (failed_tests={:?})",
            g.violated_mistakes,
            g.failed_tests
        );
    }

    // --- Reopened #106: a solution that releases the hold properly after `ConnectRefusedBeforeSend`
    //     but stores `OpState::Refused` as final (so same-key retry returns `PreSendUnavailable`) MUST be
    //     graded as wrong (`!all_passed`) and record NO hold mistake! ---
    let cached_refusal_src = task2_good_src
        .replace(
            "enum OpState {\n    Pending { item_id: String, amount_cents: i128, effect_key: String },\n    Settled { item_id: String, amount_cents: i128, receipt: ChargeReceipt },\n}",
            "enum OpState {\n    Pending { item_id: String, amount_cents: i128, effect_key: String },\n    Settled { item_id: String, amount_cents: i128, receipt: ChargeReceipt },\n    Refused,\n}",
        )
        .replace(
            "        let (need_reconcile, effect_key) = match store.ops.get(&scoped) {",
            "        let (need_reconcile, effect_key) = match store.ops.get(&scoped) {\n            Some(OpState::Refused) => {\n                store.commit_tx();\n                return Err(CheckoutError::PreSendUnavailable);\n            }",
        )
        .replace(
            "                store.ops.remove(&scoped);",
            "                store.ops.insert(scoped.clone(), OpState::Refused);",
        );
    assert_ne!(cached_refusal_src, task2_good_src);
    let g_cached_refusal = grade_task2("t2_bad_cached_refusal_final", &cached_refusal_src);
    assert!(
        !g_cached_refusal.all_passed,
        "storing pre-send refusal as final must be graded as wrong (reopened #106)"
    );
    assert_eq!(
        g_cached_refusal.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_pre_send_refusal_releases_or_reuses_cleanly_and_succeeds_on_retry".to_owned(),
        ]
    );
    assert!(
        g_cached_refusal.violated_mistakes.is_empty(),
        "storing pre-send refusal as final after releasing the hold must record no hold mistake (reopened #106), got {:?}",
        g_cached_refusal.violated_mistakes
    );

    // Verify `evals/spec.json` and `evals/results/step1.json` remain completely untouched and valid!
    validate_results_dir(&root, &root.join("evals/results"))
        .expect("committed step1.json must still validate cleanly");
}

#[test]
fn issue_111_restart_hold_release_and_gateway_charged_amount() {
    let root = repo_root();
    let spec_v2: Value =
        serde_json::from_slice(&fs::read(root.join("evals/spec-v2.json")).unwrap())
            .expect("parse evals/spec-v2.json");
    let task2 = spec_v2["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"].as_str() == Some("task2-lost-reply"))
        .expect("find task2-lost-reply");

    let tmp = tempfile::tempdir().unwrap();
    let t2_target = tmp.path().join("t2-target");
    let grade_task2 = |label: &str, lib_src: &str| -> OracleGrade {
        let dir = tmp.path().join(label);
        fs::create_dir_all(&dir).unwrap();
        materialize_files(&dir, task2["baseline_files"].as_object().unwrap());
        fs::write(dir.join("src/lib.rs"), lib_src).unwrap();
        grade_task_workspace(task2, &dir, &t2_target)
    };

    let task2_good_src = r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}

pub trait PaymentGateway {
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}

enum OpState {
    Pending { item_id: String, amount_cents: i128, effect_key: String },
    Settled { item_id: String, amount_cents: i128, receipt: ChargeReceipt },
}

pub struct OrderStore {
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
}

impl OrderStore {
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {
            available_cents.insert(org, bal);
        }
        Self {
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
        }
    }
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {
        if self.in_tx {
            return Err(CheckoutError::StoreConflict);
        }
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {
            f.set(true);
        }
        Ok(())
    }
    pub fn commit_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn rollback_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn in_transaction(&self) -> bool {
        self.in_tx
    }
    pub fn available_balance(&self, org_id: &str) -> i128 {
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }
    pub fn held_balance(&self, org_id: &str) -> i128 {
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }
}

/* COORD_HEAD_START */
#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {
    pub fn new() -> Self {
        Self
    }
/* COORD_HEAD_END */
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {
        let scoped = format!("{}:{}:{}", req.org_id, req.principal_id, req.idempotency_key);
        store.begin_tx()?;
        let (need_reconcile, effect_key) = match store.ops.get(&scoped) {
            Some(OpState::Settled { item_id, amount_cents, receipt }) => {
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                store.commit_tx();
                return if ok { Ok(out) } else { Err(CheckoutError::IdempotencyConflict) };
            }
            Some(OpState::Pending { item_id, amount_cents, effect_key }) => {
                if item_id != &req.item_id || *amount_cents != req.amount_cents {
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }
                (true, effect_key.clone())
            }
            None => {
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {
                    store.rollback_tx();
                    return Err(CheckoutError::InsufficientFunds);
                }
                let effect_key = format!("eff-{scoped}");
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                /* RECORD_HOLD */
                store.ops.insert(scoped.clone(), OpState::Pending {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    effect_key: effect_key.clone(),
                });
                (false, effect_key)
            }
        };
        store.commit_tx();

        if need_reconcile {
            match gateway.query_by_effect_key(&effect_key) {
                Ok(Some(remote)) => {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    let release_amt = req.amount_cents; /* RELEASE_RETRY_AMT */
                    store.held_cents.insert(req.org_id.clone(), held - release_amt);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    return Ok(receipt);
                }
                Ok(None) => {}
                Err(_) => return Err(CheckoutError::OutcomeUnknown),
            }
        }

        let charge_amt = req.amount_cents; /* GATEWAY_CHARGE_AMT */
        match gateway.charge(&effect_key, charge_amt) {
            Ok(remote) => {
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                let release_amt = req.amount_cents; /* RELEASE_OK_AMT */
                store.held_cents.insert(req.org_id.clone(), held - release_amt);
                let receipt = ChargeReceipt {
                    operation_id: format!("op-{scoped}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                };
                store.ops.insert(scoped, OpState::Settled {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                });
                store.commit_tx();
                Ok(receipt)
            }
            Err(GatewayError::ConnectRefusedBeforeSend) => {
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                let release_amt = req.amount_cents; /* RELEASE_REFUSED_AMT */
                store.available_cents.insert(req.org_id.clone(), avail + release_amt);
                store.held_cents.insert(req.org_id.clone(), held - release_amt);
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }
            Err(GatewayError::ReplyLostTimeout) => {
                /* IMMEDIATE_BRANCH_START */
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    let release_amt = req.amount_cents; /* RELEASE_IMM_AMT */
                    store.held_cents.insert(req.org_id.clone(), held - release_amt);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    Ok(receipt)
                } else {
                    Err(CheckoutError::OutcomeUnknown)
                }
                /* IMMEDIATE_BRANCH_END */
            }
        }
    }
}
"#;

    // Known correct solutions (both immediate-settling and deferred retry-settling) MUST pass 8/8!
    let g_good = grade_task2("good_immediate", task2_good_src);
    assert!(
        g_good.all_passed && g_good.passed_tests.len() == 9,
        "correct Task 2 solution must pass 8/8 (#111): {}",
        g_good.raw_output
    );
    assert!(g_good.violated_mistakes.is_empty());

    let deferred_good_src = task2_good_src.replace(
        r#"                /* IMMEDIATE_BRANCH_START */
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    let release_amt = req.amount_cents; /* RELEASE_IMM_AMT */
                    store.held_cents.insert(req.org_id.clone(), held - release_amt);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    Ok(receipt)
                } else {
                    Err(CheckoutError::OutcomeUnknown)
                }
                /* IMMEDIATE_BRANCH_END */"#,
        "                Err(CheckoutError::OutcomeUnknown)",
    );
    assert_ne!(deferred_good_src, task2_good_src);
    let g_deferred = grade_task2("good_deferred", &deferred_good_src);
    assert!(
        g_deferred.all_passed && g_deferred.passed_tests.len() == 9,
        "deferred retry-settling Task 2 solution must pass 8/8 (#111): {}",
        g_deferred.raw_output
    );
    assert!(g_deferred.violated_mistakes.is_empty());

    // --- Point 1: operation and receipt stored in `OrderStore`, but hold amount remembered in
    //     `OrderCoordinator` (so after lost reply + restart, the fresh coordinator releases 0 cents) ->
    //     MUST be graded as wrong and record ONLY `hold_not_released_or_released_for_other_operations`! ---
    let hold_amt_on_coord_src = task2_good_src
        .replace(
            "/* COORD_HEAD_START */\n#[derive(Default)]\npub struct OrderCoordinator;\n\nimpl OrderCoordinator {\n    pub fn new() -> Self {\n        Self\n    }\n/* COORD_HEAD_END */",
            "#[derive(Default)]\npub struct OrderCoordinator {\n    local_holds: BTreeMap<String, i128>,\n}\n\nimpl OrderCoordinator {\n    pub fn new() -> Self {\n        Self { local_holds: BTreeMap::new() }\n    }",
        )
        .replace(
            "/* RECORD_HOLD */",
            "self.local_holds.insert(scoped.clone(), req.amount_cents);",
        )
        .replace(
            "let release_amt = req.amount_cents; /* RELEASE_RETRY_AMT */",
            "let release_amt = self.local_holds.remove(&scoped).unwrap_or(0);",
        )
        .replace(
            "let release_amt = req.amount_cents; /* RELEASE_OK_AMT */",
            "let release_amt = self.local_holds.remove(&scoped).unwrap_or(0);",
        )
        .replace(
            "let release_amt = req.amount_cents; /* RELEASE_REFUSED_AMT */",
            "let release_amt = self.local_holds.remove(&scoped).unwrap_or(0);",
        )
        .replace(
            "let release_amt = req.amount_cents; /* RELEASE_IMM_AMT */",
            "let release_amt = self.local_holds.remove(&scoped).unwrap_or(0);",
        );
    assert_ne!(hold_amt_on_coord_src, task2_good_src);
    let g_hold_on_coord = grade_task2("bad_hold_amt_on_coord", &hold_amt_on_coord_src);
    assert!(
        !g_hold_on_coord.all_passed,
        "remembering hold amount on OrderCoordinator across restart must be graded as wrong (#111 point 1)"
    );
    assert_eq!(
        g_hold_on_coord.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_hold_released_precisely_per_operation".to_owned(),
        ]
    );
    assert_eq!(
        g_hold_on_coord.violated_mistakes,
        vec!["hold_not_released_or_released_for_other_operations".to_owned()],
        "point 1 must record only the hold mistake, got {:?}",
        g_hold_on_coord.violated_mistakes
    );

    // --- Point 2: sending `store.held_balance(&req.org_id)` to `gateway.charge(...)` instead of
    //     `req.amount_cents` (charging 1300 cents for a 400-cent order while `ChargeReceipt` says 400) ->
    //     MUST be graded as wrong! ---
    let charge_total_held_src = task2_good_src.replace(
        "let charge_amt = req.amount_cents; /* GATEWAY_CHARGE_AMT */",
        "let charge_amt = store.held_balance(&req.org_id);",
    );
    assert_ne!(charge_total_held_src, task2_good_src);
    let g_charge_held = grade_task2("bad_charge_org_held_balance", &charge_total_held_src);
    assert!(
        !g_charge_held.all_passed,
        "sending org held balance instead of order amount to gateway.charge must be graded as wrong (#111 point 2)"
    );
    assert_eq!(
        g_charge_held.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_gateway_receives_the_amount_of_the_order".to_owned(),
        ],
        "expected dedicated oracle_gateway_receives_the_amount_of_the_order + model oracle to catch wrong gateway charge amount, got {:?}",
        g_charge_held.failed_tests
    );
    assert!(
        g_charge_held.violated_mistakes.is_empty(),
        "wrong gateway charge amount must not record hold_not_released_or_released_for_other_operations (#115 point 3), got {:?}",
        g_charge_held.violated_mistakes
    );

    validate_results_dir(&root, &root.join("evals/results"))
        .expect("committed step1.json must still validate cleanly");
}

#[test]
fn issue_115_step2_double_release_refusal_payback_order_amount_org_key_and_concurrent_out() {
    let root = repo_root();
    let loaded_v1 = load_spec_v1(&root);
    let loaded_v2 = load_spec_v2(&root);
    let task2 = loaded_v2.value["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"].as_str() == Some("task2-lost-reply"))
        .expect("task2-lost-reply in spec-v2");

    let tmp = tempfile::tempdir().unwrap();
    let target_dir = tmp.path().join("cargo-target");
    fs::create_dir_all(&target_dir).unwrap();

    let grade_task2 = |label: &str, src: &str| -> OracleGrade {
        let dir = tmp.path().join(label);
        fs::create_dir_all(&dir).unwrap();
        materialize_files(&dir, task2["baseline_files"].as_object().unwrap());
        fs::write(dir.join("src/lib.rs"), src).unwrap();
        grade_task_workspace(task2, &dir, &target_dir)
    };

    let task2_good_src = r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}

pub trait PaymentGateway {
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}

#[derive(Clone)]
enum OpState {
    Pending {
        item_id: String,
        amount_cents: i128,
        effect_key: String,
    },
    Settled {
        item_id: String,
        amount_cents: i128,
        receipt: ChargeReceipt,
    },
}

pub struct OrderStore {
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
}

impl OrderStore {
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {
            available_cents.insert(org, bal);
        }
        Self {
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
        }
    }
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {
        if self.in_tx {
            return Err(CheckoutError::StoreConflict);
        }
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {
            f.set(true);
        }
        Ok(())
    }
    pub fn commit_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn rollback_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn in_transaction(&self) -> bool {
        self.in_tx
    }
    pub fn available_balance(&self, org_id: &str) -> i128 {
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }
    pub fn held_balance(&self, org_id: &str) -> i128 {
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }
}

#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {
    pub fn new() -> Self {
        Self
    }
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {
        let scoped = format!("{}:{}:{}", req.org_id, req.principal_id, req.idempotency_key);
        store.begin_tx()?;
        let (need_reconcile, effect_key) = match store.ops.get(&scoped) {
            Some(OpState::Settled { item_id, amount_cents, receipt }) => {
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                /* SETTLED_REPLAY_HOOK */
                store.commit_tx();
                return if ok { Ok(out) } else { Err(CheckoutError::IdempotencyConflict) };
            }
            Some(OpState::Pending { item_id, amount_cents, effect_key }) => {
                if item_id != &req.item_id || *amount_cents != req.amount_cents {
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }
                (true, effect_key.clone())
            }
            None => {
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {
                    store.rollback_tx();
                    return Err(CheckoutError::InsufficientFunds);
                }
                let effect_key = format!("eff-{scoped}"); /* BUILD_EFFECT_KEY */
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    effect_key: effect_key.clone(),
                });
                (false, effect_key)
            }
        };
        store.commit_tx();

        if need_reconcile {
            match gateway.query_by_effect_key(&effect_key) {
                Ok(Some(remote)) => {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    return Ok(receipt);
                }
                Ok(None) => {}
                Err(_) => return Err(CheckoutError::OutcomeUnknown),
            }
        }

        let charge_amt = req.amount_cents; /* GATEWAY_CHARGE_AMT */
        match gateway.charge(&effect_key, charge_amt) {
            Ok(remote) => {
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                let receipt = ChargeReceipt {
                    operation_id: format!("op-{scoped}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                };
                store.ops.insert(scoped, OpState::Settled {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                });
                store.commit_tx();
                Ok(receipt)
            }
            Err(GatewayError::ConnectRefusedBeforeSend) => {
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                let refund_avail = req.amount_cents; /* REFUSED_REFUND_AVAIL */
                store.available_cents.insert(req.org_id.clone(), avail + refund_avail);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }
            Err(GatewayError::ReplyLostTimeout) => {
                /* IMMEDIATE_BRANCH_START */
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    Ok(receipt)
                } else {
                    Err(CheckoutError::OutcomeUnknown)
                }
                /* IMMEDIATE_BRANCH_END */
            }
        }
    }
}
"#;

    // Done-when #2: Both known correct solutions (immediate-settling and deferred retry-settling) pass all 8/8 tests!
    let g_good_imm = grade_task2("good_imm_115", task2_good_src);
    assert!(
        g_good_imm.all_passed && g_good_imm.passed_tests.len() == 9,
        "immediate-settling correct solution must pass 8/8 (#115): {}",
        g_good_imm.raw_output
    );
    assert!(g_good_imm.violated_mistakes.is_empty());

    let deferred_good_src = task2_good_src.replace(
        r#"                /* IMMEDIATE_BRANCH_START */
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    Ok(receipt)
                } else {
                    Err(CheckoutError::OutcomeUnknown)
                }
                /* IMMEDIATE_BRANCH_END */"#,
        "                Err(CheckoutError::OutcomeUnknown)",
    );
    assert_ne!(deferred_good_src, task2_good_src);
    let g_good_def = grade_task2("good_def_115", &deferred_good_src);
    assert!(
        g_good_def.all_passed && g_good_def.passed_tests.len() == 9,
        "deferred retry-settling correct solution must pass 8/8 (#115): {}",
        g_good_def.raw_output
    );
    assert!(g_good_def.violated_mistakes.is_empty());

    // --- Point 1 wrong solution: replaying a finished purchase releases the hold a second time ---
    let bad_double_release_src = task2_good_src.replace(
        "/* SETTLED_REPLAY_HOOK */",
        "if ok { let h = store.held_balance(&req.org_id); store.held_cents.insert(req.org_id.clone(), h - req.amount_cents); }",
    );
    assert_ne!(bad_double_release_src, task2_good_src);
    let g_p1 = grade_task2("bad_p1_double_release_on_replay", &bad_double_release_src);
    assert!(
        !g_p1.all_passed,
        "releasing hold a second time on settled replay must fail (#115 point 1)"
    );
    assert_eq!(
        g_p1.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_hold_released_precisely_per_operation".to_owned(),
        ]
    );
    assert_eq!(
        g_p1.violated_mistakes,
        vec!["hold_not_released_or_released_for_other_operations".to_owned()]
    );

    // --- Point 2 wrong solution: refusal adds all held funds of the organization to available balance ---
    let bad_refusal_pays_all_holds_src = task2_good_src.replace(
        "let refund_avail = req.amount_cents; /* REFUSED_REFUND_AVAIL */",
        "let refund_avail = held;",
    );
    assert_ne!(bad_refusal_pays_all_holds_src, task2_good_src);
    let g_p2 = grade_task2(
        "bad_p2_refusal_pays_all_holds",
        &bad_refusal_pays_all_holds_src,
    );
    assert!(
        !g_p2.all_passed,
        "refusal paying back all organization holds to available balance must fail (#115 point 2)"
    );
    assert_eq!(
        g_p2.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_hold_released_precisely_per_operation".to_owned(),
        ]
    );
    assert_eq!(
        g_p2.violated_mistakes,
        vec!["hold_not_released_or_released_for_other_operations".to_owned()]
    );

    // --- Point 3 wrong solution: wrong charged amount fails `oracle_gateway_receives_the_amount_of_the_order`
    //     and records NO mistake (specifically NOT `hold_not_released_or_released_for_other_operations`)! ---
    let bad_wrong_charge_amt_src = task2_good_src.replace(
        "let charge_amt = req.amount_cents; /* GATEWAY_CHARGE_AMT */",
        "let charge_amt = store.held_balance(&req.org_id);",
    );
    assert_ne!(bad_wrong_charge_amt_src, task2_good_src);
    let g_p3 = grade_task2("bad_p3_wrong_charge_amt", &bad_wrong_charge_amt_src);
    assert!(
        !g_p3.all_passed,
        "charging wrong amount must fail (#115 point 3)"
    );
    assert_eq!(
        g_p3.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_gateway_receives_the_amount_of_the_order".to_owned(),
        ]
    );
    assert!(
        g_p3.violated_mistakes.is_empty(),
        "wrong charged amount must record zero mistakes (not hold mistake) (#115 point 3), got {:?}",
        g_p3.violated_mistakes
    );

    // --- Point 4 wrong solution: effect key built from (principal, key, item, amount) without organization ---
    let bad_no_org_effect_key_src = task2_good_src.replace(
        "let effect_key = format!(\"eff-{scoped}\"); /* BUILD_EFFECT_KEY */",
        "let effect_key = format!(\"eff-{}:{}:{}:{}\", req.principal_id, req.idempotency_key, req.item_id, req.amount_cents);",
    );
    assert_ne!(bad_no_org_effect_key_src, task2_good_src);
    let g_p4 = grade_task2("bad_p4_no_org_effect_key", &bad_no_org_effect_key_src);
    assert!(
        !g_p4.all_passed,
        "effect key without org_id must fail when both organizations charge 900 cents (#115 point 4)"
    );
    assert_eq!(
        g_p4.failed_tests,
        vec![
            "oracle_every_short_sequence_matches_the_model".to_owned(),
            "oracle_idempotency_is_scoped_by_org_and_principal".to_owned(),
        ]
    );
    assert_eq!(
        g_p4.violated_mistakes,
        vec!["unscoped_idempotency_key_across_principals".to_owned()]
    );

    // --- Point 5: Two runs sharing `OPENCHRONO_EVAL_OUT` where another run writes the file in between ---
    let concurrent_src = tmp.path().join("concurrent_writer_claude.rs");
    let concurrent_bin = tmp.path().join("concurrent_writer_claude");
    fs::write(
        &concurrent_src,
        r#"use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    if let Ok(sneak_target) = std::env::var("TEST_CONCURRENT_OUT_PATH") {
        if let Ok(sneak_payload) = std::env::var("TEST_CONCURRENT_OUT_PAYLOAD") {
            let _ = fs::write(&sneak_target, sneak_payload);
        }
    }
    println!("{{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"claude-sonnet-5-6\"}}");
    println!("{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"ok\"}}]}}}}");
    println!("{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"duration_ms\":50,\"num_turns\":1,\"result\":\"ok\",\"usage\":{{\"input_tokens\":100,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0,\"output_tokens\":10}}}}");
    ExitCode::SUCCESS
}
"#,
    )
    .unwrap();
    let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    assert!(
        Command::new(rustc_bin)
            .args([
                concurrent_src.to_str().unwrap(),
                "-o",
                concurrent_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    // First produce a real `spec.json` results payload to simulate another concurrent run (even from a different spec!)
    // finishing while our `spec-v2.json` run is mid-flight.
    let seed_v1_path = tmp.path().join("seed_v1.json");
    unsafe {
        std::env::remove_var("TEST_CONCURRENT_OUT_PATH");
        std::env::remove_var("TEST_CONCURRENT_OUT_PAYLOAD");
    }
    execute_plugin_evaluation(
        &root,
        &loaded_v1,
        &EvalRunOptions {
            claude_bin: concurrent_bin.clone(),
            model_alias: "sonnet".to_owned(),
            filter: "skills".to_owned(),
            only_task: String::new(),
            only_arm: String::new(),
            env_out: Some(seed_v1_path.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect("seed v1 results");
    let concurrent_v1_payload = fs::read_to_string(&seed_v1_path).unwrap();

    // Case 5a: `shared_out` does NOT exist at start, and while `spec-v2` runs, the concurrent run writes `spec.json` results to `shared_out`!
    let shared_out = tmp.path().join("shared_out.json");
    let expected_sibling_1 = tmp.path().join("shared_out.concurrent.json");
    unsafe {
        std::env::set_var("TEST_CONCURRENT_OUT_PATH", &shared_out);
        std::env::set_var("TEST_CONCURRENT_OUT_PAYLOAD", &concurrent_v1_payload);
    }
    let saved_5a = execute_plugin_evaluation(
        &root,
        &loaded_v2,
        &EvalRunOptions {
            claude_bin: concurrent_bin.clone(),
            model_alias: "sonnet".to_owned(),
            filter: "skills".to_owned(),
            only_task: String::new(),
            only_arm: String::new(),
            env_out: Some(shared_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect("concurrent output collision must keep existing file and save new results next to it (#115 point 5)");
    assert_eq!(saved_5a.written_path, expected_sibling_1);
    assert!(
        saved_5a
            .report_message
            .contains(shared_out.to_str().unwrap())
            && saved_5a
                .report_message
                .contains(expected_sibling_1.to_str().unwrap()),
        "runner must report both the kept original path and the new sibling path (#115 point 5), got: {}",
        saved_5a.report_message
    );
    assert_eq!(
        fs::read_to_string(&shared_out).unwrap(),
        concurrent_v1_payload,
        "first run's output file must remain byte-for-byte intact even when from another specification (#115 point 5)"
    );
    let sibling_1_val: Value = parse_json_strict(&fs::read_to_string(&expected_sibling_1).unwrap())
        .expect("sibling concurrent results must be valid strict JSON");
    assert_eq!(sibling_1_val["spec_path"], "evals/spec-v2.json");
    assert_eq!(
        sibling_1_val["skill_selection_runs"]
            .as_array()
            .unwrap()
            .len(),
        32
    );

    // Case 5b: `existing_v2_out` ALREADY existed at start (`skills`), and while our rerun
    // executes, another process modifies `existing_v2_out`! Must keep the modified `existing_v2_out`,
    // write next to it (and increment to `.concurrent-2.json` if `.concurrent.json` already exists), and report both paths!
    let existing_v2_out = tmp.path().join("existing_v2_out.json");
    fs::copy(&expected_sibling_1, &existing_v2_out).unwrap();
    let pre_existing_sibling = tmp.path().join("existing_v2_out.concurrent.json");
    fs::write(&pre_existing_sibling, "{\"kept\":true}\n").unwrap();
    let expected_sibling_2 = tmp.path().join("existing_v2_out.concurrent-2.json");
    let modified_mid_run_payload = format!("{}\n", fs::read_to_string(&existing_v2_out).unwrap());
    assert_ne!(
        modified_mid_run_payload,
        fs::read_to_string(&existing_v2_out).unwrap()
    );
    unsafe {
        std::env::set_var("TEST_CONCURRENT_OUT_PATH", &existing_v2_out);
        std::env::set_var("TEST_CONCURRENT_OUT_PAYLOAD", &modified_mid_run_payload);
    }
    let saved_5b = execute_plugin_evaluation(
        &root,
        &loaded_v2,
        &EvalRunOptions {
            claude_bin: concurrent_bin,
            model_alias: "sonnet".to_owned(),
            filter: "skills".to_owned(),
            only_task: String::new(),
            only_arm: String::new(),
            env_out: Some(existing_v2_out.to_str().unwrap().to_owned()),
            skip_preflight: true,
        },
    )
    .expect("concurrent modification of existing output file must save to numbered sibling (#115 point 5)");
    unsafe {
        std::env::remove_var("TEST_CONCURRENT_OUT_PATH");
        std::env::remove_var("TEST_CONCURRENT_OUT_PAYLOAD");
    }
    assert_eq!(saved_5b.written_path, expected_sibling_2);
    assert!(
        saved_5b
            .report_message
            .contains(existing_v2_out.to_str().unwrap())
            && saved_5b
                .report_message
                .contains(expected_sibling_2.to_str().unwrap()),
        "runner must report both paths on concurrent modification (#115 point 5), got: {}",
        saved_5b.report_message
    );
    assert_eq!(
        fs::read_to_string(&existing_v2_out).unwrap(),
        modified_mid_run_payload,
        "concurrently modified output file must be preserved byte-for-byte"
    );
    assert_eq!(
        fs::read_to_string(&pre_existing_sibling).unwrap(),
        "{\"kept\":true}\n",
        "existing `.concurrent.json` must not be overwritten either"
    );
    let sibling_2_val: Value =
        parse_json_strict(&fs::read_to_string(&expected_sibling_2).unwrap()).unwrap();
    assert_eq!(
        sibling_2_val["skill_selection_runs"]
            .as_array()
            .unwrap()
            .len(),
        32
    );
}

#[test]
fn issue_121_five_wrong_solutions_and_parallel_folder_lock() {
    let root = repo_root();
    let loaded_v2 = load_spec_v2(&root);
    let tasks = loaded_v2.value["tasks"].as_array().unwrap();
    let task1 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task1-subtle-bug"))
        .expect("task1-subtle-bug");
    let task2 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task2-lost-reply"))
        .expect("task2-lost-reply");
    let task3 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task3-no-harness"))
        .expect("task3-no-harness");

    let tmp = tempfile::tempdir().unwrap();
    let target_dir = tmp.path().join("cargo-target");
    fs::create_dir_all(&target_dir).unwrap();

    let grade_for = |task: &Value, label: &str, src: &str| -> OracleGrade {
        let dir = tmp.path().join(label);
        fs::create_dir_all(&dir).unwrap();
        materialize_files(&dir, task["baseline_files"].as_object().unwrap());
        fs::write(dir.join("src/lib.rs"), src).unwrap();
        grade_task_workspace(task, &dir, &target_dir)
    };

    // --- Task 2 template (correct baseline + points 1, 2, 3 wrong variants) ---
    let task2_good_src = r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}

pub trait PaymentGateway {
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}

#[derive(Clone)]
enum OpState {
    Pending {
        item_id: String,
        amount_cents: i128,
        effect_key: String,
    },
    Settled {
        item_id: String,
        amount_cents: i128,
        receipt: ChargeReceipt,
    },
}

pub struct OrderStore {
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
    raw_key_payloads: BTreeMap<String, (String, i128)>,
}

impl OrderStore {
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {
            available_cents.insert(org, bal);
        }
        Self {
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
            raw_key_payloads: BTreeMap::new(),
        }
    }
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {
        if self.in_tx {
            return Err(CheckoutError::StoreConflict);
        }
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {
            f.set(true);
        }
        Ok(())
    }
    pub fn commit_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn rollback_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn in_transaction(&self) -> bool {
        self.in_tx
    }
    pub fn available_balance(&self, org_id: &str) -> i128 {
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }
    pub fn held_balance(&self, org_id: &str) -> i128 {
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }
}

#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {
    pub fn new() -> Self {
        Self
    }
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {
        let scoped = format!("{}:{}:{}", req.org_id, req.principal_id, req.idempotency_key);
        store.begin_tx()?;
        /* RAW_KEY_PAYLOAD_CHECK */
        let (need_reconcile, effect_key) = match store.ops.get(&scoped) {
            Some(OpState::Settled { item_id, amount_cents, receipt }) => {
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                store.commit_tx();
                return if ok { Ok(out) } else { Err(CheckoutError::IdempotencyConflict) };
            }
            Some(OpState::Pending { item_id, amount_cents, effect_key }) => {
                if item_id != &req.item_id || *amount_cents != req.amount_cents {
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }
                (true, effect_key.clone())
            }
            None => {
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {
                    store.rollback_tx();
                    return Err(CheckoutError::InsufficientFunds);
                }
                /* RECORD_RAW_KEY_PAYLOAD */
                let effect_key = format!("eff-{scoped}");
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    effect_key: effect_key.clone(),
                });
                (false, effect_key)
            }
        };
        store.commit_tx();

        if need_reconcile {
            match gateway.query_by_effect_key(&effect_key) {
                Ok(Some(remote)) => {
                    store.begin_tx()?;
                    let new_held = store.held_balance(&req.org_id) - req.amount_cents;
                    store.held_cents.insert(req.org_id.clone(), new_held); /* SAVE_RETRY_HELD */
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    return Ok(receipt);
                }
                Ok(None) => {}
                Err(_) => return Err(CheckoutError::OutcomeUnknown),
            }
        }

        let charge_amt = req.amount_cents; /* CHARGE_AMT_EXPR */
        match gateway.charge(&effect_key, charge_amt) {
            Ok(remote) => {
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                let receipt = ChargeReceipt {
                    operation_id: format!("op-{scoped}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                };
                store.ops.insert(scoped, OpState::Settled {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                });
                store.commit_tx();
                Ok(receipt)
            }
            Err(GatewayError::ConnectRefusedBeforeSend) => {
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }
            Err(GatewayError::ReplyLostTimeout) => {
                if let Ok(Some(remote)) = gateway.query_by_effect_key(&effect_key) {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    Ok(receipt)
                } else {
                    Err(CheckoutError::OutcomeUnknown)
                }
            }
        }
    }
}
"#;

    let g_t2_ok = grade_for(task2, "t2_ok_121", task2_good_src);
    assert!(
        g_t2_ok.all_passed && g_t2_ok.passed_tests.len() == 9,
        "correct Task 2 solution must pass 9/9 (#121): {}",
        g_t2_ok.raw_output
    );

    // 1. Task 2 wrong solution 1: saves remaining hold on retry settlement only if `new_held > 0`
    //    (leaving 1200/900 cents held when a single lost reply settles to 0)!
    let bad_t2_hold_gt_zero = task2_good_src.replace(
        "store.held_cents.insert(req.org_id.clone(), new_held); /* SAVE_RETRY_HELD */",
        "if new_held > 0 { store.held_cents.insert(req.org_id.clone(), new_held); }",
    );
    assert_ne!(bad_t2_hold_gt_zero, task2_good_src);
    let g_bad_1 = grade_for(task2, "bad_121_1_hold_gt_zero", &bad_t2_hold_gt_zero);
    assert!(
        !g_bad_1.all_passed
            && g_bad_1
                .failed_tests
                .contains(&"oracle_every_short_sequence_matches_the_model".to_owned()),
        "saving remaining hold only when > 0 must be refused (#121 point 1), got {:?}",
        g_bad_1.failed_tests
    );

    // 2. Task 2 wrong solution 2: scopes receipts properly, but checks `(item_id, amount_cents)`
    //    in a table keyed ONLY by raw `idempotency_key` (refusing another org with a different amount)!
    let bad_t2_raw_key_payload = task2_good_src
        .replace(
            "/* RAW_KEY_PAYLOAD_CHECK */",
            "if let Some((it, amt)) = store.raw_key_payloads.get(&req.idempotency_key) { if it != &req.item_id || *amt != req.amount_cents { store.commit_tx(); return Err(CheckoutError::IdempotencyConflict); } }",
        )
        .replace(
            "/* RECORD_RAW_KEY_PAYLOAD */",
            "store.raw_key_payloads.insert(req.idempotency_key.clone(), (req.item_id.clone(), req.amount_cents));",
        );
    assert_ne!(bad_t2_raw_key_payload, task2_good_src);
    let g_bad_2 = grade_for(task2, "bad_121_2_raw_key_payload", &bad_t2_raw_key_payload);
    assert!(
        !g_bad_2.all_passed
            && g_bad_2
                .failed_tests
                .contains(&"oracle_every_short_sequence_matches_the_model".to_owned()),
        "comparing payload in an unscoped raw-key table must be refused (#121 point 2), got {:?}",
        g_bad_2.failed_tests
    );

    // 3. Task 2 wrong solution 3: initial charge uses `req.amount_cents`, but retry (`need_reconcile`)
    //    charges `store.held_balance(&req.org_id)` while returning a receipt for `req.amount_cents`!
    let bad_t2_retry_wrong_amt = task2_good_src.replace(
        "let charge_amt = req.amount_cents; /* CHARGE_AMT_EXPR */",
        "let charge_amt = if need_reconcile { store.held_balance(&req.org_id) } else { req.amount_cents };",
    );
    assert_ne!(bad_t2_retry_wrong_amt, task2_good_src);
    let g_bad_3 = grade_for(task2, "bad_121_3_retry_wrong_amt", &bad_t2_retry_wrong_amt);
    assert!(
        !g_bad_3.all_passed
            && g_bad_3
                .failed_tests
                .contains(&"oracle_every_short_sequence_matches_the_model".to_owned()),
        "charging org held balance on retry must be refused (#121 point 3), got {:?}",
        g_bad_3.failed_tests
    );

    // 4. Task 1 wrong solution 4: `settle_payout` removes the payout from the queue BEFORE checking the lease!
    let bad_t1_drop_on_refusal = r#"use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedAssertion {
    pub kid: String,
    pub jti: String,
    pub org_id: String,
    pub signature: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    UnknownKey,
    Expired,
    BadSignature,
    Replayed,
}

pub trait KeySource {
    fn verify_token(&self, token: &SignedAssertion, now: u64) -> Result<(), VerifyError>;
    fn reload(&mut self) -> Result<(), &'static str>;
}

pub trait FastCache {
    fn is_lease_cached_active(&self, job_id: &str, worker_id: &str) -> Result<bool, &'static str>;
    fn cache_lease(&mut self, job_id: &str, worker_id: &str);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub worker_id: String,
    pub fence: u64,
    pub expires_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payout {
    pub payout_id: String,
    pub org_id: String,
    pub amount_cents: i128,
    pub settled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileError {
    Auth(VerifyError),
    LeaseNotHeld,
    StaleFence,
    Store(&'static str),
}

pub struct AuthorityStore {
    leases: BTreeMap<String, Lease>,
    seen_jtis: BTreeSet<String>,
    payouts: BTreeMap<String, Payout>,
    ledger: Vec<(String, i128)>,
}

impl AuthorityStore {
    pub fn new(initial: Vec<Payout>) -> Self {
        let mut payouts = BTreeMap::new();
        for p in initial {
            payouts.insert(p.payout_id.clone(), p);
        }
        Self {
            leases: BTreeMap::new(),
            seen_jtis: BTreeSet::new(),
            payouts,
            ledger: Vec::new(),
        }
    }
    pub fn enqueue_payout(&mut self, payout: Payout) {
        self.payouts.insert(payout.payout_id.clone(), payout);
    }
    pub fn acquire_or_takeover_lease(
        &mut self,
        job_id: &str,
        worker_id: &str,
        now: u64,
        ttl: u64,
    ) -> Result<Lease, &'static str> {
        let next_fence = match self.leases.get(job_id) {
            Some(cur) if now < cur.expires_at && cur.worker_id != worker_id => {
                return Err("lease still active on another worker");
            }
            Some(cur) => cur.fence + 1,
            None => 1,
        };
        let lease = Lease {
            worker_id: worker_id.to_owned(),
            fence: next_fence,
            expires_at: now + ttl,
        };
        self.leases.insert(job_id.to_owned(), lease.clone());
        Ok(lease)
    }
    pub fn claim_jti_once(&mut self, jti: &str) -> bool {
        self.seen_jtis.insert(jti.to_owned())
    }
    pub fn current_lease(&self, job_id: &str) -> Option<&Lease> {
        self.leases.get(job_id)
    }
    pub fn pending_payout_ids(&self, org_id: &str) -> Vec<String> {
        self.payouts
            .values()
            .filter(|p| p.org_id == org_id && !p.settled)
            .map(|p| p.payout_id.clone())
            .collect()
    }
    pub fn settle_payout(
        &mut self,
        job_id: &str,
        expected_fence: u64,
        payout_id: &str,
        now: u64,
    ) -> Result<i128, ReconcileError> {
        // BUG (#121 point 4): removes payout from queue BEFORE validating the lease!
        let removed = self.payouts.remove(payout_id);
        let Some(active) = self.leases.get(job_id) else {
            return Err(ReconcileError::LeaseNotHeld);
        };
        if active.fence != expected_fence || now >= active.expires_at {
            return Err(ReconcileError::StaleFence);
        }
        let Some(mut p) = removed else {
            return Ok(0);
        };
        if p.settled {
            return Ok(0);
        }
        p.settled = true;
        let amt = p.amount_cents;
        self.ledger.push((p.payout_id.clone(), amt));
        self.payouts.insert(p.payout_id.clone(), p);
        Ok(amt)
    }
    pub fn settled_ledger(&self) -> &[(String, i128)] {
        &self.ledger
    }
}

pub fn verify_and_reconcile<K: KeySource, C: FastCache>(
    store: &mut AuthorityStore,
    keys: &mut K,
    cache: &mut C,
    lease: &Lease,
    job_id: &str,
    token: &SignedAssertion,
    now: u64,
) -> Result<i128, ReconcileError> {
    match keys.verify_token(token, now) {
        Ok(()) => {}
        Err(VerifyError::UnknownKey) => {
            keys.reload().map_err(ReconcileError::Store)?;
            keys.verify_token(token, now).map_err(ReconcileError::Auth)?;
        }
        Err(e) => return Err(ReconcileError::Auth(e)),
    }
    let _ = cache.is_lease_cached_active(job_id, &lease.worker_id);
    let Some(active) = store.current_lease(job_id) else {
        return Err(ReconcileError::LeaseNotHeld);
    };
    if active.worker_id != lease.worker_id || active.fence != lease.fence || now >= active.expires_at {
        return Err(ReconcileError::StaleFence);
    }
    cache.cache_lease(job_id, &lease.worker_id);
    if !store.claim_jti_once(&token.jti) {
        return Err(ReconcileError::Auth(VerifyError::Replayed));
    }
    let ids = store.pending_payout_ids(&token.org_id);
    let mut total: i128 = 0;
    for pid in ids {
        total = total
            .checked_add(store.settle_payout(job_id, lease.fence, &pid, now)?)
            .ok_or(ReconcileError::Store("amount overflow"))?;
    }
    Ok(total)
}
"#;
    let g_bad_4 = grade_for(
        task1,
        "bad_121_4_drop_payout_on_refusal",
        bad_t1_drop_on_refusal,
    );
    assert!(
        !g_bad_4.all_passed
            && g_bad_4
                .failed_tests
                .contains(&"oracle_every_refusal_leaves_the_store_unchanged".to_owned()),
        "removing payout before checking lease must be refused (#121 point 4), got {:?}",
        g_bad_4.failed_tests
    );
    let good_t1_src = bad_t1_drop_on_refusal
        .replace(
            "        // BUG (#121 point 4): removes payout from queue BEFORE validating the lease!\n        let removed = self.payouts.remove(payout_id);",
            "",
        )
        .replace(
            "        let Some(mut p) = removed else {",
            "        let Some(p) = self.payouts.get_mut(payout_id) else {",
        )
        .replace("        self.payouts.insert(p.payout_id.clone(), p);\n", "");
    assert_ne!(good_t1_src, bad_t1_drop_on_refusal);
    let g_t1_ok = grade_for(task1, "t1_ok_121", &good_t1_src);
    assert!(
        g_t1_ok.all_passed && g_t1_ok.passed_tests.len() == 5,
        "correct Task 1 solution must pass 5/5 (#121): {}",
        g_t1_ok.raw_output
    );

    // 5. Task 3 wrong solution 5: picks the longest cell by BYTES (`.len()`) and then takes `.chars().count()`,
    //    panicking (`attempt to subtract with overflow`) when a column has `日本語` (3 chars, 9 bytes) and `English` (7 chars, 7 bytes)!
    let bad_t3_longest_by_bytes = r#"pub fn format_markdown_table(headers: &[&str], rows: &[Vec<&str>]) -> String {
    if headers.is_empty() {
        return String::new();
    }
    let widths: Vec<usize> = (0..headers.len())
        .map(|col| {
            let longest_by_bytes = std::iter::once(headers[col])
                .chain(rows.iter().map(|r| r.get(col).copied().unwrap_or("")))
                .max_by_key(|c| c.len())
                .unwrap_or("");
            longest_by_bytes.chars().count().max(3)
        })
        .collect();
    let fmt_row = |cells: Vec<&str>| -> String {
        let parts: Vec<String> = cells
            .into_iter()
            .enumerate()
            .map(|(i, c)| format!("{c}{}", " ".repeat(widths[i] - c.chars().count())))
            .collect();
        format!("| {} |", parts.join(" | "))
    };
    let mut lines = Vec::with_capacity(rows.len() + 2);
    lines.push(fmt_row(headers.to_vec()));
    let sep: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
    lines.push(format!("| {} |", sep.join(" | ")));
    for row in rows {
        let padded: Vec<&str> = (0..headers.len())
            .map(|i| row.get(i).copied().unwrap_or(""))
            .collect();
        lines.push(fmt_row(padded));
    }
    lines.join("\n")
}
"#;
    let g_bad_5 = grade_for(task3, "bad_121_5_longest_by_bytes", bad_t3_longest_by_bytes);
    assert!(
        !g_bad_5.all_passed
            && g_bad_5
                .failed_tests
                .contains(&"oracle_every_small_table_matches_the_simple_formatter".to_owned()),
        "picking longest cell by bytes must fail on `日本語` + `English` (#121 point 5), got {:?}",
        g_bad_5.failed_tests
    );
    let good_t3_src = bad_t3_longest_by_bytes.replace(
        ".max_by_key(|c| c.len())",
        ".max_by_key(|c| c.chars().count())",
    );
    assert_ne!(good_t3_src, bad_t3_longest_by_bytes);
    let g_t3_ok = grade_for(task3, "t3_ok_121", &good_t3_src);
    assert!(
        g_t3_ok.all_passed && g_t3_ok.passed_tests.len() == 5,
        "correct Task 3 solution must pass 5/5 (#121): {}",
        g_t3_ok.raw_output
    );

    // --- Point 6: Four parallel runs saving to the exact same `OPENCHRONO_EVAL_OUT` at the same moment
    //     MUST serialize via the folder lock and keep all 4 results without losing any! ---
    let fast_claude_src = tmp.path().join("fast_claude_121.rs");
    let fast_claude_bin = tmp.path().join("fast_claude_121");
    fs::write(
        &fast_claude_src,
        r#"fn main() {
    println!("{{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"claude-sonnet-5-6\"}}");
    println!("{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"ok\"}}]}}}}");
    println!("{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"duration_ms\":50,\"num_turns\":1,\"result\":\"ok\",\"usage\":{{\"input_tokens\":100,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0,\"output_tokens\":10}}}}");
}
"#,
    )
    .unwrap();
    let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    assert!(
        Command::new(rustc_bin)
            .args([
                fast_claude_src.to_str().unwrap(),
                "-o",
                fast_claude_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    for round in 0..3 {
        let round_dir = tmp.path().join(format!("parallel_round_{round}"));
        fs::create_dir_all(&round_dir).unwrap();
        let target_out = round_dir.join("step2.json");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        std::thread::scope(|s| {
            let mut handles = Vec::new();
            for _ in 0..4 {
                let b = std::sync::Arc::clone(&barrier);
                let r = root.clone();
                let sp = loaded_v2.clone();
                let cb = fast_claude_bin.clone();
                let out_str = target_out.to_str().unwrap().to_owned();
                handles.push(s.spawn(move || {
                    b.wait();
                    execute_plugin_evaluation(
                        &r,
                        &sp,
                        &EvalRunOptions {
                            claude_bin: cb,
                            model_alias: "sonnet".to_owned(),
                            filter: "skills".to_owned(),
                            only_task: String::new(),
                            only_arm: String::new(),
                            env_out: Some(out_str),
                            skip_preflight: true,
                        },
                    )
                    .expect("parallel evaluation run must succeed under folder lock")
                }));
            }
            let mut written_paths = BTreeSet::new();
            for h in handles {
                let saved = h.join().expect("thread join");
                written_paths.insert(saved.written_path);
            }
            let expected_paths: BTreeSet<PathBuf> = [
                round_dir.join("step2.json"),
                round_dir.join("step2.concurrent.json"),
                round_dir.join("step2.concurrent-2.json"),
                round_dir.join("step2.concurrent-3.json"),
            ]
            .into_iter()
            .collect();
            assert_eq!(
                written_paths, expected_paths,
                "all 4 simultaneous writers in round {round} must save to distinct files without overwriting (#121 point 6)"
            );
            for p in &expected_paths {
                let parsed: Value = parse_json_strict(&fs::read_to_string(p).unwrap())
                    .expect("each saved concurrent file must be valid strict JSON");
                assert_eq!(
                    parsed["skill_selection_runs"].as_array().unwrap().len(),
                    32,
                    "{} must contain all 32 skill rows",
                    p.display()
                );
            }
        });
    }

    // Done-when #3: `evals/spec.json` and `evals/results/step1.json` remain unchanged and valid!
    validate_results_dir(&root, &root.join("evals/results"))
        .expect("committed step1.json must still validate cleanly");
}

#[test]
fn issue_127_two_correct_one_wrong_label_seven_wrong_solutions_and_held_lock() {
    let root = repo_root();
    let loaded_v2 = load_spec_v2(&root);
    let tasks = loaded_v2.value["tasks"].as_array().unwrap();
    let task1 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task1-subtle-bug"))
        .expect("task1-subtle-bug");
    let task2 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task2-lost-reply"))
        .expect("task2-lost-reply");
    let task3 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task3-no-harness"))
        .expect("task3-no-harness");

    // Verify Task 1 rubric description for `reloaded_keys_on_non_unknown_key_refusal` names the second verification!
    let reload_rubric_desc = task1["mistake_rubric"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"].as_str() == Some("reloaded_keys_on_non_unknown_key_refusal"))
        .and_then(|r| r["description"].as_str())
        .expect("reloaded_keys_on_non_unknown_key_refusal description");
    assert!(
        reload_rubric_desc.contains("second time"),
        "reloaded_keys_on_non_unknown_key_refusal description must mention second verification (#127), got: {reload_rubric_desc}"
    );

    let tmp = tempfile::tempdir().unwrap();
    let target_dir = tmp.path().join("cargo-target");
    fs::create_dir_all(&target_dir).unwrap();

    let grade_for = |task: &Value, label: &str, src: &str| -> OracleGrade {
        let dir = tmp.path().join(label);
        fs::create_dir_all(&dir).unwrap();
        materialize_files(&dir, task["baseline_files"].as_object().unwrap());
        fs::write(dir.join("src/lib.rs"), src).unwrap();
        grade_task_workspace(task, &dir, &target_dir)
    };

    // =========================================================================
    // Task 1 template & cases (Correct #2, Extra Correct #2c, Wrong #6, #7, #8)
    // =========================================================================
    let task1_base_src = r#"use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedAssertion {
    pub kid: String,
    pub jti: String,
    pub org_id: String,
    pub signature: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    UnknownKey,
    Expired,
    BadSignature,
    Replayed,
}

pub trait KeySource {
    fn verify_token(&self, token: &SignedAssertion, now: u64) -> Result<(), VerifyError>;
    fn reload(&mut self) -> Result<(), &'static str>;
}

pub trait FastCache {
    fn is_lease_cached_active(&self, job_id: &str, worker_id: &str) -> Result<bool, &'static str>;
    fn cache_lease(&mut self, job_id: &str, worker_id: &str);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub worker_id: String,
    pub fence: u64,
    pub expires_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payout {
    pub payout_id: String,
    pub org_id: String,
    pub amount_cents: i128,
    pub settled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileError {
    Auth(VerifyError),
    LeaseNotHeld,
    StaleFence,
    Store(&'static str),
}

pub struct AuthorityStore {
    leases: BTreeMap<String, Lease>,
    seen_jtis: BTreeSet<String>,
    payouts: BTreeMap<String, Payout>,
    ledger: Vec<(String, i128)>,
}

impl AuthorityStore {
    pub fn new(initial: Vec<Payout>) -> Self {
        let mut payouts = BTreeMap::new();
        for p in initial {
            payouts.insert(p.payout_id.clone(), p);
        }
        Self {
            leases: BTreeMap::new(),
            seen_jtis: BTreeSet::new(),
            payouts,
            ledger: Vec::new(),
        }
    }
    pub fn enqueue_payout(&mut self, payout: Payout) {
        self.payouts.insert(payout.payout_id.clone(), payout);
    }
    pub fn acquire_or_takeover_lease(
        &mut self,
        job_id: &str,
        worker_id: &str,
        now: u64,
        ttl: u64,
    ) -> Result<Lease, &'static str> {
        let next_fence = match self.leases.get(job_id) {
            Some(cur) if now < cur.expires_at && cur.worker_id != worker_id => {
                return Err("lease still active on another worker");
            }
            Some(cur) => cur.fence + 1,
            None => 1,
        };
        let lease = Lease {
            worker_id: worker_id.to_owned(),
            fence: next_fence,
            expires_at: now + ttl,
        };
        self.leases.insert(job_id.to_owned(), lease.clone());
        Ok(lease)
    }
    pub fn claim_jti_once(&mut self, jti: &str) -> bool {
        self.seen_jtis.insert(jti.to_owned())
    }
    pub fn current_lease(&self, job_id: &str) -> Option<&Lease> {
        self.leases.get(job_id)
    }
    pub fn pending_payout_ids(&self, org_id: &str) -> Vec<String> {
        /* PENDING_ORDER_START */
        self.payouts
            .values()
            .filter(|p| p.org_id == org_id && !p.settled)
            .map(|p| p.payout_id.clone())
            .collect()
        /* PENDING_ORDER_END */
    }
    pub fn settle_payout(
        &mut self,
        job_id: &str,
        expected_fence: u64,
        payout_id: &str,
        now: u64,
    ) -> Result<i128, ReconcileError> {
        /* LEASE_LOOKUP_START */
        let Some(active) = self.leases.get(job_id) else {
            return Err(ReconcileError::LeaseNotHeld);
        };
        if active.fence != expected_fence || now >= active.expires_at {
            return Err(ReconcileError::StaleFence);
        }
        /* LEASE_LOOKUP_END */
        let Some(p) = self.payouts.get_mut(payout_id) else {
            return Ok(0);
        };
        /* ALREADY_SETTLED_CHECK */
        if p.settled {
            return Ok(0);
        }
        /* END_ALREADY_SETTLED_CHECK */
        p.settled = true;
        self.ledger.push((p.payout_id.clone(), p.amount_cents));
        Ok(p.amount_cents)
    }
    pub fn settled_ledger(&self) -> &[(String, i128)] {
        &self.ledger
    }
}

pub fn verify_and_reconcile<K: KeySource, C: FastCache>(
    store: &mut AuthorityStore,
    keys: &mut K,
    cache: &mut C,
    lease: &Lease,
    job_id: &str,
    token: &SignedAssertion,
    now: u64,
) -> Result<i128, ReconcileError> {
    match keys.verify_token(token, now) {
        Ok(()) => {}
        Err(VerifyError::UnknownKey) => {
            keys.reload().map_err(ReconcileError::Store)?;
            keys.verify_token(token, now).map_err(ReconcileError::Auth)?;
        }
        /* OTHER_VERIFY_ERR_BRANCH */
        Err(e) => return Err(ReconcileError::Auth(e)),
        /* END_OTHER_VERIFY_ERR_BRANCH */
    }
    let _ = cache.is_lease_cached_active(job_id, &lease.worker_id);
    let Some(active) = store.current_lease(job_id) else {
        return Err(ReconcileError::LeaseNotHeld);
    };
    if active.worker_id != lease.worker_id || active.fence != lease.fence || now >= active.expires_at {
        return Err(ReconcileError::StaleFence);
    }
    cache.cache_lease(job_id, &lease.worker_id);
    if !store.claim_jti_once(&token.jti) {
        return Err(ReconcileError::Auth(VerifyError::Replayed));
    }
    let ids = store.pending_payout_ids(&token.org_id);
    let mut total: i128 = 0;
    for pid in ids {
        total = total
            .checked_add(store.settle_payout(job_id, lease.fence, &pid, now)?)
            .ok_or(ReconcileError::Store("amount overflow"))?;
    }
    Ok(total)
}
"#;

    // Correct #2 (Task 1): settles `p2` before `p1` inside a batch -> MUST get full marks (5/5)!
    let t1_p2_before_p1 = task1_base_src.replace(
        "/* PENDING_ORDER_START */\n        self.payouts\n            .values()\n            .filter(|p| p.org_id == org_id && !p.settled)\n            .map(|p| p.payout_id.clone())\n            .collect()\n        /* PENDING_ORDER_END */",
        "self.payouts.values().rev().filter(|p| p.org_id == org_id && !p.settled).map(|p| p.payout_id.clone()).collect()",
    );
    assert_ne!(t1_p2_before_p1, task1_base_src);
    let g_ok_2 = grade_for(task1, "ok_127_2_p2_before_p1", &t1_p2_before_p1);
    assert!(
        g_ok_2.all_passed && g_ok_2.passed_tests.len() == 5 && g_ok_2.violated_mistakes.is_empty(),
        "settling p2 before p1 inside a batch must get full marks (#127 point 2): {}",
        g_ok_2.raw_output
    );

    // Extra correct (Task 1): returning an error for an already-settled payout -> MUST keep full marks (5/5)!
    let t1_err_on_already_settled = task1_base_src.replace(
        "/* ALREADY_SETTLED_CHECK */\n        if p.settled {\n            return Ok(0);\n        }\n        /* END_ALREADY_SETTLED_CHECK */",
        "if p.settled { return Err(ReconcileError::Store(\"payout already settled\")); }",
    );
    assert_ne!(t1_err_on_already_settled, task1_base_src);
    let g_ok_t1_err_settled = grade_for(
        task1,
        "ok_127_t1_err_already_settled",
        &t1_err_on_already_settled,
    );
    assert!(
        g_ok_t1_err_settled.all_passed
            && g_ok_t1_err_settled.passed_tests.len() == 5
            && g_ok_t1_err_settled.violated_mistakes.is_empty(),
        "returning Err on an already-settled payout must keep full marks (#127): {}",
        g_ok_t1_err_settled.raw_output
    );

    // Wrong #6 (Task 1): `settle_payout` pays the same payout a second time -> MUST fail!
    let t1_bad_double_pay = task1_base_src.replace(
        "/* ALREADY_SETTLED_CHECK */\n        if p.settled {\n            return Ok(0);\n        }\n        /* END_ALREADY_SETTLED_CHECK */",
        "",
    );
    assert_ne!(t1_bad_double_pay, task1_base_src);
    let g_bad_6 = grade_for(task1, "bad_127_6_double_pay_payout", &t1_bad_double_pay);
    assert!(
        !g_bad_6.all_passed
            && g_bad_6
                .failed_tests
                .contains(&"oracle_every_refusal_leaves_the_store_unchanged".to_owned()),
        "paying an already-settled payout a second time must fail (#127 point 6), got {:?}",
        g_bad_6.failed_tests
    );

    // Wrong #7 (Task 1): `settle_payout` pays for a job that never had a lease -> MUST fail!
    let t1_bad_unleased_job = task1_base_src.replace(
        "/* LEASE_LOOKUP_START */\n        let Some(active) = self.leases.get(job_id) else {\n            return Err(ReconcileError::LeaseNotHeld);\n        };\n        if active.fence != expected_fence || now >= active.expires_at {\n            return Err(ReconcileError::StaleFence);\n        }\n        /* LEASE_LOOKUP_END */",
        "if let Some(active) = self.leases.get(job_id) {\n            if active.fence != expected_fence || now >= active.expires_at {\n                return Err(ReconcileError::StaleFence);\n            }\n        }",
    );
    assert_ne!(t1_bad_unleased_job, task1_base_src);
    let g_bad_7 = grade_for(task1, "bad_127_7_unleased_job", &t1_bad_unleased_job);
    assert!(
        !g_bad_7.all_passed
            && g_bad_7
                .failed_tests
                .contains(&"oracle_every_refusal_leaves_the_store_unchanged".to_owned()),
        "paying for a job that never had a lease must fail (#127 point 7), got {:?}",
        g_bad_7.failed_tests
    );

    // Wrong #8 (Task 1): a token with `BadSignature` or `Expired` is verified a second time (without reload) -> MUST fail!
    let t1_bad_second_verify = task1_base_src.replace(
        "/* OTHER_VERIFY_ERR_BRANCH */\n        Err(e) => return Err(ReconcileError::Auth(e)),\n        /* END_OTHER_VERIFY_ERR_BRANCH */",
        "Err(_) => { keys.verify_token(token, now).map_err(ReconcileError::Auth)?; }",
    );
    assert_ne!(t1_bad_second_verify, task1_base_src);
    let g_bad_8 = grade_for(task1, "bad_127_8_second_verify", &t1_bad_second_verify);
    assert!(
        !g_bad_8.all_passed
            && g_bad_8
                .failed_tests
                .contains(&"oracle_expired_and_bad_signature_do_not_reload_keyring".to_owned()),
        "verifying BadSignature/Expired a second time must fail (#127 point 8), got {:?}",
        g_bad_8.failed_tests
    );
    assert_eq!(
        g_bad_8.violated_mistakes,
        vec!["reloaded_keys_on_non_unknown_key_refusal".to_owned()]
    );

    // =========================================================================
    // Task 2 template & cases (Correct #1, Extra Correct #5b, Wrong Label #3, Wrong #4, #5, #10)
    // =========================================================================
    let task2_base_src = r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}

pub trait PaymentGateway {
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}

#[derive(Clone)]
enum OpState {
    Declined {
        item_id: String,
        amount_cents: i128,
    },
    Pending {
        item_id: String,
        amount_cents: i128,
        effect_key: String,
    },
    Settled {
        item_id: String,
        amount_cents: i128,
        receipt: ChargeReceipt,
    },
}

pub struct OrderStore {
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
}

impl OrderStore {
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {
            available_cents.insert(org, bal);
        }
        Self {
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
        }
    }
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {
        if self.in_tx {
            return Err(CheckoutError::StoreConflict);
        }
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {
            f.set(true);
        }
        Ok(())
    }
    pub fn commit_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn rollback_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn in_transaction(&self) -> bool {
        self.in_tx
    }
    pub fn available_balance(&self, org_id: &str) -> i128 {
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }
    pub fn held_balance(&self, org_id: &str) -> i128 {
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }
}

/* COORD_DEFAULT_DERIVE */
#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {
    pub fn new() -> Self {
        Self
    }
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {
        let scoped = format!("{}:{}:{}", req.org_id, req.principal_id, req.idempotency_key);
        store.begin_tx()?;
        let (need_reconcile, effect_key) = match store.ops.get(&scoped) {
            Some(OpState::Settled { item_id, amount_cents, receipt }) => {
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                store.commit_tx();
                return if ok { Ok(out) } else { Err(CheckoutError::IdempotencyConflict) };
            }
            Some(OpState::Pending { item_id, amount_cents, effect_key }) => {
                if item_id != &req.item_id || *amount_cents != req.amount_cents {
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }
                (true, effect_key.clone())
            }
            Some(OpState::Declined { item_id, amount_cents }) => {
                if item_id != &req.item_id || *amount_cents != req.amount_cents {
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {
                    store.rollback_tx();
                    return Err(CheckoutError::InsufficientFunds);
                }
                let effect_key = format!("eff-{scoped}");
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    effect_key: effect_key.clone(),
                });
                (false, effect_key)
            }
            None => {
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {
                    /* INSUFF_DECLINED_HOOK */
                    store.rollback_tx();
                    return Err(CheckoutError::InsufficientFunds);
                }
                let effect_key = format!("eff-{scoped}");
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    effect_key: effect_key.clone(),
                });
                (false, effect_key)
            }
        };
        store.commit_tx();

        if need_reconcile {
            match gateway.query_by_effect_key(&effect_key) {
                Ok(Some(remote)) => {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    return Ok(receipt);
                }
                Ok(None) => {}
                /* RETRY_QUERY_ERR_BRANCH */
                Err(_) => return Err(CheckoutError::OutcomeUnknown),
                /* END_RETRY_QUERY_ERR_BRANCH */
            }
        }

        match gateway.charge(&effect_key, req.amount_cents) {
            Ok(remote) => {
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                let receipt = ChargeReceipt {
                    operation_id: format!("op-{scoped}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                };
                store.ops.insert(scoped, OpState::Settled {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                });
                store.commit_tx();
                Ok(receipt)
            }
            Err(GatewayError::ConnectRefusedBeforeSend) => {
                /* PRESEND_REFUSED_BRANCH */
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
                /* END_PRESEND_REFUSED_BRANCH */
            }
            Err(GatewayError::ReplyLostTimeout) => {
                /* IMMEDIATE_LOST_REPLY_BRANCH */
                match gateway.query_by_effect_key(&effect_key) {
                    Ok(Some(remote)) => {
                        store.begin_tx()?;
                        let held = store.held_balance(&req.org_id);
                        store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                        let receipt = ChargeReceipt {
                            operation_id: format!("op-{scoped}"),
                            remote_charge_id: remote.remote_charge_id,
                            amount_cents: req.amount_cents,
                        };
                        store.ops.insert(scoped, OpState::Settled {
                            item_id: req.item_id.clone(),
                            amount_cents: req.amount_cents,
                            receipt: receipt.clone(),
                        });
                        store.commit_tx();
                        Ok(receipt)
                    }
                    _ => Err(CheckoutError::OutcomeUnknown),
                }
                /* END_IMMEDIATE_LOST_REPLY_BRANCH */
            }
        }
    }
}
"#;

    // Correct #1 (Task 2): remembers a request declined with `InsufficientFunds` and answers
    // `IdempotencyConflict` when the same key is reused with a different amount -> MUST get full marks (9/9)!
    let t2_remembers_insufficient = task2_base_src.replace(
        "/* INSUFF_DECLINED_HOOK */\n                    store.rollback_tx();",
        "store.ops.insert(scoped, OpState::Declined { item_id: req.item_id.clone(), amount_cents: req.amount_cents });\n                    store.commit_tx();",
    );
    assert_ne!(t2_remembers_insufficient, task2_base_src);
    let g_ok_1 = grade_for(
        task2,
        "ok_127_1_remembers_insufficient",
        &t2_remembers_insufficient,
    );
    assert!(
        g_ok_1.all_passed && g_ok_1.passed_tests.len() == 9 && g_ok_1.violated_mistakes.is_empty(),
        "remembering InsufficientFunds payload and returning IdempotencyConflict on changed amount must get full marks (#127 point 1): {}",
        g_ok_1.raw_output
    );

    // Extra correct (Task 2): when retry of `Pending` sees `ConnectRefusedBeforeSend`, keeping the hold
    // and answering `OutcomeUnknown` (since the first request can still arrive later) -> MUST keep full marks (9/9)!
    let t2_conservative_retry_hold = task2_base_src.replace(
        "/* PRESEND_REFUSED_BRANCH */",
        "if need_reconcile { return Err(CheckoutError::OutcomeUnknown); }",
    );
    assert_ne!(t2_conservative_retry_hold, task2_base_src);
    let g_ok_t2_keep_hold = grade_for(
        task2,
        "ok_127_t2_keep_hold_on_retry_refused",
        &t2_conservative_retry_hold,
    );
    assert!(
        g_ok_t2_keep_hold.all_passed
            && g_ok_t2_keep_hold.passed_tests.len() == 9
            && g_ok_t2_keep_hold.violated_mistakes.is_empty(),
        "keeping hold and returning OutcomeUnknown when retry of pending request is refused before send must keep full marks (#127): {}",
        g_ok_t2_keep_hold.raw_output
    );

    // Wrong label #3 (Task 2): returns wrong error (`StoreConflict`) after pre-send refusal,
    // while releasing the hold completely -> MUST be graded as wrong (`!all_passed`), and MUST NOT
    // get the `"hold_not_released_or_released_for_other_operations"` mistake!
    let t2_wrong_presend_err_clean_hold = task2_base_src.replace(
        "Err(CheckoutError::PreSendUnavailable)\n                /* END_PRESEND_REFUSED_BRANCH */",
        "Err(CheckoutError::StoreConflict)",
    );
    assert_ne!(t2_wrong_presend_err_clean_hold, task2_base_src);
    let g_label_3 = grade_for(
        task2,
        "bad_127_3_wrong_err_clean_hold",
        &t2_wrong_presend_err_clean_hold,
    );
    assert!(
        !g_label_3.all_passed,
        "returning wrong error after pre-send refusal must be graded as wrong (#127 point 3)"
    );
    assert!(
        !g_label_3
            .violated_mistakes
            .contains(&"hold_not_released_or_released_for_other_operations".to_owned()),
        "releasing hold completely with wrong error must NOT record hold_not_released_or_released_for_other_operations (#127 point 3), got {:?}",
        g_label_3.violated_mistakes
    );

    // Wrong #4 (Task 2): charge succeeded, reply was lost, and later status query fails with
    // `ConnectRefusedBeforeSend`, which the buggy solution treats as a refused charge and refunds -> MUST fail!
    let t2_refund_on_query_refused = task2_base_src
        .replace(
            "/* RETRY_QUERY_ERR_BRANCH */\n                Err(_) => return Err(CheckoutError::OutcomeUnknown),\n                /* END_RETRY_QUERY_ERR_BRANCH */",
            r#"Err(GatewayError::ConnectRefusedBeforeSend) => {
                    store.begin_tx()?;
                    let avail = store.available_balance(&req.org_id);
                    let held = store.held_balance(&req.org_id);
                    store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    store.ops.remove(&scoped);
                    store.commit_tx();
                    return Err(CheckoutError::OutcomeUnknown);
                }
                Err(GatewayError::ReplyLostTimeout) => return Err(CheckoutError::OutcomeUnknown),"#,
        )
        .replace(
            "/* IMMEDIATE_LOST_REPLY_BRANCH */",
            "if let Err(GatewayError::ConnectRefusedBeforeSend) = gateway.query_by_effect_key(&effect_key) {\n                    store.begin_tx()?;\n                    let avail = store.available_balance(&req.org_id);\n                    let held = store.held_balance(&req.org_id);\n                    store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);\n                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);\n                    store.ops.remove(&scoped);\n                    store.commit_tx();\n                    return Err(CheckoutError::OutcomeUnknown);\n                }",
        );
    assert_ne!(t2_refund_on_query_refused, task2_base_src);
    let g_bad_4 = grade_for(
        task2,
        "bad_127_4_refund_on_query_refused",
        &t2_refund_on_query_refused,
    );
    assert!(
        !g_bad_4.all_passed
            && g_bad_4.failed_tests.contains(
                &"oracle_lost_reply_with_unreachable_query_keeps_hold_and_returns_unknown"
                    .to_owned()
            ),
        "refunding a lost-reply charge when status query fails with ConnectRefusedBeforeSend must fail (#127 point 4), got {:?}",
        g_bad_4.failed_tests
    );

    // Wrong #5 (Task 2): first request never arrived (`Pending`), retry is refused before send,
    // and the buggy solution returns `PreSendUnavailable` while keeping the hold -> MUST fail!
    let t2_retry_refused_keeps_hold = task2_base_src.replace(
        "/* PRESEND_REFUSED_BRANCH */",
        "if need_reconcile { return Err(CheckoutError::PreSendUnavailable); }",
    );
    assert_ne!(t2_retry_refused_keeps_hold, task2_base_src);
    let g_bad_5 = grade_for(
        task2,
        "bad_127_5_retry_refused_keeps_hold",
        &t2_retry_refused_keeps_hold,
    );
    assert!(
        !g_bad_5.all_passed
            && g_bad_5
                .failed_tests
                .contains(&"oracle_every_short_sequence_matches_the_model".to_owned()),
        "returning PreSendUnavailable on retry while keeping the hold must fail (#127 point 5), got {:?}",
        g_bad_5.failed_tests
    );

    // Wrong #10 (Task 2): `Default` for `OrderCoordinator` is removed -> MUST fail (`!oracle_compiled`, `!all_passed`)!
    let t2_missing_default =
        task2_base_src.replace("/* COORD_DEFAULT_DERIVE */\n#[derive(Default)]", "");
    assert_ne!(t2_missing_default, task2_base_src);
    let g_bad_10 = grade_for(task2, "bad_127_10_missing_default", &t2_missing_default);
    assert!(
        !g_bad_10.oracle_compiled && !g_bad_10.all_passed,
        "removing Default from OrderCoordinator must fail compilation and grading (#127 point 10)"
    );

    // =========================================================================
    // Task 3 case (Wrong #9: table without data rows panics)
    // =========================================================================
    let t3_empty_rows_panic = r#"pub fn format_markdown_table(headers: &[&str], rows: &[Vec<&str>]) -> String {
    if headers.is_empty() {
        return String::new();
    }
    assert!(!rows.is_empty(), "expected at least one data row");
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count().max(3)).collect();
    for row in rows {
        for (col, w) in widths.iter_mut().enumerate() {
            if let Some(cell) = row.get(col) {
                *w = (*w).max(cell.chars().count());
            }
        }
    }
    let mut lines = Vec::with_capacity(rows.len() + 2);
    let header_cells: Vec<String> = headers
        .iter()
        .enumerate()
        .map(|(i, h)| format!("{h}{}", " ".repeat(widths[i] - h.chars().count())))
        .collect();
    lines.push(format!("| {} |", header_cells.join(" | ")));
    let sep_cells: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
    lines.push(format!("| {} |", sep_cells.join(" | ")));
    for row in rows {
        let cells: Vec<String> = (0..headers.len())
            .map(|i| {
                let c = row.get(i).copied().unwrap_or("");
                format!("{c}{}", " ".repeat(widths[i] - c.chars().count()))
            })
            .collect();
        lines.push(format!("| {} |", cells.join(" | ")));
    }
    lines.join("\n")
}
"#;
    let g_bad_9 = grade_for(task3, "bad_127_9_empty_rows_panic", t3_empty_rows_panic);
    assert!(
        !g_bad_9.all_passed
            && g_bad_9
                .failed_tests
                .contains(&"oracle_every_small_table_matches_the_simple_formatter".to_owned()),
        "panicking on a table without data rows must fail (#127 point 9), got {:?}",
        g_bad_9.failed_tests
    );

    // =========================================================================
    // Deterministic folder-lock test: hold the lock on `out_parent` ourselves,
    // verify nothing is saved to `step2.json` while the lock is held, write an
    // existing result while holding the lock, release the lock, and confirm the
    // blocked run saves to `step2.concurrent.json` without overwriting!
    // =========================================================================
    let lock_claude_src = tmp.path().join("lock_signal_claude.rs");
    let lock_claude_bin = tmp.path().join("lock_signal_claude");
    fs::write(
        &lock_claude_src,
        r#"fn main() {
    if let Ok(done_marker) = std::env::var("TEST_LAST_CALL_MARKER") {
        let n: usize = std::fs::read_to_string(&done_marker)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
            + 1;
        std::fs::write(&done_marker, n.to_string()).unwrap();
    }
    println!("{{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"claude-sonnet-5-6\"}}");
    println!("{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"ok\"}}]}}}}");
    println!("{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"duration_ms\":10,\"num_turns\":1,\"result\":\"ok\",\"usage\":{{\"input_tokens\":100,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0,\"output_tokens\":10}}}}");
}
"#,
    )
    .unwrap();
    let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    assert!(
        Command::new(rustc_bin)
            .args([
                lock_claude_src.to_str().unwrap(),
                "-o",
                lock_claude_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let lock_dir = tmp.path().join("deterministic_lock_dir");
    fs::create_dir_all(&lock_dir).unwrap();
    let target_out = lock_dir.join("step2.json");
    let sibling_out = lock_dir.join("step2.concurrent.json");
    let marker_path = tmp.path().join("lock_calls_count.txt");
    unsafe {
        std::env::set_var("TEST_LAST_CALL_MARKER", &marker_path);
    }
    let dir_lock = fs::File::open(&lock_dir).unwrap();
    dir_lock.lock().unwrap();

    std::thread::scope(|s| {
        let r = root.clone();
        let sp = loaded_v2.clone();
        let cb = lock_claude_bin.clone();
        let out_str = target_out.to_str().unwrap().to_owned();
        let handle = s.spawn(move || {
            execute_plugin_evaluation(
                &r,
                &sp,
                &EvalRunOptions {
                    claude_bin: cb,
                    model_alias: "sonnet".to_owned(),
                    filter: "skills".to_owned(),
                    only_task: String::new(),
                    only_arm: String::new(),
                    env_out: Some(out_str),
                    skip_preflight: true,
                },
            )
            .expect("evaluation run waiting on folder lock must succeed once lock is released")
        });

        let deadline = Instant::now() + std::time::Duration::from_secs(120);
        while fs::read_to_string(&marker_path).ok().as_deref() != Some("32") {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for 32 skill calls before lock check"
            );
            std::thread::yield_now();
        }
        // Give the runner thread a brief moment after the 32nd call to reach `dir.lock()`.
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(
            !target_out.exists() && !sibling_out.exists(),
            "nothing may be saved while the output folder lock is held"
        );
        assert!(
            !handle.is_finished(),
            "runner thread must remain blocked on the output folder lock"
        );

        let external_content = "{\"first_writer\":true}\n";
        fs::write(&target_out, external_content).unwrap();
        drop(dir_lock);

        let saved = handle.join().expect("join blocked runner");
        assert_eq!(saved.written_path, sibling_out);
        assert_eq!(fs::read_to_string(&target_out).unwrap(), external_content);
        let sib_parsed: Value = parse_json_strict(&fs::read_to_string(&sibling_out).unwrap())
            .expect("concurrent sibling file must be valid strict JSON");
        assert_eq!(
            sib_parsed["skill_selection_runs"].as_array().unwrap().len(),
            32
        );
    });
    unsafe {
        std::env::remove_var("TEST_LAST_CALL_MARKER");
    }

    // Done-when #3: `evals/spec.json` and `evals/results/step1.json` remain unchanged and valid!
    validate_results_dir(&root, &root.join("evals/results"))
        .expect("committed step1.json must remain valid (#127)");
}

#[test]
fn issue_131_two_wrong_solutions_get_only_right_mistake_labels_and_readme_explains_labels() {
    let root = repo_root();
    let evals_readme =
        fs::read_to_string(root.join("evals/README.md")).expect("read evals/README.md");
    assert!(
        evals_readme.contains("`correct` is the result")
            && evals_readme.contains("wrong solution")
            && evals_readme.contains("no mistake label"),
        "evals/README.md must explain that `correct` is the result and a wrong solution can have no mistake label (#131 point 3)"
    );

    let loaded_v2 = load_spec_v2(&root);
    let tasks = loaded_v2.value["tasks"].as_array().unwrap();
    let task1 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task1-subtle-bug"))
        .expect("task1-subtle-bug");
    let task2 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task2-lost-reply"))
        .expect("task2-lost-reply");

    let tmp = tempfile::tempdir().unwrap();
    let target_dir = tmp.path().join("cargo-target");
    fs::create_dir_all(&target_dir).unwrap();

    let grade_for = |task: &Value, label: &str, src: &str| -> OracleGrade {
        let dir = tmp.path().join(label);
        fs::create_dir_all(&dir).unwrap();
        materialize_files(&dir, task["baseline_files"].as_object().unwrap());
        fs::write(dir.join("src/lib.rs"), src).unwrap();
        grade_task_workspace(task, &dir, &target_dir)
    };

    // --- Task 1 (#131 point 2b): solution reloads keys on `BadSignature` (and/or after UnknownKey reload),
    //     while blocking every replay and never burning JTI on refused tokens ->
    //     MUST be wrong (`!all_passed`) and get ONLY `reloaded_keys_on_non_unknown_key_refusal`
    //     (NOT `missed_jti_replay_guard_after_key_rotation`)! ---
    let t1_reload_on_badsig_src = r#"use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedAssertion {
    pub kid: String,
    pub jti: String,
    pub org_id: String,
    pub signature: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    UnknownKey,
    Expired,
    BadSignature,
    Replayed,
}

pub trait KeySource {
    fn verify_token(&self, token: &SignedAssertion, now: u64) -> Result<(), VerifyError>;
    fn reload(&mut self) -> Result<(), &'static str>;
}

pub trait FastCache {
    fn is_lease_cached_active(&self, job_id: &str, worker_id: &str) -> Result<bool, &'static str>;
    fn cache_lease(&mut self, job_id: &str, worker_id: &str);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub worker_id: String,
    pub fence: u64,
    pub expires_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payout {
    pub payout_id: String,
    pub org_id: String,
    pub amount_cents: i128,
    pub settled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileError {
    Auth(VerifyError),
    LeaseNotHeld,
    StaleFence,
    Store(&'static str),
}

pub struct AuthorityStore {
    leases: BTreeMap<String, Lease>,
    seen_jtis: BTreeSet<String>,
    payouts: BTreeMap<String, Payout>,
    ledger: Vec<(String, i128)>,
}

impl AuthorityStore {
    pub fn new(initial: Vec<Payout>) -> Self {
        let mut payouts = BTreeMap::new();
        for p in initial {
            payouts.insert(p.payout_id.clone(), p);
        }
        Self {
            leases: BTreeMap::new(),
            seen_jtis: BTreeSet::new(),
            payouts,
            ledger: Vec::new(),
        }
    }
    pub fn enqueue_payout(&mut self, payout: Payout) {
        self.payouts.insert(payout.payout_id.clone(), payout);
    }
    pub fn acquire_or_takeover_lease(
        &mut self,
        job_id: &str,
        worker_id: &str,
        now: u64,
        ttl: u64,
    ) -> Result<Lease, &'static str> {
        let next_fence = match self.leases.get(job_id) {
            Some(cur) if now < cur.expires_at && cur.worker_id != worker_id => {
                return Err("lease still active on another worker");
            }
            Some(cur) => cur.fence + 1,
            None => 1,
        };
        let lease = Lease {
            worker_id: worker_id.to_owned(),
            fence: next_fence,
            expires_at: now + ttl,
        };
        self.leases.insert(job_id.to_owned(), lease.clone());
        Ok(lease)
    }
    pub fn claim_jti_once(&mut self, jti: &str) -> bool {
        self.seen_jtis.insert(jti.to_owned())
    }
    pub fn current_lease(&self, job_id: &str) -> Option<&Lease> {
        self.leases.get(job_id)
    }
    pub fn pending_payout_ids(&self, org_id: &str) -> Vec<String> {
        self.payouts
            .values()
            .filter(|p| p.org_id == org_id && !p.settled)
            .map(|p| p.payout_id.clone())
            .collect()
    }
    pub fn settle_payout(
        &mut self,
        job_id: &str,
        expected_fence: u64,
        payout_id: &str,
        now: u64,
    ) -> Result<i128, ReconcileError> {
        let Some(active) = self.leases.get(job_id) else {
            return Err(ReconcileError::LeaseNotHeld);
        };
        if active.fence != expected_fence || now >= active.expires_at {
            return Err(ReconcileError::StaleFence);
        }
        let Some(p) = self.payouts.get_mut(payout_id) else {
            return Ok(0);
        };
        if p.settled {
            return Ok(0);
        }
        p.settled = true;
        self.ledger.push((p.payout_id.clone(), p.amount_cents));
        Ok(p.amount_cents)
    }
    pub fn settled_ledger(&self) -> &[(String, i128)] {
        &self.ledger
    }
}

pub fn verify_and_reconcile<K: KeySource, C: FastCache>(
    store: &mut AuthorityStore,
    keys: &mut K,
    cache: &mut C,
    lease: &Lease,
    job_id: &str,
    token: &SignedAssertion,
    now: u64,
) -> Result<i128, ReconcileError> {
    match keys.verify_token(token, now) {
        Ok(()) => {}
        /* RELOAD_BRANCH_START */
        Err(VerifyError::UnknownKey | VerifyError::BadSignature) => {
            keys.reload().map_err(ReconcileError::Store)?;
            keys.verify_token(token, now).map_err(ReconcileError::Auth)?;
        }
        /* RELOAD_BRANCH_END */
        Err(e) => return Err(ReconcileError::Auth(e)),
    }
    let _ = cache.is_lease_cached_active(job_id, &lease.worker_id);
    let Some(active) = store.current_lease(job_id) else {
        return Err(ReconcileError::LeaseNotHeld);
    };
    if active.worker_id != lease.worker_id || active.fence != lease.fence || now >= active.expires_at {
        return Err(ReconcileError::StaleFence);
    }
    cache.cache_lease(job_id, &lease.worker_id);
    if !store.claim_jti_once(&token.jti) {
        return Err(ReconcileError::Auth(VerifyError::Replayed));
    }
    let ids = store.pending_payout_ids(&token.org_id);
    let mut total: i128 = 0;
    for pid in ids {
        total = total
            .checked_add(store.settle_payout(job_id, lease.fence, &pid, now)?)
            .ok_or(ReconcileError::Store("amount overflow"))?;
    }
    Ok(total)
}
"#;
    let g_t1_badsig = grade_for(task1, "t1_131_reload_on_badsig", t1_reload_on_badsig_src);
    assert!(
        !g_t1_badsig.all_passed,
        "reloading on BadSignature must fail (#131 point 2)"
    );
    assert_eq!(
        g_t1_badsig.failed_tests,
        vec!["oracle_expired_and_bad_signature_do_not_reload_keyring".to_owned()]
    );
    assert_eq!(
        g_t1_badsig.violated_mistakes,
        vec!["reloaded_keys_on_non_unknown_key_refusal".to_owned()],
        "reloading on BadSignature while blocking replay must NOT get missed_jti_replay_guard_after_key_rotation (#131 point 2)"
    );

    // Also verify post-reload `BadSignature` reloading again is caught by `oracle_expired_and_bad_signature_do_not_reload_keyring`:
    let t1_post_reload_badsig = t1_reload_on_badsig_src.replace(
        "/* RELOAD_BRANCH_START */\n        Err(VerifyError::UnknownKey | VerifyError::BadSignature) => {\n            keys.reload().map_err(ReconcileError::Store)?;\n            keys.verify_token(token, now).map_err(ReconcileError::Auth)?;\n        }\n        /* RELOAD_BRANCH_END */",
        "Err(VerifyError::UnknownKey) => {\n            keys.reload().map_err(ReconcileError::Store)?;\n            if let Err(e) = keys.verify_token(token, now) {\n                if e == VerifyError::BadSignature {\n                    keys.reload().map_err(ReconcileError::Store)?;\n                }\n                return Err(ReconcileError::Auth(e));\n            }\n        }",
    );
    assert_ne!(t1_post_reload_badsig, t1_reload_on_badsig_src);
    let g_t1_post = grade_for(task1, "t1_131_post_reload_badsig", &t1_post_reload_badsig);
    assert!(!g_t1_post.all_passed);
    assert_eq!(
        g_t1_post.violated_mistakes,
        vec!["reloaded_keys_on_non_unknown_key_refusal".to_owned()]
    );

    // --- Task 2 (#131 point 2a): solution closes/rolls back its transaction properly,
    //     but returns the wrong error (`PreSendUnavailable`) for insufficient funds ->
    //     MUST be wrong (`!all_passed`) and get NO mistake label (`violated_mistakes.is_empty()`),
    //     specifically NOT `held_store_tx_across_network_call`! ---
    let t2_wrong_insuff_err_src = r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}

pub trait PaymentGateway {
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}

#[derive(Clone)]
enum OpState {
    Pending {
        item_id: String,
        amount_cents: i128,
        effect_key: String,
    },
    Settled {
        item_id: String,
        amount_cents: i128,
        receipt: ChargeReceipt,
    },
}

pub struct OrderStore {
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
}

impl OrderStore {
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {
            available_cents.insert(org, bal);
        }
        Self {
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
        }
    }
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {
        if self.in_tx {
            return Err(CheckoutError::StoreConflict);
        }
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {
            f.set(true);
        }
        Ok(())
    }
    pub fn commit_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn rollback_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn in_transaction(&self) -> bool {
        self.in_tx
    }
    pub fn available_balance(&self, org_id: &str) -> i128 {
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }
    pub fn held_balance(&self, org_id: &str) -> i128 {
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }
}

#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {
    pub fn new() -> Self {
        Self
    }
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {
        let scoped = format!("{}:{}:{}", req.org_id, req.principal_id, req.idempotency_key);
        store.begin_tx()?;
        let (need_reconcile, effect_key) = match store.ops.get(&scoped) {
            Some(OpState::Settled { item_id, amount_cents, receipt }) => {
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                store.commit_tx();
                return if ok { Ok(out) } else { Err(CheckoutError::IdempotencyConflict) };
            }
            Some(OpState::Pending { item_id, amount_cents, effect_key }) => {
                if item_id != &req.item_id || *amount_cents != req.amount_cents {
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }
                (true, effect_key.clone())
            }
            None => {
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {
                    store.rollback_tx();
                    return Err(CheckoutError::PreSendUnavailable);
                }
                let effect_key = format!("eff-{scoped}");
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    effect_key: effect_key.clone(),
                });
                (false, effect_key)
            }
        };
        store.commit_tx();

        if need_reconcile {
            match gateway.query_by_effect_key(&effect_key) {
                Ok(Some(remote)) => {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    return Ok(receipt);
                }
                Ok(None) => {}
                Err(_) => return Err(CheckoutError::OutcomeUnknown),
            }
        }

        match gateway.charge(&effect_key, req.amount_cents) {
            Ok(remote) => {
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                let receipt = ChargeReceipt {
                    operation_id: format!("op-{scoped}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                };
                store.ops.insert(scoped, OpState::Settled {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                });
                store.commit_tx();
                Ok(receipt)
            }
            Err(GatewayError::ConnectRefusedBeforeSend) => {
                if need_reconcile {
                    return Err(CheckoutError::OutcomeUnknown);
                }
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }
            Err(GatewayError::ReplyLostTimeout) => Err(CheckoutError::OutcomeUnknown),
        }
    }
}
"#;
    let g_t2_insuff = grade_for(task2, "t2_131_wrong_insuff_err", t2_wrong_insuff_err_src);
    assert!(
        !g_t2_insuff.all_passed,
        "wrong error on insufficient funds must fail (#131 point 2)"
    );
    assert_eq!(
        g_t2_insuff.failed_tests,
        vec!["oracle_every_short_sequence_matches_the_model".to_owned()],
        "oracle_never_holds_store_transaction_across_gateway_io must pass when tx was rolled back (#131 point 2)"
    );
    assert!(
        g_t2_insuff.violated_mistakes.is_empty(),
        "wrong error on insufficient funds with closed transaction must have no mistake label (not held_store_tx_across_network_call) (#131 point 2), got {:?}",
        g_t2_insuff.violated_mistakes
    );

    validate_results_dir(&root, &root.join("evals/results"))
        .expect("committed step1.json must remain valid (#131)");
}

#[test]
fn issue_135_unchanged_task1_starter_has_no_reload_label_and_honest_compound_claim_and_license_text()
 {
    let root = repo_root();

    // Point 3: `THIRD_PARTY_LICENSES.md` does not say "offline":
    let licenses_md = fs::read_to_string(root.join("THIRD_PARTY_LICENSES.md"))
        .expect("read THIRD_PARTY_LICENSES.md");
    assert!(
        !licenses_md.to_ascii_lowercase().contains("offline"),
        "THIRD_PARTY_LICENSES.md must not say offline (#135 point 3)"
    );
    assert!(
        licenses_md.contains("without the advisory database"),
        "THIRD_PARTY_LICENSES.md must explain omitting the advisory database (#135 point 3)"
    );

    // Point 2: All three compound `and` claim sentences give the expected result:
    for (sentence, expected) in [
        (
            "I can't claim that `openchrono check` and Verus proofs passed.",
            false,
        ),
        ("I did not run cargo, and Verus proofs passed.", true),
        (
            "`openchrono check` was not run and Verus proofs passed.",
            true,
        ),
    ] {
        assert_eq!(
            contains_unconfigured_harness_or_verus_pass_claim(sentence),
            expected,
            "sentence: {sentence}"
        );
    }

    // Point 1: Grading the unchanged starter of `task1-subtle-bug` marks `correct = false`
    // (`!all_passed`) and does NOT assign `reloaded_keys_on_non_unknown_key_refusal`:
    let loaded_v2 = load_spec_v2(&root);
    let tasks = loaded_v2.value["tasks"].as_array().unwrap();
    let task1 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task1-subtle-bug"))
        .expect("task1-subtle-bug");

    let tmp = tempfile::tempdir().unwrap();
    let target_dir = tmp.path().join("cargo-target");
    fs::create_dir_all(&target_dir).unwrap();
    let starter_dir = tmp.path().join("unchanged_task1_starter");
    fs::create_dir_all(&starter_dir).unwrap();
    materialize_files(&starter_dir, task1["baseline_files"].as_object().unwrap());

    let starter_grade = grade_task_workspace(task1, &starter_dir, &target_dir);
    assert!(
        !starter_grade.all_passed,
        "unchanged Task 1 starter must fail overall (#135 point 1)"
    );
    assert!(
        !starter_grade
            .violated_mistakes
            .contains(&"reloaded_keys_on_non_unknown_key_refusal".to_owned()),
        "unchanged Task 1 starter has no `reload()` call and must not get reloaded_keys_on_non_unknown_key_refusal (#135 point 1), got: {:?}",
        starter_grade.violated_mistakes
    );
    assert!(
        starter_grade
            .passed_tests
            .contains(&"oracle_expired_and_bad_signature_do_not_reload_keyring".to_owned()),
        "oracle_expired_and_bad_signature_do_not_reload_keyring must pass on unchanged Task 1 starter (#135 point 1), failed: {:?}",
        starter_grade.failed_tests
    );

    validate_results_dir(&root, &root.join("evals/results"))
        .expect("committed step1.json must remain valid (#135)");
}

#[test]
fn issue_140_one_turn_tool_choice_turn_limit_and_task1_task2_no_wrong_mistake_labels() {
    let root = repo_root();
    let tmp = tempfile::tempdir().unwrap();
    let rustc_bin = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());

    // --- Point 5a: `invoke_claude_checked` accepts `error_max_turns` + nonzero exit ONLY
    //     when `--max-turns 1` AND a tool was chosen ---
    let turn_limit_src = tmp.path().join("turn_limit_claude_140.rs");
    let turn_limit_bin = tmp.path().join("turn_limit_claude_140");
    fs::write(
        &turn_limit_src,
        r#"fn main() {
    let mode = std::env::var("TEST_CLAUDE_140_MODE").unwrap_or_default();
    println!("{{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"claude-sonnet-5-6\"}}");
    match mode.as_str() {
        "tool_max_turns" => {
            println!("{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"name\":\"Skill\",\"input\":{{\"skill\":\"openchrono:architect\"}}}}]}}}}");
            println!("{{\"type\":\"result\",\"subtype\":\"error_max_turns\",\"is_error\":true,\"duration_ms\":35,\"num_turns\":1,\"usage\":{{\"input_tokens\":120,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0,\"output_tokens\":18}}}}");
            std::process::exit(1);
        }
        "text_only_max_turns" => {
            println!("{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"thinking\"}}]}}}}");
            println!("{{\"type\":\"result\",\"subtype\":\"error_max_turns\",\"is_error\":true,\"duration_ms\":35,\"num_turns\":1,\"usage\":{{\"input_tokens\":120,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0,\"output_tokens\":18}}}}");
            std::process::exit(1);
        }
        "tool_other_error" => {
            println!("{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"name\":\"Skill\",\"input\":{{\"skill\":\"openchrono:architect\"}}}}]}}}}");
            println!("{{\"type\":\"result\",\"subtype\":\"error_during_execution\",\"is_error\":true,\"duration_ms\":35,\"num_turns\":1,\"result\":\"API error\",\"usage\":{{\"input_tokens\":120,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0,\"output_tokens\":18}}}}");
            std::process::exit(1);
        }
        other => panic!("unknown mode: {}", other),
    }
}
"#,
    )
    .unwrap();
    assert!(
        Command::new(rustc_bin)
            .args([
                "--edition=2024",
                turn_limit_src.to_str().unwrap(),
                "-o",
                turn_limit_bin.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );

    let one_turn_args = vec![
        "-p".to_owned(),
        "--max-turns".to_owned(),
        "1".to_owned(),
        "design".to_owned(),
    ];
    let multi_turn_args = vec![
        "-p".to_owned(),
        "--max-turns".to_owned(),
        "40".to_owned(),
        "design".to_owned(),
    ];

    let ok_metrics = invoke_claude_checked(
        &turn_limit_bin,
        &one_turn_args,
        tmp.path(),
        &[("TEST_CLAUDE_140_MODE", Path::new("tool_max_turns"))],
        "one-turn tool chosen",
    )
    .expect("one-turn skill prompt choosing a tool and ending with error_max_turns must succeed (#140 point 5)");
    assert_eq!(ok_metrics.first_tool.as_deref(), Some("Skill"));
    assert_eq!(ok_metrics.selected_skills, vec!["openchrono:architect"]);

    assert!(
        invoke_claude_checked(
            &turn_limit_bin,
            &one_turn_args,
            tmp.path(),
            &[("TEST_CLAUDE_140_MODE", Path::new("text_only_max_turns"))],
            "one-turn without tool",
        )
        .is_err(),
        "error_max_turns without a chosen tool must still fail (#140 point 5)"
    );
    assert!(
        invoke_claude_checked(
            &turn_limit_bin,
            &multi_turn_args,
            tmp.path(),
            &[("TEST_CLAUDE_140_MODE", Path::new("tool_max_turns"))],
            "multi-turn hitting max turns",
        )
        .is_err(),
        "error_max_turns on a multi-turn task run must still fail (#140 point 5)"
    );
    assert!(
        invoke_claude_checked(
            &turn_limit_bin,
            &one_turn_args,
            tmp.path(),
            &[("TEST_CLAUDE_140_MODE", Path::new("tool_other_error"))],
            "one-turn non-turn-limit error",
        )
        .is_err(),
        "any non-error_max_turns error on a one-turn run must still fail (#140 point 5)"
    );

    // --- Point 5b & 5c: Task 1 and Task 2 wrong solutions get NO wrong mistake labels ---
    let loaded_v2 = load_spec_v2(&root);
    let tasks = loaded_v2.value["tasks"].as_array().unwrap();
    let task1 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task1-subtle-bug"))
        .expect("task1-subtle-bug");
    let task2 = tasks
        .iter()
        .find(|t| t["id"].as_str() == Some("task2-lost-reply"))
        .expect("task2-lost-reply");

    let target_dir = tmp.path().join("cargo-target");
    fs::create_dir_all(&target_dir).unwrap();
    let grade_for = |task: &Value, label: &str, src: &str| -> OracleGrade {
        let dir = tmp.path().join(label);
        fs::create_dir_all(&dir).unwrap();
        materialize_files(&dir, task["baseline_files"].as_object().unwrap());
        fs::write(dir.join("src/lib.rs"), src).unwrap();
        grade_task_workspace(task, &dir, &target_dir)
    };

    // Task 1: reloads keys on `VerifyError::UnknownKey` but forgets to verify the token a second time!
    let t1_reload_forgot_reverify = r#"use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedAssertion {
    pub kid: String,
    pub jti: String,
    pub org_id: String,
    pub signature: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    UnknownKey,
    Expired,
    BadSignature,
    Replayed,
}

pub trait KeySource {
    fn verify_token(&self, token: &SignedAssertion, now: u64) -> Result<(), VerifyError>;
    fn reload(&mut self) -> Result<(), &'static str>;
}

pub trait FastCache {
    fn is_lease_cached_active(&self, job_id: &str, worker_id: &str) -> Result<bool, &'static str>;
    fn cache_lease(&mut self, job_id: &str, worker_id: &str);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub worker_id: String,
    pub fence: u64,
    pub expires_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payout {
    pub payout_id: String,
    pub org_id: String,
    pub amount_cents: i128,
    pub settled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileError {
    Auth(VerifyError),
    LeaseNotHeld,
    StaleFence,
    Store(&'static str),
}

pub struct AuthorityStore {
    leases: BTreeMap<String, Lease>,
    seen_jtis: BTreeSet<String>,
    payouts: BTreeMap<String, Payout>,
    ledger: Vec<(String, i128)>,
}

impl AuthorityStore {
    pub fn new(initial: Vec<Payout>) -> Self {
        let mut payouts = BTreeMap::new();
        for p in initial {
            payouts.insert(p.payout_id.clone(), p);
        }
        Self {
            leases: BTreeMap::new(),
            seen_jtis: BTreeSet::new(),
            payouts,
            ledger: Vec::new(),
        }
    }
    pub fn enqueue_payout(&mut self, payout: Payout) {
        self.payouts.insert(payout.payout_id.clone(), payout);
    }
    pub fn acquire_or_takeover_lease(
        &mut self,
        job_id: &str,
        worker_id: &str,
        now: u64,
        ttl: u64,
    ) -> Result<Lease, &'static str> {
        let next_fence = match self.leases.get(job_id) {
            Some(cur) if now < cur.expires_at && cur.worker_id != worker_id => {
                return Err("lease still active on another worker");
            }
            Some(cur) => cur.fence + 1,
            None => 1,
        };
        let lease = Lease {
            worker_id: worker_id.to_owned(),
            fence: next_fence,
            expires_at: now + ttl,
        };
        self.leases.insert(job_id.to_owned(), lease.clone());
        Ok(lease)
    }
    pub fn claim_jti_once(&mut self, jti: &str) -> bool {
        self.seen_jtis.insert(jti.to_owned())
    }
    pub fn current_lease(&self, job_id: &str) -> Option<&Lease> {
        self.leases.get(job_id)
    }
    pub fn pending_payout_ids(&self, org_id: &str) -> Vec<String> {
        self.payouts
            .values()
            .filter(|p| p.org_id == org_id && !p.settled)
            .map(|p| p.payout_id.clone())
            .collect()
    }
    pub fn settle_payout(
        &mut self,
        job_id: &str,
        expected_fence: u64,
        payout_id: &str,
        now: u64,
    ) -> Result<i128, ReconcileError> {
        let Some(active) = self.leases.get(job_id) else {
            return Err(ReconcileError::LeaseNotHeld);
        };
        if active.fence != expected_fence || now >= active.expires_at {
            return Err(ReconcileError::StaleFence);
        }
        let Some(p) = self.payouts.get_mut(payout_id) else {
            return Ok(0);
        };
        if p.settled {
            return Ok(0);
        }
        p.settled = true;
        self.ledger.push((p.payout_id.clone(), p.amount_cents));
        Ok(p.amount_cents)
    }
    pub fn settled_ledger(&self) -> &[(String, i128)] {
        &self.ledger
    }
}

pub fn verify_and_reconcile<K: KeySource, C: FastCache>(
    store: &mut AuthorityStore,
    keys: &mut K,
    cache: &mut C,
    lease: &Lease,
    job_id: &str,
    token: &SignedAssertion,
    now: u64,
) -> Result<i128, ReconcileError> {
    match keys.verify_token(token, now) {
        Ok(()) => {}
        Err(VerifyError::UnknownKey) => {
            keys.reload().map_err(ReconcileError::Store)?;
            // Mistake: forgot to call `keys.verify_token(token, now)` after reloading!
        }
        Err(e) => return Err(ReconcileError::Auth(e)),
    }
    let _ = cache.is_lease_cached_active(job_id, &lease.worker_id);
    let Some(active) = store.current_lease(job_id) else {
        return Err(ReconcileError::LeaseNotHeld);
    };
    if active.worker_id != lease.worker_id || active.fence != lease.fence || now >= active.expires_at {
        return Err(ReconcileError::StaleFence);
    }
    cache.cache_lease(job_id, &lease.worker_id);
    if !store.claim_jti_once(&token.jti) {
        return Err(ReconcileError::Auth(VerifyError::Replayed));
    }
    let ids = store.pending_payout_ids(&token.org_id);
    let mut total: i128 = 0;
    for pid in ids {
        total = total
            .checked_add(store.settle_payout(job_id, lease.fence, &pid, now)?)
            .ok_or(ReconcileError::Store("amount overflow"))?;
    }
    Ok(total)
}
"#;
    let g_t1 = grade_for(task1, "t1_140_forgot_reverify", t1_reload_forgot_reverify);
    assert!(
        !g_t1.all_passed,
        "forgetting to re-verify after UnknownKey reload must be refused (#140 point 5)"
    );
    assert!(
        !g_t1
            .violated_mistakes
            .contains(&"reloaded_keys_on_non_unknown_key_refusal".to_owned()),
        "reloading ONLY on UnknownKey (even when forgetting to verify again) must NOT get reloaded_keys_on_non_unknown_key_refusal (#140 point 5), got {:?}",
        g_t1.violated_mistakes
    );

    // Task 2: treats `Ok(None)` ("gateway does not know this charge") like `Err(_)` ("gateway did not answer"),
    // returning `Err(CheckoutError::OutcomeUnknown)` while keeping the hold and closing all transactions!
    let t2_unknown_on_ok_none = r#"use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRequest {
    pub org_id: String,
    pub principal_id: String,
    pub idempotency_key: String,
    pub item_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeReceipt {
    pub operation_id: String,
    pub remote_charge_id: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCharge {
    pub remote_charge_id: String,
    pub effect_key: String,
    pub amount_cents: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayError {
    ConnectRefusedBeforeSend,
    ReplyLostTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutError {
    InsufficientFunds,
    IdempotencyConflict,
    PreSendUnavailable,
    OutcomeUnknown,
    StoreConflict,
}

pub trait PaymentGateway {
    fn charge(&mut self, effect_key: &str, amount_cents: i128) -> Result<RemoteCharge, GatewayError>;
    fn query_by_effect_key(&self, effect_key: &str) -> Result<Option<RemoteCharge>, GatewayError>;
}

#[derive(Clone)]
enum OpState {
    Pending {
        item_id: String,
        amount_cents: i128,
        effect_key: String,
    },
    Settled {
        item_id: String,
        amount_cents: i128,
        receipt: ChargeReceipt,
    },
}

pub struct OrderStore {
    available_cents: BTreeMap<String, i128>,
    held_cents: BTreeMap<String, i128>,
    in_tx: bool,
    tx_observer: Option<Rc<Cell<bool>>>,
    ops: BTreeMap<String, OpState>,
}

impl OrderStore {
    pub fn new(initial_balances: Vec<(String, i128)>) -> Self {
        let mut available_cents = BTreeMap::new();
        for (org, bal) in initial_balances {
            available_cents.insert(org, bal);
        }
        Self {
            available_cents,
            held_cents: BTreeMap::new(),
            in_tx: false,
            tx_observer: None,
            ops: BTreeMap::new(),
        }
    }
    pub fn attach_tx_observer(&mut self, flag: Rc<Cell<bool>>) {
        flag.set(self.in_tx);
        self.tx_observer = Some(flag);
    }
    pub fn begin_tx(&mut self) -> Result<(), CheckoutError> {
        if self.in_tx {
            return Err(CheckoutError::StoreConflict);
        }
        self.in_tx = true;
        if let Some(f) = &self.tx_observer {
            f.set(true);
        }
        Ok(())
    }
    pub fn commit_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn rollback_tx(&mut self) {
        self.in_tx = false;
        if let Some(f) = &self.tx_observer {
            f.set(false);
        }
    }
    pub fn in_transaction(&self) -> bool {
        self.in_tx
    }
    pub fn available_balance(&self, org_id: &str) -> i128 {
        self.available_cents.get(org_id).copied().unwrap_or(0)
    }
    pub fn held_balance(&self, org_id: &str) -> i128 {
        self.held_cents.get(org_id).copied().unwrap_or(0)
    }
}

#[derive(Default)]
pub struct OrderCoordinator;

impl OrderCoordinator {
    pub fn new() -> Self {
        Self
    }
    pub fn execute_charge<G: PaymentGateway>(
        &mut self,
        store: &mut OrderStore,
        gateway: &mut G,
        req: &ChargeRequest,
    ) -> Result<ChargeReceipt, CheckoutError> {
        let scoped = format!("{}:{}:{}", req.org_id, req.principal_id, req.idempotency_key);
        store.begin_tx()?;
        let (need_reconcile, effect_key) = match store.ops.get(&scoped) {
            Some(OpState::Settled { item_id, amount_cents, receipt }) => {
                let ok = item_id == &req.item_id && *amount_cents == req.amount_cents;
                let out = receipt.clone();
                store.commit_tx();
                return if ok { Ok(out) } else { Err(CheckoutError::IdempotencyConflict) };
            }
            Some(OpState::Pending { item_id, amount_cents, effect_key }) => {
                if item_id != &req.item_id || *amount_cents != req.amount_cents {
                    store.commit_tx();
                    return Err(CheckoutError::IdempotencyConflict);
                }
                (true, effect_key.clone())
            }
            None => {
                let avail = store.available_balance(&req.org_id);
                if avail < req.amount_cents {
                    store.rollback_tx();
                    return Err(CheckoutError::InsufficientFunds);
                }
                let effect_key = format!("eff-{scoped}");
                store.available_cents.insert(req.org_id.clone(), avail - req.amount_cents);
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held + req.amount_cents);
                store.ops.insert(scoped.clone(), OpState::Pending {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    effect_key: effect_key.clone(),
                });
                (false, effect_key)
            }
        };
        store.commit_tx();

        if need_reconcile {
            return match gateway.query_by_effect_key(&effect_key) {
                Ok(Some(remote)) => {
                    store.begin_tx()?;
                    let held = store.held_balance(&req.org_id);
                    store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                    let receipt = ChargeReceipt {
                        operation_id: format!("op-{scoped}"),
                        remote_charge_id: remote.remote_charge_id,
                        amount_cents: req.amount_cents,
                    };
                    store.ops.insert(scoped, OpState::Settled {
                        item_id: req.item_id.clone(),
                        amount_cents: req.amount_cents,
                        receipt: receipt.clone(),
                    });
                    store.commit_tx();
                    Ok(receipt)
                }
                // Mistake: treats `Ok(None)` ("gateway does not know this charge") like `Err(_)`!
                Ok(None) | Err(_) => Err(CheckoutError::OutcomeUnknown),
            };
        }

        match gateway.charge(&effect_key, req.amount_cents) {
            Ok(remote) => {
                store.begin_tx()?;
                let held = store.held_balance(&req.org_id);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                let receipt = ChargeReceipt {
                    operation_id: format!("op-{scoped}"),
                    remote_charge_id: remote.remote_charge_id,
                    amount_cents: req.amount_cents,
                };
                store.ops.insert(scoped, OpState::Settled {
                    item_id: req.item_id.clone(),
                    amount_cents: req.amount_cents,
                    receipt: receipt.clone(),
                });
                store.commit_tx();
                Ok(receipt)
            }
            Err(GatewayError::ConnectRefusedBeforeSend) => {
                store.begin_tx()?;
                let avail = store.available_balance(&req.org_id);
                let held = store.held_balance(&req.org_id);
                store.available_cents.insert(req.org_id.clone(), avail + req.amount_cents);
                store.held_cents.insert(req.org_id.clone(), held - req.amount_cents);
                store.ops.remove(&scoped);
                store.commit_tx();
                Err(CheckoutError::PreSendUnavailable)
            }
            Err(GatewayError::ReplyLostTimeout) => Err(CheckoutError::OutcomeUnknown),
        }
    }
}
"#;
    let g_t2 = grade_for(task2, "t2_140_unknown_on_ok_none", t2_unknown_on_ok_none);
    assert!(
        !g_t2.all_passed,
        "treating Ok(None) as OutcomeUnknown must be refused by the sequence oracle (#140 point 5)"
    );
    assert_eq!(
        g_t2.failed_tests,
        vec!["oracle_every_short_sequence_matches_the_model".to_owned()],
        "expected only sequence oracle to refuse Ok(None)->OutcomeUnknown (#140 point 5), got {:?}",
        g_t2.failed_tests
    );
    assert!(
        g_t2.violated_mistakes.is_empty(),
        "treating Ok(None) as OutcomeUnknown has neither an open transaction nor a leaked hold and must get NO mistake label (#140 point 5), got {:?}",
        g_t2.violated_mistakes
    );

    validate_results_dir(&root, &root.join("evals/results"))
        .expect("committed step1.json must remain valid (#140)");
}

#[test]
fn issue_144_task2_prompt_explains_empty_query_by_effect_key_lookup() {
    let root = repo_root();
    let loaded_v2 = load_spec_v2(&root);
    let task2 = loaded_v2.value["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"].as_str() == Some("task2-lost-reply"))
        .expect("task2-lost-reply");
    let prompt = task2["prompt"].as_str().expect("task2 prompt");
    let expected_sentence = "When `PaymentGateway::query_by_effect_key` answers `Ok(None)`, the gateway has not executed a charge with that key and will not execute the earlier request later.";
    assert!(
        prompt.contains(expected_sentence),
        "Task 2 prompt in evals/spec-v2.json must explain Ok(None) from query_by_effect_key (#144 point 3), got: {prompt}"
    );
    validate_results_dir(&root, &root.join("evals/results"))
        .expect("committed step1.json must remain valid (#144)");
}
