# Tessera entropy

`tessera-entropy` draws root seeds from the operating system's random source, through the
pinned `getrandom` (=0.4.3; `ProcessPrng` on Windows, the `getrandom` syscall on Linux). It is
the workspace's one owner of `getrandom` (`owners` in the root `Cargo.toml`), and it depends on
no Tessera crate.

- `seed() -> Result<u64, Error>`: a fresh 64-bit value. `Error` wraps the OS failure; dependents
  never name `getrandom`.

## Use

The authoritative side (the server, or the single-player host) draws a session's root once:
`Seed::new(tessera_entropy::seed()?)` (`tessera-random`), then stores it and sends it to every
peer and replay. Nothing else in a simulation draws from the OS, so every roll derives from the
stored seed. A developer who wants another generator keeps the seed and plugs a `Generator` into
`tessera_random::Stream::with`.

## Tests

`tests/it.rs`: two draws succeed and differ.
