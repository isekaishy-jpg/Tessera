//! Preflight and publication of entity transfers between two live worlds.

use super::World;
use super::persist::scene::DeferredEdge;
use super::relation::GraphMove;
use crate::column::Owned;
use crate::reflect::{self, ConvertPlan, Record};
use crate::shared::PreparedKeys;
use crate::table::{Location, Shape};
use crate::{Entity, Partition, Shared, StorageError, WorldId};
use rustc_hash::{FxHashMap, FxHashSet};
use staging::Staged;
use std::collections::BTreeSet;
use std::collections::hash_map::Entry;
use std::sync::Arc;

#[cfg(test)]
#[path = "../../tests/boundaries/transfer_cache.rs"]
mod tests;

mod staging;

/// Row layout prepared before either world relinquishes ownership.
pub(super) struct TransferTable {
    /// Destination table ID.
    pub(super) table: u32,
    /// Destination column positions in source column order.
    pub(super) columns: Vec<usize>,
}

/// Prepared source-to-destination schema for a validated set of entities.
pub(super) struct TransferPlan {
    /// Dense layouts indexed by source table ID.
    pub(super) tables: FxHashMap<u32, TransferTable>,
    /// Source and destination registry indices for participating auxiliary stores.
    pub(super) auxiliary: Vec<(usize, usize)>,
    /// Conversions of runtime records the destination declares with another layout, by source
    /// registry index.
    pub(super) convert: FxHashMap<usize, Arc<ConvertPlan>>,
}

impl TransferPlan {
    /// Convert one moved value of source descriptor `id`, a record whose destination declares
    /// another layout; any other value passes unchanged.
    pub(super) fn converted(&self, id: usize, value: Owned) -> Owned {
        match self.convert.get(&id) {
            Some(plan) => {
                let record = value.downcast::<Record>().expect("a runtime record");
                Box::new(plan.apply(record.view()))
            }
            None => value,
        }
    }
}

/// A single source table may reuse its validated destination layout across scalar calls.
pub(super) struct CachedTransfer {
    /// Source table index, invalidated when the source compacts.
    source: u32,
    /// Destination world and compaction revision qualifying the target table index.
    target: (WorldId, u64),
    /// Stable column correspondence.
    layout: TransferTable,
}

impl World {
    /// Move live entities to another world. UIDs and input order are preserved.
    /// Local references among moved components are remapped. Other handles retain their origin.
    /// Movement runs no logical removal hooks. Destination change tracking observes new additions.
    /// Invalid inputs, conflicting runtime schemas and failed or unwinding remappers leave both
    /// worlds unchanged. Remappers run on private copies before any row moves.
    pub fn move_to(
        &mut self,
        dest: &mut Self,
        entities: &[Entity],
    ) -> Result<Vec<Entity>, StorageError> {
        if entities.is_empty() {
            return Ok(Vec::new());
        }
        if let [entity] = *entities
            && self.graph.is_empty()
            && self.names.is_empty()
            && self.external.uids.is_empty()
            && let Some(cache) = self.single_transfer.take()
        {
            let from = self
                .live(entity)
                .ok_or(StorageError::MissingEntity(entity))?
                .location;
            let reuse = cache.source == from.table
                && cache.target == (dest.id, dest.table_revision)
                && self.reflection.shared.is_empty()
                && dest.reflection.shared.is_empty()
                && self.auxiliary.values().all(|s| s.row(entity).is_none());
            if reuse {
                let uid = self.uids[entity.index() as usize].unwrap();
                if dest.resolve(uid).is_some() {
                    self.single_transfer = Some(cache);
                    return Err(StorageError::DuplicateUid(uid));
                }
                self.touch(entity);
                let id = dest.id;
                let new = dest
                    .pool
                    .exclusive()
                    .take(id)
                    .expect("exhausted entity slots");
                self.move_dense_row(dest, from, &cache.layout, None);
                self.retire(entity);
                self.release_entity(entity);
                dest.activate_uid(new, cache.layout.table, uid);
                self.single_transfer = Some(cache);
                return Ok(vec![new]);
            }
        }
        let graph_move = GraphMove::prepare(self, dest, entities)?;
        let mut tickets = dest.pool.reserve_many(dest.id, entities.len());
        let handles: FxHashMap<_, _> = entities
            .iter()
            .copied()
            .zip(tickets.entities().iter().copied())
            .collect();
        let map = |e| handles.get(&e).copied().unwrap_or(e);
        let (mut plan, mut staged) = self.prepare_transfer(dest, entities, &map, &graph_move)?;
        if !self.external.uids.is_empty() {
            for (&token, &uid) in &self.external.uids {
                dest.external.bind(token, uid);
            }
            for &e in entities {
                if let Some(edges) = self.external.edges.remove(&e) {
                    for edge in edges {
                        dest.external.defer(DeferredEdge {
                            source: handles[&e],
                            ..edge
                        });
                    }
                }
            }
        }
        let mut moved = Vec::with_capacity(entities.len());
        for (input, &entity) in entities.iter().enumerate() {
            let live = self.live(entity).unwrap();
            let at = live.location;
            let layout = &plan.tables[&at.table];
            let new = tickets.entities()[input];
            staged.swap_in(self, input, entity, at);
            self.move_dense_row(dest, at, layout, Some(&plan));
            for &(id, key) in &plan.auxiliary {
                let target = dest.auxiliary.get_mut(&key).unwrap();
                let convert = |value| plan.converted(id, value);
                self.auxiliary.get_mut(&id).unwrap().transfer(
                    entity,
                    target,
                    new,
                    dest.change_tick,
                    plan.convert.contains_key(&id).then_some(&convert),
                );
            }
            let uid = self.retire(entity);
            self.release_entity(entity);
            dest.activate_uid(new, layout.table, uid);
            tickets.commit();
            moved.push(new);
        }
        if entities.len() == 1 && plan.auxiliary.is_empty() {
            let (source, layout) = plan.tables.drain().next().unwrap();
            let dest_shape = &dest.tables.list[layout.table as usize].shape;
            if dest_shape
                .dense
                .iter()
                .all(|k| !dest.remappers.contains_key(k))
                && self.tables.list[source as usize]
                    .shape
                    .dense
                    .iter()
                    .all(|k| {
                        !self.remappers.contains_key(k)
                            && self.registry.entry(*k).rust_type().is_some()
                    })
            {
                self.single_transfer = Some(CachedTransfer {
                    source,
                    target: (dest.id, dest.table_revision),
                    layout,
                });
            }
        }
        graph_move.publish(self, dest, &handles);
        // The displaced originals drop only once both worlds are published.
        drop(staged);
        Ok(moved)
    }

