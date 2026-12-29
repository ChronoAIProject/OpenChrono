//! Formally verified CI workflow helpers (`openchrono ci release-tag | publish-release | auto-merge | landed-check`).
//!
//! Keeps `.github/workflows/*.yml` steps restricted to sequential program calls with zero shell
//! branches or loops, while proving all release-tag, checksum and post-merge check-dispatch
//! decisions in `verified_receipts`.

use crate::json_strict::parse_json_strict;
use crate::local_ci::sha256_hex;
use crate::process_runner::run_bounded_process;
use crate::verified_platform::is_matching_release_build;
use crate::verified_receipts::{
    LandedCheckFacts, LandedCheckVerdict, LandedPollStep, ReleasePublishFacts,
    ReleasePublishVerdict, ReleaseTagFacts, ReleaseTagVerdict, admit_auto_merge_inputs,
    decide_landed_check_dispatch, decide_landed_poll_step, decide_release_publish,
    decide_release_tag, is_git_commit_oid, parse_release_tag,
};
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

const USAGE: &str = "Usage: openchrono ci <release-tag TAG --repo OWNER/REPO [--github-output PATH] [--root DIR] | publish-release TAG --repo OWNER/REPO --prerelease <true|false> --dist-dir DIR | auto-merge --repo OWNER/REPO --pr-id ID --pr-number NUM --head-sha SHA | landed-check --repo OWNER/REPO --head-sha SHA>";

const ENABLE_AUTO_MERGE_QUERY: &str = "mutation($pr: ID!, $head: GitObjectID!) { enablePullRequestAutoMerge(input: { pullRequestId: $pr, expectedHeadOid: $head, mergeMethod: MERGE }) { pullRequest { id headRefOid } } }";

