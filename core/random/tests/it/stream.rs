//! Streams: rolls are pure functions of their key (order and thread independent), the
//! whole-block forms equal the buffered ones, and a developer's generator plugs in.

use tessera_random::{Generator, Key, Source, Stream, label};

/// One roll: the results a gameplay roll of key `root.derive(id)` produces.
fn roll(root: Key, id: u64) -> (u32, u64, u32, bool) {
    let mut stream = Stream::new(root.derive(id));
    (
        stream.below(100),
        stream.next_u64(),
        stream.unit_f32().to_bits(),
        stream.chance(1, 3),
    )
}

#[test]
fn rolls_do_not_depend_on_order_or_thread() {
    let root = Key::new(label("order"));
    let ids: Vec<u64> = (0..2_000).collect();
    let forward: Vec<_> = ids.iter().map(|&id| roll(root, id)).collect();
    let mut reversed: Vec<_> = ids.iter().rev().map(|&id| (id, roll(root, id))).collect();
    reversed.sort_by_key(|&(id, _)| id);
    let mut shuffled_ids = ids.clone();
    Stream::new(root).shuffle(&mut shuffled_ids);
    let mut shuffled: Vec<_> = shuffled_ids
        .iter()
        .map(|&id| (id, roll(root, id)))
        .collect();
    shuffled.sort_by_key(|&(id, _)| id);
    let threaded: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = ids
            .chunks(ids.len() / 4)
            .map(|chunk| {
                scope.spawn(move || chunk.iter().map(|&id| roll(root, id)).collect::<Vec<_>>())
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("a roll thread panicked"))
            .collect()
    });
    for other in [
        reversed.into_iter().map(|(_, r)| r).collect::<Vec<_>>(),
        shuffled.into_iter().map(|(_, r)| r).collect(),
        threaded,
    ] {
        assert_eq!(other, forward);
    }
}

#[test]
fn fill_equals_repeated_next_from_any_position() {
    let key = Key::new(label("fill"));
    for skip in 0..9 {
        for len in 0..23 {
            let mut buffered = Stream::new(key);
            let mut filled = Stream::new(key);
            for _ in 0..skip {
                buffered.next_u32();
                filled.next_u32();
            }
            let expected: Vec<u32> = (0..len).map(|_| buffered.next_u32()).collect();
            let mut words = vec![0; len];
            filled.fill_u32(&mut words);
            assert_eq!(words, expected, "u32 skip {skip} len {len}");
            assert_eq!(filled.next_u32(), buffered.next_u32());

            let expected: Vec<u64> = (0..len).map(|_| buffered.next_u64()).collect();
            let mut values = vec![0; len];
            filled.fill_u64(&mut values);
            assert_eq!(values, expected, "u64 skip {skip} len {len}");
            assert_eq!(filled.next_u32(), buffered.next_u32());
        }
    }
}

#[test]
fn at_block_starts_at_word_four_times_the_block() {
    let key = Key::new(9);
    let mut from_start = Stream::new(key);
    let skipped: Vec<u32> = (0..40).map(|_| from_start.next_u32()).collect();
    let mut at = Stream::new(key).at_block(7);
    assert_eq!(at.next_u32(), skipped[28]);
    assert_eq!(
        at.next_u64(),
        u64::from(skipped[29]) | (u64::from(skipped[30]) << 32)
    );
}

/// A generator whose words name their key, counter and position.
struct Counting;

impl Generator for Counting {
    fn block(&self, key: Key, counter: u64) -> [u32; 4] {
        let base = (key.value() as u32) * 1000 + counter as u32 * 10;
        [base, base + 1, base + 2, base + 3]
    }
}

#[test]
fn a_developer_generator_plugs_in() {
    let mut stream = Stream::with(Counting, Key::new(3));
    let words: Vec<u32> = (0..6).map(|_| stream.next_u32()).collect();
    assert_eq!(words, [3000, 3001, 3002, 3003, 3010, 3011]);
    assert_eq!(stream.next_u64(), 3012 | (3013 << 32));
}
