//! Cancelable preparation and exclusive, whole-column publication of an independently built world.

use super::World;
use super::snapshot::Remapper;
use crate::entity::Reservations;
use crate::reflect::{ReflectError, Result, error};
use crate::shared::PreparedKeys;
use crate::{Entity, Partition, Uid, WorldId};
use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::collections::BTreeSet;

mod publish;

/// Map source slot and generation together; a recycled slot never rebinds a stale reference.
struct Translation {
    /// Local source namespace.
    source: WorldId,
    /// Source generation and final destination handle at each occupied source slot.
    slots: Vec<Option<(u32, Entity)>>,
    /// High-index outliers use space proportional to the number of live incoming rows.
    outliers: FxHashMap<Entity, Entity>,
    /// Formerly external tokens whose targets arrived in a later file in the same worker.
    arrived: FxHashMap<Entity, Entity>,
    /// External target identities already used while preparing private data.
    pinned: RefCell<FxHashMap<Entity, (Uid, Entity)>>,
}

impl Translation {
    /// Resolve a live local row or an external target, recording dependencies for final validation.
    fn resolve(
        &self,
        e: Entity,
        dest: &World,
        external: &FxHashMap<Entity, Uid>,
    ) -> Result<Entity> {
        if e.world() == self.source {
            return self.local(e).ok_or_else(|| error("stale scene reference"));
        }
        if let Some(&old) = self.arrived.get(&e) {
            return self
                .local(old)
                .ok_or_else(|| error("missing local endpoint"));
        }
        if let Some((_, target)) = self.pinned.borrow().get(&e) {
            return Ok(*target);
        }
        let uid = external
            .get(&e)
            .copied()
            .or_else(|| dest.uid(e))
            .ok_or_else(|| error("unknown external reference"))?;
        let target = dest
            .resolve(uid)
            .ok_or_else(|| error(format!("missing external UID {}", uid.get())))?;
        self.pinned.borrow_mut().insert(e, (uid, target));
        Ok(target)
    }

    /// Return the final handle only for the captured incarnation.
    #[inline]
    fn local(&self, e: Entity) -> Option<Entity> {
        match self.slots.get(e.index() as usize) {
            Some(slot) => slot
                .as_ref()
                .and_then(|&(generation, new)| (generation == e.generation()).then_some(new)),
            None => self.outliers.get(&e).copied(),
        }
    }

    /// All nonlocal values were pinned during validation.
    fn checked(&self, e: Entity) -> Entity {
        if e.world() == self.source {
            self.local(e).expect("validated local reference")
        } else if let Some(&old) = self.arrived.get(&e) {
            self.local(old).expect("validated local endpoint")
        } else {
            self.pinned.borrow()[&e].1
        }
    }
}

/// Preparation first reserves final handles, then remaps private data by row ranges.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Allocate and index a destination handle for each source row.
    Reserve,
    /// Translate private data using the complete identity directory.
    Remap,
    /// No more row preparation remains.
    Ready,
}

/// A private world transfer. Dropping it cancels every outstanding reservation.
#[must_use = "finish the merge to publish its rows, or drop it to cancel"]
pub struct Merge {
    /// Own all application values while they are prepared.
    source: World,
    /// Only this live world can publish the reservations.
    destination: WorldId,
    /// Detect destination descriptor/compaction changes during multi-frame work.
    revision: u64,
    /// Optional section assignment added to the source's table keys.
    partition: Option<Partition>,
    /// Destination-qualified handles and final external validation.
    translation: Translation,
    /// Live source handles in source table and row order.
    owners: Vec<Entity>,
    /// Exclusive rights to the final destination slots in the same order.
    tickets: Reservations,
    /// Per-source descriptor, including remappers registered only by the destination.
    remappers: FxHashMap<usize, Remapper>,
    /// Next source table and first unprocessed row.
    table: usize,
    /// Row inside the current table.
    row: usize,
    /// Current preparation pass.
    phase: Phase,
    /// An application remapper that fails or unwinds invalidates the private data.
    failed: bool,
}

impl World {
    /// Begin preparing a private world transfer. A section assignment preserves other shared keys.
    pub fn prepare_merge(&self, source: World, partition: Option<Partition>) -> Merge {
        let n = source.len();
        let mut remappers: FxHashMap<_, _> = source
            .remappers
            .iter()
            .map(|(&id, f)| (id, f.clone()))
            .collect();
        for (&index, remap) in &self.remappers {
            if let Some(id) = source.registry.matching(self.registry.entry(index)) {
                remappers
                    .entry(id.index as usize)
                    .or_insert_with(|| remap.clone());
            }
        }
        Merge {
            translation: Translation {
                source: source.id,
                slots: vec![None; source.uids.len().min(n.saturating_mul(2))],
                outliers: FxHashMap::default(),
                arrived: source
                    .external
                    .uids
                    .iter()
                    .filter_map(|(&token, &uid)| Some((token, source.resolve(uid)?)))
                    .collect(),
                pinned: RefCell::default(),
            },
            source,
            destination: self.id,
            revision: self.table_revision,
            partition,
            owners: Vec::with_capacity(n),
            tickets: self.pool.reserve_many(self.id, 0),
            remappers,
            table: 0,
            row: 0,
            phase: Phase::Reserve,
            failed: false,
        }
    }

