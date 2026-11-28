//! Component-major directory of typed table vectors.

use crate::column::Values;
use std::any::{Any, TypeId};

/// All archetype columns for one component, type-erased at the directory boundary.
pub(crate) trait Family: Any + Send + Sync {
    /// Prepare the vector header for a new table.
    fn ensure(&mut self, table: usize);
    /// Move a row between two tables without erasing its element type.
    fn move_row(&mut self, from: usize, to: usize, row: usize);
    /// Borrow a registered table vector.
    fn column(&self, table: usize) -> &dyn Values;
    /// Borrow a registered table vector exclusively.
    fn column_mut(&mut self, table: usize) -> &mut dyn Values;
    /// Apply the same table compaction as the entity directory.
    fn compact(&mut self, keep: &[bool]);
    /// Clone independent column allocations.
    fn duplicate(&self) -> Box<dyn Family>;
}

impl<T: Clone + Send + Sync + 'static> Family for Vec<Vec<T>> {
    fn ensure(&mut self, table: usize) {
        if self.len() <= table {
            self.resize_with(table + 1, Vec::new);
        }
    }
    fn move_row(&mut self, from: usize, to: usize, row: usize) {
        let value = self[from].swap_remove(row);
        self[to].push(value);
    }
    fn column(&self, table: usize) -> &dyn Values {
        &self[table]
    }
    fn column_mut(&mut self, table: usize) -> &mut dyn Values {
        &mut self[table]
    }
    fn compact(&mut self, keep: &[bool]) {
        let mut bits = keep.iter();
        self.retain(|_| *bits.next().unwrap());
        self.shrink_to_fit();
    }
    fn duplicate(&self) -> Box<dyn Family> {
        Box::new(self.clone())
    }
}

/// Cache the erased object's concrete type ID beside the pointer so lookup can be inlined.
pub(crate) struct Entry {
    /// Invalidates immutable rollback copies on each grant of mutable access.
    pub(crate) revision: u64,
    /// Read once from the actual family at installation.
    ty: TypeId,
    /// Never replaced independently of its cached type.
    inner: Box<dyn Family>,
}

impl Entry {
    /// Derive the tag from the owned trait object itself.
    fn new(inner: Box<dyn Family>) -> Self {
        Self {
            revision: 0,
            ty: inner.as_ref().type_id(),
            inner,
        }
    }
    /// Borrow a checked family without another indirect call to Any::type_id.
    #[inline]
    pub(crate) fn typed<T: 'static>(&self) -> Option<&Vec<Vec<T>>> {
        if self.ty != TypeId::of::<Vec<Vec<T>>>() {
            return None;
        }
        let ptr = std::ptr::from_ref(self.inner.as_ref()).cast::<Vec<Vec<T>>>();
        // SAFETY: new obtained the checked tag from this allocation; the shared borrow pins it.
        Some(unsafe { &*ptr })
    }
    /// Exclusively borrow a checked family for a registered write.
    #[inline]
    pub(crate) fn typed_mut<T: 'static>(&mut self) -> &mut Vec<Vec<T>> {
        assert_eq!(self.ty, TypeId::of::<Vec<Vec<T>>>());
        let ptr = std::ptr::from_mut(self.write()).cast::<Vec<Vec<T>>>();
        // SAFETY: the type check describes this allocation and self is exclusively borrowed.
        unsafe { &mut *ptr }
    }

    /// All supported mutable accesses pass through this gate before values are exposed.
    #[inline]
    fn write(&mut self) -> &mut dyn Family {
        self.revision = self
            .revision
            .checked_add(1)
            .expect("family revision exhausted");
        self.inner.as_mut()
    }
}

/// Owns a family at its world-local registry index, with holes for other storage policies.
#[derive(Default)]
pub(crate) struct Families(Vec<Option<Entry>>);

impl Clone for Families {
    fn clone(&self) -> Self {
        Self(
            self.0
                .iter()
                .map(|f| f.as_ref().map(|f| Entry::new(f.inner.duplicate())))
                .collect(),
        )
    }
}

impl Families {
    /// Borrow two distinct families without traversing the full component catalogue.
    pub(crate) fn pair_mut(&mut self, a: usize, b: usize) -> (&mut Entry, &mut Entry) {
        let [first, second] = self.0.get_disjoint_mut([a, b]).unwrap();
        (first.as_mut().unwrap(), second.as_mut().unwrap())
    }
    /// Borrow distinct families once while binding a table query.
    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = (usize, &mut Entry)> {
        self.0
            .iter_mut()
            .enumerate()
            .filter_map(|(id, entry)| Some((id, entry.as_mut()?)))
    }
    /// Borrow the tagged family for a dense query component.
    pub(crate) fn existing(&self, id: usize) -> Option<&Entry> {
        self.0.get(id)?.as_ref()
    }

    /// Borrow a family previously installed for a dense query component.
    #[inline]
    pub(crate) fn entry(&self, id: usize) -> &Entry {
        self.0[id].as_ref().unwrap()
    }
    /// Exclusively borrow the tagged family for a writable query component.
    #[inline]
    pub(crate) fn entry_mut(&mut self, id: usize) -> &mut Entry {
        self.0[id].as_mut().unwrap()
    }
    /// Install one family's typed storage.
    pub(crate) fn register(&mut self, id: usize, make: fn() -> Box<dyn Family>) {
        if self.0.len() <= id {
            self.0.resize_with(id + 1, || None);
        }
        self.0[id].get_or_insert_with(|| Entry::new(make()));
    }
    /// Immutable erased family.
    #[inline]
    pub(crate) fn get(&self, id: usize) -> &dyn Family {
        self.0[id].as_ref().unwrap().inner.as_ref()
    }
    /// Exclusive erased family.
    #[inline]
    pub(crate) fn get_mut(&mut self, id: usize) -> &mut dyn Family {
        self.0[id].as_mut().unwrap().write()
    }
    /// Borrow the compact array of vector headers for a known Rust type.
    #[inline]
    pub(crate) fn typed<T: 'static>(&self, id: usize) -> Option<&Vec<Vec<T>>> {
        self.0.get(id)?.as_ref()?.typed()
    }
    /// Borrow one typed vector for a registered nonempty shape.
    #[inline]
    pub(crate) fn typed_mut<T: 'static>(&mut self, id: usize, table: usize) -> &mut Vec<T> {
        &mut self.0[id].as_mut().unwrap().typed_mut::<T>()[table]
    }
    /// Drop empty table headers and align remaining table indices.
    pub(crate) fn compact(&mut self, keep: &[bool]) {
        for f in self.0.iter_mut().flatten() {
            f.inner.compact(keep);
        }
    }
}
