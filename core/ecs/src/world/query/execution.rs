//! Match signatures, select candidate rows and execute typed callbacks.

use super::binding::Bindings;
use super::filter::Match;
use super::*;
use crate::world::workers::Workers;
use rustc_hash::FxHashMap;
use std::ops::Range;

/// Smallest table or worker slice worth splitting between two threads.
const PARALLEL_ROWS: usize = 2048;

/// Selected indices in table order. Dense unfiltered execution avoids allocating an index list.
pub(super) enum Rows {
    /// Every row in the table.
    All,
    /// Only these rows.
    Some(Vec<usize>),
}

/// Ordered table rows guaranteed to carry the smallest required sparse component.
struct Candidates {
    /// Descriptor whose sparse membership supplied every candidate.
    component: usize,
    /// Physical row indices grouped by table and sorted for stable visit order.
    tables: FxHashMap<usize, Vec<usize>>,
}

impl Rows {
    /// Visit each contiguous range exactly once.
    fn ranges(&self, len: usize, mut visit: impl FnMut(Range<usize>)) {
        match self {
            Self::All => visit(0..len),
            Self::Some(indices) => {
                let mut rest = indices.as_slice();
                while let Some((&start, tail)) = rest.split_first() {
                    let mut end = start + 1;
                    rest = tail;
                    while let Some((&next, tail)) = rest.split_first() {
                        if next != end {
                            break;
                        }
                        end += 1;
                        rest = tail;
                    }
                    visit(start..end);
                }
            }
        }
    }

    /// Rebase the selected indices when splitting typed slices into worker chunks.
    fn split(self, mid: usize) -> (Self, Self) {
        match self {
            Self::All => (Self::All, Self::All),
            Self::Some(mut rows) => {
                let mut right = rows.split_off(rows.partition_point(|&i| i < mid));
                for r in &mut right {
                    *r -= mid;
                }
                (Self::Some(rows), Self::Some(right))
            }
        }
    }
}

/// Visit one bound table or worker chunk.
#[inline(always)]
fn each_row<D: QueryData>(
    mut view: D::View<'_>,
    entities: &[Entity],
    rows: Rows,
    mut visit: impl for<'r> FnMut(D::Item<'r>),
) {
    if let Rows::All = rows
        && D::SLICES
    {
        if let Some(slice) = D::slice(&mut view, entities, 0..entities.len()) {
            D::dense_iter(slice, entities.len()).for_each(visit);
        }
        return;
    }
    rows.ranges(entities.len(), |range| {
        if D::SLICES {
            let count = range.len();
            if let Some(slice) = D::slice(&mut view, entities, range) {
                D::dense_iter(slice, count).for_each(&mut visit);
            }
            return;
        }
        for i in range {
            if let Some(item) = D::row(&mut view, entities[i], i) {
                visit(item);
            }
        }
    });
}

/// Split only independently borrowable views. Both halves join on the world's pool before
/// returning, and each keeps its share of the budget.
fn parallel<D: QueryData, V: for<'r> Fn(D::Item<'r>) + Sync>(
    view: D::View<'_>,
    entities: &[Entity],
    rows: Rows,
    budget: Workers<'_>,
    visit: &V,
) {
    if budget.limit <= 1 || entities.len() < PARALLEL_ROWS || !D::divisible(&view) {
        each_row::<D>(view, entities, rows, visit);
        return;
    }
    let mid = entities.len() / 2;
    let (a, b) = D::split(view, mid);
    let (left, right) = entities.split_at(mid);
    let (selected_a, selected_b) = rows.split(mid);
    let lent = budget.limit / 2;
    budget.join(
        || {
            parallel::<D, V>(
                b,
                right,
                selected_b,
                budget.share(budget.limit - lent),
                visit,
            )
        },
        move || parallel::<D, V>(a, left, selected_a, budget.share(lent), visit),
    );
}

