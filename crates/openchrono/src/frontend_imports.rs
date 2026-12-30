//! Imports section of `openchrono frontend-scan`: which directories import which, which
//! files form a cycle, and which files nothing imports.

use crate::frontend_scan::{Tree, area, read_text};
use crate::frontend_text::{
    Doc, base_name, code_list, dir_name, find_from, join_normal, line, line_count, most_common,
    skip_spaces, table,
};
use crate::verified_frontend::{
    ImportFacts, decide_import_effect, is_space_byte, shows_unimported_summary,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Endings tried when an import names a source file without its extension.
const SOURCE_TAILS: [&str; 11] = [
    "",
    ".ts",
    ".tsx",
    ".js",
    ".jsx",
    ".vue",
    ".svelte",
    "/index.ts",
    "/index.tsx",
    "/index.js",
    "/index.jsx",
];

/// Endings tried on disk before an import counts as unresolved.
const DISK_TAILS: [&str; 7] = ["", ".ts", ".tsx", ".js", ".jsx", "/index.ts", "/index.js"];

const SCRIPT_ENDINGS: [&str; 6] = [".mjsx", ".cjsx", ".mjs", ".cjs", ".jsx", ".js"];

const ENTRY_NAMES: [&str; 7] = ["index", "main", "app", "_layout", "page", "layout", "route"];

/// One import of a source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub specifier: String,
    pub type_only: bool,
    /// Written as `import(...)` or `require(...)`.
    pub lazy: bool,
}

/// What follows an `import` or `export` keyword.
enum Clause {
    From {
        names_end: usize,
        specifier: String,
        end: usize,
    },
    /// No `from` clause before this offset.
    Stopped(usize),
}

/// What the imports of all source files add up to.
#[derive(Default)]
struct Links {
    reached: BTreeSet<String>,
    graph: BTreeMap<String, BTreeSet<String>>,
    edges: BTreeMap<(String, String), usize>,
    targets: BTreeMap<String, usize>,
    importers: BTreeMap<String, BTreeSet<String>>,
    type_edges: usize,
    unresolved: BTreeMap<String, usize>,
}

// verus-boundary 19d75c64ef78f002cda460a12081bc9d8cf5c36d16c77b7203d260bd277deb2d mechanical: checks whether a character can be part of a name: a letter, a digit or an underscore.
fn is_name_char(letter: char) -> bool {
    letter.is_alphanumeric() || letter == '_'
}

// verus-boundary 7360ff80db848a0cbe02eeaaba2aae7478eeaef334b3e3d76f0133f2caec9048 mechanical: reads a quoted text that starts at an offset and has at least one character, and returns it with the offset after its closing quote.
fn quoted(text: &str, at: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    if !matches!(bytes.get(at), Some(b'\'' | b'"')) {
        return None;
    }
    let mut end = at + 1;
    while end < bytes.len() && !matches!(bytes[end], b'\'' | b'"') {
        end += 1;
    }
    if end >= bytes.len() || end == at + 1 {
        return None;
    }
    Some((text[at + 1..end].to_owned(), end + 1))
}

// verus-boundary 37996fc9c00930e2d1c81e4bfc77c860c913291da8975ce28d837788b8f8273f Checks whether a keyword starts a statement: only white space, taken from is_space_byte, lies between it and a line break, a semicolon or the start of the text, and nothing before `floor` is read again.
fn starts_statement(bytes: &[u8], start: usize, floor: usize) -> bool {
    let mut at = start;
    while at > floor && is_space_byte(bytes[at - 1]) {
        if bytes[at - 1] == b'\n' {
            return true;
        }
        at -= 1;
    }
    at == 0 || (at > floor && bytes[at - 1] == b';')
}

