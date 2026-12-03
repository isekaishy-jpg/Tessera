//! Frozen table ranges and component grants used by function systems.

use super::binding::{self, Presence, Read, ReadSource, Write, WriteSource};
use super::slice::Place;
use super::{QueryAccess, QueryData, QueryError, QueryFilter, QueryState};
use crate::auxiliary::{AuxBuffer, Auxiliary};
use crate::column::BufferPtr;
use crate::shared::{Data, Interned};
use crate::table::{Location, Shape, Tables};
use crate::world::slots::{IdView, id_view};
use crate::world::workers::{ROWS_PER_WORKER, Workers};
use crate::{ChangeTick, Component, Entity, Shared, TableData, Uid, World};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::any::TypeId;
use std::collections::HashMap;
use std::hash::Hash;
use std::marker::PhantomData;
use std::ops::Range;
use std::sync::Arc;

/// Rows per segment of a grant that may split across workers, so a split can balance its halves.
const SEGMENT_ROWS: usize = ROWS_PER_WORKER / 4;

/// A table selected in at least this many separate row ranges binds one list of selected rows
/// instead of one segment per range.
const POINT_RANGES: usize = 4;

/// A direct table lookup is built only when the highest table index stays within this many entries
/// per segment.
const SPANS_PER_SEGMENT: usize = 4;

/// A direct table lookup is always built for this many table indices or fewer.
const MIN_SPANS: usize = 64;

/// Only rows already admitted by both the data projection and its filter.
#[derive(Clone, Default)]
pub struct Selection {
    /// Ordered by table and disjoint row range within that table.
    ranges: Vec<(usize, Range<usize>)>,
    /// Exact number of eligible rows for dispatch estimates.
    pub(in crate::world) len: usize,
}

impl Selection {
    /// Reuse a whole-table selection only while its table IDs and live lengths still agree.
    pub(super) fn whole_tables(
        previous: &mut Option<Arc<Self>>,
        world: &World,
        tables: &[usize],
    ) -> Arc<Self> {
        let ranges = || {
            tables.iter().filter_map(|&table| {
                let len = world.tables.list[table].entities.len();
                (len != 0).then_some((table, 0..len))
            })
        };
        let cached = previous.get_or_insert_with(|| Arc::new(Self::new(tables.len())));
        if cached.ranges.iter().cloned().ne(ranges()) {
            let selection = Arc::make_mut(cached);
            selection.len = 0;
            selection.ranges.clear();
            for (table, range) in ranges() {
                selection.push(table, range);
            }
        }
        cached.clone()
    }

    /// Capture mutable grants before the directory lends any table to workers.
    pub(in crate::world) fn capture_edits(&self, w: &mut World, access: &QueryAccess) {
        if access.has_writes() {
            for (table, range) in &self.ranges {
                for row in range.clone() {
                    access.touch_row(w, *table, row);
                }
            }
        }
    }

    /// Preallocate one run per table for the common unfiltered case.
    pub(super) fn new(tables: usize) -> Self {
        Self {
            ranges: Vec::with_capacity(tables),
            len: 0,
        }
    }

    /// Emit matching runs without an intermediate per-row index vector.
    pub(super) fn select_rows(
        &mut self,
        table: usize,
        count: usize,
        accepts: impl Fn(usize) -> bool,
    ) {
        let mut start = 0;
        for row in 0..count {
            if !accepts(row) {
                if start < row {
                    self.push(table, start..row);
                }
                start = row + 1;
            }
        }
        if start < count {
            self.push(table, start..count);
        }
    }

    /// Check actual table ranges before lending overlapping component types to workers.
    pub(in crate::world) fn overlaps(&self, other: &Self) -> bool {
        let (mut a, mut b) = (0, 0);
        while a < self.ranges.len() && b < other.ranges.len() {
            let (left, x) = &self.ranges[a];
            let (right, y) = &other.ranges[b];
            if left < right || (left == right && x.end <= y.start) {
                a += 1;
            } else if right < left || (left == right && y.end <= x.start) {
                b += 1;
            } else {
                return true;
            }
        }
        false
    }

    /// Append the next contiguous eligible run.
    pub(super) fn push(&mut self, table: usize, range: Range<usize>) {
        self.len += range.len();
        self.ranges.push((table, range));
    }
}

