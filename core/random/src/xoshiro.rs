//! [`Xoshiro256`]: Blackman and Vigna's xoshiro256++, a fast sequential generator for cosmetic
//! loops whose results may depend on draw order.

use crate::{GOLDEN, Key, Source, mix64};

/// xoshiro256++: 256 bits of state, one 64-bit word per step. Unlike a keyed
/// [`Stream`](crate::Stream), a result depends on every draw before it, so it suits cosmetic
/// work (a particle's jitter, an idle animation's choice), never simulation rolls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Xoshiro256 {
    /// The four state words, never all zero.
    state: [u64; 4],
}

impl Xoshiro256 {
    /// The generator seeded from `key` by SplitMix64: the state is the first four outputs of
    /// SplitMix64 started at the key's value. `mix64` is a bijection, so the four outputs are
    /// distinct and never all zero.
    pub fn from_key(key: Key) -> Xoshiro256 {
        let mut z = key.value();
        let state = std::array::from_fn(|_| {
            z = z.wrapping_add(GOLDEN);
            mix64(z)
        });
        Xoshiro256 { state }
    }

    /// The generator with exactly this state, as the reference implementation's vectors use it;
    /// `None` for the all-zero state, which never leaves zero.
    pub fn from_state(state: [u64; 4]) -> Option<Xoshiro256> {
        (state != [0; 4]).then_some(Xoshiro256 { state })
    }
}

impl Source for Xoshiro256 {
    /// The high half of the next 64-bit word.
    fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    fn next_u64(&mut self) -> u64 {
        let s = &mut self.state;
        let result = s[0].wrapping_add(s[3]).rotate_left(23).wrapping_add(s[0]);
        let t = s[1] << 17;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(45);
        result
    }
}