// verus-boundary 09b2ef069bd0176d03fb745e363da00802d862106ea8dcf21da603293a19fef4 mechanical: scans forward from a keyword for `from` followed by a quoted specifier and stops at the first semicolon, quote or backtick.
fn find_from_clause(text: &str, begin: usize) -> Clause {
    let bytes = text.as_bytes();
    let mut at = begin;
    while at < bytes.len() {
        if matches!(bytes[at], b';' | b'\'' | b'"' | b'`') {
            return Clause::Stopped(at);
        }
        if bytes[at..].starts_with(b"from") {
            if let Some((specifier, end)) = quoted(text, skip_spaces(bytes, at + 4)) {
                return Clause::From {
                    names_end: at,
                    specifier,
                    end,
                };
            }
        }
        at += 1;
    }
    Clause::Stopped(bytes.len())
}

// verus-boundary 74a918d6d5b87a3812bc18485a18e4988bb3be9c7cc239573139f772cfeeed7a mechanical: checks whether the names of an import are one or more brace lists and nothing else, and every name of the first list is marked `type`.
fn names_are_types(names: &str) -> bool {
    let Some(open) = names.find('{') else {
        return false;
    };
    let Some(close) = names[open..].find('}') else {
        return false;
    };
    let first = &names[open + 1..open + close];
    let mut outside = String::new();
    let mut rest = names;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        outside.push_str(&rest[..open]);
        rest = &rest[open + close + 1..];
    }
    outside.push_str(rest);
    if !outside.chars().all(|letter| letter == ' ' || letter == ',') {
        return false;
    }
    first
        .split(',')
        .filter(|name| !name.trim().is_empty())
        .all(|name| {
            name.trim_start()
                .strip_prefix("type")
                .is_some_and(|after| after.starts_with(char::is_whitespace))
        })
}

// verus-boundary d04e746ce304d28c2583cb7ee2925e6a223eddba3484af1f597b47ac08119e2e mechanical: scans one source text without comments and collects its imports: `import … from`, `export … from`, `import '…'`, `import('…')` and `require('…')`.
pub fn imports_of(doc: &Doc) -> Vec<Import> {
    let text = doc.text.as_str();
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut floor = 0usize;
    let mut no_clause_before = 0usize;
    for &(start, end) in &doc.words {
        if start < floor {
            continue;
        }
        let word = &text[start..end];
        if word != "import" && word != "export" && word != "require" {
            continue;
        }
        if word != "require" && starts_statement(bytes, start, floor) {
            let after = skip_spaces(bytes, end);
            if after > end && after >= no_clause_before {
                let typed = text[after..]
                    .strip_prefix("type")
                    .is_some_and(|rest| rest.starts_with(|next: char| next.is_ascii_whitespace()));
                let begin = if typed {
                    skip_spaces(bytes, after + 4)
                } else {
                    after
                };
                match find_from_clause(text, begin) {
                    Clause::From {
                        names_end,
                        specifier,
                        end: stop,
                    } => {
                        let type_only = typed || names_are_types(text[begin..names_end].trim());
                        found.push(Import {
                            specifier,
                            type_only,
                            lazy: false,
                        });
                        floor = stop;
                        continue;
                    }
                    Clause::Stopped(at) => no_clause_before = at,
                }
            }
            if word == "import" {
                if let Some((specifier, stop)) = quoted(text, after) {
                    found.push(Import {
                        specifier,
                        type_only: false,
                        lazy: false,
                    });
                    floor = stop;
                    continue;
                }
            }
        }
        if word != "export" && bytes.get(end) == Some(&b'(') {
            if let Some((specifier, stop)) = quoted(text, skip_spaces(bytes, end + 1)) {
                let close = skip_spaces(bytes, stop);
                if bytes.get(close) == Some(&b')') {
                    found.push(Import {
                        specifier,
                        type_only: false,
                        lazy: true,
                    });
                    floor = close + 1;
                }
            }
        }
    }
    found
}

// verus-boundary 7859371871c632948be259090b70a79a70922dc3eb2c6a4dc39635329018336f mechanical: scans past white space and comments that follow an offset in JSON with comments.
fn skip_blank(bytes: &[u8], from: usize) -> usize {
    let mut at = from;
    loop {
        at = skip_spaces(bytes, at);
        if bytes[at.min(bytes.len())..].starts_with(b"//") {
            while at < bytes.len() && bytes[at] != b'\n' {
                at += 1;
            }
        } else if bytes[at.min(bytes.len())..].starts_with(b"/*") {
            at = find_from(bytes, at + 2, b"*/").map_or(bytes.len(), |end| end + 2);
        } else {
            return at;
        }
    }
}