impl<D: QueryData, F: QueryFilter> QueryState<D, F> {
    /// Validate value borrows and initialize an independent change window.
    pub fn new(world: &mut World) -> Result<Self, QueryError> {
        let mut access = QueryAccess::new(world.id);
        let data = D::plan(world, &mut access)?;
        let filter = F::plan(world, &mut access, true)?;
        let excluded = [
            world.register::<Disabled>().index as usize,
            world.register::<Prefab>().index as usize,
        ];
        if !F::INCLUDE {
            access.excluded.extend(excluded);
        }
        Ok(Self {
            world: world.id,
            data,
            filter,
            access,
            tables: Vec::new(),
            scanned: 0,
            revision: world.table_revision,
            last: Tick::from_raw(world.tick.raw().wrapping_sub(Tick::MAX_AGE)),
            last_elapsed: world.elapsed_ticks,
            excluded,
        })
    }

    /// Checked component borrows for this query.
    pub fn access(&self) -> &QueryAccess {
        &self.access
    }

    /// Refresh append-only matches, or rebuild them after table compaction.
    fn refresh(&mut self, w: &World) -> Result<(), QueryError> {
        if self.world != w.id {
            return Err(QueryError::ForeignWorld);
        }
        if self.revision != w.table_revision {
            self.tables.clear();
            self.scanned = 0;
            self.revision = w.table_revision;
        }
        if w.elapsed_ticks.wrapping_sub(self.last_elapsed) >= u64::from(Tick::MAX_AGE) {
            self.last = Tick::from_raw(w.tick.raw().wrapping_sub(Tick::MAX_AGE));
        } else {
            self.last.clamp(w.tick);
        }
        for i in self.scanned..w.tables.list.len() {
            let table = &w.tables.list[i];
            if !F::INCLUDE && self.excluded.iter().any(|&id| table.position(id).is_some()) {
                continue;
            }
            if D::matches(&self.data, &table.shape.dense, &table.shape.shared)
                && (!F::TABLE_ONLY || F::table(&self.filter, w, i, self.last) == Match::All)
            {
                self.tables.push(i);
            }
        }
        self.scanned = w.tables.list.len();
        Ok(())
    }

    /// Group the smallest required sparse set's live members by current table and row.
    fn candidates(&self, w: &World) -> Option<Candidates> {
        let (component, slots) = self
            .access
            .sparse
            .iter()
            .filter_map(|&id| Some((id, w.auxiliary.get(&id)?.sparse_slots()?)))
            .min_by_key(|(_, slots)| slots.len())?;
        // At high occupancy, row fetches are cheaper than grouping and sorting the same slots.
        if slots.len() >= w.len().div_ceil(2) {
            return None;
        }
        let mut tables = FxHashMap::<usize, Vec<usize>>::default();
        if let Some((&head, rest)) = slots.split_first() {
            let first = w.slots.get(head).unwrap().location;
            let mut rows = Vec::with_capacity(slots.len());
            rows.push(first.row as usize);
            for &slot in rest {
                let at = w.slots.get(slot).unwrap().location;
                if at.table == first.table {
                    rows.push(at.row as usize);
                } else {
                    tables
                        .entry(at.table as usize)
                        .or_default()
                        .push(at.row as usize);
                }
            }
            tables.insert(first.table as usize, rows);
        }
        for rows in tables.values_mut() {
            rows.sort_unstable();
        }
        Some(Candidates { component, tables })
    }

    /// Apply table predicates and any smallest-set sparse driver without borrowing values.
    #[inline(always)]
    fn select(&self, w: &World, i: usize, candidates: &mut Option<Candidates>) -> Option<Rows> {
        let entities = &w.tables.list[i].entities;
        if entities.is_empty() {
            return None;
        }
        let class = self.table_match(w, i);
        if class == Match::None {
            return None;
        }
        let rows = if let Some(groups) = candidates {
            let mut rows = groups.tables.remove(&i)?;
            if class == Match::Rows {
                let accepts = F::rows(&self.filter, w, i, self.last);
                rows.retain(|&r| accepts(r));
            }
            Rows::Some(rows)
        } else if class == Match::All {
            Rows::All
        } else {
            let accepts = F::rows(&self.filter, w, i, self.last);
            Rows::Some((0..entities.len()).filter(|&r| accepts(r)).collect())
        };
        if matches!(&rows,Rows::Some(rows) if rows.is_empty()) {
            return None;
        }
        Some(rows)
    }

