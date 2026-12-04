//! Dense runtime record storage: each table's records as contiguous fixed bytes beside their
//! string and entity slots.

use crate::Entity;
use crate::column::{BufferPtr, Owned, Values};
use crate::family::Family;
use crate::reflect::{Record, RecordMut, RecordRef};
use std::any::Any;
use std::ops::Range;

/// One table's records of one runtime component. A column takes its stride and slot counts from
/// the first record pushed into it; an empty column adopts the next record's.
#[derive(Clone, Default)]
pub(crate) struct RecordColumn {
    /// Fixed bytes of one record.
    stride: usize,
    /// String slots of one record.
    string_slots: usize,
    /// Entity slots of one record.
    entity_slots: usize,
    /// Number of records.
    len: usize,
    /// `len * stride` fixed bytes.
    bytes: Vec<u8>,
    /// `len * string_slots` strings.
    texts: Vec<Box<str>>,
    /// `len * entity_slots` entity slots.
    targets: Vec<Option<Entity>>,
}

impl RecordColumn {
    /// Number of records.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Borrow record `row`.
    pub(crate) fn row(&self, row: usize) -> RecordRef<'_> {
        let (bytes, strings, entities) = self.ranges(row);
        RecordRef::new(
            &self.bytes[bytes],
            &self.texts[strings],
            &self.targets[entities],
        )
    }

    /// Borrow record `row` exclusively.
    pub(crate) fn row_mut(&mut self, row: usize) -> RecordMut<'_> {
        let (bytes, strings, entities) = self.ranges(row);
        RecordMut::new(
            &mut self.bytes[bytes],
            &mut self.texts[strings],
            &mut self.targets[entities],
        )
    }

    /// The entity slots of `rows`, for a remapper.
    pub(crate) fn entities_mut(&mut self, rows: Range<usize>) -> &mut [Option<Entity>] {
        let end = rows.end.min(self.len);
        let start = rows.start.min(end);
        &mut self.targets[start * self.entity_slots..end * self.entity_slots]
    }

    /// Append a record of this column's shape, or of any shape to an empty column.
    pub(crate) fn push(&mut self, record: Record) {
        let (bytes, strings, entities) = record.into_parts();
        if self.len == 0 {
            self.stride = bytes.len();
            self.string_slots = strings.len();
            self.entity_slots = entities.len();
        }
        assert!(
            bytes.len() == self.stride
                && strings.len() == self.string_slots
                && entities.len() == self.entity_slots,
            "a record of its column's layout"
        );
        self.bytes.extend_from_slice(&bytes);
        self.texts.extend(strings);
        self.targets.extend_from_slice(&entities);
        self.len += 1;
    }

    /// Append a copy of `record`, of this column's shape or of any shape to an empty column.
    pub(crate) fn push_ref(&mut self, record: RecordRef<'_>) {
        self.push(record.to_record());
    }

    /// Overwrite this column with a copy of `other`, reusing this column's allocations.
    pub(crate) fn refill_from(&mut self, other: &Self) {
        (self.stride, self.string_slots, self.entity_slots, self.len) = (
            other.stride,
            other.string_slots,
            other.entity_slots,
            other.len,
        );
        self.bytes.clone_from(&other.bytes);
        self.texts.clone_from(&other.texts);
        self.targets.clone_from(&other.targets);
    }

    /// Bytes this column holds: fixed bytes, string slots with their text, and entity slots.
    pub(crate) fn footprint(&self) -> usize {
        let text: usize = self.texts.iter().map(|text| text.len()).sum();
        self.bytes.len()
            + size_of_val(self.texts.as_slice())
            + text
            + size_of_val(self.targets.as_slice())
    }

    /// A column of `convert` of each record, in row order, or the first error it returns.
    pub(crate) fn converted<E>(
        &self,
        mut convert: impl FnMut(RecordRef<'_>) -> Result<Record, E>,
    ) -> Result<Self, E> {
        let mut out = Self::default();
        for row in 0..self.len {
            out.push(convert(self.row(row))?);
        }
        Ok(out)
    }

    /// Remove record `row`, moving the last record into its place, and return it.
    pub(crate) fn swap_remove(&mut self, row: usize) -> Record {
        let last = self.swap_last(row);
        let (bytes, strings, entities) = self.ranges(last);
        let record = Record::new(
            self.bytes.split_off(bytes.start),
            self.texts.split_off(strings.start),
            self.targets.split_off(entities.start),
        );
        self.len = last;
        record
    }

    /// Remove record `row`, moving the last record into its place, and drop it in place.
    fn discard_row(&mut self, row: usize) {
        let last = self.swap_last(row);
        let (bytes, strings, entities) = self.ranges(last);
        self.bytes.truncate(bytes.start);
        self.texts.truncate(strings.start);
        self.targets.truncate(entities.start);
        self.len = last;
    }

    /// Move record `row` to the last row, the one a removal takes; its index.
    fn swap_last(&mut self, row: usize) -> usize {
        let last = self.len - 1;
        if row != last {
            self.swap_rows(row, last);
        }
        last
    }

    /// Exchange records `a` and `b` of this column.
    fn swap_rows(&mut self, a: usize, b: usize) {
        let (low, high) = (a.min(b), a.max(b));
        swap_spans(&mut self.bytes, self.stride, low, high);
        swap_spans(&mut self.texts, self.string_slots, low, high);
        swap_spans(&mut self.targets, self.entity_slots, low, high);
    }

    /// Byte, string and entity ranges of record `row`.
    fn ranges(&self, row: usize) -> (Range<usize>, Range<usize>, Range<usize>) {
        let span = |width: usize| row * width..(row + 1) * width;
        (
            span(self.stride),
            span(self.string_slots),
            span(self.entity_slots),
        )
    }

    /// Downcast an erased column of a record descriptor.
    fn of(values: &mut dyn Values) -> &mut Self {
        (values as &mut dyn Any)
            .downcast_mut()
            .expect("a record column")
    }
}

