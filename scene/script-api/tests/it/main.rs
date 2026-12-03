//! `tessera-script-api` integration suites that share one test process, one module per suite.
//! `limits` stays a separate binary: it reruns itself under a supervisor deadline.

#![forbid(unsafe_code)]

mod bulk;
mod scene;
