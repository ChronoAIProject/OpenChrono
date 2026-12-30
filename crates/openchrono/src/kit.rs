//! Standalone OpenChrono multi-client plugin validator, lockfile license verifier
//! and reproducible ZIP exporter (`openchrono kit check | licenses | export | plugin`).

use crate::json_strict::parse_json_strict;
use crate::process_runner::run_bounded_process;
use crate::rust_ast::{collect_proven_functions_and_boundary_presence, parse_verus_source};
use crate::verified_receipts::{
    LicenseInventoryFacts, PluginManifestFacts, PluginReleasePinFacts, PluginSkillFacts,
    admit_documented_proven_functions, admit_license_inventory, admit_markdown_links,
    admit_plugin_manifests, admit_plugin_release_pins, admit_plugin_skills, admit_skill_roster,
    is_git_commit_oid, is_valid_backtick_cell, parse_release_tag,
};
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

pub const FORBIDDEN_HOST_PATHS: [&str; 3] = [".agents", ".claude", ".openchrono"];

pub const SKILLS: [&str; 8] = [
    "project-setup",
    "architect",
    "interrogate",
    "implement",
    "verify",
    "whythishappened",
    "deploy-local",
    "ship-change",
];

pub const MANIFESTS: [&str; 4] = [
    "plugin.json",
    ".claude-plugin/plugin.json",
    ".claude-plugin/marketplace.json",
    "plugins/marketplace.json",
];

pub const GUIDELINES: [&str; 4] = [
    "guidelines/engineering-guidelines.md",
    "guidelines/standard-patterns.md",
    "guidelines/delivery-and-ops.md",
    "guidelines/chrono-harness-ci.md",
];

pub const SAMPLE_BACKEND: [&str; 25] = [
    "skills/verify/examples/chrono-harness-backend/.gitignore",
    "skills/verify/examples/chrono-harness-backend/.config/mise/conf.d/openchrono.toml",
    "skills/verify/examples/chrono-harness-backend/README.md",
    "skills/verify/examples/chrono-harness-backend/Cargo.toml",
    "skills/verify/examples/chrono-harness-backend/Cargo.lock",
    "skills/verify/examples/chrono-harness-backend/rust-toolchain.toml",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/.gitignore",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/FILEMAP.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/backend-gates.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/ci/check.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/ci/github.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/config.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/judges.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/pr-policy.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/projects.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/rules.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/workflow.json",
    "skills/verify/examples/chrono-harness-backend/.chrono-harness/worktree.json",
    "skills/verify/examples/chrono-harness-backend/crates/policy/Cargo.toml",
    "skills/verify/examples/chrono-harness-backend/crates/policy/src/lib.rs",
    "skills/verify/examples/chrono-harness-backend/crates/policy/tests/policy_test.rs",
    "skills/verify/examples/chrono-harness-backend/crates/adapter/Cargo.toml",
    "skills/verify/examples/chrono-harness-backend/crates/adapter/src/lib.rs",
    "skills/verify/examples/chrono-harness-backend/crates/adapter/src/receipt_policy.rs",
    "skills/verify/examples/chrono-harness-backend/crates/adapter/tests/adapter_test.rs",
];

// verus-boundary ea637764f507b1fbd2c0f3f5eb93982d4b74b10e04cc030a1cd812a5e9ceeed8 mechanical: iterates the registered manifests, guidelines and skill directories to build the ordered list of files shipped in the standalone OpenChrono plugin bundle.
pub fn plugin_file_list() -> Vec<String> {
    let mut list = vec![
        "LICENSE".to_owned(),
        "README.md".to_owned(),
        "README.zh.md".to_owned(),
    ];
    for m in MANIFESTS {
        list.push(m.to_owned());
    }
    for g in GUIDELINES {
        list.push(g.to_owned());
    }
    for s in SKILLS {
        list.push(format!("skills/{s}/SKILL.md"));
    }
    list.push("skills/interrogate/references/change-review.md".to_owned());
    list.push("skills/interrogate/references/frontend-architecture.md".to_owned());
    list.push("skills/verify/references/local-ci.md".to_owned());
    list.push("skills/verify/references/registered-proofs.md".to_owned());
    list.push("skills/verify/examples/verus/remaining.rs".to_owned());
    list.push("skills/verify/examples/verus/reservation.rs".to_owned());
    list.push("skills/whythishappened/references/online.md".to_owned());
    list.push("skills/deploy-local/references/chrono-cd.md".to_owned());
    for sb in SAMPLE_BACKEND {
        list.push(sb.to_owned());
    }
    list
}

// verus-boundary fed5a0b1f99f17436c9cc001e91e212e807de891ace68e7f4d730edc8d5e8fec mechanical: runs a bounded `git` read command inside `root` and returns raw stdout bytes.
fn run_git_bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut argv = Vec::with_capacity(args.len() + 1);
    argv.push("git".to_owned());
    for a in args {
        argv.push((*a).to_owned());
    }
    let out = run_bounded_process(
        &argv,
        Some(root),
        &[],
        Duration::from_secs(30),
        16 * 1024 * 1024,
        1024 * 1024,
    )?;
    if out.timed_out || out.output_exceeded || out.exit_code != Some(0) {
        return Err(format!(
            "git {} failed",
            args.first().copied().unwrap_or("")
        ));
    }
    Ok(out.stdout)
}

// verus-boundary 9e52d3e63ef09e103a4ac10e242434b299bd4545efd0f63dc43ad73331cedde7 mechanical: reads exact regular plugin files from the working tree or from a committed Git revision while rejecting symlinks and forbidden host paths.
pub fn load_plugin_sources(
    root: &Path,
    rev: Option<&str>,
) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let files = plugin_file_list();
    let files_set: BTreeSet<String> = files.iter().cloned().collect();
    let root_canon = root
        .canonicalize()
        .map_err(|e| format!("Cannot resolve plugin root {}: {e}", root.display()))?;

    if let Some(revision) = rev {
        let mut ls_forbidden = vec!["ls-tree", "-z", revision, "--"];
        ls_forbidden.extend_from_slice(&FORBIDDEN_HOST_PATHS);
        let forbidden_out = run_git_bytes(&root_canon, &ls_forbidden)?;
        for row in forbidden_out.split(|&b| b == 0) {
            if !row.is_empty() {
                return Err(format!(
                    "Committed revision contains forbidden host path: {}",
                    String::from_utf8_lossy(row)
                ));
            }
        }

        let file_refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let mut ls_files = vec!["ls-tree", "-rz", revision, "--"];
        ls_files.extend_from_slice(&file_refs);
        let tree_out = run_git_bytes(&root_canon, &ls_files)?;
        let mut blobs = BTreeMap::new();
        for row in tree_out.split(|&b| b == 0) {
            if row.is_empty() {
                continue;
            }
            let row_str =
                std::str::from_utf8(row).map_err(|_| "Non-UTF-8 path in Git tree".to_owned())?;
            let Some((meta, path)) = row_str.split_once('\t') else {
                return Err(format!("Unexpected ls-tree row: {row_str}"));
            };
            let mut parts = meta.split_whitespace();
            let mode = parts.next().unwrap_or("");
            let kind = parts.next().unwrap_or("");
            let oid = parts.next().unwrap_or("");
            if !files_set.contains(path) || kind != "blob" || (mode != "100644" && mode != "100755")
            {
                return Err(format!("Unexpected entry: {path}"));
            }
            let content = run_git_bytes(&root_canon, &["cat-file", "blob", oid])?;
            blobs.insert(path.to_owned(), content);
        }
        let missing: Vec<String> = files_set
            .into_iter()
            .filter(|p| !blobs.contains_key(p))
            .collect();
        if !missing.is_empty() {
            return Err(format!("Missing committed files: {missing:?}"));
        }
        return Ok(blobs);
    }

    for forbidden in FORBIDDEN_HOST_PATHS {
        if fs::symlink_metadata(root_canon.join(forbidden)).is_ok() {
            return Err(format!(
                "Plugin repository must not contain host file or directory: {forbidden}"
            ));
        }
    }
    let mut out = BTreeMap::new();
    for rel in &files {
        let full = root_canon.join(rel);
        let meta =
            fs::symlink_metadata(&full).map_err(|_| format!("Expected regular file: {rel}"))?;
        if !meta.file_type().is_file() {
            return Err(format!("Expected regular file: {rel}"));
        }
        let resolved = full
            .canonicalize()
            .map_err(|_| format!("Expected regular file: {rel}"))?;
        if resolved != full {
            return Err(format!("Expected regular file: {rel}"));
        }
        let bytes = fs::read(&full).map_err(|e| format!("Cannot read {rel}: {e}"))?;
        out.insert(rel.clone(), bytes);
    }
    Ok(out)
}

// verus-boundary decf99c6b5e424ae9f740557af86bb321662a759ff39b5d1ba49ca28d122caa7 mechanical: strips Markdown link targets from headings and iterates visible heading characters to format GitHub's Markdown anchor slug (lowercased, punctuation stripped, spaces converted to hyphens).
pub fn heading_anchor(heading: &str) -> String {
    // The anchor uses the visible text: `[label](target)` counts as `label`.
    let mut visible = String::new();
    let mut rest = heading.trim();
    while let Some(end) = rest.find("](") {
        visible.push_str(&rest[..end]);
        rest = rest[end..]
            .find(')')
            .map_or("", |close| &rest[end + close + 1..]);
    }
    visible.push_str(rest);
    let mut out = String::new();
    for ch in visible.chars() {
        for lower in ch.to_lowercase() {
            if lower.is_alphanumeric() || lower == '_' || lower == '-' {
                out.push(lower);
            } else if lower == ' ' {
                out.push('-');
            }
        }
    }
    out
}