    /// Validate the entire input, stage every remap and prepare component, table and shared-key
    /// correspondence. Every fallible step runs before either world changes.
    fn prepare_transfer(
        &mut self,
        dest: &mut Self,
        entities: &[Entity],
        map: &dyn Fn(Entity) -> Entity,
        graph: &GraphMove,
    ) -> Result<(TransferPlan, Staged), StorageError> {
        let mut seen = FxHashSet::with_capacity_and_hasher(entities.len(), Default::default());
        let mut tables = BTreeSet::new();
        for &entity in entities {
            let live = self
                .live(entity)
                .ok_or(StorageError::MissingEntity(entity))?;
            if !seen.insert(entity) {
                return Err(StorageError::DuplicateEntity(entity));
            }
            let uid = self.uids[entity.index() as usize].unwrap();
            if dest.resolve(uid).is_some() {
                return Err(StorageError::DuplicateUid(uid));
            }
            tables.insert(live.location.table);
        }
        let aux: Vec<_> = self
            .auxiliary
            .iter()
            .filter(|(_, s)| entities.iter().any(|&e| s.row(e).is_some()))
            .map(|(&id, _)| id)
            .collect();
        let keys = self
            .prepare_shared_keys(dest, &tables, map)
            .map_err(StorageError::Reflection)?;
        let staged = self
            .stage_remaps(dest, entities, map)
            .map_err(StorageError::Reflection)?;
        let touches = self.prepare_touches(graph.edit_owners(entities));
        let layouts = self.transfer_layouts(dest, tables, aux, entities, None, keys)?;
        self.commit_touches(touches);
        Ok((layouts, staged))
    }

    /// Stage each distinct key before the destination creates tables or runs application code.
    pub(super) fn prepare_shared_keys(
        &self,
        dest: &Self,
        tables: &BTreeSet<u32>,
        map: &dyn Fn(Entity) -> Entity,
    ) -> reflect::Result<PreparedKeys> {
        let mut values = PreparedKeys::default();
        for &table in tables {
            for &(id, key) in &self.tables.list[table as usize].shape.shared {
                if let Entry::Vacant(slot) = values.entry((id, key)) {
                    let other = dest
                        .registry
                        .matching(self.registry.entry(id))
                        .and_then(|other| dest.shared.get(&(other.index as usize)));
                    slot.insert(self.shared[&id].prepare_key(key, other.map(Box::as_ref), map)?);
                }
            }
        }
        Ok(values)
    }

