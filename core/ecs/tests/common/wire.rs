//! Byte positions of saved UIDs, which persistence tests patch in world and scene files.

use std::ops::Range;

/// The first saved UID, after the eight-byte magic and the four-byte row count.
const UIDS: usize = 12;

/// Bytes of the saved UID of row `row`. In a scene of `n` members, the four-byte external count
/// follows `uid(n - 1)` and the external UIDs follow it.
pub fn uid(row: usize) -> Range<usize> {
    let start = UIDS + 8 * row;
    start..start + 8
}
