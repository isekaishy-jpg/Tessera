# Tessera random

`tessera-random` is keyed, counter-based randomness: every roll is a pure function of a key and
a draw index, so the same keys give the same results in any order, on any thread, after a
rewind and on the GPU. It has no dependencies and no `unsafe`.

## Model

- **Keys and paths.** A session's `Seed` gives the root `Key` (`seed.root()`). A system derives
  child keys along a path of labels:
  `root.derive(label("loot")).derive(entity_uid).derive(event_id)`. `Key::derive(label)` is
  `mix64(parent ^ mix64(label + GOLDEN))`, a bijection in the parent for a fixed label and in the
  label for a fixed parent, so siblings and cousins never share a child key at one level.
  `label(name)` is FNV-1a 64 of the name, `const`.
- **Rolls.** A roll opens `Stream::new(key)`, draws through `Source` and drops the stream; nothing
  stores a stream. Word `w` of a stream is word `w % 4` of Philox4x32-10 block `w / 4` of the key.
- **Ticks versus event ids.** Keying a roll by simulation tick reproduces a replay at the same
  tick rate, but ticks shift if the simulation rate changes. Keying it by a stable event id keeps
  the roll's result across rate changes.
- **Cosmetic loops.** `Xoshiro256` (xoshiro256++) is a fast sequential generator whose results
  depend on draw order; it is for visuals, never simulation rolls.
- **Root seeds.** `tessera_entropy::seed()` (`platform/entropy`) draws a fresh value from the OS;
  the authoritative side wraps it with `Seed::new`, stores or sends it, and never draws from the
  OS again. This crate takes any seed as a value.

## Names

| Module | Public names |
|---|---|
| `key` | `Key` (`new`, `value`, `derive`), `label`, `mix64`, `GOLDEN` |
| `philox` | `philox4x32_10`, `Generator` (`block(key, counter)`), `Philox` |
| `stream` | `Stream<G = Philox>` (`new`, `with`, `at_block`, `fill_u32`, `fill_u64`), a `Source` |
| `source` | `Source`: `next_u32`, `next_u64` required; `below`, `below_u64`, `chance`, `unit_f32`, `unit_f64`, `shuffle` provided |
| `pick` | `AliasTable` (`new`, `rows`, `pick`, `odds`), `WeightTree` (`new`, `rows`, `total`, `weight`, `set`, `remove`, `pick`, `take`), `WeightError` |
| `bag` | `perm(key, len, index)`, `Bag<T>` (`new`, `marbles`, `marble`, `draw`), `BagError` |
| `seed` | `Seed` (`new`, `from_phrase`, `version`, `value`, `root`, `to_bytes`, `from_bytes`, `to_text`, `parse`), `SeedError` |
| `xoshiro` | `Xoshiro256` (`from_key`, `from_state`), a `Source` |
| crate | `ALGORITHM` |

- `below(n)` and `below_u64(n)` are Lemire's unbiased ranges: multiply a word by `n`, and draw
  again while the low half is below `(2^32 - n) mod n`. `n == 0` panics.
- `chance(numerator, denominator)` is `below(denominator) < numerator`: exact odds, one draw even
  when certain. A numerator above the denominator, or a zero denominator, panics.
- `unit_f32` is `(word >> 8) * 2^-24` and `unit_f64` is `(word64 >> 11) * 2^-53`: exact grids in
  `[0, 1)`.
- `shuffle` is Fisher-Yates from the last index down, one `below` per step.
- `AliasTable` is Vose's alias method in integers: row `i` is picked with probability exactly
  `w_i / W`; `odds(row)` returns that fraction computed from the table's columns.
  `WeightTree` is a Fenwick tree: picks in proportion to the current weights, `set` and `remove`
  in `O(log n)`, and `take` (pick, then zero the row) draws without replacement. Both refuse an
  empty or all-zero table; zero-weight rows are never picked.
- `perm(key, len, index)` is position `index` of a keyed swap-or-not shuffle of `0..len` (Hoang,
  Morris and Rogaway, 24 rounds): an exact permutation of any size. `Bag<T>` holds items with
  marble counts; draw number `count` (stored by the caller, incremented after each draw) is
  marble `perm(key.derive(count / marbles), marbles, count % marbles)`, so each cycle hands out
  every marble once. A child bag drawn when its parent hands out its marble advances only then.