/// Directory entry for an initialized dense allocation and any writable row stamps.
#[derive(Clone, Copy)]
struct DenseBuffer {
    /// Typed and bounds-checked value location.
    values: BufferPtr,
    /// Writable change ticks admitted for the batch.
    stamps: Option<BufferPtr>,
}

/// Only immutable structural fields are retained while workers mutate values.
pub(super) struct TableView<'w> {
    /// Canonical dense and shared descriptors.
    pub(super) shape: &'w Shape,
    /// Table-local immutable attributes.
    pub(super) data: &'w HashMap<TypeId, Box<dyn Data>>,
    /// Row owners pinned until publication.
    pub(super) entities: &'w [Entity],
    /// Columns used in this batch.
    dense: Range<usize>,
}

/// Per-type union needed to capture each allocation once before splitting it by rows.
#[derive(Default)]
pub(in crate::world) struct Demand {
    /// Cross-row projections may reach any table regardless of the source selection.
    global: bool,
    /// Referenced descriptor and whether any parameter writes it.
    components: Vec<Option<bool>>,
    /// For each writer, tables where its filter actually selected at least one row.
    written: Vec<Vec<bool>>,
    /// Table IDs reached by at least one query.
    tables: Vec<bool>,
}

impl Demand {
    /// Record shared or exclusive access at a stable descriptor index.
    fn require(&mut self, id: usize, write: bool) {
        if id >= self.components.len() {
            self.components.resize(id + 1, None);
        }
        *self.components[id].get_or_insert(false) |= write;
    }

    /// Collect declarations and their matching table IDs.
    pub(in crate::world) fn add(&mut self, a: &QueryAccess, selection: &Selection) {
        if selection.ranges.is_empty() {
            return;
        }
        self.global |= !a.across.is_empty();
        for &id in a.reads.iter().chain(&a.has) {
            self.require(id, false);
        }
        for &id in &a.writes {
            self.require(id, true);
            if self.written.len() <= id {
                self.written.resize_with(id + 1, Vec::new);
            }
            let tables = &mut self.written[id];
            let last = selection.ranges.last().unwrap().0;
            if tables.len() <= last {
                tables.resize(last + 1, false);
            }
            for (table, _) in &selection.ranges {
                tables[*table] = true;
            }
        }
        let last = selection.ranges.last().unwrap().0;
        if self.tables.len() <= last {
            self.tables.resize(last + 1, false);
        }
        for (t, _) in &selection.ranges {
            self.tables[*t] = true;
        }
    }
}

/// Structurally pinned allocations for a single scheduler batch. Workers receive only grants
/// produced from the parameters and row ranges validated before this directory was built.
pub(in crate::world) struct Directory<'w> {
    /// Stable table views in world order, with holes for unselected tables.
    tables: Vec<Option<TableView<'w>>>,
    /// Packed ranges of requested columns in table order.
    columns: Vec<(usize, DenseBuffer)>,
    /// Sparse and toggle allocations, pinned independently of dense storage.
    auxiliary: FxHashMap<usize, AuxBuffer<'w>>,
    /// Interned shared values.
    shared: &'w FxHashMap<usize, Box<dyn Interned>>,
    /// Pinned local and stable identity directories.
    ids: IdView<'w>,
    /// Clock attached to each writable guard.
    tick: ChangeTick,
}

impl<'w> Directory<'w> {
    /// Capture shared read permissions, including for batches containing a WorldRef.
    pub(in crate::world) fn read(world: &'w World, demand: &Demand) -> Self {
        let mut tables = Vec::with_capacity(demand.tables.len());
        let mut columns = Vec::with_capacity(demand.tables.len());
        let count = if demand.global {
            world.tables.list.len()
        } else {
            demand.tables.len()
        };
        for (i, t) in world.tables.list.iter().take(count).enumerate() {
            let needed = demand.global || demand.tables[i];
            tables.push(needed.then(|| {
                let first = columns.len();
                columns.extend(t.shape.dense.iter().filter_map(|id| {
                    demand.components.get(*id).copied().flatten()?;
                    let values = world.tables.values.get(*id).column(i).read_buffer();
                    Some((
                        *id,
                        DenseBuffer {
                            values,
                            stamps: None,
                        },
                    ))
                }));
                TableView {
                    shape: &t.shape,
                    data: &t.data,
                    entities: &t.entities,
                    dense: first..columns.len(),
                }
            }));
        }
        let auxiliary = world
            .auxiliary
            .iter()
            .filter_map(|(id, store)| {
                demand.components.get(*id).copied().flatten()?;
                Some((*id, store.read_buffer()))
            })
            .collect();
        Self {
            tables,
            columns,
            auxiliary,
            shared: &world.shared,
            ids: id_view!(world),
            tick: world.change_tick,
        }
    }

