use sample_policy::reserve_units;

#[test]
fn admits_exact_balance_and_rejects_zero_or_excess() {
    assert_eq!(reserve_units(100, 30), Ok(70));
    assert_eq!(reserve_units(30, 30), Ok(0));
    assert_eq!(reserve_units(30, 0), Err("zero_amount"));
    assert_eq!(reserve_units(30, 31), Err("insufficient_balance"));
}