// verus-boundary 63e2eec79f03635eba4ad8199ee99ef7d57ac02e00074e00230491510372da48 mechanical: strips fenced triple-backtick Markdown code blocks before scanning prose links.
fn strip_fenced_code_blocks(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(open_idx) = rest.find("```") {
        out.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + 3..];
        if let Some(close_idx) = after_open.find("```") {
            rest = &after_open[close_idx + 3..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

// verus-boundary f98e64002191ec5eba093c5c678d6785641fa9e777d88fdcf061141f80e72e2b mechanical: normalizes a POSIX relative link destination (`a/b/../c` -> `a/c`).
fn normalize_posix_path(base_dir: &str, dest: &str) -> String {
    let joined = if base_dir.is_empty() {
        dest.to_owned()
    } else {
        format!("{base_dir}/{dest}")
    };
    let mut stack: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        if part.is_empty() || part == "." {
            continue;
        } else if part == ".." {
            if stack.last().is_some_and(|last| *last != "..") {
                stack.pop();
            } else {
                stack.push("..");
            }
        } else {
            stack.push(part);
        }
    }
    if stack.is_empty() {
        ".".to_owned()
    } else {
        stack.join("/")
    }
}

// verus-boundary b4de2d58c5968c695488291e1bde030e19d7b5c000e4f20eb82da35be59705d3 Scans all relative Markdown links and `#heading` anchors across the plugin bundle and delegates admission to verified_receipts::admit_markdown_links.
fn check_links(files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let mut broken_files = 0usize;
    let mut broken_anchors = 0usize;
    let mut first_err: Option<String> = None;

    for (path, content) in files {
        if !path.ends_with(".md") {
            continue;
        }
        let text =
            std::str::from_utf8(content).map_err(|_| format!("{path}: invalid UTF-8 Markdown"))?;
        let stripped = strip_fenced_code_blocks(text);
        let base_dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);

        let mut search = stripped.as_str();
        while let Some(idx) = search.find("](") {
            let after = &search[idx + 2..];
            let Some(end_paren) = after.find(')') else {
                break;
            };
            let href = &after[..end_paren];
            search = &after[end_paren + 1..];

            if href.starts_with("https://") || href.starts_with("http://") {
                continue;
            }
            let (dest, anchor_opt) = match href.split_once('#') {
                Some((d, a)) => (d, Some(a)),
                None => (href, None),
            };
            let target = if dest.is_empty() {
                path.clone()
            } else {
                normalize_posix_path(base_dir, dest)
            };
            let Some(target_bytes) = files.get(&target) else {
                broken_files += 1;
                if first_err.is_none() {
                    first_err = Some(format!(
                        "{path}: link outside plugin or missing file: {href}"
                    ));
                }
                continue;
            };
            if let Some(anchor) = anchor_opt {
                if !anchor.is_empty() {
                    let target_text = std::str::from_utf8(target_bytes)
                        .map_err(|_| format!("{target}: invalid UTF-8 Markdown"))?;
                    let anchors: BTreeSet<String> = target_text
                        .lines()
                        .filter_map(|line| {
                            let hashes = line.bytes().take_while(|&b| b == b'#').count();
                            if hashes > 0 && line.as_bytes().get(hashes) == Some(&b' ') {
                                Some(heading_anchor(&line[hashes + 1..]))
                            } else {
                                None
                            }
                        })
                        .collect();
                    if !anchors.contains(anchor) {
                        broken_anchors += 1;
                        if first_err.is_none() {
                            first_err = Some(format!("{path}: missing heading: {href}"));
                        }
                    }
                }
            }
        }
    }
    if !admit_markdown_links(broken_files, broken_anchors) {
        return Err(first_err.unwrap_or_else(|| "Broken Markdown link in plugin bundle".to_owned()));
    }
    Ok(())
}

// verus-boundary d163db5a624084bbc3748065dbbcabeb670c3f720e4c0e5d3977f3f4187ca275 mechanical: scans over spaces and one Markdown line break and stops at a paragraph boundary.
fn skip_gap(text: &str) -> &str {
    let rest = text.trim_start_matches([' ', '\t', '\r']);
    match rest.strip_prefix('\n') {
        Some(next) => {
            let next = next.trim_start_matches([' ', '\t', '\r']);
            if next.starts_with('\n') { rest } else { next }
        }
        None => rest,
    }
}

// verus-boundary 9c8f1e49d525b29706f07b9aada216980f97af97ce6bde7872e5156b8d265559 mechanical: extracts the text after a separator word that is followed by white space.
fn strip_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    text.strip_prefix(word)
        .filter(|rest| rest.starts_with([' ', '\t', '\r', '\n']))
}

// verus-boundary 32008fce1c23cce4ede096b0d2021398a7177d7b971fbf7d3fa080e2f6f65c4c mechanical: scans stripped Markdown prose after each "Verus-proved" phrase (continuing across single line breaks within a paragraph only for lists or after `and`/`or`/`/`) to extract backticked Rust function identifiers (`raw_token`, `short_fn_name`).
pub fn extract_documented_proven_functions(stripped_markdown: &str) -> Vec<(String, String)> {
    let parse_fn_candidate = |raw: &str| -> Option<String> {
        let trimmed = raw.strip_suffix("()").unwrap_or(raw);
        if trimmed.is_empty() {
            return None;
        }
        let mut last_seg = "";
        for seg in trimmed.split("::") {
            let mut bytes = seg.bytes();
            let first = bytes.next()?;
            if !(first.is_ascii_alphabetic() || first == b'_') {
                return None;
            }
            if !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return None;
            }
            last_seg = seg;
        }
        let mut short_bytes = last_seg.bytes();
        let first = short_bytes.next()?;
        if !(first.is_ascii_lowercase() || first == b'_') {
            return None;
        }
        if !short_bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
            return None;
        }
        if matches!(
            last_seg,
            "as" | "async"
                | "await"
                | "bool"
                | "const"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "false"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "self"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "true"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ) {
            return None;
        }
        Some(last_seg.to_owned())
    };

    let mut extracted = Vec::new();
    let mut rest = stripped_markdown;
    while let Some(pos) = rest.find("Verus-proved") {
        let mut cur = &rest[pos + "Verus-proved".len()..];
        rest = cur;
        let mut is_list = false;
        loop {
            cur = cur.trim_start_matches([' ', '\t']);
            if let Some(nl) = cur.strip_prefix('\n') {
                if nl.starts_with('\n') {
                    cur = "";
                    break;
                }
                cur = nl.trim_start_matches([' ', '\t']);
            }
            let word_len = cur
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
                .count();
            if word_len == 0 {
                break;
            }
            let lower = cur[..word_len].to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "across"
                    | "and"
                    | "are"
                    | "as"
                    | "at"
                    | "always"
                    | "by"
                    | "cannot"
                    | "for"
                    | "from"
                    | "if"
                    | "in"
                    | "inside"
                    | "into"
                    | "is"
                    | "must"
                    | "never"
                    | "on"
                    | "only"
                    | "or"
                    | "that"
                    | "through"
                    | "under"
                    | "via"
                    | "when"
                    | "where"
                    | "which"
                    | "with"
                    | "without"
            ) {
                cur = "";
                break;
            }
            is_list = lower.ends_with('s');
            cur = &cur[word_len..];
        }
        let cur = cur.trim_start_matches([' ', '\t']);
        if let Some(after_paren) = cur.strip_prefix('(') {
            if after_paren.trim_start_matches([' ', '\t']).starts_with('`') {
                let close_end = after_paren.find(')').unwrap_or(after_paren.len());
                let mut group = &after_paren[..close_end];
                while let Some(b1) = group.find('`') {
                    let after_b1 = &group[b1 + 1..];
                    let Some(b2) = after_b1.find('`') else {
                        break;
                    };
                    let tok = &after_b1[..b2];
                    if let Some(short) = parse_fn_candidate(tok) {
                        extracted.push((tok.to_owned(), short));
                    }
                    group = &after_b1[b2 + 1..];
                }
            }
        } else {
            is_list |= cur.starts_with(':');
            let mut list_cur = skip_gap(cur.strip_prefix(':').unwrap_or(cur));
            while let Some(after_b1) = list_cur.strip_prefix('`') {
                let Some(b2) = after_b1.find('`') else {
                    break;
                };
                let tok = &after_b1[..b2];
                let Some(short) = parse_fn_candidate(tok) else {
                    break;
                };
                extracted.push((tok.to_owned(), short));
                let after_name = &after_b1[b2 + 1..];
                let mut sep = skip_gap(after_name);
                if let Some(s) = sep.strip_prefix(',') {
                    sep = skip_gap(s);
                }
                if let Some(s) = strip_word(sep, "and") {
                    sep = skip_gap(s);
                } else if let Some(s) = strip_word(sep, "or") {
                    sep = skip_gap(s);
                } else if let Some(s) = sep.strip_prefix('/') {
                    sep = skip_gap(s);
                } else if !is_list && after_name[..after_name.len() - sep.len()].contains('\n') {
                    // After a single name, code on the next line is part of the sentence.
                    break;
                }
                list_cur = sep;
            }
        }
    }
    extracted
}

// verus-boundary e396f5ec54a6a4b9114295d87d725118172abd3e01ba48e9c6a763bdaad2008c mechanical: parses every Rust source file in `src_dir` and collects executable functions carrying Verus `ensures` postconditions grouped by module stem.
fn collect_crate_proven_functions(
    src_dir: &Path,
) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let mut rs_paths = Vec::new();
    let entries = fs::read_dir(src_dir)
        .map_err(|e| format!("Cannot read source directory {}: {e}", src_dir.display()))?;
    for ent in entries {
        let ent = ent.map_err(|e| format!("Cannot read entry in {}: {e}", src_dir.display()))?;
        let p = ent.path();
        if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("rs") {
            rs_paths.push(p);
        }
    }
    rs_paths.sort();
    let mut proven_by_mod: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for p in rs_paths {
        let label = p.display().to_string();
        let mod_stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned();
        let src = fs::read_to_string(&p).map_err(|e| format!("Cannot read {label}: {e}"))?;
        let tree = parse_verus_source(&src, &label)?;
        let mut mod_set = BTreeSet::new();
        collect_proven_functions_and_boundary_presence(&src, tree.root_node(), &mut mod_set);
        if !mod_set.is_empty() {
            proven_by_mod.insert(mod_stem, mod_set);
        }
    }
    Ok(proven_by_mod)
}