    /// Capture value pointers and row ticks before any worker starts. Every relevant allocation
    /// is visited once. The enclosing world borrow pins them until all workers have joined.
    pub(in crate::world) fn write(
        tables: &'w mut Tables,
        aux: &'w mut FxHashMap<usize, Auxiliary>,
        shared: &'w FxHashMap<usize, Box<dyn Interned>>,
        ids: IdView<'w>,
        tick: ChangeTick,
        demand: &Demand,
    ) -> Self {
        let mut views = Vec::with_capacity(demand.tables.len());
        let mut columns = Vec::with_capacity(demand.tables.len());
        let count = if demand.global {
            tables.list.len()
        } else {
            demand.tables.len()
        };
        for (i, table) in tables.list.iter_mut().take(count).enumerate() {
            let needed = demand.global || demand.tables[i];
            views.push(needed.then(|| {
                let first = columns.len();
                for (&key, column) in table.shape.dense.iter().zip(&mut table.columns) {
                    let Some(write) = demand.components.get(key).copied().flatten() else {
                        continue;
                    };
                    let buffer = if write && demand.written[key].get(i) == Some(&true) {
                        table.uniform_spawn = None;
                        column.changes.latest = tick;
                        let stamps = column.changes.written.rows_mut(table.entities.len());
                        DenseBuffer {
                            values: tables.values.get_mut(key).column_mut(i).write_buffer(),
                            stamps: Some(BufferPtr::write(stamps)),
                        }
                    } else {
                        DenseBuffer {
                            values: tables.values.get(key).column(i).read_buffer(),
                            stamps: None,
                        }
                    };
                    columns.push((key, buffer));
                }
                TableView {
                    shape: &table.shape,
                    data: &table.data,
                    entities: &table.entities,
                    dense: first..columns.len(),
                }
            }));
        }
        let auxiliary = aux
            .iter_mut()
            .filter_map(|(key, store)| {
                let write = demand.components.get(*key).copied().flatten()?;
                Some((
                    *key,
                    if write {
                        store.write_buffer(tick)
                    } else {
                        store.read_buffer()
                    },
                ))
            })
            .collect();
        Self {
            tables: views,
            columns,
            auxiliary,
            shared,
            ids,
            tick,
        }
    }

    /// Construct a single-use typed query from a validated parameter and its selected rows.
    ///
    /// # Safety
    /// Parameter validation must exclude overlapping mutable accesses across all live queries,
    /// and this exact selection must be consumed only once in the batch.
    pub(in crate::world) unsafe fn bind<D: QueryData, F: QueryFilter>(
        &self,
        state: &QueryState<D, F>,
        selection: &Selection,
        workers: Workers<'w>,
    ) -> Query<'w, D, F> {
        let mut segments = Vec::with_capacity(selection.ranges.len().min(self.tables.len()));
        for group in selection.ranges.chunk_by(|a, b| a.0 == b.0) {
            let index = group[0].0;
            let table = self.tables[index].as_ref().unwrap();
            let mut bind = |range: Range<usize>, points: Option<Box<[usize]>>| {
                let first = range.start;
                let entities = &table.entities[range];
                let mut grant = Grant {
                    table,
                    index,
                    directory: self,
                    access: &state.access,
                    first,
                    entities,
                    points: points.as_deref(),
                    taken: SmallVec::new(),
                };
                let view = D::bind_system(&state.data, &mut grant);
                segments.push(Segment {
                    table: index,
                    first,
                    entities,
                    points,
                    view,
                });
            };
            if !D::SLICES && group.len() >= POINT_RANGES {
                let points = group.iter().flat_map(|(_, range)| range.clone()).collect();
                bind(0..table.entities.len(), Some(points));
            } else {
                let width = if workers.limit > 1 {
                    SEGMENT_ROWS
                } else {
                    usize::MAX
                };
                for (_, range) in group {
                    for start in range.clone().step_by(width) {
                        bind(start..start.saturating_add(width).min(range.end), None);
                    }
                }
            }
        }
        Query {
            segments,
            lookup: None,
            last_segment: 0,
            workers,
            ids: self.ids,
            filter: PhantomData,
        }
    }
}

