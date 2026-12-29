//! Chrono Harness-backed local CI planning, execution and SHA-256 receipt verification
//! (`openchrono plan` and `openchrono check`).

use crate::json_strict::parse_json_strict;
use crate::process_runner::{interrupted_signal, run_bounded_process};
use crate::verified_paths::is_valid_relative_path;
use crate::verified_receipts::{
    AuthorityFacts, AuthorityVerdict, CheckoutResolutionFacts, CheckoutResolutionVerdict,
    HarnessPreflightFacts, HarnessPreflightVerdict, HarnessPublicationFacts,
    HarnessPublicationVerdict, HarnessRegistrationFacts, HarnessReportFacts, HarnessReportVerdict,
    LocalCheckVerdict, OperationReceiptFacts, TerminalExecutionFacts, admit_driver_passthrough,
    admit_harness_registration, admit_harness_report, admit_post_check_stability,
    admit_referenced_state_blob, admit_unchanged_ci_state, decide_checkout_resolution,
    decide_ci_authority, decide_harness_preflight, decide_harness_publication,
    is_admitted_profile_rel_path, is_distinct_file_inode, is_git_commit_oid,
    is_hidden_ls_files_v_tag, is_operation_result_path, is_process_receipt_passing,
    is_strict_zero_i64, is_untracked_artifact_allowed,
};
use crate::verified_selection::is_hex64_digest;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

pub const DRIVER: &str = ".agents/skills/verify/verify";
pub const HARNESS_PROFILE_DEFAULT: &str = ".chrono-harness/ci/check.json";
pub const HOST_CONFIG: &str = ".chrono-harness/config.json";
pub const RUNNER: &str = ".chrono-harness/bin/chrono-harness";
pub const STATE_PREFIX: &str = ".chrono-harness/state/";
pub const CONFIG_READ_LIMIT: usize = 8 * 1024 * 1024;
pub const REPORT_READ_LIMIT: usize = 64 * 1024 * 1024;
pub const STREAM_LIMIT: usize = 8 * 1024 * 1024;
pub const HARNESS_TIMEOUT_SECS: u64 = 3600;

const ENTRIES: [&str; 3] = [DRIVER, HARNESS_PROFILE_DEFAULT, HOST_CONFIG];
const OVERRIDES: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
    "OPENCHRONO_PROJECT_DISPATCH",
];

const INVALID_MSG: &str =
    "Cannot confirm a global local Harness run. Inspect the current original report privately.";
const BAD_PROFILE_MSG: &str =
    "Check the active Harness registration, canonical local command and report profile.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Authority {
    Driver,
    Harness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime: i64,
    pub mtime_nsec: i64,
    pub ctime: i64,
    pub ctime_nsec: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessConfirmation {
    pub base: Option<String>,
    pub operations_count: usize,
    pub verdict: LocalCheckVerdict,
}

// verus-boundary c519fdf37846bfd15281ef794920f3f0dff2fcf8df39ca3b709e3ba591b48d68 mechanical: formats a SHA-256 digest of arbitrary byte slices into 64 lowercase hexadecimal characters.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for b in digest {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0F)]));
    }
    out
}

// verus-boundary 470b6367d2420b60db73e3e3ed1ca674a2253261f38e7a7726ee610f38e50871 Validates a portable project-relative path via verified_paths::is_valid_relative_path and checks that its canonical path resolves without symlinks inside `root`.
pub fn inside_path(root: &Path, name: &str, allow_dot: bool) -> Result<PathBuf, Stopped> {
    if !is_valid_relative_path(name, allow_dot) {
        return Err(Stopped(
            "Use a relative path inside the project.".to_owned(),
        ));
    }
    let joined = if name == "." {
        root.to_path_buf()
    } else {
        root.join(name)
    };
    let mut cur = root.to_path_buf();
    if name != "." {
        for part in name.split('/') {
            cur.push(part);
            if let Ok(meta) = fs::symlink_metadata(&cur) {
                if meta.file_type().is_symlink() {
                    return Err(Stopped(
                        "Check paths must stay inside the project.".to_owned(),
                    ));
                }
            }
        }
    }
    if let Ok(resolved) = joined.canonicalize() {
        if resolved != joined || !resolved.starts_with(root) {
            return Err(Stopped(
                "Check paths must stay inside the project.".to_owned(),
            ));
        }
    }
    Ok(joined)
}

// verus-boundary 144010a4f533903850efbcf46b4872ab7dfac008b7367667d5448b846fcfe4bd mechanical: reads `lstat` file identity metadata and returns `None` when missing or `Err` for non-regular files and symlinks.
pub fn file_id(path: &Path) -> Result<Option<FileIdentity>, Stopped> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Stopped("Expected a regular local file.".to_owned())),
    };
    if !meta.file_type().is_file() {
        return Err(Stopped("Expected a regular local file.".to_owned()));
    }
    let canonical = path
        .canonicalize()
        .map_err(|_| Stopped("Expected a regular local file.".to_owned()))?;
    if canonical != path {
        return Err(Stopped("Expected a regular local file.".to_owned()));
    }
    Ok(Some(FileIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
        size: meta.size(),
        mtime: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
        ctime: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
    }))
}

