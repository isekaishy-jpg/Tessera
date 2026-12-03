//! Type-erased contiguous columns and row mutation tracking.

use crate::ChangeTick;
use std::any::{Any, TypeId};
use std::ops::{Deref, DerefMut};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::ptr::NonNull;

/// Erased location of a pinned component allocation, captured before a schedule batch starts.
#[derive(Clone, Copy)]
pub(crate) struct BufferPtr {
    /// Aligned pointer to the first element, dangling only for empty or zero-sized allocations.
    data: NonNull<u8>,
    /// Concrete element type of the vector.
    ty: TypeId,
    /// Initialized elements in the pinned allocation.
    len: usize,
    /// Whether the pointer came from an exclusive allocation borrow.
    writable: bool,
}

impl BufferPtr {
    /// Capture the pointer without creating a reference to every element.
    pub(crate) fn read<T: Send + Sync + 'static>(values: &[T]) -> Self {
        Self {
            data: NonNull::from(values).cast(),
            ty: TypeId::of::<T>(),
            len: values.len(),
            writable: false,
        }
    }

    /// Capture an exclusive allocation once before distributing disjoint grants.
    pub(crate) fn write<T: Send + Sync + 'static>(values: &mut [T]) -> Self {
        let len = values.len();
        Self {
            data: NonNull::from(values).cast(),
            ty: TypeId::of::<T>(),
            len,
            writable: true,
        }
    }

    /// Borrow an in-bounds range of a pinned allocation.
    ///
    /// # Safety
    /// The allocation must live throughout the resulting borrow. No write grant may cover
    /// these elements during that time.
    pub(crate) unsafe fn slice<'a, T: 'static>(self, start: usize, len: usize) -> &'a [T] {
        assert_eq!(self.ty, TypeId::of::<T>());
        assert!(start <= self.len && len <= self.len - start);
        // SAFETY: the tag and bounds were checked and the caller pins and shares this range.
        unsafe { std::slice::from_raw_parts(self.data.cast::<T>().as_ptr().add(start), len) }
    }

    /// Borrow a validated exclusive subrange.
    ///
    /// # Safety
    /// The allocation must live throughout the borrow. No other reference may overlap the
    /// bytes of the returned range. The original exclusive grant must admit these writes.
    pub(crate) unsafe fn slice_mut<'a, T: 'static>(self, start: usize, len: usize) -> &'a mut [T] {
        assert!(self.writable);
        assert_eq!(self.ty, TypeId::of::<T>());
        assert!(start <= self.len && len <= self.len - start);
        // SAFETY: type, mutability and bounds were checked; the caller owns the indicated bytes.
        unsafe { std::slice::from_raw_parts_mut(self.data.cast::<T>().as_ptr().add(start), len) }
    }
}

// SAFETY: constructors admit only Send + Sync values. Dereference still requires a pinned grant.
unsafe impl Send for BufferPtr {}

// SAFETY: sharing a descriptor cannot grant access to the underlying elements.
unsafe impl Sync for BufferPtr {}

/// Owned component crossing an erased API boundary.
pub(crate) type Owned = Box<dyn Any + Send + Sync>;

/// A vector whose element type is fixed for the lifetime of a component descriptor.
pub(crate) trait Values: Any + Send + Sync {
    /// Capture the current initialized allocation for a structurally pinned read-only batch.
    fn read_buffer(&self) -> BufferPtr;

    /// Capture the current allocation before an exclusive batch partition.
    fn write_buffer(&mut self) -> BufferPtr;

    /// Whether clearing this column could invoke a user destructor.
    fn needs_drop(&self) -> bool;

    /// Drop all rows while retaining the allocation.
    fn clear_rows(&mut self);

    /// Construct an empty vector for allocating an independent sparse store.
    fn empty(&self) -> Box<dyn Values>;

    /// Clone the complete column, preserving row order.
    fn copy(&self) -> Box<dyn Values>;

    /// Clone one value while its source is still intact.
    fn clone_at(&self, row: usize) -> Owned;

