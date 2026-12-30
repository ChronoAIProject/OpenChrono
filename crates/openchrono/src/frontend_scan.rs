//! `openchrono frontend-scan`: counts text patterns in the Git history and the source of a
//! front end and prints them as leads for an architecture review.
//!
//! The command reads tracked files and `git` output and writes nothing. Every number is a
//! count of a text pattern, so it is a lead to confirm in the code and never a finding.

use crate::frontend_text::{Doc, code_list, extension, line, line_count, prepare, strip_comments};
use crate::process_runner::run_bounded_process;
use crate::verified_frontend::{
    PathFacts, PathKind, admit_scan_options, area_level, classify_path, is_dominant_directory,
    is_embedded_data,
};
use crate::{frontend_history, frontend_imports, frontend_patterns, frontend_rules};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

pub const USAGE: &str = "Usage: openchrono frontend-scan <frontend-root> [--src DIR] [--days 1..3650] [--top 1..100] [--depth 1|2]";

const CODE_EXTENSIONS: [&str; 14] = [
    "js", "jsx", "ts", "tsx", "mjs", "mjsx", "cjs", "cjsx", "mts", "mtsx", "cts", "ctsx", "vue",
    "svelte",
];

const STYLE_EXTENSIONS: [&str; 5] = ["css", "scss", "sass", "less", "styl"];

const SKIPPED_DIRECTORIES: [&str; 11] = [
    "node_modules",
    "dist",
    "build",
    "out",
    "coverage",
    "vendor",
    ".next",
    ".nuxt",
    ".expo",
    "pods",
    "public",
];

const TEST_DIRECTORIES: [&str; 11] = [
    "__tests__",
    "__mocks__",
    "test",
    "tests",
    "e2e",
    "cypress",
    "playwright",
    "fixture",
    "fixtures",
    "mock",
    "mocks",
];

const TEST_INFIXES: [&str; 6] = [".test.", ".spec.", ".cy.", ".e2e.", ".stories.", ".story."];

/// First-level directories that only group others, so the second level is compared.
const CONTAINERS: [&str; 10] = [
    "features", "feature", "modules", "domains", "apps", "packages", "pages", "views", "screens",
    "app",
];

const UNTRACKED_SKIPPED: [&str; 5] = ["node_modules", ".git", "dist", "build", "coverage"];

const STACK_NAMES: [&str; 43] = [
    "react",
    "react-dom",
    "react-native",
    "expo",
    "vue",
    "svelte",
    "solid-js",
    "@angular/core",
    "next",
    "nuxt",
    "@remix-run/react",
    "vite",
    "webpack",
    "typescript",
    "swr",
    "@apollo/client",
    "axios",
    "redux",
    "@reduxjs/toolkit",
    "react-redux",
    "zustand",
    "jotai",
    "recoil",
    "mobx",
    "valtio",
    "xstate",
    "pinia",
    "vuex",
    "tailwindcss",
    "styled-components",
    "@emotion/react",
    "sass",
    "radix-ui",
    "@mui/material",
    "antd",
    "@chakra-ui/react",
    "react-hook-form",
    "zod",
    "vitest",
    "jest",
    "@playwright/test",
    "cypress",
    "eslint",
];

const STACK_MORE: [&str; 3] = ["@biomejs/biome", "dependency-cruiser", "madge"];

const GIT_TIMEOUT: Duration = Duration::from_secs(120);