// verus-boundary 678c3e76e3a53077d0d88cd1516d9430cb50062bfc4b48862f55b11796dc8d2b mechanical: reads a bounded regular file while checking that its `lstat` identity does not change mid-read.
pub fn read_bounded_stable(path: &Path, limit: usize) -> Result<Vec<u8>, Stopped> {
    let Some(before) = file_id(path)? else {
        return Err(Stopped(
            "Required input is missing or too large.".to_owned(),
        ));
    };
    if before.size > limit as u64 {
        return Err(Stopped(
            "Required input is missing or too large.".to_owned(),
        ));
    }
    let f = fs::File::open(path)
        .map_err(|_| Stopped("Required input is missing or too large.".to_owned()))?;
    let mut buf = Vec::new();
    f.take((limit + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|_| Stopped("Input changed while being read.".to_owned()))?;
    let after = file_id(path)?;
    if buf.len() > limit || after != Some(before) {
        return Err(Stopped("Input changed while being read.".to_owned()));
    }
    Ok(buf)
}

// verus-boundary fe8b06fbfc03bfe4113d32c5a33a212eee2ff25571769327a012fe24ca40fa3a mechanical: parses strict UTF-8 JSON bytes into a top-level JSON object while rejecting duplicate keys.
fn parse_json_object_bytes(data: &[u8], err_msg: &str) -> Result<Map<String, Value>, Stopped> {
    let text = std::str::from_utf8(data).map_err(|_| Stopped(err_msg.to_owned()))?;
    let val: Value = parse_json_strict(text).map_err(|e| {
        if e.contains("Duplicate JSON key") {
            Stopped("Duplicate field in local CI configuration.".to_owned())
        } else {
            Stopped(err_msg.to_owned())
        }
    })?;
    match val {
        Value::Object(m) => Ok(m),
        _ => Err(Stopped(err_msg.to_owned())),
    }
}

// verus-boundary e8c09289336a980717cac2bd164b0924d2019d2fca287e9b071121c60f3a8381 mechanical: polls `git --no-optional-locks -C <root>` with lock-free read-only environment settings and 15s timeout.
pub fn run_git_query(root: &Path, args: &[&str]) -> Result<Option<String>, Stopped> {
    let mut argv = Vec::with_capacity(args.len() + 4);
    argv.push("git".to_owned());
    argv.push("--no-optional-locks".to_owned());
    argv.push("-C".to_owned());
    argv.push(root.to_string_lossy().into_owned());
    for a in args {
        argv.push((*a).to_owned());
    }
    let env_overrides = [
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_NO_REPLACE_OBJECTS", "1"),
    ];
    let out = run_bounded_process(
        &argv,
        None,
        &env_overrides,
        Duration::from_secs(15),
        CONFIG_READ_LIMIT,
        65536,
    )
    .map_err(|_| Stopped("Cannot query this Git checkout.".to_owned()))?;
    if out.timed_out || out.output_exceeded {
        return Err(Stopped("Cannot query this Git checkout.".to_owned()));
    }
    if out.exit_code != Some(0) {
        return Ok(None);
    }
    let mut s = String::from_utf8(out.stdout)
        .map_err(|_| Stopped("Cannot query this Git checkout.".to_owned()))?;
    while s.ends_with('\n') {
        s.pop();
    }
    Ok(Some(s))
}

// verus-boundary 46672c8730601cef479dbd266df7d3d0d20c59934785994cbc8ff62e3dc03188 Resolves an explicit Git revision to a commit OID and validates its hex format via verified_receipts::is_git_commit_oid.
pub fn resolve_commit<F>(revision: &str, mut git_fn: F) -> Result<String, Stopped>
where
    F: FnMut(&[&str]) -> Result<Option<String>, Stopped>,
{
    if revision.is_empty() || revision.starts_with('-') || revision.chars().any(|c| c.is_control())
    {
        return Err(Stopped("Use an explicit local Git revision.".to_owned()));
    }
    let spec = format!("{revision}^{{commit}}");
    let oid_opt = git_fn(&["rev-parse", "--verify", "--end-of-options", &spec])?;
    let Some(oid) = oid_opt else {
        return Err(Stopped(
            "Cannot resolve the comparison base to a local commit.".to_owned(),
        ));
    };
    if !is_git_commit_oid(&oid) {
        return Err(Stopped(
            "Cannot resolve the comparison base to a local commit.".to_owned(),
        ));
    }
    Ok(oid)
}

// verus-boundary fe9f9bda8b0e66aaefb11eaf832aa3b519b4e0fe7052f20ba879516eb2f3a3aa Walks parent directories from `cwd` to locate the enclosing Git checkout root and delegates override and nested-registration admission to verified_receipts::decide_checkout_resolution.
pub fn resolve_checkout(
    cwd: &Path,
    env_map: &BTreeMap<String, String>,
) -> Result<(PathBuf, bool), Stopped> {
    let has_override = OVERRIDES
        .iter()
        .any(|key| env_map.get(*key).is_some_and(|v| !v.is_empty()));
    let start = match cwd.canonicalize() {
        Ok(s) => s,
        Err(_) if has_override => PathBuf::new(),
        Err(_) => return Err(Stopped("Cannot establish this checkout's root.".to_owned())),
    };
    let mut parents = Vec::new();
    if !start.as_os_str().is_empty() {
        let mut cur_opt: Option<&Path> = Some(start.as_path());
        while let Some(p) = cur_opt {
            parents.push(p.to_path_buf());
            cur_opt = p.parent();
        }
    }
    let local_idx = parents.iter().position(|folder| {
        ENTRIES
            .iter()
            .any(|name| fs::symlink_metadata(folder.join(name)).is_ok())
    });
    let mut resolved_folder: Option<PathBuf> = None;
    let mut is_git_tracked = false;
    let mut toplevel_matches = false;
    let mut has_nested = false;
    for (idx, folder) in parents.iter().enumerate() {
        if fs::symlink_metadata(folder.join(".git")).is_ok() {
            let top_opt = run_git_query(&start, &["rev-parse", "--show-toplevel"])?;
            let top_canon_opt = top_opt.and_then(|t| Path::new(&t).canonicalize().ok());
            resolved_folder = Some(folder.clone());
            is_git_tracked = true;
            toplevel_matches = top_canon_opt.as_ref() == Some(folder);
            has_nested = local_idx.is_some_and(|li| li < idx);
            break;
        }
    }
    let out_root = resolved_folder.unwrap_or_else(|| {
        local_idx
            .map(|i| parents[i].clone())
            .unwrap_or_else(|| start.clone())
    });
    match decide_checkout_resolution(&CheckoutResolutionFacts {
        has_git_or_dispatch_override: has_override,
        is_git_tracked,
        toplevel_matches_git_folder: toplevel_matches,
        has_nested_ci_registration: has_nested,
    }) {
        CheckoutResolutionVerdict::Admitted => Ok((out_root, is_git_tracked)),
        CheckoutResolutionVerdict::OverridePresent => Err(Stopped(
            "Remove Git overrides or recursive dispatch.".to_owned(),
        )),
        CheckoutResolutionVerdict::ToplevelMismatch => {
            Err(Stopped("Cannot establish this checkout's root.".to_owned()))
        }
        CheckoutResolutionVerdict::NestedRegistration => Err(Stopped(
            "A nested CI registration conflicts with the checkout. Register the complete plan at its root."
                .to_owned(),
        )),
    }
}

// verus-boundary 5d5f071dd7f18dc2dc9ed2237c396a5325a5f380b23702e579ed948220bc4612 Inspects `.chrono-harness/config.json`, `.chrono-harness/ci/check.json`, `.agents/skills/verify/verify` and Git index/HEAD tracking, delegating single-authority adjudication to verified_receipts::decide_ci_authority.
pub fn resolve_authority(root: &Path) -> Result<Option<Authority>, Stopped> {
    let found: BTreeSet<&str> = ENTRIES
        .iter()
        .copied()
        .filter(|name| fs::symlink_metadata(root.join(name)).is_ok())
        .collect();

    let mut cannot_query_git_index = false;
    let mut cannot_query_committed_head = false;
    let mut missing_tracked_entry = false;

    if fs::symlink_metadata(root.join(".git")).is_ok() {
        let index_opt = run_git_query(
            root,
            &[
                "ls-files",
                "--cached",
                "--",
                DRIVER,
                HARNESS_PROFILE_DEFAULT,
                HOST_CONFIG,
            ],
        )?;
        if let Some(index) = index_opt {
            let committed = run_git_query(
                root,
                &[
                    "ls-tree",
                    "--name-only",
                    "HEAD",
                    "--",
                    DRIVER,
                    HARNESS_PROFILE_DEFAULT,
                    HOST_CONFIG,
                ],
            )?;
            if committed.is_none()
                && run_git_query(root, &["rev-parse", "--verify", "HEAD"])?.is_some()
            {
                cannot_query_committed_head = true;
            } else {
                let committed_str = committed.unwrap_or_default();
                for name in ENTRIES {
                    let in_index = index.lines().any(|l| l == name);
                    let in_head = committed_str.lines().any(|l| l == name);
                    if (in_index || in_head) && !found.contains(name) {
                        missing_tracked_entry = true;
                    }
                }
            }
        } else {
            cannot_query_git_index = true;
        }
    }

    let has_host_config = found.contains(HOST_CONFIG);
    let has_default_profile = found.contains(HARNESS_PROFILE_DEFAULT);
    let has_driver = found.contains(DRIVER);

    let mut selected_entry_regular_file = false;
    let mut driver_is_executable = false;

    if has_host_config && !has_driver {
        let entry_path = inside_path(root, HOST_CONFIG, false)?;
        selected_entry_regular_file = matches!(file_id(&entry_path), Ok(Some(_)));
    } else if has_driver && !has_host_config && !has_default_profile {
        let entry_path = inside_path(root, DRIVER, false)?;
        selected_entry_regular_file = matches!(file_id(&entry_path), Ok(Some(_)));
        if selected_entry_regular_file {
            driver_is_executable = fs::symlink_metadata(&entry_path)
                .map(|m| (m.permissions().mode() & 0o111) != 0)
                .unwrap_or(false);
        }
    }

    match decide_ci_authority(&AuthorityFacts {
        cannot_query_git_index,
        cannot_query_committed_head,
        missing_tracked_entry,
        has_host_config,
        has_default_profile,
        has_driver,
        selected_entry_regular_file,
        driver_is_executable,
    }) {
        AuthorityVerdict::NoneRegistered => Ok(None),
        AuthorityVerdict::Harness => Ok(Some(Authority::Harness)),
        AuthorityVerdict::Driver => Ok(Some(Authority::Driver)),
        AuthorityVerdict::GitIndexUnavailable => Err(Stopped(
            "Cannot check the local CI registrations in Git.".to_owned(),
        )),
        AuthorityVerdict::CommittedHeadUnavailable => Err(Stopped(
            "Cannot check committed CI registrations.".to_owned(),
        )),
        AuthorityVerdict::TrackedRegistrationMissing => Err(Stopped(
            "A tracked CI registration is missing. Restore it or complete its migration."
                .to_owned(),
        )),
        AuthorityVerdict::IncompleteHarness => Err(Stopped(
            "Incomplete Harness registration. Check the host config and CI profile.".to_owned(),
        )),
        AuthorityVerdict::CompetingEntries => Err(Stopped(
            "More than one local CI entry is registered. Resolve the ownership conflict."
                .to_owned(),
        )),
        AuthorityVerdict::EntryMissingOrIrregular => {
            Err(Stopped("The registered check is missing.".to_owned()))
        }
        AuthorityVerdict::DriverNotExecutable => Err(Stopped(
            "The registered project verifier must be executable.".to_owned(),
        )),
    }
}

// verus-boundary 6272ed72fc0abf11912c5e2c5d2c2696b26b60ea587b1aca85278fce729fe89e Validates `canonical_check.profile` via verified_receipts::is_admitted_profile_rel_path and resolves its regular file path inside `root`.
fn resolve_profile_path(
    root: &Path,
    host: &Map<String, Value>,
) -> Result<(String, PathBuf), Stopped> {
    let profile_rel = host
        .get("canonical_check")
        .and_then(Value::as_object)
        .and_then(|c| c.get("profile"))
        .and_then(Value::as_str)
        .ok_or_else(|| Stopped(BAD_PROFILE_MSG.to_owned()))?;
    if !is_admitted_profile_rel_path(profile_rel) {
        return Err(Stopped(BAD_PROFILE_MSG.to_owned()));
    }
    let path =
        inside_path(root, profile_rel, false).map_err(|_| Stopped(BAD_PROFILE_MSG.to_owned()))?;
    if file_id(&path)?.is_none() {
        return Err(Stopped(
            "Incomplete Harness registration. Check the host config and CI profile.".to_owned(),
        ));
    }
    Ok((profile_rel.to_owned(), path))
}

// verus-boundary f366c3043b7deaea6a620161f0f3cd1c6c28f5bd54b5ac68393648b972884f87 Validates the v5 Chrono Harness `config.json` and `chrono-ci-check/v2` or `v3` profile before planning or launching a check via verified_receipts::admit_harness_registration.
pub fn registered_harness(root: &Path) -> Result<Vec<String>, Stopped> {
    let host_path = inside_path(root, HOST_CONFIG, false)?;
    let host_bytes = read_bounded_stable(&host_path, CONFIG_READ_LIMIT)
        .map_err(|_| Stopped(BAD_PROFILE_MSG.to_owned()))?;
    let host = parse_json_object_bytes(&host_bytes, BAD_PROFILE_MSG)?;
    let (profile_rel, profile_path) = resolve_profile_path(root, &host)?;
    let profile_bytes = read_bounded_stable(&profile_path, CONFIG_READ_LIMIT)
        .map_err(|_| Stopped(BAD_PROFILE_MSG.to_owned()))?;
    let profile = parse_json_object_bytes(&profile_bytes, BAD_PROFILE_MSG)?;

    let canonical = host
        .get("canonical_check")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(BAD_PROFILE_MSG.to_owned()))?;
    let argv_matches = canonical
        .get("argv")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.len() == 2 && arr[0].as_str() == Some(RUNNER) && arr[1].as_str() == Some("check")
        });
    let has_local_op = canonical
        .get("inputs")
        .and_then(Value::as_object)
        .and_then(|i| i.get("local"))
        .and_then(Value::as_object)
        .and_then(|l| l.get("operation"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());

    let prof_schema = profile.get("schema").and_then(Value::as_str).unwrap_or("");
    let report_path = profile
        .get("report_path")
        .and_then(Value::as_str)
        .unwrap_or("");
    let policy_opt = profile.get("policy").and_then(Value::as_object);
    let has_units_key = policy_opt.is_some_and(|p| p.contains_key("units"));
    let units_valid = policy_opt
        .and_then(|p| p.get("units"))
        .and_then(Value::as_object)
        .is_some_and(|u| !u.is_empty() && u.iter().all(|(k, v)| !k.is_empty() && v.is_object()));

    let facts = HarnessRegistrationFacts {
        schema_is_v5: host.get("schema_version").and_then(Value::as_i64) == Some(5),
        status_is_active: host.get("status").and_then(Value::as_str) == Some("active"),
        enforcement_is_enabled: host.get("enforcement").and_then(Value::as_str) == Some("enabled"),
        runner_matches_canonical: host
            .get("runner")
            .and_then(Value::as_object)
            .and_then(|r| r.get("path"))
            .and_then(Value::as_str)
            == Some(RUNNER),
        operation_is_validate_delta: canonical.get("operation").and_then(Value::as_str)
            == Some("validate.delta"),
        argv_matches_canonical: argv_matches,
        has_local_input_operation: has_local_op,
        profile_under_harness_dir: profile_rel.starts_with(".chrono-harness/"),
        profile_outside_state_dir: !profile_rel.to_ascii_lowercase().starts_with(STATE_PREFIX),
        profile_not_host_config: profile_rel != HOST_CONFIG,
        profile_schema_is_v2: prof_schema == "chrono-ci-check/v2",
        profile_schema_is_v3: prof_schema == "chrono-ci-check/v3",
        report_under_state_dir: report_path.starts_with(STATE_PREFIX),
        policy_is_object: policy_opt.is_some(),
        has_units_key,
        units_nonempty_and_objects: units_valid,
    };

    if !admit_harness_registration(&facts) {
        return Err(Stopped(BAD_PROFILE_MSG.to_owned()));
    }
    inside_path(root, report_path, false).map_err(|_| Stopped(BAD_PROFILE_MSG.to_owned()))?;
    Ok(vec![RUNNER.to_owned(), "check".to_owned()])
}

