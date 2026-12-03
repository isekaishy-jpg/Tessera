//! Keyed bags: draws without replacement that need no stored state beyond the caller's draw
//! count. [`perm`] is the keyed permutation; [`Bag`] maps its positions to items.

use crate::{GOLDEN, Key, mix64};
use std::fmt;

/// Rounds of [`perm`]: a position escapes every swap with probability `2^-24`, the bound on its
/// distance from uniform. Measured uniform from 12 rounds at bag sizes 2 to 1000.
const ROUNDS: u64 = 24;

/// Position `index` of the permutation of `0..len` that `key` selects: a swap-or-not shuffle
/// (Hoang, Morris and Rogaway, CRYPTO 2012). Each round is an involution of `0..len`, so the
/// result is an exact permutation of any `len`. Panics when `index >= len`.
pub fn perm(key: Key, len: u64, index: u64) -> u64 {
    assert!(index < len, "perm: index {index} is outside 0..{len}");
    let mut x = index;
    for round in 1..=ROUNDS {
        let round_key = mix64(key.value().wrapping_add(round.wrapping_mul(GOLDEN)));
        let offset = ((u128::from(round_key) * u128::from(len)) >> 64) as u64;
        // offset - x (mod len), both in 0..len.
        let partner = if offset >= x {
            offset - x
        } else {
            len - (x - offset)
        };
        // Both members of a pair see the same bit, so they swap together.
        if mix64(x.max(partner) ^ round_key) >> 63 == 1 {
            x = partner;
        }
    }
    x
}

/// Why a bag could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BagError {
    /// The bag holds no marbles.
    Empty,
    /// The marble counts sum past `u64::MAX`.
    Overflow,
}

impl fmt::Display for BagError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BagError::Empty => "the bag holds no marbles",
            BagError::Overflow => "the bag's marble counts sum past u64::MAX",
        })
    }
}

impl std::error::Error for BagError {}

/// A keyed marble bag: each item has a count of marbles, and every cycle of
/// [`Bag::marbles`] draws hands out each marble once, in an order the key and the cycle number
/// select. The only state is the caller's draw count, so a bag is replayed, rewound or skipped
/// ahead by its count alone.
///
/// Nested bags: when a marble names a child bag, the caller draws from the child with the
/// child's own count, so a child advances only when its parent hands out its marble.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bag<T> {
    /// The bag's key; cycle `c` uses `key.derive(c)`.
    key: Key,
    /// The items, in the order given.
    items: Vec<T>,
    /// Running marble totals: item `i` owns marbles `ends[i - 1]..ends[i]`.
    ends: Vec<u64>,
}

impl<T> Bag<T> {
    /// The bag of `marbles`, each an item with its count; zero-count items are never drawn.
    pub fn new(key: Key, marbles: impl IntoIterator<Item = (T, u32)>) -> Result<Bag<T>, BagError> {
        let mut items = Vec::new();
        let mut ends = Vec::new();
        let mut sum: u64 = 0;
        for (item, count) in marbles {
            sum = sum
                .checked_add(u64::from(count))
                .ok_or(BagError::Overflow)?;
            items.push(item);
            ends.push(sum);
        }
        if sum == 0 {
            return Err(BagError::Empty);
        }
        Ok(Bag { key, items, ends })
    }

    /// The marbles in one cycle: the sum of the counts.
    pub fn marbles(&self) -> u64 {
        // `new` refuses an empty bag, so there is a last total.
        self.ends[self.ends.len() - 1]
    }

    /// The marble handed out by draw number `count` (0 for the first draw): position
    /// `count % marbles` of cycle `count / marbles`.
    pub fn marble(&self, count: u64) -> u64 {
        let marbles = self.marbles();
        perm(self.key.derive(count / marbles), marbles, count % marbles)
    }

    /// The item of draw number `count`. The caller stores `count` and increments it after each
    /// draw.
    pub fn draw(&self, count: u64) -> &T {
        let marble = self.marble(count);
        &self.items[self.ends.partition_point(|&end| end <= marble)]
    }
}
