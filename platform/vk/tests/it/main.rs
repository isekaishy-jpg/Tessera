//! `tessera-vk` integration suites that share one test process, one module per suite.
//! `alignment`, `compile_fail`, `defaults`, `layout` and `loader` stay separate binaries: a
//! misaligning global allocator, trybuild, a path vkgen's generated text names, a spawned MSVC
//! build, and a rerun of the loader binary itself.

mod builders;
mod capabilities;
mod debug;
mod handles;
mod wrappers;
