//! Weighted picks: the alias table's exact odds, both tables' distributions, picks without
//! replacement and the build errors.

use crate::{Script, assert_fits};
use tessera_random::{AliasTable, Key, Stream, WeightError, WeightTree, label, mix64};

/// Weights with zeros, ones, a dominant row and large values.
fn tables() -> Vec<Vec<u32>> {
    let mut tables = vec![
        vec![1],
        vec![0, 5],
        vec![1, 2, 3, 4],
        vec![1, 0, 0, 1_000_000],
        vec![u32::MAX, 1, u32::MAX, 0],
        vec![3; 17],
    ];
    let mut z = 7;
    for len in [5, 31, 64, 257] {
        tables.push(
            (0..len)
                .map(|_| {
                    z = mix64(z);
                    (z % 1000) as u32 * u32::from(z % 7 != 0)
                })
                .collect(),
        );
    }
    tables
}

#[test]
fn alias_odds_equal_the_weights_exactly() {
    for weights in tables() {
        let table = AliasTable::new(&weights).expect("valid weights");
        assert_eq!(table.rows(), weights.len());
        let total: u128 = weights.iter().map(|&w| u128::from(w)).sum();
        let mut sum = 0;
        for (row, &w) in weights.iter().enumerate() {
            let (numerator, denominator) = table.odds(row);
            assert_eq!(denominator, weights.len() as u128 * total);
            // numerator / (n W) == w / W.
            assert_eq!(
                numerator,
                u128::from(w) * weights.len() as u128,
                "{weights:?} {row}"
            );
            sum += numerator;
        }
        assert_eq!(sum, weights.len() as u128 * total);
    }
}

/// The probability of each row under `weights`.
fn shares(weights: &[u32]) -> Vec<f64> {
    let total: f64 = weights.iter().map(|&w| f64::from(w)).sum();
    weights.iter().map(|&w| f64::from(w) / total).collect()
}

#[test]
fn alias_and_tree_picks_follow_the_weights() {
    let weights = [1, 2, 3, 4, 0, 10];
    let alias = AliasTable::new(&weights).expect("valid weights");
    let tree = WeightTree::new(&weights).expect("valid weights");
    let mut stream = Stream::new(Key::new(label("picks")));
    let (mut by_alias, mut by_tree) = ([0; 6], [0; 6]);
    for _ in 0..600_000 {
        by_alias[alias.pick(&mut stream)] += 1;
        by_tree[tree.pick(&mut stream).expect("not all zero")] += 1;
    }
    assert_fits(&by_alias, &shares(&weights));
    assert_fits(&by_tree, &shares(&weights));
}

#[test]
fn tree_descent_finds_the_row_holding_the_draw() {
    let weights = [2, 0, 3, 1];
    let tree = WeightTree::new(&weights).expect("valid weights");
    // Draws 0..6 land in rows 0, 0, 2, 2, 2, 3.
    for (draw, row) in [(0u128, 0), (1, 0), (2, 2), (3, 2), (4, 2), (5, 3)] {
        // below_u64(6) of `word` is `word * 6 >> 64`; this word gives `draw` with no rejection.
        let word = (draw << 64).div_ceil(6) as u64 + 1;
        let mut script = Script::longs(&[word]);
        assert_eq!(tree.pick(&mut script), Some(row), "draw {draw}");
    }
}

#[test]
fn take_draws_without_replacement() {
    let weights = [1, 2, 3, 4];
    let total = 10.0;
    let mut stream = Stream::new(Key::new(label("take")));
    // Ordered pairs (first, second): P = w_a / W * w_b / (W - w_a).
    let mut counts = vec![0; 16];
    let mut expected = vec![0.0; 16];
    for (a, &wa) in weights.iter().enumerate() {
        for (b, &wb) in weights.iter().enumerate() {
            if a != b {
                expected[a * 4 + b] =
                    f64::from(wa) / total * f64::from(wb) / (total - f64::from(wa));
            }
        }
    }
    for _ in 0..400_000 {
        let mut tree = WeightTree::new(&weights).expect("valid weights");
        let first = tree.take(&mut stream).expect("rows remain");
        let second = tree.take(&mut stream).expect("rows remain");
        counts[first * 4 + second] += 1;
    }
    assert_fits(&counts, &expected);
    // Every nonzero row comes out exactly once, then nothing.
    let mut tree = WeightTree::new(&[5, 0, 1, 7, 0, 2]).expect("valid weights");
    let mut taken: Vec<usize> = std::iter::from_fn(|| tree.take(&mut stream)).collect();
    taken.sort_unstable();
    assert_eq!(taken, [0, 2, 3, 5]);
    assert_eq!(tree.total(), 0);
    assert_eq!(tree.rows(), 6);
}

#[test]
fn tree_weights_change_in_place() {
    let mut tree = WeightTree::new(&[4, 4]).expect("valid weights");
    tree.set(1, 12);
    assert_eq!((tree.weight(1), tree.total()), (12, 16));
    assert_eq!(tree.remove(0), 4);
    assert_eq!((tree.weight(0), tree.total()), (0, 12));
    let mut stream = Stream::new(Key::new(3));
    for _ in 0..1000 {
        assert_eq!(tree.pick(&mut stream), Some(1));
    }
    tree.set(0, 1);
    tree.set(1, 0);
    assert_eq!(tree.pick(&mut stream), Some(0));
}

#[test]
fn tables_refuse_empty_and_all_zero_weights() {
    assert_eq!(AliasTable::new(&[]), Err(WeightError::Empty));
    assert_eq!(AliasTable::new(&[0, 0]), Err(WeightError::Zero));
    assert_eq!(WeightTree::new(&[]), Err(WeightError::Empty));
    assert_eq!(WeightTree::new(&[0]), Err(WeightError::Zero));
}

#[test]
fn a_one_row_table_always_picks_it() {
    let table = AliasTable::new(&[9]).expect("valid weights");
    let mut stream = Stream::new(Key::new(4));
    for _ in 0..100 {
        assert_eq!(table.pick(&mut stream), 0);
    }
}
