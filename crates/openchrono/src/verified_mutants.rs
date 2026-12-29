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

/// Admit a clean baseline test run for a unit mutant iff the runner did not time out,
/// exited with code `0`, and reported that the named `expect_test` actually passed.
pub fn admit_baseline_mutant_run(
    timed_out: bool,
    exit_zero: bool,
    named_test_passed: bool,
) -> (admitted: bool)
    ensures
        admitted == (!timed_out && exit_zero && named_test_passed),
        !named_test_passed ==> !admitted,
{
    !timed_out && exit_zero && named_test_passed
}

/// A mutant counts as killed iff the unchanged baseline passed (including the named
/// expected test) and the named expected test failed on the mutant. Compile errors,
/// timeouts, surviving runs, other test failures and unknown test runners never count as killed.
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

pub fn pos_in_span(
    line: usize,
    col: usize,
    start_line: usize,
    start_col: usize,
    end_line: usize,
    end_col: usize,
) -> (inside: bool)
    ensures
        inside
            == ((line > start_line || (line == start_line && col >= start_col))
                && (line < end_line || (line == end_line && col <= end_col))),
{
    (line > start_line || (line == start_line && col >= start_col))
        && (line < end_line || (line == end_line && col <= end_col))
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

pub open spec fn has_double_colon_spec(b: Seq<u8>) -> bool {
    exists|i: int| 0 <= i < b.len() - 1 && #[trigger] b[i] == 58u8 && b[i + 1] == 58u8
}

pub open spec fn ends_with_double_colon_segment_spec(actual: Seq<u8>, expected: Seq<u8>) -> bool {
    actual.len() >= expected.len() + 2
        && actual[(actual.len() - expected.len() - 2) as int] == 58u8
        && actual[(actual.len() - expected.len() - 1) as int] == 58u8
        && actual.subrange((actual.len() - expected.len()) as int, actual.len() as int) == expected
}

pub open spec fn expected_test_name_matches_spec(actual: Seq<u8>, expected: Seq<u8>) -> bool {
    actual.len() > 0
        && expected.len() > 0
        && (if has_double_colon_spec(expected) {
            actual == expected
        } else {
            actual == expected || ends_with_double_colon_segment_spec(actual, expected)
        })
}

fn mutant_bytes_eq(a: &[u8], b: &[u8]) -> (eq: bool)
    ensures
        eq == (a@ == b@),
{
    if a.len() != b.len() {
        return false;
    }
    let mut i: usize = 0;
    while i < a.len()
        invariant
            0 <= i <= a.len(),
            a.len() == b.len(),
            forall|j: int| 0 <= j < i ==> a@[j] == b@[j],
        decreases a.len() - i,
    {
        if a[i] != b[i] {
            return false;
        }
        i = i + 1;
    }
    assert(a@ =~= b@);
    true
}

fn has_double_colon_bytes(b: &[u8]) -> (has: bool)
    ensures
        has == has_double_colon_spec(b@),
{
    if b.len() < 2 {
        return false;
    }
    let limit: usize = b.len() - 1;
    let mut i: usize = 0;
    while i < limit
        invariant
            0 <= i <= limit,
            b.len() >= 2,
            limit == b.len() - 1,
            forall|j: int| 0 <= j < i ==> !(#[trigger] b@[j] == 58u8 && b@[j + 1] == 58u8),
        decreases limit - i,
    {
        if b[i] == 58u8 && b[i + 1] == 58u8 {
            return true;
        }
        i = i + 1;
    }
    false
}

fn ends_with_double_colon_segment_bytes(actual: &[u8], expected: &[u8]) -> (ok: bool)
    ensures
        ok == ends_with_double_colon_segment_spec(actual@, expected@),
{
    if expected.len() > actual.len() || actual.len() - expected.len() < 2 {
        return false;
    }
    let sep: usize = actual.len() - expected.len() - 2;
    if actual[sep] != 58u8 || actual[sep + 1] != 58u8 {
        return false;
    }
    let tail = &actual[sep + 2..];
    proof {
        assert(tail@ =~= actual@.subrange((actual@.len() - expected@.len()) as int, actual@.len() as int));
    }
    mutant_bytes_eq(tail, expected)
}

/// Checks whether a trimmed reported test name matches a trimmed `expect_test`:
/// - when `expected` contains `::`, requires exact equality;
/// - when `expected` has no `::`, accepts either exact equality or an exact final
///   `::<expected>` module segment (never matching a module prefix like `target`
///   against `target::different` or slicing mid-codepoint on non-ASCII names).
pub fn is_expected_test_name_match(actual: &str, expected: &str) -> (matched: bool)
    ensures
        matched
            == expected_test_name_matches_spec(
                vstd::utf8::encode_utf8(actual@),
                vstd::utf8::encode_utf8(expected@),
            ),
{
    let a = actual.as_bytes();
    let e = expected.as_bytes();
    if a.len() == 0 || e.len() == 0 {
        return false;
    }
    if has_double_colon_bytes(e) {
        mutant_bytes_eq(a, e)
    } else {
        mutant_bytes_eq(a, e) || ends_with_double_colon_segment_bytes(a, e)
    }
}

} // verus!
