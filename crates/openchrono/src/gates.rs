//! Workspace boundary, `verus-boundary` control-flow, proof-control and unit-mutant CI gates.

use crate::json_strict::parse_json_strict;
use crate::process_runner::{install_signal_handlers, interrupted_signal, run_bounded_process};
use crate::rust_ast::{
    FunctionSpan, collect_proven_functions_and_boundary_presence, find_function_span_for_edit,
    inspect_boundary_functions_in_file, parse_verus_source,
};
use crate::verified_dag::{compute_topological_rank, evaluate_dependency_graph};
use crate::verified_mutants::{
    MutantRunOutcome, ProofControlOutcome, admit_baseline_mutant_run, classify_mutant_process,
    classify_proof_control_process, is_expected_test_name_match, is_mutant_killed,
    is_mutant_runner_admitted, is_proof_control_verified, pos_in_span,
};
use crate::verified_paths::{is_valid_relative_path, is_valid_safe_id, should_skip_workspace_dir};
use crate::verified_selection::{decide_boundary_flow_coverage, decide_gate_coverage};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

pub const CONFIG_SCHEMA: &str = "openchrono-backend-gates/v1";
pub const RESULT_SCHEMA: &str = "openchrono-backend-gates-result/v1";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendGatesConfig {
    pub schema: String,
    pub boundaries: Option<BoundariesConfig>,
    pub boundary_flow: Option<BoundaryFlowConfig>,
    pub proof_controls: Option<Vec<ProofControlConfig>>,
    pub unit_mutants: Option<Vec<UnitMutantConfig>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundariesConfig {
    pub manifest_path: Option<String>,
    pub manifest_paths: Option<Vec<String>>,
    pub packages: BTreeMap<String, PackageBoundaryRule>,
    #[serde(default)]
    pub external_checks: Vec<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageBoundaryRule {
    #[serde(default)]
    pub allowed_dependencies: Vec<String>,
    pub allowed_dev_dependencies: Option<Vec<String>>,
    pub allowed_external_dependencies: Option<Vec<String>>,
    pub allowed_external_dev_dependencies: Option<Vec<String>>,
    pub forbidden_external_dependencies: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundaryFlowConfig {
    pub sources: Vec<String>,
    pub scan_roots: Option<Vec<String>>,
    #[serde(default)]
    pub proven_functions: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofControlConfig {
    pub id: String,
    pub source: String,
    pub root: Option<String>,
    pub function: String,
    pub find: String,
    pub replace: String,
    pub expect_output: String,
    pub verus: Option<String>,
    pub timeout_seconds: Option<u64>,
    #[serde(default)]
    pub extra_args: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitMutantConfig {
    pub id: String,
    pub source: String,
    pub find: String,
    pub replace: String,
    pub test_argv: Vec<String>,
    pub expect_test: String,
    pub expect_failure_output: Option<String>,
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct GateSummary {
    pub action: String,
    pub results: Map<String, Value>,
    pub schema: &'static str,
    pub status: &'static str,
}

#[derive(Debug)]
struct ProcessResult {
    exit_code: Option<i32>,
    timed_out: bool,
    stdout: String,
    stderr: String,
}

// verus-boundary 089c5d6c992750e66127a249c9f9356dbe8e1ca1b0daba2e22d9f30d52405313 Validates project-relative paths via verified_paths::is_valid_relative_path and checks canonical filesystem containment under `root`.
pub fn resolve_inside(root: &Path, rel: &str, allow_dot: bool) -> Result<PathBuf, String> {
    if !is_valid_relative_path(rel, allow_dot) {
        return Err(format!("Invalid project-relative path: {rel:?}"));
    }
    let joined = if rel == "." {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    if let Ok(meta) = fs::symlink_metadata(&joined) {
        if meta.file_type().is_symlink() {
            return Err(format!("Symlink path is not allowed in gate inputs: {rel}"));
        }
    }
    if joined.exists() {
        let canonical = joined
            .canonicalize()
            .map_err(|e| format!("Cannot resolve path {rel}: {e}"))?;
        if !canonical.starts_with(root) {
            return Err(format!("Path escapes project root: {rel}"));
        }
    }
    Ok(joined)
}

// verus-boundary 3d92a4bbd03178ce907c46b8d0be399727bbc526849a66b1b02bfdbcf662f176 mechanical: validates non-empty command array and timeout before invoking `run_bounded_process` and decoding UTF-8 output.
fn run_bounded_command(
    argv: &[String],
    cwd: &Path,
    extra_env: &[(&str, &str)],
    timeout_secs: u64,
) -> Result<ProcessResult, String> {
    if argv.is_empty() || argv.iter().any(|a| a.trim().is_empty()) {
        return Err("Gate command must be a non-empty string argument array.".to_owned());
    }
    if timeout_secs == 0 {
        return Err("Gate timeout_seconds must be at least 1.".to_owned());
    }
    let mut env_vec = Vec::with_capacity(extra_env.len() + 3);
    env_vec.push(("NO_COLOR", "1"));
    env_vec.push(("CARGO_TERM_COLOR", "never"));
    env_vec.push(("CARGO_TERM_QUIET", "false"));
    env_vec.extend_from_slice(extra_env);
    let out = run_bounded_process(
        argv,
        Some(cwd),
        &env_vec,
        Duration::from_secs(timeout_secs),
        16 * 1024 * 1024,
        16 * 1024 * 1024,
    )?;
    Ok(ProcessResult {
        exit_code: out.exit_code,
        timed_out: out.timed_out,
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

// verus-boundary 2306413170739e5c37f94d5fb258b0d795a689c26f087e00482269ac377ee2dd mechanical: walks and dispatches a full workspace directory copy to copy_workspace_excluding with no extra in-tree exclusion path.
pub fn copy_workspace(root: &Path, dst: &Path) -> Result<(), String> {
    copy_workspace_excluding(root, dst, None)
}

// verus-boundary c07cb3636c84a47dfcb138532cb96117408ea1a7eefd4a9accdc620757151708 Walks workspace directories to copy regular files and workspace-internal relative symlinks into `dst` while aborting immediately on `SIGINT`/`SIGTERM`, excluding `dst` and `extra_exclude` (such as a `TMPDIR` container inside the workspace), and skipping directories flagged by verified_paths::should_skip_workspace_dir.
fn copy_workspace_excluding(
    root: &Path,
    dst: &Path,
    extra_exclude: Option<&Path>,
) -> Result<(), String> {
    if let Some(sig) = interrupted_signal() {
        return Err(format!("Interrupted by signal {sig}"));
    }
    fs::create_dir_all(dst).map_err(|e| format!("Failed creating {}: {e}", dst.display()))?;
    let canon_dst = dst.canonicalize().ok();
    let canon_extra = extra_exclude.and_then(|p| p.canonicalize().ok());
    let mut stack = vec![(root.to_path_buf(), PathBuf::new())];
    while let Some((src_dir, rel_dir)) = stack.pop() {
        if let Some(sig) = interrupted_signal() {
            return Err(format!("Interrupted by signal {sig}"));
        }
        let target_dir = dst.join(&rel_dir);
        fs::create_dir_all(&target_dir)
            .map_err(|e| format!("Failed creating {}: {e}", target_dir.display()))?;
        let rel_parent = rel_dir.to_string_lossy().replace('\\', "/");
        let entries = fs::read_dir(&src_dir)
            .map_err(|e| format!("Failed reading {}: {e}", src_dir.display()))?;
        for entry_res in entries {
            if let Some(sig) = interrupted_signal() {
                return Err(format!("Interrupted by signal {sig}"));
            }
            let entry = entry_res.map_err(|e| format!("Directory entry error: {e}"))?;
            let ft = entry
                .file_type()
                .map_err(|e| format!("File type error: {e}"))?;
            let entry_path = entry.path();
            let name = entry.file_name();
            if ft.is_symlink() {
                // A relative link that stays inside the workspace also works in the copy.
                let inside = matches!(
                    (entry_path.canonicalize(), root.canonicalize()),
                    (Ok(target), Ok(canon_root)) if target.starts_with(&canon_root)
                );
                if let Ok(link) = fs::read_link(&entry_path)
                    && inside
                    && link.is_relative()
                {
                    std::os::unix::fs::symlink(&link, target_dir.join(&name))
                        .map_err(|e| format!("Failed linking {}: {e}", entry_path.display()))?;
                }
                continue;
            }
            let name_str = name.to_string_lossy();
            if ft.is_dir() {
                if entry_path == dst || extra_exclude == Some(entry_path.as_path()) {
                    continue;
                }
                if let Ok(canon_entry) = entry_path.canonicalize() {
                    if canon_dst.as_ref() == Some(&canon_entry)
                        || canon_extra.as_ref() == Some(&canon_entry)
                    {
                        continue;
                    }
                }
                let has_cachedir_tag = entry_path.join("CACHEDIR.TAG").is_file();
                if should_skip_workspace_dir(&rel_parent, &name_str, has_cachedir_tag) {
                    continue;
                }
                stack.push((entry_path, rel_dir.join(&name)));
            } else if ft.is_file() {
                let dest_file = target_dir.join(&name);
                fs::copy(&entry_path, &dest_file)
                    .map_err(|e| format!("Failed copying {}: {e}", entry_path.display()))?;
            }
        }
    }
    if let Some(sig) = interrupted_signal() {
        return Err(format!("Interrupted by signal {sig}"));
    }
    Ok(())
}

// verus-boundary d6c8016baef9a1da99d340c1ddaecb51c47afb8a0585e470e18e210ecf416f71 mechanical: checks exact single-match replacement in a copied file and writes the mutated text.
fn apply_single_edit(
    file_path: &Path,
    find: &str,
    replace: &str,
    label: &str,
) -> Result<(), String> {
    if find.is_empty() || find == replace {
        return Err(format!("Invalid find/replace in {label}."));
    }
    let text = fs::read_to_string(file_path)
        .map_err(|e| format!("{label}: cannot read {}: {e}", file_path.display()))?;
    let count = text.matches(find).count();
    if count != 1 {
        let name = file_path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        return Err(format!(
            "{label}: expected 'find' snippet to match once in {name}, matched {count} times."
        ));
    }
    let updated = text.replacen(find, replace, 1);
    fs::write(file_path, updated)
        .map_err(|e| format!("{label}: cannot write {}: {e}", file_path.display()))
}

// verus-boundary c39f8c9579dbfb90cb36a5a6105187c10f67a7d2eb96375ab7246f28624cf9d8 Reads `cargo metadata --locked` (including `[patch]` and resolved workspace edges, falling back to checking both internal and external lists when offline resolution is unavailable), builds internal and external dependency check vectors, proves acyclicity and edge admission via verified_dag::compute_topological_rank and verified_dag::evaluate_dependency_graph, and runs configured external checks.
pub fn check_boundaries(root: &Path, section: &BoundariesConfig) -> Result<Value, String> {
    if section.packages.is_empty() {
        return Err("'boundaries.packages' must declare workspace crates.".to_owned());
    }
    let manifests: Vec<String> = match (&section.manifest_paths, &section.manifest_path) {
        (Some(list), None) if !list.is_empty() => list.clone(),
        (None, Some(single)) => vec![single.clone()],
        (None, None) => vec!["Cargo.toml".to_owned()],
        (Some(_), Some(_)) => {
            return Err("Specify either 'manifest_path' or 'manifest_paths', not both.".to_owned());
        }
        (Some(_), None) => {
            return Err("'boundaries.manifest_paths' must be non-empty.".to_owned());
        }
    };
    for m in &manifests {
        resolve_inside(root, m, false)?;
    }

    let pkg_names: Vec<String> = section.packages.keys().cloned().collect();
    let pkg_index: BTreeMap<String, usize> = pkg_names
        .iter()
        .enumerate()
        .map(|(idx, name)| (name.clone(), idx))
        .collect();

    let mut allowed_prod_edges: Vec<(usize, usize)> = Vec::new();
    let mut allow_prod_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut allow_dev_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for (name, rule) in &section.packages {
        let from_idx = pkg_index[name];
        let mut prod_set = BTreeSet::new();
        for dep in &rule.allowed_dependencies {
            if dep == name {
                return Err(format!(
                    "Invalid self-dependency in allowed_dependencies for {name:?}."
                ));
            }
            let Some(&to_idx) = pkg_index.get(dep) else {
                return Err(format!(
                    "Package {name:?} allows unknown internal package {dep:?}."
                ));
            };
            allowed_prod_edges.push((from_idx, to_idx));
            prod_set.insert(dep.clone());
        }
        let mut dev_set = prod_set.clone();
        if let Some(dev_deps) = &rule.allowed_dev_dependencies {
            for dep in dev_deps {
                if dep == name {
                    return Err(format!(
                        "Invalid self-dependency in allowed_dev_dependencies for {name:?}."
                    ));
                }
                if !pkg_index.contains_key(dep) {
                    return Err(format!(
                        "Package {name:?} allows unknown internal dev package {dep:?}."
                    ));
                }
                dev_set.insert(dep.clone());
            }
        }
        allow_prod_map.insert(name.clone(), prod_set);
        allow_dev_map.insert(name.clone(), dev_set);
    }

    let Some(rank) = compute_topological_rank(pkg_names.len(), &allowed_prod_edges) else {
        return Err("Cyclic allowed_dependencies in boundaries config.".to_owned());
    };

    let mut workspace_pkgs: BTreeMap<String, Value> = BTreeMap::new();
    let mut manifest_canon_to_name: BTreeMap<PathBuf, String> = BTreeMap::new();
    let mut pkg_offline_resolve_err: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut offline_metadata_warnings: Vec<String> = Vec::new();
    let mut resolved_metas: Vec<Value> = Vec::new();
    for manifest_rel in &manifests {
        let proc_res = run_bounded_command(
            &[
                "cargo".to_owned(),
                "metadata".to_owned(),
                "--no-deps".to_owned(),
                "--format-version".to_owned(),
                "1".to_owned(),
                "--locked".to_owned(),
                "--manifest-path".to_owned(),
                manifest_rel.clone(),
            ],
            root,
            &[],
            180,
        )?;
        if proc_res.timed_out || proc_res.exit_code != Some(0) {
            return Err(format!(
                "cargo metadata failed for {manifest_rel}: {}",
                proc_res.stderr.trim()
            ));
        }
        let meta: Value = serde_json::from_str(&proc_res.stdout)
            .map_err(|e| format!("Invalid cargo metadata JSON for {manifest_rel}: {e}"))?;
        let member_ids: BTreeSet<String> = meta
            .get("workspace_members")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("Missing workspace_members in {manifest_rel}"))?
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        let packages = meta
            .get("packages")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("Missing packages in {manifest_rel}"))?;
        let mut this_manifest_pkgs: Vec<String> = Vec::new();
        for pkg in packages {
            let Some(id) = pkg.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !member_ids.contains(id) {
                continue;
            }
            let name = pkg
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("Package missing name in {manifest_rel}"))?
                .to_owned();
            let pkg_manifest_str = pkg
                .get("manifest_path")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("Package {name} missing manifest_path in {manifest_rel}"))?;
            let pkg_manifest_canon = Path::new(pkg_manifest_str)
                .canonicalize()
                .map_err(|e| format!("Cannot resolve package manifest {pkg_manifest_str}: {e}"))?;
            if workspace_pkgs.contains_key(&name) {
                return Err(format!(
                    "Duplicate workspace package name {name:?} across boundaries manifests."
                ));
            }
            this_manifest_pkgs.push(name.clone());
            manifest_canon_to_name.insert(pkg_manifest_canon, name.clone());
            workspace_pkgs.insert(name, pkg.clone());
        }

        // Query the resolved dependency graph offline so `[patch]` redirections to workspace
        // crates and same-named external packages are classified from Cargo's own graph; if
        // offline resolution fails (e.g. an empty `CARGO_HOME`), record the diagnostic and
        // require ambiguous workspace-named dependencies to pass both internal and external lists.
        let offline_err = match run_bounded_command(
            &[
                "cargo".to_owned(),
                "metadata".to_owned(),
                "--format-version".to_owned(),
                "1".to_owned(),
                "--locked".to_owned(),
                "--offline".to_owned(),
                "--manifest-path".to_owned(),
                manifest_rel.clone(),
            ],
            root,
            &[],
            180,
        ) {
            Ok(full_res) if !full_res.timed_out && full_res.exit_code == Some(0) => {
                match serde_json::from_str::<Value>(&full_res.stdout) {
                    Ok(full_meta) if full_meta.get("resolve").is_some_and(Value::is_object) => {
                        resolved_metas.push(full_meta);
                        None
                    }
                    Ok(_) => Some("missing resolve object in cargo metadata output".to_owned()),
                    Err(e) => Some(format!("invalid JSON: {e}")),
                }
            }
            Ok(full_res) if full_res.timed_out => {
                Some("cargo metadata --offline timed out".to_owned())
            }
            Ok(full_res) => {
                let first_line = full_res
                    .stderr
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("non-zero exit");
                Some(first_line.to_owned())
            }
            Err(e) => Some(e),
        };
        if let Some(ref msg) = offline_err {
            offline_metadata_warnings.push(format!("{manifest_rel}: {msg}"));
        }
        for pname in this_manifest_pkgs {
            pkg_offline_resolve_err.insert(pname, offline_err.clone());
        }
    }

    let mut resolved_internal_edges: BTreeSet<(String, String)> = BTreeSet::new();
    let mut resolved_external_edges: BTreeSet<(String, String)> = BTreeSet::new();
    for full_meta in &resolved_metas {
        let mut id_to_internal_name: BTreeMap<&str, &str> = BTreeMap::new();
        let mut id_to_external_name: BTreeMap<&str, &str> = BTreeMap::new();
        if let Some(pkgs) = full_meta.get("packages").and_then(Value::as_array) {
            for p in pkgs {
                if let (Some(pid), Some(pname), Some(mpath)) = (
                    p.get("id").and_then(Value::as_str),
                    p.get("name").and_then(Value::as_str),
                    p.get("manifest_path").and_then(Value::as_str),
                ) {
                    let matched_internal = Path::new(mpath)
                        .canonicalize()
                        .ok()
                        .and_then(|canon| manifest_canon_to_name.get(&canon));
                    if let Some(internal_name) = matched_internal {
                        id_to_internal_name.insert(pid, internal_name.as_str());
                    } else {
                        id_to_external_name.insert(pid, pname);
                    }
                }
            }
        }
        if let Some(nodes) = full_meta
            .get("resolve")
            .and_then(|r| r.get("nodes"))
            .and_then(Value::as_array)
        {
            for node in nodes {
                let Some(from_id) = node.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let Some(&from_name) = id_to_internal_name.get(from_id) else {
                    continue;
                };
                if let Some(deps) = node.get("deps").and_then(Value::as_array) {
                    for d in deps {
                        if let Some(to_id) = d.get("pkg").and_then(Value::as_str) {
                            if let Some(&to_name) = id_to_internal_name.get(to_id) {
                                resolved_internal_edges
                                    .insert((from_name.to_owned(), to_name.to_owned()));
                            } else if let Some(&ext_name) = id_to_external_name.get(to_id) {
                                resolved_external_edges
                                    .insert((from_name.to_owned(), ext_name.to_owned()));
                            }
                        }
                    }
                }
            }
        }
    }

    let declared_names: BTreeSet<String> = pkg_names.iter().cloned().collect();
    let discovered_names: BTreeSet<String> = workspace_pkgs.keys().cloned().collect();
    let undeclared: Vec<String> = discovered_names
        .difference(&declared_names)
        .cloned()
        .collect();
    let missing: Vec<String> = declared_names
        .difference(&discovered_names)
        .cloned()
        .collect();
    if !undeclared.is_empty() {
        return Err(format!(
            "Unregistered workspace crates in boundaries.packages: {undeclared:?}"
        ));
    }
    if !missing.is_empty() {
        return Err(format!(
            "Declared crates missing from Cargo workspace: {missing:?}"
        ));
    }

    let mut internal_checks: Vec<bool> = Vec::new();
    let mut external_checks_vec: Vec<(bool, bool)> = Vec::new();
    let mut violations: Vec<String> = Vec::new();

    for (name, pkg) in &workspace_pkgs {
        let rule = &section.packages[name];
        let ext_prod_allow: Option<BTreeSet<&str>> = rule
            .allowed_external_dependencies
            .as_ref()
            .map(|v| v.iter().map(String::as_str).collect());
        let ext_dev_allow: Option<BTreeSet<&str>> = match (
            &rule.allowed_external_dependencies,
            &rule.allowed_external_dev_dependencies,
        ) {
            (_, Some(dev_list)) => {
                let mut combined: BTreeSet<&str> = dev_list.iter().map(String::as_str).collect();
                if let Some(prod_list) = &rule.allowed_external_dependencies {
                    combined.extend(prod_list.iter().map(String::as_str));
                }
                Some(combined)
            }
            (Some(prod_list), None) => Some(prod_list.iter().map(String::as_str).collect()),
            (None, None) => None,
        };
        let ext_forbid: BTreeSet<&str> = rule
            .forbidden_external_dependencies
            .as_ref()
            .map(|v| v.iter().map(String::as_str).collect())
            .unwrap_or_default();

        let offline_err_opt = pkg_offline_resolve_err
            .get(name)
            .and_then(|opt| opt.as_deref());
        let deps = pkg
            .get("dependencies")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for dep in deps {
            let Some(target) = dep.get("name").and_then(Value::as_str) else {
                continue;
            };
            let is_dev = dep.get("kind").and_then(Value::as_str) == Some("dev");
            let dep_path_opt = dep.get("path").and_then(Value::as_str);
            let is_path_internal = dep.get("source").is_none_or(Value::is_null)
                && dep_path_opt
                    .and_then(|p| Path::new(p).join("Cargo.toml").canonicalize().ok())
                    .and_then(|canon| manifest_canon_to_name.get(&canon))
                    .is_some_and(|member_name| member_name == target);
            let in_res_int = resolved_internal_edges.contains(&(name.clone(), target.to_owned()));
            let in_res_ext = resolved_external_edges.contains(&(name.clone(), target.to_owned()));
            let (check_internal, check_external, unresolved_note) = if is_path_internal {
                (true, false, None)
            } else if dep_path_opt.is_some() || !workspace_pkgs.contains_key(target) {
                (false, true, None)
            } else if offline_err_opt.is_none() && (in_res_int || in_res_ext) {
                (in_res_int, in_res_ext, None)
            } else {
                (true, true, offline_err_opt)
            };

            if check_internal {
                let permitted = if is_dev {
                    allow_dev_map[name].contains(target)
                } else {
                    allow_prod_map[name].contains(target)
                };
                internal_checks.push(permitted);
                if !permitted {
                    let label = if is_dev {
                        "dev-dependency"
                    } else {
                        "dependency"
                    };
                    let suffix = match unresolved_note {
                        Some(note) => {
                            format!(
                                "; resolved graph unavailable via cargo metadata --offline: {note}"
                            )
                        }
                        None => String::new(),
                    };
                    violations.push(format!(
                        "{name} -> {target} (internal {label} is not in allowed_dependencies{suffix})"
                    ));
                }
            }
            if check_external {
                let allowed_by_list = if is_dev {
                    ext_dev_allow
                        .as_ref()
                        .is_none_or(|set| set.contains(target))
                } else {
                    ext_prod_allow
                        .as_ref()
                        .is_none_or(|set| set.contains(target))
                };
                let blocked_by_deny = ext_forbid.contains(target);
                external_checks_vec.push((allowed_by_list, blocked_by_deny));
                if !allowed_by_list || blocked_by_deny {
                    let label = if is_dev {
                        "external dev-dependency"
                    } else {
                        "external dependency"
                    };
                    let reason = if blocked_by_deny {
                        "is listed in forbidden_external_dependencies"
                    } else {
                        "is not in allowed_external_dependencies"
                    };
                    let suffix = match unresolved_note {
                        Some(note) => {
                            format!(
                                "; resolved graph unavailable via cargo metadata --offline: {note}"
                            )
                        }
                        None => String::new(),
                    };
                    violations.push(format!("{name} -> {target} ({label} {reason}{suffix})"));
                }
            }
        }
    }

    let graph_ok = evaluate_dependency_graph(
        pkg_names.len(),
        &allowed_prod_edges,
        &rank,
        &internal_checks,
        &external_checks_vec,
    );
    let coverage_ok = decide_gate_coverage(workspace_pkgs.len(), 0, violations.len());
    if !graph_ok || !coverage_ok {
        return Err(format!(
            "Crate boundary violations:\n  {}",
            violations.join("\n  ")
        ));
    }

    for cmd in &section.external_checks {
        let res = run_bounded_command(cmd, root, &[], 300)?;
        if res.timed_out || res.exit_code != Some(0) {
            return Err(format!(
                "External boundary check failed ({}): {}",
                cmd.join(" "),
                res.stderr.trim()
            ));
        }
    }

    Ok(json!({
        "packages": workspace_pkgs.len(),
        "internal_edges_checked": internal_checks.len(),
        "external_edges_checked": external_checks_vec.len(),
        "external_checks": section.external_checks.len(),
        "offline_metadata_warnings": offline_metadata_warnings,
    }))
}

// verus-boundary 493139706cbcdf77c4f3a3f15020f00a7df74afc2e9080c12cd119c925ef3e30 Walks scan directories to collect workspace `.rs` files while delegating directory skip decisions (including Cargo `CACHEDIR.TAG` checks) to verified_paths::should_skip_workspace_dir.
fn collect_rust_files_under(
    root: &Path,
    scan_roots: &[String],
) -> Result<BTreeSet<String>, String> {
    let mut files = BTreeSet::new();
    for scan_rel in scan_roots {
        let start_dir = resolve_inside(root, scan_rel, true)?;
        if !start_dir.exists() {
            return Err(format!("Missing boundary_flow scan root: {scan_rel}"));
        }
        if start_dir.is_file() {
            if scan_rel.ends_with(".rs") {
                files.insert(scan_rel.clone());
            }
            continue;
        }
        let mut stack = vec![start_dir];
        while let Some(dir) = stack.pop() {
            let rel_parent = dir
                .strip_prefix(root)
                .map_err(|e| format!("Path prefix error: {e}"))?
                .to_string_lossy()
                .replace('\\', "/");
            let entries =
                fs::read_dir(&dir).map_err(|e| format!("Failed reading {}: {e}", dir.display()))?;
            for entry_res in entries {
                let entry = entry_res.map_err(|e| format!("Directory entry error: {e}"))?;
                let ft = entry
                    .file_type()
                    .map_err(|e| format!("File type error: {e}"))?;
                if ft.is_symlink() {
                    continue;
                }
                let path = entry.path();
                let rel = path
                    .strip_prefix(root)
                    .map_err(|e| format!("Path prefix error: {e}"))?;
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if ft.is_dir() {
                    let has_cachedir_tag = path.join("CACHEDIR.TAG").is_file();
                    if should_skip_workspace_dir(&rel_parent, &name_str, has_cachedir_tag) {
                        continue;
                    }
                    stack.push(path);
                } else if ft.is_file() && name_str.ends_with(".rs") {
                    files.insert(rel_str);
                }
            }
        }
    }
    Ok(files)
}

// verus-boundary d0f259796802d1c8f84f83183c13c5aa70aff1aed01afd82bbff562dcd9256b4 Scans all workspace `.rs` syntax trees for proven functions and unlisted `// verus-boundary` markers, inspects configured boundary sources, records `mechanical_only_functions`, and adjudicates non-empty scan and function coverage via verified_selection::decide_boundary_flow_coverage.
pub fn check_boundary_flow(root: &Path, section: &BoundaryFlowConfig) -> Result<Value, String> {
    if section.sources.is_empty() {
        return Err("'boundary_flow.sources' must list Rust production files.".to_owned());
    }
    let mut listed_set = BTreeSet::new();
    for rel in &section.sources {
        let path = resolve_inside(root, rel, false)?;
        if !path.is_file() {
            return Err(format!(
                "Missing Rust source in boundary_flow.sources: {rel}"
            ));
        }
        listed_set.insert(rel.clone());
    }

    let scan_roots = match &section.scan_roots {
        Some(list) if list.is_empty() => {
            return Err("'boundary_flow.scan_roots' must be a non-empty list.".to_owned());
        }
        Some(list) => list.clone(),
        None => vec![".".to_owned()],
    };
    let all_rs_files = collect_rust_files_under(root, &scan_roots)?;

    let mut known_proven_fns: BTreeSet<String> = section.proven_functions.iter().cloned().collect();
    let mut unlisted_with_boundary: Vec<String> = Vec::new();

    for rel in &all_rs_files {
        let full = resolve_inside(root, rel, false)?;
        let content =
            fs::read_to_string(&full).map_err(|e| format!("Cannot read Rust source {rel}: {e}"))?;
        let tree = parse_verus_source(&content, rel)?;
        let has_boundary = collect_proven_functions_and_boundary_presence(
            &content,
            tree.root_node(),
            &mut known_proven_fns,
        );
        if has_boundary && !listed_set.contains(rel) {
            unlisted_with_boundary.push(rel.clone());
        }
    }

    let mut inspected_functions = 0usize;
    let mut violations: Vec<String> = Vec::new();
    let mut mechanical_only_functions: Vec<String> = Vec::new();

    for rel in &section.sources {
        let full = resolve_inside(root, rel, false)?;
        let content =
            fs::read_to_string(&full).map_err(|e| format!("Cannot read Rust source {rel}: {e}"))?;
        let tree = parse_verus_source(&content, rel)?;
        collect_proven_functions_and_boundary_presence(
            &content,
            tree.root_node(),
            &mut known_proven_fns,
        );
        let reports =
            inspect_boundary_functions_in_file(rel, &content, tree.root_node(), &known_proven_fns)?;
        for rep in reports {
            inspected_functions += 1;
            if rep.mechanical_only {
                mechanical_only_functions.push(format!("{rel}::{}", rep.fn_name));
            }
            if !rep.accepted {
                for uncalled in &rep.uncalled_proven_fns {
                    violations.push(format!(
                        "{rel}:{}: boundary function '{}' names Verus-proved function '{}' in its reason, but does not call '{}' in its body",
                        rep.marker_line, rep.fn_name, uncalled, uncalled
                    ));
                }
                if rep.uncalled_proven_fns.is_empty() {
                    let detail = rep.reason_defect.as_deref().unwrap_or(
                        "reason must explain the mechanical step and either name a called Verus-proved decision function or start with 'mechanical:'",
                    );
                    if rep.returns_bool && rep.control_flow.is_empty() {
                        violations.push(format!(
                            "{rel}:{}: boundary function '{}' returns 'bool' (making a decision), but {detail}",
                            rep.marker_line, rep.fn_name
                        ));
                    }
                    for hit in &rep.control_flow {
                        violations.push(format!(
                            "{rel}:{}: boundary function '{}' contains '{}', but {detail}",
                            hit.line, rep.fn_name, hit.label
                        ));
                    }
                }
            }
        }
    }

    if !decide_boundary_flow_coverage(
        all_rs_files.len(),
        inspected_functions,
        unlisted_with_boundary.len(),
        violations.len(),
    ) {
        if all_rs_files.is_empty() {
            return Err(
                "boundary-flow scanned 0 workspace Rust files under boundary_flow.scan_roots."
                    .to_owned(),
            );
        }
        if !unlisted_with_boundary.is_empty() {
            return Err(format!(
                "Unlisted Rust files contain // verus-boundary functions (add to boundary_flow.sources): {unlisted_with_boundary:?}"
            ));
        }
        if inspected_functions == 0 {
            return Err(
                "boundary-flow checked 0 // verus-boundary functions (empty selection).".to_owned(),
            );
        }
        return Err(format!(
            "verus-boundary control-flow violations:\n  {}",
            violations.join("\n  ")
        ));
    }

    Ok(json!({
        "sources": section.sources.len(),
        "workspace_files_scanned": all_rs_files.len(),
        "boundary_functions_checked": inspected_functions,
        "mechanical_only_functions": mechanical_only_functions,
    }))
}

// verus-boundary 2a610996ab79b748b6e1621e2c69099551e9c34cefb02a37d9c37e23234a17c7 mechanical: parses Verus JSON or text output to check whether verification ran and reported one or more errors.
fn parse_verus_verification_failed(stdout: &str, stderr: &str) -> bool {
    for chunk in [stdout, stderr] {
        if let (Some(start), Some(end)) = (chunk.find('{'), chunk.rfind('}')) {
            if end > start {
                if let Ok(val) = serde_json::from_str::<Value>(&chunk[start..=end]) {
                    if let Some(errors) = val
                        .get("verification-results")
                        .and_then(|r| r.get("errors"))
                        .and_then(Value::as_u64)
                    {
                        return errors > 0;
                    }
                }
            }
        }
    }
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    combined.contains("verification results::")
        && !combined.contains("0 errors")
        && combined.contains("error")
}

// verus-boundary c25e20deed1c8aff073d01baf1c295ae33623da90b252322713c5c81d0e96d98 mechanical: normalizes and checks a Verus diagnostic file path and `source_rel` relative to `work_dir` so relative parent traversals (`proofs/../src/policy.rs`) match while suffix collisions (`nested/p.rs` vs `p.rs`) are rejected.
fn diagnostic_file_matches_source(work_dir: &Path, raw_file: &str, source_rel: &str) -> bool {
    let resolve = |file: &str| work_dir.join(file).canonicalize();
    matches!((resolve(raw_file.trim()), resolve(source_rel)), (Ok(a), Ok(b)) if a == b)
}

// verus-boundary 8b2a4b56be86c85b7a3f6178a12737623017f2c8d2e84c3f93beae5a5b4e6402 mechanical: extracts non-source diagnostic message lines (error headers, `= note`/`= help` lines, and caret underline labels) from a single Verus error block, excluding quoted source code lines.
fn extract_diagnostic_message_text(block: &[&str]) -> String {
    let mut msg_lines: Vec<&str> = Vec::new();
    for &raw_line in block {
        let trimmed = raw_line.trim_start();
        if trimmed.starts_with("-->") || trimmed.starts_with(":::") {
            continue;
        }
        if let Some(pipe_idx) = raw_line.find('|') {
            let gutter = raw_line[..pipe_idx].trim();
            let after_pipe = raw_line[pipe_idx + 1..].trim_start();
            if !gutter.is_empty() && gutter.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                // Numbered quoted source line (`12 | assert(2 == 1); // ...`) — exclude!
                continue;
            }
            if gutter.is_empty() {
                if after_pipe.is_empty() {
                    continue;
                }
                if after_pipe.starts_with('^') || after_pipe.starts_with('-') {
                    let label = after_pipe
                        .trim_start_matches(|c: char| c == '^' || c == '-' || c.is_whitespace());
                    if !label.is_empty() {
                        msg_lines.push(label);
                    }
                } else if let Some(eq_note) = after_pipe.strip_prefix('=') {
                    msg_lines.push(eq_note.trim());
                }
                // Any other `<spaces> | ...` line is a multi-line quoted source continuation — exclude!
                continue;
            }
        }
        msg_lines.push(trimmed);
    }
    msg_lines.join("\n")
}

// verus-boundary 7a367e80c7bf7bae8aea30df5dc53a18fb96f5b51c2ac954382536694b56a88f Splits Verus diagnostic output into individual error blocks and checks via verified_mutants::pos_in_span whether a single error block matches the exact `source_rel` file, hits the target function's `(start_line, start_col, end_line, end_col)` span, and contains `expect_output` in its diagnostic message text (excluding quoted source comments).
fn inspect_verus_target_errors(
    work_dir: &Path,
    source_rel: &str,
    fn_name: &str,
    span: Option<FunctionSpan>,
    expect_output: &str,
    stdout: &str,
    stderr: &str,
) -> (bool, bool) {
    let mut error_blocks: Vec<Vec<&str>> = Vec::new();
    let mut current_error: Option<Vec<&str>> = None;
    let mut saw_any_arrow_span = false;

    for raw_line in stderr.lines().chain(stdout.lines()) {
        let trimmed_start = raw_line.trim_start();
        if let Some(loc) = trimmed_start.strip_prefix("-->") {
            let parts: Vec<&str> = loc.trim().rsplitn(3, ':').collect();
            if parts.len() == 3
                && parts[0].parse::<usize>().is_ok()
                && parts[1].parse::<usize>().is_ok()
            {
                saw_any_arrow_span = true;
            }
        }
        let is_unindented = raw_line.len() == trimmed_start.len();
        if is_unindented {
            if (raw_line.starts_with("error:") || raw_line.starts_with("error["))
                && !raw_line.starts_with("error: aborting due to")
                && !raw_line.starts_with("error: could not compile")
            {
                if let Some(prev) = current_error.take() {
                    error_blocks.push(prev);
                }
                current_error = Some(vec![raw_line]);
                continue;
            } else if raw_line.starts_with("warning:")
                || raw_line.starts_with("warning[")
                || raw_line.starts_with("error: aborting due to")
                || raw_line.starts_with("error: could not compile")
                || raw_line.starts_with("verification results::")
                || raw_line.starts_with('{')
            {
                if let Some(prev) = current_error.take() {
                    error_blocks.push(prev);
                }
                continue;
            }
        }
        if let Some(block) = current_error.as_mut() {
            block.push(raw_line);
        }
    }
    if let Some(prev) = current_error.take() {
        error_blocks.push(prev);
    }

    let mut hit_target = false;
    let mut matched_expect = false;
    for block in &error_blocks {
        let diag_messages = extract_diagnostic_message_text(block);
        let block_hits = if saw_any_arrow_span {
            block.iter().any(|raw_line| {
                let Some(loc) = raw_line.trim_start().strip_prefix("-->") else {
                    return false;
                };
                let parts: Vec<&str> = loc.trim().rsplitn(3, ':').collect();
                if parts.len() != 3 {
                    return false;
                }
                let Ok(col_no) = parts[0].parse::<usize>() else {
                    return false;
                };
                let Ok(line_no) = parts[1].parse::<usize>() else {
                    return false;
                };
                if !diagnostic_file_matches_source(work_dir, parts[2], source_rel) {
                    return false;
                }
                span.is_some_and(|s| {
                    pos_in_span(
                        line_no,
                        col_no,
                        s.start_line,
                        s.start_col,
                        s.end_line,
                        s.end_col,
                    )
                })
            })
        } else {
            diag_messages.contains(fn_name)
        };
        if block_hits {
            hit_target = true;
            if diag_messages.contains(expect_output) {
                matched_expect = true;
            }
        }
    }
    (hit_target, matched_expect)
}

// verus-boundary 8fa8152abeddd6fab3353d7b663adc2f01bde90f5104d19714d7bb9e856292de Validates control IDs via verified_paths::is_valid_safe_id, mutates disposable workspace copies, attributes Verus failures to the target function span via verified_mutants::classify_proof_control_process, and verifies non-vacuous postconditions via verified_mutants::is_proof_control_verified.
pub fn check_proof_controls(root: &Path, controls: &[ProofControlConfig]) -> Result<Value, String> {
    if controls.is_empty() {
        return Err("'proof_controls' must be a non-empty list.".to_owned());
    }
    let mut seen_ids = BTreeSet::new();
    let tmp = tempfile::Builder::new()
        .prefix("openchrono-proof-controls-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|e| format!("Failed creating temporary directory: {e}"))?;

    for item in controls {
        if !is_valid_safe_id(&item.id) || !seen_ids.insert(item.id.clone()) {
            return Err(format!(
                "Invalid or duplicate proof control id: {:?}",
                item.id
            ));
        }
        let has_expected = !item.expect_output.trim().is_empty();
        let has_target_fn = is_valid_safe_id(&item.function) && !item.function.contains('-');
        if !has_expected {
            return Err(format!(
                "Proof control {:?} must declare a non-empty 'expect_output'.",
                item.id
            ));
        }
        if !has_target_fn {
            return Err(format!(
                "Proof control {:?} must declare a valid Rust 'function' identifier.",
                item.id
            ));
        }

        let orig_source_path = resolve_inside(root, &item.source, false)?;
        if !orig_source_path.is_file() {
            return Err(format!(
                "Missing proof control source {:?} in {:?}.",
                item.source, item.id
            ));
        }
        let proof_root_rel = item.root.as_deref().unwrap_or(&item.source);
        let orig_proof_root = resolve_inside(root, proof_root_rel, false)?;
        if !orig_proof_root.is_file() {
            return Err(format!(
                "Missing proof control root {:?} in {:?}.",
                proof_root_rel, item.id
            ));
        }
        let orig_text = fs::read_to_string(&orig_source_path)
            .map_err(|e| format!("Cannot read {}: {e}", item.source))?;
        parse_verus_source(&orig_text, &item.source)?;
        let orig_edit_range = orig_text
            .find(&item.find)
            .map(|pos| (pos, pos + item.find.len()));
        if find_function_span_for_edit(&orig_text, &item.function, orig_edit_range).is_none() {
            return Err(format!(
                "Proof control {:?}: target function {:?} not found in {}.",
                item.id, item.function, item.source
            ));
        }

        let work = tmp.path().join(&item.id);
        copy_workspace_excluding(root, &work, Some(tmp.path()))?;
        let mutated_source_path = work.join(&item.source);
        apply_single_edit(
            &mutated_source_path,
            &item.find,
            &item.replace,
            &format!("proof control {:?}", item.id),
        )?;
        let mutated_text = fs::read_to_string(&mutated_source_path).unwrap_or_default();
        let mutated_edit_range = orig_edit_range.map(|(pos, _)| (pos, pos + item.replace.len()));
        let mutated_span =
            find_function_span_for_edit(&mutated_text, &item.function, mutated_edit_range);

        let verus_bin = item
            .verus
            .clone()
            .or_else(|| std::env::var("VERUS").ok())
            .unwrap_or_else(|| "verus".to_owned());
        let out_lib = work.join(".proof-control.rlib");
        let mut argv = vec![
            verus_bin,
            "--crate-type=lib".to_owned(),
            "--no-cheating".to_owned(),
            "--no-external-by-default".to_owned(),
            "--output-json".to_owned(),
        ];
        argv.extend(item.extra_args.iter().cloned());
        argv.push(proof_root_rel.to_owned());
        argv.push("-o".to_owned());
        argv.push(out_lib.to_string_lossy().into_owned());

        let timeout_secs = item.timeout_seconds.unwrap_or(600);
        let res = run_bounded_command(&argv, &work, &[], timeout_secs)?;
        let verus_failed = parse_verus_verification_failed(&res.stdout, &res.stderr);
        let (hit_target, matched_expect) = inspect_verus_target_errors(
            &work,
            &item.source,
            &item.function,
            mutated_span,
            &item.expect_output,
            &res.stdout,
            &res.stderr,
        );
        let outcome = classify_proof_control_process(
            res.timed_out,
            res.exit_code == Some(0),
            verus_failed,
            hit_target,
        );

        if !is_proof_control_verified(has_expected, has_target_fn, outcome, matched_expect) {
            return Err(match outcome {
                ProofControlOutcome::PassedVacuously => format!(
                    "Proof control {:?} PASSED on mutated code ({}): contract is vacuous or too weak.",
                    item.id, item.source
                ),
                ProofControlOutcome::TimedOut => {
                    format!("Proof control {:?} timed out.", item.id)
                }
                ProofControlOutcome::CompileOrSyntaxError => format!(
                    "Proof control {:?} failed compilation/invocation before Verus verification:\n{}",
                    item.id,
                    res.stderr.trim()
                ),
                ProofControlOutcome::UnrelatedVerificationFailed => format!(
                    "Proof control {:?} failed outside target function {:?} in {}.",
                    item.id, item.function, item.source
                ),
                ProofControlOutcome::TargetVerificationFailed => format!(
                    "Proof control {:?} did not produce expected diagnostic {:?}.",
                    item.id, item.expect_output
                ),
            });
        }
    }

    if !decide_gate_coverage(controls.len(), 0, 0) {
        return Err("No proof controls verified.".to_owned());
    }
    Ok(json!({ "controls_verified": controls.len() }))
}

// verus-boundary b8dbe62b3df7e3afae3196e192b2d5bc3a6f314fcc6a0c9c0a1432b0e086d305 Trims leading and trailing whitespace and delegates exact or final-segment test-name matching to verified_mutants::is_expected_test_name_match.
fn test_name_matches_expected(actual_name: &str, expect_test: &str) -> bool {
    is_expected_test_name_match(actual_name.trim(), expect_test.trim())
}

// verus-boundary a6ba908fbacaf42db489b8da2039f9408dea4ac28615341dd441a86a0a04e30d mechanical: scans a string for the byte offset of the first single `:` while skipping paired `::` Rust path separators.
fn first_single_colon_index(segment: &str) -> Option<usize> {
    let bytes = segment.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b':' {
            let mut run = 1usize;
            while idx + run < bytes.len() && bytes[idx + run] == b':' {
                run += 1;
            }
            if run == 2 {
                idx += 2;
                continue;
            }
            return Some(idx);
        }
        idx += 1;
    }
    None
}

// verus-boundary f51460483ca143e280d2a0699343a493d523326c4f912b3cca412a1dee2c9078 mechanical: scans a string for the byte offset immediately after its last single `:` while skipping paired `::` Rust path separators.
fn last_single_colon_end(segment: &str) -> Option<usize> {
    let bytes = segment.as_bytes();
    let mut idx = 0usize;
    let mut last_end: Option<usize> = None;
    while idx < bytes.len() {
        if bytes[idx] == b':' {
            let mut run = 1usize;
            while idx + run < bytes.len() && bytes[idx + run] == b':' {
                run += 1;
            }
            if run == 2 {
                idx += 2;
                continue;
            }
            last_end = Some(idx + run);
            idx += run;
            continue;
        }
        idx += 1;
    }
    last_end
}

// verus-boundary 7d34a0c334d0cde126616554086bd04c3cd8b912792ba683ba2f6b6eb9fa2083 mechanical: tokenizes a custom test-runner line slice into complete Unicode Rust path tokens (`alphanumeric`, `_`, and paired `::`), checking whether any token starts with a letter or `_` and whether any token matches `expect_test`.
fn part_has_ident_word_and_matches(part: &str, expect_test: &str) -> (bool, bool) {
    let bytes = part.as_bytes();
    let mut idx = 0usize;
    let mut tok_start: Option<usize> = None;
    let mut has_ident_word = false;
    let mut matched = false;
    while idx < bytes.len() {
        if bytes[idx] == b':' {
            if idx + 1 < bytes.len() && bytes[idx + 1] == b':' {
                if tok_start.is_none() {
                    tok_start = Some(idx);
                }
                idx += 2;
                continue;
            }
            if let Some(s) = tok_start.take() {
                let tok = part[s..idx].trim_matches(':');
                if !tok.is_empty() {
                    if tok
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_alphabetic() || c == '_')
                    {
                        has_ident_word = true;
                    }
                    if test_name_matches_expected(tok, expect_test) {
                        matched = true;
                    }
                }
            }
            idx += 1;
            continue;
        }
        let ch = part[idx..].chars().next().unwrap_or('\0');
        if ch.is_alphanumeric() || ch == '_' {
            if tok_start.is_none() {
                tok_start = Some(idx);
            }
        } else if let Some(s) = tok_start.take() {
            let tok = part[s..idx].trim_matches(':');
            if !tok.is_empty() {
                if tok
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphabetic() || c == '_')
                {
                    has_ident_word = true;
                }
                if test_name_matches_expected(tok, expect_test) {
                    matched = true;
                }
            }
        }
        idx += ch.len_utf8().max(1);
    }
    if let Some(s) = tok_start {
        let tok = part[s..].trim_matches(':');
        if !tok.is_empty() {
            if tok
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
            {
                has_ident_word = true;
            }
            if test_name_matches_expected(tok, expect_test) {
                matched = true;
            }
        }
    }
    (has_ident_word, matched)
}

// verus-boundary 1047691333d7c50c31a316060378cf1cea2a1a92a955673fe7874ea07802fae0 mechanical: scans a custom test-runner failure line for `pattern`, returns the full TAP `not ok` title comparison (matching raw or TAP-unescaped `#`/`\`) when the line is TAP, or computes the left and right single-`:` colon bounds around `pattern` and checks for a Rust path token matching `expect_test`.
fn custom_line_mentions_test_name(line: &str, pattern: &str, expect_test: &str) -> bool {
    let Some(pat_idx) = line.find(pattern) else {
        return false;
    };
    if let Some(title) = tap_failure_title(line) {
        // TAP writes `#` as `\#` and `\` as `\\`. The configuration may name either form.
        let plain = title.replace("\\#", "#").replace("\\\\", "\\");
        return [title, &plain].contains(&expect_test.trim());
    }
    let pat_end = pat_idx + pattern.len();
    let before_trimmed = line[..pat_idx].trim_end();
    let before_no_colon = if before_trimmed.ends_with(':') && !before_trimmed.ends_with("::") {
        &before_trimmed[..before_trimmed.len() - 1]
    } else {
        before_trimmed
    };
    let left_bound = last_single_colon_end(before_no_colon).unwrap_or(0);
    let (part1_has_ident, _) =
        part_has_ident_word_and_matches(&before_no_colon[left_bound..], expect_test);

    let after_raw = &line[pat_end..];
    let after_offset = if !part1_has_ident
        && first_single_colon_index(pattern).is_none()
        && after_raw.starts_with(':')
        && !after_raw.starts_with("::")
    {
        1
    } else {
        0
    };
    let after_start = &after_raw[after_offset..];
    let right_bound = match first_single_colon_index(after_start) {
        Some(end) => pat_end + after_offset + end,
        None => line.len(),
    };
    let (_, matched) = part_has_ident_word_and_matches(&line[left_bound..right_bound], expect_test);
    matched
}

// verus-boundary 7681011f159836fe7032efc373d3422e47b230460ecbcf70276808085660af22 mechanical: reads the complete test title of a TAP line `not ok [number] [- ]<title>[ # directive]`.
fn tap_failure_title(line: &str) -> Option<&str> {
    let rest = line.trim().strip_prefix("not ok ")?.trim_start();
    let rest = rest
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start();
    let rest = rest.strip_prefix("- ").unwrap_or(rest);
    Some(rest.split(" # ").next().unwrap_or(rest).trim())
}

#[derive(Default)]
struct ParsedCargoTestRun {
    compile_error: bool,
    runner_confirmed_failure: bool,
    passed_tests: BTreeSet<String>,
    failed_tests: BTreeSet<String>,
    timed_out_tests: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NextestAttemptOutcome {
    Pass,
    Fail,
    Timeout,
}

// verus-boundary 23619ecefeffd11955684e3cf68fd3bece436eb3e8d2e749050e81d38a5691f3 mechanical: strips trailing libtest ` - should panic` suffixes and trims whitespace from a parsed test name.
fn strip_should_panic_suffix(raw_name: &str) -> &str {
    let trimmed = raw_name.trim();
    trimmed
        .strip_suffix(" - should panic")
        .unwrap_or(trimmed)
        .trim()
}

// verus-boundary 2d1d5dc2baf71ad39c2ad75009ef7d85eb1a80a81efe9dba05ef3e669f26dee9 mechanical: checks whether a libtest test identifier is a single-token Rust test path or a rustdoc `<path> ... (line <digits>)` documentation test name.
fn is_valid_libtest_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    if !name.contains(' ') {
        return true;
    }
    if let Some((before_line, line_num_and_paren)) = name.rsplit_once(" (line ") {
        if let Some(digits) = line_num_and_paren.strip_suffix(')') {
            return !before_line.trim().is_empty()
                && !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit());
        }
    }
    false
}

// verus-boundary bd94a83d1d3d9cb17e6e6abb62f0459f0f4104edc04f722f516a5f2dc5ac4435 mechanical: extracts `(instance_key, test_name)` after `]` on a `cargo nextest` status or `START` line, stripping any optional parenthesized `( k/n)` or `(─────)` counter span before splitting tokens.
fn parse_nextest_instance_and_test(after_open_bracket: &str) -> Option<(String, String)> {
    let (_, rest) = after_open_bracket.split_once(']')?;
    let trimmed = rest.trim_start();
    let after_counter = if let Some(after_paren) = trimmed.strip_prefix('(') {
        let (_, tail) = after_paren.split_once(')')?;
        tail
    } else {
        trimmed
    };
    let name_parts: Vec<&str> = after_counter.split_whitespace().collect();
    if name_parts.len() < 2 {
        return None;
    }
    let test_name = (*name_parts.last()?).to_owned();
    Some((name_parts.join(" "), test_name))
}

// verus-boundary 643743f7ebe53f5a293b365dfead98714335fe0bd25c58ed45b142163368139f mechanical: parses `cargo nextest --no-capture` `START [` and `TRY <n> START [` headers and returns the running `instance_key`.
fn parse_nextest_start_line(raw_line: &str) -> Option<String> {
    let lead = raw_line.bytes().take_while(|&b| b == b' ').count();
    let trimmed = &raw_line[lead..];
    if (lead == 0 || lead == 7) && trimmed.starts_with("START [") {
        let (inst, _) = parse_nextest_instance_and_test(&trimmed["START [".len()..])?;
        return Some(inst);
    }
    if lead <= 3 {
        if let Some(after_try) = trimmed.strip_prefix("TRY ") {
            if let Some((num_str, rest)) = after_try.split_once(' ') {
                if !num_str.is_empty() && num_str.bytes().all(|b| b.is_ascii_digit()) {
                    if let Some(after_start) = rest.strip_prefix("START [") {
                        let (inst, _) = parse_nextest_instance_and_test(after_start)?;
                        return Some(inst);
                    }
                }
            }
        }
    }
    None
}

// verus-boundary 81eca84cc8b6c75d45218dfbe4e09d079bbb0049968d92ae5efacc93bfcf9ac8 mechanical: parses `cargo nextest` `PASS`, `LEAK`, `FAIL`, `FAIL + LEAK`, `LEAK-FAIL`, `TIMEOUT`, `TMT`, `ABORT`, `XFAIL`, `SIG*` (ignoring external `SIGTERM`/`SIGKILL`/`TERM`/`KILL` stops), `TRY <n> ...`, and `FLAKY <k>/<n>` status lines at valid indentation columns into `(NextestAttemptOutcome, is_try_or_flaky, instance_key, test_name)`.
fn parse_nextest_status_line(
    raw_line: &str,
) -> Option<(NextestAttemptOutcome, bool, String, String)> {
    let lead = raw_line.bytes().take_while(|&b| b == b' ').count();
    let trimmed = &raw_line[lead..];
    if lead == 0 || lead == 8 {
        if let Some(after) = trimmed.strip_prefix("PASS [") {
            let (inst, name) = parse_nextest_instance_and_test(after)?;
            return Some((NextestAttemptOutcome::Pass, false, inst, name));
        }
        if let Some(after) = trimmed.strip_prefix("LEAK [") {
            let (inst, name) = parse_nextest_instance_and_test(after)?;
            return Some((NextestAttemptOutcome::Pass, false, inst, name));
        }
        if let Some(after) = trimmed.strip_prefix("FAIL [") {
            let (inst, name) = parse_nextest_instance_and_test(after)?;
            return Some((NextestAttemptOutcome::Fail, false, inst, name));
        }
    }
    if lead == 0 || lead == 1 {
        if let Some(after) = trimmed.strip_prefix("FAIL + LEAK [") {
            let (inst, name) = parse_nextest_instance_and_test(after)?;
            return Some((NextestAttemptOutcome::Fail, false, inst, name));
        }
    }
    if lead == 0 || lead == 3 {
        if let Some(after) = trimmed.strip_prefix("LEAK-FAIL [") {
            let (inst, name) = parse_nextest_instance_and_test(after)?;
            return Some((NextestAttemptOutcome::Fail, false, inst, name));
        }
    }
    if lead == 0 || lead == 5 {
        if let Some(after) = trimmed.strip_prefix("TIMEOUT [") {
            let (inst, name) = parse_nextest_instance_and_test(after)?;
            return Some((NextestAttemptOutcome::Timeout, false, inst, name));
        }
    }
    if lead == 0 || lead == 7 {
        if let Some(after) = trimmed.strip_prefix("ABORT [") {
            let (inst, name) = parse_nextest_instance_and_test(after)?;
            return Some((NextestAttemptOutcome::Fail, false, inst, name));
        }
        if let Some(after) = trimmed.strip_prefix("XFAIL [") {
            let (inst, name) = parse_nextest_instance_and_test(after)?;
            return Some((NextestAttemptOutcome::Fail, false, inst, name));
        }
    }
    if let Some((status, after)) = trimmed.split_once(" [") {
        if status.starts_with("SIG")
            && status.len() >= 5
            && status.len() <= 9
            && status
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() && !b.is_ascii_lowercase())
            && (lead == 0 || (lead != 4 && lead + status.len() == 12))
        {
            // `SIGTERM` and `SIGKILL` stop a test from outside. They say nothing about its assertions.
            if matches!(status, "SIGTERM" | "SIGKILL") {
                return None;
            }
            let (inst, name) = parse_nextest_instance_and_test(after)?;
            return Some((NextestAttemptOutcome::Fail, false, inst, name));
        }
    }
    if lead <= 3 {
        if let Some(after_try) = trimmed.strip_prefix("TRY ") {
            if let Some((num_str, rest)) = after_try.split_once(' ') {
                if !num_str.is_empty() && num_str.bytes().all(|b| b.is_ascii_digit()) {
                    if let Some((label, after)) = rest.split_once(" [") {
                        if !label.is_empty()
                            && label.len() <= 11
                            && !matches!(label, "START" | "SLOW" | "TRMNTG" | "TERMINATING")
                            && !after.trim_start().starts_with('>')
                            && label.bytes().all(|b| {
                                b.is_ascii_uppercase()
                                    || b.is_ascii_digit()
                                    || b == b'+'
                                    || b == b'-'
                                    || b == b' '
                            })
                        {
                            if matches!(label, "SIGTERM" | "SIGKILL" | "TERM" | "KILL") {
                                return None;
                            }
                            let (inst, name) = parse_nextest_instance_and_test(after)?;
                            let outcome = if matches!(label, "PASS" | "LEAK" | "TMPASS") {
                                NextestAttemptOutcome::Pass
                            } else if matches!(label, "TIMEOUT" | "TMT" | "TMOUT")
                                || label.starts_with("TIMEOUT ")
                                || label.starts_with("TMT ")
                            {
                                NextestAttemptOutcome::Timeout
                            } else {
                                NextestAttemptOutcome::Fail
                            };
                            return Some((outcome, true, inst, name));
                        }
                    }
                }
            }
        }
        if let Some(after_flaky) = trimmed.strip_prefix("FLAKY ") {
            if let Some((ratio, after)) = after_flaky.split_once(" [") {
                if let Some((a, b)) = ratio.split_once('/') {
                    if !a.is_empty()
                        && !b.is_empty()
                        && a.bytes().all(|c| c.is_ascii_digit())
                        && b.bytes().all(|c| c.is_ascii_digit())
                    {
                        let (inst, name) = parse_nextest_instance_and_test(after)?;
                        return Some((NextestAttemptOutcome::Pass, true, inst, name));
                    }
                }
            }
        }
    }
    None
}

// verus-boundary 3bdc18fd3af93e001d12177a3b39c27d97ddf89dc46b8b18785316dc3407b999 mechanical: scans a single stdout or stderr stream from Cargo `libtest` (normal, `--quiet`, `--doc`, and `#[should_panic]`) or `cargo nextest` (indented status lines including `LEAK`, `TIMEOUT`, `TRY` retries, and `Summary`) while ignoring captured or `--no-capture` spoofed test output.
fn parse_cargo_test_stream(stream: &str, out: &mut ParsedCargoTestRun) {
    let mut in_failures_region = false;
    let mut in_captured_stdout = false;
    let mut in_nextest_capture = false;
    let mut active_nocapture_instance: Option<String> = None;
    let mut saw_nextest_summary = false;
    let mut pre_summary_nextest: BTreeMap<String, (NextestAttemptOutcome, String)> =
        BTreeMap::new();
    let mut post_summary_nextest_nonpass: BTreeMap<String, (NextestAttemptOutcome, String)> =
        BTreeMap::new();
    let mut pending_summary_failures: Vec<String> = Vec::new();

    for raw_line in stream.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let is_rule = raw_line.chars().all(|c| c == '─' || c == '-');
        let is_summary_header =
            raw_line.starts_with("     Summary [") || raw_line.starts_with("Summary [");
        if is_summary_header {
            in_nextest_capture = false;
            active_nocapture_instance = None;
            saw_nextest_summary = true;
            continue;
        }

        if in_nextest_capture {
            let exits_capture = is_rule
                || !raw_line.starts_with("    ")
                || raw_line.starts_with("  Cancelling ")
                || raw_line.starts_with("  Canceling ")
                || parse_nextest_start_line(raw_line).is_some()
                || parse_nextest_status_line(raw_line).is_some_and(|(outcome, is_try, _, _)| {
                    is_try
                        || (outcome == NextestAttemptOutcome::Pass
                            && (raw_line.starts_with("        PASS [")
                                || raw_line.starts_with("        LEAK [")))
                });
            if exits_capture {
                in_nextest_capture = false;
            } else {
                continue;
            }
        }

        if !in_failures_region {
            if let Some(started_inst) = parse_nextest_start_line(raw_line) {
                active_nocapture_instance = Some(started_inst);
                continue;
            }
        }

        if !in_failures_region
            && active_nocapture_instance.is_none()
            && (raw_line.starts_with("  stdout ")
                || raw_line.starts_with("  stderr ")
                || raw_line.starts_with("  combined ")
                || trimmed.starts_with("--- STDOUT:")
                || trimmed.starts_with("--- STDERR:"))
        {
            in_nextest_capture = true;
            continue;
        }

        if !in_failures_region {
            if let Some((outcome, _is_try, inst_key, test_name)) =
                parse_nextest_status_line(raw_line)
            {
                if let Some(running) = &active_nocapture_instance {
                    if &inst_key != running {
                        continue;
                    }
                    active_nocapture_instance = None;
                }
                if saw_nextest_summary {
                    if outcome != NextestAttemptOutcome::Pass {
                        post_summary_nextest_nonpass.insert(inst_key, (outcome, test_name));
                    }
                } else {
                    pre_summary_nextest.insert(inst_key, (outcome, test_name));
                }
                continue;
            }
        }

        if active_nocapture_instance.is_some() {
            if is_rule
                || raw_line.starts_with("  Cancelling ")
                || raw_line.starts_with("  Canceling ")
            {
                active_nocapture_instance = None;
            }
            continue;
        }

        if trimmed == "failures:" && raw_line == "failures:" {
            in_failures_region = true;
            in_captured_stdout = false;
            pending_summary_failures.clear();
            continue;
        }

        if trimmed.starts_with("test result: ") && raw_line.starts_with("test result: ") {
            if trimmed.starts_with("test result: FAILED.") {
                out.runner_confirmed_failure = true;
                for name in pending_summary_failures.drain(..) {
                    out.failed_tests.insert(name);
                }
            } else {
                pending_summary_failures.clear();
            }
            in_failures_region = false;
            in_captured_stdout = false;
            continue;
        }

        if in_failures_region {
            if trimmed.starts_with("---- ") && trimmed.ends_with(" ----") {
                in_captured_stdout = true;
                pending_summary_failures.clear();
                continue;
            }
            if !in_captured_stdout && raw_line.starts_with("    ") && !raw_line.starts_with("     ")
            {
                let clean = strip_should_panic_suffix(trimmed);
                if is_valid_libtest_name(clean) {
                    pending_summary_failures.push(clean.to_owned());
                }
            }
            continue;
        }

        // Outside `failures:` (live `libtest` execution lines before `failures:`):
        if let Some(rest) = raw_line.strip_prefix("test ") {
            if let Some(name) = rest.strip_suffix(" ... ok") {
                let clean = strip_should_panic_suffix(name);
                if is_valid_libtest_name(clean) {
                    out.passed_tests.insert(clean.to_owned());
                }
            } else if let Some(name) = rest.strip_suffix(" ... FAILED") {
                let clean = strip_should_panic_suffix(name);
                if is_valid_libtest_name(clean) {
                    out.failed_tests.insert(clean.to_owned());
                }
            }
        } else if let Some(name) = raw_line.strip_suffix(" --- FAILED") {
            let clean = strip_should_panic_suffix(name);
            if is_valid_libtest_name(clean) {
                out.failed_tests.insert(clean.to_owned());
            }
        }
    }

    if saw_nextest_summary {
        for (inst_key, entry) in post_summary_nextest_nonpass {
            pre_summary_nextest.insert(inst_key, entry);
        }
    }
    for (_, (outcome, test_name)) in pre_summary_nextest {
        match outcome {
            NextestAttemptOutcome::Pass => {
                out.passed_tests.insert(test_name);
            }
            NextestAttemptOutcome::Timeout => {
                out.timed_out_tests.insert(test_name);
            }
            NextestAttemptOutcome::Fail => {
                out.runner_confirmed_failure = true;
                out.failed_tests.insert(test_name);
            }
        }
    }
}

