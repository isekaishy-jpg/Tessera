//! Keyed, counter-based randomness for Tessera: every roll is a pure function of a key and a
//! draw index, so the same keys give the same results in any order, on any thread and on the
//! GPU.
//!
//! - **Keys and paths.** A session's [`Seed`] gives the root [`Key`]; systems derive child keys
//!   along a path of labels: `root.derive(label("loot")).derive(entity).derive(event)`.
//!   [`Key::derive`] is a bijection at each level, so distinct paths never collide by
//!   construction at one level.
//! - **Rolls.** A roll opens a [`Stream`] of its key, draws through [`Source`] (unbiased
//!   [`Source::below`] ranges, exact [`Source::chance`] odds, exact-grid floats) and drops it.
//! - **Ticks versus event ids.** Keying by simulation tick reproduces a replay at the same tick
//!   rate, but ticks shift if the simulation rate changes; keying by a stable event id keeps a
//!   roll's result across rate changes.
//! - **Picks and bags.** [`AliasTable`] and [`WeightTree`] pick by weight with exact integer
//!   probabilities; [`Bag`] draws without replacement from the caller's draw count alone.
//! - **Versioning.** [`ALGORITHM`] names every function a result depends on. A change to any of
//!   them is a new version; a [`Seed`] of another version is refused, never reinterpreted.
//! - **Plug-in.** [`Generator`] is the block function; [`Philox`] is the default, and a
//!   developer's own generator plugs into [`Stream::with`] through the same keys.
//! - **GPU.** `shaders/random.slang` mirrors [`philox4x32_10`], [`mix64`], [`Key::derive`],
//!   [`Source::unit_f32`] and [`Source::below`] word for word (needs `shaderInt64`).

#![forbid(unsafe_code)]

mod bag;
mod key;
mod philox;
mod pick;
mod seed;
mod source;
mod stream;
mod xoshiro;

pub use bag::{Bag, BagError, perm};
pub use key::{GOLDEN, Key, label, mix64};
pub use philox::{Generator, Philox, philox4x32_10};
pub use pick::{AliasTable, WeightError, WeightTree};
pub use seed::{Seed, SeedError};
pub use source::Source;
pub use stream::Stream;
pub use xoshiro::Xoshiro256;

/// The algorithm version: Philox4x32-10, [`mix64`], [`Key::derive`], [`label`], the float
/// conversions, Lemire's ranges, the alias layout, the Fenwick descent, [`perm`] and the phrase
/// hash. Every result of this crate is a function of these; changing any of them changes this
/// number.
pub const ALGORITHM: u8 = 1;
