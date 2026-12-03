//! `tessera-random` tests: published known-answer vectors, derivation, order and thread
//! independence, exact distributions, bags, seed formats and the determinism digest.

use tessera_random::Source;

mod bag;
mod determinism;
mod kat;
mod key;
mod pick;
mod seed;
mod source;
mod stream;

/// A source that returns scripted words in order, for exact edge cases. `next_u64` takes one
/// scripted 64-bit value; `next_u32` one 32-bit value. Panics when the script runs out.
pub struct Script {
    /// The 32-bit words, in order.
    words: Vec<u32>,
    /// The 64-bit words, in order.
    longs: Vec<u64>,
    /// Words drawn so far.
    pub drawn: usize,
}

impl Script {
    /// A source of these 32-bit words.
    pub fn words(words: &[u32]) -> Script {
        Script {
            words: words.to_vec(),
            longs: Vec::new(),
            drawn: 0,
        }
    }

    /// A source of these 64-bit words.
    pub fn longs(longs: &[u64]) -> Script {
        Script {
            words: Vec::new(),
            longs: longs.to_vec(),
            drawn: 0,
        }
    }
}

impl Source for Script {
    fn next_u32(&mut self) -> u32 {
        let word = self.words[self.drawn];
        self.drawn += 1;
        word
    }

    fn next_u64(&mut self) -> u64 {
        let word = self.longs[self.drawn];
        self.drawn += 1;
        word
    }
}

/// Asserts `counts` fit the expected probabilities: the chi-square statistic, normalized as
/// `(chi2 - dof) / sqrt(2 dof)`, is within 4 either way (a correct distribution fails about 1 in
/// 16,000 times).
/// Cells with zero probability must be empty.
#[track_caller]
pub fn assert_fits(counts: &[u64], probabilities: &[f64]) {
    assert_eq!(counts.len(), probabilities.len());
    let total: u64 = counts.iter().sum();
    let mut chi2 = 0.0;
    let mut cells = 0;
    for (&count, &p) in counts.iter().zip(probabilities) {
        if p == 0.0 {
            assert_eq!(count, 0, "a zero-probability cell was drawn: {counts:?}");
            continue;
        }
        let expected = p * total as f64;
        let deviation = count as f64 - expected;
        chi2 += deviation * deviation / expected;
        cells += 1;
    }
    let dof = f64::from(cells - 1);
    let z = (chi2 - dof) / (2.0 * dof).sqrt();
    assert!(
        z.abs() < 4.0,
        "chi-square z {z:.2} (chi2 {chi2:.1}, dof {dof}): {counts:?}"
    );
}

/// Asserts `counts` are uniform over their cells.
#[track_caller]
pub fn assert_uniform(counts: &[u64]) {
    assert_fits(counts, &vec![1.0 / counts.len() as f64; counts.len()]);
}