/// A single query's authorized data and row range during parameter construction.
pub struct Grant<'dir, 'w> {
    /// Pinned table metadata and dense allocations.
    table: &'dir TableView<'w>,
    /// World table index of `table`.
    index: usize,
    /// Pinned world storage.
    directory: &'dir Directory<'w>,
    /// Full checked permissions for this query.
    access: &'dir QueryAccess,
    /// Offset in the table.
    first: usize,
    /// Eligible row owners in this run.
    entities: &'w [Entity],
    /// Individual row offsets when the selection has gaps, each admitted exactly once.
    points: Option<&'dir [usize]>,
    /// Writers already consumed by tuple terms.
    taken: SmallVec<[usize; 4]>,
}

impl<'w> Grant<'_, 'w> {
    /// Qualified identities used by an explicitly unrestricted traversal read.
    pub(super) fn ids(&self) -> IdView<'w> {
        self.directory.ids
    }

    /// Owners in selection order, including gathered row windows.
    pub(super) fn owners(&self) -> impl Iterator<Item = Entity> + '_ {
        (0..self.points.map_or(self.entities.len(), <[usize]>::len))
            .map(|i| self.entities[self.points.map_or(i, |p| p[i])])
    }

    /// Read one edge or component globally, after validating the unrestricted family lease.
    pub(super) fn global<T: Component>(
        &self,
        id: usize,
        e: Entity,
        loc: Location,
    ) -> Option<&'w T> {
        assert!(self.access.across.contains(&id));
        let table = self.directory.tables.get(loc.table as usize)?.as_ref()?;
        let (buffer, row) = if let Some((_, c)) = self.directory.columns[table.dense.clone()]
            .iter()
            .find(|(k, _)| *k == id)
        {
            (c.values, loc.row as usize)
        } else {
            let aux = self.directory.auxiliary.get(&id)?;
            (aux.values, aux.members.positions(e)?.0)
        };
        // SAFETY: unrestricted shared access conflicts with every concurrent writer of this
        // descriptor. The identity directory and buffers are pinned for this scheduler batch.
        Some(&unsafe { buffer.slice::<T>(row, 1) }[0])
    }

    /// Resolve only the selected row range on this table.
    fn region(&self, id: usize) -> Option<Region<'w>> {
        if let Some((_, dense)) = self.directory.columns[self.table.dense.clone()]
            .iter()
            .find(|(key, _)| *key == id)
        {
            return Some(Region::Dense {
                values: dense.values,
                stamps: dense.stamps,
                first: self.first,
                len: self.entities.len(),
                place: Place::new(self.directory.ids.id, id, self.index, self.first),
            });
        }
        self.directory
            .auxiliary
            .get(&id)
            .map(|&aux| Region::Auxiliary(aux, self.entities))
    }

    /// Borrow an explicitly declared read, which may repeat within a tuple.
    pub(super) fn read<T: Component>(&self, id: usize) -> Read<'w, T> {
        assert!(self.access.reads.contains(&id));
        Read(
            self.region(id)
                .map_or(ReadSource::Missing, |region| region.read(self.points)),
        )
    }

    /// Consume one declared writer. Every region is within the system's validated selection.
    pub(super) fn write<T: Component>(&mut self, id: usize) -> Write<'w, T> {
        assert!(self.access.writes.contains(&id) && !self.taken.contains(&id));
        self.taken.push(id);
        Write(
            self.region(id)
                .expect("required writer on a selected row")
                .write(self.points, self.directory.tick),
        )
    }

    /// Inspect immutable membership without borrowing component values.
    pub(super) fn presence(&self, id: usize) -> Presence<'w> {
        let members = self.directory.auxiliary.get(&id).map(|a| a.members);
        Presence(members, self.table.shape.dense.binary_search(&id).is_ok())
    }

    /// Borrow an interned grouping value.
    pub(super) fn shared<T: Clone + Eq + Hash + Send + Sync + 'static>(
        &self,
        id: usize,
    ) -> Option<&'w Shared<T>> {
        binding::shared_value(self.directory.shared, &self.table.shape.shared, id)
    }

    /// Borrow the table aggregate of the requested type.
    pub(super) fn data<T: Clone + Send + Sync + 'static>(
        &self,
        _: usize,
    ) -> Option<&'w TableData<T>> {
        binding::table_value(self.table.data)
    }
}

