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

/// Admit a mutant test runner iff it is a recognized Cargo test command or
/// explicitly declares an `expect_failure_output` assertion marker.
pub fn is_mutant_runner_admitted(
    program_basename: &str,
    has_cargo_test_subcommand: bool,
    has_custom_failure_pattern: bool,
) -> (admitted: bool)
    ensures
        admitted
            == ((program_basename@ == "cargo"@ && has_cargo_test_subcommand)
                || has_custom_failure_pattern),
{
    (program_basename == "cargo" && has_cargo_test_subcommand) || has_custom_failure_pattern
}

/// Classify one mutated test execution into a `MutantRunOutcome`.
pub fn classify_mutant_process(
    timed_out: bool,
    runner_admitted: bool,
    exit_zero: bool,
    runner_confirmed_failure: bool,
    named_test_failed: bool,
) -> (outcome: MutantRunOutcome)
    ensures
        outcome
            == (if !runner_admitted {
                MutantRunOutcome::UnknownRunner
            } else if timed_out {
                MutantRunOutcome::TimedOut
            } else if exit_zero {
                MutantRunOutcome::Passed
            } else if !runner_confirmed_failure {
                MutantRunOutcome::CompileError
            } else if named_test_failed {
                MutantRunOutcome::NamedTestFailed
            } else {
                MutantRunOutcome::OtherTestFailed
            }),
{
    if !runner_admitted {
        MutantRunOutcome::UnknownRunner
    } else if timed_out {
        MutantRunOutcome::TimedOut
    } else if exit_zero {
        MutantRunOutcome::Passed
    } else if !runner_confirmed_failure {
        MutantRunOutcome::CompileError
    } else if named_test_failed {
        MutantRunOutcome::NamedTestFailed
    } else {
        MutantRunOutcome::OtherTestFailed
    }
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

pub fn line_in_span(line: usize, start_line: usize, end_line: usize) -> (inside: bool)
    ensures
        inside == (start_line <= line && line <= end_line),
{
    start_line <= line && line <= end_line
}

pub fn classify_proof_control_process(
    timed_out: bool,
    exit_zero: bool,
    verus_reported_errors: bool,
    hit_target_function: bool,
) -> (outcome: ProofControlOutcome)
    ensures
        outcome
            == (if timed_out {
                ProofControlOutcome::TimedOut
            } else if exit_zero {
                ProofControlOutcome::PassedVacuously
            } else if !verus_reported_errors {
                ProofControlOutcome::CompileOrSyntaxError
            } else if hit_target_function {
                ProofControlOutcome::TargetVerificationFailed
            } else {
                ProofControlOutcome::UnrelatedVerificationFailed
            }),
{
    if timed_out {
        ProofControlOutcome::TimedOut
    } else if exit_zero {
        ProofControlOutcome::PassedVacuously
    } else if !verus_reported_errors {
        ProofControlOutcome::CompileOrSyntaxError
    } else if hit_target_function {
        ProofControlOutcome::TargetVerificationFailed
    } else {
        ProofControlOutcome::UnrelatedVerificationFailed
    }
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
