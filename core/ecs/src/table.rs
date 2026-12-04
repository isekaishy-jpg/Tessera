//! Archetype tables, structural edges and stable column lookups.

use crate::column::{Changes, Owned};
use crate::family::{Factory, Families, Family};
use crate::shared::Data;
use crate::{ChangeTick, Entity, WorldCounters};
use rustc_hash::FxHashMap;
use std::any::TypeId;
use std::collections::{HashMap, HashSet};

/// Descriptors whose column positions a table stores inline.
const INLINE_POSITIONS: usize = 16;

/// An entity's row within a world-local table.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Location {
    /// Index in the archetype list.
    pub(crate) table: u32,
    /// Row within the table.
    pub(crate) row: u32,
}

/// Sorted component indices and shared value keys identifying an archetype.
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Shape {
    /// Dense columns in canonical order.
    pub(crate) dense: Vec<usize>,
    /// Shared (component, value) indices in component order.
    pub(crate) shared: Vec<(usize, usize)>,
}

/// Tracking for one dense component column.
#[derive(Clone)]
pub(crate) struct Column {
    /// Change and addition tracking.
    pub(crate) changes: Changes,
}

/// One table owns an entity vector and a value in every column for each live row.
pub(crate) struct Table {
    /// Changes whenever row ownership or physical order changes.
    pub(crate) row_revision: u64,
    /// All row stamps equal this tick until a write, enrollment or migration breaks uniformity.
    pub(crate) uniform_spawn: Option<ChangeTick>,
    /// User aggregates shared by all current rows.
    pub(crate) data: HashMap<TypeId, Box<dyn Data>>,
    /// Canonical dense and shared signature.
    pub(crate) shape: Shape,
    /// Entity in each row.
    pub(crate) entities: Vec<Entity>,
    /// Column ownership, in the order of shape.dense.
    pub(crate) columns: Vec<Column>,
    /// Positions for the first [`INLINE_POSITIONS`] descriptors, which sort first in a shape.
    positions: [u8; INLINE_POSITIONS],
    /// Direct positions for any higher descriptors in this table.
    later_positions: Box<[Option<usize>]>,
    /// Single component transitions, indexed by component. Membership determines direction.
    edges: FxHashMap<usize, u32>,
    /// Shared value transitions, indexed by the (component, key) pair a row adopts.
    keyed: FxHashMap<(usize, usize), u32>,
}

impl Clone for Table {
    fn clone(&self) -> Self {
        Self {
            row_revision: self.row_revision,
            uniform_spawn: self.uniform_spawn,
            data: self
                .data
                .iter()
                .map(|(&id, d)| (id, d.as_ref().duplicate()))
                .collect(),
            shape: self.shape.clone(),
            entities: self.entities.clone(),
            columns: self.columns.clone(),
            positions: self.positions,
            later_positions: self.later_positions.clone(),
            edges: self.edges.clone(),
            keyed: self.keyed.clone(),
        }
    }
}

impl Table {
    /// Invalidate captured row order, including a complete section drain.
    pub(crate) fn rows_changed(&mut self) {
        self.row_revision = self
            .row_revision
            .checked_add(1)
            .expect("row revision exhausted");
    }

    /// Return a column's position in this table.
    #[inline]
    pub(crate) fn position(&self, id: usize) -> Option<usize> {
        if let Some(&pos) = self.positions.get(id) {
            return (pos != u8::MAX).then_some(usize::from(pos));
        }
        self.later_positions
            .get(id - self.positions.len())
            .copied()
            .flatten()
    }

    /// Append a new owner after its data have been prepared.
    pub(crate) fn append(&mut self, entity: Entity, table: u32) -> Location {
        self.rows_changed();
        let row = u32::try_from(self.entities.len()).expect("exhausted table rows");
        self.entities.push(entity);
        Location { table, row }
    }

    /// Remove the owner and identify the entity moved into the hole.
    pub(crate) fn remove_owner(&mut self, row: usize) -> Option<Entity> {
        self.rows_changed();
        self.entities.swap_remove(row);
        self.entities.get(row).copied()
    }
}

/// Construct an empty component vector.
pub(crate) fn factory<T: Clone + Send + Sync + 'static>() -> Box<dyn Family> {
    Box::new(Vec::<Vec<T>>::new())
}

/// Owns every archetype and its secondary indices. Table zero is always the empty shape.
#[derive(Clone)]
pub(crate) struct Tables {
    /// Structural counts for the world that owns these tables.
    pub(crate) counters: WorldCounters,
    /// Component-major vector headers make per-entity lookup independent of table allocation.
    pub(crate) values: Families,
    /// Stable table slots.
    pub(crate) list: Vec<Table>,
    /// Existing tables keyed by shape.
    by_shape: FxHashMap<Shape, u32>,
    /// Table indices for each interned shared value, rebuilt when tables move.
    by_shared: FxHashMap<(usize, usize), Vec<u32>>,
    /// Types with opt-in add tracking.
    observing: HashSet<usize>,
}

