//! [`Source`]: the draws every random word source offers, built on its words.

/// `2^-24`: the gap between consecutive [`Source::unit_f32`] results.
const F32_STEP: f32 = 1.0 / 16_777_216.0;
/// `2^-53`: the gap between consecutive [`Source::unit_f64`] results.
const F64_STEP: f64 = 1.0 / 9_007_199_254_740_992.0;

/// A source of uniform random words and the exact draws built on them. Implementors supply
/// `next_u32` and `next_u64`; every other method is defined here once, so a draw consumes the
/// same words from every source.
pub trait Source {
    /// The next 32-bit word.
    fn next_u32(&mut self) -> u32;

    /// The next 64-bit word.
    fn next_u64(&mut self) -> u64;

    /// Uniform in `0..n` by Lemire's method ("Fast Random Integer Generation in an Interval",
    /// 2019): one word in almost every draw, another only when the first falls in the biased
    /// zone. Panics when `n` is 0.
    fn below(&mut self, n: u32) -> u32 {
        assert!(n != 0, "below(0): the range 0..0 is empty");
        let mut m = u64::from(self.next_u32()) * u64::from(n);
        if (m as u32) < n {
            // (2^32 - n) mod n: the low halves that would bias the result.
            let threshold = n.wrapping_neg() % n;
            while (m as u32) < threshold {
                m = u64::from(self.next_u32()) * u64::from(n);
            }
        }
        (m >> 32) as u32
    }

    /// Uniform in `0..n` over 64-bit words, by the same method as [`Source::below`]. Panics when
    /// `n` is 0.
    fn below_u64(&mut self, n: u64) -> u64 {
        assert!(n != 0, "below_u64(0): the range 0..0 is empty");
        let mut m = u128::from(self.next_u64()) * u128::from(n);
        if (m as u64) < n {
            let threshold = n.wrapping_neg() % n;
            while (m as u64) < threshold {
                m = u128::from(self.next_u64()) * u128::from(n);
            }
        }
        (m >> 64) as u64
    }

    /// True with probability exactly `numerator / denominator` (one [`Source::below`] draw,
    /// even when the answer is certain). Panics when `denominator` is 0 or `numerator` is above
    /// it.
    fn chance(&mut self, numerator: u32, denominator: u32) -> bool {
        assert!(
            denominator != 0 && numerator <= denominator,
            "chance({numerator}, {denominator}): not a probability"
        );
        self.below(denominator) < numerator
    }

    /// Uniform on the grid `k * 2^-24` in `[0, 1)`: the top 24 bits of one word, converted
    /// exactly.
    fn unit_f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * F32_STEP
    }

    /// Uniform on the grid `k * 2^-53` in `[0, 1)`: the top 53 bits of one 64-bit word,
    /// converted exactly.
    fn unit_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * F64_STEP
    }

    /// Shuffles `items` uniformly: Fisher-Yates from the last index down, one
    /// [`Source::below`] per step (`below_u64` above `u32::MAX` items).
    fn shuffle<T>(&mut self, items: &mut [T])
    where
        Self: Sized,
    {
        for i in (1..items.len()).rev() {
            let j = match u32::try_from(i + 1) {
                Ok(n) => self.below(n) as usize,
                Err(_) => self.below_u64(i as u64 + 1) as usize,
            };
            items.swap(i, j);
        }
    }
}

impl<S: Source + ?Sized> Source for &mut S {
    fn next_u32(&mut self) -> u32 {
        (**self).next_u32()
    }

    fn next_u64(&mut self) -> u64 {
        (**self).next_u64()
    }
}
