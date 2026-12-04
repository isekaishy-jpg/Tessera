//! Runtime record rows: fixed little-endian bytes beside string and entity slots.

use crate::Entity;

/// A record's fixed bytes, string slots and entity slots.
type Parts = (Box<[u8]>, Box<[Box<str>]>, Box<[Option<Entity>]>);

/// One runtime record: its fixed bytes and its string and entity slots, numbered as the
/// [`crate::RecordLayout`] that describes it flattens its leaves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    /// Fixed leaves at their declared offsets, padding included.
    bytes: Box<[u8]>,
    /// One string per string slot.
    strings: Box<[Box<str>]>,
    /// One optional entity per entity slot.
    entities: Box<[Option<Entity>]>,
}

/// A borrowed record: a row of a column, a sparse value or an owned [`Record`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordRef<'a> {
    /// Fixed bytes.
    bytes: &'a [u8],
    /// String slots.
    strings: &'a [Box<str>],
    /// Entity slots.
    entities: &'a [Option<Entity>],
}

/// An exclusively borrowed record. Its slot and byte counts never change.
#[derive(Debug)]
pub struct RecordMut<'a> {
    /// Fixed bytes.
    bytes: &'a mut [u8],
    /// String slots.
    strings: &'a mut [Box<str>],
    /// Entity slots.
    entities: &'a mut [Option<Entity>],
}

impl Record {
    /// A record of these parts. A layout checks their sizes when the record is stored.
    pub fn new(
        bytes: impl Into<Box<[u8]>>,
        strings: impl Into<Box<[Box<str>]>>,
        entities: impl Into<Box<[Option<Entity>]>>,
    ) -> Self {
        Self {
            bytes: bytes.into(),
            strings: strings.into(),
            entities: entities.into(),
        }
    }

    /// Borrow the record.
    pub fn view(&self) -> RecordRef<'_> {
        RecordRef {
            bytes: &self.bytes,
            strings: &self.strings,
            entities: &self.entities,
        }
    }

    /// Borrow the record exclusively.
    pub fn view_mut(&mut self) -> RecordMut<'_> {
        RecordMut {
            bytes: &mut self.bytes,
            strings: &mut self.strings,
            entities: &mut self.entities,
        }
    }

    /// The fixed bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The record's three parts: fixed bytes, string slots and entity slots.
    pub fn into_parts(self) -> Parts {
        (self.bytes, self.strings, self.entities)
    }
}

/// A record of fixed bytes only, for a layout without string or entity leaves.
impl From<&[u8]> for Record {
    fn from(bytes: &[u8]) -> Self {
        Self::new(bytes, [], [])
    }
}

/// A record of fixed bytes only, for a layout without string or entity leaves.
impl From<Vec<u8>> for Record {
    fn from(bytes: Vec<u8>) -> Self {
        Self::new(bytes, [], [])
    }
}

impl<'a> RecordRef<'a> {
    /// A borrowed record of these parts.
    pub fn new(bytes: &'a [u8], strings: &'a [Box<str>], entities: &'a [Option<Entity>]) -> Self {
        Self {
            bytes,
            strings,
            entities,
        }
    }

    /// The fixed bytes.
    pub fn bytes(self) -> &'a [u8] {
        self.bytes
    }

    /// The string slots.
    pub fn strings(self) -> &'a [Box<str>] {
        self.strings
    }

    /// The entity slots.
    pub fn entities(self) -> &'a [Option<Entity>] {
        self.entities
    }

    /// An owned copy.
    pub fn to_record(self) -> Record {
        Record::new(self.bytes, self.strings, self.entities)
    }
}

impl<'a> RecordMut<'a> {
    /// An exclusively borrowed record of these parts.
    pub fn new(
        bytes: &'a mut [u8],
        strings: &'a mut [Box<str>],
        entities: &'a mut [Option<Entity>],
    ) -> Self {
        Self {
            bytes,
            strings,
            entities,
        }
    }

    /// A shared view of the same record.
    pub fn view(&self) -> RecordRef<'_> {
        RecordRef {
            bytes: self.bytes,
            strings: self.strings,
            entities: self.entities,
        }
    }

    /// A shorter exclusive borrow of the same record.
    pub fn reborrow(&mut self) -> RecordMut<'_> {
        RecordMut {
            bytes: self.bytes,
            strings: self.strings,
            entities: self.entities,
        }
    }

    /// The fixed bytes.
    pub fn bytes(&mut self) -> &mut [u8] {
        self.bytes
    }

    /// The string slots.
    pub fn strings(&mut self) -> &mut [Box<str>] {
        self.strings
    }

    /// The entity slots.
    pub fn entities(&mut self) -> &mut [Option<Entity>] {
        self.entities
    }

    /// Overwrite this record with `source`, which has the same byte and slot counts.
    pub fn copy_from(&mut self, source: RecordRef<'_>) {
        self.bytes.copy_from_slice(source.bytes);
        self.strings.clone_from_slice(source.strings);
        self.entities.copy_from_slice(source.entities);
    }

    /// Exchange this record with `other`, which has the same byte and slot counts.
    pub fn swap(&mut self, other: &mut RecordMut<'_>) {
        self.bytes.swap_with_slice(other.bytes);
        self.strings.swap_with_slice(other.strings);
        self.entities.swap_with_slice(other.entities);
    }
}