const GIT_STDOUT_LIMIT: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanOptions {
    pub root: PathBuf,
    pub src: Option<String>,
    pub days: u32,
    pub top: usize,
    /// 0 lets the scan choose the directory level.
    pub depth: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanMode {
    Help,
    Scan(ScanOptions),
}

/// One source file: the text as tracked, and the same text without comments prepared for
/// counting.
#[derive(Debug, Clone, Default)]
pub struct SourceFile {
    pub raw: String,
    pub doc: Doc,
}

/// Everything the sections read. Paths are relative to `root` and use `/`.
#[derive(Debug, Clone, Default)]
pub struct Tree {
    pub root: PathBuf,
    /// The source directory below `root`, or `.`.
    pub src: String,
    pub depth: u8,
    /// Every tracked path that is not skipped.
    pub every: Vec<String>,
    pub code: BTreeMap<String, SourceFile>,
    pub tests: BTreeMap<String, Doc>,
    pub styles: BTreeMap<String, String>,
    /// Source files left out as embedded data.
    pub data: Vec<String>,
    /// First-level directories that hold more than three tenths of the source files.
    pub dominant: BTreeSet<String>,
    /// `package.json` of `root`, or `null`.
    pub package: Value,
}

// verus-boundary 9d9d2076a03155b4ebc87a8cc4743779b940df91079564f204678f55cb4e129f Parses the arguments of `openchrono frontend-scan` and delegates the admission of days, top and depth to admit_scan_options.
pub fn parse_scan_args(args: &[String]) -> Result<ScanMode, String> {
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        return Ok(ScanMode::Help);
    }
    let mut root: Option<PathBuf> = None;
    let mut src: Option<String> = None;
    let mut days: u32 = 180;
    let mut top: usize = 12;
    let mut depth: u8 = 0;
    let mut at = 0usize;
    while at < args.len() {
        let name = args[at].as_str();
        if name == "--src" || name == "--days" || name == "--top" || name == "--depth" {
            let Some(value) = args.get(at + 1) else {
                return Err(format!("{name} needs a value"));
            };
            match name {
                "--src" => src = Some(value.trim_matches('/').to_owned()),
                "--days" => {
                    days = value
                        .parse()
                        .map_err(|_| "--days needs a whole number".to_owned())?;
                }
                "--top" => {
                    top = value
                        .parse()
                        .map_err(|_| "--top needs a whole number".to_owned())?;
                }
                _ => {
                    depth = match value.as_str() {
                        "1" => 1,
                        "2" => 2,
                        _ => return Err("--depth needs 1 or 2".to_owned()),
                    };
                }
            }
            at += 2;
        } else if name.starts_with('-') {
            return Err(format!("Unknown option {name}"));
        } else if root.is_some() {
            return Err("Pass one frontend root".to_owned());
        } else {
            root = Some(PathBuf::from(name));
            at += 1;
        }
    }
    let Some(root) = root else {
        return Err("Pass the directory that holds the front end's package.json".to_owned());
    };
    if src.as_deref() == Some("") {
        return Err("--src needs a directory below the frontend root".to_owned());
    }
    if !admit_scan_options(days, top, depth) {
        return Err("Pass --days 1 to 3650 and --top 1 to 100".to_owned());
    }
    Ok(ScanMode::Scan(ScanOptions {
        root,
        src,
        days,
        top,
        depth,
    }))
}

