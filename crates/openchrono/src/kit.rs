//! Standalone OpenChrono multi-client plugin validator and reproducible ZIP exporter
//! (`openchrono kit check | export | plugin`).

use crate::json_strict::parse_json_strict;
use crate::process_runner::run_bounded_process;
use crate::verified_receipts::is_git_commit_oid;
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

pub const FORBIDDEN_HOST_PATHS: [&str; 5] = [
    ".agents",
    ".claude",
    "AGENTS.md",
    "CLAUDE.md",
    ".openchrono",
];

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

// verus-boundary 0b559b3ffb771fee7cdfab8e5c11767cf61cc9743962da52ff89da8a32b3e900 mechanical: iterates the registered manifests, guidelines and skill directories to build the ordered list of files shipped in the standalone OpenChrono plugin bundle.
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

// verus-boundary f8d67d24edf06cabb657a6d5f4847f91b6312760012122611ade01ec8812c618 mechanical: iterates heading characters to format GitHub's Markdown anchor slug (lowercased, punctuation stripped, spaces converted to hyphens).
pub fn heading_anchor(heading: &str) -> String {
    let mut out = String::new();
    for ch in heading.trim().chars() {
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

// verus-boundary 95c2fe55b1b188e22458911034d0b1ed4633dfb5f343bdfc36ad9084c5648721 mechanical: checks all relative Markdown links and `#heading` anchors across the plugin bundle.
fn check_links(files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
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
                return Err(format!(
                    "{path}: link outside plugin or missing file: {href}"
                ));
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
                        return Err(format!("{path}: missing heading: {href}"));
                    }
                }
            }
        }
    }
    Ok(())
}

// verus-boundary e85f97ba8be6450de7a120deb328d865da99cc9db3c549941c7e3f8df4a5cc33 mechanical: validates Agent Plugins 1.0.0 `plugin.json`, `.claude-plugin/*` and `plugins/marketplace.json` manifests.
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

    if root_manifest.get("$schema").and_then(Value::as_str)
        != Some("https://agent-plugins.org/schemas/1.0.0/plugin.schema.json")
    {
        return Err("plugin.json must declare the Agent Plugins 1.0.0 $schema".to_owned());
    }
    let Some(version) = root_manifest
        .get("version")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Err("plugin.json must declare name 'openchrono' and a version string".to_owned());
    };
    if root_manifest.get("name").and_then(Value::as_str) != Some("openchrono") {
        return Err("plugin.json must declare name 'openchrono' and a version string".to_owned());
    }
    if claude_manifest.get("name").and_then(Value::as_str) != Some("openchrono")
        || claude_manifest.get("version").and_then(Value::as_str) != Some(version)
    {
        return Err(
            ".claude-plugin/plugin.json must match plugin.json name and version".to_owned(),
        );
    }
    let Some(claude_plugins) = claude_mp.get("plugins").and_then(Value::as_array) else {
        return Err(
            ".claude-plugin/marketplace.json must declare one openchrono plugin".to_owned(),
        );
    };
    if claude_plugins.len() != 1 {
        return Err(
            ".claude-plugin/marketplace.json must declare one openchrono plugin".to_owned(),
        );
    }
    if claude_plugins[0].get("name").and_then(Value::as_str) != Some("openchrono")
        || claude_plugins[0].get("source").and_then(Value::as_str) != Some("./")
    {
        return Err(".claude-plugin/marketplace.json must target root './'".to_owned());
    }
    let Some(codex_plugins) = codex_mp.get("plugins").and_then(Value::as_array) else {
        return Err("plugins/marketplace.json must declare one openchrono plugin".to_owned());
    };
    if codex_plugins.len() != 1 {
        return Err("plugins/marketplace.json must declare one openchrono plugin".to_owned());
    }
    if codex_plugins[0].get("name").and_then(Value::as_str) != Some("openchrono")
        || codex_plugins[0].get("source") != Some(&json!({"source": "local", "path": "./"}))
    {
        return Err("plugins/marketplace.json must target local root './'".to_owned());
    }
    Ok(())
}

// verus-boundary a5efb20871ffb7a74b00fca4f513b008c3e9056a58550808a5f9f64476cfaf2e mechanical: validates bilingual README cross-links, Chrono Harness link, guideline links and all 8 `SKILL.md` frontmatters.
fn check_skills(files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let readme_en = std::str::from_utf8(&files["README.md"])
        .map_err(|_| "README.md: invalid UTF-8".to_owned())?;
    let readme_zh = std::str::from_utf8(&files["README.zh.md"])
        .map_err(|_| "README.zh.md: invalid UTF-8".to_owned())?;

    if !readme_en.contains("[简体中文](README.zh.md)") {
        return Err("README.md must link to README.zh.md".to_owned());
    }
    if !readme_zh.contains("[English](README.md)") {
        return Err("README.zh.md must link to README.md".to_owned());
    }
    if !readme_en.contains("https://github.com/chrono-harness/chrono-harness-main") {
        return Err("README.md must link to Chrono Harness".to_owned());
    }
    if !readme_zh.contains("https://github.com/chrono-harness/chrono-harness-main") {
        return Err("README.zh.md must link to Chrono Harness".to_owned());
    }
    for guideline in GUIDELINES {
        let needle = format!("]({guideline})");
        if !readme_en.contains(&needle) || !readme_zh.contains(&needle) {
            return Err(format!(
                "{guideline}: missing shared guideline link in README.md or README.zh.md"
            ));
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
            return Err(format!(
                "{name}: expected matching name and single-line description"
            ));
        }
        let skill_link = format!("]({path})");
        if !readme_en.contains(&skill_link) || !readme_zh.contains(&skill_link) {
            return Err(format!(
                "{name}: missing workflow link in README.md or README.zh.md"
            ));
        }
        if !text.contains("../../guidelines/") {
            return Err(format!(
                "{name}: expected reference to shared ../../guidelines/"
            ));
        }
    }
    Ok(())
}

// verus-boundary 4641f2273c520c3358ced3502facd68d592156896e6fbd76cf49ebf406925664 mechanical: loads and validates the complete OpenChrono plugin bundle from disk or a Git commit.
pub fn validate_plugin(
    root: &Path,
    rev: Option<&str>,
) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let files = load_plugin_sources(root, rev)?;
    check_manifests(&files)?;
    check_skills(&files)?;
    check_links(&files)?;
    Ok(files)
}

// verus-boundary 8f85d35c2b1e66a22a9dcfa02154177f56a1be48f5eb2a1797584ef5c7b2805a mechanical: checks that `skills/*/SKILL.md` on disk matches the registered 8-skill roster and validates the bundle.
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
    if found != expected {
        let diff: Vec<String> = found.symmetric_difference(&expected).cloned().collect();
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

// verus-boundary bb314787070af0d6111a17b4cf6b2eef5d15c0c1f28f1d10f1c714539011fd1e mechanical: parses `openchrono kit <check | export OUTPUT | plugin OUTPUT> [--root DIR]` arguments and dispatches validation or export.
pub fn cli_main(args: &[String]) -> ExitCode {
    let usage =
        "Usage: openchrono kit <check | export OUTPUT.zip | plugin OUTPUT.zip> [--root DIR]";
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
