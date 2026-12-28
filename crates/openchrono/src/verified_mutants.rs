//! Formal verification of unit-mutant kill classification and proof-control attribution.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutantRunOutcome {
    Passed,
    NamedTestFailed,
    OtherTestFailed,
    CompileError,
    TimedOut,
    UnknownRunner,
}

/// A mutant counts as killed iff the unchanged baseline passed and the named
/// expected test failed. Compile errors, timeouts, surviving runs, other test
/// failures and unknown test runners never count as killed.
pub fn is_mutant_killed(baseline_passed: bool, outcome: MutantRunOutcome) -> (killed: bool)
    ensures
        killed == (baseline_passed && outcome == MutantRunOutcome::NamedTestFailed),
        !baseline_passed ==> !killed,
        outcome == MutantRunOutcome::CompileError ==> !killed,
        outcome == MutantRunOutcome::TimedOut ==> !killed,
        outcome == MutantRunOutcome::UnknownRunner ==> !killed,
        outcome == MutantRunOutcome::OtherTestFailed ==> !killed,
        outcome == MutantRunOutcome::Passed ==> !killed,
{
    baseline_passed && matches!(outcome, MutantRunOutcome::NamedTestFailed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofControlOutcome {
    PassedVacuously,
    TargetVerificationFailed,
    UnrelatedVerificationFailed,
    CompileOrSyntaxError,
    TimedOut,
}

/// A proof control counts as verified iff `expect_output` and `function` are
/// configured, Verus failed verification inside the target function's span
/// (neither vacuous pass, syntax/compile error, timeout nor unrelated function),
/// and the diagnostic matched `expect_output`.
pub fn is_proof_control_verified(
    has_expected_pattern: bool,
    has_target_function: bool,
    outcome: ProofControlOutcome,
    matched_expected_output: bool,
) -> (verified: bool)
    ensures
        verified
            == (has_expected_pattern
                && has_target_function
                && outcome == ProofControlOutcome::TargetVerificationFailed
                && matched_expected_output),
{
    has_expected_pattern
        && has_target_function
        && matches!(outcome, ProofControlOutcome::TargetVerificationFailed)
        && matched_expected_output
}

} // verus!
