#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Pure domain decision: admit a positive reservation within available balance.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        amount == 0 ==> result.is_err(),
        amount > balance ==> result.is_err(),
        amount > 0 && amount <= balance ==> result == Ok((balance - amount) as u32),
))]
pub fn reserve_units(balance: u32, amount: u32) -> Result<u32, &'static str> {
    if amount == 0 {
        return Err("zero_amount");
    }
    if amount > balance {
        return Err("insufficient_balance");
    }
    Ok(balance - amount)
}
