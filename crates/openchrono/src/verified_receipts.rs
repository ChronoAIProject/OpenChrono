//! Formal verification of local check adjudication and Chrono Harness process receipts.
#![allow(unexpected_cfgs)]
use vstd::prelude::*;

verus! {

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalCheckVerdict {
    Passed,
    UnverifiedEmptySelection,
    Failed,
}

pub open spec fn all_receipts_passed_spec(receipts: Seq<bool>) -> bool {
    forall|i: int| 0 <= i < receipts.len() ==> receipts[i] == true
}

/// A local check passes iff at least one operation was selected and every
/// selected operation has a matching passing receipt. Selecting zero operations
/// yields `UnverifiedEmptySelection` (exit 3), never `Passed`.
pub fn adjudicate_local_check(
    selected_operations: usize,
    receipts_passing: &[bool],
) -> (verdict: LocalCheckVerdict)
    ensures
        (verdict == LocalCheckVerdict::Passed)
            == (selected_operations > 0
                && receipts_passing@.len() == (selected_operations as int)
                && all_receipts_passed_spec(receipts_passing@)),
        (verdict == LocalCheckVerdict::UnverifiedEmptySelection)
            == (selected_operations == 0 && receipts_passing@.len() == 0),
{
    if selected_operations == 0 {
        if receipts_passing.len() == 0 {
            return LocalCheckVerdict::UnverifiedEmptySelection;
        } else {
            return LocalCheckVerdict::Failed;
        }
    }
    if receipts_passing.len() != selected_operations {
        return LocalCheckVerdict::Failed;
    }
    let mut i: usize = 0;
    while i < receipts_passing.len()
        invariant
            0 <= i <= receipts_passing.len(),
            selected_operations > 0,
            receipts_passing.len() == selected_operations,
            forall|j: int| 0 <= j < i ==> receipts_passing@[j] == true,
        decreases receipts_passing.len() - i,
    {
        if !receipts_passing[i] {
            return LocalCheckVerdict::Failed;
        }
        i = i + 1;
    }
    LocalCheckVerdict::Passed
}

pub fn is_process_receipt_passing(
    exit_code_zero: bool,
    no_failure: bool,
    no_exit_signal: bool,
    owned_work_joined: bool,
    stdout_complete: bool,
    stderr_complete: bool,
    digests_match: bool,
) -> (ok: bool)
    ensures
        ok == (exit_code_zero
            && no_failure
            && no_exit_signal
            && owned_work_joined
            && stdout_complete
            && stderr_complete
            && digests_match),
{
    exit_code_zero
        && no_failure
        && no_exit_signal
        && owned_work_joined
        && stdout_complete
        && stderr_complete
        && digests_match
}

} // verus!
