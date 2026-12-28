//! Two pre-scoped request keys compete for one capacity pool.
//! Users, key assignment, storage and delivery are outside this transition.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub struct Pool {
    pub available: u32,
    // A positive value is the receipt for that key. Zero means unclaimed.
    pub left: u32,
    pub right: u32,
}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub enum Outcome {
    Accepted,
    Replay,
    Conflict,
    Invalid,
    Insufficient,
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result.available == capacity, result.left == 0, result.right == 0,
))]
pub fn initial(capacity: u32) -> Pool {
    Pool {
        available: capacity,
        left: 0,
        right: 0,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result.1 is Invalid) == (amount == 0),
        (result.1 is Replay) == (amount > 0 &&
            (if right { pool.right } else { pool.left }) == amount),
        (result.1 is Conflict) == (amount > 0 &&
            (if right { pool.right } else { pool.left }) > 0 &&
            (if right { pool.right } else { pool.left }) != amount),
        (result.1 is Insufficient) == (amount > pool.available &&
            (if right { pool.right } else { pool.left }) == 0),
        (result.1 is Accepted) == (amount > 0 && amount <= pool.available &&
            (if right { pool.right } else { pool.left }) == 0),
        result.1 is Accepted ==> result.0.available == pool.available - amount,
        result.1 is Accepted && right ==> result.0.right == amount && result.0.left == pool.left,
        result.1 is Accepted && !right ==> result.0.left == amount && result.0.right == pool.right,
        !(result.1 is Accepted) ==> result.0 == pool,
        result.0.available as int + result.0.left + result.0.right ==
            pool.available as int + pool.left + pool.right,
))]
pub fn reserve(pool: Pool, right: bool, amount: u32) -> (Pool, Outcome) {
    if amount == 0 {
        return (pool, Outcome::Invalid);
    }
    let previous = if right { pool.right } else { pool.left };
    if previous == amount {
        return (pool, Outcome::Replay);
    }
    if previous != 0 {
        return (pool, Outcome::Conflict);
    }
    if amount > pool.available {
        return (pool, Outcome::Insufficient);
    }
    let next = Pool {
        available: pool.available - amount,
        left: if right { pool.left } else { amount },
        right: if right { amount } else { pool.right },
    };
    (next, Outcome::Accepted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(pool: &mut Pool, right: bool, amount: u32) -> Outcome {
        let (next, outcome) = reserve(*pool, right, amount);
        *pool = next;
        outcome
    }

    #[test]
    fn lost_reply_then_retry_and_competitor() {
        let mut pool = initial(1);
        assert_eq!(apply(&mut pool, false, 1), Outcome::Accepted);
        assert_eq!(apply(&mut pool, true, 1), Outcome::Insufficient);
        assert_eq!(apply(&mut pool, false, 1), Outcome::Replay);
        assert_eq!(apply(&mut pool, false, 2), Outcome::Conflict);
        assert_eq!(
            pool,
            Pool {
                available: 0,
                left: 1,
                right: 0
            }
        );
    }

    // Both decisions can be correct on the same stale snapshot. Only a
    // conditional commit may turn either decision into a success response.
    #[test]
    fn one_winner_when_two_writers_observe_the_last_slot() {
        use std::sync::{Barrier, Mutex};

        let stored = Mutex::new(initial(1));
        let both_read = Barrier::new(2);
        let attempt = |right| {
            let observed = *stored.lock().unwrap();
            let (candidate, outcome) = reserve(observed, right, 1);
            both_read.wait();
            assert_eq!(outcome, Outcome::Accepted);

            let mut current = stored.lock().unwrap();
            if *current == observed {
                *current = candidate;
                return Outcome::Accepted;
            }
            // The other writer committed. Re-evaluate under the lock.
            apply(&mut current, right, 1)
        };
        let results = std::thread::scope(|scope| {
            let left = scope.spawn(|| attempt(false));
            let right = scope.spawn(|| attempt(true));
            [left.join().unwrap(), right.join().unwrap()]
        });

        assert!(results.contains(&Outcome::Accepted));
        assert!(results.contains(&Outcome::Insufficient));
        let pool = stored.into_inner().unwrap();
        assert_eq!(pool.available, 0);
        assert_eq!(pool.left + pool.right, 1);
    }

    #[test]
    fn reject_zero_and_preserve_both_receipts() {
        let mut pool = initial(u32::MAX);
        assert_eq!(apply(&mut pool, true, 0), Outcome::Invalid);
        assert_eq!(apply(&mut pool, true, 1), Outcome::Accepted);
        assert_eq!(apply(&mut pool, false, u32::MAX - 1), Outcome::Accepted);
        assert_eq!(apply(&mut pool, true, 1), Outcome::Replay);
        assert_eq!(pool.available, 0);
        assert_eq!(pool.left, u32::MAX - 1);
        assert_eq!(pool.right, 1);
    }
}
