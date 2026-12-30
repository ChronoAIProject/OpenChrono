//! Rules section of `openchrono frontend-scan`: the written rules, the lint and type
//! settings, the checks that CI runs for this app, and where the test files lie.

use crate::frontend_scan::{Tree, git_text, read_text};
use crate::frontend_text::{
    Doc, Pat, base_name, code_list, count_in, dir_name, extension, find_from, join_normal,
    last_before, line, most_common, next_word_after_space, skip_spaces, table, word_at,
    word_ranges,
};
use crate::verified_frontend::is_word_byte;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Documents that usually hold the written rules of a repository. Of two names for one
/// file the later one is shown.
const RULE_DOCUMENTS: [&str; 7] = [
    "CLAUDE.md",
    "AGENTS.md",
    "CONTRIBUTING.md",
    "ARCHITECTURE.md",
    ".cursorrules",
    "docs/ARCHITECTURE.md",
    "docs/architecture.md",
];

/// Lint rules about imports and effects that are named as they stand.
const IMPORT_RULES: [&str; 7] = [
    "no-restricted-imports",
    "no-restricted-paths",
    "no-restricted-syntax",
    "no-cycle",
    "noRestrictedImports",
    "exhaustive-deps",
    "react-compiler",
];

/// Lint rules named by their start. The name goes on over word bytes, and over `-` where
/// the second value is true.
const IMPORT_RULE_STARTS: [(&str, bool); 2] = [("boundaries/", true), ("import-boundar", false)];

const TYPE_ESCAPES: [&str; 3] = ["@ts-ignore", "@ts-expect-error", "@ts-nocheck"];

const LINT_ESCAPES: [&str; 6] = [
    "eslint-disable",
    "eslint-ignore",
    "biome-disable",
    "biome-ignore",
    "oxlint-disable",
    "oxlint-ignore",
];

/// Programs that start a check in a workflow line.
const CHECK_TOOLS: [&str; 12] = [
    "npm",
    "pnpm",
    "yarn",
    "bun",
    "npx",
    "node",
    "make",
    "turbo",
    "nx",
    "vitest",
    "jest",
    "playwright",
];

/// What has to follow the program in the same line.
const CHECK_WORDS: [&str; 9] = [
    "lint",
    "test",
    "tsc",
    "type",
    "playwright",
    "cypress",
    "check",
    "e2e",
    "coverage",
];

const SCRIPT_WORDS: [&str; 5] = ["lint", "test", "type", "check", "e2e"];

const TEST_RUNNERS: [&str; 6] = ["playwright", "vitest", "jest", "cypress", "wdio", "detox"];

const TEST_SETTINGS: [&str; 2] = ["testDir", "testMatch"];

const CONFIG_EXTENSIONS: [&str; 6] = ["js", "ts", "mjs", "mts", "cjs", "cts"];

const SUPPORT_MARKS: [&str; 5] = ["setup.", "mock.", "helper.", "util.", "utils."];

const BUILD_TOOLS: [&str; 7] = [
    "babel", "metro", "webpack", "rollup", "postcss", "tailwind", "eslint",
];

const TEST_FILE_MARKS: [&str; 5] = [".test.", ".spec.", ".check.", ".cy.", ".e2e."];

/// Names that end a test folder, tried in this order after `e2e…`.
const TEST_FOLDER_ENDS: [&str; 5] = ["cypress", "playwright", "__tests__", "tests", "test"];

/// Workflow steps listed at most.
const STEPS_SHOWN: usize = 40;

/// Characters kept of one workflow step.
const STEP_CHARS: usize = 120;

/// Characters read from the start of a configuration file.
const CONFIG_HEAD_CHARS: usize = 20_000;

/// Unnamed test configurations listed at most.
const UNNAMED_SHOWN: usize = 12;

/// What the CI workflows of the repository say.
struct Workflows {
    /// The text of all workflow files, joined in the order of their names.
    text: String,
    /// The check steps of the workflows that mention this app, in the order found, each
    /// with the names of the files that hold it.
    steps: Vec<(String, BTreeSet<String>)>,
}