    /// Append a clone of one row to another vector for this descriptor.
    fn clone_to(&self, row: usize, target: &mut dyn Values);

    /// Exchange one row with a row of another vector for this descriptor.
    fn swap_with(&mut self, row: usize, other: &mut dyn Values, other_row: usize);

    /// Swap a value with its owned row image without allocating another box.
    fn swap_owned(&mut self, row: usize, value: &mut Owned);

    /// Append an owned value originally cloned or taken from this descriptor.
    fn push_owned(&mut self, value: Owned);

    /// Move one element directly into another vector for this descriptor.
    fn transfer(&mut self, row: usize, other: &mut dyn Values);

    /// Move the complete initialized column, taking its allocation when the target is empty.
    fn append_to(&mut self, target: &mut dyn Values);

    /// Detach the complete initialized allocation so its values can be dropped after publication.
    fn detach_all(&mut self) -> Box<dyn Values>;

    /// Detach one element without running its destructor.
    fn take(&mut self, row: usize) -> Owned;

    /// Swap-remove one element and drop it in place, without boxing it.
    fn discard(&mut self, row: usize);

    /// Reserve space for additional rows.
    fn reserve_rows(&mut self, count: usize);

    /// Release surplus capacity.
    fn trim(&mut self, spare: usize);
}

impl<T: Clone + Send + Sync + 'static> Values for Vec<T> {
    fn read_buffer(&self) -> BufferPtr {
        BufferPtr::read(self)
    }

    fn write_buffer(&mut self) -> BufferPtr {
        BufferPtr::write(self)
    }

    fn needs_drop(&self) -> bool {
        std::mem::needs_drop::<T>()
    }

    fn clear_rows(&mut self) {
        self.clear();
    }

    fn empty(&self) -> Box<dyn Values> {
        Box::new(Vec::<T>::new())
    }

    fn copy(&self) -> Box<dyn Values> {
        Box::new(self.clone())
    }

    fn clone_at(&self, row: usize) -> Owned {
        Box::new(self[row].clone())
    }

    fn clone_to(&self, row: usize, target: &mut dyn Values) {
        let target = (target as &mut dyn Any).downcast_mut::<Vec<T>>().unwrap();
        target.push(self[row].clone());
    }

    fn swap_with(&mut self, row: usize, other: &mut dyn Values, other_row: usize) {
        let other = (other as &mut dyn Any).downcast_mut::<Vec<T>>().unwrap();
        std::mem::swap(&mut self[row], &mut other[other_row]);
    }

    fn swap_owned(&mut self, row: usize, value: &mut Owned) {
        std::mem::swap(
            &mut self[row],
            value.downcast_mut::<T>().expect("matching descriptor"),
        );
    }

    fn push_owned(&mut self, value: Owned) {
        self.push(
            *value
                .downcast::<T>()
                .expect("matching component descriptor"),
        );
    }

    fn transfer(&mut self, row: usize, other: &mut dyn Values) {
        let target = (other as &mut dyn Any).downcast_mut::<Vec<T>>().unwrap();
        target.push(self.swap_remove(row));
    }

    fn take(&mut self, row: usize) -> Owned {
        Box::new(self.swap_remove(row))
    }

    fn discard(&mut self, row: usize) {
        self.swap_remove(row);
    }

    fn append_to(&mut self, other: &mut dyn Values) {
        let target = (other as &mut dyn Any).downcast_mut::<Vec<T>>().unwrap();
        if target.is_empty() {
            std::mem::swap(target, self);
        } else {
            target.append(self);
        }
    }

    fn detach_all(&mut self) -> Box<dyn Values> {
        Box::new(std::mem::take(self))
    }

    fn reserve_rows(&mut self, count: usize) {
        self.reserve(count);
    }

    fn trim(&mut self, spare: usize) {
        self.shrink_to(self.len().saturating_add(spare));
    }
}

/// Uniform tick runs require no per-row allocation until their first differing stamp.
#[derive(Default, Clone)]
pub(crate) struct Stamps {
    /// Change tick shared by all rows when the vector is empty.
    base: ChangeTick,
    /// Explicit stamps when rows differ.
    rows: Vec<ChangeTick>,
}

