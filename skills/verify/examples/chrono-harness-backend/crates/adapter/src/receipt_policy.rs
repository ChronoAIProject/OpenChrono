#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Pure adapter post-write invariant check before acknowledging a reservation receipt.
#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    ensures
        ok == (amount > 0 && after <= before && before - after == amount),
))]
pub fn valid_committed_balance(before: u32, amount: u32, after: u32) -> bool {
    amount > 0 && after <= before && (before - after) == amount
}