// verus-boundary 147a12dff44540d563d6d56f7d8626cabcf76a01ad2062e4ba983f77c0843147 mechanical: reads the names in one directory and collects them sorted, or nothing when the directory cannot be read.
fn sorted_names(directory: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

// verus-boundary cad3c022bf397f7973e0e8bafb4029b2afc8db1cef2e883348e5f9fdd5b84269 mechanical: converts an absolute path into the path relative to a base directory, with `..` for each part of the base that the path leaves.
fn relative_to(path: &Path, base: &Path) -> String {
    let parts: Vec<String> = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    let base_parts: Vec<String> = base
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    let shared = parts
        .iter()
        .zip(&base_parts)
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative: Vec<String> = vec!["..".to_owned(); base_parts.len() - shared];
    relative.extend(parts[shared..].iter().cloned());
    if relative.is_empty() {
        ".".to_owned()
    } else {
        relative.join("/")
    }
}

// verus-boundary 311a714060f8155875d7a2eeb32a5aaf9a460d5b4165915fa98ce29c44b7847e mechanical: reads the top-level directory of the Git checkout that holds the front end, and returns the front end itself outside a checkout.
fn repository_dir(root: &Path) -> PathBuf {
    let printed = git_text(root, &["rev-parse", "--show-toplevel"]).unwrap_or_default();
    let printed = printed.trim();
    if printed.is_empty() {
        root.to_path_buf()
    } else {
        PathBuf::from(printed)
    }
}

// verus-boundary ec67f4a6dbc597f8ad57a45eb0e7c9af7a82a745b230ae669cf5b8067496c143 mechanical: checks which of the usual rule documents exist in the given directories, collects one path for each file on disk and returns the paths sorted.
fn rule_documents(places: &[(PathBuf, String)]) -> Vec<String> {
    let mut by_file: BTreeMap<(u64, u64), String> = BTreeMap::new();
    for (directory, relative) in places {
        for name in RULE_DOCUMENTS {
            let Ok(meta) = fs::metadata(directory.join(name)) else {
                continue;
            };
            if meta.is_file() {
                by_file.insert((meta.dev(), meta.ino()), join_normal(relative, name));
            }
        }
    }
    let mut documents: Vec<String> = by_file.into_values().collect();
    documents.sort();
    documents
}

// verus-boundary 1be15bbec20bb5ef93a8acf12bb528f04cfd252a329e280b7eecb30f6d0063ea mechanical: checks whether a file name is one that ESLint, Biome, Oxlint or dependency-cruiser reads its configuration from.
fn is_lint_config_name(name: &str) -> bool {
    name.strip_prefix('.').unwrap_or(name).starts_with("eslint")
        || name == "biome.json"
        || name == "biome.jsonc"
        || name.starts_with(".oxlintrc")
        || name.starts_with(".dependency-cruiser")
}

// verus-boundary e0cd0fda591021a0fb7bac1642da1092bccd6751bcfe19778f23d32b4944fb6e mechanical: collects the lint configuration files of the given directories as relative and absolute paths, sorted.
fn lint_configs(places: &[(PathBuf, String)]) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for (directory, relative) in places {
        for name in sorted_names(directory) {
            let path = directory.join(&name);
            if is_lint_config_name(&name) && path.is_file() {
                found.push((join_normal(relative, &name), path));
            }
        }
    }
    found.sort();
    found
}

