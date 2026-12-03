//! Keyed bags: the permutation is exact at sizes 1 to 300, 1000, 4096 and 100,003 and stays in
//! range near `u64::MAX`, each cycle hands out every marble once, draws are uniform, and nested
//! bags advance only with their parent's marbles.

use crate::assert_uniform;
use std::collections::HashSet;
use tessera_random::{Bag, BagError, Key, label, perm};

#[test]
fn perm_is_an_exact_permutation() {
    let key = Key::new(label("perm"));
    for len in (1..=300).chain([1000, 4096, 100_003]) {
        let mut seen = vec![false; len as usize];
        for i in 0..len {
            let p = perm(key, len, i) as usize;
            assert!(!seen[p], "len {len}: {p} twice");
            seen[p] = true;
        }
    }
    // Near u64::MAX, offsets and partners stay in range without overflow.
    let outputs: HashSet<u64> = (0..1000)
        .map(|i| perm(key, u64::MAX, u64::MAX - 1 - i))
        .collect();
    assert_eq!(outputs.len(), 1000);
    assert!(outputs.iter().all(|&p| p < u64::MAX));
}

#[test]
#[should_panic(expected = "outside")]
fn perm_refuses_an_index_past_the_end() {
    perm(Key::new(0), 5, 5);
}

#[test]
fn every_cycle_hands_out_each_marble_once() {
    let bag = Bag::new(
        Key::new(label("cycles")),
        [('a', 3), ('b', 1), ('c', 0), ('d', 5)],
    )
    .expect("the bag holds marbles");
    assert_eq!(bag.marbles(), 9);
    for cycle in 0..50 {
        let mut counts = [0; 4];
        for count in cycle * 9..(cycle + 1) * 9 {
            counts[(*bag.draw(count) as u8 - b'a') as usize] += 1;
        }
        assert_eq!(counts, [3, 1, 0, 5], "cycle {cycle}");
    }
}

#[test]
fn first_draws_and_pairs_are_uniform() {
    for len in [2u64, 3, 7, 10, 52] {
        let mut first = vec![0; len as usize];
        let mut pairs = vec![0; (len * len) as usize];
        for k in 0..200_000 {
            let key = Key::new(label("uniform")).derive(k);
            let (a, b) = (perm(key, len, 0), perm(key, len, 1));
            first[a as usize] += 1;
            pairs[(a * len + b) as usize] += 1;
        }
        assert_uniform(&first);
        let valid: Vec<u64> = (0..len * len)
            .filter(|c| c / len != c % len)
            .map(|c| pairs[c as usize])
            .collect();
        assert_uniform(&valid);
    }
}

/// A marble of the parent bag: a plain reward or a turn of the child bag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marble {
    /// A reward from the parent bag itself.
    Plain(u32),
    /// Draw from the child bag.
    Child,
}

#[test]
fn a_nested_bag_advances_only_with_its_parent_marble() {
    let parent = Bag::new(
        Key::new(label("parent")),
        [
            (Marble::Plain(1), 2),
            (Marble::Child, 2),
            (Marble::Plain(2), 1),
        ],
    )
    .expect("the bag holds marbles");
    let child = Bag::new(Key::new(label("child")), [(10u32, 1), (20, 1), (30, 1)])
        .expect("the bag holds marbles");
    let (mut parent_count, mut child_count) = (0u64, 0u64);
    let mut from_child = Vec::new();
    let mut plain = 0;
    for _ in 0..parent.marbles() * 12 {
        match *parent.draw(parent_count) {
            Marble::Plain(reward) => plain += reward,
            Marble::Child => {
                from_child.push(*child.draw(child_count));
                child_count += 1;
            }
        }
        parent_count += 1;
    }
    // Per parent cycle: two plain 1s, one plain 2 and two child marbles; the child runs its
    // own cycles in order.
    assert_eq!(plain, 12 * 4);
    assert_eq!(child_count, 24);
    let expected: Vec<u32> = (0..24).map(|c| *child.draw(c)).collect();
    assert_eq!(from_child, expected);
    for cycle in from_child.chunks(3) {
        let mut sorted = cycle.to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, [10, 20, 30]);
    }
}

#[test]
fn a_bag_needs_marbles() {
    assert_eq!(Bag::<u8>::new(Key::new(0), []), Err(BagError::Empty));
    assert_eq!(
        Bag::new(Key::new(0), [(1, 0), (2, 0)]),
        Err(BagError::Empty)
    );
}
