//! World operations on shared grouping and table-local aggregates.

use super::World;
use crate::shared::Pool;
use crate::{Entity, Shared, StorageError, TableData};
use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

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
        let mut shape = self.tables.list[from.table as usize].shape.clone();
        match shape.shared.binary_search_by_key(&id, |&(c, _)| c) {
            Ok(pos) if shape.shared[pos].1 == key => return Ok(()),
            Ok(pos) => shape.shared[pos].1 = key,
            Err(pos) => shape.shared.insert(pos, (id, key)),
        }
        let to = self.tables.resolve(shape, self.tick);
        let (at, swapped, _) = self.tables.migrate(entity, from, to, self.tick);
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
        let Some(id) = self
            .registry
            .find::<Shared<T>>()
            .map(|id| id.index as usize)
        else {
            return 0;
        };
        let Some(pool) = self.shared.get(&id) else {
            return 0;
        };
        let pool = (pool.as_ref() as &dyn Any)
            .downcast_ref::<Pool<T>>()
            .unwrap();
        let Some(key) = pool.find(value) else {
            return 0;
        };
        let mut count = 0;
        let plain_world = self.hooks.is_empty()
            && self.names.is_empty()
            && self.graph.is_empty()
            && self.observers.is_empty()
            && self.removed.is_empty()
            && self.auxiliary.values().all(|s| !s.occupied());
        let matching = self.tables.sharing(id, key).to_vec();
        if !self.graph.is_empty() {
            // Removing edges can migrate sources to new tables in this same partition.
            let selected: Vec<_> = matching
                .iter()
                .flat_map(|&index| self.tables.list[index as usize].entities.iter().copied())
                .collect();
            for &e in &selected {
                self.despawn_inner(e);
            }
            self.flush_observers();
            return selected.len();
        }
        for index in matching {
            let index = index as usize;
            if plain_world
                && self.tables.list[index]
                    .shape
                    .dense
                    .iter()
                    .all(|&id| !self.tables.values.get(id).column(index).needs_drop())
            {
                let table = &mut self.tables.list[index];
                table.uniform_spawn = None;
                for (&id, c) in table.shape.dense.iter().zip(&mut table.columns) {
                    self.tables
                        .values
                        .get_mut(id)
                        .column_mut(index)
                        .clear_rows();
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
                for e in table.entities.drain(..) {
                    self.slots.remove(e.index);
                    let uid = self.uids[e.index as usize].take().unwrap();
                    self.identities.remove(uid);
                    pool.recycle(e);
                }
                continue;
            }
            while let Some(&entity) = self.tables.list[index].entities.last() {
                self.despawn_inner(entity);
                count += 1;
            }
        }
        self.flush_observers();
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
        let empty = HashSet::new();
        for (&id, pool) in &mut self.shared {
            pool.retain_keys(keys.get(&id).unwrap_or(&empty));
        }
        drop(retired);
    }
}