    /// Rebind storage descriptors and shared keys once per participating archetype.
    pub(super) fn transfer_layouts(
        &self,
        dest: &mut Self,
        tables: BTreeSet<u32>,
        aux: Vec<usize>,
        entities: &[Entity],
        partition: Option<Partition>,
        mut prepared: PreparedKeys,
    ) -> Result<TransferPlan, StorageError> {
        let mut needed = BTreeSet::new();
        for &table in &tables {
            let shape = &self.tables.list[table as usize].shape;
            needed.extend(shape.dense.iter().copied());
            needed.extend(shape.shared.iter().map(|&(id, _)| id));
        }
        needed.extend(&aux);
        let mut convert = FxHashMap::default();
        for &id in &needed {
            let plan = self
                .check_transfer_schema(dest, id, entities)
                .map_err(StorageError::Reflection)?;
            if let Some(plan) = plan {
                convert.insert(id, plan);
            }
        }
        let mut mapping = FxHashMap::default();
        for id in needed {
            let key = dest.registry.import(self.registry.entry(id));
            self.copy_transfer_schema(dest, id, key);
            mapping.insert(id, key);
            if let Some(make) = self.tables.constructor(id) {
                dest.tables.register(key, make);
            }
            if let Some(remap) = self.remappers.get(&id) {
                dest.remappers.insert(key, remap.clone());
            }
        }
        for &id in &aux {
            let src = &self.auxiliary[&id];
            let dst = dest
                .auxiliary
                .entry(mapping[&id])
                .or_insert_with(|| src.empty());
            src.prepare_transfer(dst);
        }
        let section = partition.map(|p| dest.intern_shared(Shared(p)));
        let mut keys = FxHashMap::default();
        let tables: FxHashMap<_, _> = tables
            .into_iter()
            .map(|table| {
                let src = &self.tables.list[table as usize].shape;
                let mut shape = Shape::default();
                shape.dense.extend(src.dense.iter().map(|id| mapping[id]));
                shape.dense.sort_unstable();
                for &(id, key) in &src.shared {
                    let interner = &self.shared[&id];
                    let dst_id = mapping[&id];
                    let dst = dest
                        .shared
                        .entry(dst_id)
                        .or_insert_with(|| interner.empty());
                    let imported = keys
                        .entry((id, key))
                        .or_insert_with(|| prepared.remove(&(id, key)).unwrap()(dst.as_mut()));
                    shape.shared.push((dst_id, *imported));
                }
                if let Some((id, key)) = section {
                    shape.shared.retain(|&(other, _)| other != id);
                    shape.shared.push((id, key));
                }
                shape.shared.sort_unstable();
                let target = dest.tables.resolve(shape, dest.change_tick);
                let dst = &dest.tables.list[target as usize];
                let columns = src
                    .dense
                    .iter()
                    .map(|id| dst.position(mapping[id]).unwrap())
                    .collect();
                (
                    table,
                    TransferTable {
                        table: target,
                        columns,
                    },
                )
            })
            .collect();
        let auxiliary = aux.into_iter().map(|id| (id, mapping[&id])).collect();
        Ok(TransferPlan {
            tables,
            auxiliary,
            convert,
        })
    }

    /// Move all dense values and repair the source hole before publishing destination ownership.
    /// A record the destination declares with another layout converts on the way.
    fn move_dense_row(
        &mut self,
        dest: &mut Self,
        at: Location,
        layout: &TransferTable,
        plan: Option<&TransferPlan>,
    ) {
        let src = &mut self.tables.list[at.table as usize];
        let dst = &mut dest.tables.list[layout.table as usize];
        dst.uniform_spawn = None;
        let len = dst.entities.len();
        for ((&id, column), &pos) in src
            .shape
            .dense
            .iter()
            .zip(&mut src.columns)
            .zip(&layout.columns)
        {
            let target = dest
                .tables
                .values
                .get_mut(dst.shape.dense[pos])
                .column_mut(layout.table as usize);
            let source = self.tables.values.get_mut(id).column_mut(at.table as usize);
            match plan.filter(|p| p.convert.contains_key(&id)) {
                Some(plan) => {
                    let value = source.take(at.row as usize);
                    target.push_owned(plan.converted(id, value));
                }
                None => source.transfer(at.row as usize, target),
            }
            column.changes.take(at.row as usize);
            dst.columns[pos].changes.push(
                len,
                dest.change_tick,
                dest.change_tick,
                dest.change_tick,
            );
        }
        let swapped = src.remove_owner(at.row as usize);
        self.tables.counters.moves += 1;
        self.repair(swapped, at);
    }
}