// verus-boundary bd72eaf4974364a4a0a1fb3f595a97ddc43722a0b6ca03597096ed67ab394cd1 Checks `git status --porcelain=v1 -z` output against mutually authorized untracked artifact paths via verified_receipts::is_untracked_artifact_allowed.
pub fn is_worktree_clean_from_porcelain(
    root: &Path,
    host: &Map<String, Value>,
    profile: &Map<String, Value>,
    porcelain_z: Option<&str>,
) -> Result<bool, Stopped> {
    let Some(status) = porcelain_z else {
        return Ok(false);
    };
    if status.is_empty() {
        return Ok(true);
    }
    let policy_obj = profile
        .get("policy")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(BAD_PROFILE_MSG.to_owned()))?;
    let mut policy_set = BTreeSet::new();
    if let Some(pol_val) = policy_obj.get("artifacts") {
        let arr = pol_val
            .as_array()
            .ok_or_else(|| Stopped(BAD_PROFILE_MSG.to_owned()))?;
        for item in arr {
            let s = item
                .as_str()
                .ok_or_else(|| Stopped(BAD_PROFILE_MSG.to_owned()))?;
            policy_set.insert(s);
        }
    }

    let mut exact_allow: Vec<String> = Vec::new();
    let mut dir_prefixes: Vec<String> = Vec::new();
    if let Some(host_arts) = host.get("artifacts") {
        let arr = host_arts
            .as_array()
            .ok_or_else(|| Stopped(BAD_PROFILE_MSG.to_owned()))?;
        for item in arr {
            let obj = item
                .as_object()
                .ok_or_else(|| Stopped(BAD_PROFILE_MSG.to_owned()))?;
            let name = obj
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| Stopped(BAD_PROFILE_MSG.to_owned()))?;
            let untracked = obj.get("tracked") == Some(&Value::Bool(false));
            if untracked && policy_set.contains(name) {
                let stripped = name.strip_suffix('/').unwrap_or(name);
                if stripped == "." {
                    return Err(Stopped(BAD_PROFILE_MSG.to_owned()));
                }
                inside_path(root, stripped, false)
                    .map_err(|_| Stopped(BAD_PROFILE_MSG.to_owned()))?;
                if name.ends_with('/') {
                    dir_prefixes.push(name.to_owned());
                } else {
                    exact_allow.push(name.to_owned());
                }
            }
        }
    }

    let exact_refs: Vec<&str> = exact_allow.iter().map(String::as_str).collect();
    let dir_refs: Vec<&str> = dir_prefixes.iter().map(String::as_str).collect();
    let trimmed = status.strip_suffix('\0').unwrap_or(status);
    for rec in trimmed.split('\0') {
        if !is_untracked_artifact_allowed(rec, &exact_refs, &dir_refs) {
            return Ok(false);
        }
    }
    Ok(true)
}

// verus-boundary bf22e5de38566d38a9f57a018d35ede7bc5877adb51add17f68b5c867e66295a Scans `git ls-files -v -z` records and classifies each tracked status tag via verified_receipts::is_hidden_ls_files_v_tag to detect `--skip-worktree` (`S`) and `--assume-unchanged` (`a`..`z`) flags without mislabelling unmerged (`M`) or dirty worktrees.
pub fn first_flagged_tracked_file(ls_files_vz: Option<&str>) -> Option<String> {
    let Some(raw) = ls_files_vz else {
        return Some("<unavailable>".to_owned());
    };
    if raw.is_empty() {
        return None;
    }
    let trimmed = raw.strip_suffix('\0').unwrap_or(raw);
    for rec in trimmed.split('\0') {
        if rec.is_empty() {
            continue;
        }
        let bytes = rec.as_bytes();
        if bytes.len() < 3 || bytes[1] != b' ' || is_hidden_ls_files_v_tag(bytes[0]) {
            let path = rec.get(2..).filter(|p| !p.is_empty()).unwrap_or(rec);
            return Some(path.to_owned());
        }
    }
    None
}

// verus-boundary 01d6e0bbb35a6efa3c50050499cfb18afdb341ce4dc2794680603a646ba37419 Compares on-disk Git blob OIDs (`git hash-object`) of `.chrono-harness/config.json` and the selected CI profile with their committed `HEAD` blobs (`git ls-tree HEAD`), validating OIDs via verified_receipts::is_git_commit_oid.
fn registrations_match_head<G>(profile_rel: &str, git_fn: &mut G) -> Result<bool, Stopped>
where
    G: FnMut(&[&str]) -> Result<Option<String>, Stopped>,
{
    let Some(ls_out) = git_fn(&["ls-tree", "HEAD", "--", HOST_CONFIG, profile_rel])? else {
        return Ok(false);
    };
    let mut head_blobs: BTreeMap<&str, &str> = BTreeMap::new();
    for line in ls_out.lines() {
        let Some((meta, path)) = line.split_once('\t') else {
            return Ok(false);
        };
        let mut parts = meta.split_whitespace();
        let mode = parts.next().unwrap_or("");
        let kind = parts.next().unwrap_or("");
        let oid = parts.next().unwrap_or("");
        if (mode == "100644" || mode == "100755") && kind == "blob" && is_git_commit_oid(oid) {
            head_blobs.insert(path, oid);
        }
    }
    let Some(&head_host_oid) = head_blobs.get(HOST_CONFIG) else {
        return Ok(false);
    };
    let Some(&head_prof_oid) = head_blobs.get(profile_rel) else {
        return Ok(false);
    };
    let Some(disk_host_oid) = git_fn(&["hash-object", "--", HOST_CONFIG])? else {
        return Ok(false);
    };
    let Some(disk_prof_oid) = git_fn(&["hash-object", "--", profile_rel])? else {
        return Ok(false);
    };
    Ok(disk_host_oid.trim() == head_host_oid && disk_prof_oid.trim() == head_prof_oid)
}

// verus-boundary a9401b072245130e3965efc30d552291f17b2bb3109fef8ffceb76016dd669d4 Extracts JSON integer state and delegates strict zero checking (rejecting booleans and floats) to verified_receipts::is_strict_zero_i64.
fn is_json_zero(v: Option<&Value>) -> bool {
    is_strict_zero_i64(v.is_some_and(Value::is_i64), v.and_then(Value::as_i64))
}

// verus-boundary 9e48a169b5f5fc278be23d26caa5e12978be718d79e7004c6533beadbb4f7406 Validates a Chrono Harness process record and optional stream digest matches via verified_selection::is_hex64_digest and verified_receipts::is_process_receipt_passing.
fn verify_process_record(proc_val: Option<&Value>, expected_digests: Option<(&str, &str)>) -> bool {
    let Some(proc_obj) = proc_val.and_then(Value::as_object) else {
        return false;
    };
    let exit_zero = is_json_zero(proc_obj.get("exit_code"));
    let no_failure = proc_obj.get("failure") == Some(&Value::Null);
    let no_signal = match proc_obj.get("exit_signal") {
        None | Some(Value::Null) => true,
        Some(_) => false,
    };
    let joined = proc_obj.get("owned_work_joined") == Some(&Value::Bool(true));
    let out_complete = proc_obj.get("stdout_complete") == Some(&Value::Bool(true));
    let err_complete = proc_obj.get("stderr_complete") == Some(&Value::Bool(true));

    let out_sha = proc_obj
        .get("stdout_sha256")
        .and_then(Value::as_str)
        .unwrap_or("");
    let err_sha = proc_obj
        .get("stderr_sha256")
        .and_then(Value::as_str)
        .unwrap_or("");
    let digests_ok = if !is_hex64_digest(out_sha) || !is_hex64_digest(err_sha) {
        false
    } else if let Some((exp_out, exp_err)) = expected_digests {
        out_sha == exp_out && err_sha == exp_err
    } else {
        true
    };

    is_process_receipt_passing(
        exit_zero,
        no_failure,
        no_signal,
        joined,
        out_complete,
        err_complete,
        digests_ok,
    )
}

