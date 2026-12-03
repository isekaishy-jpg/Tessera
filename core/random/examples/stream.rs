//! Writes one of the derivation streams the README's PractRand results cover to stdout, as
//! little-endian 32-bit words, until the reader closes the pipe:
//!
//! ```text
//! cargo run --release -p tessera-random --example stream -- <mode> \
//!     | RNG_test stdin32 -tlmax 32GB -multithreaded -tf 1 -te 1
//! ```
//!
//! These are the flags of the runs `README.md` (Measured) records.
//!
//! Pipe from `cmd` or Git Bash: Windows PowerShell 5.1 re-encodes bytes between native commands.
//!
//! Modes, all from root key 0 and labels 0, 1, 2, ...:
//! - `first`: the first block of each `derive(0, uid)`.
//! - `siblings`: the keys `derive(0, i)` themselves.
//! - `chain`: `k = derive(k, 1)`, repeatedly.
//! - `ticks`: the first block of `derive(derive(0, uid), tick)`, 16 uids per tick.
//! - `interleave`: the blocks of 64 sibling streams `derive(0, s)`, interleaved.
//! - `philox`: one key's stream, block after block.

use std::io::{BufWriter, Write};
use std::process::ExitCode;
use tessera_random::{Generator, Key, Philox};

/// The modes, as the module documentation describes them.
const MODES: [&str; 6] = [
    "first",
    "siblings",
    "chain",
    "ticks",
    "interleave",
    "philox",
];
/// Bytes buffered before each write.
const CHUNK: usize = 1 << 16;

/// Appends a 64-bit value as two little-endian words, low word first.
fn push64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Appends a block's four words.
fn push_block(out: &mut Vec<u8>, block: [u32; 4]) {
    for word in block {
        out.extend_from_slice(&word.to_le_bytes());
    }
}

fn main() -> ExitCode {
    let mode = std::env::args().nth(1).unwrap_or_default();
    if !MODES.contains(&mode.as_str()) {
        eprintln!("usage: stream <{}>", MODES.join("|"));
        return ExitCode::FAILURE;
    }
    let root = Key::new(0);
    let mut chain = root;
    let mut out = BufWriter::new(std::io::stdout().lock());
    let mut bytes = Vec::with_capacity(CHUNK + 1024);
    for step in 0u64.. {
        match mode.as_str() {
            "first" => push_block(&mut bytes, Philox.block(root.derive(step), 0)),
            "siblings" => push64(&mut bytes, root.derive(step).value()),
            "chain" => {
                chain = chain.derive(1);
                push64(&mut bytes, chain.value());
            }
            "ticks" => {
                for uid in 0..16 {
                    push_block(&mut bytes, Philox.block(root.derive(uid).derive(step), 0));
                }
            }
            "interleave" => {
                for sibling in 0..64 {
                    push_block(&mut bytes, Philox.block(root.derive(sibling), step));
                }
            }
            _ => push_block(&mut bytes, Philox.block(root, step)),
        }
        if bytes.len() >= CHUNK {
            // The reader closing the pipe ends the run.
            if out.write_all(&bytes).is_err() {
                break;
            }
            bytes.clear();
        }
    }
    ExitCode::SUCCESS
}