// verus-boundary f9de207b56611e94f55aade9e2ab62efcc60bb0949ea64a78839c01609a695d5 mechanical: verifies that a documented Verus-proved function reference (`fn_name` or `[crate::|openchrono::]module::fn_name`) resolves to an actual Verus-proved function in that owning module.
fn documented_proven_ref_exists(
    raw_tok: &str,
    short_fn: &str,
    proven_by_mod: &BTreeMap<String, BTreeSet<String>>,
) -> bool {
    let clean = raw_tok.strip_suffix("()").unwrap_or(raw_tok);
    let segs: Vec<&str> = clean.split("::").collect();
    if segs.len() <= 1 {
        return proven_by_mod.values().any(|fns| fns.contains(short_fn));
    }
    let prefix = &segs[..segs.len() - 1];
    let mod_segs = if matches!(prefix.first().copied(), Some("crate" | "openchrono")) {
        &prefix[1..]
    } else {
        prefix
    };
    if mod_segs.len() != 1 {
        return false;
    }
    proven_by_mod
        .get(mod_segs[0])
        .is_some_and(|fns| fns.contains(short_fn))
}

// verus-boundary b15bcf37c60a246dec155c57d524a342f209704de29c773c650a0c648aecc9c1 Checks that every backticked function name (including any `module::` prefix) after "Verus-proved" in plugin Markdown exists among `crates/openchrono/src` proved functions and delegates admission to verified_receipts::admit_documented_proven_functions.
fn check_documented_proven_functions(
    files: &BTreeMap<String, Vec<u8>>,
    checkout_root: &Path,
) -> Result<(), String> {
    let src_dir = checkout_root.join("crates/openchrono/src");
    if !src_dir.is_dir() {
        return Ok(());
    }
    let proven_by_mod = collect_crate_proven_functions(&src_dir)?;
    let has_any_proven = proven_by_mod.values().any(|fns| !fns.is_empty());
    let mut missing_count = 0usize;
    let mut first_err: Option<String> = None;

    for (path, content) in files {
        if !path.ends_with(".md") {
            continue;
        }
        let text =
            std::str::from_utf8(content).map_err(|_| format!("{path}: invalid UTF-8 Markdown"))?;
        let stripped = strip_fenced_code_blocks(text);
        for (raw_tok, short_fn) in extract_documented_proven_functions(&stripped) {
            if !documented_proven_ref_exists(&raw_tok, &short_fn, &proven_by_mod) {
                missing_count += 1;
                if first_err.is_none() {
                    first_err = Some(format!(
                        "{path}: documented Verus-proved function `{raw_tok}` does not exist in crates/openchrono/src"
                    ));
                }
            }
        }
    }

    if !admit_documented_proven_functions(has_any_proven, missing_count) {
        if !has_any_proven {
            return Err("No Verus-proved functions found in crates/openchrono/src".to_owned());
        }
        return Err(first_err.unwrap_or_else(|| {
            "Documented Verus-proved function missing from crates/openchrono/src".to_owned()
        }));
    }
    Ok(())
}

// verus-boundary ef8616147f52932d6da1780190998687250cab693da85f7a3ac15764625345a2 Extracts Agent Plugins 1.0.0 `plugin.json`, `.claude-plugin/*` and `plugins/marketplace.json` fields and delegates validation to verified_receipts::admit_plugin_manifests.
fn check_manifests(files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let parse_one = |name: &str| -> Result<Value, String> {
        let txt =
            std::str::from_utf8(&files[name]).map_err(|_| format!("{name}: invalid UTF-8"))?;
        parse_json_strict(txt).map_err(|e| format!("{name}: {e}"))
    };
    let root_manifest = parse_one("plugin.json")?;
    let claude_manifest = parse_one(".claude-plugin/plugin.json")?;
    let claude_mp = parse_one(".claude-plugin/marketplace.json")?;
    let codex_mp = parse_one("plugins/marketplace.json")?;

    let root_has_agent_plugins_schema = root_manifest.get("$schema").and_then(Value::as_str)
        == Some("https://agent-plugins.org/schemas/1.0.0/plugin.schema.json");
    let version_opt = root_manifest
        .get("version")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let root_name_is_openchrono =
        root_manifest.get("name").and_then(Value::as_str) == Some("openchrono");
    let claude_name_is_openchrono =
        claude_manifest.get("name").and_then(Value::as_str) == Some("openchrono");
    let claude_omits_version =
        claude_manifest.is_object() && claude_manifest.get("version").is_none();

    let claude_plugins = claude_mp.get("plugins").and_then(Value::as_array);
    let claude_mp_single_plugin = claude_plugins.is_some_and(|p| p.len() == 1);
    let claude_p0 = claude_plugins.and_then(|p| p.first());
    let claude_mp_name_is_openchrono = claude_p0
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        == Some("openchrono");
    let claude_mp_source_is_dot_slash = claude_p0
        .and_then(|p| p.get("source"))
        .and_then(Value::as_str)
        == Some("./");
    let claude_mp_omits_version = claude_mp.is_object()
        && claude_mp.get("version").is_none()
        && claude_p0.is_some_and(|p| p.is_object() && p.get("version").is_none());

    let codex_plugins = codex_mp.get("plugins").and_then(Value::as_array);
    let codex_mp_single_plugin = codex_plugins.is_some_and(|p| p.len() == 1);
    let codex_p0 = codex_plugins.and_then(|p| p.first());
    let codex_mp_name_is_openchrono =
        codex_p0.and_then(|p| p.get("name")).and_then(Value::as_str) == Some("openchrono");
    let codex_mp_source_is_local_dot_slash =
        codex_p0.and_then(|p| p.get("source")) == Some(&json!({"source": "local", "path": "./"}));
    let codex_mp_omits_version = codex_mp.is_object()
        && codex_mp.get("version").is_none()
        && codex_p0.is_some_and(|p| p.is_object() && p.get("version").is_none());

    let facts = PluginManifestFacts {
        root_has_agent_plugins_schema,
        root_has_nonempty_version: version_opt.is_some(),
        root_name_is_openchrono,
        claude_name_is_openchrono,
        claude_omits_version,
        claude_mp_single_plugin,
        claude_mp_name_is_openchrono,
        claude_mp_source_is_dot_slash,
        claude_mp_omits_version,
        codex_mp_single_plugin,
        codex_mp_name_is_openchrono,
        codex_mp_source_is_local_dot_slash,
        codex_mp_omits_version,
    };
    if !admit_plugin_manifests(&facts) {
        if !facts.root_has_agent_plugins_schema {
            return Err("plugin.json must declare the Agent Plugins 1.0.0 $schema".to_owned());
        }
        if !facts.root_has_nonempty_version || !facts.root_name_is_openchrono {
            return Err(
                "plugin.json must declare name 'openchrono' and a version string".to_owned(),
            );
        }
        if !facts.claude_name_is_openchrono || !facts.claude_omits_version {
            return Err(
                ".claude-plugin/plugin.json must declare name 'openchrono' and omit version"
                    .to_owned(),
            );
        }
        if !facts.claude_mp_single_plugin {
            return Err(
                ".claude-plugin/marketplace.json must declare one openchrono plugin".to_owned(),
            );
        }
        if !facts.claude_mp_name_is_openchrono || !facts.claude_mp_source_is_dot_slash {
            return Err(".claude-plugin/marketplace.json must target root './'".to_owned());
        }
        if !facts.claude_mp_omits_version {
            return Err(
                ".claude-plugin/marketplace.json must omit version so Claude Code tracks commits"
                    .to_owned(),
            );
        }
        if !facts.codex_mp_single_plugin {
            return Err("plugins/marketplace.json must declare one openchrono plugin".to_owned());
        }
        if !facts.codex_mp_name_is_openchrono || !facts.codex_mp_source_is_local_dot_slash {
            return Err("plugins/marketplace.json must target local root './'".to_owned());
        }
        return Err("plugins/marketplace.json must omit version".to_owned());
    }
    Ok(())
}

