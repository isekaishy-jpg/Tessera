//! Root seeds from the operating system's random source (`ProcessPrng` on Windows, `getrandom`
//! on Linux, through the pinned `getrandom` crate). The authoritative side draws a session's
//! root once and stores or sends the value; nothing else in a simulation draws from the OS.

#![forbid(unsafe_code)]

use std::fmt;

/// The operating system could not supply random bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(getrandom::Error);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the OS random source failed: {}", self.0)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// A 64-bit value from the operating system's random source: a fresh root seed for a session.
pub fn seed() -> Result<u64, Error> {
    getrandom::u64().map_err(Error)
}
