//! History section of `openchrono frontend-scan`: which commits read like fixes, and where
//! they land.

use crate::frontend_scan::{Tree, area, git_text, inside, is_code_file, is_product_code};
use crate::frontend_text::{line, most_common, table};
use crate::verified_frontend::{is_large_commit, occurs_repeatedly};
use std::collections::{BTreeMap, BTreeSet};

/// Whole words in a commit subject that mark a fix. A word that starts with `regress`
/// and a subject that contains `修` count as well.
const FIX_WORDS: [&str; 17] = [
    "fix", "fixes", "fixed", "bug", "hotfix", "repair", "restore", "prevent", "revert", "correct",
    "recover", "broken", "stale", "race", "flicker", "stuck", "wrong",
];

/// Words that say nothing about what broke. `stop` is left in on purpose: it often names
/// the fault.
const STOP_WORDS: [&str; 128] = [
    "a", "across", "add", "added", "adds", "after", "again", "all", "allow", "allows", "also",
    "an", "and", "app", "are", "as", "at", "be", "before", "between", "bug", "by", "can", "change",
    "changes", "chore", "ci", "could", "did", "do", "docs", "does", "during", "each", "every",
    "feat", "fix", "fixed", "fixes", "for", "from", "frontend", "had", "has", "have", "if", "in",
    "instead", "into", "is", "it", "its", "keep", "keeps", "make", "makes", "merge", "mobile",
    "more", "new", "no", "not", "now", "of", "old", "on", "one", "only", "or", "other", "over",
    "page", "pages", "prevent", "pull", "real", "refactor", "remove", "removes", "request",
    "restore", "same", "screen", "screens", "should", "show", "shows", "so", "still", "stops",
    "test", "tests", "than", "that", "the", "their", "them", "then", "they", "this", "through",
    "to", "two", "ui", "until", "update", "updated", "updates", "use", "used", "user", "users",
    "uses", "using", "view", "views", "was", "web", "were", "what", "when", "where", "which",
    "while", "will", "with", "without", "would",
];

/// One commit of `git log`: its first line and the files it names.
struct Commit {
    head: String,
    files: Vec<String>,
}

// verus-boundary dbf1826852c574ad3d5eb74197e96b63871eb5aca4aad8051ec5d88096c34f65 mechanical: parses `git log --name-only` output whose commits start with a NUL byte into first lines and file names.
fn parse_log(log: &str) -> Vec<Commit> {
    let mut commits = Vec::new();
    for block in log.split('\0').skip(1) {
        let mut lines = block.split('\n').filter(|text| !text.trim().is_empty());
        if let Some(head) = lines.next() {
            commits.push(Commit {
                head: head.to_owned(),
                files: lines.map(str::to_owned).collect(),
            });
        }
    }
    commits
}

// verus-boundary 18cbe3bf747192d933ea7c4dd2dca77e06e37c57f5e454d47a3b8580305fccb4 mechanical: scans a commit subject for a whole word that marks a fix, case ignored, or for the character 修.
pub fn reads_like_fix(subject: &str) -> bool {
    if subject.contains('修') {
        return true;
    }
    let lower = subject.to_ascii_lowercase();
    lower
        .split(|letter: char| !(letter.is_alphanumeric() || letter == '_'))
        .any(|word| FIX_WORDS.contains(&word) || word.starts_with("regress"))
}

// verus-boundary f22875e805a865a27c8cda2385d63d24833a64a22ff68ef5a1055a72d4a290b0 mechanical: extracts the part of a subject after a conventional prefix such as `fix(web)!:`.
fn without_prefix(subject: &str) -> &str {
    let bytes = subject.as_bytes();
    let at = subject
        .find(|letter: char| !(letter.is_alphanumeric() || letter == '_'))
        .unwrap_or(subject.len());
    if at == 0 {
        return subject;
    }
    let mut at = at;
    if bytes.get(at) == Some(&b'(') {
        match subject[at..].find(')') {
            Some(close) => at += close + 1,
            None => return subject,
        }
    }
    if bytes.get(at) == Some(&b'!') {
        at += 1;
    }
    if bytes.get(at) == Some(&b':') {
        &subject[at + 1..]
    } else {
        subject
    }
}