/// An already validated range. Only a grant can construct it, and a writer consumes it.
enum Region<'w> {
    /// Contiguous dense run with matching change ticks if declared writable.
    Dense {
        /// Pinned component allocation.
        values: BufferPtr,
        /// Per-row stamps for an allocation admitted for writing.
        stamps: Option<BufferPtr>,
        /// First row covered by the enclosing window.
        first: usize,
        /// Number of rows in the window, further restricted by any gathered offsets.
        len: usize,
        /// Table position of the window's first row.
        place: Place,
    },
    /// Auxiliary members limited to the admitted entity list.
    Auxiliary(AuxBuffer<'w>, &'w [Entity]),
}

impl<'w> Region<'w> {
    /// Locate a single admitted point without borrowing intervening elements.
    fn location(&self, row: usize) -> Option<(BufferPtr, Option<BufferPtr>, usize, usize)> {
        match *self {
            Self::Dense {
                values,
                stamps,
                first,
                len,
                ..
            } => (row < len).then(|| (values, stamps, first + row, first + row)),
            Self::Auxiliary(aux, entities) => {
                let (value, stamp) = aux.members.positions(entities[row])?;
                Some((aux.values, aux.stamps, value, stamp))
            }
        }
    }

    /// Bind shared values only within this grant.
    fn read<T: Component>(self, points: Option<&[usize]>) -> ReadSource<'w, T> {
        if let Some(points) = points {
            return ReadSource::Selected(
                points
                    .iter()
                    .map(|&row| {
                        let (values, _, at, _) = self.location(row)?;
                        // SAFETY: validation admitted this individual live row for shared access.
                        Some(&unsafe { values.slice::<T>(at, 1) }[0])
                    })
                    .collect(),
            );
        }
        match self {
            Self::Dense {
                values,
                first,
                len,
                place,
                ..
            } => {
                // SAFETY: the batch owns this grant and excludes overlapping writes.
                ReadSource::Dense(unsafe { values.slice(first, len) }, Some(place))
            }
            Self::Auxiliary(aux, [entity]) => {
                let Some((at, _)) = aux.members.positions(*entity) else {
                    return ReadSource::Missing;
                };
                // SAFETY: the grant covers precisely this entity for the lifetime of the query.
                ReadSource::Dense(unsafe { aux.values.slice(at, 1) }, None)
            }
            Self::Auxiliary(aux, entities) => ReadSource::Selected(
                entities
                    .iter()
                    .map(|&e| {
                        let (at, _) = aux.members.positions(e)?;
                        // SAFETY: the grant admits this exact live member for immutable access.
                        Some(&unsafe { aux.values.slice::<T>(at, 1) }[0])
                    })
                    .collect(),
            ),
        }
    }

    /// Consume an exclusive grant and lend each value with its distinct write stamp.
    fn write<T: Component>(self, points: Option<&[usize]>, now: ChangeTick) -> WriteSource<'w, T> {
        if let Some(points) = points {
            let rows = points
                .iter()
                .map(|&row| {
                    let (values, stamps, at, stamp) = self.location(row).expect("selected writer");
                    // SAFETY: the selected offsets are unique, the batch excludes overlapping loans
                    // and the stamp is owned by the same entity as the data (also for toggle tags).
                    unsafe {
                        (
                            &mut values.slice_mut::<T>(at, 1)[0],
                            &mut stamps.unwrap().slice_mut::<ChangeTick>(stamp, 1)[0],
                        )
                    }
                })
                .collect();
            return WriteSource::Selected(rows, now);
        }
        match self {
            Self::Dense {
                values,
                stamps,
                first,
                len,
                place,
            } => {
                // SAFETY: overlap was excluded before dispatch and Bindings consumes each writer.
                let (values, ticks) = unsafe {
                    (
                        values.slice_mut(first, len),
                        stamps.unwrap().slice_mut(first, len),
                    )
                };
                WriteSource::Dense(values, ticks, now, Some(place))
            }
            Self::Auxiliary(aux, [entity]) => {
                let (at, stamp) = aux.members.positions(*entity).expect("required write");
                // SAFETY: a checked one-row grant owns this value and its distinct change stamp.
                unsafe {
                    WriteSource::Dense(
                        aux.values.slice_mut(at, 1),
                        aux.stamps.unwrap().slice_mut(stamp, 1),
                        now,
                        None,
                    )
                }
            }
            Self::Auxiliary(aux, entities) => {
                // A scheduled writer is a required term. Selection already removed holes,
                // so each admitted row can index its value and stamp directly.
                let entries = entities
                    .iter()
                    .map(|&e| {
                        let (at, stamp) = aux.members.positions(e).expect("selected writer");
                        // SAFETY: sparse slots map one-to-one to values. Toggle values occupy zero
                        // bytes. Stamps are distinct by slot and each selected entity is unique.
                        unsafe {
                            (
                                &mut aux.values.slice_mut::<T>(at, 1)[0],
                                &mut aux.stamps.unwrap().slice_mut::<ChangeTick>(stamp, 1)[0],
                            )
                        }
                    })
                    .collect();
                WriteSource::Selected(entries, now)
            }
        }
    }
}