    /// Consume a side world and publish its rows, retaining UIDs and source shared keys.
    /// Returned handles follow the source's table and row order. Resources stay world-local.
    pub fn merge(&mut self, source: World) -> Result<Vec<Entity>> {
        self.prepare_merge(source, None).run(self)
    }

    /// Publish a side world under one section key in addition to its other shared values.
    pub fn merge_section(&mut self, source: World, section: Partition) -> Result<Vec<Entity>> {
        self.prepare_merge(source, Some(section)).run(self)
    }
}

impl Merge {
    /// Run both preparation passes and publish under one exclusive world borrow.
    fn run(mut self, dest: &mut World) -> Result<Vec<Entity>> {
        while !self.step(dest, usize::MAX)? {}
        self.finish(dest)
    }

    /// Check the operation's origin and registration epoch before acting on destination handles.
    fn check(&self, dest: &World) -> Result<()> {
        if self.failed {
            return Err(error("merge preparation failed"));
        }
        if self.destination != dest.id {
            return Err(error("merge belongs to another world"));
        }
        if self.revision != dest.table_revision {
            return Err(error("destination layout changed during merge"));
        }
        Ok(())
    }

    /// Prepare at most `budget` row visits and report whether the operation is ready to publish.
    /// A visit reserves a handle or translates one row's columns. No live row is added.
    pub fn step(&mut self, dest: &World, mut budget: usize) -> Result<bool> {
        self.check(dest)?;
        if budget == 0 {
            return Err(error("merge step requires a positive row budget"));
        }
        while self.phase != Phase::Ready {
            if self.table == self.source.tables.list.len() {
                self.phase = if self.phase == Phase::Reserve {
                    Phase::Remap
                } else {
                    Phase::Ready
                };
                self.table = 0;
                continue;
            }
            let table = &self.source.tables.list[self.table];
            if self.row == table.entities.len() {
                self.table += 1;
                self.row = 0;
                continue;
            }
            if budget == 0 {
                break;
            }
            let count = (table.entities.len() - self.row).min(budget);
            let end = self.row + count;
            if self.phase == Phase::Reserve {
                let first = self.tickets.entities().len();
                self.tickets.append(dest.pool.reserve_many(dest.id, count));
                let issued = &self.tickets.entities()[first..];
                for (&e, &new) in table.entities[self.row..end].iter().zip(issued) {
                    if let Some(slot) = self.translation.slots.get_mut(e.index() as usize) {
                        *slot = Some((e.generation(), new));
                    } else {
                        self.translation.outliers.insert(e, new);
                    }
                    self.owners.push(e);
                }
            } else {
                self.failed = true;
                self.remap_range(dest, end)?;
                self.failed = false;
            }
            self.row = end;
            budget -= count;
        }
        Ok(self.phase == Phase::Ready)
    }

    /// Apply only typed remappers to this private row range.
    ///
    /// A failed translation makes `map` return the untranslated handle, which can cause a
    /// secondary remapper error. The recorded translation error is reported first.
    fn remap_range(&mut self, dest: &World, end: usize) -> Result<()> {
        let failure: RefCell<Option<ReflectError>> = RefCell::new(None);
        let map = |e| match self
            .translation
            .resolve(e, dest, &self.source.external.uids)
        {
            Ok(target) => target,
            Err(err) => {
                *failure.borrow_mut() = Some(err);
                e
            }
        };
        let settle =
            |result: Result<()>| result.map_err(|err| failure.borrow_mut().take().unwrap_or(err));
        let table = &self.source.tables.list[self.table];
        for id in &table.shape.dense {
            if let Some(remap) = self.remappers.get(id) {
                let column = self
                    .source
                    .tables
                    .values
                    .get_mut(*id)
                    .column_mut(self.table);
                settle(remap(column, self.row..end, &map))?;
            }
        }
        for (id, store) in &mut self.source.auxiliary {
            if let Some(remap) = self.remappers.get(id) {
                for &e in &table.entities[self.row..end] {
                    if let Some(row) = store.value_row(e) {
                        settle(remap(store.values_mut(), row..row + 1, &map))?;
                    }
                }
            }
        }
        failure.into_inner().map_or(Ok(()), Err)
    }

    /// Validate external and shared references, scoped names, UIDs and live destination schemas.
    fn preflight(&self, dest: &World, tables: &BTreeSet<u32>) -> Result<PreparedKeys> {
        for &e in &self.owners {
            let uid = self.source.uids[e.index() as usize].unwrap();
            if dest.resolve(uid).is_some() {
                return Err(error(format!("duplicate destination UID {}", uid.get())));
            }
        }
        let translate = |e| {
            self.translation
                .resolve(e, dest, &self.source.external.uids)
        };
        self.source.check_merge_graph(dest, &translate)?;
        let failure = RefCell::new(None);
        let keys = self
            .source
            .prepare_shared_keys(dest, tables, &|e| match translate(e) {
                Ok(new) => new,
                Err(err) => {
                    *failure.borrow_mut() = Some(err);
                    e
                }
            });
        if let Some(err) = failure.into_inner() {
            return Err(err);
        }
        let keys = keys?;
        for &(uid, target) in self.translation.pinned.borrow().values() {
            if dest.resolve(uid) != Some(target) {
                return Err(error("external target changed during merge"));
            }
        }
        Ok(keys)
    }
}