impl Default for Tables {
    fn default() -> Self {
        let mut tables = Self {
            counters: Default::default(),
            values: Families::default(),
            list: Vec::new(),
            by_shape: Default::default(),
            by_shared: Default::default(),
            observing: HashSet::new(),
        };
        tables.resolve(Shape::default(), ChangeTick::default());
        tables
    }
}

impl Tables {
    /// Follow or cache the table with one shared key added or replaced.
    pub(crate) fn keyed(&mut self, from: u32, id: usize, key: usize, now: ChangeTick) -> u32 {
        let source = &self.list[from as usize];
        if let Some(&dest) = source.keyed.get(&(id, key)) {
            return dest;
        }
        let shape = &source.shape;
        let pos = shape
            .shared
            .binary_search_by_key(&id, |&(component, _)| component);
        if pos.is_ok_and(|i| shape.shared[i].1 == key) {
            return from;
        }
        let mut shape = shape.clone();
        match pos {
            Ok(i) => shape.shared[i].1 = key,
            Err(i) => shape.shared.insert(i, (id, key)),
        }
        let dest = self.resolve(shape, now);
        self.list[from as usize].keyed.insert((id, key), dest);
        dest
    }

    /// All tables containing an interned shared value.
    pub(crate) fn sharing(&self, id: usize, key: usize) -> &[u32] {
        self.by_shared.get(&(id, key)).map_or(&[], Vec::as_slice)
    }

    /// Column constructor for a registered dense component.
    pub(crate) fn constructor(&self, id: usize) -> Option<Factory> {
        self.values.constructor(id)
    }

    /// Register the ability to allocate columns for a component.
    pub(crate) fn register(&mut self, id: usize, make: Factory) {
        self.values.register(id, make);
    }

    /// Find or build a table after all its component descriptors have been validated.
    pub(crate) fn resolve(&mut self, shape: Shape, now: ChangeTick) -> u32 {
        if let Some(&table) = self.by_shape.get(&shape) {
            return table;
        }
        let table = u32::try_from(self.list.len()).expect("exhausted archetypes");
        assert_ne!(table, u32::MAX, "exhausted archetypes");
        let mut positions = [u8::MAX; INLINE_POSITIONS];
        let count = shape.dense.last().map_or(0, |id| id + 1);
        let mut later_positions =
            vec![None; count.saturating_sub(positions.len())].into_boxed_slice();
        let columns = shape
            .dense
            .iter()
            .enumerate()
            .map(|(pos, id)| {
                if let Some(slot) = positions.get_mut(*id) {
                    *slot = pos as u8;
                } else {
                    later_positions[*id - positions.len()] = Some(pos);
                }
                let mut changes = Changes::default();
                if self.observing.contains(id) {
                    changes.observe_adds(now);
                }
                self.values.get_mut(*id).ensure(table as usize);
                Column { changes }
            })
            .collect();
        self.by_shape.insert(shape.clone(), table);
        for &key in &shape.shared {
            self.by_shared.entry(key).or_default().push(table);
        }
        self.list.push(Table {
            row_revision: 0,
            uniform_spawn: (now == ChangeTick::default()).then_some(now),
            data: HashMap::new(),
            shape,
            columns,
            positions,
            later_positions,
            entities: Vec::new(),
            edges: Default::default(),
            keyed: Default::default(),
        });
        self.counters.tables_created += 1;
        table
    }

    /// Follow or cache the edge for changing membership of one dense component.
    pub(crate) fn edge(&mut self, from: u32, id: usize, now: ChangeTick) -> u32 {
        let source = &self.list[from as usize];
        if let Some(&dest) = source.edges.get(&id) {
            return dest;
        }
        let mut shape = source.shape.clone();
        match shape.dense.binary_search(&id) {
            Ok(pos) => {
                shape.dense.remove(pos);
            }
            Err(pos) => shape.dense.insert(pos, id),
        }
        let dest = self.resolve(shape, now);
        self.list[from as usize].edges.insert(id, dest);
        self.list[dest as usize].edges.insert(id, from);
        dest
    }

    /// Begin opt-in add tracking once for the type, including future tables.
    pub(crate) fn observe_adds(&mut self, id: usize, now: ChangeTick) {
        if self.observing.insert(id) {
            for table in &mut self.list {
                if let Some(pos) = table.position(id) {
                    table.uniform_spawn = None;
                    table.columns[pos].changes.observe_adds(now);
                }
            }
        }
    }