// verus-boundary 8e492bf27c00f42c091703109988e985bc4fa337f91e430020c61dfa3e2c323a mechanical: iterates arguments and dispatches a bounded `git` or `gh` subprocess in `cwd`, propagating timeouts and returning `(exit_code, stdout_utf8, stderr_utf8)`.
fn run_ci_tool(
    bin: &str,
    args: &[&str],
    cwd: Option<&Path>,
    timeout_secs: u64,
) -> Result<(i32, String, String), String> {
    let mut argv = Vec::with_capacity(args.len() + 1);
    argv.push(bin.to_owned());
    for a in args {
        argv.push((*a).to_owned());
    }
    let out = run_bounded_process(
        &argv,
        cwd,
        &[],
        Duration::from_secs(timeout_secs),
        16 * 1024 * 1024,
        2 * 1024 * 1024,
    )?;
    if out.timed_out {
        return Err(format!("Command timed out: {bin}"));
    }
    if out.output_exceeded {
        return Err(format!("Command output limit exceeded: {bin}"));
    }
    Ok((
        out.exit_code.unwrap_or(1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

// verus-boundary d9258c39c556352b2aa418d20daaa333b349d4f164245d2a41a7dce86674d1d3 mechanical: scans `[package]` lines of `Cargo.toml` to extract the declared `version = "..."` string.
fn read_cargo_package_version(cargo_toml: &str) -> Option<String> {
    let mut in_package = false;
    for raw_line in cargo_toml.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_package = line == "[package]";
            continue;
        }
        if in_package {
            if let Some(rest) = line.strip_prefix("version") {
                let rest = rest.trim_start();
                if let Some(after_eq) = rest.strip_prefix('=') {
                    let quoted = after_eq.trim();
                    if let Some(val) = quoted.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                        return Some(val.to_owned());
                    }
                }
            }
        }
    }
    None
}

// verus-boundary 4cd07e3a2926b100ef3e6f7764a56301a25fc6d7a56a26a35f466a8782ccfc3d Validates release tag syntax via verified_receipts::parse_release_tag, checks manifest/crate versions, annotated tag object, `main` ancestry and GitHub `check` run status via verified_receipts::is_git_commit_oid, and delegates admission to verified_receipts::decide_release_tag.
pub fn execute_release_tag(
    root: &Path,
    tag: &str,
    repo: &str,
    github_output: Option<&Path>,
    git_bin: &str,
    gh_bin: &str,
) -> Result<bool, String> {
    let (tag_format_valid, tag_is_prerelease) = parse_release_tag(tag);
    let expected_ver = tag.strip_prefix('v').unwrap_or("");

    let read_json_obj = |rel: &str| -> Option<Value> {
        let txt = fs::read_to_string(root.join(rel)).ok()?;
        let val: Value = parse_json_strict(&txt).ok()?;
        if val.is_object() { Some(val) } else { None }
    };
    let manifest_obj = read_json_obj("plugin.json");
    let claude_obj = read_json_obj(".claude-plugin/plugin.json");
    let claude_mp_obj = read_json_obj(".claude-plugin/marketplace.json");
    let manifest_ver = manifest_obj
        .as_ref()
        .and_then(|v| v.get("version"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let claude_plugin_omits_ver = claude_obj
        .as_ref()
        .is_some_and(|v| v.get("version").is_none());
    let claude_mp_omits_ver = claude_mp_obj.as_ref().is_some_and(|v| {
        v.get("version").is_none()
            && v.get("plugins")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.len() == 1
                        && arr
                            .first()
                            .is_some_and(|p| p.is_object() && p.get("version").is_none())
                })
    });
    let crate_ver = fs::read_to_string(root.join("crates/openchrono/Cargo.toml"))
        .ok()
        .and_then(|t| read_cargo_package_version(&t));

    let plugin_manifest_matches_tag =
        tag_format_valid && manifest_ver.as_deref() == Some(expected_ver);
    let claude_manifests_omit_version =
        tag_format_valid && claude_plugin_omits_ver && claude_mp_omits_ver;
    let crate_version_matches_tag = tag_format_valid && crate_ver.as_deref() == Some(expected_ver);

    let mut git_object_is_annotated_tag = false;
    let mut head_oid_valid = false;
    let mut tagged_commit_matches_head = false;
    let mut head_is_main_ancestor = false;
    let mut has_completed_passing_check_run = false;
    let mut head_sha = String::new();

    if tag_format_valid && !repo.trim().is_empty() {
        let tag_refspec = format!("+refs/tags/{tag}:refs/tags/{tag}");
        let (fetch_rc, _, _) = run_ci_tool(
            git_bin,
            &[
                "fetch",
                "--no-tags",
                "origin",
                &tag_refspec,
                "main:refs/remotes/origin/main",
            ],
            Some(root),
            60,
        )?;
        if fetch_rc == 0 {
            let tag_ref = format!("refs/tags/{tag}");
            let (cat_rc, cat_out, _) =
                run_ci_tool(git_bin, &["cat-file", "-t", &tag_ref], Some(root), 15)?;
            git_object_is_annotated_tag = cat_rc == 0 && cat_out.trim() == "tag";

            let (head_rc, head_out, _) =
                run_ci_tool(git_bin, &["rev-parse", "HEAD"], Some(root), 15)?;
            if head_rc == 0 {
                head_sha = head_out.trim().to_owned();
                head_oid_valid = is_git_commit_oid(&head_sha);
            }

            let deref_ref = format!("refs/tags/{tag}^{{commit}}");
            let (tag_commit_rc, tag_commit_out, _) =
                run_ci_tool(git_bin, &["rev-parse", &deref_ref], Some(root), 15)?;
            if tag_commit_rc == 0 && head_oid_valid {
                tagged_commit_matches_head = tag_commit_out.trim() == head_sha;
            }

            if head_oid_valid {
                let (anc_rc, _, _) = run_ci_tool(
                    git_bin,
                    &[
                        "merge-base",
                        "--is-ancestor",
                        &head_sha,
                        "refs/remotes/origin/main",
                    ],
                    Some(root),
                    15,
                )?;
                head_is_main_ancestor = anc_rc == 0;

                let endpoint = format!("repos/{repo}/commits/{head_sha}/check-runs?per_page=100");
                let (gh_rc, gh_out, _) = run_ci_tool(gh_bin, &["api", &endpoint], Some(root), 30)?;
                if gh_rc == 0 {
                    if let Ok(val) = serde_json::from_str::<Value>(&gh_out) {
                        has_completed_passing_check_run = val
                            .get("check_runs")
                            .and_then(Value::as_array)
                            .is_some_and(|runs| {
                                runs.iter().any(|r| {
                                    r.get("name").and_then(Value::as_str) == Some("check")
                                        && r.get("status").and_then(Value::as_str)
                                            == Some("completed")
                                        && r.get("conclusion").and_then(Value::as_str)
                                            == Some("success")
                                })
                            });
                    }
                }
            }
        }
    }

    let facts = ReleaseTagFacts {
        tag_format_valid,
        tag_is_prerelease,
        plugin_manifest_matches_tag,
        claude_manifests_omit_version,
        crate_version_matches_tag,
        git_object_is_annotated_tag,
        head_oid_valid,
        tagged_commit_matches_head,
        head_is_main_ancestor,
        has_completed_passing_check_run,
    };

    let prerelease = match decide_release_tag(&facts) {
        ReleaseTagVerdict::AdmitStable => false,
        ReleaseTagVerdict::AdmitPrerelease => true,
        ReleaseTagVerdict::Refuse => {
            if !facts.tag_format_valid {
                return Err(format!("Invalid release tag format: {tag}"));
            }
            if !facts.plugin_manifest_matches_tag
                || !facts.claude_manifests_omit_version
                || !facts.crate_version_matches_tag
            {
                return Err(format!(
                    "Tag {tag} disagrees with manifest/crate versions or Claude manifests still declare version ({:?} / claude_omits={} / {:?})",
                    manifest_ver, claude_manifests_omit_version, crate_ver
                ));
            }
            if !facts.git_object_is_annotated_tag {
                return Err(format!(
                    "Release tag {tag} must be an annotated tag object on origin"
                ));
            }
            if !facts.head_oid_valid || !facts.tagged_commit_matches_head {
                return Err(format!(
                    "Annotated tag {tag} does not resolve to HEAD ({head_sha})"
                ));
            }
            if !facts.head_is_main_ancestor {
                return Err(format!(
                    "Tagged commit {head_sha} is not reachable from origin/main"
                ));
            }
            return Err(format!(
                "Refusing release: commit {head_sha} has no completed successful 'check' run on GitHub"
            ));
        }
    };

    let line = if prerelease {
        "prerelease=true\n"
    } else {
        "prerelease=false\n"
    };
    if let Some(out_path) = github_output {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(out_path)
            .map_err(|e| format!("Cannot write GITHUB_OUTPUT {}: {e}", out_path.display()))?;
        f.write_all(line.as_bytes())
            .map_err(|e| format!("Cannot write GITHUB_OUTPUT {}: {e}", out_path.display()))?;
    }
    print!("{line}");
    Ok(prerelease)
}

// verus-boundary e83a2623d38f2e077936dc0dc4c96cea8cdd3c90fbde041f704f4b95c3e2726a Validates release tag and `--prerelease` flag via verified_receipts::parse_release_tag, verifies platform binary SHA-256 checksums, delegates admission to verified_receipts::decide_release_publish, and publishes the GitHub Release via `gh release create`.
pub fn execute_publish_release(
    tag: &str,
    repo: &str,
    prerelease_arg: &str,
    dist_dir: &Path,
    gh_bin: &str,
) -> Result<(), String> {
    let (tag_format_valid, tag_is_prerelease) = parse_release_tag(tag);
    let prerelease_arg_valid = prerelease_arg == "true" || prerelease_arg == "false";
    let prerelease_bool = prerelease_arg == "true";
    let prerelease_arg_matches_tag = prerelease_arg_valid && (prerelease_bool == tag_is_prerelease);

    let inspect_asset = |asset_name: &str| -> (bool, bool) {
        let bin_path = dist_dir.join(asset_name);
        let sha_path = dist_dir.join(format!("{asset_name}.sha256"));
        let Ok(bin_bytes) = fs::read(&bin_path) else {
            return (false, false);
        };
        let _ = fs::set_permissions(&bin_path, fs::Permissions::from_mode(0o755));
        let Ok(sha_txt) = fs::read_to_string(&sha_path) else {
            return (true, false);
        };
        let actual_hex = sha256_hex(&bin_bytes);
        let mut parts = sha_txt.split_whitespace();
        let recorded_hex = parts.next().unwrap_or("");
        let recorded_name = parts.next().unwrap_or("").trim_start_matches('*');
        let extra = parts.next();
        let matches = extra.is_none() && recorded_hex == actual_hex && recorded_name == asset_name;
        (true, matches)
    };
    let (linux_present, linux_matches) = inspect_asset("openchrono-linux-x86_64");
    let (macos_present, macos_matches) = inspect_asset("openchrono-macos-aarch64");

    let facts = ReleasePublishFacts {
        tag_format_valid: tag_format_valid && !repo.trim().is_empty(),
        tag_is_prerelease,
        prerelease_arg_valid,
        prerelease_arg_matches_tag,
        linux_binary_present: linux_present,
        linux_sha256_matches: linux_matches,
        macos_binary_present: macos_present,
        macos_sha256_matches: macos_matches,
    };

    let is_pre = match decide_release_publish(&facts) {
        ReleasePublishVerdict::PublishStable => false,
        ReleasePublishVerdict::PublishPrerelease => true,
        ReleasePublishVerdict::Refuse => {
            if !facts.tag_format_valid {
                return Err(format!(
                    "Invalid release tag or repository for publish: {tag}"
                ));
            }
            if !facts.prerelease_arg_valid || !facts.prerelease_arg_matches_tag {
                return Err(format!(
                    "Prerelease flag '{prerelease_arg}' disagrees with tag '{tag}'"
                ));
            }
            if !facts.linux_binary_present || !facts.linux_sha256_matches {
                return Err("SHA-256 verification failed for openchrono-linux-x86_64".to_owned());
            }
            return Err("SHA-256 verification failed for openchrono-macos-aarch64".to_owned());
        }
    };

    let mut args = vec![
        "release",
        "create",
        tag,
        "openchrono-linux-x86_64",
        "openchrono-linux-x86_64.sha256",
        "openchrono-macos-aarch64",
        "openchrono-macos-aarch64.sha256",
        "--verify-tag",
        "--generate-notes",
        "--repo",
        repo,
    ];
    if is_pre {
        args.push("--prerelease");
    }
    let (rc, _, err) = run_ci_tool(gh_bin, &args, Some(dist_dir), 120)?;
    if rc != 0 {
        return Err(format!("gh release create failed: {}", err.trim()));
    }
    Ok(())
}

// verus-boundary 080771764ae057f95fe715c6ab57526a7e08bd191073029d9e4110097ad1918e mechanical: checks that a pull-request base branch ref is non-empty and contains only safe Git branch ref characters without traversal or option-like prefixes.
fn is_safe_branch_ref(branch: &str) -> bool {
    !branch.is_empty()
        && !branch.starts_with('-')
        && !branch.starts_with('/')
        && !branch.ends_with('/')
        && !branch.ends_with('.')
        && !branch.ends_with(".lock")
        && !branch.contains("..")
        && !branch.contains("//")
        && branch
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'/' | b'.'))
}