// verus-boundary ee3a251657ec2aa8a68e4f631f6458e1ad0aed8eefb56cac33eea406a90c3e6d mechanical: scans for the end of an import rule name that starts at this offset, and returns the offset itself when none starts there.
fn import_rule_end(bytes: &[u8], at: usize) -> usize {
    let rest = &bytes[at..];
    for name in IMPORT_RULES {
        if rest.starts_with(name.as_bytes()) {
            return at + name.len();
        }
    }
    for (start, with_dash) in IMPORT_RULE_STARTS {
        if rest.starts_with(start.as_bytes()) {
            let named = at + start.len();
            let mut end = named;
            while end < bytes.len()
                && (is_word_byte(bytes[end]) || (with_dash && bytes[end] == b'-'))
            {
                end += 1;
            }
            if end > named {
                return end;
            }
        }
    }
    at
}

// verus-boundary 1c9a9b6de6afed8697097f31af72f65a3dcc62f283ff1e940aa46fe0d3107e35 mechanical: scans a lint configuration from left to right and collects the import rule names in it.
fn collect_import_rules(text: &str, found: &mut BTreeSet<String>) {
    let bytes = text.as_bytes();
    let mut at = 0usize;
    while at < bytes.len() {
        let end = import_rule_end(bytes, at);
        if end > at {
            found.insert(String::from_utf8_lossy(&bytes[at..end]).into_owned());
            at = end;
        } else {
            at += 1;
        }
    }
}

// verus-boundary 5d0f7e6ced6177c5e4aa1c335da4c719a4f4e675e202ada5e4687954268ed4a2 mechanical: scans a TypeScript configuration for `"strict"`, a colon and `true` with any white space between them.
fn sets_strict(text: &str) -> bool {
    let bytes = text.as_bytes();
    let key = b"\"strict\"";
    let mut from = 0usize;
    while let Some(at) = find_from(bytes, from, key) {
        let colon = skip_spaces(bytes, at + key.len());
        if bytes.get(colon) == Some(&b':')
            && bytes[skip_spaces(bytes, colon + 1)..].starts_with(b"true")
        {
            return true;
        }
        from = at + 1;
    }
    false
}

// verus-boundary d5d04d0980198b2d66f8556ecece45244d34ffca3f682f126ee5a18c7594c568 mechanical: reads every `tsconfig*` of the front end and checks whether one of them sets `strict`.
fn strict_is_on(root: &Path) -> bool {
    sorted_names(root)
        .iter()
        .filter(|name| name.starts_with("tsconfig"))
        .any(|name| sets_strict(&read_text(&root.join(name))))
}

// verus-boundary 2dc22f129ff0971ef43386cc958462e6f53ca69338b42b11ce9389d77b558cb5 mechanical: scans the words of one file and counts each `any` that follows a colon, `<` or the word `as`, and the word `asany`.
fn count_loose_any(doc: &Doc) -> usize {
    let bytes = doc.text.as_bytes();
    let mut count = 0usize;
    for index in 0..doc.words.len() {
        let word = word_at(doc, index);
        if word == "asany" {
            count += 1;
        } else if word == "any" {
            let after_mark = last_before(bytes, doc.words[index].0)
                .is_some_and(|at| bytes[at] == b':' || bytes[at] == b'<');
            let after_as = index > 0
                && word_at(doc, index - 1) == "as"
                && next_word_after_space(doc, index - 1);
            if after_mark || after_as {
                count += 1;
            }
        }
    }
    count
}

// verus-boundary 211bb6fbb78e9e18c015ead73076783718d59278669040c38d4c8dc037373b96 mechanical: scans one text and counts the occurrences of each of the given texts.
fn count_texts(text: &str, texts: &[&str]) -> usize {
    texts
        .iter()
        .map(|wanted| text.matches(wanted).count())
        .sum()
}

// verus-boundary de1a2f9ce7d29fc7c8e38f3d8c068443b82a78f3d12455e9d37216c34cdb2bd1 mechanical: scans a text for a name that stands apart, with no word byte and none of the joining bytes directly before or after it.
fn names_apart(text: &str, name: &str, joiners: &[u8]) -> bool {
    let bytes = text.as_bytes();
    let mut from = 0usize;
    while let Some(at) = find_from(bytes, from, name.as_bytes()) {
        let end = at + name.len();
        let joined_before =
            at > 0 && (is_word_byte(bytes[at - 1]) || joiners.contains(&bytes[at - 1]));
        let joined_after =
            end < bytes.len() && (is_word_byte(bytes[end]) || joiners.contains(&bytes[end]));
        if !joined_before && !joined_after {
            return true;
        }
        from = at + 1;
    }
    false
}

