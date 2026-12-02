//! Incremental ancestry levels in stable (table, row) order.

use super::{ChildOf, Entity, InstanceOf, Relation, StorageError, World};
use crate::table::{Location, Tables};
use rustc_hash::FxHashSet;
use std::any::TypeId;
use std::collections::BTreeMap;

#[cfg(test)]
#[path = "../../../tests/boundaries/cascade.rs"]
mod tests;

/// Rows one page covers.
const PAGE_ROWS: u32 = 256;

/// Bit words in one page.
const PAGE_WORDS: usize = (PAGE_ROWS / u64::BITS) as usize;

/// Sparse row pages for one depth, in physical order across archetypes.
#[derive(Default)]
pub(super) struct Level {
    /// Keys contain the table and page; each page covers [`PAGE_ROWS`] rows.
    pages: BTreeMap<(u32, u32), [u64; PAGE_WORDS]>,
    /// Population without walking pages.
    len: usize,
}

impl Level {
    /// Toggle one previously absent or present physical row.
    fn mark(&mut self, loc: Location, add: bool) {
        let key = (loc.table, loc.row / PAGE_ROWS);
        let words = self.pages.entry(key).or_default();
        let word = &mut words[(loc.row % PAGE_ROWS / u64::BITS) as usize];
        let bit = 1u64 << (loc.row % u64::BITS);
        debug_assert_eq!(*word & bit == 0, add);
        if add {
            *word |= bit;
            self.len += 1;
        } else {
            *word &= !bit;
            self.len -= 1;
            if words == &[0; PAGE_WORDS] {
                self.pages.remove(&key);
            }
        }
    }

    /// Yield set bits from low to high; no dense result vector is rebuilt on edits.
    pub(super) fn rows(&self) -> impl Iterator<Item = Location> + '_ {
        self.pages.iter().flat_map(|(&(table, page), words)| {
            words.iter().enumerate().flat_map(move |(word, &bits)| {
                let mut pending = bits;
                std::iter::from_fn(move || {
                    if pending == 0 {
                        return None;
                    }
                    let bit = pending.trailing_zeros();
                    pending &= pending - 1;
                    Some(Location {
                        table,
                        row: page * PAGE_ROWS + word as u32 * u64::BITS + bit,
                    })
                })
            })
        })
    }
}

/// A row's last published level and physical location.
#[derive(Clone, Copy)]
pub(super) struct Placement {
    /// Parent-first depth.
    depth: usize,
    /// Current physical row.
    pub(super) loc: Location,
}

/// Borrowed view of a single depth level.
pub struct CascadeLevel<'w> {
    /// Cached row membership.
    level: &'w Level,
    /// Pinned physical row owners.
    tables: &'w Tables,
}

impl CascadeLevel<'_> {
    /// Number of entities at this depth in constant time.
    pub fn len(&self) -> usize {
        self.level.len
    }

    /// Whether the level contains no live entities.
    pub fn is_empty(&self) -> bool {
        self.level.len == 0
    }

    /// Entities in archetype/row order.
    pub fn iter(&self) -> impl Iterator<Item = Entity> + '_ {
        self.level
            .rows()
            .map(|loc| self.tables.list[loc.table as usize].entities[loc.row as usize])
    }
}

/// Borrowed view of every depth, starting at roots.
pub struct CascadeLevels<'w> {
    /// Level memberships.
    levels: &'w [Level],
    /// Pinned physical rows.
    tables: &'w Tables,
}

impl CascadeLevels<'_> {
    /// Iterate levels from roots to deepest descendants.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = CascadeLevel<'_>> {
        self.levels.iter().map(|level| CascadeLevel {
            level,
            tables: self.tables,
        })
    }
}

/// Cached order and pending structural edits for one exclusive relation.
#[derive(Default)]
pub(super) struct Cascade {
    /// Physical membership by depth.
    pub(super) levels: Vec<Level>,
    /// Direct parent coordinates for every reached physical row.
    pub(super) parents: Vec<Vec<Option<Location>>>,
    /// Last known placement of each slot.
    pub(super) slots: Vec<Option<Placement>>,
    /// Slots which moved, appeared, disappeared or changed parent.
    pub(super) dirty: Vec<u32>,
}

impl Cascade {
    /// Publish a slot to its computed depth.
    fn add(&mut self, slot: u32, p: Placement, parent: Option<Location>, mark: bool) {
        let t = p.loc.table as usize;
        let r = p.loc.row as usize;
        if self.parents.len() <= t {
            self.parents.resize_with(t + 1, Vec::new);
        }
        if self.parents[t].len() <= r {
            self.parents[t].resize(r + 1, None);
        }
        self.parents[t][r] = parent;
        if self.levels.len() <= p.depth {
            self.levels.resize_with(p.depth + 1, Level::default);
        }
        if mark {
            self.levels[p.depth].mark(p.loc, true);
        }
        if self.slots.len() <= slot as usize {
            self.slots.resize(slot as usize + 1, None);
        }
        self.slots[slot as usize] = Some(p);
    }