// verus-boundary ea7fabc00c43464d24066456c8c1dbede1f29575a9aff6022a6e1bdb27c4ac4b mechanical: converts JSON with comments into plain JSON by leaving out the comments and the commas before a closing bracket, and keeps strings as they are.
pub fn plain_json(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut plain: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut at = 0usize;
    while at < bytes.len() {
        let byte = bytes[at];
        if byte == b'"' {
            let start = at;
            at += 1;
            while at < bytes.len() && bytes[at] != b'"' {
                if bytes[at] == b'\\' {
                    at += 1;
                }
                at += 1;
            }
            at = (at + 1).min(bytes.len());
            plain.extend_from_slice(&bytes[start..at]);
        } else if byte == b'/' && matches!(bytes.get(at + 1), Some(b'/' | b'*')) {
            at = skip_blank(bytes, at);
        } else if byte == b',' {
            if !matches!(bytes.get(skip_blank(bytes, at + 1)), Some(b'}' | b']')) {
                plain.push(byte);
            }
            at += 1;
        } else {
            plain.push(byte);
            at += 1;
        }
    }
    String::from_utf8_lossy(&plain).into_owned()
}

// verus-boundary 8b51a6698669c9cf54a2f371b636c77d98f6f4cc8b8da110e1a0ecaaf0aaa891 mechanical: reads the path aliases of every tsconfig and jsconfig in the root as pairs of prefix and directory, longest prefix first.
fn read_aliases(root: &Path) -> Vec<(String, String)> {
    let mut names: Vec<String> = fs::read_dir(root)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    let mut pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for name in names {
        let config = (name.starts_with("tsconfig") || name.starts_with("jsconfig"))
            && name.ends_with(".json");
        if !config {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&plain_json(&read_text(&root.join(&name))))
        else {
            continue;
        };
        let options = &value["compilerOptions"];
        let base = options["baseUrl"].as_str().unwrap_or(".");
        let Some(paths) = options["paths"].as_object() else {
            continue;
        };
        for (key, targets) in paths {
            if let Some(target) = targets.get(0).and_then(Value::as_str) {
                pairs.insert((
                    key.trim_end_matches('*').to_owned(),
                    join_normal(base, target.trim_end_matches('*')),
                ));
            }
        }
    }
    let mut pairs: Vec<(String, String)> = pairs.into_iter().collect();
    pairs.sort_by(|left, right| {
        right
            .0
            .len()
            .cmp(&left.0.len())
            .then_with(|| left.cmp(right))
    });
    pairs
}

// verus-boundary 220b8be386ef6d9107405855b9e78b88257411d9d4c08f026900425b6d22bed0 mechanical: checks whether a path ends in a dot and two to five name characters, as an asset such as a style sheet or an image does.
fn has_short_extension(path: &str) -> bool {
    let Some(dot) = path.rfind('.') else {
        return false;
    };
    let ending = &path[dot + 1..];
    let length = ending.chars().count();
    (2..=5).contains(&length) && ending.chars().all(is_name_char)
}