// verus-boundary 904c6bd408ab9870f2857150dfa50b858dc4b28f168d678ebb16d8346b9d1100 mechanical: parses a JSON string array into a deduplicated set of non-empty identifiers.
fn parse_unique_ids(val: Option<&Value>) -> Result<BTreeSet<String>, Stopped> {
    let arr = val
        .and_then(Value::as_array)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let mut set = BTreeSet::new();
    for item in arr {
        let s = item
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
        if !set.insert(s.to_owned()) {
            return Err(Stopped(INVALID_MSG.to_owned()));
        }
    }
    Ok(set)
}

// verus-boundary 5a18105701accf38fba5b07059379d55fca413eda760d85357c4693785d7c9f4 Reads a referenced `.chrono-harness/state/` JSON artifact and validates its location, exact byte length and SHA-256 digest via verified_receipts::admit_referenced_state_blob.
fn read_referenced_state_object(
    root: &Path,
    ref_val: Option<&Value>,
) -> Result<Map<String, Value>, Stopped> {
    let ref_obj = ref_val
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let rel_path = ref_obj
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let len_u64 = ref_obj
        .get("length")
        .filter(|v| v.is_u64() || v.is_i64())
        .and_then(Value::as_u64)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let exp_sha = ref_obj
        .get("sha256")
        .and_then(Value::as_str)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let under_state = rel_path.starts_with(STATE_PREFIX);
    let full = inside_path(root, rel_path, false).map_err(|_| Stopped(INVALID_MSG.to_owned()))?;
    let data = read_bounded_stable(&full, REPORT_READ_LIMIT)
        .map_err(|_| Stopped(INVALID_MSG.to_owned()))?;
    if !admit_referenced_state_blob(
        under_state,
        (data.len() as u64) == len_u64,
        sha256_hex(&data) == exp_sha,
    ) {
        return Err(Stopped(INVALID_MSG.to_owned()));
    }
    parse_json_object_bytes(&data, INVALID_MSG)
}

