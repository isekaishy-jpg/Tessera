//! The determinism digest: every result of a fixed sequence over every public function,
//! hashed. A change to any algorithm [`tessera_random::ALGORITHM`] names changes the digest.

use tessera_random::{
    AliasTable, Bag, Generator, Philox, Seed, Source, Stream, WeightTree, Xoshiro256, label, perm,
};

/// The digest recorded from the first passing run.
const DIGEST: u64 = 0xb970_60c7_2962_a6c9;

/// FNV-1a over little-endian words.
struct Fnv(u64);

impl Fnv {
    /// Mix in the bytes of `bits`.
    fn word(&mut self, bits: u64) {
        for byte in bits.to_le_bytes() {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

#[test]
fn a_fixed_sequence_hashes_to_the_recorded_digest() {
    let mut hash = Fnv(0xcbf2_9ce4_8422_2325);
    let root = Seed::from_phrase("determinism")
        .root()
        .expect("current version");
    hash.word(root.value());
    let weights: Vec<u32> = (0..23).map(|i| (i * 7919) % 101).collect();
    let alias = AliasTable::new(&weights).expect("valid weights");
    let mut tree = WeightTree::new(&weights).expect("valid weights");
    let bag = Bag::new(root, (0..9u64).map(|i| (i, (i % 4) as u32))).expect("marbles");
    for i in 0..256u64 {
        let key = root.derive(label("system")).derive(i);
        hash.word(key.value());
        let block = Philox.block(key, i);
        hash.word(u64::from(block[0]) | (u64::from(block[3]) << 32));
        let mut stream = Stream::new(key);
        hash.word(u64::from(stream.below(1 + i as u32 * 977)));
        hash.word(stream.below_u64(u64::MAX - i));
        hash.word(u64::from(stream.chance(3, 7)));
        hash.word(u64::from(stream.unit_f32().to_bits()));
        hash.word(stream.unit_f64().to_bits());
        let mut words = [0u32; 7];
        stream.fill_u32(&mut words);
        words.iter().for_each(|&w| hash.word(u64::from(w)));
        let mut values = [0u64; 5];
        stream.fill_u64(&mut values);
        values.iter().for_each(|&v| hash.word(v));
        let mut items: Vec<u64> = (0..10).collect();
        stream.shuffle(&mut items);
        items.iter().for_each(|&v| hash.word(v));
        hash.word(alias.pick(&mut stream) as u64);
        hash.word(tree.pick(&mut stream).map_or(u64::MAX, |r| r as u64));
        if i % 16 == 0 {
            hash.word(tree.take(&mut stream).map_or(u64::MAX, |r| r as u64));
        }
        hash.word(perm(key, 1 + i * 31, i % (1 + i * 31)));
        hash.word(*bag.draw(i));
        hash.word(bag.marble(i * 3));
    }
    let mut cosmetic = Xoshiro256::from_key(root);
    for _ in 0..64 {
        hash.word(cosmetic.next_u64());
        hash.word(u64::from(cosmetic.below(6)));
    }
    for byte in Seed::new(root.value()).to_text().bytes() {
        hash.word(u64::from(byte));
    }
    assert_eq!(hash.0, DIGEST, "digest {:#018x}", hash.0);
}