    /// Freeze the exact readable or writable ranges before parallel batch publication.
    pub(in crate::world) fn selection(
        &mut self,
        world: &World,
        previous: &mut Option<std::sync::Arc<super::system::Selection>>,
    ) -> Result<std::sync::Arc<super::system::Selection>, QueryError> {
        self.refresh(world)?;
        if F::TABLE_ONLY
            && D::SLICES
            && self
                .access
                .required
                .iter()
                .all(|id| !world.auxiliary.contains_key(id))
        {
            return Ok(super::system::Selection::whole_tables(
                previous,
                world,
                &self.tables,
            ));
        }
        let mut selected = super::system::Selection::new(self.tables.len());
        let mut candidates = self.candidates(world);
        let driver = candidates.as_ref().map(|c| c.component);
        let required_aux: Vec<_> = self
            .access
            .required
            .iter()
            .filter(|&&id| Some(id) != driver)
            .filter_map(|k| world.auxiliary.get(k))
            .collect();
        for &table in &self.tables {
            if candidates.is_none() {
                let entities = &world.tables.list[table].entities;
                if entities.is_empty() {
                    continue;
                }
                let class = self.table_match(world, table);
                if class == Match::None {
                    continue;
                }
                if class == Match::All && required_aux.is_empty() {
                    selected.push(table, 0..entities.len());
                } else {
                    let accepts = F::rows(&self.filter, world, table, self.last);
                    selected.select_rows(table, entities.len(), |i| {
                        (class == Match::All || accepts(i))
                            && required_aux.iter().all(|s| s.row(entities[i]).is_some())
                    });
                }
                continue;
            }
            let Some(mut rows) = self.select(world, table, &mut candidates) else {
                continue;
            };
            let entities = &world.tables.list[table].entities;
            if !required_aux.is_empty() {
                let eligible =
                    |row: usize| required_aux.iter().all(|s| s.row(entities[row]).is_some());
                match &mut rows {
                    Rows::All => {
                        rows = Rows::Some((0..entities.len()).filter(|&r| eligible(r)).collect())
                    }
                    Rows::Some(indices) => indices.retain(|&r| eligible(r)),
                }
            }
            rows.ranges(entities.len(), |range| selected.push(table, range));
        }
        Ok(std::sync::Arc::new(selected))
    }

    /// Advance a successfully published scheduled invocation's independent cursor.
    pub(in crate::world) fn observed(&mut self, tick: Tick, elapsed: u64) {
        self.last = tick;
        self.last_elapsed = elapsed;
    }

    /// Signature predicates were already checked when the table entered this query's cache.
    #[inline]
    fn table_match(&self, w: &World, table: usize) -> Match {
        if F::TABLE_ONLY {
            Match::All
        } else {
            F::table(&self.filter, w, table, self.last)
        }
    }

