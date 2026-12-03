//! Weighted picks with exact integer probabilities: [`AliasTable`] for fixed weights,
//! [`WeightTree`] for changing weights and picks without replacement.

use crate::Source;
use std::fmt;

/// Why a weight table could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeightError {
    /// No rows.
    Empty,
    /// Every weight is zero.
    Zero,
    /// More than `u32::MAX` rows.
    TooMany,
}

impl fmt::Display for WeightError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WeightError::Empty => "the weight table has no rows",
            WeightError::Zero => "every weight is zero",
            WeightError::TooMany => "the weight table has more than u32::MAX rows",
        })
    }
}

impl std::error::Error for WeightError {}

/// Checks the rows every table accepts: one to `u32::MAX` of them, not all zero. Returns their
/// total weight, which fits `u64` (`u32::MAX` rows of at most `u32::MAX`).
fn total(weights: &[u32]) -> Result<u64, WeightError> {
    if weights.is_empty() {
        return Err(WeightError::Empty);
    }
    if u32::try_from(weights.len()).is_err() {
        return Err(WeightError::TooMany);
    }
    match weights.iter().map(|&w| u64::from(w)).sum() {
        0 => Err(WeightError::Zero),
        total => Ok(total),
    }
}

/// Vose's alias table in integers. Row `i` is picked with probability exactly `w_i / W` (`W` the
/// total weight), with two draws per pick; zero-weight rows are never picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AliasTable {
    /// Per column, the threshold in `0..=total` below which the column's own row is picked.
    cut: Vec<u64>,
    /// Per column, the row picked at or above the threshold.
    alias: Vec<u32>,
    /// The total weight `W`.
    total: u64,
}

impl AliasTable {
    /// The table for `weights`, one per row.
    pub fn new(weights: &[u32]) -> Result<AliasTable, WeightError> {
        let total = total(weights)?;
        let n = weights.len() as u64;
        // Each row's weight scaled by n against the per-column target W, so every column holds
        // exactly W and the arithmetic stays exact.
        let mut scaled: Vec<u64> = weights.iter().map(|&w| u64::from(w) * n).collect();
        let mut cut = vec![total; weights.len()];
        let mut alias: Vec<u32> = (0..weights.len() as u32).collect();
        let (mut small, mut large): (Vec<u32>, Vec<u32>) =
            (0..weights.len() as u32).partition(|&i| scaled[i as usize] < total);
        while let (Some(&s), Some(&l)) = (small.last(), large.last()) {
            small.pop();
            cut[s as usize] = scaled[s as usize];
            alias[s as usize] = l;
            // The large row gives the small column what it lacks.
            let rest = scaled[l as usize] - (total - scaled[s as usize]);
            scaled[l as usize] = rest;
            if rest < total {
                large.pop();
                small.push(l);
            }
        }
        // Exact arithmetic leaves both lists empty together; any column left over is full.
        Ok(AliasTable { cut, alias, total })
    }

    /// The number of rows.
    pub fn rows(&self) -> usize {
        self.cut.len()
    }

    /// A row drawn in proportion to its weight: a column by [`Source::below`], then the
    /// column's row or its alias by [`Source::below_u64`] against the threshold.
    pub fn pick(&self, source: &mut impl Source) -> usize {
        let column = source.below(self.cut.len() as u32) as usize;
        if source.below_u64(self.total) < self.cut[column] {
            column
        } else {
            self.alias[column] as usize
        }
    }

    /// The table's probability of `row` as an unreduced fraction `(numerator, denominator)`,
    /// computed from the columns, not from the weights. Panics when `row` is out of range.
    pub fn odds(&self, row: usize) -> (u128, u128) {
        let total = u128::from(self.total);
        let mut numerator = u128::from(self.cut[row]);
        for (column, (&cut, &alias)) in self.cut.iter().zip(&self.alias).enumerate() {
            if alias as usize == row && column != row {
                numerator += total - u128::from(cut);
            }
        }
        (numerator, self.cut.len() as u128 * total)
    }
}

/// A Fenwick tree of weights: picks in proportion to the current weights, and weights that
/// change, in `O(log n)` each. [`WeightTree::take`] picks without replacement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WeightTree {
    /// One-based Fenwick sums: `tree[i]` holds the weights of rows `i - lowbit(i) .. i`.
    tree: Vec<u64>,
    /// Each row's weight.
    weights: Vec<u32>,
    /// The sum of `weights`.
    total: u64,
}

impl WeightTree {
    /// The tree for `weights`, one per row.
    pub fn new(weights: &[u32]) -> Result<WeightTree, WeightError> {
        let total = total(weights)?;
        let n = weights.len();
        let mut tree = vec![0; n + 1];
        for (i, &w) in weights.iter().enumerate() {
            let at = i + 1;
            tree[at] += u64::from(w);
            let parent = at + lowbit(at);
            if parent <= n {
                tree[parent] += tree[at];
            }
        }
        Ok(WeightTree {
            tree,
            weights: weights.to_vec(),
            total,
        })
    }

    /// The number of rows, picked or not.
    pub fn rows(&self) -> usize {
        self.weights.len()
    }

    /// The sum of the current weights.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// The current weight of `row`. Panics when `row` is out of range.
    pub fn weight(&self, row: usize) -> u32 {
        self.weights[row]
    }

    /// Sets the weight of `row`. Panics when `row` is out of range.
    pub fn set(&mut self, row: usize, weight: u32) {
        let old = self.weights[row];
        self.weights[row] = weight;
        let (up, delta) = if weight >= old {
            (true, u64::from(weight - old))
        } else {
            (false, u64::from(old - weight))
        };
        let mut at = row + 1;
        while at < self.tree.len() {
            if up {
                self.tree[at] += delta;
            } else {
                self.tree[at] -= delta;
            }
            at += lowbit(at);
        }
        if up {
            self.total += delta;
        } else {
            self.total -= delta;
        }
    }

    /// Sets the weight of `row` to zero and returns its previous weight. Panics when `row` is
    /// out of range.
    pub fn remove(&mut self, row: usize) -> u32 {
        let old = self.weights[row];
        self.set(row, 0);
        old
    }

    /// A row drawn in proportion to the current weights (one [`Source::below_u64`]); `None`
    /// when every weight is zero, drawing nothing.
    pub fn pick(&self, source: &mut impl Source) -> Option<usize> {
        if self.total == 0 {
            return None;
        }
        let mut rest = source.below_u64(self.total);
        // Descend to the last prefix not above the draw: the row after it holds the draw.
        let mut at = 0;
        let mut step = (self.tree.len() - 1)
            .checked_ilog2()
            .map_or(0, |log| 1 << log);
        while step > 0 {
            let next = at + step;
            if next < self.tree.len() && self.tree[next] <= rest {
                rest -= self.tree[next];
                at = next;
            }
            step >>= 1;
        }
        Some(at)
    }

    /// [`WeightTree::pick`], then the picked row's weight set to zero: drawing without
    /// replacement, each take in proportion to the weights remaining.
    pub fn take(&mut self, source: &mut impl Source) -> Option<usize> {
        let row = self.pick(source)?;
        self.set(row, 0);
        Some(row)
    }
}

/// The lowest set bit of `i`.
fn lowbit(i: usize) -> usize {
    i & i.wrapping_neg()
}