// verus-boundary 443d32d6ee79ca58d52511cd870596c5bd9c8e8b5ba8d732c68db6efa78b6717 mechanical: spawns one bounded read-only `git` command in a directory and reads its output, or nothing when it fails, times out or prints too much.
pub fn git_text(dir: &Path, args: &[&str]) -> Option<String> {
    let mut argv = vec![
        "git".to_owned(),
        "-c".to_owned(),
        "core.quotePath=false".to_owned(),
    ];
    argv.extend(args.iter().map(|arg| (*arg).to_owned()));
    let output = run_bounded_process(
        &argv,
        Some(dir),
        &[],
        GIT_TIMEOUT,
        GIT_STDOUT_LIMIT,
        1024 * 1024,
    )
    .ok()?;
    if output.timed_out || output.output_exceeded || output.exit_code != Some(0) {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

// verus-boundary 2c4e9923e1421593eceafa92c824d63fdd1beb2328fcc6a6df6bb61acab203ba mechanical: reads one file as text, converting invalid UTF-8, and returns an empty text when it cannot be read.
pub fn read_text(path: &Path) -> String {
    fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

// verus-boundary c78604712ed93dd3e4be76155b1850c33303bc8bc3f8a6330fce5452e10dda04 mechanical: walks a directory that is not a Git checkout and collects its files, leaving out dependency and build directories.
fn walk_files(root: &Path, relative: &str, found: &mut Vec<String>) {
    let directory = if relative.is_empty() {
        root.to_path_buf()
    } else {
        root.join(relative)
    };
    let Ok(entries) = fs::read_dir(&directory) else {
        return;
    };
    let mut names: Vec<(String, bool)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let is_directory = entry.file_type().is_ok_and(|kind| kind.is_dir());
        names.push((name, is_directory));
    }
    names.sort();
    for (name, is_directory) in names {
        let path = if relative.is_empty() {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        if is_directory {
            if !UNTRACKED_SKIPPED.contains(&name.as_str()) {
                walk_files(root, &path, found);
            }
        } else {
            found.push(path);
        }
    }
}

// verus-boundary cbad7f02a6682e7630905735d1fd82b09fe27a7f2eea2bdd25a287d38f1038bd mechanical: reads the tracked files below the root from `git ls-files`, filters out paths that no longer exist, and walks the directory when Git lists none.
fn list_files(root: &Path) -> Vec<String> {
    let tracked = git_text(root, &["ls-files", "-z", "--", "."]).unwrap_or_default();
    let mut paths: Vec<String> = tracked
        .split('\0')
        .filter(|path| !path.is_empty() && root.join(path).is_file())
        .map(str::to_owned)
        .collect();
    if paths.is_empty() {
        walk_files(root, "", &mut paths);
    }
    paths
}

// verus-boundary 50475e1426b7909ac2f8c3c2d8d359183a1972a5f5839aff7f49e4c22116af16 mechanical: checks whether a relative path lies below the source directory.
pub fn inside(src: &str, path: &str) -> bool {
    src == "."
        || path
            .strip_prefix(src)
            .is_some_and(|rest| rest.starts_with('/'))
}

// verus-boundary 4bfa8b6b0f9ebeec95dd500c6e699a64743a805903689ba3685cf8fc1cd642ea mechanical: extracts from the text of one path the facts that decide what it is: skipped directories and generated names, extension, test markers and position below the source directory.
pub fn path_facts(path: &str, src: &str) -> PathFacts {
    let lower = path.to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('/').collect();
    let directories = &parts[..parts.len() - 1];
    let skip_marker = directories
        .iter()
        .any(|part| SKIPPED_DIRECTORIES.contains(part))
        || lower.ends_with(".d.ts")
        || lower.contains(".min.")
        || lower.contains(".gen.")
        || lower.contains("generated");
    let test_marker = TEST_INFIXES.iter().any(|infix| lower.contains(infix))
        || directories
            .iter()
            .any(|part| TEST_DIRECTORIES.contains(part))
        || lower.contains("fixture")
        || lower.contains("test-support");
    PathFacts {
        skip_marker,
        code_extension: CODE_EXTENSIONS.contains(&extension(path)),
        style_extension: STYLE_EXTENSIONS.contains(&extension(path)),
        test_marker,
        inside_source_root: inside(src, path),
    }
}

// verus-boundary b58543c2d378d2fe16a7778f275985f5cf6a06a1a5a3f63f934df09f241815fc mechanical: checks whether a path has the extension of a code file, tests included.
pub fn is_code_file(path: &str) -> bool {
    CODE_EXTENSIONS.contains(&extension(path))
}

// verus-boundary 49353b17bf1a2365f88b4f1f24654973128966fc58fe4a4b6e3cbcd88684fd56 mechanical: checks whether a path names a code file that is no test, which is how the history filters the files a commit touched.
pub fn is_product_code(path: &str) -> bool {
    let facts = path_facts(path, ".");
    facts.code_extension && !facts.test_marker
}

// verus-boundary 8474570e89f2a4a5587cf2f9d9bc656dcc42b801f49168b0cf96212f50fd8beb mechanical: converts a path below the source directory into its parts.
pub fn inner_parts<'a>(src: &str, path: &'a str) -> Vec<&'a str> {
    let below = if src == "." {
        path
    } else {
        path.get(src.len() + 1..).unwrap_or(path)
    };
    below.split('/').collect()
}

// verus-boundary ea63d14177966150ec053e04c9e2addeed4b77b87bfa6bc135cdd5aba794e21c Names the directory a file is compared under and delegates the choice of the level to area_level.
pub fn area(tree: &Tree, path: &str) -> String {
    let parts = inner_parts(&tree.src, path);
    let first = parts[0];
    let level = area_level(
        tree.depth,
        parts.len(),
        CONTAINERS.contains(&first),
        tree.dominant.contains(first),
    );
    match level {
        0 => "(root)".to_owned(),
        2 => parts[..2].join("/"),
        _ => first.to_owned(),
    }
}

// verus-boundary 07a5812f8e8a07bd1c9448d836256be406890cd41658a16e9a68b2934008b1a1 mechanical: scans a text for the length in bytes of its longest line.
fn longest_line(text: &str) -> usize {
    text.split('\n').map(str::len).max().unwrap_or(0)
}

// verus-boundary 4e01736256359892f0973fe2483ea0948bc780fd6899de0526c0f9850edd171b Reads the tracked files of a front end into a Tree and delegates what each path is to classify_path, embedded data to is_embedded_data and dominant directories to is_dominant_directory.
pub fn load_tree(options: &ScanOptions) -> Result<Tree, String> {
    let root = fs::canonicalize(&options.root)
        .ok()
        .filter(|path| path.is_dir())
        .ok_or_else(|| format!("Not a directory: {}", options.root.display()))?;
    let mut every: Vec<String> = Vec::new();
    for path in list_files(&root) {
        if classify_path(&path_facts(&path, ".")) != PathKind::Skipped {
            every.push(path);
        }
    }
    let src = match &options.src {
        Some(given) => given.clone(),
        None if every.iter().any(|path| path.starts_with("src/")) => "src".to_owned(),
        None => ".".to_owned(),
    };
    let mut tree = Tree {
        root: root.clone(),
        src: src.clone(),
        depth: options.depth,
        package: serde_json::from_str(&read_text(&root.join("package.json")))
            .unwrap_or(Value::Null),
        ..Tree::default()
    };
    for path in &every {
        match classify_path(&path_facts(path, &src)) {
            PathKind::Source => {
                let raw = read_text(&root.join(path));
                if is_embedded_data(raw.len(), longest_line(&raw)) {
                    tree.data.push(path.clone());
                } else {
                    let doc = prepare(strip_comments(&raw));
                    tree.code.insert(path.clone(), SourceFile { raw, doc });
                }
            }
            PathKind::Test => {
                tree.tests
                    .insert(path.clone(), prepare(read_text(&root.join(path))));
            }
            PathKind::Style => {
                tree.styles
                    .insert(path.clone(), read_text(&root.join(path)));
            }
            PathKind::Skipped | PathKind::Other => {}
        }
    }
    tree.every = every;
    if tree.code.is_empty() {
        return Err(format!(
            "No source files found below {}/{}. Pass --src.",
            root.display(),
            src
        ));
    }
    let mut share: BTreeMap<String, usize> = BTreeMap::new();
    for path in tree.code.keys() {
        *share
            .entry(inner_parts(&src, path)[0].to_owned())
            .or_insert(0) += 1;
    }
    for (directory, files) in share {
        if is_dominant_directory(files, tree.code.len()) {
            tree.dominant.insert(directory);
        }
    }
    Ok(tree)
}

// verus-boundary f9492b61f0db2fa42656f80c460c5b7db016a8a8149325cde657cb62bc8a9572 mechanical: checks whether a dependency name belongs to the short list of frameworks, data, state, style and test tools that the overview names.
fn is_stack_name(name: &str) -> bool {
    STACK_NAMES.contains(&name)
        || STACK_MORE.contains(&name)
        || name.contains("router")
        || name.contains("query")
        || name.starts_with("react-aria")
        || name.starts_with("@radix-ui/")
}

// verus-boundary cf74839e30a5e41f06df8a91d3129734aa3e95eac0fd1676146fb4e446b62e8c mechanical: formats the title, the file and line counts and the stack named in package.json.
fn render_overview(tree: &Tree, out: &mut String) {
    let name = tree
        .root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    line(out, &format!("# Scan of {} ({})\n", name, tree.src));
    line(
        out,
        "Counts of text patterns. Each one is a lead to confirm in the code, not a finding.\n",
    );
    let lines: usize = tree.code.values().map(|file| line_count(&file.raw)).sum();
    line(
        out,
        &format!(
            "- Source: {} files, {} lines. Tests: {} files. Style sheets: {} files.",
            tree.code.len(),
            lines,
            tree.tests.len(),
            tree.styles.len()
        ),
    );
    if !tree.data.is_empty() {
        let shown: Vec<String> = tree.data.iter().take(5).cloned().collect();
        line(
            out,
            &format!("- Left out as embedded data: {}", code_list(&shown, "")),
        );
    }
    let mut dependencies: BTreeMap<String, String> = BTreeMap::new();
    for key in ["devDependencies", "dependencies"] {
        if let Some(entries) = tree.package.get(key).and_then(Value::as_object) {
            for (name, version) in entries {
                let version = version
                    .as_str()
                    .map_or_else(|| version.to_string(), str::to_owned);
                dependencies.insert(name.clone(), version);
            }
        }
    }
    let stack: Vec<String> = dependencies
        .iter()
        .filter(|(name, _)| is_stack_name(name))
        .map(|(name, version)| format!("{name} {version}"))
        .collect();
    let stack = if stack.is_empty() {
        "no package.json read".to_owned()
    } else {
        stack.join(", ")
    };
    line(out, &format!("- Stack: {stack}\n"));
}

// verus-boundary 134f4cf96db424d66a689be47e05537be3e1dedc22ecac1d5a4030bd36e5e272 mechanical: reads the front end and writes the five sections of the report in order.
pub fn run_scan(options: &ScanOptions) -> Result<String, String> {
    let tree = load_tree(options)?;
    let mut out = String::new();
    render_overview(&tree, &mut out);
    frontend_history::render(&tree, options.days, options.top, &mut out);
    frontend_imports::render(&tree, options.top, &mut out);
    frontend_patterns::render_variants(&tree, options.top, &mut out);
    frontend_rules::render(&tree, options.top, &mut out);
    frontend_patterns::render_tests(&tree, &mut out);
    Ok(out)
}

// verus-boundary b48c88f2e52ccd98a89a995ac2bb3079633b50c16ad076da3f461af81822fed8 mechanical: parses the arguments, writes the report or one line that says what to pass, and converts the outcome to an exit code.
pub fn cli_main(args: &[String]) -> ExitCode {
    match parse_scan_args(args) {
        Ok(ScanMode::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(ScanMode::Scan(options)) => match run_scan(&options) {
            Ok(report) => match std::io::stdout().write_all(report.as_bytes()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::from(1),
            },
            Err(message) => {
                eprintln!("Stopped: {message}");
                ExitCode::from(2)
            }
        },
        Err(message) => {
            eprintln!("Stopped: {message}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