// verus-boundary 546783fefaa66fa04facb25974458492ad37350bd330b0953005b417296c14dc mechanical: checks for Cargo compiler errors and parses stdout and stderr streams independently to extract exact passed and failed test names.
fn parse_cargo_test_run(stdout: &str, stderr: &str) -> ParsedCargoTestRun {
    let mut out = ParsedCargoTestRun::default();
    for raw in stderr.lines().chain(stdout.lines()) {
        if raw.starts_with("error: could not compile") || raw.starts_with("error: aborting due to")
        {
            out.compile_error = true;
            return out;
        }
    }
    parse_cargo_test_stream(stdout, &mut out);
    parse_cargo_test_stream(stderr, &mut out);
    out
}

// verus-boundary a68db9ee8a226670124ded6e145156c294a045202ca73a1d3685a2f46fcb3a8e mechanical: reads whether a word is a known value of `--color`, `--success-output` or `--failure-output`.
fn is_output_option_value(option: &str, value: &str) -> bool {
    if option == "--color" {
        matches!(value, "auto" | "always" | "never")
    } else {
        matches!(value, "immediate" | "immediate-final" | "final" | "never")
    }
}

// verus-boundary 9882c3663c9e030e970f1fa021dfba31f38ec1d07d927a07d014600dc7ccfed8 mechanical: normalizes Cargo test arguments so baseline `cargo test` runs strip `--quiet`/`-q` and `cargo nextest` runs normalize known `--color` and `--success-output` values to `never`, mutant `--failure-output` values to `never`, and known `--status-level` values below `pass` to `pass`.
fn normalize_cargo_mutant_argv(argv: &[String], for_baseline: bool) -> Vec<String> {
    let is_nextest = argv
        .iter()
        .skip(1)
        .take_while(|a| *a != "--")
        .any(|a| a == "nextest");
    if !is_nextest {
        if !for_baseline {
            return argv.to_vec();
        }
        let mut out = Vec::with_capacity(argv.len());
        let mut after_double_dash = false;
        for a in argv {
            if a == "--" {
                after_double_dash = true;
                out.push(a.clone());
            } else if !after_double_dash && (a == "--quiet" || a == "-q") {
                continue;
            } else {
                out.push(a.clone());
            }
        }
        return out;
    }

    let mut out = Vec::with_capacity(argv.len());
    let mut i = 0usize;
    let mut after_double_dash = false;
    while i < argv.len() {
        let a = &argv[i];
        if a == "--" {
            after_double_dash = true;
            out.push(a.clone());
            i += 1;
            continue;
        }
        if !after_double_dash {
            if a == "--color"
                || a == "--success-output"
                || (!for_baseline && a == "--failure-output")
            {
                out.push(a.clone());
                i += 1;
                // Leave a missing or unknown value to the runner, which explains the mistake.
                if argv.get(i).is_some_and(|v| is_output_option_value(a, v)) {
                    out.push("never".to_owned());
                    i += 1;
                }
                continue;
            }
            if a.strip_prefix("--color=")
                .is_some_and(|v| is_output_option_value("--color", v))
            {
                out.push("--color=never".to_owned());
                i += 1;
                continue;
            }
            if a.strip_prefix("--success-output=")
                .is_some_and(|v| is_output_option_value("--success-output", v))
            {
                out.push("--success-output=never".to_owned());
                i += 1;
                continue;
            }
            if !for_baseline
                && a.strip_prefix("--failure-output=")
                    .is_some_and(|v| is_output_option_value("--failure-output", v))
            {
                out.push("--failure-output=never".to_owned());
                i += 1;
                continue;
            }
            if a == "--status-level" {
                out.push(a.clone());
                i += 1;
                if let Some(val) = argv.get(i) {
                    if matches!(val.as_str(), "pass" | "skip" | "all") {
                        out.push(val.clone());
                        i += 1;
                    } else if matches!(val.as_str(), "none" | "fail" | "retry" | "slow" | "leak") {
                        out.push("pass".to_owned());
                        i += 1;
                    }
                }
                continue;
            }
            if let Some(val) = a.strip_prefix("--status-level=") {
                if matches!(val, "pass" | "skip" | "all") {
                    out.push(a.clone());
                    i += 1;
                    continue;
                } else if matches!(val, "none" | "fail" | "retry" | "slow" | "leak") {
                    out.push("--status-level=pass".to_owned());
                    i += 1;
                    continue;
                }
            }
        }
        out.push(a.clone());
        i += 1;
    }
    out
}