// verus-boundary 570b2886cfd5ee08c759f4409a3909c52d699911901871fe738f9d53fffe6a98 Reads stored `chrono-project-execution-result/v1` and every `chrono-project-operation-result/v1` artifact (including failed operations), validating operation result paths via verified_receipts::is_operation_result_path to collect complete facts for report adjudication.
fn collect_terminal_receipt_facts(
    root: &Path,
    evidence: &Map<String, Value>,
    selected: &BTreeSet<String>,
    executed: &BTreeMap<String, &Map<String, Value>>,
) -> Result<(TerminalExecutionFacts, Vec<OperationReceiptFacts>), Stopped> {
    let plan = evidence
        .get("plan")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let directory = plan
        .get("binding")
        .and_then(Value::as_object)
        .and_then(|b| b.get("operation_state"))
        .and_then(Value::as_str)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let op_state_ref = evidence
        .get("operation_state")
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let ref_path = op_state_ref
        .as_object()
        .and_then(|o| o.get("path"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let op_state_path_matches = ref_path == format!("{directory}/result.json");

    let state = read_referenced_state_object(root, Some(op_state_ref))?;
    let plan_orig_ref = state.get("plan_original");
    let plan_orig_path = plan_orig_ref
        .and_then(Value::as_object)
        .and_then(|o| o.get("path"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let plan_orig_path_matches = plan_orig_path == format!("{directory}/plan.json");
    let stored_plan = read_referenced_state_object(root, plan_orig_ref)?;

    let tests_obj = state
        .get("tests")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let ops_arr = state
        .get("operations")
        .and_then(Value::as_array)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;

    let term_facts = TerminalExecutionFacts {
        op_state_path_matches,
        schema_is_v1: state.get("schema").and_then(Value::as_str)
            == Some("chrono-project-execution-result/v1"),
        is_terminal: state.get("terminal") == Some(&Value::Bool(true)),
        state_is_returned: state.get("state").and_then(Value::as_str) == Some("returned"),
        plan_id_matches: state.get("plan") == plan.get("identity"),
        plan_orig_path_matches,
        stored_plan_matches_embedded: &stored_plan == plan,
        tests_count_matches_selected: tests_obj.len() == selected.len(),
        all_selected_tests_passed: selected
            .iter()
            .all(|k| tests_obj.get(k).and_then(Value::as_str) == Some("passed")),
        operations_count_matches_executed: ops_arr.len() == executed.len(),
    };

    let mut seen = BTreeSet::new();
    let mut op_facts = Vec::with_capacity(ops_arr.len());
    for item in ops_arr {
        let item_path = item
            .as_object()
            .and_then(|o| o.get("path"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let path_valid = is_operation_result_path(item_path, directory);
        let op_res = read_referenced_state_object(root, Some(item))?;
        let name = op_res
            .get("operation")
            .and_then(Value::as_str)
            .unwrap_or("");
        let unique_operation = !name.is_empty() && seen.insert(name.to_owned());
        let exec_opt = executed.get(name).copied();
        let in_executed_set = exec_opt.is_some();
        let schema_is_v1 = op_res.get("schema").and_then(Value::as_str)
            == Some("chrono-project-operation-result/v1");
        let state_is_completed = op_res.get("state").and_then(Value::as_str) == Some("completed");
        let status_is_passed = op_res.get("status").and_then(Value::as_str) == Some("passed");
        let has_no_error = op_res.get("error") == Some(&Value::Null);

        let stored_rec_opt = op_res.get("receipt").and_then(Value::as_object);
        let (receipt_fields_match_executed, process_receipt_passed) =
            if let (Some(stored_rec), Some(exec_receipt)) = (stored_rec_opt, exec_opt) {
                let fields_ok = ["operation", "digest", "plan", "method"]
                    .iter()
                    .all(|field| stored_rec.get(*field) == exec_receipt.get(*field));
                let proc_ok = if let Some(exec_proc) =
                    exec_receipt.get("process").and_then(Value::as_object)
                {
                    let exp_out = exec_proc
                        .get("stdout_sha256")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let exp_err = exec_proc
                        .get("stderr_sha256")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    verify_process_record(stored_rec.get("process"), Some((exp_out, exp_err)))
                } else {
                    false
                };
                (fields_ok, proc_ok)
            } else {
                (false, false)
            };

        op_facts.push(OperationReceiptFacts {
            path_valid,
            unique_operation,
            in_executed_set,
            schema_is_v1,
            state_is_completed,
            status_is_passed,
            has_no_error,
            receipt_fields_match_executed,
            process_receipt_passed,
        });
    }

    Ok((term_facts, op_facts))
}

// verus-boundary b9aadcb8e07c2df36c581ab38011ba290d6ed322fabc48f16f0de644e54bd962 Extracts every envelope, preparation, commit/tree OID (via verified_receipts::is_git_commit_oid), digest (via verified_selection::is_hex64_digest), plan, result and stored operation fact and delegates the complete decision to verified_receipts::admit_harness_report.
#[allow(
    clippy::too_many_arguments,
    reason = "Confirmation binds report JSON, checkout root, expected argv, HEAD, optional base, raw profile/host bytes and injected Git query closure"
)]
pub fn confirm_harness_report<F>(
    report: &Map<String, Value>,
    root: &Path,
    expected_argv: &[String],
    head: &str,
    base: Option<&str>,
    profile_bytes: &[u8],
    host_bytes: &[u8],
    mut git_fn: F,
) -> Result<HarnessConfirmation, Stopped>
where
    F: FnMut(&[&str]) -> Result<Option<String>, Stopped>,
{
    let config = parse_json_object_bytes(profile_bytes, INVALID_MSG)?;
    let host_obj = parse_json_object_bytes(host_bytes, INVALID_MSG)?;
    let req = report
        .get("request")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let res = report
        .get("response")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let initial = req
        .get("initial")
        .and_then(Value::as_bool)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let observations = req
        .get("observations")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let prep = observations
        .get("preparation")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let entry = observations
        .get("entry")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let published = report
        .get("publication")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let prep_req = prep
        .get("request")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let prep_res = prep
        .get("result")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;

    let root_str = root.to_string_lossy();
    let req_id = req.get("request_id").and_then(Value::as_str).unwrap_or("");
    let entry_argv_matches = entry
        .get("argv")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.len() == expected_argv.len()
                && arr
                    .iter()
                    .zip(expected_argv)
                    .all(|(a, b)| a.as_str() == Some(b.as_str()))
        });
    let expected_profile_rel = host_obj
        .get("canonical_check")
        .and_then(Value::as_object)
        .and_then(|c| c.get("profile"))
        .and_then(Value::as_str);
    let profile_sha = sha256_hex(profile_bytes);
    let host_sha = sha256_hex(host_bytes);

    let (
        resolved_base,
        initial_commit_has_tree_header,
        initial_commit_has_no_parent,
        delta_base_is_valid_oid,
        delta_base_commit_exists,
        delta_base_differs_from_head,
        delta_base_matches_caller,
    ) = if initial {
        let raw_commit = git_fn(&["cat-file", "commit", head])?.unwrap_or_default();
        let headers = raw_commit.split("\n\n").next().unwrap_or("");
        let has_parent = headers.lines().any(|l| l.starts_with("parent "));
        (
            None,
            raw_commit.starts_with("tree "),
            !has_parent,
            false,
            false,
            false,
            false,
        )
    } else {
        let req_base = req.get("base").and_then(Value::as_str).unwrap_or("");
        let valid_oid = is_git_commit_oid(req_base);
        let commit_exists = if valid_oid {
            let base_commit_spec = format!("{req_base}^{{commit}}");
            git_fn(&[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &base_commit_spec,
            ])?
            .is_some_and(|resolved| resolved == req_base)
        } else {
            false
        };
        let differs = req_base != head;
        let matches_caller = base.is_none_or(|b| b == req_base);
        (
            Some(req_base.to_owned()),
            false,
            false,
            valid_oid,
            commit_exists,
            differs,
            matches_caller,
        )
    };

    let evidence = res
        .get("evidence")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let operations = parse_unique_ids(evidence.get("operations"))?;
    let selected = parse_unique_ids(evidence.get("selected"))?;
    let changed_paths = parse_unique_ids(evidence.get("changed_paths"))?;

    let empty_delta_trees_valid_and_equal = if changed_paths.is_empty()
        && !initial
        && selected.is_empty()
        && operations.is_empty()
        && delta_base_is_valid_oid
    {
        let req_base = resolved_base.as_deref().unwrap_or("");
        let base_tree_arg = format!("{req_base}^{{tree}}");
        let head_tree_arg = format!("{head}^{{tree}}");
        let prev_tree = git_fn(&["rev-parse", "--verify", &base_tree_arg])?.unwrap_or_default();
        let head_tree = git_fn(&["rev-parse", "--verify", &head_tree_arg])?.unwrap_or_default();
        is_git_commit_oid(&prev_tree) && prev_tree == head_tree
    } else {
        false
    };

    let expected_mode = if initial {
        "initial-inventory"
    } else {
        "delta"
    };
    let no_test_is_blocked = evidence
        .get("blocked")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty);

    let policy_obj = config
        .get("policy")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let (
        policy_has_units,
        units_object_nonempty,
        grouped_acceptance_is_global,
        grouped_assigned_elsewhere_empty,
        grouped_execution_scope_is_null,
        grouped_selected_matches_global,
        ungrouped_schema_is_v2,
        ungrouped_has_no_unit_fields,
    ) = if let Some(units_val) = policy_obj.get("units") {
        let units_ok = units_val.as_object().is_some_and(|m| !m.is_empty());
        let assigned_empty = evidence
            .get("assigned_elsewhere")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty);
        let global_matches =
            parse_unique_ids(evidence.get("global_selected")).is_ok_and(|gs| selected == gs);
        (
            true,
            units_ok,
            evidence.get("acceptance").and_then(Value::as_str) == Some("global"),
            assigned_empty,
            evidence.get("execution_scope") == Some(&Value::Null),
            global_matches,
            false,
            false,
        )
    } else {
        let forbidden = [
            "acceptance",
            "assigned_elsewhere",
            "execution_scope",
            "global_selected",
            "required_units",
        ];
        (
            false,
            false,
            false,
            false,
            false,
            false,
            config.get("schema").and_then(Value::as_str) == Some("chrono-ci-check/v2"),
            !forbidden.iter().any(|k| evidence.contains_key(*k)),
        )
    };

    let plan = evidence
        .get("plan")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let binding = plan
        .get("binding")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let plan_id = plan.get("identity").and_then(Value::as_str).unwrap_or("");
    let plan_selected = plan
        .get("selected")
        .and_then(Value::as_object)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let plan_selected_keys: BTreeSet<String> = plan_selected.keys().cloned().collect();
    let plan_ops_arr = plan
        .get("operations")
        .and_then(Value::as_array)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let mut plan_op_names = Vec::with_capacity(plan_ops_arr.len());
    for op_item in plan_ops_arr {
        let op_name = op_item
            .as_object()
            .and_then(|o| o.get("method"))
            .and_then(Value::as_object)
            .and_then(|m| m.get("operation"))
            .cloned()
            .unwrap_or(Value::Null);
        plan_op_names.push(op_name);
    }
    let plan_operations_match_operations =
        parse_unique_ids(Some(&Value::Array(plan_op_names))).is_ok_and(|s| s == operations);

    let mut selected_tests_covered_by_operations = true;
    for test_id in &selected {
        let ok = parse_unique_ids(
            plan_selected
                .get(test_id)
                .and_then(Value::as_object)
                .and_then(|o| o.get("operations")),
        )
        .is_ok_and(|covered| !covered.is_empty() && covered.is_subset(&operations));
        if !ok {
            selected_tests_covered_by_operations = false;
        }
    }

    let res_results_arr = res
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let mut results_map: BTreeMap<&str, &Map<String, Value>> = BTreeMap::new();
    for item in res_results_arr {
        let obj = item
            .as_object()
            .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
        results_map.insert(id, obj);
    }
    let exec_arr = evidence
        .get("executed")
        .and_then(Value::as_array)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let mut executed_map: BTreeMap<String, &Map<String, Value>> = BTreeMap::new();
    for item in exec_arr {
        let obj = item
            .as_object()
            .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
        let op_name = obj
            .get("operation")
            .and_then(Value::as_str)
            .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
        let rec = obj
            .get("receipt")
            .and_then(Value::as_object)
            .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
        executed_map.insert(op_name.to_owned(), rec);
    }

    let ci_inventory_passed = results_map
        .get("ci.inventory")
        .and_then(|r| r.get("status"))
        .and_then(Value::as_str)
        == Some("passed");
    let every_result_passed_or_not_required = results_map.values().all(|r| {
        matches!(
            r.get("status").and_then(Value::as_str),
            Some("passed" | "not-required")
        )
    });
    let executed_keys: BTreeSet<String> = executed_map.keys().cloned().collect();

    let mut executed_results_and_receipts_valid = true;
    for (name, receipt) in &executed_map {
        let ok = if let Some(res_entry) = results_map.get(name.as_str()) {
            let digest_str = receipt.get("digest").and_then(Value::as_str).unwrap_or("");
            let method_str = receipt.get("method").and_then(Value::as_str).unwrap_or("");
            res_entry.get("status").and_then(Value::as_str) == Some("passed")
                && is_json_zero(res_entry.get("exit_code"))
                && receipt.get("operation").and_then(Value::as_str) == Some(name.as_str())
                && receipt.get("plan").and_then(Value::as_str) == Some(plan_id)
                && is_hex64_digest(digest_str)
                && is_hex64_digest(method_str)
                && verify_process_record(receipt.get("process"), None)
        } else {
            false
        };
        if !ok {
            executed_results_and_receipts_valid = false;
        }
    }

    let (term_facts, op_facts) =
        collect_terminal_receipt_facts(root, evidence, &selected, &executed_map)?;

    let report_facts = HarnessReportFacts {
        report_schema_is_v1: report.get("schema").and_then(Value::as_str)
            == Some("chrono-check-report/v1"),
        no_transport_failure: !report.contains_key("transport_failure"),
        pub_schema_is_v1: published.get("schema").and_then(Value::as_str)
            == Some("chrono-report-publication/v1"),
        pub_exit_code_zero: is_json_zero(published.get("exit_code")),
        pub_no_snapshot_failure: published.get("snapshot_failure") == Some(&Value::Null),
        pub_slot_matches_report_path: published.get("slot") == config.get("report_path"),
        request_ids_match: req.get("request_id") == res.get("request_id"),
        request_id_is_hex64: is_hex64_digest(req_id),
        req_protocol_is_judge_v1: req.get("protocol").and_then(Value::as_str)
            == Some("chrono-ci-judge/v1"),
        res_protocol_is_judge_v1: res.get("protocol").and_then(Value::as_str)
            == Some("chrono-ci-judge/v1"),
        req_scope_is_none: matches!(req.get("scope"), None | Some(Value::Null)),
        req_candidate_matches_head: req.get("candidate").and_then(Value::as_str) == Some(head),
        entry_cwd_matches_root: entry.get("cwd").and_then(Value::as_str) == Some(root_str.as_ref()),
        req_host_root_matches_root: req.get("host_root").and_then(Value::as_str)
            == Some(root_str.as_ref()),
        entry_argv_matches,
        req_config_path_matches_host: req.get("config_path").and_then(Value::as_str)
            == expected_profile_rel,
        req_config_sha_matches_profile: req.get("config_sha256").and_then(Value::as_str)
            == Some(profile_sha.as_str()),
        prep_host_sha_matches: prep_req.get("host_config_sha256").and_then(Value::as_str)
            == Some(host_sha.as_str()),
        prep_profile_sha_matches: prep_req.get("profile_sha256").and_then(Value::as_str)
            == Some(profile_sha.as_str()),
        prep_selection_is_all: prep_req.get("selection") == Some(&json!({"kind": "all"})),
        prep_res_scope_is_null: prep_res.get("scope") == Some(&Value::Null),
        prep_req_source_is_local: prep_req.get("source").and_then(Value::as_str) == Some("local"),
        prep_res_source_is_local: prep_res.get("source").and_then(Value::as_str) == Some("local"),
        prep_candidate_matches_head: prep_res.get("candidate").and_then(Value::as_str)
            == Some(head),
        prep_base_matches_req_base: prep_res.get("base") == req.get("base"),
        prep_initial_matches_req_initial: prep_res.get("initial") == Some(&Value::Bool(initial)),
        response_status_is_passed: res.get("status").and_then(Value::as_str) == Some("passed"),
        judge_process_passed: verify_process_record(report.get("judge"), None),
        is_initial: initial,
        caller_supplied_base: base.is_some(),
        req_base_is_null: matches!(req.get("base"), None | Some(Value::Null)),
        initial_commit_has_tree_header,
        initial_commit_has_no_parent,
        delta_base_is_valid_oid,
        delta_base_commit_exists,
        delta_base_differs_from_head,
        delta_base_matches_caller,
        changed_paths_nonempty: !changed_paths.is_empty(),
        empty_delta_trees_valid_and_equal,
        evidence_base_matches_req: evidence.get("base") == req.get("base"),
        evidence_candidate_matches_head: evidence.get("candidate").and_then(Value::as_str)
            == Some(head),
        evidence_mode_matches_initial: evidence.get("mode").and_then(Value::as_str)
            == Some(expected_mode),
        execution_evidence_schema_is_v2: evidence
            .get("execution_evidence_schema")
            .and_then(Value::as_str)
            == Some("chrono-ci-executions/v2"),
        evidence_scope_matches_profile_schema: evidence.get("scope") == config.get("schema"),
        no_test_is_blocked,
        policy_has_units,
        units_object_nonempty,
        grouped_acceptance_is_global,
        grouped_assigned_elsewhere_empty,
        grouped_execution_scope_is_null,
        grouped_selected_matches_global,
        ungrouped_schema_is_v2,
        ungrouped_has_no_unit_fields,
        plan_schema_is_v2: plan.get("schema").and_then(Value::as_str)
            == Some("chrono-execution-plan/v2"),
        plan_id_is_hex64: is_hex64_digest(plan_id),
        plan_binding_base_matches: binding.get("base") == req.get("base"),
        plan_binding_candidate_matches: binding.get("candidate").and_then(Value::as_str)
            == Some(head),
        plan_binding_run_matches: binding.get("run") == req.get("request_id"),
        plan_binding_config_matches: binding.get("config") == req.get("config_sha256"),
        plan_binding_entry_matches: binding.get("entry").and_then(Value::as_object) == Some(entry),
        plan_root_matches: plan.get("root").and_then(Value::as_str) == Some(root_str.as_ref()),
        plan_selected_matches_selected: plan_selected_keys == selected,
        plan_operations_match_operations,
        selected_tests_covered_by_operations,
        results_ids_unique: results_map.len() == res_results_arr.len(),
        ci_inventory_passed,
        every_result_passed_or_not_required,
        executed_ops_unique: executed_map.len() == exec_arr.len(),
        executed_matches_operations: executed_keys == operations,
        executed_results_and_receipts_valid,
        selected_count: selected.len(),
        operations_count: operations.len(),
    };

    match admit_harness_report(&report_facts, &term_facts, &op_facts) {
        HarnessReportVerdict::Passed => Ok(HarnessConfirmation {
            base: resolved_base,
            operations_count: operations.len(),
            verdict: LocalCheckVerdict::Passed,
        }),
        HarnessReportVerdict::UnverifiedEmptySelection => Ok(HarnessConfirmation {
            base: resolved_base,
            operations_count: 0,
            verdict: LocalCheckVerdict::UnverifiedEmptySelection,
        }),
        HarnessReportVerdict::UnverifiedNoChanges => Ok(HarnessConfirmation {
            base: resolved_base,
            operations_count: 0,
            verdict: LocalCheckVerdict::UnverifiedNoChanges,
        }),
        HarnessReportVerdict::InvalidInitialBase => Err(Stopped(
            "Initial inventory requires a root commit and no comparison base.".to_owned(),
        )),
        HarnessReportVerdict::BaseMismatch => Err(Stopped(
            "Harness compared a different or unknown base.".to_owned(),
        )),
        HarnessReportVerdict::InvalidReport => Err(Stopped(INVALID_MSG.to_owned())),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct HarnessCheckContext<'a> {
    pub head: Option<&'a str>,
    pub base: Option<&'a str>,
    pub check_source_env: &'a str,
}

// verus-boundary 6a4787e889dea9dd12ef2a21b4eaeb914647c813f7aaaf4af416cbb871756b48 Delegates preflight admission to verified_receipts::decide_harness_preflight, invokes `.chrono-harness/bin/chrono-harness check`, verifies fresh report publication via verified_receipts::decide_harness_publication, confirms receipts, and verifies post-run stability via verified_receipts::admit_post_check_stability.
pub fn run_harness_check_with_runner<R, G>(
    root: &Path,
    step_argv: &[String],
    timeout_secs: u64,
    row: &mut Map<String, Value>,
    ctx: HarnessCheckContext<'_>,
    mut runner_fn: R,
    mut git_fn: G,
) -> Result<LocalCheckVerdict, Stopped>
where
    R: FnMut(&[String], &Path, u64) -> Result<(i32, Vec<u8>), Stopped>,
    G: FnMut(&[&str]) -> Result<Option<String>, Stopped>,
{
    let has_head = ctx.head.is_some();
    let source_local = ctx.check_source_env == "local";

    let host_path = inside_path(root, HOST_CONFIG, false)?;
    let host_bytes = read_bounded_stable(&host_path, CONFIG_READ_LIMIT)
        .map_err(|_| Stopped(INVALID_MSG.to_owned()))?;
    let host_obj = parse_json_object_bytes(&host_bytes, INVALID_MSG)?;
    let (profile_rel, profile_path) = resolve_profile_path(root, &host_obj)?;
    let profile_bytes = read_bounded_stable(&profile_path, CONFIG_READ_LIMIT)
        .map_err(|_| Stopped(INVALID_MSG.to_owned()))?;
    let profile_obj = parse_json_object_bytes(&profile_bytes, INVALID_MSG)?;

    let (flagged_file, worktree_clean, registrations_in_head) = if has_head && source_local {
        let ls_vz = git_fn(&["ls-files", "-v", "-z"])?;
        let flagged = first_flagged_tracked_file(ls_vz.as_deref());
        let porcelain = git_fn(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ])?;
        let clean =
            is_worktree_clean_from_porcelain(root, &host_obj, &profile_obj, porcelain.as_deref())?;
        let regs_ok = registrations_match_head(&profile_rel, &mut git_fn)?
            && read_bounded_stable(&host_path, CONFIG_READ_LIMIT)? == host_bytes
            && read_bounded_stable(&profile_path, CONFIG_READ_LIMIT)? == profile_bytes;
        (flagged, clean, regs_ok)
    } else {
        (None, false, false)
    };
    let argv_matches = registered_harness(root)? == step_argv;
    let runner_bin = inside_path(root, ".chrono-harness/bin", false)?.join("chrono-harness");
    let runner_exec = fs::metadata(&runner_bin)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false);

    match decide_harness_preflight(&HarnessPreflightFacts {
        has_committed_head: has_head,
        source_is_local: source_local,
        no_hidden_index_flags: flagged_file.is_none(),
        worktree_is_clean: worktree_clean,
        registrations_committed_in_head: registrations_in_head,
        argv_matches_registered: argv_matches,
        runner_is_executable_file: runner_exec,
    }) {
        HarnessPreflightVerdict::Admitted => {}
        HarnessPreflightVerdict::MissingHead => {
            return Err(Stopped(
                "Harness needs a committed Git candidate. Preserve all local edits.".to_owned(),
            ));
        }
        HarnessPreflightVerdict::NonLocalSource => {
            return Err(Stopped("Use the local Harness input source.".to_owned()));
        }
        HarnessPreflightVerdict::HiddenIndexFlags => {
            let name = flagged_file.as_deref().unwrap_or("<unknown>");
            return Err(Stopped(format!(
                "Tracked file `{name}` has assume-unchanged or skip-worktree index flags. Clear the flag or commit the actual tree."
            )));
        }
        HarnessPreflightVerdict::DirtyWorktree => {
            return Err(Stopped(
                "Harness requires a clean committed candidate. Keep edits intact and follow the project guide."
                    .to_owned(),
            ));
        }
        HarnessPreflightVerdict::UncommittedRegistration => {
            return Err(Stopped(
                "Global Harness checks require .chrono-harness/config.json and the selected CI profile to match HEAD."
                    .to_owned(),
            ));
        }
        HarnessPreflightVerdict::ProfileMismatch => {
            return Err(Stopped(BAD_PROFILE_MSG.to_owned()));
        }
        HarnessPreflightVerdict::RunnerUnavailable => {
            return Err(Stopped(
                "Prepare the registered Harness executable with the project's documented setup."
                    .to_owned(),
            ));
        }
    }

    let head_oid = ctx.head.unwrap_or("");
    let report_rel = profile_obj
        .get("report_path")
        .and_then(Value::as_str)
        .ok_or_else(|| Stopped(INVALID_MSG.to_owned()))?;
    let report_path = inside_path(root, report_rel, false)?;
    let before_id = file_id(&report_path)?;
    let prior_sha = if before_id.is_some() {
        Some(sha256_hex(&read_bounded_stable(
            &report_path,
            REPORT_READ_LIMIT,
        )?))
    } else {
        None
    };

    let (code, output_bytes) = runner_fn(step_argv, root, timeout_secs)?;
    row.insert("exit".to_owned(), json!(code));
    if code != 0 {
        if let Ok(failed_bytes) = read_bounded_stable(&report_path, REPORT_READ_LIMIT) {
            if let Ok(after_id) = file_id(&report_path) {
                let failed_sha = sha256_hex(&failed_bytes);
                if before_id != after_id && prior_sha.as_deref() != Some(failed_sha.as_str()) {
                    row.insert("diagnostic_sha256".to_owned(), json!(failed_sha));
                }
            }
        }
        return Err(Stopped(
            "Harness failed. Inspect fresh local evidence and preserve the original state."
                .to_owned(),
        ));
    }

    let data = read_bounded_stable(&report_path, REPORT_READ_LIMIT)?;
    let after_id = file_id(&report_path)?;
    let data_sha = sha256_hex(&data);
    let report = parse_json_object_bytes(&data, INVALID_MSG)?;
    let schema_v1 = report.get("schema").and_then(Value::as_str) == Some("chrono-check-report/v1");
    let retained_opt = report.get("retained_report").and_then(Value::as_str);
    let out_text = std::str::from_utf8(&output_bytes)
        .map_err(|_| Stopped(INVALID_MSG.to_owned()))?
        .replace("\r\n", "\n");
    let locators: Vec<&str> = out_text
        .lines()
        .filter_map(|line| line.strip_prefix("Original report: "))
        .collect();
    let single_matching_locator = retained_opt.is_some_and(|r| locators == [r]);
    let retained_under_state = retained_opt.is_some_and(|r| r.starts_with(STATE_PREFIX));
    let retained_bytes_match = if let Some(retained) = retained_opt {
        inside_path(root, retained, false)
            .and_then(|full| read_bounded_stable(&full, REPORT_READ_LIMIT))
            .is_ok_and(|bytes| bytes == data)
    } else {
        false
    };

    match decide_harness_publication(&HarnessPublicationFacts {
        report_identity_changed: before_id != after_id,
        report_sha_changed: prior_sha.as_deref() != Some(data_sha.as_str()),
        schema_is_check_report_v1: schema_v1,
        single_matching_locator,
        retained_under_state_dir: retained_under_state,
        retained_bytes_match_slot: retained_bytes_match,
    }) {
        HarnessPublicationVerdict::Admitted => {}
        HarnessPublicationVerdict::StaleReport => {
            return Err(Stopped(
                "Harness did not publish a fresh report.".to_owned(),
            ));
        }
        HarnessPublicationVerdict::UnsupportedSchema => {
            return Err(Stopped(
                "External streams, references and unknown report versions remain unverified."
                    .to_owned(),
            ));
        }
        HarnessPublicationVerdict::InvalidLocatorOrCopy => {
            return Err(Stopped(INVALID_MSG.to_owned()));
        }
    }

    let conf = confirm_harness_report(
        &report,
        root,
        step_argv,
        head_oid,
        ctx.base,
        &profile_bytes,
        &host_bytes,
        &mut git_fn,
    )?;

    let post_ls_vz = git_fn(&["ls-files", "-v", "-z"])?;
    let post_no_flags = first_flagged_tracked_file(post_ls_vz.as_deref()).is_none();
    let post_porcelain = git_fn(&[
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ])?;
    let post_clean =
        is_worktree_clean_from_porcelain(root, &host_obj, &profile_obj, post_porcelain.as_deref())?;
    let host_same = read_bounded_stable(&host_path, CONFIG_READ_LIMIT)? == host_bytes;
    let prof_same = read_bounded_stable(&profile_path, CONFIG_READ_LIMIT)? == profile_bytes;
    if !admit_post_check_stability(post_clean, post_no_flags, host_same, prof_same) {
        return Err(Stopped(INVALID_MSG.to_owned()));
    }

    row.insert("base".to_owned(), json!(conf.base));
    row.insert("operations".to_owned(), json!(conf.operations_count));
    row.insert(
        "host_status".to_owned(),
        report["response"]["status"].clone(),
    );
    let selected_len = report["response"]["evidence"]["selected"]
        .as_array()
        .map_or(0, Vec::len);
    row.insert("selected".to_owned(), json!(selected_len));
    row.insert("report_sha256".to_owned(), json!(data_sha));

    Ok(conf.verdict)
}