// verus-boundary f04cdebddeb4d9157a0d5f994777b53b516cd6aa0e2403586aea7940b90a0193 mechanical: collects the lower-case words of a subject: runs of three or more letters and hyphens that start with a letter, and runs of Chinese characters cut into pieces of two to four, without the stop words.
pub fn subject_words(subject: &str) -> BTreeSet<String> {
    let letters: Vec<char> = without_prefix(subject).chars().collect();
    let mut words = BTreeSet::new();
    let mut at = 0usize;
    while at < letters.len() {
        let start = at;
        if letters[at].is_ascii_alphabetic() {
            while at < letters.len() && (letters[at].is_ascii_alphabetic() || letters[at] == '-') {
                at += 1;
            }
            if at - start >= 3 {
                words.insert(
                    letters[start..at]
                        .iter()
                        .collect::<String>()
                        .to_ascii_lowercase(),
                );
            }
        } else if ('\u{4e00}'..='\u{9fff}').contains(&letters[at]) {
            while at < letters.len()
                && at - start < 4
                && ('\u{4e00}'..='\u{9fff}').contains(&letters[at])
            {
                at += 1;
            }
            if at - start >= 2 {
                words.insert(letters[start..at].iter().collect());
            }
        } else {
            at += 1;
        }
    }
    words.retain(|word| !STOP_WORDS.contains(&word.as_str()));
    words
}

// verus-boundary e1f43326ff9787cdc63f6504e59a5d6a96237f38712670bae307f26637c9e5c2 mechanical: collects the directories that the product code files of one commit lie in, below the source directory.
fn areas_of(tree: &Tree, files: &[String]) -> BTreeSet<String> {
    files
        .iter()
        .filter(|path| is_product_code(path) && inside(&tree.src, path))
        .map(|path| area(tree, path))
        .collect()
}

// verus-boundary 2210a6ffd5cd2ba422a297956e995f124ce8d4d26557a09b488a5a08dcf24aaa mechanical: extracts at most `limit` characters from the start of a text.
fn first_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

// verus-boundary 0cefd1575ec1bd7dc355a6b8d2bc88b2a678780b626fa247e3866ea035b79acf Formats the words, directories and files of the fix commits and delegates which words are listed to occurs_repeatedly.
fn render_fixes(tree: &Tree, commits: &[Commit], top: usize, out: &mut String) {
    let mut words: BTreeMap<String, usize> = BTreeMap::new();
    let mut sample: BTreeMap<String, String> = BTreeMap::new();
    let mut spread: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut by_area: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_file: BTreeMap<String, usize> = BTreeMap::new();
    let mut all_area: BTreeMap<String, usize> = BTreeMap::new();
    for commit in commits {
        let areas = areas_of(tree, &commit.files);
        for name in &areas {
            *all_area.entry(name.clone()).or_insert(0) += 1;
        }
        if !reads_like_fix(&commit.head) {
            continue;
        }
        for word in subject_words(&commit.head) {
            *words.entry(word.clone()).or_insert(0) += 1;
            sample
                .entry(word.clone())
                .or_insert_with(|| commit.head.clone());
            spread
                .entry(word)
                .or_default()
                .extend(areas.iter().cloned());
        }
        for name in &areas {
            *by_area.entry(name.clone()).or_insert(0) += 1;
        }
        let touched: BTreeSet<&String> = commit
            .files
            .iter()
            .filter(|path| is_product_code(path))
            .collect();
        for path in touched {
            if tree.code.contains_key(path) {
                *by_file.entry(path.clone()).or_insert(0) += 1;
            }
        }
    }
    line(
        out,
        "Words that recur in fix commits. Many commits in few directories: one place is repaired again and again.",
    );
    line(
        out,
        "Many directories: perhaps one mistake that every place makes on its own.\n",
    );
    let word_rows: Vec<Vec<String>> = most_common(&words, top * 3)
        .into_iter()
        .filter(|(_, count)| occurs_repeatedly(*count))
        .map(|(word, count)| {
            vec![
                word.clone(),
                count.to_string(),
                spread.get(&word).map_or(0, BTreeSet::len).to_string(),
                first_chars(sample.get(&word).map_or("", String::as_str), 90),
            ]
        })
        .collect();
    line(
        out,
        &table(
            &word_rows,
            &["word", "fix commits", "directories", "example"],
        ),
    );
    let area_rows: Vec<Vec<String>> = most_common(&by_area, top)
        .into_iter()
        .map(|(name, count)| {
            let all = all_area.get(&name).copied().unwrap_or(0);
            vec![name, count.to_string(), all.to_string()]
        })
        .collect();
    line(
        out,
        &table(&area_rows, &["directory", "fix commits", "all commits"]),
    );
    let file_rows: Vec<Vec<String>> = most_common(&by_file, top)
        .into_iter()
        .map(|(path, count)| vec![path, count.to_string()])
        .collect();
    line(out, &table(&file_rows, &["file", "fix commits"]));
}