// verus-boundary 68fbb0e2edec0e5359f9f5467288d73167014c185d18011a33b46de4c19b91da mechanical: scans one workflow line for the first word that names a package manager or test program and checks whether a check word follows it.
fn runs_a_check(text: &str) -> bool {
    for (start, end) in word_ranges(text) {
        if CHECK_TOOLS.contains(&&text[start..end]) {
            let rest = &text[end..];
            return CHECK_WORDS.iter().any(|word| rest.contains(word));
        }
    }
    false
}

// verus-boundary de085c1e665bc4a1c795e3aed33ddbd64376715462a9bc40fc628f50d8c12245 mechanical: extracts the command of a trimmed workflow line by dropping a leading `run:` with its list dash, and keeps the first characters.
fn step_text(stripped: &str) -> String {
    let after_dash = stripped.strip_prefix('-').map_or(stripped, str::trim_start);
    let command = after_dash
        .strip_prefix("run:")
        .map_or(stripped, str::trim_start);
    command.chars().take(STEP_CHARS).collect()
}

// verus-boundary 9087c55a70af2a8658f09b317a07835b88196c1b7e08bf2b5c4c249dec2a5897 mechanical: reads the workflow files of the repository in the order of their names, joins their text and collects the check lines of the files that mention the app.
fn read_workflows(repo_dir: &Path, app: &str) -> Workflows {
    let directory = repo_dir.join(".github").join("workflows");
    let mut text = String::new();
    let mut steps: Vec<(String, BTreeSet<String>)> = Vec::new();
    let mut position: BTreeMap<String, usize> = BTreeMap::new();
    for name in sorted_names(&directory) {
        let body = read_text(&directory.join(&name));
        text.push_str(&body);
        if app != "." && !names_apart(&body, app, b"-") {
            continue;
        }
        for row in body.split('\n') {
            let stripped = row.trim();
            let no_command = stripped.starts_with('#')
                || stripped.starts_with("- name")
                || stripped.starts_with("name:");
            if no_command || !runs_a_check(row) {
                continue;
            }
            let step = step_text(stripped);
            let index = match position.get(&step) {
                Some(index) => *index,
                None => {
                    position.insert(step.clone(), steps.len());
                    steps.push((step, BTreeSet::new()));
                    steps.len() - 1
                }
            };
            steps[index].1.insert(name.clone());
        }
    }
    Workflows { text, steps }
}

// verus-boundary 85eb8df850e0d601280be934bb016fbc5449b2a5f5a593dcc30bab998cc8c0d1 mechanical: scans a JSON string from its opening quote to the offset after its closing quote, stepping over escaped bytes.
fn string_end(bytes: &[u8], open: usize) -> usize {
    let mut at = open + 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
    bytes.len()
}

// verus-boundary f9f091c5e271eafaf30b34a0c017670b7220d58eaee12c9e94d24e87d2cc1d90 mechanical: scans the text of package.json and collects the keys of its top-level `scripts` object in the order of the file.
fn script_names_in_file_order(raw: &str) -> Vec<String> {
    let bytes = raw.as_bytes();
    let mut names: Vec<String> = Vec::new();
    let mut depth = 0usize;
    let mut scripts_follow = false;
    let mut inside = false;
    let mut at = 0usize;
    while at < bytes.len() {
        let byte = bytes[at];
        if byte == b'"' {
            let end = string_end(bytes, at);
            if bytes.get(skip_spaces(bytes, end)) == Some(&b':') {
                let key: Option<String> = serde_json::from_str(&raw[at..end]).ok();
                if depth == 1 {
                    scripts_follow = key.as_deref() == Some("scripts");
                } else if depth == 2 && inside {
                    names.extend(key.filter(|key| !names.contains(key)));
                }
            }
            at = end;
            continue;
        }
        if byte == b'{' || byte == b'[' {
            if depth == 1 {
                inside = scripts_follow && byte == b'{';
                scripts_follow = false;
                if inside {
                    names.clear();
                }
            }
            depth += 1;
        } else if byte == b'}' || byte == b']' {
            depth = depth.saturating_sub(1);
            if depth == 1 {
                inside = false;
            }
        }
        at += 1;
    }
    names
}