// verus-boundary 49e4e4fb6cc2c50f48c100360672ae5a5f6574637f7a1b9718e17e472b5a3d67 mechanical: checks whether an unmutated baseline test execution observed the named `expect_test` passing without timeouts or failures under Cargo/nextest (also reporting whether an exact test-name match existed) or completed cleanly for a custom test program.
fn inspect_baseline_named_test_passed(
    is_cargo_runner: bool,
    expect_test: &str,
    stdout: &str,
    stderr: &str,
) -> (bool, bool) {
    if is_cargo_runner {
        let parsed = parse_cargo_test_run(stdout, stderr);
        let trimmed_expect = expect_test.trim();
        let has_exact = parsed
            .passed_tests
            .iter()
            .any(|name| name.trim() == trimmed_expect);
        let passed = !parsed.compile_error
            && !parsed.runner_confirmed_failure
            && parsed.timed_out_tests.is_empty()
            && (has_exact
                || parsed
                    .passed_tests
                    .iter()
                    .any(|name| test_name_matches_expected(name, expect_test)));
        (passed, has_exact)
    } else {
        let ok = !stdout.lines().chain(stderr.lines()).any(|raw| {
            raw.starts_with("error: could not compile") || raw.starts_with("error: aborting due to")
        });
        (ok, false)
    }
}

