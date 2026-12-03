//! The `tessera-random-gpu` library: a minimal Vulkan compute harness ([`gpu`]) and the shader
//! build ([`shader`]) for its one test, `tests/gpu.rs`, which checks
//! `core/random/shaders/random.slang` against `tessera-random` word for word.

pub mod gpu;
pub mod shader;

use core::fmt;
use tessera_random::{Generator, Key, Philox, Source, Stream};

/// Push-constant mode: thread `i < 3` writes Random123 vector `i`'s four output words.
pub const KAT_MODE: u32 = 0;
/// Push-constant mode: every thread writes [`SWEEP_WORDS`] words of its own key.
pub const SWEEP_MODE: u32 = 1;
/// Words each sweep thread writes (`SWEEP_WORDS` in `shaders/check.slang`).
pub const SWEEP_WORDS: usize = 12;

/// The words sweep thread `thread` writes, computed by the CPU crate: the key
/// `root.derive(thread)` (low word first), its block `thread`, then from a stream of that key
/// `unit_f32`'s bits, `below(1 + thread % 1000)`, `below(3)`, `below(2^31 + 1)`,
/// `below(u32::MAX)` and one more word.
pub fn sweep_words(root: Key, thread: u32) -> [u32; SWEEP_WORDS] {
    let key = root.derive(u64::from(thread));
    let first = Philox.block(key, u64::from(thread));
    let mut stream = Stream::new(key);
    [
        key.value() as u32,
        (key.value() >> 32) as u32,
        first[0],
        first[1],
        first[2],
        first[3],
        stream.unit_f32().to_bits(),
        stream.below(1 + thread % 1000),
        stream.below(3),
        stream.below(0x8000_0001),
        stream.below(u32::MAX),
        stream.next_u32(),
    ]
}

/// A failed step: a message naming the call that failed. Built with [`fail`] or
/// [`Context::ctx`].
#[derive(Debug)]
pub struct Failure(String);

/// A step's result.
pub type Outcome<T> = Result<T, Failure>;

/// Fails with `msg`.
pub fn fail<T>(msg: impl Into<String>) -> Outcome<T> {
    Err(Failure(msg.into()))
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::error::Error for Failure {}

/// Names the call behind an error: `vkCreateBuffer: ERROR_OUT_OF_DEVICE_MEMORY`.
pub trait Context<T> {
    /// The error as a [`Failure`] prefixed with `what`.
    fn ctx(self, what: impl fmt::Display) -> Outcome<T>;
}

impl<T, E: fmt::Display> Context<T> for Result<T, E> {
    fn ctx(self, what: impl fmt::Display) -> Outcome<T> {
        self.map_err(|e| Failure(format!("{what}: {e}")))
    }
}