    /// Start from all roots; a cycle leaves a nonempty set with no reachable root.
    fn build<R: Relation>(w: &World, k: usize) -> Result<Self, StorageError> {
        let mut out = Self::default();
        let mut queue = Vec::with_capacity(w.len());
        for table in &w.tables.list {
            queue.extend(
                table
                    .entities
                    .iter()
                    .filter(|&&e| w.target::<R>(e).is_none())
                    .map(|&e| (e, 0, None)),
            );
        }
        let mut cursor = 0;
        while cursor < queue.len() {
            let (entity, depth, parent) = queue[cursor];
            cursor += 1;
            let loc = w.live(entity).unwrap().location;
            out.add(entity.index, Placement { depth, loc }, parent, true);
            queue.extend(
                w.incoming(Some(k), entity)
                    .iter()
                    .map(|child| (child, depth + 1, Some(loc))),
            );
        }
        if cursor != w.len() {
            return Err(StorageError::RelationCycle);
        }
        Ok(out)
    }

    /// Erase all old physical coordinates before inserting final coordinates after row swaps.
    fn update<R: Relation>(&mut self, w: &World, k: usize) -> Result<(), StorageError> {
        if self.dirty.is_empty() {
            return Ok(());
        }
        let mut pending: Vec<_> = self.dirty.drain(..).map(|slot| (slot, None)).collect();
        let mut updates = Vec::with_capacity(pending.len());
        let mut seen = FxHashSet::default();
        while let Some((slot, known)) = pending.pop() {
            if !seen.insert(slot) {
                continue;
            }
            let old = self.slots.get(slot as usize).copied().flatten();
            let Some(live) = w.slots.get(slot) else {
                if let Some(p) = old {
                    self.levels[p.depth].mark(p.loc, false);
                    self.slots[slot as usize] = None;
                }
                continue;
            };
            let entity = Entity {
                world: w.id,
                index: slot,
                generation: live.generation,
            };
            let (depth, parent) = if let Some(pair) = known {
                pair
            } else {
                let parent = w.target::<R>(entity);
                let mut ancestor = parent;
                let mut depth = 0;
                while let Some(e) = ancestor {
                    depth += 1;
                    if depth > w.len() {
                        return Err(StorageError::RelationCycle);
                    }
                    ancestor = w.target::<R>(e);
                }
                (depth, parent.and_then(|p| w.live(p)).map(|p| p.location))
            };
            let loc = live.location;
            let relocated = old.is_none_or(|p| {
                p.depth != depth || p.loc.table != loc.table || p.loc.row != loc.row
            });
            if relocated {
                if let Some(p) = old {
                    self.levels[p.depth].mark(p.loc, false);
                }
                pending.extend(
                    w.incoming(Some(k), entity)
                        .iter()
                        .map(|e| (e.index, Some((depth + 1, Some(loc))))),
                );
            }
            updates.push((slot, Placement { depth, loc }, parent, relocated));
        }
        for (slot, p, parent, relocated) in updates {
            self.add(slot, p, parent, relocated);
        }
        while self.levels.last().is_some_and(|l| l.len == 0) {
            self.levels.pop();
        }
        Ok(())
    }
}

impl World {
    /// Bring a relation's order up to date before borrowing any value families.
    pub(super) fn refresh_order<R: Relation>(&mut self) -> Result<usize, StorageError> {
        if !R::EXCLUSIVE || R::SYMMETRIC {
            return Err(StorageError::ExpectedHierarchy);
        }
        let k = self.relation_kind::<R>();
        let order = if let Some(mut order) = self.graph.kinds[k].order.take() {
            order.update::<R>(self, k)?;
            order
        } else {
            Cascade::build::<R>(self, k)?
        };
        self.graph.kinds[k].order = Some(order);
        self.graph.tracks_orders = true;
        Ok(k)
    }

    /// Iterate every live entity once, in parent-first levels and physical order within a level.
    pub fn cascade_levels<R: Relation>(&mut self) -> Result<CascadeLevels<'_>, StorageError> {
        let k = self.refresh_order::<R>()?;
        Ok(CascadeLevels {
            levels: &self.graph.kinds[k].order.as_ref().unwrap().levels,
            tables: &self.tables,
        })
    }
}

/// The two built-in relations always reject cycles before installing an edge.
pub(super) fn acyclic<R: Relation>() -> bool {
    TypeId::of::<R>() == TypeId::of::<ChildOf>() || TypeId::of::<R>() == TypeId::of::<InstanceOf>()
}