// verus-boundary c27fbed3da8473c790b1dc42aaa208ed5eeda6ec5e0cc9f0dad902e5ab24d064 mechanical: inspects Cargo or custom test-runner output to reject compiler errors, detect whether the named `expect_test` timed out, and check whether the named `expect_test` failed assertions (comparing exact names when the clean run observed an exact match).
fn inspect_mutant_test_output(
    is_cargo_runner: bool,
    require_exact_name: bool,
    custom_failure_pattern: Option<&str>,
    expect_test: &str,
    stdout: &str,
    stderr: &str,
) -> (bool, bool, bool) {
    if is_cargo_runner {
        let parsed = parse_cargo_test_run(stdout, stderr);
        if parsed.compile_error {
            return (false, false, false);
        }
        let trimmed_expect = expect_test.trim();
        let matches_target = |name: &str| {
            if require_exact_name {
                name.trim() == trimmed_expect
            } else {
                test_name_matches_expected(name, expect_test)
            }
        };
        let named_timed_out = parsed
            .timed_out_tests
            .iter()
            .any(|name| matches_target(name));
        let named_failed = parsed.runner_confirmed_failure
            && parsed.failed_tests.iter().any(|name| matches_target(name));
        let runner_confirmed =
            parsed.runner_confirmed_failure || !parsed.timed_out_tests.is_empty();
        (named_timed_out, runner_confirmed, named_failed)
    } else if let Some(pattern) = custom_failure_pattern {
        let combined = format!("{stdout}\n{stderr}");
        if combined.contains("error: could not compile")
            || combined.contains("error: aborting due to")
        {
            return (false, false, false);
        }
        let runner_confirmed = combined.lines().any(|line| line.contains(pattern));
        let named_failed = runner_confirmed
            && combined.lines().any(|line| {
                line.contains(pattern) && custom_line_mentions_test_name(line, pattern, expect_test)
            });
        (false, runner_confirmed, named_failed)
    } else {
        (false, false, false)
    }
}