// verus-boundary 86426df0b8da6ef64388274cd84d990877b45a9f0318d7f54094eb34d113139b Checks bilingual README cross-links, Chrono Harness link, guideline links and all 8 `SKILL.md` frontmatters via verified_receipts::admit_plugin_skills.
fn check_skills(files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let readme_en = std::str::from_utf8(&files["README.md"])
        .map_err(|_| "README.md: invalid UTF-8".to_owned())?;
    let readme_zh = std::str::from_utf8(&files["README.zh.md"])
        .map_err(|_| "README.zh.md: invalid UTF-8".to_owned())?;

    let en_links_to_zh = readme_en.contains("[简体中文](README.zh.md)");
    let zh_links_to_en = readme_zh.contains("[English](README.md)");
    let en_links_to_chrono_harness =
        readme_en.contains("https://github.com/chrono-harness/chrono-harness-main");
    let zh_links_to_chrono_harness =
        readme_zh.contains("https://github.com/chrono-harness/chrono-harness-main");

    let mut missing_guideline_links = 0usize;
    let mut invalid_frontmatters = 0usize;
    let mut missing_readme_skill_links = 0usize;
    let mut missing_shared_guideline_refs = 0usize;
    let mut first_err: Option<String> = None;

    for guideline in GUIDELINES {
        let needle = format!("]({guideline})");
        if !readme_en.contains(&needle) || !readme_zh.contains(&needle) {
            missing_guideline_links += 1;
            if first_err.is_none() {
                first_err = Some(format!(
                    "{guideline}: missing shared guideline link in README.md or README.zh.md"
                ));
            }
        }
    }
    for name in SKILLS {
        let path = format!("skills/{name}/SKILL.md");
        let text =
            std::str::from_utf8(&files[&path]).map_err(|_| format!("{path}: invalid UTF-8"))?;
        let mut lines = text.lines();
        let l0 = lines.next().unwrap_or("");
        let l1 = lines.next().unwrap_or("");
        let l2 = lines.next().unwrap_or("");
        let l3 = lines.next().unwrap_or("");
        let expected_name = format!("name: {name}");
        let desc_ok = l2
            .strip_prefix("description: ")
            .is_some_and(|rest| !rest.is_empty() && !rest.starts_with(char::is_whitespace));
        if l0 != "---" || l1 != expected_name || !desc_ok || l3 != "---" {
            invalid_frontmatters += 1;
            if first_err.is_none() {
                first_err = Some(format!(
                    "{name}: expected matching name and single-line description"
                ));
            }
        }
        let skill_link = format!("]({path})");
        if !readme_en.contains(&skill_link) || !readme_zh.contains(&skill_link) {
            missing_readme_skill_links += 1;
            if first_err.is_none() {
                first_err = Some(format!(
                    "{name}: missing workflow link in README.md or README.zh.md"
                ));
            }
        }
        if !text.contains("../../guidelines/") {
            missing_shared_guideline_refs += 1;
            if first_err.is_none() {
                first_err = Some(format!(
                    "{name}: expected reference to shared ../../guidelines/"
                ));
            }
        }
    }

    if !admit_plugin_skills(&PluginSkillFacts {
        en_links_to_zh,
        zh_links_to_en,
        en_links_to_chrono_harness,
        zh_links_to_chrono_harness,
        missing_guideline_links,
        invalid_frontmatters,
        missing_readme_skill_links,
        missing_shared_guideline_refs,
    }) {
        if !en_links_to_zh {
            return Err("README.md must link to README.zh.md".to_owned());
        }
        if !zh_links_to_en {
            return Err("README.zh.md must link to README.md".to_owned());
        }
        if !en_links_to_chrono_harness {
            return Err("README.md must link to Chrono Harness".to_owned());
        }
        if !zh_links_to_chrono_harness {
            return Err("README.zh.md must link to Chrono Harness".to_owned());
        }
        return Err(first_err.unwrap_or_else(|| "Invalid skill metadata".to_owned()));
    }
    Ok(())
}

const SAMPLE_OPENCHRONO_MISE_FILE: &str =
    "skills/verify/examples/chrono-harness-backend/.config/mise/conf.d/openchrono.toml";
const SAMPLE_BACKEND_README_FILE: &str = "skills/verify/examples/chrono-harness-backend/README.md";
const HOST_OPENCHRONO_MISE_FILE: &str = ".config/mise/conf.d/openchrono.toml";
const RELEASE_PIN_FILES: [&str; 5] = [
    SAMPLE_OPENCHRONO_MISE_FILE,
    "README.md",
    "README.zh.md",
    "guidelines/chrono-harness-ci.md",
    SAMPLE_BACKEND_README_FILE,
];

// verus-boundary 3d636bbcd6d6dc7d6fc312dd30cb3974763283a582ee9048fd73065110799092 mechanical: reads only the five release-pin files from a committed Git revision or tag without requiring historical revisions to match the current `plugin_file_list()`.
fn load_release_pin_files(
    root: &Path,
    revision: &str,
) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let root_canon = root
        .canonicalize()
        .map_err(|e| format!("Cannot resolve plugin root {}: {e}", root.display()))?;
    let mut ls_files = vec!["ls-tree", "-rz", revision, "--"];
    ls_files.extend_from_slice(&RELEASE_PIN_FILES);
    let tree_out = run_git_bytes(&root_canon, &ls_files)?;
    let mut blobs = BTreeMap::new();
    for row in tree_out.split(|&b| b == 0) {
        if row.is_empty() {
            continue;
        }
        let row_str =
            std::str::from_utf8(row).map_err(|_| "Non-UTF-8 path in Git tree".to_owned())?;
        let Some((meta, path)) = row_str.split_once('\t') else {
            return Err(format!("Unexpected ls-tree row: {row_str}"));
        };
        let mut parts = meta.split_whitespace();
        let mode = parts.next().unwrap_or("");
        let kind = parts.next().unwrap_or("");
        let oid = parts.next().unwrap_or("");
        if !RELEASE_PIN_FILES.contains(&path)
            || kind != "blob"
            || (mode != "100644" && mode != "100755")
        {
            return Err(format!("Unexpected entry: {path}"));
        }
        let content = run_git_bytes(&root_canon, &["cat-file", "blob", oid])?;
        blobs.insert(path.to_owned(), content);
    }
    if blobs.len() != RELEASE_PIN_FILES.len() {
        return Err(format!("Missing release pin files in {revision}"));
    }
    Ok(blobs)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ParsedOpenchronoPin {
    version: String,
    linux_url: String,
    linux_sha256: String,
    macos_url: String,
    macos_sha256: String,
}

// verus-boundary 5b551e0795c67b068aa13490b538bc30c5e7a0dbf90276fc58702004283a1b04 mechanical: strips any trailing `#` TOML comment outside double-quoted string literals so commented-out fields are never parsed as active configuration.
fn strip_toml_unquoted_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == '#' {
            return line[..idx].trim_end();
        }
    }
    line
}

// verus-boundary 913348a4d8ddf145fbd92cb56e4530ed8c15a4535bc62e6202cf1324020d7ee4 mechanical: scans a comment-stripped TOML line for `key = "value"` and extracts the quoted string slice.
fn extract_toml_quoted_field(line: &str, key: &str) -> Option<String> {
    let mut rest = line;
    while let Some(pos) = rest.find(key) {
        let before_ok = pos == 0 || matches!(rest.as_bytes()[pos - 1], b' ' | b'\t' | b'{' | b',');
        let after = &rest[pos + key.len()..];
        let trimmed = after.trim_start();
        if before_ok {
            if let Some(after_eq) = trimmed.strip_prefix('=') {
                let val_start = after_eq.trim_start();
                if let Some(inner) = val_start.strip_prefix('"') {
                    if let Some(end_q) = inner.find('"') {
                        return Some(inner[..end_q].to_owned());
                    }
                }
            }
        }
        rest = after;
    }
    None
}

// verus-boundary 7383b1b17bbd20442dd51309f0762d09709181daebc87b031da2e8d10567c8d2 mechanical: parses `[tools."http:openchrono"]` and `[tools."http:openchrono".platforms]` lines (raw or `#`-commented) into `ParsedOpenchronoPin`, stripping trailing `#` comments so commented-out checksums cannot pass.
fn parse_openchrono_mise_pin(toml_text: &str, commented: bool) -> Option<ParsedOpenchronoPin> {
    let mut section = "";
    let mut pin = ParsedOpenchronoPin::default();
    for raw in toml_text.lines() {
        let trimmed = raw.trim();
        let line = if commented {
            let Some(uncommented) = trimmed.strip_prefix('#') else {
                continue;
            };
            strip_toml_unquoted_comment(uncommented.trim()).trim()
        } else {
            let uncommented = strip_toml_unquoted_comment(trimmed).trim();
            if uncommented.is_empty() {
                continue;
            }
            uncommented
        };
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line;
            continue;
        }
        if section == "[tools.\"http:openchrono\"]" && pin.version.is_empty() {
            if let Some(v) = extract_toml_quoted_field(line, "version") {
                pin.version = v;
            }
        } else if section == "[tools.\"http:openchrono\".platforms]" {
            if line.starts_with("linux-x64") {
                if let Some(u) = extract_toml_quoted_field(line, "url") {
                    pin.linux_url = u;
                }
                if let Some(c) = extract_toml_quoted_field(line, "checksum") {
                    pin.linux_sha256 = c;
                }
            } else if line.starts_with("macos-arm64") {
                if let Some(u) = extract_toml_quoted_field(line, "url") {
                    pin.macos_url = u;
                }
                if let Some(c) = extract_toml_quoted_field(line, "checksum") {
                    pin.macos_sha256 = c;
                }
            }
        }
    }
    if !pin.version.is_empty()
        && !pin.linux_url.is_empty()
        && !pin.linux_sha256.is_empty()
        && !pin.macos_url.is_empty()
        && !pin.macos_sha256.is_empty()
    {
        Some(pin)
    } else {
        None
    }
}

// verus-boundary 74b4856a2e730a6817701708fbd23a0aca3fa68cf2a89459dded49c46c28e89e mechanical: extracts and parses the fenced ```toml `[tools."http:openchrono"]` pin block from `README.md` or `README.zh.md` so each platform URL is paired with the checksum on the same entry.
fn extract_readme_openchrono_pin(markdown: &str) -> Option<ParsedOpenchronoPin> {
    let mut rest = markdown;
    while let Some(open_idx) = rest.find("```toml") {
        let after_tag = &rest[open_idx + "```toml".len()..];
        let Some(nl_idx) = after_tag.find('\n') else {
            break;
        };
        let block_body = &after_tag[nl_idx + 1..];
        let Some(close_idx) = block_body.find("```") else {
            break;
        };
        let snippet = &block_body[..close_idx];
        if snippet.contains("[tools.\"http:openchrono\"]") {
            return parse_openchrono_mise_pin(snippet, false);
        }
        rest = &block_body[close_idx + 3..];
    }
    None
}