// verus-boundary a3edd1ef28e3eae95df40bd0983749ceea13d33d5749296836fc4dd397bbb9e9 mechanical: converts the specifier of an import into the source file it names, through relative paths, the path aliases and the `@/`, `~/` and `#/` shorthands, and counts local imports that name nothing.
fn resolve(
    tree: &Tree,
    aliases: &[(String, String)],
    unresolved: &mut BTreeMap<String, usize>,
    path: &str,
    specifier: &str,
) -> Option<String> {
    let spec = specifier.split('?').next().unwrap_or(specifier);
    let alias = aliases
        .iter()
        .find(|(prefix, _)| !prefix.is_empty() && spec.starts_with(prefix.as_str()));
    let shorthand = spec.len() >= 2
        && matches!(spec.as_bytes()[0], b'@' | b'~' | b'#')
        && spec.as_bytes()[1] == b'/';
    let joined = if spec.starts_with('.') {
        join_normal(dir_name(path), spec)
    } else if let Some((prefix, target)) = alias {
        join_normal(target, &spec[prefix.len()..])
    } else if shorthand {
        let source = if tree.src == "." { "" } else { &tree.src };
        join_normal(source, &spec[2..])
    } else {
        return None;
    };
    let base = if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    };
    let stem = SCRIPT_ENDINGS
        .iter()
        .find_map(|ending| base.strip_suffix(ending))
        .unwrap_or(&base);
    for candidate in [base.as_str(), stem] {
        for tail in SOURCE_TAILS {
            let name = format!("{candidate}{tail}");
            if tree.code.contains_key(&name) {
                return Some(name);
            }
        }
    }
    let on_disk = DISK_TAILS
        .iter()
        .any(|tail| tree.root.join(format!("{stem}{tail}")).is_file());
    if !on_disk && !has_short_extension(&base) {
        *unresolved.entry(spec.to_owned()).or_insert(0) += 1;
    }
    None
}

// verus-boundary 293968adb40e50b69cea9fcfeb48a4d7e4ba451bc87355cdd0cb49136e59ead4 Collects the imports of every source file and delegates what each import adds to the counts and to the file graph to decide_import_effect.
fn collect_links(tree: &Tree) -> Links {
    let aliases = read_aliases(&tree.root);
    let mut links = Links::default();
    for (path, file) in &tree.code {
        let from = area(tree, path);
        let mut targets: BTreeSet<String> = BTreeSet::new();
        for import in imports_of(&file.doc) {
            let target = resolve(
                tree,
                &aliases,
                &mut links.unresolved,
                path,
                &import.specifier,
            );
            let to = target.as_deref().map(|found| area(tree, found));
            let effect = decide_import_effect(&ImportFacts {
                resolved: target.is_some(),
                same_file: target.as_deref() == Some(path.as_str()),
                type_only: import.type_only,
                lazy: import.lazy,
                same_area: to.as_deref() == Some(from.as_str()),
            });
            let Some(target) = target else {
                continue;
            };
            if effect.reaches_target {
                links.reached.insert(target.clone());
            }
            if effect.counts_type_only {
                links.type_edges += 1;
            }
            if effect.joins_file_graph {
                targets.insert(target.clone());
            }
            if effect.counts_cross_directory {
                let pair = (from.clone(), to.unwrap_or_default());
                *links.edges.entry(pair).or_insert(0) += 1;
                *links.targets.entry(target.clone()).or_insert(0) += 1;
                links
                    .importers
                    .entry(target)
                    .or_default()
                    .insert(from.clone());
            }
        }
        links.graph.insert(path.clone(), targets);
    }
    links
}