    /// Visit read-only table projections without rebuilding per-table leases.
    #[inline]
    fn visit_shared(
        &mut self,
        w: &World,
        mut visit: impl for<'a> FnMut(D::Slice<'a>, usize),
    ) -> Result<(), QueryError> {
        self.refresh(w)?;
        {
            let slice = D::shared_slices(&self.data, w);
            for &table in &self.tables {
                let len = w.tables.list[table].entities.len();
                if len != 0 {
                    visit(slice(table).expect("matched dense families"), len);
                }
            }
        }
        self.observed(w.tick, w.elapsed_ticks);
        Ok(())
    }

    /// Apply table predicates and row-level filters before binding mutable fetches.
    #[inline(always)]
    fn visit_tables<const SLICES: bool>(
        &mut self,
        w: &mut World,
        workers: usize,
        mut visit: impl for<'a> FnMut(D::View<'a>, &'a [Entity], Rows),
    ) -> Result<(), QueryError> {
        self.refresh(w)?;
        let mut candidates = self.candidates(w);
        for &i in &self.tables {
            let Some(rows) = self.select(w, i, &mut candidates) else {
                continue;
            };
            if w.editing() && self.access.has_writes() {
                rows.ranges(w.tables.list[i].entities.len(), |range| {
                    for row in range {
                        self.access.touch_row(w, i, row);
                    }
                });
            }
            let split = workers > 1 && w.tables.list[i].entities.len() >= PARALLEL_ROWS;
            let (mut bindings, entities) =
                Bindings::new(w, i, &self.access, split.then_some(&rows));
            bindings.whole_slice = SLICES && matches!(rows, Rows::All);
            let view = D::bind(&self.data, &mut bindings);
            visit(view, entities, rows);
        }
        self.last = w.tick;
        self.last_elapsed = w.elapsed_ticks;
        Ok(())
    }

    /// Visit matching rows in the current world.
    #[inline(always)]
    pub fn each(
        &mut self,
        w: &mut World,
        mut visit: impl for<'r> FnMut(D::Item<'r>),
    ) -> Result<(), QueryError> {
        if D::SHARED_SLICES && F::TABLE_ONLY {
            return self.visit_shared(w, |slice, len| {
                D::dense_iter(slice, len).for_each(&mut visit)
            });
        }
        self.visit_tables::<false>(w, 1, |view, entities, rows| {
            each_row::<D>(view, entities, rows, &mut visit)
        })
    }

    /// Visit disjoint chunks in parallel, joining every worker before returning.
    pub fn par_each(
        &mut self,
        w: &mut World,
        visit: impl for<'r> Fn(D::Item<'r>) + Sync,
    ) -> Result<(), QueryError> {
        let workers = std::thread::available_parallelism().map_or(1, usize::from);
        self.par_each_with_workers(w, workers, visit)
    }

    /// Dispatch with a known worker budget, including on single-core test hosts. The world's
    /// pool runs the splits, so repeated calls reuse its threads.
    pub(super) fn par_each_with_workers(
        &mut self,
        w: &mut World,
        workers: usize,
        visit: impl for<'r> Fn(D::Item<'r>) + Sync,
    ) -> Result<(), QueryError> {
        let pool = std::sync::Arc::clone(&w.workers);
        let budget = Workers::all(&pool, workers);
        self.visit_tables::<false>(w, workers, |view, entities, rows| {
            parallel::<D, _>(view, entities, rows, budget, &visit)
        })
    }

    /// Visit contiguous matching runs. Sparse value projections have no table slices.
    pub fn each_slices(
        &mut self,
        w: &mut World,
        mut visit: impl for<'r> FnMut(D::Slice<'r>),
    ) -> Result<(), QueryError> {
        if D::SHARED_SLICES && F::TABLE_ONLY {
            return self.visit_shared(w, |slice, _| visit(slice));
        }
        if !D::SLICES {
            if self.world != w.id {
                return Err(QueryError::ForeignWorld);
            }
            return Err(QueryError::NotContiguous);
        }
        self.visit_tables::<true>(w, 1, |mut view, entities, rows| {
            rows.ranges(entities.len(), |range| {
                if let Some(slice) = D::slice(&mut view, entities, range) {
                    visit(slice);
                }
            });
        })
    }

    /// Visit matching live entities in caller order, including repeated handles.
    pub fn each_in(
        &mut self,
        w: &mut World,
        entities: &[Entity],
        mut visit: impl for<'r> FnMut(D::Item<'r>),
    ) -> Result<(), QueryError> {
        self.refresh(w)?;
        for &e in entities {
            let Some(live) = w.live(e) else { continue };
            let at = live.location;
            let t = at.table as usize;
            if self.tables.binary_search(&t).is_err()
                || !F::rows(&self.filter, w, t, self.last)(at.row as usize)
            {
                continue;
            }
            if w.editing() && self.access.has_writes() {
                self.access.touch_row(w, t, at.row as usize);
            }
            let (mut bindings, _) = Bindings::new(w, t, &self.access, None);
            bindings.point = Some((at.row as usize, e));
            let mut view = D::bind(&self.data, &mut bindings);
            if let Some(item) = D::row(&mut view, e, at.row as usize) {
                visit(item);
            }
        }
        self.last = w.tick;
        self.last_elapsed = w.elapsed_ticks;
        Ok(())
    }
}