// verus-boundary d20a01bdbfca90be8fb52e41d854bb9af414d6198057b8e6e35a06a31b33c25b mechanical: checks whether a failed GitHub API response reports a deleted or missing resource (`HTTP 404` / `Not Found`).
fn is_github_not_found(stdout: &str, stderr: &str) -> bool {
    let err_lower = stderr.to_ascii_lowercase();
    let out_lower = stdout.to_ascii_lowercase();
    err_lower.contains("http 404")
        || err_lower.contains("not found")
        || out_lower.contains("\"status\":\"404\"")
        || out_lower.contains("\"status\": \"404\"")
        || out_lower.contains("\"message\":\"not found\"")
        || out_lower.contains("\"message\": \"not found\"")
}

// verus-boundary a5e2af96943823637fb6d80fffc6d56cebc21fd4f347e6a6154f880e3bc0d72b Queries GitHub Actions runs, commit check-runs, target base-branch ref tip and first-parent OID via verified_receipts::is_git_commit_oid, skips deleted base branches cleanly, delegates dispatch admission to verified_receipts::decide_landed_check_dispatch, and invokes `gh workflow run check.yml` on `base_branch` when needed.
pub fn dispatch_check_for_merged_commit(
    repo: &str,
    base_branch: &str,
    head_sha: &str,
    merge_sha: &str,
    gh_bin: &str,
    settle_delay: Duration,
) -> Result<bool, String> {
    let base_branch = base_branch.trim();
    if !is_safe_branch_ref(base_branch) {
        return Err(format!("Invalid pull request base branch: {base_branch}"));
    }
    let head_sha_valid = is_git_commit_oid(head_sha);
    let merge_sha_valid = is_git_commit_oid(merge_sha);

    if head_sha_valid && merge_sha_valid && !settle_delay.is_zero() {
        thread::sleep(settle_delay);
    }

    let tip_endpoint = format!("repos/{repo}/git/ref/heads/{base_branch}");
    let (tip_rc, tip_out, tip_err) = run_ci_tool(gh_bin, &["api", &tip_endpoint], None, 30)?;
    if tip_rc != 0 {
        if is_github_not_found(&tip_out, &tip_err) {
            println!("Base branch {base_branch} no longer exists; skipping landed check.");
            return Ok(false);
        }
        return Err(format!(
            "Failed reading {base_branch} ref: {}",
            tip_err.trim()
        ));
    }
    let tip_json: Value = serde_json::from_str(&tip_out)
        .map_err(|e| format!("Invalid {base_branch} ref JSON: {e}"))?;
    let tip_sha = tip_json["object"]["sha"].as_str().unwrap_or("");
    let tip_sha_valid = is_git_commit_oid(tip_sha);

    let target_sha = if tip_sha_valid && tip_sha != merge_sha {
        tip_sha.to_owned()
    } else {
        merge_sha.to_owned()
    };

    let mut existing_workflow_runs = 0usize;
    let mut existing_check_runs = 0usize;
    let mut target_matches_rechecked_tip = false;
    let mut first_parent_sha = String::new();
    let mut first_parent_sha_valid = false;

    if head_sha_valid && merge_sha_valid && tip_sha_valid {
        let runs_ep = format!(
            "repos/{repo}/actions/workflows/check.yml/runs?head_sha={target_sha}&per_page=5"
        );
        let (runs_rc, runs_out, runs_err) = run_ci_tool(gh_bin, &["api", &runs_ep], None, 30)?;
        if runs_rc != 0 {
            return Err(format!(
                "Failed querying check.yml runs: {}",
                runs_err.trim()
            ));
        }
        let runs_val: Value =
            serde_json::from_str(&runs_out).map_err(|e| format!("Invalid runs JSON: {e}"))?;
        existing_workflow_runs = runs_val["total_count"].as_u64().unwrap_or(0) as usize;

        let checks_ep =
            format!("repos/{repo}/commits/{target_sha}/check-runs?check_name=check&per_page=5");
        let (chk_rc, chk_out, chk_err) = run_ci_tool(gh_bin, &["api", &checks_ep], None, 30)?;
        if chk_rc != 0 {
            return Err(format!("Failed querying check-runs: {}", chk_err.trim()));
        }
        let chk_val: Value =
            serde_json::from_str(&chk_out).map_err(|e| format!("Invalid check-runs JSON: {e}"))?;
        existing_check_runs = chk_val["total_count"].as_u64().unwrap_or(0) as usize;

        let (re_rc, re_out, re_err) = run_ci_tool(gh_bin, &["api", &tip_endpoint], None, 30)?;
        if re_rc != 0 {
            if is_github_not_found(&re_out, &re_err) {
                println!("Base branch {base_branch} no longer exists; skipping landed check.");
                return Ok(false);
            }
            return Err(format!(
                "Failed re-reading {base_branch} ref: {}",
                re_err.trim()
            ));
        }
        let re_json: Value = serde_json::from_str(&re_out)
            .map_err(|e| format!("Invalid {base_branch} ref JSON: {e}"))?;
        target_matches_rechecked_tip = re_json["object"]["sha"].as_str() == Some(&target_sha);

        let commit_ep = format!("repos/{repo}/commits/{target_sha}");
        let (c_rc, c_out, c_err) = run_ci_tool(gh_bin, &["api", &commit_ep], None, 30)?;
        if c_rc == 0 {
            if let Ok(c_json) = serde_json::from_str::<Value>(&c_out) {
                first_parent_sha = c_json["parents"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|p| p.get("sha"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                first_parent_sha_valid = is_git_commit_oid(&first_parent_sha);
            }
        } else if existing_workflow_runs == 0
            && existing_check_runs == 0
            && target_matches_rechecked_tip
        {
            return Err(format!(
                "Failed reading commit {target_sha}: {}",
                c_err.trim()
            ));
        }
    }

    let facts = LandedCheckFacts {
        head_sha_valid,
        merge_sha_valid,
        tip_sha_valid,
        target_matches_rechecked_tip,
        existing_workflow_runs,
        existing_check_runs,
        first_parent_sha_valid,
    };

    match decide_landed_check_dispatch(&facts) {
        LandedCheckVerdict::AlreadyCheckedOrMoved => {
            println!("check.yml already present or {base_branch} moved for {target_sha}.");
            Ok(false)
        }
        LandedCheckVerdict::InvalidInput => Err(format!(
            "Invalid commit or missing first parent for landed check dispatch (target={target_sha})"
        )),
        LandedCheckVerdict::Dispatch => {
            let base_arg = format!("base={first_parent_sha}");
            let cand_arg = format!("candidate={target_sha}");
            let (d_rc, _, d_err) = run_ci_tool(
                gh_bin,
                &[
                    "workflow",
                    "run",
                    "check.yml",
                    "--repo",
                    repo,
                    "--ref",
                    base_branch,
                    "-f",
                    &base_arg,
                    "-f",
                    &cand_arg,
                    "-f",
                    "initial=false",
                ],
                None,
                30,
            )?;
            if d_rc != 0 {
                return Err(format!(
                    "gh workflow run check.yml failed: {}",
                    d_err.trim()
                ));
            }
            println!(
                "Dispatched check.yml on {base_branch} for landed commit {target_sha} against base {first_parent_sha}."
            );
            Ok(true)
        }
    }
}

// verus-boundary 6d13caeb6f6573b381f5fe08c359bd20d059d0cca21e98440a7dcbc6429751a9 Validates auto-merge inputs via verified_receipts::admit_auto_merge_inputs and verified_receipts::is_git_commit_oid, enables GraphQL pull-request auto-merge, and checks immediate merge state via verified_receipts::decide_landed_poll_step.
pub fn execute_auto_merge(
    repo: &str,
    pr_id: &str,
    pr_number: &str,
    head_sha: &str,
    gh_bin: &str,
    poll_delay: Duration,
    settle_delay: Duration,
) -> Result<bool, String> {
    let pr_num_digits = !pr_number.is_empty() && pr_number.bytes().all(|b| b.is_ascii_digit());
    if !admit_auto_merge_inputs(
        !repo.trim().is_empty(),
        !pr_id.trim().is_empty(),
        pr_num_digits,
        is_git_commit_oid(head_sha),
    ) {
        return Err("Invalid arguments for openchrono ci auto-merge".to_owned());
    }

    let query_arg = format!("query={ENABLE_AUTO_MERGE_QUERY}");
    let pr_arg = format!("pr={pr_id}");
    let head_arg = format!("head={head_sha}");
    let (gql_rc, _, gql_err) = run_ci_tool(
        gh_bin,
        &[
            "api", "graphql", "-f", &query_arg, "-f", &pr_arg, "-f", &head_arg,
        ],
        None,
        30,
    )?;
    if gql_rc != 0 {
        return Err(format!(
            "enablePullRequestAutoMerge failed: {}",
            gql_err.trim()
        ));
    }

    let pr_ep = format!("repos/{repo}/pulls/{pr_number}");
    let runs_ep =
        format!("repos/{repo}/actions/workflows/check.yml/runs?head_sha={head_sha}&per_page=5");

    for _ in 0..4 {
        if !poll_delay.is_zero() {
            thread::sleep(poll_delay);
        }
        let (pr_rc, pr_out, pr_err) = run_ci_tool(gh_bin, &["api", &pr_ep], None, 30)?;
        if pr_rc != 0 {
            return Err(format!("Failed reading PR #{pr_number}: {}", pr_err.trim()));
        }
        let pr_json: Value =
            serde_json::from_str(&pr_out).map_err(|e| format!("Invalid PR JSON: {e}"))?;
        let merged = pr_json["merged"].as_bool().unwrap_or(false);
        let state_open = pr_json["state"].as_str() == Some("open");
        let has_auto = !pr_json["auto_merge"].is_null();

        let mut check_running = false;
        if !merged {
            let (r_rc, r_out, _) = run_ci_tool(gh_bin, &["api", &runs_ep], None, 30)?;
            if r_rc == 0 {
                if let Ok(r_json) = serde_json::from_str::<Value>(&r_out) {
                    check_running = r_json["workflow_runs"].as_array().is_some_and(|arr| {
                        arr.iter()
                            .any(|w| w["status"].as_str() != Some("completed"))
                    });
                }
            }
        }

        match decide_landed_poll_step(merged, state_open, has_auto, check_running, true) {
            LandedPollStep::Merged => {
                let merge_sha = pr_json["merge_commit_sha"].as_str().unwrap_or("");
                let base_branch = pr_json["base"]["ref"].as_str().unwrap_or("");
                return dispatch_check_for_merged_commit(
                    repo,
                    base_branch,
                    head_sha,
                    merge_sha,
                    gh_bin,
                    settle_delay,
                );
            }
            LandedPollStep::StopNoMerge => return Ok(false),
            LandedPollStep::WaitRetry => {}
        }
    }
    Ok(false)
}

// verus-boundary 6b027f8efb4afe8d610ebfe815d7bc0fb94e0d3084ec5fc7f0429efd98e68118 Polls a single pull request via verified_receipts::decide_landed_poll_step and dispatches `check.yml` on its base branch when merged without an existing check run.
fn check_single_landed_pr(
    repo: &str,
    head_sha: &str,
    pr_num: u64,
    list_base_branch: &str,
    gh_bin: &str,
    poll_delay: Duration,
    settle_delay: Duration,
) -> Result<bool, String> {
    let pr_ep = format!("repos/{repo}/pulls/{pr_num}");
    for idx in 0..30 {
        if idx > 0 && !poll_delay.is_zero() {
            thread::sleep(poll_delay);
        }
        let (pr_rc, pr_out, pr_err) = run_ci_tool(gh_bin, &["api", &pr_ep], None, 30)?;
        if pr_rc != 0 {
            return Err(format!("Failed reading PR #{pr_num}: {}", pr_err.trim()));
        }
        let pr_json: Value =
            serde_json::from_str(&pr_out).map_err(|e| format!("Invalid PR JSON: {e}"))?;
        let merged = pr_json["merged"].as_bool().unwrap_or(false);
        let state_open = pr_json["state"].as_str() == Some("open");
        let has_auto = !pr_json["auto_merge"].is_null();

        match decide_landed_poll_step(merged, state_open, has_auto, false, false) {
            LandedPollStep::Merged => {
                let merge_sha = pr_json["merge_commit_sha"].as_str().unwrap_or("");
                let base_branch = pr_json["base"]["ref"]
                    .as_str()
                    .map(str::trim)
                    .filter(|b| !b.is_empty())
                    .unwrap_or(list_base_branch);
                return dispatch_check_for_merged_commit(
                    repo,
                    base_branch,
                    head_sha,
                    merge_sha,
                    gh_bin,
                    settle_delay,
                );
            }
            LandedPollStep::StopNoMerge => return Ok(false),
            LandedPollStep::WaitRetry => {}
        }
    }
    Ok(false)
}

// verus-boundary e405e635c8ae699eb3b821616878436527b9f166102ffc1ab64220c2dbd7a4fa Resolves every pull request for `head_sha` and its base branch via verified_receipts::is_git_commit_oid, checks all matching pull requests before returning any collected errors, and dispatches `check.yml` on each merged pull request's surviving base branch when a `GITHUB_TOKEN` merge leaves that branch tip without a check run.
pub fn execute_landed_check(
    repo: &str,
    head_sha: &str,
    gh_bin: &str,
    poll_delay: Duration,
    settle_delay: Duration,
) -> Result<bool, String> {
    if repo.trim().is_empty() || !is_git_commit_oid(head_sha) {
        return Err(format!("Invalid repository or head SHA: {head_sha}"));
    }

    let pulls_ep = format!("repos/{repo}/commits/{head_sha}/pulls");
    let (p_rc, p_out, p_err) = run_ci_tool(gh_bin, &["api", &pulls_ep], None, 30)?;
    if p_rc != 0 {
        return Err(format!(
            "Failed querying pull requests for {head_sha}: {}",
            p_err.trim()
        ));
    }
    let pulls_arr: Value =
        serde_json::from_str(&p_out).map_err(|e| format!("Invalid pulls JSON: {e}"))?;
    let mut merged_prs: Vec<(u64, String)> = Vec::new();
    let mut unmerged_prs: Vec<(u64, String)> = Vec::new();
    if let Some(arr) = pulls_arr.as_array() {
        for pr in arr {
            if pr["head"]["sha"].as_str() != Some(head_sha) {
                continue;
            }
            let Some(base_ref) = pr["base"]["ref"]
                .as_str()
                .map(str::trim)
                .filter(|b| is_safe_branch_ref(b))
            else {
                continue;
            };
            let Some(num) = pr["number"].as_u64() else {
                continue;
            };
            if merged_prs
                .iter()
                .chain(unmerged_prs.iter())
                .any(|(seen, _)| *seen == num)
            {
                continue;
            }
            if !pr["merged_at"].is_null() || pr["merged"].as_bool() == Some(true) {
                merged_prs.push((num, base_ref.to_owned()));
            } else {
                unmerged_prs.push((num, base_ref.to_owned()));
            }
        }
    }
    let mut matching_prs = merged_prs;
    matching_prs.extend(unmerged_prs);
    if matching_prs.is_empty() {
        return Ok(false);
    }

    let mut any_dispatched = false;
    let mut errors: Vec<String> = Vec::new();
    for (pr_num, list_base_branch) in matching_prs {
        match check_single_landed_pr(
            repo,
            head_sha,
            pr_num,
            &list_base_branch,
            gh_bin,
            poll_delay,
            settle_delay,
        ) {
            Ok(dispatched) => {
                if dispatched {
                    any_dispatched = true;
                }
            }
            Err(err) => {
                errors.push(format!("PR #{pr_num} ({list_base_branch}): {err}"));
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(any_dispatched)
}

// verus-boundary c1711e949635980c1f0fbe6930e3a6d31fa708d58a0ed0771ff89e7455c69c03 mechanical: parses `openchrono ci` subcommand arguments and dispatches `release-tag`, `publish-release`, `auto-merge` or `landed-check`.
pub fn cli_main(args: &[String]) -> ExitCode {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return if args.is_empty() {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        };
    }

    let sub = args[0].as_str();
    let mut repo: Option<String> = None;
    let mut github_output: Option<PathBuf> = None;
    let mut root_opt: Option<PathBuf> = None;
    let mut prerelease: Option<String> = None;
    let mut dist_dir: Option<PathBuf> = None;
    let mut pr_id: Option<String> = None;
    let mut pr_number: Option<String> = None;
    let mut head_sha: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();

    let mut i = 1usize;
    while i < args.len() {
        let flag = args[i].as_str();
        let next_val = |idx: usize| -> Result<String, ()> { args.get(idx + 1).cloned().ok_or(()) };
        match flag {
            "--repo" => {
                let Ok(v) = next_val(i) else {
                    eprintln!("ci: {USAGE}");
                    return ExitCode::from(2);
                };
                repo = Some(v);
                i += 2;
            }
            "--github-output" => {
                let Ok(v) = next_val(i) else {
                    eprintln!("ci: {USAGE}");
                    return ExitCode::from(2);
                };
                github_output = Some(PathBuf::from(v));
                i += 2;
            }
            "--root" => {
                let Ok(v) = next_val(i) else {
                    eprintln!("ci: {USAGE}");
                    return ExitCode::from(2);
                };
                root_opt = Some(PathBuf::from(v));
                i += 2;
            }
            "--prerelease" => {
                let Ok(v) = next_val(i) else {
                    eprintln!("ci: {USAGE}");
                    return ExitCode::from(2);
                };
                prerelease = Some(v);
                i += 2;
            }
            "--dist-dir" => {
                let Ok(v) = next_val(i) else {
                    eprintln!("ci: {USAGE}");
                    return ExitCode::from(2);
                };
                dist_dir = Some(PathBuf::from(v));
                i += 2;
            }
            "--pr-id" => {
                let Ok(v) = next_val(i) else {
                    eprintln!("ci: {USAGE}");
                    return ExitCode::from(2);
                };
                pr_id = Some(v);
                i += 2;
            }
            "--pr-number" => {
                let Ok(v) = next_val(i) else {
                    eprintln!("ci: {USAGE}");
                    return ExitCode::from(2);
                };
                pr_number = Some(v);
                i += 2;
            }
            "--head-sha" => {
                let Ok(v) = next_val(i) else {
                    eprintln!("ci: {USAGE}");
                    return ExitCode::from(2);
                };
                head_sha = Some(v);
                i += 2;
            }
            _ if flag.starts_with('-') => {
                eprintln!("ci: {USAGE}");
                return ExitCode::from(2);
            }
            _ => {
                positional.push(args[i].clone());
                i += 1;
            }
        }
    }

    let res: Result<(), String> = match (sub, positional.as_slice()) {
        ("release-tag", [tag]) => {
            let Some(r) = repo.as_deref() else {
                eprintln!("ci: {USAGE}");
                return ExitCode::from(2);
            };
            let root = match root_opt {
                Some(d) => d,
                None => match std::env::current_dir() {
                    Ok(d) => d,
                    Err(e) => {
                        eprintln!("ci: {e}");
                        return ExitCode::from(1);
                    }
                },
            };
            execute_release_tag(&root, tag, r, github_output.as_deref(), "git", "gh").map(|_| ())
        }
        ("publish-release", [tag]) => {
            let (Some(r), Some(pre), Some(dir)) =
                (repo.as_deref(), prerelease.as_deref(), dist_dir.as_deref())
            else {
                eprintln!("ci: {USAGE}");
                return ExitCode::from(2);
            };
            execute_publish_release(tag, r, pre, dir, "gh")
        }
        ("auto-merge", []) => {
            let (Some(r), Some(pid), Some(pnum), Some(hsha)) = (
                repo.as_deref(),
                pr_id.as_deref(),
                pr_number.as_deref(),
                head_sha.as_deref(),
            ) else {
                eprintln!("ci: {USAGE}");
                return ExitCode::from(2);
            };
            execute_auto_merge(
                r,
                pid,
                pnum,
                hsha,
                "gh",
                Duration::from_secs(3),
                Duration::from_secs(5),
            )
            .map(|_| ())
        }
        ("landed-check", []) => {
            let (Some(r), Some(hsha)) = (repo.as_deref(), head_sha.as_deref()) else {
                eprintln!("ci: {USAGE}");
                return ExitCode::from(2);
            };
            execute_landed_check(
                r,
                hsha,
                "gh",
                Duration::from_secs(3),
                Duration::from_secs(5),
            )
            .map(|_| ())
        }
        _ => {
            eprintln!("ci: {USAGE}");
            return ExitCode::from(2);
        }
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("ci: {msg}");
            ExitCode::from(1)
        }
    }
}

// verus-boundary 60a1148256f29a97aeab49cd963820b95cff00f081df37833017958e0385f6fd Formats the `openchrono` display version by delegating release-tag tree matching to verified_platform::is_matching_release_build so builds differing from `v{version}` report `-dev` metadata instead of the released version.
pub fn format_display_version(
    version: &str,
    github_ref: &str,
    crate_tree: &str,
    tag_tree: &str,
    crate_clean: bool,
    head_short: &str,
) -> String {
    let expected_ref = format!("refs/tags/v{version}");
    let github_ref_matches = github_ref == expected_ref;
    let trees_match = !crate_tree.is_empty() && crate_tree == tag_tree;
    if is_matching_release_build(
        github_ref_matches,
        !crate_tree.is_empty(),
        trees_match,
        crate_clean,
    ) {
        version.to_owned()
    } else if !head_short.is_empty() && crate_clean {
        format!("{version}-dev+{head_short}")
    } else if !head_short.is_empty() {
        format!("{version}-dev+{head_short}.dirty")
    } else {
        format!("{version}-dev")
    }
}

// verus-boundary a6ef1125e5df43cf95916b9d3d74c90bc2bbb7e819e47b9b2bf23e5b1e06110f mechanical: reads compile-time Git metadata exported by `build.rs` and formats the binary display version via `format_display_version`.
pub fn display_version() -> String {
    format_display_version(
        crate::VERSION,
        option_env!("OPENCHRONO_BUILD_GITHUB_REF").unwrap_or(""),
        option_env!("OPENCHRONO_BUILD_CRATE_TREE").unwrap_or(""),
        option_env!("OPENCHRONO_BUILD_TAG_TREE").unwrap_or(""),
        matches!(option_env!("OPENCHRONO_BUILD_CRATE_CLEAN"), Some("true")),
        option_env!("OPENCHRONO_BUILD_HEAD_SHORT").unwrap_or(""),
    )
}