/// One matching contiguous run with data already borrowed for its entire system invocation.
struct Segment<'w, D: QueryData> {
    /// World table index.
    table: usize,
    /// Starting row in that table.
    first: usize,
    /// Live entities in local row order.
    entities: &'w [Entity],
    /// A gathered view indexes values in this sorted subset of the entity slice.
    points: Option<Box<[usize]>>,
    /// Typed fetches restricted to these rows.
    view: D::View<'w>,
}

/// A function system's filtered view of its declared components.
pub struct Query<'w, D: QueryData, F: QueryFilter = ()> {
    /// Matched runs in (table, first row) order.
    segments: Vec<Segment<'w, D>>,
    /// Table-to-segment bounds, populated on the first entity lookup when tables are dense.
    lookup: Option<Vec<Range<usize>>>,
    /// Consecutive lookups commonly resolve actors in one table and eligibility range.
    last_segment: usize,
    /// Share of the current batch worker budget for row-parallel invocations.
    workers: Workers<'w>,
    /// Stable identity and slot locations until publication.
    ids: IdView<'w>,
    /// Type-level filter resolved during preparation.
    filter: PhantomData<fn() -> F>,
}

impl<D: QueryData, F: QueryFilter> Query<'_, D, F> {
    /// Visit contiguous dense runs. Mutable slice access stamps all rows exposed by the guard.
    pub fn each_slices(
        &mut self,
        mut visit: impl for<'a> FnMut(D::Slice<'a>),
    ) -> Result<(), QueryError> {
        if !D::SLICES {
            return Err(QueryError::NotContiguous);
        }
        self.visit_slices(|slice, _| visit(slice));
        Ok(())
    }

    /// Visit each matching row of this system's prepared view.
    #[inline(always)]
    pub fn each(&mut self, visit: impl for<'a> FnMut(D::Item<'a>)) {
        Self::visit(&mut self.segments, visit);
    }

    /// Visit disjoint ranges on the workers available to this system. Row order is unspecified.
    pub fn par_each(&mut self, visit: impl for<'a> Fn(D::Item<'a>) + Sync) {
        let rows = self
            .segments
            .iter()
            .map(|s| s.points.as_ref().map_or(s.entities.len(), |p| p.len()))
            .sum::<usize>();
        Self::parallel(&mut self.segments, rows, self.workers, &visit);
    }

    /// Divide the table runs by row count without lending the same run to two workers.
    fn parallel<V: for<'a> Fn(D::Item<'a>) + Sync>(
        segments: &mut [Segment<'_, D>],
        rows: usize,
        budget: Workers<'_>,
        visit: &V,
    ) {
        let workers = budget
            .limit
            .min(rows.div_ceil(ROWS_PER_WORKER))
            .min(segments.len());
        if workers < 2 {
            Self::visit(segments, visit);
            return;
        }
        let left_workers = workers / 2;
        let target = (rows / workers) * left_workers;
        let mut left_rows = 0;
        let mut mid = 0;
        while mid < segments.len() - 1 && left_rows < target {
            let s = &segments[mid];
            left_rows += s.points.as_ref().map_or(s.entities.len(), |p| p.len());
            mid += 1;
        }
        let (left, right) = segments.split_at_mut(mid);
        budget.join(
            || Self::parallel(left, left_rows, budget.share(left_workers), visit),
            || {
                Self::parallel(
                    right,
                    rows - left_rows,
                    budget.share(workers - left_workers),
                    visit,
                )
            },
        );
    }

    /// Traverse typed slices directly so the row callback can inline inside the dense loop.
    #[inline]
    fn visit(segments: &mut [Segment<'_, D>], mut visit: impl for<'a> FnMut(D::Item<'a>)) {
        for segment in segments {
            let entities = segment.entities;
            if D::SLICES {
                if let Some(slice) = D::slice(&mut segment.view, entities, 0..entities.len()) {
                    for item in D::dense_iter(slice, entities.len()) {
                        visit(item);
                    }
                }
            } else if let Some(points) = &segment.points {
                for (row, &offset) in points.iter().enumerate() {
                    if let Some(item) = D::row(&mut segment.view, entities[offset], row) {
                        visit(item);
                    }
                }
            } else {
                for (row, &e) in entities.iter().enumerate() {
                    if let Some(item) = D::row(&mut segment.view, e, row) {
                        visit(item);
                    }
                }
            }
        }
    }

    /// Bind each table slice once with the iteration count available to tuple terms.
    #[inline(always)]
    fn visit_slices(&mut self, mut visit: impl for<'a> FnMut(D::Slice<'a>, usize)) {
        for s in &mut self.segments {
            let n = s.entities.len();
            if let Some(slice) = D::slice(&mut s.view, s.entities, 0..n) {
                visit(slice, n);
            }
        }
    }

    /// Build a direct lookup only when table identifiers are sufficiently dense.
    #[cold]
    fn table_spans(segments: &[Segment<'_, D>]) -> Vec<Range<usize>> {
        let len = segments.last().map_or(0, |seg| seg.table + 1);
        if len
            > segments
                .len()
                .saturating_mul(SPANS_PER_SEGMENT)
                .max(MIN_SPANS)
        {
            return Vec::new();
        }
        let mut spans = vec![0..0; len];
        for (i, seg) in segments.iter().enumerate() {
            let span = &mut spans[seg.table];
            if span.start == span.end {
                span.start = i;
            }
            span.end = i + 1;
        }
        spans
    }

    /// Borrow one matching live entity, including sparse terms and all filters.
    #[inline]
    pub fn get(&mut self, entity: Entity) -> Option<D::Item<'_>> {
        if entity.world() != self.ids.id {
            return None;
        }
        let slot = self.ids.slots.get(entity.index())?;
        if slot.generation != entity.generation() {
            return None;
        }
        self.get_at(entity, slot.location)
    }

    /// Borrow a matching row by stable identity with the same filters and access grant as get.
    #[inline]
    pub fn get_uid(&mut self, uid: Uid) -> Option<D::Item<'_>> {
        let (entity, loc) = self.ids.resolve(uid)?;
        self.get_at(entity, loc)
    }

    /// Locate a candidate segment when a caller crosses a table or row range.
    fn find_segment(&mut self, table: usize, offset: usize) -> Option<usize> {
        let spans = self
            .lookup
            .get_or_insert_with(|| Self::table_spans(&self.segments));
        if spans.is_empty() {
            self.segments
                .partition_point(|s| (s.table, s.first) <= (table, offset))
                .checked_sub(1)
        } else {
            let span = spans.get(table)?;
            if span.is_empty() {
                return None;
            }
            if span.len() == 1 {
                Some(span.start)
            } else {
                let runs = &self.segments[span.clone()];
                Some(span.start + runs.partition_point(|s| s.first <= offset).checked_sub(1)?)
            }
        }
    }

    /// Resolve one live coordinate against the rows granted to this system.
    #[inline]
    fn get_at(&mut self, entity: Entity, loc: Location) -> Option<D::Item<'_>> {
        let table = loc.table as usize;
        let offset = loc.row as usize;
        let last = self.segments.get(self.last_segment)?;
        if last.table != table || offset.wrapping_sub(last.first) >= last.entities.len() {
            self.last_segment = self.find_segment(table, offset)?;
        }
        let s = &mut self.segments[self.last_segment];
        if s.table != table {
            return None;
        }
        let row = offset.checked_sub(s.first)?;
        if row >= s.entities.len() {
            return None;
        }
        // Slot generation and world identity were checked while this table is structurally pinned.
        debug_assert_eq!(s.entities[row], entity);
        let position = if let Some(points) = &s.points {
            points.binary_search(&row).ok()?
        } else {
            row
        };
        D::row(&mut s.view, entity, position)
    }

    /// Follow the caller's entity order, skipping stale and ineligible handles.
    pub fn each_in(&mut self, entities: &[Entity], mut visit: impl for<'a> FnMut(D::Item<'a>)) {
        for &entity in entities {
            if let Some(item) = self.get(entity) {
                visit(item);
            }
        }
    }
}