// verus-boundary 1873283d75fcf2b0e447570df5e8701fad87e658bea154956afc0fac5ea3eff9 mechanical: polls a child check process in its own process group with `OPENCHRONO_PROJECT_DISPATCH=1`, `NO_COLOR=1` and 8 MiB stream cap.
pub fn execute_bounded_step(
    argv: &[String],
    cwd: &Path,
    timeout_secs: u64,
) -> Result<(i32, Vec<u8>), Stopped> {
    if argv.is_empty() {
        return Err(Stopped(
            "Required program or working directory is missing.".to_owned(),
        ));
    }
    let env_overrides = [("OPENCHRONO_PROJECT_DISPATCH", "1"), ("NO_COLOR", "1")];
    let out = run_bounded_process(
        argv,
        Some(cwd),
        &env_overrides,
        Duration::from_secs(timeout_secs.max(1)),
        STREAM_LIMIT,
        STREAM_LIMIT,
    )
    .map_err(|e| {
        if interrupted_signal().is_some() || e.starts_with("Interrupted by signal") {
            Stopped("Interrupted. Rerun the checks.".to_owned())
        } else if e.contains("No such file") || e.contains("not found") {
            Stopped("Required program or working directory is missing.".to_owned())
        } else {
            Stopped("Cannot start this check. Check the executable and its permissions.".to_owned())
        }
    })?;
    if interrupted_signal().is_some() {
        return Err(Stopped("Interrupted. Rerun the checks.".to_owned()));
    }
    if out.timed_out {
        return Err(Stopped("Check timed out.".to_owned()));
    }
    if out.output_exceeded {
        return Err(Stopped(
            "A check exceeded the 8 MiB stream limit.".to_owned(),
        ));
    }
    Ok((out.exit_code.unwrap_or(1), out.stdout))
}

