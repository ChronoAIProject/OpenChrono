//! Decisions of `openchrono frontend-scan`: what a path is, which directory level is
//! compared, what an import counts as, and every threshold that shows or leaves out a row.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

pub const MAX_SCAN_DAYS: u32 = 3650;

pub const MAX_SCAN_TOP: usize = 100;

pub const EMBEDDED_DATA_BYTES: usize = 600_000;

pub const EMBEDDED_DATA_LINE_BYTES: usize = 20_000;

pub const LARGE_COMMIT_CODE_FILES: usize = 150;

pub const STATE_HEAVY_ABOVE: usize = 5;

pub open spec fn word_byte_spec(b: u8) -> bool {
    (48u8 <= b && b <= 57u8) || (65u8 <= b && b <= 90u8) || (97u8 <= b && b <= 122u8) || b == 95u8
}

/// ASCII letter, digit or underscore: the bytes that make up one word of source text.
pub fn is_word_byte(b: u8) -> (word: bool)
    ensures
        word == word_byte_spec(b),
{
    (48u8 <= b && b <= 57u8) || (65u8 <= b && b <= 90u8) || (97u8 <= b && b <= 122u8) || b == 95u8
}

pub open spec fn hex_byte_spec(b: u8) -> bool {
    (48u8 <= b && b <= 57u8) || (65u8 <= b && b <= 70u8) || (97u8 <= b && b <= 102u8)
}

pub fn is_hex_byte(b: u8) -> (hex: bool)
    ensures
        hex == hex_byte_spec(b),
{
    (48u8 <= b && b <= 57u8) || (65u8 <= b && b <= 70u8) || (97u8 <= b && b <= 102u8)
}

pub open spec fn space_byte_spec(b: u8) -> bool {
    b == 32u8 || b == 9u8 || b == 10u8 || b == 13u8 || b == 11u8 || b == 12u8
}

pub fn is_space_byte(b: u8) -> (space: bool)
    ensures
        space == space_byte_spec(b),
{
    b == 32u8 || b == 9u8 || b == 10u8 || b == 13u8 || b == 11u8 || b == 12u8
}

pub open spec fn scan_options_spec(days: u32, top: usize, depth: u8) -> bool {
    1 <= days && days <= MAX_SCAN_DAYS && 1 <= top && top <= MAX_SCAN_TOP && depth <= 2
}

