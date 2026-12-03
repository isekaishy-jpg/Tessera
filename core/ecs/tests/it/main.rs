//! `tessera-ecs` integration suites that share one test process, one module per suite.
//! `allocation`, `compile_fail` and `fresh_identity` stay separate binaries: a counting global
//! allocator, trybuild, and exact UIDs from the process-wide issuer.

mod history;
mod persistence;
mod query;
mod reflection;
mod relations;
mod schedule;
mod storage;
mod streaming;
mod world;
