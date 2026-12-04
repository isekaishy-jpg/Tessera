//! Component-major directory of typed table vectors.

use crate::column::Values;
use crate::record::{RecordColumn, RecordFamily};
use crate::registry::{DIRECT_SLOTS, type_bucket};
use smallvec::SmallVec;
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

/// Builds an empty family of one component type.
pub(crate) type Factory = fn() -> Box<dyn Family>;

/// Cache the erased object's concrete type ID beside the pointer so lookup can be inlined.
pub(crate) struct Entry {
    /// Invalidates immutable rollback copies on each grant of mutable access.
    pub(crate) revision: u64,
    /// Read once from the actual family at installation.
    ty: TypeId,
    /// Never replaced independently of its cached type.
    inner: Box<dyn Family>,
    /// Builds this family again, for another world importing the component.
    make: Factory,
}

impl Entry {
    /// Derive the tag from the owned trait object itself.
    fn new(inner: Box<dyn Family>, make: Factory) -> Self {
        Self {
            revision: 0,
            ty: inner.as_ref().type_id(),
            inner,
            make,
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
pub(crate) struct Families {
    /// Owned families at their stable world-local descriptor indices.
    entries: Vec<Option<Entry>>,
    /// Candidate descriptor per concrete family type hash. Entry::typed verifies every hit.
    hints: [u32; DIRECT_SLOTS],
}

impl Clone for Families {
    fn clone(&self) -> Self {
        Self {
            entries: self
                .entries
                .iter()
                .map(|f| f.as_ref().map(|f| Entry::new(f.inner.duplicate(), f.make)))
                .collect(),
            hints: self.hints,
        }
    }
}

impl Families {
    /// Borrow two distinct families without traversing the full component catalog.
    pub(crate) fn pair_mut(&mut self, a: usize, b: usize) -> (&mut Entry, &mut Entry) {
        let [first, second] = self.entries.get_disjoint_mut([a, b]).unwrap();
        (first.as_mut().unwrap(), second.as_mut().unwrap())
    }

    /// Borrow installed families at strictly increasing descriptors in one ascending pass over
    /// the entries. A repeated, decreasing or uninstalled descriptor panics.
    pub(crate) fn disjoint_mut(&mut self, ids: &[usize]) -> SmallVec<[&mut Entry; 8]> {
        let mut borrowed = SmallVec::new();
        let mut rest = self.entries.as_mut_slice();
        let mut next = 0;
        for &id in ids {
            let skip = id
                .checked_sub(next)
                .expect("descriptors are strictly increasing");
            let (_, tail) = std::mem::take(&mut rest).split_at_mut(skip);
            let (entry, tail) = tail.split_first_mut().expect("installed family");
            borrowed.push(entry.as_mut().expect("installed family"));
            rest = tail;
            next = id + 1;
        }
        borrowed
    }

    /// Borrow the tagged family for a dense query component.
    pub(crate) fn existing(&self, id: usize) -> Option<&Entry> {
        self.entries.get(id)?.as_ref()
    }

    /// Borrow a family previously installed for a dense query component.
    #[inline]
    pub(crate) fn entry(&self, id: usize) -> &Entry {
        self.entries[id].as_ref().unwrap()
    }

    /// Builder of an installed family, for importing the component into another world.
    pub(crate) fn constructor(&self, id: usize) -> Option<Factory> {
        Some(self.entries.get(id)?.as_ref()?.make)
    }

    /// Install one family's typed storage.
    pub(crate) fn register(&mut self, id: usize, make: Factory) {
        if self.entries.len() <= id {
            self.entries.resize_with(id + 1, || None);
        }
        self.entries[id].get_or_insert_with(|| {
            let entry = Entry::new(make(), make);
            self.hints[type_bucket(entry.ty)] =
                u32::try_from(id).expect("component descriptor index");
            entry
        });
    }

    /// Immutable erased family.
    #[inline]
    pub(crate) fn get(&self, id: usize) -> &dyn Family {
        self.entries[id].as_ref().unwrap().inner.as_ref()
    }

    /// Exclusive erased family.
    #[inline]
    pub(crate) fn get_mut(&mut self, id: usize) -> &mut dyn Family {
        self.entries[id].as_mut().unwrap().write()
    }

    /// Borrow the compact array of vector headers for a known Rust type.
    #[inline]
    pub(crate) fn typed<T: 'static>(&self, id: usize) -> Option<&Vec<Vec<T>>> {
        self.entries.get(id)?.as_ref()?.typed()
    }

    /// Borrow the record columns of a runtime component.
    #[inline]
    pub(crate) fn records(&self, id: usize) -> Option<&RecordFamily> {
        let family: &dyn Any = self.entries.get(id)?.as_ref()?.inner.as_ref();
        family.downcast_ref()
    }

    /// Borrow one table's record column of a runtime component exclusively.
    pub(crate) fn records_mut(&mut self, id: usize, table: usize) -> &mut RecordColumn {
        let family: &mut dyn Any = self.entries[id].as_mut().unwrap().write();
        family
            .downcast_mut::<RecordFamily>()
            .expect("a record family")
            .table_mut(table)
    }

    /// Try the indexed family before consulting the registry on a collision or a miss.
    #[inline]
    pub(crate) fn hinted<T: 'static>(&self) -> Option<&Vec<Vec<T>>> {
        let id = self.hints[type_bucket(TypeId::of::<Vec<Vec<T>>>())];
        self.typed::<T>(id as usize)
    }

    /// Borrow one typed vector for a registered nonempty shape.
    #[inline]
    pub(crate) fn typed_mut<T: 'static>(&mut self, id: usize, table: usize) -> &mut Vec<T> {
        &mut self.entries[id].as_mut().unwrap().typed_mut::<T>()[table]
    }

    /// Drop empty table headers and align remaining table indices.
    pub(crate) fn compact(&mut self, keep: &[bool]) {
        for f in self.entries.iter_mut().flatten() {
            f.inner.compact(keep);
        }
    }
}