// verus-boundary de9dc7b184279b107ba0f2357e6bb777844fcc73b04a115bcdebb28dd4bc8234 mechanical: checks whether a loaded plugin bundle matches an expected `ParsedOpenchronoPin` and `--branch plugin-v{version}` reference across sample TOML, both READMEs, `chrono-harness-ci.md` and sample README.
fn bundle_matches_expected_pins(
    files: &BTreeMap<String, Vec<u8>>,
    expected: &ParsedOpenchronoPin,
) -> bool {
    let Some(sample_txt) = files
        .get(SAMPLE_OPENCHRONO_MISE_FILE)
        .and_then(|b| std::str::from_utf8(b).ok())
    else {
        return false;
    };
    if parse_openchrono_mise_pin(sample_txt, false).as_ref() != Some(expected) {
        return false;
    }
    let Some(en) = files
        .get("README.md")
        .and_then(|b| std::str::from_utf8(b).ok())
    else {
        return false;
    };
    let Some(zh) = files
        .get("README.zh.md")
        .and_then(|b| std::str::from_utf8(b).ok())
    else {
        return false;
    };
    let Some(ci_md) = files
        .get("guidelines/chrono-harness-ci.md")
        .and_then(|b| std::str::from_utf8(b).ok())
    else {
        return false;
    };
    let Some(sample_md) = files
        .get(SAMPLE_BACKEND_README_FILE)
        .and_then(|b| std::str::from_utf8(b).ok())
    else {
        return false;
    };
    let branch_flag = format!("--branch plugin-v{} ", expected.version);
    let http_pin = format!("`http:openchrono` `v{}`", expected.version);
    let en_ok = en.contains(&branch_flag)
        && !en.contains("--branch v")
        && extract_readme_openchrono_pin(en).as_ref() == Some(expected);
    let zh_ok = zh.contains(&branch_flag)
        && !zh.contains("--branch v")
        && extract_readme_openchrono_pin(zh).as_ref() == Some(expected);
    en_ok && zh_ok && ci_md.contains(&http_pin) && sample_md.contains(&http_pin)
}

// verus-boundary 07d0cd132aefdceb0fb96e33922ac823e6ebc7ca2e6877fedeb1720970d04508 Extracts plugin tag references, `http:openchrono` URLs and SHA-256 checksums from the bundle and optional Git checkout (checking SemVer via verified_receipts::parse_release_tag and digest hex via verified_receipts::is_git_commit_oid) and delegates admission to verified_receipts::admit_plugin_release_pins.
fn check_release_pins(
    files: &BTreeMap<String, Vec<u8>>,
    checkout_root: Option<&Path>,
) -> Result<(), String> {
    let sample_txt = std::str::from_utf8(&files[SAMPLE_OPENCHRONO_MISE_FILE])
        .map_err(|_| format!("{SAMPLE_OPENCHRONO_MISE_FILE}: invalid UTF-8"))?;
    let readme_en = std::str::from_utf8(&files["README.md"])
        .map_err(|_| "README.md: invalid UTF-8".to_owned())?;
    let readme_zh = std::str::from_utf8(&files["README.zh.md"])
        .map_err(|_| "README.zh.md: invalid UTF-8".to_owned())?;
    let chrono_ci_md = std::str::from_utf8(&files["guidelines/chrono-harness-ci.md"])
        .map_err(|_| "guidelines/chrono-harness-ci.md: invalid UTF-8".to_owned())?;
    let sample_readme_md = std::str::from_utf8(&files[SAMPLE_BACKEND_README_FILE])
        .map_err(|_| format!("{SAMPLE_BACKEND_README_FILE}: invalid UTF-8"))?;

    let parsed_opt = parse_openchrono_mise_pin(sample_txt, false);
    let pin = parsed_opt.clone().unwrap_or_default();
    let ver = pin.version.as_str();

    let (ver_tag_ok, ver_tag_pre) = parse_release_tag(&format!("v{ver}"));
    let expected_linux_url = format!(
        "https://github.com/ChronoAIProject/OpenChrono/releases/download/v{ver}/openchrono-linux-x86_64"
    );
    let expected_macos_url = format!(
        "https://github.com/ChronoAIProject/OpenChrono/releases/download/v{ver}/openchrono-macos-aarch64"
    );
    let sha_ok = |s: &str| -> bool {
        s.strip_prefix("sha256:")
            .is_some_and(|h| h.len() == 64 && is_git_commit_oid(h))
    };
    let sample_pin_valid = parsed_opt.is_some()
        && ver_tag_ok
        && !ver_tag_pre
        && pin.linux_url == expected_linux_url
        && pin.macos_url == expected_macos_url
        && sha_ok(&pin.linux_sha256)
        && sha_ok(&pin.macos_sha256)
        && pin.linux_sha256 != pin.macos_sha256;

    let branch_flag = format!("--branch plugin-v{ver} ");
    let readme_en_names_plugin_tag = !ver.is_empty() && readme_en.contains(&branch_flag);
    let readme_zh_names_plugin_tag = !ver.is_empty() && readme_zh.contains(&branch_flag);
    let readme_en_avoids_binary_branch_clone = !readme_en.contains("--branch v");
    let readme_zh_avoids_binary_branch_clone = !readme_zh.contains("--branch v");

    let readme_en_pins_match_sample =
        !ver.is_empty() && extract_readme_openchrono_pin(readme_en).as_ref() == Some(&pin);
    let readme_zh_pins_match_sample =
        !ver.is_empty() && extract_readme_openchrono_pin(readme_zh).as_ref() == Some(&pin);

    let http_pin = format!("`http:openchrono` `v{ver}`");
    let guideline_names_pinned_version = !ver.is_empty() && chrono_ci_md.contains(&http_pin);
    let sample_readme_names_pinned_version =
        !ver.is_empty() && sample_readme_md.contains(&http_pin);

    let mut host_mise_matches_sample = true;
    let mut plugin_tag_required = false;
    let mut plugin_tag_present = false;
    let mut plugin_tag_is_annotated = false;
    let mut plugin_tag_pins_match_sample = false;

    if let Some(root) = checkout_root {
        let host_mise_path = root.join(HOST_OPENCHRONO_MISE_FILE);
        if host_mise_path.is_file() {
            host_mise_matches_sample = fs::read_to_string(&host_mise_path)
                .ok()
                .and_then(|t| parse_openchrono_mise_pin(&t, true))
                .as_ref()
                == Some(&pin);
        }

        if root.join(".git").exists() && !ver.is_empty() {
            let binary_tag_ref = format!("refs/tags/v{ver}");
            let plugin_tag_ref = format!("refs/tags/plugin-v{ver}");
            let binary_tag_exists =
                run_git_bytes(root, &["rev-parse", "--verify", "-q", &binary_tag_ref]).is_ok();

            let head_oid = run_git_bytes(root, &["rev-parse", "--verify", "-q", "HEAD"])
                .ok()
                .and_then(|b| std::str::from_utf8(&b).ok().map(|s| s.trim().to_owned()));
            let origin_main_oid = run_git_bytes(
                root,
                &["rev-parse", "--verify", "-q", "refs/remotes/origin/main"],
            )
            .ok()
            .and_then(|b| std::str::from_utf8(&b).ok().map(|s| s.trim().to_owned()));

            let baseline_ref = match (head_oid.as_deref(), origin_main_oid.as_deref()) {
                (Some(h), Some(om)) if h != om => "refs/remotes/origin/main",
                _ => "HEAD^1",
            };
            let baseline_already_pinned = load_release_pin_files(root, baseline_ref)
                .ok()
                .is_some_and(|base_files| bundle_matches_expected_pins(&base_files, &pin));
            plugin_tag_required = binary_tag_exists && baseline_already_pinned;

            plugin_tag_present =
                run_git_bytes(root, &["rev-parse", "--verify", "-q", &plugin_tag_ref]).is_ok();
            if plugin_tag_present {
                plugin_tag_is_annotated = run_git_bytes(root, &["cat-file", "-t", &plugin_tag_ref])
                    .ok()
                    .is_some_and(|b| std::str::from_utf8(&b).ok().map(str::trim) == Some("tag"));
                plugin_tag_pins_match_sample = load_release_pin_files(root, &plugin_tag_ref)
                    .ok()
                    .is_some_and(|tag_files| bundle_matches_expected_pins(&tag_files, &pin));
            }
        }
    }

    let facts = PluginReleasePinFacts {
        sample_pin_valid,
        readme_en_names_plugin_tag,
        readme_zh_names_plugin_tag,
        readme_en_avoids_binary_branch_clone,
        readme_zh_avoids_binary_branch_clone,
        readme_en_pins_match_sample,
        readme_zh_pins_match_sample,
        guideline_names_pinned_version,
        sample_readme_names_pinned_version,
        host_mise_matches_sample,
        plugin_tag_required,
        plugin_tag_present,
        plugin_tag_is_annotated,
        plugin_tag_pins_match_sample,
    };

    if !admit_plugin_release_pins(&facts) {
        if !facts.sample_pin_valid {
            return Err(format!(
                "{SAMPLE_OPENCHRONO_MISE_FILE}: invalid version, release URLs or distinct SHA-256 checksums"
            ));
        }
        if !facts.readme_en_names_plugin_tag || !facts.readme_en_avoids_binary_branch_clone {
            return Err(format!(
                "README.md must clone `--branch plugin-v{ver}` rather than `--branch v*`"
            ));
        }
        if !facts.readme_zh_names_plugin_tag || !facts.readme_zh_avoids_binary_branch_clone {
            return Err(format!(
                "README.zh.md must clone `--branch plugin-v{ver}` rather than `--branch v*`"
            ));
        }
        if !facts.readme_en_pins_match_sample {
            return Err(format!(
                "README.md release version/URLs/checksums do not match {SAMPLE_OPENCHRONO_MISE_FILE}"
            ));
        }
        if !facts.readme_zh_pins_match_sample {
            return Err(format!(
                "README.zh.md release version/URLs/checksums do not match {SAMPLE_OPENCHRONO_MISE_FILE}"
            ));
        }
        if !facts.guideline_names_pinned_version {
            return Err(format!(
                "guidelines/chrono-harness-ci.md must name `http:openchrono` `v{ver}`"
            ));
        }
        if !facts.sample_readme_names_pinned_version {
            return Err(format!(
                "{SAMPLE_BACKEND_README_FILE} must name `http:openchrono` `v{ver}`"
            ));
        }
        if !facts.host_mise_matches_sample {
            return Err(format!(
                "{HOST_OPENCHRONO_MISE_FILE} commented reference pins do not match {SAMPLE_OPENCHRONO_MISE_FILE}"
            ));
        }
        if !facts.plugin_tag_present {
            return Err(format!(
                "Missing annotated Git tag `plugin-v{ver}` matching released CLI `v{ver}` checksums"
            ));
        }
        if !facts.plugin_tag_is_annotated {
            return Err(format!(
                "Git tag `plugin-v{ver}` must be an annotated tag object"
            ));
        }
        return Err(format!(
            "Git tag `plugin-v{ver}` does not contain valid manifests and matching `v{ver}` CLI checksums"
        ));
    }
    Ok(())
}

