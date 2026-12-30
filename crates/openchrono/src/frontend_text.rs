//! Text helpers of `openchrono frontend-scan`: comment removal, word ranges, the pattern
//! notation of the report rows, Markdown tables and relative paths.
//!
//! Everything here reads and converts text. Which path is source, which import counts and
//! which row is shown are decided in `verified_frontend`.

use crate::verified_frontend::{is_space_byte, is_word_byte};
use std::collections::BTreeMap;

/// One file prepared for counting.
#[derive(Debug, Clone, Default)]
pub struct Doc {
    /// The text that patterns are counted in.
    pub text: String,
    /// `text` with ASCII letters in lower case, same byte offsets.
    pub lower: String,
    /// Byte ranges of the maximal runs of ASCII letters, digits and underscores.
    pub words: Vec<(usize, usize)>,
}

/// One alternative of a report row. A row counts the words that match any of its word
/// alternatives once, and adds the occurrences of its text alternatives.
#[derive(Clone, Copy)]
pub enum Pat {
    /// The whole word.
    Word(&'static str),
    /// The whole word directly followed by this text.
    WordThen(&'static str, &'static str),
    /// The whole word as a call: `name(` or `name<T>(`.
    Call(&'static str),
    /// A word that starts with this text, as a call.
    CallStarting(&'static str),
    /// A word that starts with the first and ends with the second text, as a call.
    CallBetween(&'static str, &'static str),
    /// `.name(`.
    Member(&'static str),
    /// `<name` with the whole word as the tag name.
    Tag(&'static str),
    /// `<Name` where the tag name ends with this text.
    TagEnding(&'static str),
    /// `<Name` where the tag name contains this text.
    TagContaining(&'static str),
    /// This literal text.
    Text(&'static str),
    /// This literal text, ASCII case ignored. Write it in lower case.
    TextNoCase(&'static str),
    /// A counter written by hand for one pattern.
    Custom(fn(&Doc) -> usize),
}

/// One row of a pattern table.
#[derive(Clone, Copy)]
pub struct Row {
    pub label: &'static str,
    pub any: &'static [Pat],
}

// verus-boundary 35d241f3756802856d659df0ac01e843bb7789e63c7373251f2472115e9f51bd mechanical: scans for the first occurrence of a byte sequence at or after an offset.
pub fn find_from(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from > bytes.len() {
        return None;
    }
    bytes[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| at + from)
}

// verus-boundary f5c11f1c33b44fd53af3139115f93645a7cba0037cf58f7b452d89b274f3dab3 mechanical: scans source text and writes it without block comments and without line comments, keeping `//` that follows a colon, a quote, a backtick or a backslash.
pub fn strip_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut kept: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut at = 0usize;
    let mut closes_ahead = true;
    while at < bytes.len() {
        if bytes[at] == b'/' && at + 1 < bytes.len() {
            if bytes[at + 1] == b'*' {
                if closes_ahead {
                    if let Some(close) = find_from(bytes, at + 2, b"*/") {
                        at = close + 2;
                        continue;
                    }
                    closes_ahead = false;
                }
            } else if bytes[at + 1] == b'/' {
                let protected =
                    at > 0 && matches!(bytes[at - 1], b':' | b'"' | b'\'' | b'`' | b'\\');
                if !protected {
                    while at < bytes.len() && bytes[at] != b'\n' {
                        at += 1;
                    }
                    continue;
                }
            }
        }
        kept.push(bytes[at]);
        at += 1;
    }
    String::from_utf8_lossy(&kept).into_owned()
}

// verus-boundary 444e94e701f15ea2fa749be14681de7d8111d45fb75e32cc15b9c16a973f1d35 Scans a text and collects the byte ranges of its maximal word runs, taking the word bytes from is_word_byte.
pub fn word_ranges(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        if is_word_byte(bytes[at]) {
            let start = at;
            while at < bytes.len() && is_word_byte(bytes[at]) {
                at += 1;
            }
            ranges.push((start, at));
        } else {
            at += 1;
        }
    }
    ranges
}

// verus-boundary d46cff5260db79918313a17de9fb0c2ba7d07b7d13ffd433496b6277e4e669e7 mechanical: converts one text into its lower-case copy and its word ranges.
pub fn prepare(text: String) -> Doc {
    let lower = text.to_ascii_lowercase();
    let words = word_ranges(&text);
    Doc { text, lower, words }
}

// verus-boundary f9dcf9fd890e809f194834fa52787247cffb48e5beb8870ff678e30c55f4579f mechanical: extracts the text of the word with this index.
pub fn word_at(doc: &Doc, index: usize) -> &str {
    let (start, end) = doc.words[index];
    &doc.text[start..end]
}

// verus-boundary 3132e6ee281e872a8e1513b34681620717ebcabd99d569ca0fd6dd49b6247a84 Scans forward to the first offset that holds no white space, taking white space from is_space_byte.
pub fn skip_spaces(bytes: &[u8], from: usize) -> usize {
    let mut at = from;
    while at < bytes.len() && is_space_byte(bytes[at]) {
        at += 1;
    }
    at
}

// verus-boundary 0071d69cc770982dfce3a736908a9d0bfefa2ada406f4001f9adccb14879709e Scans backward to the last byte before an offset that is no white space, taking white space from is_space_byte.
pub fn last_before(bytes: &[u8], before: usize) -> Option<usize> {
    let mut at = before.min(bytes.len());
    while at > 0 {
        at -= 1;
        if !is_space_byte(bytes[at]) {
            return Some(at);
        }
    }
    None
}

// verus-boundary 364ea6f5f027842f66fe6a0c21d157c9d2fb920b44206ae28ca39b72348e1a90 Checks whether only white space, and at least one byte of it, lies between this word and the next, taking white space from is_space_byte.
pub fn next_word_after_space(doc: &Doc, index: usize) -> bool {
    if index + 1 >= doc.words.len() {
        return false;
    }
    let gap = &doc.text.as_bytes()[doc.words[index].1..doc.words[index + 1].0];
    !gap.is_empty() && gap.iter().all(|byte| is_space_byte(*byte))
}

// verus-boundary 3908e79d2416cfe48c5393094117e0415c4249453464dee12697a9bd2c257725 mechanical: scans whether a call starts at this offset, written as `(` or as type arguments without parentheses followed by `(`.
pub fn call_follows(bytes: &[u8], end: usize) -> bool {
    match bytes.get(end) {
        Some(b'(') => true,
        Some(b'<') => {
            let mut at = end + 1;
            while at < bytes.len() && bytes[at] != b'(' && bytes[at] != b')' {
                if bytes[at] == b'>' && bytes.get(at + 1) == Some(&b'(') {
                    return true;
                }
                at += 1;
            }
            false
        }
        _ => false,
    }
}

// verus-boundary 039fff376d1745d334a27661af8c9009b860c34c494602d96118da97b9e7faa4 mechanical: checks one word and the bytes around it against one word alternative of a row; text and hand-written alternatives never match here.
pub fn word_matches(doc: &Doc, index: usize, pat: &Pat) -> bool {
    let (start, end) = doc.words[index];
    let bytes = doc.text.as_bytes();
    let word = &doc.text[start..end];
    let after_tag = start > 0 && bytes[start - 1] == b'<';
    match *pat {
        Pat::Word(name) => word == name,
        Pat::WordThen(name, then) => word == name && doc.text[end..].starts_with(then),
        Pat::Call(name) => word == name && call_follows(bytes, end),
        Pat::CallStarting(prefix) => word.starts_with(prefix) && call_follows(bytes, end),
        Pat::CallBetween(prefix, suffix) => {
            word.len() >= prefix.len() + suffix.len()
                && word.starts_with(prefix)
                && word.ends_with(suffix)
                && call_follows(bytes, end)
        }
        Pat::Member(name) => {
            word == name && start > 0 && bytes[start - 1] == b'.' && bytes.get(end) == Some(&b'(')
        }
        Pat::Tag(name) => after_tag && word == name,
        Pat::TagEnding(suffix) => after_tag && word.ends_with(suffix),
        Pat::TagContaining(part) => after_tag && word.contains(part),
        Pat::Text(_) | Pat::TextNoCase(_) | Pat::Custom(_) => false,
    }
}

// verus-boundary c01a36d5d2911d811fa92af9c75795e4a1ae90b17bd83791b908a4da553d3b6c mechanical: scans one text for one row and counts each word that matches a word alternative once, plus every text and hand-written alternative.
pub fn count_row(doc: &Doc, any: &[Pat]) -> usize {
    let mut total = 0usize;
    for pat in any {
        total += match *pat {
            Pat::Text(text) => doc.text.matches(text).count(),
            Pat::TextNoCase(text) => doc.lower.matches(text).count(),
            Pat::Custom(counter) => counter(doc),
            _ => 0,
        };
    }
    let has_word_alternative = any
        .iter()
        .any(|pat| !matches!(pat, Pat::Text(_) | Pat::TextNoCase(_) | Pat::Custom(_)));
    if has_word_alternative {
        for index in 0..doc.words.len() {
            if any.iter().any(|pat| word_matches(doc, index, pat)) {
                total += 1;
            }
        }
    }
    total
}

// verus-boundary 5b1d6eea02e3a73ad79880b2cc90d7e4be1edac1105d664fe177834b5e8eea8f mechanical: iterates over many files, sums one row and counts the files with at least one occurrence.
pub fn count_in<'a>(docs: impl Iterator<Item = &'a Doc>, any: &[Pat]) -> (usize, usize) {
    let mut uses = 0usize;
    let mut files = 0usize;
    for doc in docs {
        let found = count_row(doc, any);
        uses += found;
        if found > 0 {
            files += 1;
        }
    }
    (uses, files)
}

// verus-boundary 8424630b9b802e56620d93b380b47cbeca41c0fd77508cef76e3852f196f2a27 mechanical: formats rows as a Markdown table with escaped bars, or as one line when there are no rows.
pub fn table(rows: &[Vec<String>], head: &[&str]) -> String {
    if rows.is_empty() {
        return "_none found_\n".to_owned();
    }
    let mut text = format!("| {} |\n|{}\n", head.join(" | "), "---|".repeat(head.len()));
    for row in rows {
        let cells: Vec<String> = row.iter().map(|cell| cell.replace('|', "\\|")).collect();
        text.push_str(&format!("| {} |\n", cells.join(" | ")));
    }
    text
}

// verus-boundary dec150e53ee7b77860998e3b945fe04414fce75e7f2a2a48db61d99cb52a3f13 mechanical: writes one line to the report.
pub fn line(out: &mut String, text: &str) {
    out.push_str(text);
    out.push('\n');
}

// verus-boundary f2f92701abf5cd29fb3ffc140e1097727c48b8f6088687911ae99068b483471b mechanical: collects counted names ordered by count, largest first, then by name, and keeps the first `limit`.
pub fn most_common(counts: &BTreeMap<String, usize>, limit: usize) -> Vec<(String, usize)> {
    let mut rows: Vec<(String, usize)> = counts
        .iter()
        .map(|(name, count)| (name.clone(), *count))
        .collect();
    rows.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    rows.truncate(limit);
    rows
}

// verus-boundary e97c82b26258b3f84979588bcb5072da3b6aaffb6d6c01fdeeccebf81c8e8041 mechanical: formats names in backticks joined with commas, or returns the fallback for an empty list.
pub fn code_list(names: &[String], fallback: &str) -> String {
    if names.is_empty() {
        return fallback.to_owned();
    }
    names
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

// verus-boundary b00f493358c2d3c02c5973c84cfe8f26504108e05f2f69dd0b12b313027b3e38 mechanical: extracts the part of a relative path after its last slash.
pub fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

// verus-boundary a8477e575f6d3b6ddc738f978b6976b4f7ef086fcf4a159f95589b20f15e6eb8 mechanical: extracts the part of a relative path before its last slash, or an empty text.
pub fn dir_name(path: &str) -> &str {
    path.rfind('/').map_or("", |slash| &path[..slash])
}

// verus-boundary 7d9413fc83476af008e87214fd5d662bfc6e94e6c95eb5d4269caa3e537c2ed5 mechanical: extracts the text after the last dot of the file name, or an empty text.
pub fn extension(path: &str) -> &str {
    let name = base_name(path);
    name.rfind('.').map_or("", |dot| &name[dot + 1..])
}

// verus-boundary 333ded31927d3a1a045024b0897fdd3d13da11fcd4283a0480eea40304dd0466 mechanical: normalizes two joined relative paths by removing `.`, empty and resolvable `..` parts.
pub fn join_normal(base: &str, rest: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(rest.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

// verus-boundary b61ff3cba210cc602b0d37d72684fd268a2625ff77d6eec39a9095454e72a0c5 mechanical: scans a text and counts its line breaks.
pub fn line_count(text: &str) -> usize {
    text.bytes().filter(|byte| *byte == b'\n').count()
}
