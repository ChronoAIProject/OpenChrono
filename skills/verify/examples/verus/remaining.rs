#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        requested > available ==> result.is_none(),
        requested <= available ==> result == Some((available - requested) as u32),
))]
pub fn remaining(available: u32, requested: u32) -> Option<u32> {
    available.checked_sub(requested)
}

#[cfg(test)]
mod tests {
    use super::remaining;

    #[test]
    fn exact_remainder_including_equality() {
        assert_eq!(remaining(4, 1), Some(3));
        assert_eq!(remaining(4, 4), Some(0));
        assert_eq!(remaining(0, 0), Some(0));
        assert_eq!(remaining(u32::MAX, 0), Some(u32::MAX));
    }

    #[test]
    fn refuse_excess_without_wrapping() {
        assert_eq!(remaining(0, 1), None);
        assert_eq!(remaining(1, u32::MAX), None);
    }
}
