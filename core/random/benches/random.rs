//! Release cost of the keyed draws: nanoseconds per Philox block, per word through the buffered
//! and whole-block stream forms, per derivation, range, pick and bag draw. Ungated: the README
//! records the numbers.

use std::hint::black_box;
use std::time::Instant;
use tessera_bench::observe;
use tessera_random::{AliasTable, Bag, Generator, Key, Philox, Source, Stream, WeightTree, label};

/// Operations per sample.
const OPS: u64 = 1 << 20;
/// Samples per measurement.
const SAMPLES: usize = 21;
/// Values per fill in the whole-block measurements.
const CHUNK: usize = 256;

/// Nanoseconds per operation of `run`, which performs [`OPS`] operations and returns a value
/// that depends on all of them.
fn measure(name: &str, mut run: impl FnMut() -> u64) {
    let samples = (0..SAMPLES)
        .map(|_| {
            let start = Instant::now();
            black_box(run());
            start.elapsed().as_secs_f64() * 1e9 / OPS as f64
        })
        .collect();
    observe(name, samples, "ns");
}

fn main() {
    let key = Key::new(label("bench"));
    measure("random/philox_block", || {
        (0..OPS).fold(0, |acc, i| {
            let block = Philox.block(key, i);
            acc ^ u64::from(block[0] ^ block[1] ^ block[2] ^ block[3])
        })
    });
    measure("random/next_u32", || {
        let mut stream = Stream::new(key);
        (0..OPS).fold(0, |acc, _| acc ^ u64::from(stream.next_u32()))
    });
    measure("random/next_u64", || {
        let mut stream = Stream::new(key);
        (0..OPS).fold(0, |acc, _| acc ^ stream.next_u64())
    });
    // The whole-block forms fill a cache-resident chunk and fold it, the same per-word work as
    // the buffered loops above.
    let mut words = [0u32; CHUNK];
    measure("random/fill_u32", || {
        let mut stream = Stream::new(key);
        (0..OPS / CHUNK as u64).fold(0, |acc, _| {
            stream.fill_u32(&mut words);
            words.iter().fold(acc, |acc, &w| acc ^ u64::from(w))
        })
    });
    let mut values = [0u64; CHUNK];
    measure("random/fill_u64", || {
        let mut stream = Stream::new(key);
        (0..OPS / CHUNK as u64).fold(0, |acc, _| {
            stream.fill_u64(&mut values);
            values.iter().fold(acc, |acc, &v| acc ^ v)
        })
    });
    measure("random/derive_chain", || {
        (0..OPS).fold(key, |k, i| k.derive(i)).value()
    });
    measure("random/below", || {
        let mut stream = Stream::new(key);
        (0..OPS).fold(0, |acc, _| acc ^ u64::from(stream.below(1000)))
    });
    let weights: Vec<u32> = (1..=64).collect();
    let alias = AliasTable::new(&weights).expect("weights are valid");
    measure("random/alias_pick", || {
        let mut stream = Stream::new(key);
        (0..OPS).fold(0, |acc, _| acc ^ alias.pick(&mut stream) as u64)
    });
    let tree = WeightTree::new(&weights).expect("weights are valid");
    measure("random/tree_pick", || {
        let mut stream = Stream::new(key);
        (0..OPS).fold(0, |acc, _| {
            acc ^ tree.pick(&mut stream).expect("weights are not all zero") as u64
        })
    });
    let bag = Bag::new(key, (0u64..10).map(|i| (i, 3))).expect("the bag holds marbles");
    measure("random/bag_draw", || {
        (0..OPS).fold(0, |acc, count| acc ^ *bag.draw(count))
    });
}
