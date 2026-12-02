//! Safe binding of distinct table columns and independent stores for one query run.

use super::execution::Rows;
use super::slice::Place;
use super::{QueryAccess, World};
use crate::auxiliary::{Auxiliary, Membership};
use crate::column::Changes;
use crate::family::Entry;
use crate::shared::{Data, Interned, Pool};
use crate::{Component, Entity, Shared, TableData, Tick};
use smallvec::SmallVec;
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::hash::Hash;

/// One access granted after validating the query's complete set of terms.
enum Lease<'w> {
    /// Immutable dense column.
    Read(&'w Entry),
    /// Immutable family available at remote targets while absent from the current table.
    Remote(&'w Entry),
    /// Unique dense column and its tracking metadata.
    Write(&'w mut Entry, &'w mut Changes),
    /// Shared sparse set or toggle store.
    ReadAux(&'w Auxiliary),
    /// Unique sparse set or toggle store.
    WriteAux(&'w mut Auxiliary),
}

/// Type-erased leases consumed while constructing the typed fetches for a table.
pub struct Bindings<'w, 'r> {
    /// World descriptor index and its lease. Only exclusive leases are consumed.
    leases: SmallVec<[(usize, Option<Lease<'w>>); 8]>,
    /// Index of the current table in each dense family.
    index: usize,
    /// Sorted dense types in the table.
    dense: &'w [usize],
    /// Shared value keys in the table.
    keys: &'w [(usize, usize)],
    /// World-local shared pools.
    shared: &'w HashMap<usize, Box<dyn Interned>>,
    /// Table aggregates.
    data: &'w HashMap<TypeId, Box<dyn Data>>,
    /// Live rows in table order.
    entities: &'w [Entity],
    /// Row requested by an individual entity lookup, when the caller skips table iteration.
    pub(super) point: Option<(usize, Entity)>,
    /// The caller will lend this entire table as one contiguous slice.
    pub(super) whole_slice: bool,
    /// Candidate rows for parallel auxiliary writes.
    candidates: Option<&'r Rows>,
    /// Current change tick.
    now: Tick,
    /// Pinned identities for cross-table projections.
    pub(super) ids: crate::world::slots::IdView<'w>,
}

impl<'w, 'r> Bindings<'w, 'r> {
    /// Split world storage into nonoverlapping leases and the table's entity slice.
    #[inline]
    pub(super) fn new(
        world: &'w mut World,
        index: usize,
        access: &QueryAccess,
        candidates: Option<&'r Rows>,
    ) -> (Self, &'w [Entity]) {
        let table = &mut world.tables.list[index];
        let mut leases = SmallVec::new();
        let values = &mut world.tables.values;
        if access.writes.is_empty() {
            for &id in &access.reads {
                if table.position(id).is_some() {
                    leases.push((id, Some(Lease::Read(values.entry(id)))));
                } else if access.across.contains(&id)
                    && let Some(entry) = values.existing(id)
                {
                    leases.push((id, Some(Lease::Remote(entry))));
                }
            }
        } else if let [id] = access.writes[..]
            && access.reads.len() <= 1
            && access.across.is_empty()
        {
            let read = access
                .reads
                .first()
                .copied()
                .filter(|&r| table.position(r).is_some());
            if let Some(pos) = table.position(id) {
                let write = if let Some(r) = read {
                    let (a, b) = values.pair_mut(id, r);
                    leases.push((r, Some(Lease::Read(b))));
                    a
                } else {
                    values.entry_mut(id)
                };
                table.uniform_spawn = None;
                leases.push((
                    id,
                    Some(Lease::Write(write, &mut table.columns[pos].changes)),
                ));
            } else if let Some(r) = read {
                leases.push((r, Some(Lease::Read(values.entry(r)))));
            }
        } else {
            let mut columns = table
                .shape
                .dense
                .iter()
                .copied()
                .zip(&mut table.columns)
                .peekable();
            for (id, family) in values.iter_mut() {
                if columns.peek().is_none_or(|(key, _)| *key != id) {
                    if access.across.contains(&id) {
                        leases.push((id, Some(Lease::Remote(family))));
                    }
                    continue;
                }
                let (_, col) = columns.next().unwrap();
                if access.writes.contains(&id) {
                    table.uniform_spawn = None;
                    leases.push((id, Some(Lease::Write(family, &mut col.changes))));
                } else if access.reads.contains(&id) {
                    leases.push((id, Some(Lease::Read(family))));
                }
            }
        }
        for (&id, store) in &mut world.auxiliary {
            if access.writes.contains(&id) {
                leases.push((id, Some(Lease::WriteAux(store))));
            } else if access.reads.contains(&id) || access.has.contains(&id) {
                leases.push((id, Some(Lease::ReadAux(store))));
            }
        }
        let rows = table.entities.as_slice();
        (
            Self {
                leases,
                index,
                dense: &table.shape.dense,
                keys: &table.shape.shared,
                shared: &world.shared,
                data: &table.data,
                entities: rows,
                point: None,
                whole_slice: false,
                candidates,
                now: world.tick,
                ids: crate::world::slots::IdView {
                    slots: &world.slots,
                    id: world.id,
                    identities: &world.identities,
                    uids: &world.uids,
                },
            },
            rows,
        )
    }

    /// Bind immutable values; duplicate reads may share their lease.
    #[inline]
    pub(super) fn read<T: Component>(&self, id: usize) -> Read<'w, T> {
        Read(
            match self
                .leases
                .iter()
                .find(|(key, _)| *key == id)
                .and_then(|(_, v)| v.as_ref())
            {
                Some(Lease::Read(v)) => {
                    ReadSource::Dense(&v.typed::<T>().unwrap()[self.index], Some(self.place(id)))
                }
                Some(Lease::Remote(_)) => ReadSource::Missing,
                Some(Lease::ReadAux(store)) => ReadSource::Aux(store),
                None => ReadSource::Missing,
                _ => unreachable!("query validation forbids a read overlapping a write"),
            },
        )
    }

    /// Borrow one target value from an immutable family or sparse membership lease.
    pub(super) fn global<T: Component>(
        &self,
        id: usize,
        e: Entity,
        loc: crate::table::Location,
    ) -> Option<&'w T> {
        match self.leases.iter().find(|(key, _)| *key == id)?.1.as_ref()? {
            Lease::Read(f) | Lease::Remote(f) => f
                .typed::<T>()?
                .get(loc.table as usize)?
                .get(loc.row as usize),
            Lease::ReadAux(s) => s.get(e),
            _ => unreachable!("traversal expected a shared lease"),
        }
    }

    /// All physical owners in a standalone table binding.
    pub(super) fn owners(&self) -> &'w [Entity] {
        self.entities
    }

    /// Table position of a whole column of descriptor `id` in the bound table.
    fn place(&self, id: usize) -> Place {
        Place::new(self.ids.id, id, self.index, 0)
    }

    /// Take unique ownership of a validated mutable component lease.
    #[inline]
    pub(super) fn write<T: Component>(&mut self, id: usize) -> Write<'w, T> {
        let lease = self
            .leases
            .iter_mut()
            .find(|(key, _)| *key == id)
            .and_then(|(_, v)| v.take());
        Write(match lease {
            Some(Lease::Write(v, changes)) => {
                let place = self.place(id);
                changes.latest = self.now;
                let values = &mut v.typed_mut::<T>()[self.index];
                if self.whole_slice {
                    return Write(WriteSource::Column(values, changes, self.now, place));
                }
                WriteSource::Dense(
                    values,
                    changes.written.rows_mut(self.entities.len()),
                    self.now,
                    Some(place),
                )
            }
            Some(Lease::WriteAux(store))
                if let Some(rows) = self.candidates
                    && T::STORAGE == crate::Storage::Sparse =>
            {
                // Scan physical sparse storage only when it costs at most one table scan.
                if matches!(rows, Rows::All)
                    && store
                        .sparse_slots()
                        .is_some_and(|slots| slots.len() <= self.entities.len())
                {
                    let index = self.index;
                    let slots = self.ids.slots;
                    let entries = store.sparse_table(self.entities.len(), self.now, |slot| {
                        let at = slots.get(slot)?.location;
                        (at.table as usize == index).then_some(at.row as usize)
                    });
                    return Write(WriteSource::Indexed(entries, self.now));
                }
                let slots = match rows {
                    Rows::All => {
                        store.sparse_writes(self.entities, 0..self.entities.len(), self.now)
                    }
                    Rows::Some(rows) => {
                        store.sparse_writes(self.entities, rows.iter().copied(), self.now)
                    }
                };
                WriteSource::Sparse(slots, self.now)
            }
            Some(Lease::WriteAux(store)) => WriteSource::Aux(store, self.now),
            _ => unreachable!("required write bound on a matching table"),
        })
    }

    /// Bind presence separately from values so Has can accompany a mutable term.
    pub(super) fn presence(&self, id: usize) -> Presence<'w> {
        let lease = self.leases.iter().find(|(key, _)| *key == id);
        match lease {
            Some((_, Some(Lease::ReadAux(store)))) => Presence(Some(store.membership()), false),
            Some((_, Some(Lease::Remote(_)))) => Presence(None, false),
            // A write term is required. Rows missing its value never reach the callback.
            // The lease may already have been taken by an earlier term in this tuple.
            Some(_) => Presence(None, true),
            None => Presence(None, self.dense.binary_search(&id).is_ok()),
        }
    }

    /// Resolve the value interned for one grouping component.
    pub(super) fn shared<T: Clone + Hash + Eq + Send + Sync + 'static>(
        &self,
        id: usize,
    ) -> Option<&'w Shared<T>> {
        shared_value(self.shared, self.keys, id)
    }

    /// Resolve an aggregate for the current table.
    pub(super) fn data<T: Clone + Send + Sync + 'static>(
        &self,
        _: usize,
    ) -> Option<&'w TableData<T>> {
        table_value(self.data)
    }
}