impl Values for RecordColumn {
    fn read_buffer(&self) -> BufferPtr {
        BufferPtr::read(&self.bytes)
    }

    fn write_buffer(&mut self) -> BufferPtr {
        BufferPtr::write(&mut self.bytes)
    }

    fn needs_drop(&self) -> bool {
        self.string_slots != 0
    }

    fn clear_rows(&mut self) {
        self.bytes.clear();
        self.texts.clear();
        self.targets.clear();
        self.len = 0;
    }

    fn empty(&self) -> Box<dyn Values> {
        Box::new(Self::default())
    }

    fn copy(&self) -> Box<dyn Values> {
        Box::new(self.clone())
    }

    fn clone_at(&self, row: usize) -> Owned {
        Box::new(self.row(row).to_record())
    }

    fn clone_to(&self, row: usize, target: &mut dyn Values) {
        Self::of(target).push_ref(self.row(row));
    }

    fn swap_with(&mut self, row: usize, other: &mut dyn Values, other_row: usize) {
        let other = Self::of(other);
        self.row_mut(row).swap(&mut other.row_mut(other_row));
    }

    fn swap_owned(&mut self, row: usize, value: &mut Owned) {
        let record = value.downcast_mut::<Record>().expect("matching descriptor");
        self.row_mut(row).swap(&mut record.view_mut());
    }

    fn push_owned(&mut self, value: Owned) {
        self.push(*value.downcast::<Record>().expect("matching descriptor"));
    }

    fn transfer(&mut self, row: usize, other: &mut dyn Values) {
        let record = self.swap_remove(row);
        Self::of(other).push(record);
    }

    fn append_to(&mut self, target: &mut dyn Values) {
        let target = Self::of(target);
        if target.len == 0 {
            std::mem::swap(target, self);
            return;
        }
        if self.len == 0 {
            return;
        }
        assert!(
            (self.stride, self.string_slots, self.entity_slots)
                == (target.stride, target.string_slots, target.entity_slots),
            "records of one layout"
        );
        target.bytes.append(&mut self.bytes);
        target.texts.append(&mut self.texts);
        target.targets.append(&mut self.targets);
        target.len += self.len;
        self.len = 0;
    }

