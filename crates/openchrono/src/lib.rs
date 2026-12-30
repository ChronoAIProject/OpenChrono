//! OpenChrono formally verified decision library and CLI support.
#![allow(unexpected_cfgs)]
#![allow(
    clippy::assign_op_pattern,
    reason = "Verus loop invariants verify explicit `i = i + 1` updates reliably across arithmetic types"
)]
#![allow(
    clippy::collapsible_if,
    reason = "Rust 2024 let-chain suggestions (`if let ... && ...`) are outside the pinned tree-sitter-verus 0.23.2 grammar"
)]
#![allow(
    clippy::len_zero,
    reason = "Verus slice postconditions relate `slice.len() == 0` directly to `Seq::len()` without `is_empty` spec wrappers"
)]
#![allow(
    clippy::manual_range_contains,
    reason = "Verus does not provide a vstd `RangeInclusive::contains` specification for byte range predicates"
)]

#[cfg(not(verus_keep_ghost))]
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod verified_dag;
pub mod verified_frontend;
pub mod verified_logs;
pub mod verified_mutants;
pub mod verified_paths;
pub mod verified_platform;
pub mod verified_receipts;
pub mod verified_selection;

#[cfg(not(verus_keep_ghost))]
pub mod ci_cmd;
#[cfg(not(verus_keep_ghost))]
pub mod frontend_history;
#[cfg(not(verus_keep_ghost))]
pub mod frontend_imports;
#[cfg(not(verus_keep_ghost))]
pub mod frontend_patterns;
#[cfg(not(verus_keep_ghost))]
pub mod frontend_rules;
#[cfg(not(verus_keep_ghost))]
pub mod frontend_scan;
#[cfg(not(verus_keep_ghost))]
pub mod frontend_text;
#[cfg(not(verus_keep_ghost))]
pub mod gates;
#[cfg(not(verus_keep_ghost))]
pub mod json_strict;
#[cfg(not(verus_keep_ghost))]
pub mod kit;
#[cfg(not(verus_keep_ghost))]
pub mod local_ci;
#[cfg(not(verus_keep_ghost))]
pub mod logs;
#[cfg(not(verus_keep_ghost))]
pub mod process_runner;
#[cfg(not(verus_keep_ghost))]
pub mod rehearse;
#[cfg(not(verus_keep_ghost))]
pub mod rust_ast;
#[cfg(not(verus_keep_ghost))]
pub mod verus_cmd;