/// `depth` 0 lets the scan choose the directory level; 1 and 2 fix it.
pub fn admit_scan_options(days: u32, top: usize, depth: u8) -> (ok: bool)
    ensures
        ok == scan_options_spec(days, top, depth),
{
    1 <= days && days <= MAX_SCAN_DAYS && 1 <= top && top <= MAX_SCAN_TOP && depth <= 2
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Skipped,
    Source,
    Test,
    Style,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathFacts {
    pub skip_marker: bool,
    pub code_extension: bool,
    pub style_extension: bool,
    pub test_marker: bool,
    pub inside_source_root: bool,
}

pub open spec fn path_kind_spec(f: PathFacts) -> PathKind {
    if f.skip_marker {
        PathKind::Skipped
    } else if f.code_extension && f.test_marker {
        PathKind::Test
    } else if f.code_extension && f.inside_source_root {
        PathKind::Source
    } else if f.style_extension && f.inside_source_root {
        PathKind::Style
    } else {
        PathKind::Other
    }
}

/// A skipped path is never read. A test file counts as a test wherever it lies; source and
/// style sheets count only below the source root.
pub fn classify_path(f: &PathFacts) -> (kind: PathKind)
    ensures
        kind == path_kind_spec(*f),
{
    if f.skip_marker {
        PathKind::Skipped
    } else if f.code_extension && f.test_marker {
        PathKind::Test
    } else if f.code_extension && f.inside_source_root {
        PathKind::Source
    } else if f.style_extension && f.inside_source_root {
        PathKind::Style
    } else {
        PathKind::Other
    }
}

pub open spec fn embedded_data_spec(bytes: usize, longest_line: usize) -> bool {
    bytes > EMBEDDED_DATA_BYTES || longest_line > EMBEDDED_DATA_LINE_BYTES
}

/// Bundled or embedded data says nothing about structure, so the scan leaves it out.
pub fn is_embedded_data(bytes: usize, longest_line: usize) -> (data: bool)
    ensures
        data == embedded_data_spec(bytes, longest_line),
{
    bytes > EMBEDDED_DATA_BYTES || longest_line > EMBEDDED_DATA_LINE_BYTES
}

pub open spec fn dominant_directory_spec(files: usize, total: usize) -> bool {
    files as int * 10 > total as int * 3
}

/// A first-level directory that holds more than three tenths of the source files.
pub fn is_dominant_directory(files: usize, total: usize) -> (dominant: bool)
    ensures
        dominant == dominant_directory_spec(files, total),
{
    (files as u128) * 10 > (total as u128) * 3
}

pub open spec fn area_level_spec(
    depth: u8,
    parts: usize,
    first_is_container: bool,
    first_is_dominant: bool,
) -> u8 {
    if parts <= 1 {
        0u8
    } else if (depth == 2 || (depth == 0 && (first_is_container || first_is_dominant)))
        && parts > 2 {
        2u8
    } else {
        1u8
    }
}

/// How many leading path parts name the directory a file is compared under: 0 for a file
/// directly below the source root, otherwise 1 or 2.
pub fn area_level(depth: u8, parts: usize, first_is_container: bool, first_is_dominant: bool) -> (level:
    u8)
    ensures
        level == area_level_spec(depth, parts, first_is_container, first_is_dominant),
{
    if parts <= 1 {
        0
    } else if (depth == 2 || (depth == 0 && (first_is_container || first_is_dominant)))
        && parts > 2 {
        2
    } else {
        1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportFacts {
    pub resolved: bool,
    pub same_file: bool,
    pub type_only: bool,
    pub lazy: bool,
    pub same_area: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportEffect {
    pub reaches_target: bool,
    pub counts_type_only: bool,
    pub joins_file_graph: bool,
    pub counts_cross_directory: bool,
}

pub open spec fn import_effect_spec(f: ImportFacts) -> ImportEffect {
    if !f.resolved || f.same_file {
        ImportEffect {
            reaches_target: false,
            counts_type_only: false,
            joins_file_graph: false,
            counts_cross_directory: false,
        }
    } else if f.type_only {
        ImportEffect {
            reaches_target: true,
            counts_type_only: !f.same_area,
            joins_file_graph: false,
            counts_cross_directory: false,
        }
    } else {
        ImportEffect {
            reaches_target: true,
            counts_type_only: false,
            joins_file_graph: !f.lazy,
            counts_cross_directory: !f.same_area,
        }
    }
}

/// What one import statement adds to the report. A type-only import never joins the file
/// graph or the directory counts, and a lazy import joins the counts but no cycle.
pub fn decide_import_effect(f: &ImportFacts) -> (effect: ImportEffect)
    ensures
        effect == import_effect_spec(*f),
{
    if !f.resolved || f.same_file {
        ImportEffect {
            reaches_target: false,
            counts_type_only: false,
            joins_file_graph: false,
            counts_cross_directory: false,
        }
    } else if f.type_only {
        ImportEffect {
            reaches_target: true,
            counts_type_only: !f.same_area,
            joins_file_graph: false,
            counts_cross_directory: false,
        }
    } else {
        ImportEffect {
            reaches_target: true,
            counts_type_only: false,
            joins_file_graph: !f.lazy,
            counts_cross_directory: !f.same_area,
        }
    }
}

pub open spec fn large_commit_spec(code_files: usize) -> bool {
    code_files > LARGE_COMMIT_CODE_FILES
}

pub fn is_large_commit(code_files: usize) -> (large: bool)
    ensures
        large == large_commit_spec(code_files),
{
    code_files > LARGE_COMMIT_CODE_FILES
}

/// A word, a hook, a name or a group is listed only when it occurs more than once.
pub fn occurs_repeatedly(count: usize) -> (repeated: bool)
    ensures
        repeated == (count > 1),
{
    count > 1
}

pub open spec fn state_heavy_spec(state: usize, effects: usize, refs: usize) -> bool {
    state as int + effects as int + refs as int > STATE_HEAVY_ABOVE as int
}

pub fn is_state_heavy(state: usize, effects: usize, refs: usize) -> (heavy: bool)
    ensures
        heavy == state_heavy_spec(state, effects, refs),
{
    (state as u128) + (effects as u128) + (refs as u128) > STATE_HEAVY_ABOVE as u128
}

pub open spec fn unimported_summary_spec(unimported: usize, total: usize) -> bool {
    (unimported as int) * 10 < (total as int) * 4
}

/// When four tenths or more of the files are imported by nothing, the import resolution
/// has failed for this project and the summary line would mislead.
pub fn shows_unimported_summary(unimported: usize, total: usize) -> (shown: bool)
    ensures
        shown == unimported_summary_spec(unimported, total),
{
    (unimported as u128) * 10 < (total as u128) * 4
}

} // verus!
