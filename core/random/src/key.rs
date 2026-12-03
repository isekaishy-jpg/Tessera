//! Keys: the 64-bit name of one roll's stream, and the derivation that builds keys along a path
//! of labels (`root -> system -> entity -> tick`).

/// The odd 64-bit golden-ratio constant (`2^64 / phi`): SplitMix64's increment, and the offset
/// that keeps label 0 from deriving the parent's own mix.
pub const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// The SplitMix64 finalizer (Stafford's variant 13): a bijection on `u64` in which every input
/// bit affects every output bit.
#[inline]
pub const fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The label of a name: FNV-1a 64 over its UTF-8 bytes. `const`, so a system names its label
/// once (`const DROPS: u64 = label("drops");`).
pub const fn label(name: &str) -> u64 {
    let bytes = name.as_bytes();
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0100_0000_01B3);
        i += 1;
    }
    hash
}

/// The name of one stream of random words. A key is a plain value: store it, send it, derive
/// from it; every roll from it is a pure function of the key and the draw index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key(u64);

impl Key {
    /// The key with this value.
    pub const fn new(value: u64) -> Key {
        Key(value)
    }

    /// The key's value.
    pub const fn value(self) -> u64 {
        self.0
    }

    /// The child key for `label`: `mix64(parent ^ mix64(label + GOLDEN))`. A bijection in the
    /// parent for a fixed label and in the label for a fixed parent, so distinct siblings and
    /// distinct parents never share a child.
    #[inline]
    pub const fn derive(self, label: u64) -> Key {
        Key(mix64(self.0 ^ mix64(label.wrapping_add(GOLDEN))))
    }
}