impl Stamps {
    /// A tick known to apply to every live row, without scanning the column.
    pub(crate) fn uniform(&self) -> Option<ChangeTick> {
        self.rows.is_empty().then_some(self.base)
    }

    /// Append one uniform timestamp range without materializing a uniform column.
    fn append(&mut self, len: usize, count: usize, tick: ChangeTick) {
        if len == 0 {
            self.fill(tick);
            return;
        }
        if self.rows.is_empty() {
            if self.base == tick {
                return;
            }
            self.rows.resize(len, self.base);
        }
        self.rows.resize(len + count, tick);
    }

    /// All live rows were written at the same tick.
    pub(crate) fn fill(&mut self, tick: ChangeTick) {
        self.base = tick;
        self.rows.clear();
    }

    /// Materialize writable row stamps before a query splits the column into chunks.
    pub(crate) fn rows_mut(&mut self, len: usize) -> &mut [ChangeTick] {
        self.rows.resize(len, self.base);
        &mut self.rows
    }

    /// Visit matching rows of a uniform run or its explicit per-row tick vector.
    #[inline]
    pub(crate) fn each_newer(
        &self,
        last: ChangeTick,
        now: ChangeTick,
        len: usize,
        mut visit: impl FnMut(usize),
    ) {
        if self.rows.is_empty() {
            if self.base.is_newer_than(last, now) {
                (0..len).for_each(visit);
            }
        } else {
            let age = now.raw().wrapping_sub(last.raw()).min(ChangeTick::MAX_AGE);
            for (row, tick) in self.rows.iter().enumerate() {
                if now.raw().wrapping_sub(tick.raw()) < age {
                    visit(row);
                }
            }
        }
    }

    /// Look up an existing row.
    #[inline]
    pub(crate) fn at(&self, row: usize) -> ChangeTick {
        if self.rows.is_empty() {
            self.base
        } else {
            self.rows[row]
        }
    }

    /// Record a row append with the prior column length.
    #[inline]
    pub(crate) fn push(&mut self, len: usize, tick: ChangeTick) {
        if len == 0 {
            self.base = tick;
        }
        if self.rows.is_empty() && tick == self.base {
            return;
        }
        if self.rows.is_empty() {
            self.rows.resize(len, self.base);
        }
        self.rows.push(tick);
    }

    /// Update one row, expanding the uniform run if needed.
    pub(crate) fn set(&mut self, row: usize, len: usize, tick: ChangeTick) {
        if self.rows.is_empty() {
            if self.base == tick {
                return;
            }
            self.rows.resize(len, self.base);
        }
        if self.rows.len() < len {
            self.rows.resize(len, self.base);
        }
        self.rows[row] = tick;
    }

    /// Remove the corresponding row by the same permutation as its data.
    pub(crate) fn take(&mut self, row: usize) -> ChangeTick {
        if self.rows.is_empty() {
            self.base
        } else {
            self.rows.swap_remove(row)
        }
    }

    /// Clamp observations during a world sweep.
    fn clamp(&mut self, now: ChangeTick) {
        self.base.clamp(now);
        for tick in &mut self.rows {
            tick.clamp(now);
        }
    }
}

/// Change timestamps next to one column's values.
#[derive(Default, Clone)]
pub(crate) struct Changes {
    /// Change tick of the latest write per row.
    pub(crate) written: Stamps,
    /// Maximum change tick; a conservative upper bound after swap removal.
    pub(crate) latest: ChangeTick,
    /// Add ticks are allocated only for observed component types.
    pub(crate) added: Option<Stamps>,
}

impl Changes {
    /// Record a batch transferred into this world at the same destination tick.
    pub(crate) fn append(&mut self, len: usize, count: usize, now: ChangeTick) {
        self.written.append(len, count, now);
        if let Some(adds) = &mut self.added {
            adds.append(len, count, now);
        }
        self.latest = now;
    }