struct CliArgs {
    action: String,
    base: Option<String>,
}

// verus-boundary 8e1642634960929954e280ea44a6a5a9285cac154f1d9273c6256bce4978dab3 mechanical: parses `openchrono plan|check [--base REV] [--json]` CLI options while rejecting unknown or abbreviated flags.
fn parse_args(action: &str, rest: &[String]) -> Result<Option<CliArgs>, Stopped> {
    let mut base: Option<String> = None;
    let mut i = 0usize;
    while i < rest.len() {
        let arg = &rest[i];
        if arg == "--help" || arg == "-h" {
            println!("Usage: openchrono {action} [--base REV] [--json]");
            return Ok(None);
        } else if arg == "--json" {
            i += 1;
        } else if let Some(val) = arg.strip_prefix("--base=") {
            base = Some(val.to_owned());
            i += 1;
        } else if arg == "--base" {
            let Some(val) = rest.get(i + 1) else {
                return Err(Stopped("Invalid arguments; run with --help.".to_owned()));
            };
            base = Some(val.clone());
            i += 2;
        } else {
            return Err(Stopped("Invalid arguments; run with --help.".to_owned()));
        }
    }
    Ok(Some(CliArgs {
        action: action.to_owned(),
        base,
    }))
}

// verus-boundary f58df216059ad83c3bc609123e5366800f7506f4bd01a8ebd774867962cf927d mechanical: scans passthrough CLI arguments for `--base REV` or `--base=REV` before `--` without rejecting driver-specific options.
fn extract_optional_base_arg(rest: &[String]) -> Option<&str> {
    let mut base: Option<&str> = None;
    let mut i = 0usize;
    while i < rest.len() {
        let arg = rest[i].as_str();
        if arg == "--" {
            break;
        } else if let Some(val) = arg.strip_prefix("--base=") {
            base = Some(val);
            i += 1;
        } else if arg == "--base" {
            if let Some(val) = rest.get(i + 1) {
                base = Some(val.as_str());
                i += 2;
            } else {
                break;
            }
        } else {
            i += 1;
        }
    }
    base
}

// verus-boundary 365e83d7ae0b41e7bd1c7ff0973ca79beca378d8a220b04d6410acfd45b8d822 Checks whether `--base` registered a verifier and requires `.agents/skills/verify/verify` to be committed cleanly in `HEAD` via verified_receipts::admit_driver_passthrough before legacy passthrough.
fn verify_driver_passthrough_migration(root: &Path, rest: &[String]) -> Result<(), Stopped> {
    let Some(base_rev) = extract_optional_base_arg(rest) else {
        return Ok(());
    };
    let Ok(base_oid) = resolve_commit(base_rev, |g_args| run_git_query(root, g_args)) else {
        return Ok(());
    };
    let prior = run_git_query(
        root,
        &[
            "ls-tree",
            "--name-only",
            &base_oid,
            "--",
            DRIVER,
            HARNESS_PROFILE_DEFAULT,
            HOST_CONFIG,
        ],
    )?
    .unwrap_or_default();
    let base_had_verifier = !prior.is_empty();
    let driver_in_head = run_git_query(root, &["ls-tree", "--name-only", "HEAD", "--", DRIVER])?
        .is_some_and(|s| s.lines().any(|l| l == DRIVER));
    let driver_clean_in_head = driver_in_head
        && run_git_query(
            root,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--",
                DRIVER,
            ],
        )?
        .is_some_and(|s| s.is_empty());
    if !admit_driver_passthrough(base_had_verifier, driver_clean_in_head) {
        return Err(Stopped(
            "The comparison base had a verifier. Register its replacement before running checks."
                .to_owned(),
        ));
    }
    Ok(())
}

// verus-boundary ae496a88e3f94d1c2ca9d548cc944a39959fd8dca46baab0e8c3f7f74dfb26ac Verifies that `.agents/skills/verify/verify` is distinct from the running `openchrono` inode via verified_receipts::is_distinct_file_inode before dispatching via `exec`.
fn exec_native_driver(
    root: &Path,
    action: &str,
    rest: &[String],
) -> Result<std::convert::Infallible, Stopped> {
    let driver = inside_path(root, DRIVER, false)?;
    if let (Ok(Some(driver_id)), Ok(exe_path)) = (file_id(&driver), std::env::current_exe()) {
        if let Ok(Some(exe_id)) = file_id(&exe_path) {
            if !is_distinct_file_inode(driver_id.dev, driver_id.ino, exe_id.dev, exe_id.ino) {
                return Err(Stopped(
                    "The local driver cannot be a copy of this launch path.".to_owned(),
                ));
            }
        }
    }
    let mut cmd = Command::new(&driver);
    cmd.arg(action);
    for a in rest {
        cmd.arg(a);
    }
    cmd.env("OPENCHRONO_PROJECT_DISPATCH", "1");
    let err = cmd.exec();
    Err(Stopped(format!("Cannot launch native verifier: {err}")))
}

// verus-boundary c16d60bd85de0a87184b945c5523b79287a5dc66c6a20b5741436bc58e499da6 mechanical: formats `openchrono-local-ci/v1` summary output in machine JSON or concise human-readable text.
fn present_summary(summary: &Map<String, Value>, machine: bool) {
    if machine {
        println!(
            "{}",
            serde_json::to_string(summary).unwrap_or_else(|_| "{}".to_owned())
        );
        return;
    }
    if let Some(checks) = summary.get("checks").and_then(Value::as_array) {
        for row_val in checks {
            if let Some(row) = row_val.as_object() {
                let mut parts = vec![
                    row.get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    row.get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    row.get("cwd")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    row.get("evidence")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                ];
                if let Some(ex) = row.get("exit").and_then(Value::as_i64) {
                    parts.push(format!("exit={ex}"));
                }
                if let Some(ops) = row.get("operations").and_then(Value::as_u64) {
                    parts.push(format!("operations={ops}"));
                }
                println!("{}", parts.join("  "));
            }
        }
    }
    if let Some(err) = summary.get("error").and_then(Value::as_str) {
        let has_checks = summary
            .get("checks")
            .and_then(Value::as_array)
            .is_some_and(|c| !c.is_empty());
        let mut label = if has_checks {
            "CHECK-FAILED"
        } else {
            "INPUT-MISSING"
        };
        if summary.get("status").and_then(Value::as_str) == Some("unverified") {
            label = "UNVERIFIED";
        }
        eprintln!("[{label}] {err}");
    } else {
        let st = summary.get("status").and_then(Value::as_str).unwrap_or("");
        let mode = summary.get("mode").and_then(Value::as_str).unwrap_or("");
        println!("Local CI {st} ({mode})");
    }
}