// verus-boundary 2197a584d4733827ab0b68fc8ad863ab5a6b47bbb46e6af60e1d9b2e7ef6d279 mechanical: reads the scripts of package.json as names and commands in the order of the file.
fn package_scripts(tree: &Tree) -> Vec<(String, String)> {
    let Some(entries) = tree.package.get("scripts").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut names = script_names_in_file_order(&read_text(&tree.root.join("package.json")));
    names.retain(|name| entries.contains_key(name));
    for name in entries.keys() {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names
        .into_iter()
        .map(|name| {
            let command = entries
                .get(&name)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            (name, command)
        })
        .collect()
}

// verus-boundary 3db0c54fbfaddec1325f5d1db067b859a4ed413d4471a4d8f8bf82a6bfe487be mechanical: checks whether a path ends like a script configuration: `.config.` before a script extension, or a plain file name that holds the name of a test runner.
fn has_test_config_name(path: &str) -> bool {
    let name = base_name(path);
    let ending = extension(path);
    if !CONFIG_EXTENSIONS.contains(&ending) {
        return false;
    }
    let stem = &name[..name.len() - ending.len() - 1];
    let plain = name
        .bytes()
        .all(|byte| is_word_byte(byte) || byte == b'.' || byte == b'-');
    stem.ends_with(".config") || (plain && TEST_RUNNERS.iter().any(|runner| stem.contains(runner)))
}

// verus-boundary 2432335dd82d53d8bad3e8feb93f5e7d20e73add82ea87777f484ac5f4a381ed mechanical: checks whether a path names a setup, mock or helper file, or lies in or is a file that starts with the name of a build tool.
fn is_support_or_build_file(path: &str) -> bool {
    SUPPORT_MARKS.iter().any(|mark| path.contains(mark))
        || path
            .split('/')
            .any(|part| BUILD_TOOLS.iter().any(|tool| part.starts_with(tool)))
}

// verus-boundary 185e031d169ccadf14fe4a758e8e82ba2ecb8a88558bb018de589eb5b598be1b mechanical: checks whether a path, or the start of the file that it names, reads like a test configuration: a test runner or one of its settings is named.
fn names_test_runner(root: &Path, path: &str) -> bool {
    let wanted = || TEST_RUNNERS.iter().chain(TEST_SETTINGS.iter());
    if wanted().any(|word| path.contains(word)) {
        return true;
    }
    let text = read_text(&root.join(path));
    let end = text
        .char_indices()
        .nth(CONFIG_HEAD_CHARS)
        .map_or(text.len(), |(at, _)| at);
    let head = &text[..end];
    wanted().any(|word| head.contains(word))
}

// verus-boundary c2bd98799f4167174a3b3a33d136f6ca4b843879138cdcd387841acd91b3cb3e mechanical: spawns `git grep` for a file name in the repository and checks whether a tracked file other than Markdown, any package.json and the file itself holds it.
fn is_named_elsewhere(repo_dir: &Path, name: &str, own: &str) -> bool {
    let hits = git_text(
        repo_dir,
        &[
            "grep",
            "--no-color",
            "-l",
            "-z",
            "-F",
            "-e",
            name,
            "--",
            ".",
            ":!*.md",
        ],
    )
    .unwrap_or_default();
    hits.split('\0')
        .any(|hit| !hit.is_empty() && hit != own && !hit.ends_with("package.json"))
}

// verus-boundary b1eea895666c3986196010e3f9d5d30c22c38581e2cae405808c7abdf761ab93 mechanical: scans for the end of a test folder name that starts at this offset and reaches the end of its path part.
fn test_folder_end(bytes: &[u8], at: usize) -> Option<usize> {
    let rest = &bytes[at..];
    let closes = |end: usize| end == bytes.len() || bytes[end] == b'/';
    if rest.starts_with(b"e2e") {
        let mut end = at + 3;
        while end < bytes.len() && (is_word_byte(bytes[end]) || bytes[end] == b'-') {
            end += 1;
        }
        if closes(end) {
            return Some(end);
        }
    }
    TEST_FOLDER_ENDS
        .iter()
        .filter(|name| rest.starts_with(name.as_bytes()))
        .map(|name| at + name.len())
        .find(|end| closes(*end))
}

// verus-boundary e7434e95534703762de5349d0c3eaaeb6b83e838696892d39f0bcf03f94c5336 mechanical: extracts the shortest start of a directory path that ends with a test folder name, or nothing when the path holds none.
fn test_folder(directory: &str) -> Option<&str> {
    let bytes = directory.as_bytes();
    (0..bytes.len())
        .find_map(|at| test_folder_end(bytes, at))
        .map(|end| &directory[..end])
}

// verus-boundary df634d3a65a2293f35b4d7f599aea4b09a4064325671452033c3efcf7e45b4be mechanical: formats the written rules, the lint configuration with its import rules, and the counts of loose types and switched-off checks in the source.
fn render_settings(tree: &Tree, places: &[(PathBuf, String)], out: &mut String) {
    line(
        out,
        &format!(
            "- Written rules to compare with the code: {}",
            code_list(&rule_documents(places), "none found")
        ),
    );
    let configs = lint_configs(places);
    let mut rules: BTreeSet<String> = BTreeSet::new();
    for (_, path) in &configs {
        collect_import_rules(&read_text(path), &mut rules);
    }
    let shown: Vec<String> = configs
        .iter()
        .map(|(relative, _)| relative.clone())
        .collect();
    let rules: Vec<String> = rules.into_iter().collect();
    let rules = if rules.is_empty() {
        "none".to_owned()
    } else {
        rules.join(", ")
    };
    line(
        out,
        &format!(
            "- Lint config: {}. Rules about imports: {}",
            code_list(&shown, "none found"),
            rules
        ),
    );
    let loose = count_in(
        tree.code.values().map(|file| &file.doc),
        &[Pat::Custom(count_loose_any)],
    )
    .0;
    let mut type_escapes = 0usize;
    let mut lint_escapes = 0usize;
    for file in tree.code.values() {
        type_escapes += count_texts(&file.raw, &TYPE_ESCAPES);
        lint_escapes += count_texts(&file.raw, &LINT_ESCAPES);
    }
    let strict = if strict_is_on(&tree.root) {
        "on"
    } else {
        "not found"
    };
    line(
        out,
        &format!(
            "- Type checking: `strict` {strict}. In source: {loose} `any`, {type_escapes} ts-ignore/expect-error, {lint_escapes} lint-disable comments."
        ),
    );
}

// verus-boundary be685ba1558dff0a7498005f40cc22e7bbd49a41c0d5cf0bfb962afb7ef0769b mechanical: formats the check scripts of package.json and the list of check steps found in the workflows.
fn render_checks(scripts: &[(String, String)], workflows: &Workflows, out: &mut String) {
    let checks: Vec<String> = scripts
        .iter()
        .filter(|(name, _)| SCRIPT_WORDS.iter().any(|word| name.contains(word)))
        .map(|(name, _)| name.clone())
        .collect();
    line(out, &format!("- Scripts: {}\n", code_list(&checks, "none")));
    line(
        out,
        &format!(
            "Checks in CI workflows that mention this app ({}; other CI systems are not read):\n",
            workflows.steps.len()
        ),
    );
    if workflows.steps.is_empty() {
        line(out, "_none found_\n");
        return;
    }
    for (step, files) in workflows.steps.iter().take(STEPS_SHOWN) {
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        line(out, &format!("- `{}` ({})", step, files.join(", ")));
    }
    line(out, "");
}

// verus-boundary cb0caa99219e2732be1754b5230474a5fa729f3c8122b1b1fc3f3d33771a5398 mechanical: filters the tracked paths down to test configurations, checks each against the workflows, the called scripts and `git grep`, and formats those that nothing names.
fn render_test_configs(
    tree: &Tree,
    repo_dir: &Path,
    app: &str,
    workflows: &Workflows,
    scripts: &[(String, String)],
    out: &mut String,
) {
    let configs: Vec<&String> = tree
        .every
        .iter()
        .filter(|path| {
            has_test_config_name(path)
                && !is_support_or_build_file(path)
                && names_test_runner(&tree.root, path)
        })
        .collect();
    if configs.is_empty() {
        return;
    }
    let commands: Vec<&str> = scripts
        .iter()
        .filter(|(name, _)| names_apart(&workflows.text, name, b":-"))
        .map(|(_, command)| command.as_str())
        .collect();
    let called = format!("{}{}", workflows.text, commands.join(" "));
    let unnamed: Vec<String> = configs
        .iter()
        .filter(|path| {
            let name = base_name(path);
            !called.contains(name) && !is_named_elsewhere(repo_dir, name, &join_normal(app, path))
        })
        .take(UNNAMED_SHOWN)
        .map(|path| (*path).clone())
        .collect();
    line(
        out,
        &format!(
            "- Test configurations: {}. Named nowhere in the repository: {}. A default name such as `jest.config.js` is found without being named. A config that is named may still not run in CI, so compare the folders below with the workflows.\n",
            configs.len(),
            code_list(&unnamed, "none")
        ),
    );
}

// verus-boundary 4131a403a32a5ca15d8adc38cfdc90682ebb09abd71f877c2082c8a992f7b37a mechanical: collects the test files by the test folder in their path and formats the folders with the most files as a table.
fn render_test_folders(tree: &Tree, top: usize, out: &mut String) {
    let mut folders: BTreeMap<String, usize> = BTreeMap::new();
    for path in tree.tests.keys() {
        if TEST_FILE_MARKS.iter().any(|mark| path.contains(mark)) {
            let folder = test_folder(dir_name(path)).unwrap_or("beside the source");
            *folders.entry(folder.to_owned()).or_insert(0) += 1;
        }
    }
    let rows: Vec<Vec<String>> = most_common(&folders, top)
        .into_iter()
        .map(|(folder, files)| vec![folder, files.to_string()])
        .collect();
    line(
        out,
        "Test files by folder (compare with the suites CI runs):\n",
    );
    line(out, &table(&rows, &["folder", "test files"]));
}

// verus-boundary 1f7719f585afe4fa195117bc8cd9ecf005b503d121395d7843e636982d785ffa mechanical: reads the rule documents, lint and type settings, workflows, scripts and test files of the front end and writes the rules section of the report.
pub fn render(tree: &Tree, top: usize, out: &mut String) {
    line(out, "## 4. Rules, and whether anything enforces them\n");
    let repo_dir = repository_dir(&tree.root);
    let app = relative_to(&tree.root, &repo_dir);
    let mut places: Vec<(PathBuf, String)> = vec![(tree.root.clone(), app.clone())];
    if app != "." {
        places.push((repo_dir.clone(), ".".to_owned()));
    }
    render_settings(tree, &places, out);
    let workflows = read_workflows(&repo_dir, &app);
    let scripts = package_scripts(tree);
    render_checks(&scripts, &workflows, out);
    render_test_configs(tree, &repo_dir, &app, &workflows, &scripts, out);
    render_test_folders(tree, top, out);
}