// verus-boundary 22dcbf24b2b428e4d300dfdd6201e0be423b2dad10cc1cf0459e13fc7c6bb57c Reads the full file lists of the commits and formats the fix commits that also changed code outside the app and the very large commits, delegating what a large commit is to is_large_commit.
fn render_whole_commits(tree: &Tree, days: u32, out: &mut String) {
    let prefix = git_text(&tree.root, &["rev-parse", "--show-prefix"])
        .unwrap_or_default()
        .trim()
        .to_owned();
    let since = format!("--since={days}.days");
    let whole = git_text(
        &tree.root,
        &[
            "log",
            "--no-merges",
            &since,
            "--full-diff",
            "--name-only",
            "--format=%x00%h %s",
            "--",
            &tree.src,
        ],
    )
    .unwrap_or_default();
    let mut beside: BTreeMap<String, usize> = BTreeMap::new();
    let mut together = 0usize;
    let mut large: Vec<(String, usize)> = Vec::new();
    for commit in parse_log(&whole) {
        let files: Vec<&String> = commit
            .files
            .iter()
            .filter(|path| is_code_file(path))
            .collect();
        if is_large_commit(files.len()) {
            large.push((first_chars(&commit.head, 100), files.len()));
        }
        if !prefix.is_empty() && reads_like_fix(&commit.head) {
            let others: BTreeSet<&str> = files
                .iter()
                .filter(|path| !path.starts_with(&prefix))
                .map(|path| path.split('/').next().unwrap_or(path))
                .collect();
            if !others.is_empty() {
                together += 1;
            }
            for name in others {
                *beside.entry(name.to_owned()).or_insert(0) += 1;
            }
        }
    }
    if !beside.is_empty() {
        line(
            out,
            &format!(
                "{together} fix commits also changed code outside this app. A sibling client there may hold the same rules twice; look for fixes that only one side got.\n"
            ),
        );
        let rows: Vec<Vec<String>> = most_common(&beside, 6)
            .into_iter()
            .map(|(name, count)| vec![name, count.to_string()])
            .collect();
        line(
            out,
            &table(
                &rows,
                &["directory of the repository", "fix commits in common"],
            ),
        );
    }
    if !large.is_empty() {
        line(
            out,
            &format!(
                "{} commits change more than 150 code files. They hide single fixes and can drop working code together with its tests:\n",
                large.len()
            ),
        );
        large.sort_by_key(|commit| std::cmp::Reverse(commit.1));
        let rows: Vec<Vec<String>> = large
            .into_iter()
            .take(6)
            .map(|(head, files)| vec![head, files.to_string()])
            .collect();
        line(out, &table(&rows, &["commit", "code files"]));
    }
}

// verus-boundary 70072a7f44e4150e2c6ebd566fea974c6d2048fc3ab43d411399cc140b5ba3c5 mechanical: reads the commits of the last days that touched the source directory, counts those whose subject reads like a fix and writes the history section.
pub fn render(tree: &Tree, days: u32, top: usize, out: &mut String) {
    line(
        out,
        &format!("## 1. History: what keeps breaking (last {days} days)\n"),
    );
    let since = format!("--since={days}.days");
    let log = git_text(
        &tree.root,
        &[
            "log",
            "--no-merges",
            &since,
            "--relative",
            "--name-only",
            "--format=%x00%s",
            "--",
            &tree.src,
        ],
    );
    if log.is_none() {
        line(out, "**No Git history could be read here.**\n");
    }
    let commits = parse_log(&log.unwrap_or_default());
    let fixes = commits
        .iter()
        .filter(|commit| reads_like_fix(&commit.head))
        .count();
    let shallow = git_text(&tree.root, &["rev-parse", "--is-shallow-repository"]);
    if shallow.as_deref().map(str::trim) == Some("true") {
        line(out, "**Shallow clone: the history is incomplete.**\n");
    }
    line(
        out,
        &format!(
            "{} commits, {} of them read like fixes (judged by the subject line).\n",
            commits.len(),
            fixes
        ),
    );
    if fixes > 0 {
        render_fixes(tree, &commits, top, out);
        render_whole_commits(tree, days, out);
    }
}
