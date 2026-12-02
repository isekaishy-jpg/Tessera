//! World operations on shared grouping and table-local aggregates.

use super::{On, World};
use crate::shared::Pool;
use crate::{Entity, Shared, StorageError, TableData};
use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

#[cfg(test)]
#[path = "../../tests/boundaries/unload.rs"]
mod tests;

/// Selected tables of one zone unload, proven free of per-row obligations. Only
/// `prove_unload` builds one, and `despawn_shared` consumes it in the same call.
struct Unload {
    /// Tables keyed by the unloaded shared value.
    tables: Vec<u32>,
}

impl World {
    /// Group an entity by the given shared value, preserving its dense and auxiliary data.
    pub fn set_shared<T: Clone + Eq + Hash + Send + Sync + 'static>(
        &mut self,
        entity: Entity,
        value: Shared<T>,
    ) -> Result<(), StorageError> {
        let from = self
            .live(entity)
            .ok_or(StorageError::MissingEntity(entity))?
            .location;
        let (id, key) = self.intern_shared(value);
        let to = self.tables.keyed(from.table, id, key, self.tick);
        if to == from.table {
            return Ok(());
        }
        self.touch(entity);
        let (at, swapped) = self.tables.migrate(entity, from, to, self.tick);
        self.repair(swapped, from);
        self.repair(Some(entity), at);
        Ok(())
    }

    /// Resolve a value during structural operations so no unpinned key escapes a world borrow.
    pub(super) fn intern_shared<T: Clone + Eq + Hash + Send + Sync + 'static>(
        &mut self,
        value: Shared<T>,
    ) -> (usize, usize) {
        let id = self.register::<Shared<T>>().index as usize;
        let store = self
            .shared
            .entry(id)
            .or_insert_with(|| Box::new(Pool::<T>::new()));
        let key = (store.as_mut() as &mut dyn Any)
            .downcast_mut::<Pool<T>>()
            .unwrap()
            .intern(value);
        (id, key)
    }

    /// Find the shared component on a live entity.
    pub fn shared<T: Clone + Eq + Hash + Send + Sync + 'static>(
        &self,
        entity: Entity,
    ) -> Option<&Shared<T>> {
        let at = self.live(entity)?.location;
        let id = self.registry.find::<Shared<T>>()?.index as usize;
        let keys = &self.tables.list[at.table as usize].shape.shared;
        let pos = keys.binary_search_by_key(&id, |&(c, _)| c).ok()?;
        let pool = (self.shared.get(&id)?.as_ref() as &dyn Any).downcast_ref::<Pool<T>>()?;
        Some(pool.get(keys[pos].1))
    }

    /// Visit each matching nonempty table once with its shared value and rows.
    pub fn each_with_shared<T: Clone + Eq + Hash + Send + Sync + 'static>(
        &self,
        mut visit: impl FnMut(&Shared<T>, &[Entity]),
    ) {
        let Some(id) = self
            .registry
            .find::<Shared<T>>()
            .map(|id| id.index as usize)
        else {
            return;
        };
        let Some(pool) = self.shared.get(&id) else {
            return;
        };
        let pool = (pool.as_ref() as &dyn Any)
            .downcast_ref::<Pool<T>>()
            .unwrap();
        for table in &self.tables.list {
            if table.entities.is_empty() {
                continue;
            }
            if let Ok(pos) = table.shape.shared.binary_search_by_key(&id, |&(c, _)| c) {
                visit(pool.get(table.shape.shared[pos].1), &table.entities);
            }
        }
    }

    /// Destroy all entities in tables keyed by this value and return the number destroyed.
    pub fn despawn_shared<T: Clone + Eq + Hash + Send + Sync + 'static>(
        &mut self,
        value: &Shared<T>,
    ) -> usize {
        let Some((id, key)) = self.shared_key(value) else {
            return 0;
        };
        if let Some(unload) = self.prove_unload(id, key)
            && self.detach_closed_graph(&unload.tables)
        {
            return self.unload(unload);
        }
        let mut batch = Default::default();
        // Removing edges can migrate sources to new tables in this same partition.
        let selected: Vec<_> = self
            .tables
            .sharing(id, key)
            .iter()
            .flat_map(|&index| self.tables.list[index as usize].entities.iter().copied())
            .collect();
        self.retire_selected(selected.iter().copied())
            .publish(self, &mut batch);
        self.dispatch(batch);
        selected.len()
    }

    /// Find the descriptor and interned key of a shared value without interning it.
    fn shared_key<T: Clone + Eq + Hash + Send + Sync + 'static>(
        &self,
        value: &Shared<T>,
    ) -> Option<(usize, usize)> {
        let id = self.registry.find::<Shared<T>>()?.index as usize;
        let pool = (self.shared.get(&id)?.as_ref() as &dyn Any)
            .downcast_ref::<Pool<T>>()
            .unwrap();
        Some((id, pool.find(value)?))
    }

    /// Prove that the rows keyed by this value can retire in bulk: no edit is open, no row has
    /// an undo pin, name, external edge or auxiliary membership, and no dense column has a
    /// removal hook, log or observer. Changes nothing.
    fn prove_unload(&self, id: usize, key: usize) -> Option<Unload> {
        if self.editing() {
            return None;
        }
        let tables = self.tables.sharing(id, key).to_vec();
        let mut selected = vec![false; self.tables.list.len()];
        let mut rows = 0;
        for &index in &tables {
            let table = &self.tables.list[index as usize];
            selected[index as usize] = true;
            rows += table.entities.len();
            if !table.entities.is_empty()
                && table.shape.dense.iter().any(|&c| {
                    self.hooks.contains_key(&c)
                        || self.removed.contains_key(&c)
                        || self.observers.subscribed(c, On::Remove)
                })
            {
                return None;
            }
        }
        let names = self.names.owners().map(|e| e.index);
        let external = self.external.edges.keys().map(|e| e.index);
        if self.reaches(&selected, rows, &tables, names, |e| self.name(e).is_some())
            || self.reaches(&selected, rows, &tables, external, |e| {
                self.external.edges.contains_key(&e)
            })
            || self.pins().is_some_and(|pins| {
                let owners = pins.keys().map(|e| e.index);
                self.reaches(&selected, rows, &tables, owners, |e| pins.contains_key(&e))
            })
        {
            return None;
        }
        for store in self.auxiliary.values().filter(|s| s.occupied()) {
            let reached = match store.sparse_slots() {
                Some(slots) => self.reaches(&selected, rows, &tables, slots.iter().copied(), |e| {
                    store.row(e).is_some()
                }),
                // A toggle store has no member list; its bit vector spans every slot.
                None => tables.iter().any(|&index| {
                    self.tables.list[index as usize]
                        .entities
                        .iter()
                        .any(|&e| store.row(e).is_some())
                }),
            };
            if reached {
                return None;
            }
        }
        Some(Unload { tables })
    }

    /// Whether any owner of a per-row feature is a selected row. Walks whichever is shorter:
    /// the owners by slot, or the selected rows testing `holds`.
    fn reaches(
        &self,
        selected: &[bool],
        rows: usize,
        tables: &[u32],
        mut owners: impl ExactSizeIterator<Item = u32>,
        holds: impl Fn(Entity) -> bool,
    ) -> bool {
        if owners.len() <= rows {
            return owners.any(|slot| {
                self.slots
                    .get(slot)
                    .is_some_and(|live| selected[live.location.table as usize])
            });
        }
        tables.iter().any(|&index| {
            self.tables.list[index as usize]
                .entities
                .iter()
                .any(|&e| holds(e))
        })
    }

    /// Clear the proven tables in bulk and return the number of rows destroyed.
    fn unload(&mut self, unload: Unload) -> usize {
        let mut count = 0;
        let mut retired = Vec::new();
        for index in unload.tables {
            let index = index as usize;
            let table = &mut self.tables.list[index];
            table.rows_changed();
            table.uniform_spawn = None;
            for (&id, c) in table.shape.dense.iter().zip(&mut table.columns) {
                let values = self.tables.values.get_mut(id).column_mut(index);
                if values.needs_drop() {
                    retired.push(values.detach_all());
                } else {
                    values.clear_rows();
                }
                let observed = c.changes.added.is_some();
                c.changes = Default::default();
                if observed {
                    c.changes.observe_adds(self.tick);
                }
            }
            let pool = self.pool.exclusive();
            pool.reserve_free(table.entities.len());
            count += table.entities.len();
            self.tables.counters.despawns += table.entities.len() as u64;
            let uids = table.entities.drain(..).map(|e| {
                self.slots.remove(e.index);
                pool.recycle(e);
                self.uids[e.index as usize].take().unwrap()
            });
            self.identities.remove_batch(uids);
        }
        drop(retired);
        count
    }

    /// Assign an aggregate to the table currently containing this entity.
    pub fn set_table_data<T: Clone + Send + Sync + 'static>(
        &mut self,
        entity: Entity,
        data: TableData<T>,
    ) -> Result<(), StorageError> {
        let at = self
            .live(entity)
            .ok_or(StorageError::MissingEntity(entity))?
            .location;
        self.tables.list[at.table as usize]
            .data
            .insert(TypeId::of::<T>(), Box::new(data));
        Ok(())
    }

    /// Read an aggregate on the entity's current table.
    pub fn table_data<T: Clone + Send + Sync + 'static>(
        &self,
        entity: Entity,
    ) -> Option<&TableData<T>> {
        let at = self.live(entity)?.location;
        let data = self.tables.list[at.table as usize]
            .data
            .get(&TypeId::of::<T>())?;
        (data.as_ref() as &dyn Any).downcast_ref()
    }

    /// Retire unused archetypes and keys after rebuilding the slot indices.
    pub(super) fn compact_tables(&mut self) {
        self.graph.compact();
        self.prefabs.clear();
        self.table_revision = self
            .table_revision
            .checked_add(1)
            .expect("table revision exhausted");
        self.single_transfer = None;
        self.plans.clear();
        self.last_plan = None;
        let retired = self.tables.compact();
        let mut keys = HashMap::<usize, HashSet<usize>>::new();
        for (table, t) in self.tables.list.iter().enumerate() {
            for (row, &e) in t.entities.iter().enumerate() {
                self.slots.set(
                    e,
                    crate::table::Location {
                        table: table as u32,
                        row: row as u32,
                    },
                );
            }
            for &(id, key) in &t.shape.shared {
                keys.entry(id).or_default().insert(key);
            }
        }
        if let Some(journal) = &self.journal {
            journal.keep_keys(&mut keys);
        }
        let empty = HashSet::new();
        for (&id, pool) in &mut self.shared {
            pool.retain_keys(keys.get(&id).unwrap_or(&empty));
        }
        drop(retired);
    }
}
