use std::collections::BTreeMap;
use sample_adapter::{apply_reservation, BalanceStore};

#[derive(Default)]
struct MemoryStore {
    rows: BTreeMap<String, u32>,
}

impl BalanceStore for MemoryStore {
    fn read_balance(&self, account: &str) -> Result<u32, &'static str> {
        self.rows.get(account).copied().ok_or("missing_account")
    }

    fn write_balance(&mut self, account: &str, remaining: u32) -> Result<(), &'static str> {
        self.rows.insert(account.to_owned(), remaining);
        Ok(())
    }
}

#[test]
fn persists_verified_remainder_and_preserves_balance_on_refusal() {
    let mut store = MemoryStore::default();
    store.rows.insert("acct-1".to_owned(), 100);

    assert_eq!(apply_reservation(&mut store, "acct-1", 40), Ok(60));
    assert_eq!(store.rows.get("acct-1"), Some(&60));

    assert_eq!(apply_reservation(&mut store, "acct-1", 61), Err("insufficient_balance"));
    assert_eq!(store.rows.get("acct-1"), Some(&60));
}