    /// Move the columns shared with `to` and drop the stamps of the column `to` lacks. That
    /// column's value stays at `from.row` for the caller, which receives its descriptor.
    fn relocate(
        &mut self,
        entity: Entity,
        from: Location,
        to: u32,
        now: ChangeTick,
    ) -> (Location, Option<Entity>, Option<usize>) {
        let [src, dst] = self
            .list
            .get_disjoint_mut([from.table as usize, to as usize])
            .unwrap();
        let row = from.row as usize;
        dst.uniform_spawn = None;
        let len = dst.entities.len();
        let mut dropped = None;
        for (&id, col) in src.shape.dense.iter().zip(&mut src.columns) {
            let stamps = col.changes.take(row);
            if let Some(pos) = dst.position(id) {
                let dest = &mut dst.columns[pos];
                self.values
                    .get_mut(id)
                    .move_row(from.table as usize, to as usize, row);
                dest.changes.push(len, stamps.0, stamps.1, now);
            } else {
                debug_assert!(dropped.is_none());
                dropped = Some(id);
            }
        }
        let swapped = src.remove_owner(row);
        self.counters.moves += 1;
        (dst.append(entity, to), swapped, dropped)
    }

    /// Move a row to a table holding all of its columns. The caller supplies any column the
    /// destination adds before exposing the row to public code.
    pub(crate) fn migrate(
        &mut self,
        entity: Entity,
        from: Location,
        to: u32,
        now: ChangeTick,
    ) -> (Location, Option<Entity>) {
        let (at, swapped, dropped) = self.relocate(entity, from, to, now);
        assert!(dropped.is_none(), "a migration keeps every column");
        (at, swapped)
    }

    /// Move a row to a table lacking one of its columns and return that column's value as `T`.
    pub(crate) fn take<T: 'static>(
        &mut self,
        entity: Entity,
        from: Location,
        to: u32,
        now: ChangeTick,
    ) -> (Location, Option<Entity>, T) {
        let (at, swapped, dropped) = self.relocate(entity, from, to, now);
        let id = dropped.expect("the destination lacks one column");
        let value = self
            .values
            .typed_mut::<T>(id, from.table as usize)
            .swap_remove(from.row as usize);
        (at, swapped, value)
    }

    /// Move a row to a table lacking one of its columns and return that column's value erased,
    /// for a column whose values are not a `Vec<T>`, such as runtime records.
    pub(crate) fn take_owned(
        &mut self,
        entity: Entity,
        from: Location,
        to: u32,
        now: ChangeTick,
    ) -> (Location, Option<Entity>, Owned) {
        let (at, swapped, dropped) = self.relocate(entity, from, to, now);
        let id = dropped.expect("the destination lacks one column");
        let value = self
            .values
            .get_mut(id)
            .column_mut(from.table as usize)
            .take(from.row as usize);
        (at, swapped, value)
    }

    /// Detach a row for destruction and record each dense descriptor in `out`. A value is kept
    /// for its removal hook (`keep`) or its destructor. Any other value has no destructor and
    /// is dropped in place. Kept values are neither passed to hooks nor dropped here.
    pub(crate) fn detach(
        &mut self,
        at: Location,
        keep: impl Fn(usize) -> bool,
        out: &mut Vec<(usize, Option<Owned>)>,
    ) -> Option<Entity> {
        let table = &mut self.list[at.table as usize];
        let row = at.row as usize;
        for (&id, col) in table.shape.dense.iter().zip(&mut table.columns) {
            col.changes.take(row);
            let values = self.values.get_mut(id).column_mut(at.table as usize);
            let value = if keep(id) || values.needs_drop() {
                Some(values.take(row))
            } else {
                values.discard(row);
                None
            };
            out.push((id, value));
        }
        table.remove_owner(row)
    }

    /// Release unused row capacity while keeping stable table and column indices.
    pub(crate) fn trim(&mut self, spare: usize) {
        for (index, table) in self.list.iter_mut().enumerate() {
            table
                .entities
                .shrink_to(table.entities.len().saturating_add(spare));
            for (&id, col) in table.shape.dense.iter().zip(&mut table.columns) {
                self.values.get_mut(id).column_mut(index).trim(spare);
                col.changes.trim(spare);
            }
        }
    }

    /// Retire empty shapes, invalidate structural edges and rebuild the shape directory.
    pub(crate) fn compact(&mut self) -> Vec<Table> {
        let keep: Vec<_> = self
            .list
            .iter()
            .enumerate()
            .map(|(i, t)| i == 0 || !t.entities.is_empty())
            .collect();
        self.values.compact(&keep);
        let mut retired = Vec::new();
        for (table, keep) in std::mem::take(&mut self.list).into_iter().zip(keep) {
            if keep {
                self.list.push(table);
            } else {
                retired.push(table);
            }
        }
        self.by_shape.clear();
        self.by_shared.clear();
        for (index, t) in self.list.iter_mut().enumerate() {
            t.edges.clear();
            t.keyed.clear();
            self.by_shape.insert(t.shape.clone(), index as u32);
            for &key in &t.shape.shared {
                self.by_shared.entry(key).or_default().push(index as u32);
            }
        }
        self.list.shrink_to_fit();
        self.by_shape.shrink_to_fit();
        self.by_shared.shrink_to_fit();
        retired
    }
}
