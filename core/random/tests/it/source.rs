//! The provided draws: Lemire ranges (bounds, uniformity, the rejection path at edge bounds and
//! equality with the reference rule), exact chances, float grids and shuffles.

use crate::{Script, assert_uniform};
use tessera_random::{Key, Source, Stream, label, mix64};

/// The reference rule from the design: multiply, and draw again while the low half is below
/// `(2^32 - n) mod n`.
fn reference_below(words: &mut impl Iterator<Item = u32>, n: u32) -> u32 {
    let threshold = n.wrapping_neg() % n;
    loop {
        let m = u64::from(words.next().expect("enough words")) * u64::from(n);
        if (m as u32) >= threshold {
            return (m >> 32) as u32;
        }
    }
}

#[test]
fn below_stays_in_range_and_is_uniform() {
    let mut stream = Stream::new(Key::new(label("below")));
    for n in [1, 2, 3, 7, 1000, u32::MAX] {
        for _ in 0..1000 {
            assert!(stream.below(n) < n);
        }
    }
    let mut counts = [0; 10];
    for _ in 0..1_000_000 {
        counts[stream.below(10) as usize] += 1;
    }
    assert_uniform(&counts);
    let mut counts = [0; 6];
    for _ in 0..600_000 {
        counts[stream.below_u64(6) as usize] += 1;
    }
    assert_uniform(&counts);
}

#[test]
fn below_rejects_the_biased_zone_at_edge_bounds() {
    // n = 1 has no biased zone: word 0 is accepted.
    let mut script = Script::words(&[0]);
    assert_eq!(script.below(1), 0);
    assert_eq!(script.drawn, 1);
    // For the others, word 0 falls in the biased zone and is skipped.
    for n in [3, (1 << 31) + 1, u32::MAX] {
        let mut script = Script::words(&[0, 0x8000_0000]);
        let expected = ((0x8000_0000u64 * u64::from(n)) >> 32) as u32;
        assert_eq!(script.below(n), expected, "n {n}");
        assert_eq!(script.drawn, 2, "n {n}");
    }
    let mut script = Script::longs(&[0, 1 << 63]);
    assert_eq!(script.below_u64(3), 1);
    assert_eq!(script.drawn, 2);
}

#[test]
fn below_equals_the_reference_rule() {
    let mut z: u64 = 1;
    for n in [
        1,
        2,
        3,
        5,
        6,
        7,
        100,
        1 << 31,
        (1 << 31) + 1,
        3_000_000_000,
        u32::MAX,
    ] {
        for _ in 0..10_000 {
            z = mix64(z);
            // Biased words (low products) are common in this script, to exercise rejection.
            let words: Vec<u32> = (0..64)
                .map(|i| {
                    let w = mix64(z ^ i) as u32;
                    if i % 2 == 0 { w % 3 } else { w }
                })
                .collect();
            let mut script = Script::words(&words);
            let got = script.below(n);
            assert_eq!(got, reference_below(&mut words.iter().copied(), n), "n {n}");
        }
    }
}

#[test]
fn chance_is_exact_at_its_edges() {
    let mut stream = Stream::new(Key::new(1));
    for _ in 0..1000 {
        assert!(!stream.chance(0, 7));
        assert!(stream.chance(7, 7));
    }
    let mut script = Script::words(&[0x5555_5555, 0x5555_5556]);
    // below(3) of these words is 0 then 1: chance(1, 3) is true then false.
    assert!(script.chance(1, 3));
    assert!(!script.chance(1, 3));
}

#[test]
#[should_panic(expected = "not a probability")]
fn chance_refuses_a_numerator_above_the_denominator() {
    Stream::new(Key::new(1)).chance(2, 1);
}

#[test]
#[should_panic(expected = "not a probability")]
fn chance_refuses_a_zero_denominator() {
    Stream::new(Key::new(1)).chance(0, 0);
}

#[test]
#[should_panic(expected = "is empty")]
fn below_refuses_zero() {
    Stream::new(Key::new(1)).below(0);
}

#[test]
fn floats_lie_on_their_grids_in_the_unit_interval() {
    let mut script = Script::words(&[0, u32::MAX, 0x8000_0000]);
    assert_eq!(script.unit_f32(), 0.0);
    assert_eq!(script.unit_f32(), 1.0 - f32::EPSILON / 2.0);
    assert_eq!(script.unit_f32(), 0.5);
    let mut script = Script::longs(&[0, u64::MAX, 1 << 63]);
    assert_eq!(script.unit_f64(), 0.0);
    assert_eq!(script.unit_f64(), 1.0 - f64::EPSILON / 2.0);
    assert_eq!(script.unit_f64(), 0.5);
    let mut stream = Stream::new(Key::new(label("floats")));
    for _ in 0..100_000 {
        let x = stream.unit_f32();
        assert!((0.0..1.0).contains(&x));
        assert_eq!((x * 16_777_216.0).fract(), 0.0);
        let y = stream.unit_f64();
        assert!((0.0..1.0).contains(&y));
        assert_eq!((y * 9_007_199_254_740_992.0).fract(), 0.0);
    }
}

#[test]
fn shuffle_permutes_uniformly() {
    let mut stream = Stream::new(Key::new(label("shuffle")));
    let mut items: Vec<u32> = (0..100).collect();
    stream.shuffle(&mut items);
    let mut sorted = items.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, (0..100).collect::<Vec<_>>());
    // All six orders of three items, equally often.
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let mut counts = [0; 6];
    for _ in 0..600_000 {
        let mut three = [0, 1, 2];
        stream.shuffle(&mut three);
        counts[orders
            .iter()
            .position(|o| *o == three)
            .expect("a permutation")] += 1;
    }
    assert_uniform(&counts);
}
