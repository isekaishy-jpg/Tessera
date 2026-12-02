//! Checked frame boundaries shared by world and graph sections.

use crate::reflect::{Result, error};
use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg(test)]
#[path = "../../../tests/boundaries/schema_frame.rs"]
mod tests;

/// Maximum JSON size for one logical or runtime declaration.
const SCHEMA_LIMIT: usize = 1 << 20;

/// A schema section has one limit across all storage policies and both wire directions.
fn checked_header(data: &[u8]) -> Result<&[u8]> {
    if data.len() > SCHEMA_LIMIT {
        return Err(error("schema header too large"));
    }
    Ok(data)
}

/// Apply the same header limit used by the reader before emitting its bytes.
pub(super) fn schema(out: &mut Vec<u8>, value: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec(value).map_err(|e| error(e.to_string()))?;
    blob(out, checked_header(&data)?)
}

/// Write a bounded wire count.
pub(super) fn count(bytes: &mut Vec<u8>, n: usize) -> Result<()> {
    let n = u32::try_from(n).map_err(|_| error("wire count exceeds u32"))?;
    bytes.extend_from_slice(&n.to_le_bytes());
    Ok(())
}

/// Write a size-delimited section.
pub(super) fn blob(bytes: &mut Vec<u8>, value: &[u8]) -> Result<()> {
    count(bytes, value.len())?;
    bytes.extend_from_slice(value);
    Ok(())
}

/// Remaining slice of the outer world file.
pub(super) struct Cursor<'a>(pub(super) &'a [u8]);

impl<'a> Cursor<'a> {
    /// Read one bounded JSON schema header, leaving the payload in the cursor.
    pub(super) fn schema<T: DeserializeOwned>(&mut self) -> Result<T> {
        let bytes = checked_header(self.blob()?)?;
        serde_json::from_slice(bytes).map_err(|e| error(e.to_string()))
    }

    /// Advance only when all requested bytes are present.
    pub(super) fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        self.0
            .split_off(..n)
            .ok_or_else(|| error("truncated world file"))
    }

    /// Read a 32-bit little-endian count.
    pub(super) fn count(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize)
    }

    /// Borrow one bounded section.
    pub(super) fn blob(&mut self) -> Result<&'a [u8]> {
        let n = self.count()?;
        self.take(n)
    }

    /// Validate a name before using it as a directory key.
    pub(super) fn text(&mut self) -> Result<&'a str> {
        std::str::from_utf8(self.blob()?).map_err(|_| error("invalid UTF-8 name"))
    }
}