// verus-boundary 30e8769b8eb96e14832af397f70365474d1030866cbb029d7fb839d697283fac mechanical: loads and validates the complete OpenChrono plugin bundle from disk or a Git commit.
pub fn validate_plugin(
    root: &Path,
    rev: Option<&str>,
) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let files = load_plugin_sources(root, rev)?;
    check_manifests(&files)?;
    check_skills(&files)?;
    check_links(&files)?;
    if rev.is_none() {
        check_documented_proven_functions(&files, root)?;
    }
    check_release_pins(&files, if rev.is_none() { Some(root) } else { None })?;
    Ok(files)
}

// verus-boundary 567413b169654c3d9e7b2ac94b8b9256d9202d5ad7afc0c7b5b2844a29598502 Checks that `skills/*/SKILL.md` on disk matches the registered 8-skill roster via verified_receipts::admit_skill_roster and validates the bundle.
pub fn check_checkout(root: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let skills_dir = root.join("skills");
    let mut found = BTreeSet::new();
    if let Ok(entries) = fs::read_dir(&skills_dir) {
        for ent in entries.flatten() {
            let p = ent.path();
            if p.join("SKILL.md").is_file() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    found.insert(name.to_owned());
                }
            }
        }
    }
    let expected: BTreeSet<String> = SKILLS.iter().map(|s| (*s).to_owned()).collect();
    let diff: Vec<String> = found.symmetric_difference(&expected).cloned().collect();
    if !admit_skill_roster(diff.len()) {
        return Err(format!("Review skill list: {diff:?}"));
    }
    validate_plugin(root, None)
}

// verus-boundary 3b5d3ac19d4170121965a9e2cd0f6652921337aaf540c4bc8310e027fd6e4aca mechanical: encodes sorted plugin entries into a deterministic PKZIP DEFLATE archive with fixed DOS epoch timestamps and `comment`.
pub fn build_deterministic_zip(
    files: &BTreeMap<String, Vec<u8>>,
    comment: &str,
) -> Result<Vec<u8>, String> {
    struct CentralRecord {
        name: Vec<u8>,
        crc32: u32,
        comp_size: u32,
        uncomp_size: u32,
        external_attr: u32,
        local_offset: u32,
    }

    let mut archive = Vec::new();
    let mut central = Vec::with_capacity(files.len());
    const MOD_TIME: u16 = 0;
    const MOD_DATE: u16 = (1 << 5) | 1; // 1980-01-01

    for (name, content) in files {
        let local_offset = archive.len() as u32;
        let crc = crc32fast::hash(content);
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(content)
            .map_err(|e| format!("DEFLATE encode failed for {name}: {e}"))?;
        let compressed = encoder
            .finish()
            .map_err(|e| format!("DEFLATE finish failed for {name}: {e}"))?;

        let name_bytes = name.as_bytes().to_vec();
        let comp_size = compressed.len() as u32;
        let uncomp_size = content.len() as u32;
        let mode: u32 = if name.ends_with(".sh") {
            0o100755
        } else {
            0o100644
        };
        let external_attr = mode << 16;

        // Local file header (0x04034b50)
        archive.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        archive.extend_from_slice(&20u16.to_le_bytes()); // version needed (2.0)
        archive.extend_from_slice(&0u16.to_le_bytes()); // flags
        archive.extend_from_slice(&8u16.to_le_bytes()); // method: DEFLATE
        archive.extend_from_slice(&MOD_TIME.to_le_bytes());
        archive.extend_from_slice(&MOD_DATE.to_le_bytes());
        archive.extend_from_slice(&crc.to_le_bytes());
        archive.extend_from_slice(&comp_size.to_le_bytes());
        archive.extend_from_slice(&uncomp_size.to_le_bytes());
        archive.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes()); // extra len
        archive.extend_from_slice(&name_bytes);
        archive.extend_from_slice(&compressed);

        central.push(CentralRecord {
            name: name_bytes,
            crc32: crc,
            comp_size,
            uncomp_size,
            external_attr,
            local_offset,
        });
    }

    let cd_offset = archive.len() as u32;
    for rec in &central {
        // Central directory file header (0x02014b50)
        archive.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        archive.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes()); // Unix + 2.0
        archive.extend_from_slice(&20u16.to_le_bytes()); // version needed
        archive.extend_from_slice(&0u16.to_le_bytes()); // flags
        archive.extend_from_slice(&8u16.to_le_bytes()); // DEFLATE
        archive.extend_from_slice(&MOD_TIME.to_le_bytes());
        archive.extend_from_slice(&MOD_DATE.to_le_bytes());
        archive.extend_from_slice(&rec.crc32.to_le_bytes());
        archive.extend_from_slice(&rec.comp_size.to_le_bytes());
        archive.extend_from_slice(&rec.uncomp_size.to_le_bytes());
        archive.extend_from_slice(&(rec.name.len() as u16).to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes()); // extra len
        archive.extend_from_slice(&0u16.to_le_bytes()); // file comment len
        archive.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        archive.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        archive.extend_from_slice(&rec.external_attr.to_le_bytes());
        archive.extend_from_slice(&rec.local_offset.to_le_bytes());
        archive.extend_from_slice(&rec.name);
    }
    let cd_size = (archive.len() as u32) - cd_offset;
    let count_u16 = central.len() as u16;
    let comment_bytes = comment.as_bytes();

    // End of central directory record (0x06054b50)
    archive.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes()); // disk number
    archive.extend_from_slice(&0u16.to_le_bytes()); // disk with CD
    archive.extend_from_slice(&count_u16.to_le_bytes());
    archive.extend_from_slice(&count_u16.to_le_bytes());
    archive.extend_from_slice(&cd_size.to_le_bytes());
    archive.extend_from_slice(&cd_offset.to_le_bytes());
    archive.extend_from_slice(&(comment_bytes.len() as u16).to_le_bytes());
    archive.extend_from_slice(comment_bytes);

    Ok(archive)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedZipArchive {
    pub comment: String,
    pub names: Vec<String>,
    pub entries: BTreeMap<String, Vec<u8>>,
}

// verus-boundary 476319f82707378130fa7f9e6c4846a65655c6cf77322ec6cea4bc3d41eac2dd mechanical: decodes and CRC32-verifies a PKZIP DEFLATE archive into `ParsedZipArchive`.
pub fn parse_zip_archive(data: &[u8]) -> Result<ParsedZipArchive, String> {
    if data.len() < 22 {
        return Err("ZIP archive too short".to_owned());
    }
    let mut eocd_pos = None;
    let min_pos = data.len().saturating_sub(65557);
    let mut p = data.len() - 22;
    loop {
        if data[p..p + 4] == 0x0605_4b50u32.to_le_bytes() {
            let c_len = usize::from(u16::from_le_bytes([data[p + 20], data[p + 21]]));
            if p + 22 + c_len == data.len() {
                eocd_pos = Some(p);
                break;
            }
        }
        if p == min_pos {
            break;
        }
        p -= 1;
    }
    let eocd = eocd_pos.ok_or_else(|| "Missing ZIP EOCD record".to_owned())?;
    let total_entries = usize::from(u16::from_le_bytes([data[eocd + 10], data[eocd + 11]]));
    let cd_offset = u32::from_le_bytes([
        data[eocd + 16],
        data[eocd + 17],
        data[eocd + 18],
        data[eocd + 19],
    ]) as usize;
    let comment_len = usize::from(u16::from_le_bytes([data[eocd + 20], data[eocd + 21]]));
    let comment = std::str::from_utf8(&data[eocd + 22..eocd + 22 + comment_len])
        .map_err(|_| "Invalid UTF-8 ZIP comment".to_owned())?
        .to_owned();

    let mut cur = cd_offset;
    let mut names = Vec::with_capacity(total_entries);
    let mut map = BTreeMap::new();

    for _ in 0..total_entries {
        if cur + 46 > eocd || data[cur..cur + 4] != 0x0201_4b50u32.to_le_bytes() {
            return Err("Corrupt central directory entry".to_owned());
        }
        let method = u16::from_le_bytes([data[cur + 10], data[cur + 11]]);
        let expected_crc = u32::from_le_bytes([
            data[cur + 16],
            data[cur + 17],
            data[cur + 18],
            data[cur + 19],
        ]);
        let comp_size = u32::from_le_bytes([
            data[cur + 20],
            data[cur + 21],
            data[cur + 22],
            data[cur + 23],
        ]) as usize;
        let uncomp_size = u32::from_le_bytes([
            data[cur + 24],
            data[cur + 25],
            data[cur + 26],
            data[cur + 27],
        ]) as usize;
        let name_len = usize::from(u16::from_le_bytes([data[cur + 28], data[cur + 29]]));
        let extra_len = usize::from(u16::from_le_bytes([data[cur + 30], data[cur + 31]]));
        let fcomment_len = usize::from(u16::from_le_bytes([data[cur + 32], data[cur + 33]]));
        let local_off = u32::from_le_bytes([
            data[cur + 42],
            data[cur + 43],
            data[cur + 44],
            data[cur + 45],
        ]) as usize;
        let name = std::str::from_utf8(&data[cur + 46..cur + 46 + name_len])
            .map_err(|_| "Invalid UTF-8 ZIP entry name".to_owned())?
            .to_owned();
        cur += 46 + name_len + extra_len + fcomment_len;

        if local_off + 30 > cd_offset
            || data[local_off..local_off + 4] != 0x0403_4b50u32.to_le_bytes()
        {
            return Err("Corrupt local file header".to_owned());
        }
        let l_name_len = usize::from(u16::from_le_bytes([
            data[local_off + 26],
            data[local_off + 27],
        ]));
        let l_extra_len = usize::from(u16::from_le_bytes([
            data[local_off + 28],
            data[local_off + 29],
        ]));
        let payload_start = local_off + 30 + l_name_len + l_extra_len;
        let payload = &data[payload_start..payload_start + comp_size];

        let decoded = if method == 8 {
            let mut dec = DeflateDecoder::new(payload);
            let mut buf = Vec::with_capacity(uncomp_size);
            dec.read_to_end(&mut buf)
                .map_err(|e| format!("DEFLATE decode failed for {name}: {e}"))?;
            buf
        } else if method == 0 {
            payload.to_vec()
        } else {
            return Err(format!("Unsupported ZIP compression method {method}"));
        };
        if decoded.len() != uncomp_size || crc32fast::hash(&decoded) != expected_crc {
            return Err(format!("CRC32 or size mismatch for {name}"));
        }
        names.push(name.clone());
        map.insert(name, decoded);
    }
    Ok(ParsedZipArchive {
        comment,
        names,
        entries: map,
    })
}