// verus-boundary 625162ff41f821845aab6c0534d6a088ad45f7d83f278ad5ae562d1a48a8b35a Orchestrates `openchrono plan` or `openchrono check` and verifies unchanged checkout, authority, host config and HEAD before and after execution via verified_receipts::admit_unchanged_ci_state.
fn perform_local_ci(
    summary: &mut Map<String, Value>,
    root: &Path,
    entry: Option<Authority>,
    tracked: bool,
    args: &CliArgs,
    cwd: &Path,
    env_map: &BTreeMap<String, String>,
) -> Result<(), Stopped> {
    let base = match &args.base {
        Some(rev) => {
            if !tracked {
                return Err(Stopped(
                    "A comparison revision requires a Git checkout.".to_owned(),
                ));
            }
            Some(resolve_commit(rev, |g_args| run_git_query(root, g_args))?)
        }
        None => None,
    };
    let head = if tracked {
        run_git_query(root, &["rev-parse", "--verify", "HEAD"])?
    } else {
        None
    };

    if entry.is_none() {
        if let Some(base_oid) = &base {
            let prior = run_git_query(
                root,
                &[
                    "ls-tree",
                    "--name-only",
                    base_oid,
                    "--",
                    DRIVER,
                    HARNESS_PROFILE_DEFAULT,
                    HOST_CONFIG,
                ],
            )?
            .unwrap_or_default();
            if !prior.is_empty() {
                return Err(Stopped(
                    "The comparison base had a verifier. Register its replacement before running checks."
                        .to_owned(),
                ));
            }
        }
        return Err(Stopped(
            "No Chrono Harness registration found at the project root. Onboard via project-setup or run the repository's native checks and mark Harness gates unverified."
                .to_owned(),
        ));
    }

    let original_host_id = file_id(&root.join(HOST_CONFIG))?;
    summary.insert("mode".to_owned(), json!("harness"));
    summary.insert("base".to_owned(), json!(base));
    summary.insert("head".to_owned(), json!(head));

    let step_argv = registered_harness(root)?;
    let mut row = Map::new();
    row.insert("id".to_owned(), json!("harness"));
    row.insert("cwd".to_owned(), json!("."));
    row.insert("evidence".to_owned(), json!("harness"));
    row.insert("timeout_seconds".to_owned(), json!(HARNESS_TIMEOUT_SECS));
    row.insert("status".to_owned(), json!("planned"));

    if args.action == "plan" {
        summary.insert("checks".to_owned(), Value::Array(vec![Value::Object(row)]));
        summary.insert("status".to_owned(), json!("planned"));
        return Ok(());
    }

    let verify_unchanged = || -> Result<(), Stopped> {
        let cur_checkout = resolve_checkout(cwd, env_map)?;
        let cur_auth = resolve_authority(root)?;
        let cur_host_id = file_id(&root.join(HOST_CONFIG))?;
        let cur_head_ok =
            !tracked || run_git_query(root, &["rev-parse", "--verify", "HEAD"])? == head;
        if !admit_unchanged_ci_state(
            cur_checkout == (root.to_path_buf(), tracked),
            cur_auth == entry,
            cur_host_id == original_host_id,
            cur_head_ok,
        ) {
            if !cur_head_ok {
                return Err(Stopped("HEAD changed during this run.".to_owned()));
            }
            return Err(Stopped(
                "The project or its CI registration changed during this run.".to_owned(),
            ));
        }
        Ok(())
    };

    row.insert("status".to_owned(), json!("not-run"));
    summary.insert(
        "checks".to_owned(),
        Value::Array(vec![Value::Object(row.clone())]),
    );

    verify_unchanged()?;
    row.insert("status".to_owned(), json!("failed"));
    summary.insert(
        "checks".to_owned(),
        Value::Array(vec![Value::Object(row.clone())]),
    );

    let check_source = env_map
        .get("CHRONO_CHECK_SOURCE")
        .map_or("local", String::as_str);
    let verdict_res = run_harness_check_with_runner(
        root,
        &step_argv,
        HARNESS_TIMEOUT_SECS,
        &mut row,
        HarnessCheckContext {
            head: head.as_deref(),
            base: base.as_deref(),
            check_source_env: check_source,
        },
        execute_bounded_step,
        |g_args| run_git_query(root, g_args),
    );
    summary.insert(
        "checks".to_owned(),
        Value::Array(vec![Value::Object(row.clone())]),
    );
    let verdict = verdict_res?;

    if let Some(b_val) = row.get("base").cloned() {
        summary.insert("base".to_owned(), b_val);
    }

    verify_unchanged()?;
    if registered_harness(root)? != step_argv {
        return Err(Stopped(
            "The selected checks changed. Review the new plan.".to_owned(),
        ));
    }

    let row_status = match verdict {
        LocalCheckVerdict::Passed => "passed",
        LocalCheckVerdict::UnverifiedEmptySelection | LocalCheckVerdict::UnverifiedNoChanges => {
            "not-selected"
        }
        LocalCheckVerdict::Failed => "failed",
    };
    row.insert("status".to_owned(), json!(row_status));
    summary.insert("checks".to_owned(), Value::Array(vec![Value::Object(row)]));

    match verdict {
        LocalCheckVerdict::Passed => {
            summary.insert("status".to_owned(), json!("passed"));
        }
        LocalCheckVerdict::UnverifiedEmptySelection => {
            summary.insert("status".to_owned(), json!("unverified"));
            summary.insert(
                "error".to_owned(),
                json!("Harness passed with no operations. Check the required scope."),
            );
        }
        LocalCheckVerdict::UnverifiedNoChanges => {
            summary.insert("status".to_owned(), json!("unverified"));
            summary.insert(
                "error".to_owned(),
                json!("No changes to check between candidate and comparison base."),
            );
        }
        LocalCheckVerdict::Failed => {
            summary.insert("status".to_owned(), json!("failed"));
        }
    }
    Ok(())
}

// verus-boundary 3b071c0d499d276509bc4f39e4fe9db873845cf8b4ed7a43c2acc067f957a16e mechanical: reads only the specific Git/dispatch override keys and `CHRONO_CHECK_SOURCE` via `var_os` without scanning or printing unrelated environment variables.
fn collect_targeted_ci_env() -> BTreeMap<String, String> {
    let mut env_map = BTreeMap::new();
    for key in OVERRIDES {
        if let Some(val) = std::env::var_os(key) {
            if !val.is_empty() {
                env_map.insert(key.to_owned(), "1".to_owned());
            }
        }
    }
    if let Some(src) = std::env::var_os("CHRONO_CHECK_SOURCE") {
        let mapped = src
            .into_string()
            .unwrap_or_else(|_| "<non-utf8>".to_owned());
        env_map.insert("CHRONO_CHECK_SOURCE".to_owned(), mapped);
    }
    env_map
}

// verus-boundary b370ea7d5a48ba09cf00e8fa20415f0b27d6f47b2689727783d452093c46633a mechanical: CLI entrypoint for `openchrono plan` and `openchrono check`, mapping `passed`/`planned` -> 0, `unverified` -> 3, and errors -> 1.
pub fn cli_main(action: &str, rest: &[String]) -> ExitCode {
    let machine = rest.iter().any(|a| a == "--json");
    let mut result = Map::new();
    result.insert("checks".to_owned(), Value::Array(Vec::new()));
    result.insert("schema".to_owned(), json!("openchrono-local-ci/v1"));
    result.insert("status".to_owned(), json!("failed"));

    let env_map = collect_targeted_ci_env();
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(_) => {
            result.insert(
                "error".to_owned(),
                json!("Cannot read the project or run its checks. Check the installation and local paths."),
            );
            present_summary(&result, machine);
            return ExitCode::from(1);
        }
    };

    let outcome: Result<bool, Stopped> = (|| {
        let (root, tracked) = resolve_checkout(&cwd, &env_map)?;
        let entry = resolve_authority(&root)?;
        if entry == Some(Authority::Driver) {
            if !tracked {
                return Err(Stopped(
                    "The native project verifier requires a Git checkout.".to_owned(),
                ));
            }
            verify_driver_passthrough_migration(&root, rest)?;
            match exec_native_driver(&root, action, rest)? {}
        }
        let Some(parsed) = parse_args(action, rest)? else {
            return Ok(true);
        };
        perform_local_ci(&mut result, &root, entry, tracked, &parsed, &cwd, &env_map)?;
        Ok(false)
    })();

    match outcome {
        Ok(true) => return ExitCode::SUCCESS,
        Ok(false) => {
            if interrupted_signal().is_some() {
                result.insert("status".to_owned(), json!("failed"));
                result.insert("error".to_owned(), json!("Interrupted. Rerun the checks."));
            }
        }
        Err(Stopped(msg)) => {
            let final_msg = if interrupted_signal().is_some() {
                "Interrupted. Rerun the checks.".to_owned()
            } else {
                msg
            };
            result.insert("error".to_owned(), json!(final_msg));
        }
    }

    present_summary(&result, machine);
    match result.get("status").and_then(Value::as_str) {
        Some("unverified") => ExitCode::from(3),
        Some("planned" | "passed") => ExitCode::SUCCESS,
        _ => ExitCode::from(1),
    }
}
