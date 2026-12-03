//! Philox4x32-10 (Salmon, Moraes, Dror and Shaw, "Parallel Random Numbers: As Easy as 1, 2, 3",
//! SC 2011): the block function every keyed roll draws from, and the [`Generator`] trait a
//! developer's own block function plugs in through.

use crate::Key;

/// Multiplier of the first word pair.
const M0: u32 = 0xD251_1F53;
/// Multiplier of the second word pair.
const M1: u32 = 0xCD9E_8D57;
/// Weyl increment of the first key word between rounds.
const W0: u32 = 0x9E37_79B9;
/// Weyl increment of the second key word between rounds.
const W1: u32 = 0xBB67_AE85;
/// Rounds: the Random123 default, with its published known-answer vectors.
const ROUNDS: usize = 10;

/// The Philox4x32-10 block of `counter` under `key`, as Random123's `philox4x32_R(10, ...)`.
#[inline]
pub const fn philox4x32_10(counter: [u32; 4], key: [u32; 2]) -> [u32; 4] {
    let mut c = counter;
    let mut k = key;
    let mut round = 0;
    while round < ROUNDS {
        if round > 0 {
            k[0] = k[0].wrapping_add(W0);
            k[1] = k[1].wrapping_add(W1);
        }
        let p0 = M0 as u64 * c[0] as u64;
        let p1 = M1 as u64 * c[2] as u64;
        c = [
            (p1 >> 32) as u32 ^ c[1] ^ k[0],
            p1 as u32,
            (p0 >> 32) as u32 ^ c[3] ^ k[1],
            p0 as u32,
        ];
        round += 1;
    }
    c
}

/// A counter-based block function: four words for each (key, counter) pair, with no state.
/// [`Stream`](crate::Stream) draws from any generator, so a developer's own block function
/// plugs in through the same keys and paths.
pub trait Generator {
    /// Block `counter` of the stream named by `key`.
    fn block(&self, key: Key, counter: u64) -> [u32; 4];
}

/// The default generator: [`philox4x32_10`] with the block counter in the low two counter words
/// (low word first), zero in the high two, and the key's low word first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Philox;

impl Generator for Philox {
    #[inline]
    fn block(&self, key: Key, counter: u64) -> [u32; 4] {
        let k = key.value();
        philox4x32_10(
            [counter as u32, (counter >> 32) as u32, 0, 0],
            [k as u32, (k >> 32) as u32],
        )
    }
}