// verus-boundary 9b440624858a43bf951e383b95b25165c7dbe429b9f2abdad05d100cc85c1f90 mechanical: reads whether the Cargo command is `test` or `nextest`. The word behind another command, as in `cargo llvm-cov nextest`, counts only without `expect_failure_output`; with it, as in `cargo xtask test`, the runner is a custom one.
fn runs_cargo_tests(item: &UnitMutantConfig) -> bool {
    let is_test = |a: &String| a == "test" || a == "nextest";
    let mut words = item.test_argv.iter().skip(1).take_while(|a| *a != "--");
    let mut command = None;
    while let Some(word) = words.next() {
        if matches!(word.as_str(), "--config" | "--color" | "-C" | "-Z") {
            words.next();
        } else if !word.starts_with(['-', '+']) {
            command = Some(word);
            break;
        }
    }
    command.is_some_and(is_test)
        || (item
            .expect_failure_output
            .as_deref()
            .is_none_or(|p| p.trim().is_empty())
            && words.any(is_test))
}

// verus-boundary b0815dbfdf0493f490f93b778695d67f3c4e4a6ed765f147d040abf8508bfa32 Validates mutant IDs via verified_paths::is_valid_safe_id, checks runner admission via verified_mutants::is_mutant_runner_admitted, verifies on the clean baseline that `expect_test` passed via verified_mutants::admit_baseline_mutant_run, and verifies each mutant is killed by its named `expect_test` via verified_mutants::classify_mutant_process and verified_mutants::is_mutant_killed.
pub fn check_unit_mutants(root: &Path, mutants: &[UnitMutantConfig]) -> Result<Value, String> {
    if mutants.is_empty() {
        return Err("'unit_mutants' must be a non-empty list.".to_owned());
    }
    let mut seen_ids = BTreeSet::new();
    for item in mutants {
        if !is_valid_safe_id(&item.id) || !seen_ids.insert(item.id.clone()) {
            return Err(format!(
                "Invalid or duplicate unit mutant id: {:?}",
                item.id
            ));
        }
        if item.expect_test.trim().is_empty() {
            return Err(format!(
                "Unit mutant {:?} must declare a non-empty 'expect_test'.",
                item.id
            ));
        }
        if item.test_argv.is_empty() || item.test_argv.iter().any(|a| a.trim().is_empty()) {
            return Err(format!("Invalid test_argv in unit mutant {:?}.", item.id));
        }
        let prog_base = Path::new(&item.test_argv[0])
            .file_name()
            .map_or("", |n| n.to_str().unwrap_or(""));
        let has_cargo_test = runs_cargo_tests(item);
        let custom_pat = item
            .expect_failure_output
            .as_deref()
            .filter(|s| !s.trim().is_empty());
        if !is_mutant_runner_admitted(prog_base, has_cargo_test, custom_pat.is_some()) {
            return Err(format!(
                "Unit mutant {:?}: unrecognized test runner {:?}; use 'cargo test' or configure 'expect_failure_output'.",
                item.id, item.test_argv[0]
            ));
        }
        let src_path = resolve_inside(root, &item.source, false)?;
        if !src_path.is_file() {
            return Err(format!(
                "Missing unit mutant source {:?} in {:?}.",
                item.source, item.id
            ));
        }
    }

    let tmp = tempfile::Builder::new()
        .prefix("openchrono-unit-mutants-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|e| format!("Failed creating temporary directory: {e}"))?;
    let baseline_target = tmp.path().join("cargo-target-baseline");
    fs::create_dir_all(&baseline_target)
        .map_err(|e| format!("Failed creating baseline target dir: {e}"))?;
    let baseline_build = tmp.path().join("cargo-build-baseline");
    fs::create_dir_all(&baseline_build)
        .map_err(|e| format!("Failed creating baseline build dir: {e}"))?;
    let baseline_target_str = baseline_target.to_string_lossy().into_owned();
    let baseline_build_str = baseline_build.to_string_lossy().into_owned();
    let baseline_env = [
        ("CARGO_TARGET_DIR", baseline_target_str.as_str()),
        ("CARGO_BUILD_BUILD_DIR", baseline_build_str.as_str()),
        ("NEXTEST_STATUS_LEVEL", "pass"),
        ("NEXTEST_SUCCESS_OUTPUT", "never"),
        ("NEXTEST_FINAL_STATUS_LEVEL", "fail"),
    ];

    let baseline_work = tmp.path().join("_baseline");
    copy_workspace_excluding(root, &baseline_work, Some(tmp.path()))?;
    let mut baseline_runs: BTreeMap<Vec<String>, ProcessResult> = BTreeMap::new();
    for item in mutants {
        let timeout_secs = item.timeout_seconds.unwrap_or(600);
        if timeout_secs == 0 {
            return Err(format!(
                "Unit mutant {:?}: timeout_seconds must be at least 1.",
                item.id
            ));
        }
        let prog_base = Path::new(&item.test_argv[0])
            .file_name()
            .map_or("", |n| n.to_str().unwrap_or(""));
        let is_cargo = prog_base == "cargo" && runs_cargo_tests(item);
        let baseline_argv = if is_cargo {
            normalize_cargo_mutant_argv(&item.test_argv, true)
        } else {
            item.test_argv.clone()
        };
        if let std::collections::btree_map::Entry::Vacant(e) = baseline_runs.entry(baseline_argv) {
            let res = run_bounded_command(e.key(), &baseline_work, &baseline_env, timeout_secs)?;
            e.insert(res);
        }
    }
    let _ = fs::remove_dir_all(&baseline_work);
    let _ = fs::remove_dir_all(&baseline_target);
    let _ = fs::remove_dir_all(&baseline_build);

    for (idx, item) in mutants.iter().enumerate() {
        let prog_base = Path::new(&item.test_argv[0])
            .file_name()
            .map_or("", |n| n.to_str().unwrap_or(""));
        let is_cargo = prog_base == "cargo" && runs_cargo_tests(item);
        let baseline_key = if is_cargo {
            normalize_cargo_mutant_argv(&item.test_argv, true)
        } else {
            item.test_argv.clone()
        };
        let (baseline_cmd_ok, baseline_named_ok, require_exact_name, baseline_stderr) =
            match baseline_runs.get(&baseline_key) {
                Some(res) => {
                    let cmd_ok = !res.timed_out && res.exit_code == Some(0);
                    let (named_ok, has_exact) = if cmd_ok {
                        inspect_baseline_named_test_passed(
                            is_cargo,
                            &item.expect_test,
                            &res.stdout,
                            &res.stderr,
                        )
                    } else {
                        (false, false)
                    };
                    (
                        cmd_ok,
                        admit_baseline_mutant_run(
                            res.timed_out,
                            res.exit_code == Some(0),
                            named_ok,
                        ),
                        has_exact,
                        // `node --test` reports everything on stdout.
                        if res.stderr.trim().is_empty() {
                            res.stdout.as_str()
                        } else {
                            res.stderr.as_str()
                        },
                    )
                }
                None => (false, false, false, ""),
            };
        let baseline_passed = baseline_named_ok;

        let (outcome, mutant_stderr) = if baseline_passed {
            let work = tmp.path().join(format!("mutant-{idx}"));
            copy_workspace_excluding(root, &work, Some(tmp.path()))?;
            apply_single_edit(
                &work.join(&item.source),
                &item.find,
                &item.replace,
                &format!("unit mutant {:?}", item.id),
            )?;

            let mutant_target = tmp.path().join(format!("cargo-target-mutant-{idx}"));
            fs::create_dir_all(&mutant_target)
                .map_err(|e| format!("Failed creating mutant target dir: {e}"))?;
            let mutant_build = tmp.path().join(format!("cargo-build-mutant-{idx}"));
            fs::create_dir_all(&mutant_build)
                .map_err(|e| format!("Failed creating mutant build dir: {e}"))?;
            let mutant_target_str = mutant_target.to_string_lossy().into_owned();
            let mutant_build_str = mutant_build.to_string_lossy().into_owned();
            let mut mutant_env = vec![
                ("CARGO_TARGET_DIR", mutant_target_str.as_str()),
                ("CARGO_BUILD_BUILD_DIR", mutant_build_str.as_str()),
                ("NEXTEST_STATUS_LEVEL", "pass"),
                ("NEXTEST_SUCCESS_OUTPUT", "never"),
                ("NEXTEST_FINAL_STATUS_LEVEL", "fail"),
            ];
            if is_cargo {
                // A custom runner may need the captured output for `expect_failure_output`.
                mutant_env.push(("NEXTEST_FAILURE_OUTPUT", "never"));
            }

            let custom_pat = item
                .expect_failure_output
                .as_deref()
                .filter(|s| !s.trim().is_empty());
            let admitted = is_mutant_runner_admitted(prog_base, is_cargo, custom_pat.is_some());

            let timeout_secs = item.timeout_seconds.unwrap_or(600);
            let mutant_argv = if is_cargo {
                normalize_cargo_mutant_argv(&item.test_argv, false)
            } else {
                item.test_argv.clone()
            };
            let res = run_bounded_command(&mutant_argv, &work, &mutant_env, timeout_secs);
            let _ = fs::remove_dir_all(&work);
            let _ = fs::remove_dir_all(&mutant_target);
            let _ = fs::remove_dir_all(&mutant_build);
            let res = res?;
            let (runner_timed_out, runner_confirmed, named_failed) = inspect_mutant_test_output(
                is_cargo,
                require_exact_name,
                custom_pat,
                &item.expect_test,
                &res.stdout,
                &res.stderr,
            );
            (
                classify_mutant_process(
                    res.timed_out || runner_timed_out,
                    admitted,
                    res.exit_code == Some(0),
                    runner_confirmed,
                    named_failed,
                ),
                res.stderr,
            )
        } else {
            (MutantRunOutcome::NamedTestFailed, String::new())
        };

        if !is_mutant_killed(baseline_passed, outcome) {
            if !baseline_cmd_ok {
                return Err(format!(
                    "Baseline unit tests failed before mutation ({}):\n{}",
                    item.test_argv.join(" "),
                    baseline_stderr.trim()
                ));
            }
            if !baseline_passed {
                return Err(format!(
                    "Baseline unit tests before mutation did not run and pass expected test {:?} ({}).",
                    item.expect_test,
                    item.test_argv.join(" ")
                ));
            }
            return Err(match outcome {
                MutantRunOutcome::Passed => format!(
                    "Surviving unit mutant {:?} ({}): unit tests still passed after mutation.",
                    item.id, item.source
                ),
                MutantRunOutcome::CompileError => format!(
                    "Unit mutant {:?} broke compilation instead of failing a test assertion:\n{}",
                    item.id,
                    mutant_stderr.trim()
                ),
                MutantRunOutcome::OtherTestFailed => format!(
                    "Unit mutant {:?} failed tests, but expected test {:?} did not fail.",
                    item.id, item.expect_test
                ),
                MutantRunOutcome::TimedOut => {
                    format!("Unit mutant {:?} timed out.", item.id)
                }
                MutantRunOutcome::UnknownRunner => {
                    format!("Unit mutant {:?}: unknown test runner.", item.id)
                }
                MutantRunOutcome::NamedTestFailed => unreachable!(),
            });
        }
    }

    if !decide_gate_coverage(mutants.len(), 0, 0) {
        return Err("No unit mutants checked.".to_owned());
    }
    Ok(json!({ "mutants_killed": mutants.len() }))
}

// verus-boundary 5cb47a9f4d1b07663a1d62d88c59b6c09f94ec71ccfc90085491ba54e2a7f1c0 Loads strict gate configuration, dispatches selected gate actions, and verifies at least one gate ran via verified_selection::decide_gate_coverage.
pub fn run_gates(root: &Path, config_rel: &str, action: &str) -> Result<GateSummary, String> {
    let canonical_root = root
        .canonicalize()
        .map_err(|e| format!("Project root directory does not exist: {e}"))?;
    if !canonical_root.is_dir() {
        return Err("Project root directory does not exist.".to_owned());
    }
    let cfg_path = resolve_inside(&canonical_root, config_rel, false)?;
    if !cfg_path.is_file() {
        return Err(format!("Missing backend gate configuration: {config_rel}"));
    }
    let raw_text =
        fs::read_to_string(&cfg_path).map_err(|e| format!("Invalid UTF-8 in {config_rel}: {e}"))?;
    let cfg: BackendGatesConfig =
        parse_json_strict(&raw_text).map_err(|e| format!("Invalid config in {config_rel}: {e}"))?;
    if cfg.schema != CONFIG_SCHEMA {
        return Err(format!(
            "Expected schema {CONFIG_SCHEMA:?} in {config_rel}, got {:?}.",
            cfg.schema
        ));
    }

    let mut results = Map::new();
    let mut ran = 0usize;

    if action == "all" || action == "boundaries" {
        if let Some(sec) = &cfg.boundaries {
            results.insert(
                "boundaries".to_owned(),
                check_boundaries(&canonical_root, sec)?,
            );
            ran += 1;
        } else if action == "boundaries" {
            return Err(format!(
                "Section 'boundaries' is not configured in {config_rel}."
            ));
        }
    }
    if action == "all" || action == "boundary-flow" {
        if let Some(sec) = &cfg.boundary_flow {
            results.insert(
                "boundary_flow".to_owned(),
                check_boundary_flow(&canonical_root, sec)?,
            );
            ran += 1;
        } else if action == "boundary-flow" {
            return Err(format!(
                "Section 'boundary_flow' is not configured in {config_rel}."
            ));
        }
    }
    if action == "all" || action == "proof-controls" {
        if let Some(sec) = &cfg.proof_controls {
            results.insert(
                "proof_controls".to_owned(),
                check_proof_controls(&canonical_root, sec)?,
            );
            ran += 1;
        } else if action == "proof-controls" {
            return Err(format!(
                "Section 'proof_controls' is not configured in {config_rel}."
            ));
        }
    }
    if action == "all" || action == "unit-mutants" {
        if let Some(sec) = &cfg.unit_mutants {
            results.insert(
                "unit_mutants".to_owned(),
                check_unit_mutants(&canonical_root, sec)?,
            );
            ran += 1;
        } else if action == "unit-mutants" {
            return Err(format!(
                "Section 'unit_mutants' is not configured in {config_rel}."
            ));
        }
    }

    if !decide_gate_coverage(ran, 0, 0) {
        return Err(format!(
            "No backend gates configured for action {action:?} in {config_rel}."
        ));
    }

    Ok(GateSummary {
        action: action.to_owned(),
        results,
        schema: RESULT_SCHEMA,
        status: "passed",
    })
}

// verus-boundary a7a60d807cef489549380a75f83e0b2b6d9ed2e3c146af5a285f93ca7437054b mechanical: installs POSIX signal handlers before temporary workspace copies, parses `openchrono gates` CLI arguments, dispatches `run_gates`, and serializes JSON results to stdout or stderr.
pub fn cli_main(args: &[String]) -> ExitCode {
    install_signal_handlers();
    let mut action: Option<String> = None;
    let mut config = ".chrono-harness/backend-gates.json".to_owned();
    let mut root = ".".to_owned();

    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--help" || arg == "-h" {
            println!(
                "Usage: openchrono gates <all | boundaries | boundary-flow | proof-controls | unit-mutants> [--config PATH] [--root PATH]"
            );
            return ExitCode::SUCCESS;
        } else if arg == "--config" {
            let Some(val) = args.get(i + 1) else {
                eprintln!("Missing value for --config");
                return ExitCode::from(2);
            };
            config = val.clone();
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--config=") {
            config = val.to_owned();
            i += 1;
        } else if arg == "--root" {
            let Some(val) = args.get(i + 1) else {
                eprintln!("Missing value for --root");
                return ExitCode::from(2);
            };
            root = val.clone();
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--root=") {
            root = val.to_owned();
            i += 1;
        } else if !arg.starts_with('-') && action.is_none() {
            action = Some(arg.clone());
            i += 1;
        } else {
            eprintln!("Unexpected argument for `openchrono gates`: {arg}");
            return ExitCode::from(2);
        }
    }

    let Some(act) = action else {
        eprintln!(
            "Missing gate action. Expected one of: all, boundaries, boundary-flow, proof-controls, unit-mutants."
        );
        return ExitCode::from(2);
    };
    if !matches!(
        act.as_str(),
        "all" | "boundaries" | "boundary-flow" | "proof-controls" | "unit-mutants"
    ) {
        eprintln!("Unsupported gate action: {act}");
        return ExitCode::from(2);
    }

    match run_gates(Path::new(&root), &config, &act) {
        Ok(summary) => {
            println!(
                "{}",
                serde_json::to_string(&summary).unwrap_or_else(|_| "{}".to_owned())
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            let payload = json!({
                "action": act,
                "error": err,
                "schema": RESULT_SCHEMA,
                "status": "failed",
            });
            eprintln!("{payload}");
            ExitCode::from(1)
        }
    }
}
