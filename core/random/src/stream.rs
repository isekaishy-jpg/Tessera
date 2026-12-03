//! [`Stream`]: the words of one key in order, drawn block by block from a [`Generator`].

use crate::{Generator, Key, Philox, Source};

/// Words per generator block.
const BLOCK: usize = 4;

/// The words of one key's stream: word `w` is word `w % 4` of block `w / 4`. A roll creates a
/// stream, draws from it and drops it; nothing stores one, so a roll's results depend only on its
/// key and the order of its own draws.
///
/// `next_u32` and `next_u64` buffer one block; `fill_u32` and `fill_u64` write whole blocks into
/// the caller's slice and return the same words as repeated `next_*` calls.
#[derive(Clone, Debug)]
pub struct Stream<G: Generator = Philox> {
    /// The block function.
    generator: G,
    /// The stream's key.
    key: Key,
    /// The counter of the next block to generate.
    block: u64,
    /// The current block.
    words: [u32; BLOCK],
    /// Words of `words` already drawn; `BLOCK` when it is spent.
    used: usize,
}

impl Stream<Philox> {
    /// The Philox stream of `key`, at word 0.
    pub fn new(key: Key) -> Stream<Philox> {
        Stream::with(Philox, key)
    }
}

impl<G: Generator> Stream<G> {
    /// The stream of `key` under `generator`, at word 0.
    pub fn with(generator: G, key: Key) -> Stream<G> {
        Stream {
            generator,
            key,
            block: 0,
            words: [0; BLOCK],
            used: BLOCK,
        }
    }

    /// The same stream positioned at the first word of block `block` (word `4 * block`).
    pub fn at_block(mut self, block: u64) -> Stream<G> {
        self.block = block;
        self.used = BLOCK;
        self
    }

    /// The next block, advancing the counter. The counter wraps after `2^64` blocks.
    fn next_block(&mut self) -> [u32; BLOCK] {
        let words = self.generator.block(self.key, self.block);
        self.block = self.block.wrapping_add(1);
        words
    }

    /// Blocks `counter` to `counter + 3`, computed side by side.
    #[inline]
    fn four_blocks(&self, counter: u64) -> [[u32; BLOCK]; 4] {
        let g = &self.generator;
        [
            g.block(self.key, counter),
            g.block(self.key, counter.wrapping_add(1)),
            g.block(self.key, counter.wrapping_add(2)),
            g.block(self.key, counter.wrapping_add(3)),
        ]
    }

    /// Fills `out` with the next words; equal to calling `next_u32` once per element.
    pub fn fill_u32(&mut self, out: &mut [u32]) {
        // Words left in the buffered block come first.
        let (head, rest) = out.split_at_mut(out.len().min(BLOCK - self.used));
        for word in head {
            *word = self.next_u32();
        }
        let mut counter = self.block;
        // Four blocks per step: their round chains are independent, so the CPU overlaps them.
        let mut quads = rest.chunks_exact_mut(4 * BLOCK);
        for quad in &mut quads {
            let blocks = self.four_blocks(counter);
            counter = counter.wrapping_add(4);
            for (chunk, block) in quad.chunks_exact_mut(BLOCK).zip(blocks) {
                chunk.copy_from_slice(&block);
            }
        }
        let mut blocks = quads.into_remainder().chunks_exact_mut(BLOCK);
        for chunk in &mut blocks {
            chunk.copy_from_slice(&self.generator.block(self.key, counter));
            counter = counter.wrapping_add(1);
        }
        self.block = counter;
        for word in blocks.into_remainder() {
            *word = self.next_u32();
        }
    }

    /// Fills `out` with the next 64-bit values; equal to calling `next_u64` once per element.
    /// Whole blocks are written directly when the stream is at an even word.
    pub fn fill_u64(&mut self, out: &mut [u64]) {
        // From an odd word every other value straddles two blocks, so the buffered path does it
        // all; from an even word the buffered block drains in pairs first.
        let buffered = if self.used % 2 == 1 {
            out.len()
        } else {
            out.len().min((BLOCK - self.used) / 2)
        };
        let (head, rest) = out.split_at_mut(buffered);
        for value in head {
            *value = self.next_u64();
        }
        let mut counter = self.block;
        let mut octets = rest.chunks_exact_mut(8);
        for octet in &mut octets {
            let blocks = self.four_blocks(counter);
            counter = counter.wrapping_add(4);
            for (pair, w) in octet.chunks_exact_mut(2).zip(blocks) {
                pair[0] = join(w[0], w[1]);
                pair[1] = join(w[2], w[3]);
            }
        }
        let mut pairs = octets.into_remainder().chunks_exact_mut(2);
        for pair in &mut pairs {
            let w = self.generator.block(self.key, counter);
            counter = counter.wrapping_add(1);
            pair[0] = join(w[0], w[1]);
            pair[1] = join(w[2], w[3]);
        }
        self.block = counter;
        for value in pairs.into_remainder() {
            *value = self.next_u64();
        }
    }
}

impl<G: Generator> Source for Stream<G> {
    fn next_u32(&mut self) -> u32 {
        if self.used == BLOCK {
            self.words = self.next_block();
            self.used = 0;
        }
        let word = self.words[self.used];
        self.used += 1;
        word
    }

    /// Two words: the first is the low half.
    fn next_u64(&mut self) -> u64 {
        let low = self.next_u32();
        join(low, self.next_u32())
    }
}

/// The 64-bit value with low half `low` and high half `high`.
fn join(low: u32, high: u32) -> u64 {
    u64::from(low) | (u64::from(high) << 32)
}