// verus-boundary a46c059112a61f93d100c9a27ae39ec0bae641bb0549e63be91dc3b2a74c1e62 Exports the validated `HEAD` commit (verified via verified_receipts::is_git_commit_oid) into a new standalone plugin ZIP archive without overwriting existing files.
pub fn export_plugin(root: &Path, output: &Path) -> Result<usize, String> {
    let rev_bytes = run_git_bytes(root, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    let rev = std::str::from_utf8(&rev_bytes)
        .map_err(|_| "Invalid HEAD commit UTF-8".to_owned())?
        .trim()
        .to_owned();
    if !is_git_commit_oid(&rev) {
        return Err("Invalid HEAD commit OID".to_owned());
    }
    let files = validate_plugin(root, Some(&rev))?;
    let zip_bytes = build_deterministic_zip(&files, &rev)?;
    let mut out_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|e| format!("Cannot create {}: {e}", output.display()))?;
    out_file
        .write_all(&zip_bytes)
        .map_err(|e| format!("Cannot write {}: {e}", output.display()))?;
    println!(
        "Exported {} plugin files from {} to {}",
        files.len(),
        rev,
        output.display()
    );
    Ok(files.len())
}

pub const THIRD_PARTY_LICENSES_FILE: &str = "THIRD_PARTY_LICENSES.md";

pub const LICENSE_PLATFORMS: [&str; 2] = ["x86_64-unknown-linux-gnu", "aarch64-apple-darwin"];

pub const LICENSE_MANIFESTS: [&str; 2] = [
    "crates/openchrono/Cargo.toml",
    "crates/openchrono-tests/Cargo.toml",
];

// verus-boundary 55f5bfaea196fbd542a790f42dfa59dc6a851a8443ac24ba97bf6d2d41a4c081 mechanical: normalizes top-level disjunctive SPDX license clauses into sorted `OR`-joined canonical order while preserving parenthesized compound expressions verbatim.
pub fn normalize_spdx_expression(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('(')
        || trimmed.contains(')')
        || trimmed.contains(" AND ")
    {
        return trimmed.to_owned();
    }
    let clauses: BTreeSet<&str> = if trimmed.contains(" OR ") {
        trimmed
            .split(" OR ")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    } else if trimmed.contains('/') && !trimmed.contains(' ') {
        trimmed
            .split('/')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        return trimmed.to_owned();
    };
    clauses.into_iter().collect::<Vec<&str>>().join(" OR ")
}

// verus-boundary eb92827a3717b0ff23c0a5c74e4735809ce8317cbe9e28f45da4a5777e31e0fb mechanical: runs `cargo metadata --locked --format-version 1 --filter-platform` across registered manifests and target triples to collect resolved external `(crate, version) -> license` entries.
pub fn resolve_locked_third_party_licenses(
    root: &Path,
) -> Result<BTreeMap<(String, String), Option<String>>, String> {
    let root_canon = root
        .canonicalize()
        .map_err(|e| format!("Cannot resolve checkout root {}: {e}", root.display()))?;
    let mut resolved: BTreeMap<(String, String), Option<String>> = BTreeMap::new();

    for manifest_rel in LICENSE_MANIFESTS {
        for platform in LICENSE_PLATFORMS {
            let argv = vec![
                "cargo".to_owned(),
                "metadata".to_owned(),
                "--locked".to_owned(),
                "--format-version".to_owned(),
                "1".to_owned(),
                "--filter-platform".to_owned(),
                platform.to_owned(),
                "--manifest-path".to_owned(),
                manifest_rel.to_owned(),
            ];
            let out = run_bounded_process(
                &argv,
                Some(&root_canon),
                &[],
                Duration::from_secs(120),
                64 * 1024 * 1024,
                4 * 1024 * 1024,
            )?;
            if out.timed_out || out.output_exceeded || out.exit_code != Some(0) {
                return Err(format!(
                    "cargo metadata failed for {manifest_rel} ({platform}): {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            let meta_str = std::str::from_utf8(&out.stdout)
                .map_err(|_| format!("Non-UTF-8 cargo metadata output for {manifest_rel}"))?;
            let meta: Value = serde_json::from_str(meta_str)
                .map_err(|e| format!("Invalid cargo metadata JSON for {manifest_rel}: {e}"))?;

            let node_ids: BTreeSet<&str> = meta
                .get("resolve")
                .and_then(|r| r.get("nodes"))
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    format!("Missing resolve.nodes in cargo metadata for {manifest_rel}")
                })?
                .iter()
                .filter_map(|n| n.get("id").and_then(Value::as_str))
                .collect();

            let packages = meta
                .get("packages")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("Missing packages in cargo metadata for {manifest_rel}"))?;

            for pkg in packages {
                if pkg.get("source").is_none_or(Value::is_null) {
                    continue;
                }
                let Some(id) = pkg.get("id").and_then(Value::as_str) else {
                    continue;
                };
                if !node_ids.contains(id) {
                    continue;
                }
                let name = pkg
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("Package missing name in {manifest_rel}"))?
                    .to_owned();
                let version = pkg
                    .get("version")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("Package {name} missing version in {manifest_rel}"))?
                    .to_owned();
                let lic_opt = pkg
                    .get("license")
                    .and_then(Value::as_str)
                    .map(normalize_spdx_expression)
                    .filter(|s| !s.is_empty());

                let key = (name, version);
                if let Some(existing) = resolved.get(&key) {
                    if existing != &lic_opt {
                        return Err(format!(
                            "Conflicting license declarations for {} {}: {:?} vs {:?}",
                            key.0, key.1, existing, lic_opt
                        ));
                    }
                } else {
                    resolved.insert(key, lic_opt);
                }
            }
        }
    }
    Ok(resolved)
}

// verus-boundary 0fb4b80225b4da3c98dd46ae1d16a382f770af40b8b504af01b6521e825907b0 mechanical: formats the deterministic `THIRD_PARTY_LICENSES.md` document and sorted `(Crate, Version, License(s))` Markdown table from resolved lockfile packages.
pub fn format_third_party_licenses_markdown(
    packages: &BTreeMap<(String, String), Option<String>>,
) -> Result<String, String> {
    let mut out = String::from(
        "# Third-Party Licenses\n\
\n\
Verified by `openchrono kit licenses`, `cargo-deny --locked --config deny.toml --manifest-path crates/openchrono/Cargo.toml check licenses bans sources` and `cargo-deny --locked --config deny.toml --manifest-path crates/openchrono-tests/Cargo.toml check licenses bans sources` against the locked dependency graphs in `crates/openchrono/Cargo.lock` and `crates/openchrono-tests/Cargo.lock` for `x86_64-unknown-linux-gnu` and `aarch64-apple-darwin`.\n\
\n\
> **Vulnerability advisories scope**: `chrono-harness check` runs `cargo-deny --locked --config deny.toml --manifest-path <crate>/Cargo.toml check licenses bans sources` against both committed lockfiles, without the advisory database, so fixed-commit CI receipts never flip on a time-varying external advisory database fetch. Security advisories for `crates/openchrono` and `crates/openchrono-tests` are covered continuously by GitHub Dependabot security alerts and daily `cargo` updates in `.github/dependabot.yml`.\n\
\n\
| Crate | Version | License(s) |\n\
| --- | --- | --- |\n",
    );

    for ((name, version), lic_opt) in packages {
        let Some(lic) = lic_opt.as_deref().filter(|s| !s.is_empty()) else {
            return Err(format!(
                "Resolved crate {name} {version} has no SPDX license expression"
            ));
        };
        out.push_str(&format!("| `{name}` | `{version}` | `{lic}` |\n"));
    }
    Ok(out)
}

