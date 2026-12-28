//! Formal verification of non-empty gate selection, unlisted-file rejection,
//! and mechanical control-flow justification in `verus-boundary` functions.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

/// A gate passes iff it checked at least one item, found zero unlisted files,
/// and recorded zero violations.
pub fn decide_gate_coverage(
    items_checked: usize,
    unlisted_files_found: usize,
    violations_found: usize,
) -> (passed: bool)
    ensures
        passed == (items_checked > 0 && unlisted_files_found == 0 && violations_found == 0),
        items_checked == 0 ==> !passed,
        unlisted_files_found > 0 ==> !passed,
{
    items_checked > 0 && unlisted_files_found == 0 && violations_found == 0
}

/// A `// verus-boundary <sha256> <reason>` function may contain branches, loops,
/// `&&`, `||` or deciding combinators only when its reason explains what the
/// mechanical step does and names the proven function that makes the decision.
pub fn decide_boundary_function(
    control_flow_count: usize,
    reason_explains_flow: bool,
    reason_names_proven_fn: bool,
) -> (accepted: bool)
    ensures
        accepted
            == (control_flow_count == 0
                || (reason_explains_flow && reason_names_proven_fn)),
{
    control_flow_count == 0 || (reason_explains_flow && reason_names_proven_fn)
}

} // verus!