- `Stream::with(generator, key)` takes any `Generator`: a developer's own block function plugs in
  through the same keys and paths.

## Seeds

`Seed { version, value }`: bytes are the version then the value little-endian (9 bytes). The
text is Crockford Base32: one version symbol, 13 value symbols and a mod-37 check symbol over
`version * 2^64 + value` (check values 32 to 36 are `* ~ $ = U`), in three groups of five:
`Seed::new(0)` is `10000-00000-0000C` and `Seed::new(u64::MAX)` is `1FZZZ-ZZZZZ-ZZZZQ`. `parse`
ignores case and hyphens and reads `I` and `L` as 1 and `O` as 0; it reports `Length`,
`Symbol`, `Overflow`, `Check` and `Version` errors. `Seed::from_phrase(text)` is
`mix64(label(text))`, case-sensitive and unnormalized (a game that wants `Seed` and `seed` equal
normalizes first).

## Versioning

`ALGORITHM` (1) names everything a result depends on: Philox4x32-10, `mix64`, `derive`, `label`,
the float conversions, Lemire's ranges, the alias layout, the Fenwick descent, `perm` and the
phrase hash. Changing any of them changes the version. Decoding refuses versions 0 and above 31;
`seed.root()` refuses any version but `ALGORITHM`, so an old seed is refused by name, never
reinterpreted.

## GPU

`shaders/random.slang` mirrors `philox4x32_10`, `mix64`, `derive`, `Philox::block` and a stream
with `next_u32`, `unit_f32` and `below`, word for word. It uses 64-bit integers, so a pipeline
using it needs `shaderInt64`. Its only float operation is one exact multiply, so it needs no
precise floating-point mode. `tests/random-gpu` checks it against this crate on the GPU.

## Measured

Release medians of 21 samples, i5-9600K, rustc 1.95.0, Windows 10:
`cargo bench -p tessera-random --bench random`.

| Measurement | ns |
|---|---|
| `Philox.block`, independent counters, per block | 4.50 |
| `next_u32`, per word (buffered) | 2.68 |
| `fill_u32`, per word (four blocks per step) | 2.46 |
| `next_u64`, per value | 5.26 |
| `fill_u64`, per value | 4.79 |
| `derive`, per dependent derivation | 3.09 |
| `below(1000)` | 3.12 |
| `AliasTable::pick`, 64 rows | 16.4 |
| `WeightTree::pick`, 64 rows | 19.5 |
| `Bag::draw`, 30 marbles | 254 |

A bag draw is 24 swap-or-not rounds: a cost per gameplay draw, not per particle.

PractRand 0.96 (built from source) on the six streams of `examples/stream.rs`, root key 0, each to
32 GB: `stream <mode> | RNG_test stdin32 -tlmax 32GB -multithreaded -tf 1 -te 1`, piped from
`cmd` or Git Bash (Windows PowerShell 5.1 re-encodes bytes between native commands).

| Stream | Result at 32 GB |
|---|---|
| `first`: the first block of `derive(0, uid)`, uid 0, 1, 2, ... | no anomalies in 821 results |
| `siblings`: the keys `derive(0, i)` | no anomalies in 820 |
| `chain`: `k = derive(k, 1)` repeatedly | no anomalies in 819 |
| `ticks`: the first block of `derive(derive(0, uid), tick)`, 16 uids per tick | no anomalies in 822 |
| `interleave`: 64 sibling streams, block by block | no anomalies in 824 |
| `philox`: one key's stream | no anomalies in 821 |

`ticks` showed one "unusual" result at 1 GB (`[Low8/32]NS3`, p ≈ 1 - 1.8e-4) and one at 2 GB
(`FPF/32:cross`, p = 8.1e-5); neither recurred from 4 GB to 32 GB. Isolated "unusual" results,
PractRand's mildest flag, are expected among hundreds of results per length; every other length
of every stream had none.

## Tests

`tests/it/`: the published vectors (Random123 Philox4x32-10, SplitMix64 for seed 1234567, the
xoshiro256++ reference outputs for state 1, 2, 3, 4), derivation inverted in each argument,
order and thread independence, `fill` against repeated `next`, Lemire's rejection path at
bounds 1, 3, `2^31 + 1` and `u32::MAX` and against the reference rule, chi-square fits of
ranges, shuffles, picks, takes and bags, exact alias odds, exact permutations, seed formats and
every decode error, and the determinism digest over every public function.