/// Resolve an interned shared key in a pinned table signature.
pub(super) fn shared_value<'w, T: Clone + Eq + Hash + Send + Sync + 'static>(
    shared: &'w HashMap<usize, Box<dyn Interned>>,
    keys: &[(usize, usize)],
    id: usize,
) -> Option<&'w Shared<T>> {
    let pos = keys.binary_search_by_key(&id, |&(key, _)| key).ok()?;
    let store = shared.get(&id)?;
    Some(
        (store.as_ref() as &dyn Any)
            .downcast_ref::<Pool<T>>()?
            .get(keys[pos].1),
    )
}

/// Resolve a table-local aggregate while structural changes are deferred.
pub(super) fn table_value<T: Clone + Send + Sync + 'static>(
    data: &HashMap<TypeId, Box<dyn Data>>,
) -> Option<&TableData<T>> {
    (data.get(&TypeId::of::<T>())?.as_ref() as &dyn Any).downcast_ref()
}

/// Bound read source for a single component type.
pub struct Read<'w, T>(pub(super) ReadSource<'w, T>);

/// Concrete immutable storage borrow.
pub(super) enum ReadSource<'w, T> {
    /// Contiguous values and their table position. Auxiliary storage has no table position.
    Dense(&'w [T], Option<Place>),
    /// Independent component storage.
    Aux(&'w Auxiliary),
    /// Individual auxiliary reads admitted by the schedule for these rows.
    Selected(Vec<Option<&'w T>>),
    /// Optional type missing from this table.
    Missing,
}

/// Bound write source, including exclusive change metadata.
pub struct Write<'w, T>(pub(super) WriteSource<'w, T>);

/// Concrete mutable storage borrow.
pub(super) enum WriteSource<'w, T> {
    /// One distinct value and stamp for each logical element of a gathered view.
    Selected(Vec<(&'w mut T, &'w mut Tick)>, Tick),
    /// Every table row has an index, including rows with no sparse member.
    Indexed(Vec<Option<(&'w mut T, &'w mut Tick)>>, Tick),
    /// Sparse data lent in table row order for safe, disjoint worker chunks.
    Sparse(Vec<(usize, &'w mut T, &'w mut Tick)>, Tick),
    /// Aligned row and stamp slices and their table position, absent for auxiliary storage.
    Dense(&'w mut [T], &'w mut [Tick], Tick, Option<Place>),
    /// Exclusive standalone column whose uniform stamp can be updated in one operation.
    Column(&'w mut [T], &'w mut Changes, Tick, Place),
    /// An independent store capable of yielding one exclusive row at a time.
    Aux(&'w mut Auxiliary, Tick),
}

/// Table membership or an immutable auxiliary store for per-entity lookups.
#[derive(Clone, Copy)]
pub struct Presence<'w>(pub(super) Option<Membership<'w>>, pub(super) bool);

impl Presence<'_> {
    /// Check membership at the supplied entity, including sparse and toggle policies.
    pub(super) fn at(self, entity: Entity) -> bool {
        self.0
            .map_or(self.1, |store| store.positions(entity).is_some())
    }

    /// Return a table-wide answer when this term does not need a per-entity lookup.
    pub(super) fn uniform(self) -> Option<bool> {
        self.0.is_none().then_some(self.1)
    }
}
