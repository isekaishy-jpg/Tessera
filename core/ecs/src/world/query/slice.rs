//! Query-issued table slices that name their component and exact table rows.

use crate::column::Stamps;
use crate::{ChangeTick, ComponentId, WorldId};
use std::ops::{Deref, DerefMut, Range};
use std::slice::Iter;

#[cfg(test)]
#[path = "../../../tests/boundaries/slice_origin.rs"]
mod tests;

/// Table position of a dense view's first element. Only query bindings construct it.
#[derive(Clone, Copy)]
pub(super) struct Place {
    /// World that owns the table.
    world: WorldId,
    /// Registry index of the viewed component.
    component: u32,
    /// Table index in the world's directory.
    table: usize,
    /// Table row of the view's first element.
    first: usize,
}

impl Place {
    /// Position of a view that starts at `first` in one table column.
    pub(super) fn new(world: WorldId, component: usize, table: usize, first: usize) -> Self {
        Self {
            world,
            component: u32::try_from(component).expect("registry indices fit in u32"),
            table,
            first,
        }
    }

    /// Position of the right half after a view splits at `mid`.
    pub(super) fn advance(self, mid: usize) -> Self {
        Self {
            first: self.first + mid,
            ..self
        }
    }

    /// Component of the viewed column.
    fn component(self) -> ComponentId {
        ComponentId {
            world: self.world,
            index: self.component,
        }
    }

    /// Table rows of `len` values starting at this position.
    fn origin(self, len: usize) -> SliceOrigin {
        SliceOrigin {
            world: self.world,
            table: self.table,
            start: self.first,
            end: self.first + len,
        }
    }
}

/// Opaque identity of the table rows behind one query slice. Equal origins name the same rows
/// of the same table. Compare origins only while their slices are alive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SliceOrigin {
    /// World that owns the table.
    world: WorldId,
    /// Table index, stable while the world is borrowed by the query.
    table: usize,
    /// First table row.
    start: usize,
    /// Table row after the last.
    end: usize,
}

/// Read-only table slice that names its component and exact table rows.
pub struct SliceRef<'a, T> {
    /// Component values in the matching run.
    values: &'a [T],
    /// Table position of the first value. Provenance is derived only when asked for.
    place: Place,
}

impl<'a, T> SliceRef<'a, T> {
    /// Name `values`, the view range `rows` of the column at `place`.
    pub(super) fn new(values: &'a [T], place: Place, rows: Range<usize>) -> Self {
        debug_assert_eq!(values.len(), rows.len());
        Self {
            values,
            place: place.advance(rows.start),
        }
    }

    /// The values for the full slice lifetime, which a `Deref` borrow would shorten.
    pub(super) fn values(self) -> &'a [T] {
        self.values
    }

    /// Component the values belong to.
    pub fn component(&self) -> ComponentId {
        self.place.component()
    }

    /// Table rows the values occupy.
    pub fn origin(&self) -> SliceOrigin {
        self.place.origin(self.values.len())
    }
}

impl<T> Clone for SliceRef<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for SliceRef<'_, T> {}

impl<T> Deref for SliceRef<'_, T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        self.values
    }
}

impl<'a, T> IntoIterator for SliceRef<'a, T> {
    type Item = &'a T;

    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.values.iter()
    }
}

/// Writable table slice. First mutable access marks every row exposed by this guard.
pub struct SliceMut<'a, T> {
    /// Component values in the matching run.
    values: &'a mut [T],
    /// Change metadata owned by precisely this range.
    stamps: SliceStamps<'a>,
    /// Whether mutable slice access has already marked this range.
    marked: bool,
    /// Current world clock.
    now: ChangeTick,
    /// Table position of the first value. Provenance is derived only when asked for.
    place: Place,
}

/// A standalone full-table loan has exclusive access to its compressed stamp representation.
pub(super) enum SliceStamps<'a> {
    /// Partial or scheduled loan with independently writable row stamps.
    Rows(&'a mut [ChangeTick]),
    /// All rows may be recorded as one tick without writing a separate stamp per row.
    Whole(&'a mut Stamps),
}

impl<'a, T> SliceMut<'a, T> {
    /// Name `values`, the view range `rows` of the column at `place`, with its row stamps.
    pub(super) fn new(
        values: &'a mut [T],
        stamps: SliceStamps<'a>,
        now: ChangeTick,
        place: Place,
        rows: Range<usize>,
    ) -> Self {
        debug_assert_eq!(values.len(), rows.len());
        Self {
            values,
            stamps,
            marked: false,
            now,
            place: place.advance(rows.start),
        }
    }

    /// Values, stamps and clock for row iteration, which stamps each row it lends mutably.
    pub(super) fn into_parts(self) -> (&'a mut [T], SliceStamps<'a>, ChangeTick) {
        (self.values, self.stamps, self.now)
    }

    /// Component the values belong to.
    pub fn component(&self) -> ComponentId {
        self.place.component()
    }

    /// Table rows the values occupy.
    pub fn origin(&self) -> SliceOrigin {
        self.place.origin(self.values.len())
    }
}

impl<T> Deref for SliceMut<'_, T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        self.values
    }
}

impl<T> DerefMut for SliceMut<'_, T> {
    fn deref_mut(&mut self) -> &mut [T] {
        if !self.marked {
            match &mut self.stamps {
                SliceStamps::Rows(rows) => rows.fill(self.now),
                SliceStamps::Whole(column) => column.fill(self.now),
            }
            self.marked = true;
        }
        self.values
    }
}