// verus-boundary 6b7dc702f18c5f4ac623785c8a49d663b0efee1257fa15551dbdeb195c661bc1 mechanical: walks the file graph with Tarjan's algorithm and collects the groups of more than one file that reach each other, largest first.
pub fn cycles_of(graph: &BTreeMap<String, BTreeSet<String>>) -> Vec<Vec<String>> {
    let names: Vec<&String> = graph.keys().collect();
    let numbers: BTreeMap<&str, usize> = names
        .iter()
        .enumerate()
        .map(|(number, name)| (name.as_str(), number))
        .collect();
    let next: Vec<Vec<usize>> = graph
        .values()
        .map(|targets| {
            targets
                .iter()
                .filter_map(|target| numbers.get(target.as_str()).copied())
                .collect()
        })
        .collect();
    let unseen = usize::MAX;
    let mut index = vec![unseen; names.len()];
    let mut low = vec![0usize; names.len()];
    let mut on_stack = vec![false; names.len()];
    let mut stack: Vec<usize> = Vec::new();
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut counter = 0usize;
    for start in 0..names.len() {
        if index[start] != unseen {
            continue;
        }
        index[start] = counter;
        low[start] = counter;
        counter += 1;
        stack.push(start);
        on_stack[start] = true;
        let mut work: Vec<(usize, usize)> = vec![(start, 0)];
        while let Some(&(node, edge)) = work.last() {
            if edge < next[node].len() {
                if let Some(top) = work.last_mut() {
                    top.1 += 1;
                }
                let to = next[node][edge];
                if index[to] == unseen {
                    index[to] = counter;
                    low[to] = counter;
                    counter += 1;
                    stack.push(to);
                    on_stack[to] = true;
                    work.push((to, 0));
                } else if on_stack[to] {
                    low[node] = low[node].min(index[to]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == index[node] {
                let mut group: Vec<String> = Vec::new();
                while let Some(member) = stack.pop() {
                    on_stack[member] = false;
                    group.push(names[member].clone());
                    if member == node {
                        break;
                    }
                }
                if group.len() > 1 {
                    group.sort();
                    groups.push(group);
                }
            }
        }
    }
    groups.sort_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
    groups
}

// verus-boundary 27fc419f525af4b31864f37506bcf40a6f3063b163f505e056bdd87756c1dbb3 mechanical: checks whether a file is `index.html`, `package.json` or a configuration file, which can name source files that nothing imports.
fn names_entry_files(path: &str) -> bool {
    let name = base_name(path);
    if name == "index.html" || name == "package.json" {
        return true;
    }
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    let ending = &name[dot + 1..];
    let before = &name[..dot];
    !ending.is_empty()
        && ending.chars().all(is_name_char)
        && before.ends_with("config")
        && before
            .chars()
            .all(|letter| is_name_char(letter) || letter == '.' || letter == '-')
}

// verus-boundary 11d696098b8c34a928fe227e74babda69be17e1c209f7dbbb91212678f77bcd7 mechanical: checks whether a file name marks an entry or a file-based route, such as `index`, `main`, `app`, `page`, `layout`, `route` or a configuration file.
fn is_entry_name(path: &str) -> bool {
    let lower = path.to_lowercase();
    if lower.contains(".config.") {
        return true;
    }
    let Some((stem, ending)) = base_name(&lower).split_once('.') else {
        return false;
    };
    let entry = ENTRY_NAMES.contains(&stem)
        || stem
            .strip_prefix("entry")
            .is_some_and(|rest| rest.chars().all(is_name_char));
    entry && !ending.is_empty() && ending.chars().all(is_name_char)
}

// verus-boundary ed904efa86f4af9244d1b5281937b4a5f7a4ee5ddd361f70d77054c18e4586a4 Collects the source files that nothing imports and no entry or configuration file names, and formats their summary when shows_unimported_summary allows it.
fn render_unimported(tree: &Tree, reached: &BTreeSet<String>, out: &mut String) {
    let wiring: Vec<String> = tree
        .every
        .iter()
        .filter(|path| names_entry_files(path))
        .map(|path| read_text(&tree.root.join(path)))
        .collect();
    let wiring = wiring.join("\n");
    let mut alone: Vec<(&String, usize)> = tree
        .code
        .iter()
        .filter(|(path, _)| {
            !reached.contains(*path) && !is_entry_name(path) && !wiring.contains(base_name(path))
        })
        .map(|(path, file)| (path, line_count(&file.doc.text)))
        .collect();
    if !shows_unimported_summary(alone.len(), tree.code.len()) {
        return;
    }
    let total = alone.len();
    alone.sort_by_key(|file| std::cmp::Reverse(file.1));
    let examples: Vec<String> = alone
        .into_iter()
        .take(5)
        .map(|(path, _)| path.clone())
        .collect();
    line(
        out,
        &format!(
            "- {} files are imported by no other source file (unused, an entry, or found by a file-based router), for example {}.\n",
            total,
            code_list(&examples, "none")
        ),
    );
}

// verus-boundary 582cf70b43c8b9ad10062152698aa8315f2799173de78e5b4ea7a9f9663c101e mechanical: formats the imports section: the totals, the pairs of directories that import each other, the directories, the files imported most and the largest cycle.
pub fn render(tree: &Tree, top: usize, out: &mut String) {
    let links = collect_links(tree);
    line(out, "## 2. Imports between directories (types excluded)\n");
    let count = |from: &str, to: &str| {
        links
            .edges
            .get(&(from.to_owned(), to.to_owned()))
            .copied()
            .unwrap_or(0)
    };
    let mut both: Vec<(String, String)> = links
        .edges
        .keys()
        .filter(|(from, to)| from < to && count(to, from) > 0)
        .cloned()
        .collect();
    both.sort_by(|left, right| {
        let smaller_left = count(&left.0, &left.1).min(count(&left.1, &left.0));
        let smaller_right = count(&right.0, &right.1).min(count(&right.1, &right.0));
        smaller_right
            .cmp(&smaller_left)
            .then_with(|| left.cmp(right))
    });
    let cycles = cycles_of(&links.graph);
    let crossing: usize = links.edges.values().sum();
    line(
        out,
        &format!(
            "- {} imports cross a directory, {} more import only types.",
            crossing, links.type_edges
        ),
    );
    line(
        out,
        &format!(
            "- {} pairs of directories import each other. {} groups of files form a cycle; the largest has {} files.",
            both.len(),
            cycles.len(),
            cycles.first().map_or(0, Vec::len)
        ),
    );
    let unresolved: usize = links.unresolved.values().sum();
    if let Some((example, _)) = most_common(&links.unresolved, 1).into_iter().next() {
        line(
            out,
            &format!(
                "- {unresolved} local imports could not be resolved, for example `{example}`. If this is a large share, the numbers here are too low."
            ),
        );
    }
    let mut fan_in: BTreeMap<&str, usize> = BTreeMap::new();
    let mut fan_out: BTreeMap<&str, usize> = BTreeMap::new();
    for ((from, to), imports) in &links.edges {
        *fan_out.entry(from.as_str()).or_insert(0) += imports;
        *fan_in.entry(to.as_str()).or_insert(0) += imports;
    }
    let mut size: BTreeMap<String, usize> = BTreeMap::new();
    for path in tree.code.keys() {
        *size.entry(area(tree, path)).or_insert(0) += 1;
    }
    line(out, "\nPairs in both directions:\n");
    let pair_rows: Vec<Vec<String>> = both
        .iter()
        .take(top)
        .map(|(left, right)| {
            vec![
                left.clone(),
                right.clone(),
                count(left, right).to_string(),
                count(right, left).to_string(),
            ]
        })
        .collect();
    line(
        out,
        &table(&pair_rows, &["A", "B", "A imports B", "B imports A"]),
    );
    line(
        out,
        "Directories (a low-level one should be imported a lot and import little):\n",
    );
    let directory_rows: Vec<Vec<String>> = most_common(&size, top * 2)
        .into_iter()
        .map(|(directory, files)| {
            let imported = fan_in.get(directory.as_str()).copied().unwrap_or(0);
            let imports = fan_out.get(directory.as_str()).copied().unwrap_or(0);
            vec![
                directory,
                files.to_string(),
                imported.to_string(),
                imports.to_string(),
            ]
        })
        .collect();
    line(
        out,
        &table(
            &directory_rows,
            &["directory", "files", "imported by others", "imports others"],
        ),
    );
    line(out, "Files other directories import most:\n");
    let file_rows: Vec<Vec<String>> = most_common(&links.targets, top)
        .into_iter()
        .map(|(file, imports)| {
            let from: Vec<String> = links
                .importers
                .get(&file)
                .map(|areas| areas.iter().take(6).cloned().collect())
                .unwrap_or_default();
            vec![file, imports.to_string(), from.join(", ")]
        })
        .collect();
    line(out, &table(&file_rows, &["file", "imports", "from"]));
    if let Some(largest) = cycles.first() {
        let shown: Vec<String> = largest.iter().take(10).cloned().collect();
        let more = if largest.len() > 10 { " …" } else { "" };
        line(
            out,
            &format!("Largest file cycle: {}{}\n", code_list(&shown, ""), more),
        );
    }
    render_unimported(tree, &links.reached, out);
}
