//! OpenChrono formally verified decision library and CLI support.
#![allow(unexpected_cfgs)]

pub const VERSION: &str = "0.5.0";

pub mod verified_dag;
pub mod verified_logs;
pub mod verified_mutants;
pub mod verified_paths;
pub mod verified_platform;
pub mod verified_receipts;
pub mod verified_selection;

#[cfg(not(verus_keep_ghost))]
pub mod gates;
#[cfg(not(verus_keep_ghost))]
pub mod json_strict;
#[cfg(not(verus_keep_ghost))]
pub mod rust_ast;