    /// Append timestamps when adding or migrating a value.
    #[inline]
    pub(crate) fn push(
        &mut self,
        len: usize,
        written: ChangeTick,
        added: ChangeTick,
        now: ChangeTick,
    ) {
        self.written.push(len, written);
        if len == 0 || written.is_newer_than(self.latest, now) {
            self.latest = written;
        }
        if let Some(stamps) = &mut self.added {
            stamps.push(len, added);
        }
    }

    /// Detach tracking together with a row.
    pub(crate) fn take(&mut self, row: usize) -> (ChangeTick, ChangeTick) {
        let written = self.written.take(row);
        let added = self
            .added
            .as_mut()
            .map_or(written, |stamps| stamps.take(row));
        (written, added)
    }

    /// Begin observing additions at a baseline shared by all existing rows.
    pub(crate) fn observe_adds(&mut self, now: ChangeTick) {
        self.added.get_or_insert_with(|| Stamps {
            base: now,
            rows: Vec::new(),
        });
    }

    /// Clamp all stores against the wrapping clock.
    pub(crate) fn clamp(&mut self, now: ChangeTick) {
        self.latest.clamp(now);
        self.written.clamp(now);
        if let Some(stamps) = &mut self.added {
            stamps.clamp(now);
        }
    }

    /// Return surplus storage while preserving current stamps.
    pub(crate) fn trim(&mut self, spare: usize) {
        let shrink = |s: &mut Stamps| s.rows.shrink_to(s.rows.len().saturating_add(spare));
        shrink(&mut self.written);
        if let Some(s) = &mut self.added {
            shrink(s);
        }
    }
}

/// Mutable component access that stamps its row on the first mutable dereference.
pub struct Mut<'a, T: ?Sized> {
    /// Borrowed value.
    value: &'a mut T,
    /// State needed to publish a mutable dereference.
    changes: Tracking<'a>,
    /// Change tick used for the write.
    now: ChangeTick,
}

/// A scalar lookup can defer stamp allocation. A query borrows an already disjoint stamp.
enum Tracking<'a> {
    /// Entire tracker under an exclusive world borrow.
    Column {
        /// Column metadata and conservative last-write bound.
        changes: &'a mut Changes,
        /// Physical row to stamp.
        row: usize,
        /// Number of initialized values.
        len: usize,
    },
    /// One row whose column upper bound has already been advanced.
    Row(&'a mut ChangeTick),
    /// A scalar write has already materialized and updated its column.
    Marked,
}

impl<'a, T: ?Sized> Mut<'a, T> {
    /// A checked write advances the tick only if it succeeds or unwinds while changing a value.
    pub(crate) fn try_update(&mut self, update: impl FnOnce(&mut T) -> bool) -> bool {
        let result = catch_unwind(AssertUnwindSafe(|| update(self.value)));
        match result {
            Ok(false) => false,
            result => {
                let _ = self.deref_mut();
                result.unwrap_or_else(|panic| resume_unwind(panic))
            }
        }
    }

    /// Attach a tracking guard to one value.
    pub(crate) fn new(
        value: &'a mut T,
        changes: &'a mut Changes,
        row: usize,
        len: usize,
        now: ChangeTick,
    ) -> Self {
        Self {
            value,
            changes: Tracking::Column { changes, row, len },
            now,
        }
    }

    /// Bind a query row to its own change stamp.
    pub(crate) fn tracked_row(
        value: &'a mut T,
        stamp: &'a mut ChangeTick,
        now: ChangeTick,
    ) -> Self {
        Self {
            value,
            changes: Tracking::Row(stamp),
            now,
        }
    }
}

impl<T: ?Sized> Deref for Mut<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.value
    }
}

impl<T: ?Sized> DerefMut for Mut<'_, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        match &mut self.changes {
            Tracking::Column { changes, row, len } => {
                changes.written.set(*row, *len, self.now);
                changes.latest = self.now;
                self.changes = Tracking::Marked;
            }
            Tracking::Row(stamp) => **stamp = self.now,
            Tracking::Marked => {}
        }
        self.value
    }
}