    fn detach_all(&mut self) -> Box<dyn Values> {
        Box::new(std::mem::take(self))
    }

    fn take(&mut self, row: usize) -> Owned {
        Box::new(self.swap_remove(row))
    }

    fn discard(&mut self, row: usize) {
        self.discard_row(row);
    }

    fn reserve_rows(&mut self, count: usize) {
        self.bytes.reserve(count.saturating_mul(self.stride));
        self.texts.reserve(count.saturating_mul(self.string_slots));
        self.targets
            .reserve(count.saturating_mul(self.entity_slots));
    }

    fn trim(&mut self, spare: usize) {
        let keep = self.len.saturating_add(spare);
        self.bytes.shrink_to(keep.saturating_mul(self.stride));
        self.texts.shrink_to(keep.saturating_mul(self.string_slots));
        self.targets
            .shrink_to(keep.saturating_mul(self.entity_slots));
    }
}

/// Exchange spans `low` and `high` (`low < high`) of `width` elements each.
fn swap_spans<T>(parts: &mut [T], width: usize, low: usize, high: usize) {
    let (head, tail) = parts.split_at_mut(high * width);
    head[low * width..(low + 1) * width].swap_with_slice(&mut tail[..width]);
}

/// Every table's record column of one runtime component.
#[derive(Clone, Default)]
pub(crate) struct RecordFamily {
    /// Columns by table index.
    tables: Vec<RecordColumn>,
}

impl RecordFamily {
    /// The column of `table`.
    pub(crate) fn table(&self, table: usize) -> Option<&RecordColumn> {
        self.tables.get(table)
    }

    /// The column of `table`, exclusively.
    pub(crate) fn table_mut(&mut self, table: usize) -> &mut RecordColumn {
        &mut self.tables[table]
    }

    /// Every table's column, by table index.
    pub(crate) fn tables(&self) -> &[RecordColumn] {
        &self.tables
    }
}

impl Family for RecordFamily {
    fn ensure(&mut self, table: usize) {
        if self.tables.len() <= table {
            self.tables.resize_with(table + 1, RecordColumn::default);
        }
    }

    fn move_row(&mut self, from: usize, to: usize, row: usize) {
        let record = self.tables[from].swap_remove(row);
        self.tables[to].push(record);
    }

    fn column(&self, table: usize) -> &dyn Values {
        &self.tables[table]
    }

    fn column_mut(&mut self, table: usize) -> &mut dyn Values {
        &mut self.tables[table]
    }

    fn compact(&mut self, keep: &[bool]) {
        let mut bits = keep.iter();
        self.tables.retain(|_| *bits.next().unwrap());
        self.tables.shrink_to_fit();
    }

    fn duplicate(&self) -> Box<dyn Family> {
        Box::new(self.clone())
    }
}

/// Builds an empty family of a runtime component.
pub(crate) fn record_family() -> Box<dyn Family> {
    Box::new(RecordFamily::default())
}

/// Rebind the entity slots of `rows` of a record column or of a sparse store's records. The
/// slot counts come from the values themselves, so one world's remapper serves another
/// world's layout of the same component.
pub(crate) fn remap_records(
    values: &mut dyn Values,
    rows: Range<usize>,
    map: &dyn Fn(Entity) -> Entity,
) -> crate::reflect::Result<()> {
    let values = values as &mut dyn Any;
    if let Some(column) = values.downcast_mut::<RecordColumn>() {
        for slot in column.entities_mut(rows).iter_mut().flatten() {
            *slot = map(*slot);
        }
        return Ok(());
    }
    let records = values
        .downcast_mut::<Vec<Record>>()
        .expect("a record column or sparse records");
    let end = rows.end.min(records.len());
    let start = rows.start.min(end);
    for record in &mut records[start..end] {
        for slot in record.view_mut().entities().iter_mut().flatten() {
            *slot = map(*slot);
        }
    }
    Ok(())
}