// verus-boundary 57fcbbf75bf637b3cff8e8eae4fa73582bb6f88fc0712ce02c2c16e444fbaa7d Validates backtick-delimited `THIRD_PARTY_LICENSES.md` cells via verified_receipts::is_valid_backtick_cell, compares parsed rows against resolved lockfile packages, and delegates admission to verified_receipts::admit_license_inventory.
pub fn verify_third_party_licenses_markdown(
    expected: &BTreeMap<(String, String), Option<String>>,
    markdown: &str,
) -> Result<usize, String> {
    let unlicensed: Vec<String> = expected
        .iter()
        .filter(|(_, lic)| lic.as_deref().is_none_or(str::is_empty))
        .map(|((n, v), _)| format!("{n} {v}"))
        .collect();

    let mut saw_header = false;
    let mut saw_separator = false;
    let mut malformed_rows = 0usize;
    let mut duplicate_rows = 0usize;
    let mut unsorted_rows = 0usize;
    let mut prev_key: Option<(String, String)> = None;
    let mut listed: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut first_row_err: Option<String> = None;

    for raw_line in markdown.lines() {
        let line = raw_line.trim();
        if !saw_header {
            if line == "| Crate | Version | License(s) |" {
                saw_header = true;
            } else if line.starts_with('|') {
                malformed_rows += 1;
                if first_row_err.is_none() {
                    first_row_err = Some(format!(
                        "{THIRD_PARTY_LICENSES_FILE}: unexpected table row before header: {line}"
                    ));
                }
            }
            continue;
        }
        if !saw_separator {
            if line == "| --- | --- | --- |" {
                saw_separator = true;
            } else {
                malformed_rows += 1;
                if first_row_err.is_none() {
                    first_row_err = Some(format!(
                        "{THIRD_PARTY_LICENSES_FILE}: missing separator row after header"
                    ));
                }
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        let inner_opt = line
            .strip_prefix('|')
            .and_then(|s| s.strip_suffix('|'))
            .and_then(|s| {
                let cols: Vec<&str> = s.split('|').collect();
                if cols.len() == 3 {
                    let c0 = cols[0].trim();
                    let c1 = cols[1].trim();
                    let c2 = cols[2].trim();
                    if is_valid_backtick_cell(c0)
                        && is_valid_backtick_cell(c1)
                        && is_valid_backtick_cell(c2)
                    {
                        Some((
                            &c0[1..c0.len() - 1],
                            &c1[1..c1.len() - 1],
                            &c2[1..c2.len() - 1],
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                }
            });
        let Some((name, ver, lic)) = inner_opt else {
            malformed_rows += 1;
            if first_row_err.is_none() {
                first_row_err = Some(format!(
                    "{THIRD_PARTY_LICENSES_FILE}: malformed table row: {line}"
                ));
            }
            continue;
        };
        let key = (name.to_owned(), ver.to_owned());
        if let Some(prev) = &prev_key {
            if &key < prev {
                unsorted_rows += 1;
                if first_row_err.is_none() {
                    first_row_err = Some(format!(
                        "{THIRD_PARTY_LICENSES_FILE}: unsorted row `{} {}` after `{} {}`",
                        key.0, key.1, prev.0, prev.1
                    ));
                }
            }
        }
        prev_key = Some(key.clone());
        if listed.insert(key.clone(), lic.to_owned()).is_some() {
            duplicate_rows += 1;
            if first_row_err.is_none() {
                first_row_err = Some(format!(
                    "{THIRD_PARTY_LICENSES_FILE}: duplicate crate row `{} {}`",
                    key.0, key.1
                ));
            }
        }
    }

    let missing: Vec<String> = expected
        .keys()
        .filter(|k| !listed.contains_key(*k))
        .map(|(n, v)| format!("{n} {v}"))
        .collect();
    let extra: Vec<String> = listed
        .keys()
        .filter(|k| !expected.contains_key(*k))
        .map(|(n, v)| format!("{n} {v}"))
        .collect();
    let mismatched: Vec<String> = listed
        .iter()
        .filter_map(|(k, actual_lic)| {
            let exp_lic = expected.get(k)?.as_deref()?;
            if actual_lic != exp_lic {
                Some(format!(
                    "{} {} (listed `{actual_lic}`, expected `{exp_lic}`)",
                    k.0, k.1
                ))
            } else {
                None
            }
        })
        .collect();

    let facts = LicenseInventoryFacts {
        resolved_packages_nonempty: !expected.is_empty(),
        table_header_present: saw_header && saw_separator,
        unlicensed_packages: unlicensed.len(),
        malformed_table_rows: malformed_rows,
        duplicate_table_rows: duplicate_rows,
        unsorted_table_rows: unsorted_rows,
        missing_packages: missing.len(),
        extra_packages: extra.len(),
        mismatched_licenses: mismatched.len(),
    };

    if !admit_license_inventory(&facts) {
        if !facts.resolved_packages_nonempty {
            return Err("No third-party packages resolved from lockfiles".to_owned());
        }
        if facts.unlicensed_packages > 0 {
            return Err(format!(
                "Packages without SPDX license expressions: {}",
                unlicensed.join(", ")
            ));
        }
        if !facts.table_header_present || facts.malformed_table_rows > 0 {
            return Err(first_row_err.unwrap_or_else(|| {
                format!("{THIRD_PARTY_LICENSES_FILE}: missing or malformed license table")
            }));
        }
        if facts.duplicate_table_rows > 0 || facts.unsorted_table_rows > 0 {
            return Err(first_row_err.unwrap_or_else(|| {
                format!("{THIRD_PARTY_LICENSES_FILE}: duplicate or unsorted license rows")
            }));
        }
        let mut details = Vec::new();
        if !missing.is_empty() {
            details.push(format!("used, not listed: {}", missing.join(", ")));
        }
        if !extra.is_empty() {
            details.push(format!("listed, not used: {}", extra.join(", ")));
        }
        if !mismatched.is_empty() {
            details.push(format!("license mismatch: {}", mismatched.join(", ")));
        }
        return Err(format!(
            "{THIRD_PARTY_LICENSES_FILE} is out of sync with lockfiles ({}); run `openchrono kit licenses --write`",
            details.join("; ")
        ));
    }
    Ok(expected.len())
}

// verus-boundary 4b1a390309e4519e29efa47739965bdacbd15fd1c20fe436518fb66ca26b44d6 mechanical: reads `THIRD_PARTY_LICENSES.md` from `root` and verifies it against the locked Cargo dependency graphs for both supported platforms.
pub fn verify_checkout_licenses(root: &Path) -> Result<usize, String> {
    let expected = resolve_locked_third_party_licenses(root)?;
    let path = root.join(THIRD_PARTY_LICENSES_FILE);
    let markdown =
        fs::read_to_string(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    verify_third_party_licenses_markdown(&expected, &markdown)
}

// verus-boundary 8730738d93ee131479bd528a3fb1e62b59f55f3117710f4908c6f3c76ffa9698 mechanical: regenerates `THIRD_PARTY_LICENSES.md` from the locked Cargo dependency graphs for both supported platforms and re-verifies the written file.
pub fn write_checkout_licenses(root: &Path) -> Result<usize, String> {
    let expected = resolve_locked_third_party_licenses(root)?;
    let rendered = format_third_party_licenses_markdown(&expected)?;
    verify_third_party_licenses_markdown(&expected, &rendered)?;
    let path = root.join(THIRD_PARTY_LICENSES_FILE);
    fs::write(&path, rendered.as_bytes())
        .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    verify_checkout_licenses(root)
}

// verus-boundary 922d26de601722d22d30ce6c107594cb63a0ae1af33a7bb7c29c2049b2f7590e mechanical: parses `openchrono kit <check | licenses [--write] | export OUTPUT | plugin OUTPUT> [--root DIR]` arguments and dispatches validation, license verification or export.
pub fn cli_main(args: &[String]) -> ExitCode {
    let usage = "Usage: openchrono kit <check | licenses [--write] | export OUTPUT.zip | plugin OUTPUT.zip> [--root DIR]";
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{usage}");
        return if args.is_empty() {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        };
    }

    let sub = args[0].as_str();
    let mut root_opt: Option<PathBuf> = None;
    let mut write_flag = false;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 1usize;
    while i < args.len() {
        if args[i] == "--root" {
            let Some(val) = args.get(i + 1) else {
                eprintln!("kit: {usage}");
                return ExitCode::from(2);
            };
            root_opt = Some(PathBuf::from(val));
            i += 2;
        } else if let Some(val) = args[i].strip_prefix("--root=") {
            root_opt = Some(PathBuf::from(val));
            i += 1;
        } else if args[i] == "--write" && sub == "licenses" {
            write_flag = true;
            i += 1;
        } else if args[i].starts_with('-') {
            eprintln!("kit: {usage}");
            return ExitCode::from(2);
        } else {
            positional.push(args[i].clone());
            i += 1;
        }
    }

    let root = match root_opt {
        Some(r) => r,
        None => match std::env::current_dir() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("kit: {e}");
                return ExitCode::from(1);
            }
        },
    };

    let res: Result<(), String> = match (sub, positional.as_slice()) {
        ("check", []) => check_checkout(&root).map(|files| {
            println!(
                "Checked {} workflows, {} plugin manifests and {} plugin files",
                SKILLS.len(),
                MANIFESTS.len(),
                files.len()
            );
        }),
        ("licenses", []) => {
            if write_flag {
                write_checkout_licenses(&root).map(|count| {
                    println!(
                        "Wrote {count} third-party crate licenses to {THIRD_PARTY_LICENSES_FILE}"
                    );
                })
            } else {
                verify_checkout_licenses(&root).map(|count| {
                    println!(
                        "Verified {count} third-party crate licenses across {}",
                        LICENSE_PLATFORMS.join(" and ")
                    );
                })
            }
        }
        ("export" | "plugin", [out_str]) => export_plugin(&root, Path::new(out_str)).map(|_| ()),
        _ => {
            eprintln!("kit: {usage}");
            return ExitCode::from(2);
        }
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("kit: {msg}");
            ExitCode::from(1)
        }
    }
}
