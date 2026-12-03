//! Key derivation: invertible in each argument (so a bijection), distinct siblings, and the
//! label hash's published FNV-1a 64 values.

use std::collections::HashSet;
use tessera_random::{GOLDEN, Key, label, mix64};

/// The multiplicative inverse of an odd `c` modulo `2^64` (Newton's iteration).
fn inverse(c: u64) -> u64 {
    let mut x = c;
    for _ in 0..6 {
        x = x.wrapping_mul(2u64.wrapping_sub(c.wrapping_mul(x)));
    }
    x
}

/// The `x` with `x ^ (x >> shift) == y`.
fn unshift(y: u64, shift: u32) -> u64 {
    let mut x = y;
    let mut s = shift;
    while s < 64 {
        x ^= y >> s;
        s += shift;
    }
    x
}

/// The inverse of `mix64`.
fn unmix(mut z: u64) -> u64 {
    z = unshift(z, 31);
    z = unshift(z.wrapping_mul(inverse(0x94D0_49BB_1331_11EB)), 27);
    unshift(z.wrapping_mul(inverse(0xBF58_476D_1CE4_E5B9)), 30)
}

#[test]
fn unmix_inverts_mix64() {
    for z in [0, 1, u64::MAX, GOLDEN, 0x0123_4567_89AB_CDEF] {
        assert_eq!(unmix(mix64(z)), z);
    }
}

#[test]
fn derive_is_invertible_in_the_parent_and_in_the_label() {
    let mut z: u64 = 0x5eed;
    for _ in 0..10_000 {
        z = mix64(z.wrapping_add(GOLDEN));
        let (parent, child_label) = (z, mix64(z ^ 1));
        let child = Key::new(parent).derive(child_label).value();
        let label_mix = mix64(child_label.wrapping_add(GOLDEN));
        assert_eq!(unmix(child) ^ label_mix, parent);
        assert_eq!(
            unmix(unmix(child) ^ parent).wrapping_sub(GOLDEN),
            child_label
        );
    }
}

#[test]
fn siblings_and_parents_never_share_a_child() {
    let root = Key::new(0);
    let siblings: HashSet<u64> = (0..100_000).map(|i| root.derive(i).value()).collect();
    assert_eq!(siblings.len(), 100_000);
    let cousins: HashSet<u64> = (0..100_000)
        .map(|p| Key::new(p).derive(7).value())
        .collect();
    assert_eq!(cousins.len(), 100_000);
}

#[test]
fn label_is_fnv1a_64() {
    assert_eq!(label(""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(label("a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(label("foobar"), 0x8594_4171_f739_67e8);
    let drops = const { label("drops") };
    assert_eq!(drops, label("drops"));
}
