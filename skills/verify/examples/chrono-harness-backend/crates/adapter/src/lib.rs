pub mod receipt_policy;

use sample_policy::reserve_units;

pub trait BalanceStore {
    fn read_balance(&self, account: &str) -> Result<u32, &'static str>;
    fn write_balance(&mut self, account: &str, remaining: u32) -> Result<(), &'static str>;
}

// verus-boundary 65f66082beb1da9ba66258709436085fba6fb1cb6b8893c7acad9cf8e42b636e Reads current balance from BalanceStore, delegates admission to sample_policy::reserve_units, and writes the new balance without branching.
pub fn apply_reservation<S: BalanceStore>(
    store: &mut S,
    account: &str,
    amount: u32,
) -> Result<u32, &'static str> {
    let current = store.read_balance(account)?;
    let remaining = reserve_units(current, amount)?;
    store.write_balance(account, remaining)?;
    Ok(remaining)
}
