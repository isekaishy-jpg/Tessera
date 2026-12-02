//! Query descriptors, validated access and world-bound table plans.

use super::World;
use crate::entity::WorldId;
use crate::{Component, ComponentId, Entity, StorageError, Tick};
use smallvec::SmallVec;
use std::fmt;
use std::marker::PhantomData;

mod binding;
mod data;
mod execution;
mod filter;
mod slice;
pub(in crate::world) mod system;
mod traversal;
pub use system::Query;
pub use traversal::{Inherit, InheritedSlice, Up};
#[cfg(test)]
#[path = "../../tests/boundaries/query_ticks.rs"]
mod tick_tests;
pub use data::QueryData;
pub use filter::{Added, Changed, Enabled, IncludeDisabled, Or, QueryFilter, With, Without};
pub use slice::{SliceMut, SliceOrigin, SliceRef};

/// Dense marker excluding an entity from ordinary queries.
#[derive(Clone, Copy, Debug, Default)]
pub struct Disabled;
impl Component for Disabled {}

/// Prefab definitions are excluded from ordinary gameplay queries.
#[derive(Clone, Copy, Debug, Default)]
pub struct Prefab;
impl Component for Prefab {}

/// Return whether a row owns T without borrowing its value.
pub struct Has<T>(PhantomData<fn() -> T>);

/// Query construction or execution failed before invoking a row callback.
#[derive(Debug, Eq, PartialEq)]
pub enum QueryError {
    /// A mutable value borrow conflicts with another term in this query.
    Alias(&'static str),
    /// Component registration rejected the specified storage policy.
    Storage(StorageError),
    /// This state was prepared for a different world.
    ForeignWorld,
    /// This data shape cannot expose contiguous slices.
    NotContiguous,
    /// Enabled requires a packed toggle type.
    ExpectedToggle(&'static str),
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Alias(t) => write!(f, "overlapping query access to {t}"),
            Self::Storage(e) => e.fmt(f),
            Self::ForeignWorld => f.write_str("query belongs to another world"),
            Self::NotContiguous => f.write_str("query terms cannot yield table slices"),
            Self::ExpectedToggle(t) => write!(f, "{t} is not a toggle component"),
        }
    }
}
impl std::error::Error for QueryError {}
impl From<StorageError> for QueryError {
    fn from(value: StorageError) -> Self {
        Self::Storage(value)
    }
}

/// World-local component access of a prepared query.
#[derive(Clone)]
pub struct QueryAccess {
    /// Descriptor namespace for this access declaration.
    world: WorldId,
    /// Immutable component data.
    reads: SmallVec<[usize; 8]>,
    /// Immutable families read at graph targets outside the source row selection.
    across: SmallVec<[usize; 2]>,
    /// Exclusive component data including tracking.
    writes: SmallVec<[usize; 4]>,
    /// Membership needed as a data result.
    has: SmallVec<[usize; 4]>,
    /// Required sparse components eligible to drive traversal.
    sparse: SmallVec<[usize; 4]>,
    /// Filters inspecting change metadata.
    stamps: SmallVec<[usize; 4]>,
    /// Types required by every branch of the query.
    required: SmallVec<[usize; 4]>,
    /// Types excluded by every branch of the query.
    excluded: SmallVec<[usize; 4]>,
    /// Dense value terms by increasing descriptor: what a table binding borrows.
    dense: SmallVec<[(usize, Mode); 8]>,
    /// Whether any value or membership term lives in sparse or toggle storage.
    aux: bool,
}

/// How a table binding borrows one dense descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Mode {
    /// Shared, from the bound table only.
    Read,
    /// Shared, from the bound table or, for graph traversal, from any table of the family.
    Across,
    /// Exclusive, with change tracking. Validation keeps it the only term of its descriptor.
    Write,
}

impl QueryAccess {
    /// Empty access declaration bound to its descriptor catalogue.
    fn new(world: WorldId) -> Self {
        Self {
            world,
            reads: Default::default(),
            across: Default::default(),
            writes: Default::default(),
            has: Default::default(),
            sparse: Default::default(),
            stamps: Default::default(),
            required: Default::default(),
            excluded: Default::default(),
            dense: Default::default(),
            aux: false,
        }
    }

    /// Record how a dense term is bound, keeping the widest mode of a repeated descriptor.
    fn project(&mut self, id: usize, mode: Mode) {
        match self.dense.binary_search_by_key(&id, |&(key, _)| key) {
            Ok(at) => self.dense[at].1 = self.dense[at].1.max(mode),
            Err(at) => self.dense.insert(at, (id, mode)),
        }
    }

    /// Record a term of storage policy `T::STORAGE`: dense terms join the projection.
    fn bind_term<T: Component>(&mut self, id: usize, mode: Mode) {
        if T::STORAGE == crate::Storage::Dense {
            self.project(id, mode);
        } else {
            self.aux = true;
        }
    }

    /// True for immutable value or change-metadata reads of this descriptor.
    pub fn reads(&self, component: ComponentId) -> bool {
        let id = component.index as usize;
        component.world == self.world && (self.reads.contains(&id) || self.stamps.contains(&id))
    }

    /// Whether row membership remains stable while systems change component values.
    pub(in crate::world) fn stable_selection(&self) -> bool {
        self.stamps.is_empty()
    }

    /// Save an admitted row only when a mutable projection owns an actual cell.
    fn touch_row(&self, w: &mut World, table: usize, row: usize) {
        let t = &w.tables.list[table];
        let e = t.entities[row];
        let present = |id: &usize| {
            t.position(*id).is_some() || w.auxiliary.get(id).is_some_and(|s| s.row(e).is_some())
        };
        if self
            .required
            .iter()
            .all(|id| w.auxiliary.get(id).is_none_or(|s| s.row(e).is_some()))
            && self.writes.iter().any(present)
        {
            w.touch(e);
        }
    }

    /// Whether any projected value is exclusive.
    pub(in crate::world) fn has_writes(&self) -> bool {
        !self.writes.is_empty()
    }

    /// Actual value types whose selected rows may not be borrowed simultaneously.
    pub(in crate::world) fn value_overlap(&self, other: &Self) -> bool {
        self.writes
            .iter()
            .any(|id| other.reads.contains(id) || other.writes.contains(id))
            || other.writes.iter().any(|id| self.reads.contains(id))
    }

    /// True for an exclusive value borrow of this descriptor.
    pub fn writes(&self, component: ComponentId) -> bool {
        component.world == self.world && self.writes.contains(&(component.index as usize))
    }

    /// Check for overlapping value or tick access on potentially matching entities.
    /// Conjunctions prove disjointness. OR predicates conservatively permit overlap.
    pub fn conflicts(&self, other: &Self) -> bool {
        if self.across_conflicts(other) {
            return true;
        }
        if self.world != other.world
            || self.required.iter().any(|id| other.excluded.contains(id))
            || other.required.iter().any(|id| self.excluded.contains(id))
        {
            return false;
        }
        self.writes.iter().any(|id| {
            other.reads.contains(id) || other.stamps.contains(id) || other.writes.contains(id)
        }) || other
            .writes
            .iter()
            .any(|id| self.reads.contains(id) || self.stamps.contains(id))
    }

    /// A row filter cannot make a source's ancestor disjoint from another writer.
    pub(in crate::world) fn across_conflicts(&self, other: &Self) -> bool {
        self.world == other.world
            && (self.across.iter().any(|id| other.writes.contains(id))
                || other.across.iter().any(|id| self.writes.contains(id)))
    }

    /// Declare an unrestricted shared read of T for relationship traversal.
    fn global<T: Component>(&mut self, w: &mut World) -> Result<usize, QueryError> {
        let id = self.value::<T>(w, false, false)?;
        if !self.across.contains(&id) {
            self.across.push(id);
        }
        self.bind_term::<T>(id, Mode::Across);
        Ok(id)
    }

    /// Record a typed value borrow and reject overlapping mutable access immediately.
    fn value<T: Component>(
        &mut self,
        world: &mut World,
        write: bool,
        required: bool,
    ) -> Result<usize, QueryError> {
        let id = if write {
            world.prepare_writable::<T>()?
        } else {
            world.prepare::<T>()?
        };
        if self.writes.contains(&id) || (write && self.reads.contains(&id)) {
            return Err(QueryError::Alias(std::any::type_name::<T>()));
        }
        if write {
            self.writes.push(id);
        } else if !self.reads.contains(&id) {
            self.reads.push(id);
        }
        self.bind_term::<T>(id, if write { Mode::Write } else { Mode::Read });
        if required && !self.required.contains(&id) {
            self.required.push(id);
        }
        if required && T::STORAGE == crate::Storage::Sparse && !self.sparse.contains(&id) {
            self.sparse.push(id);
        }
        Ok(id)
    }
}

/// Reusable tuple and filter plan tied to the originating world.
pub struct QueryState<D: QueryData, F: QueryFilter = ()> {
    /// World provenance for all component and table indices.
    world: WorldId,
    /// Prepared data terms and filters.
    data: D::Plan,
    /// Prepared row and table predicates.
    filter: F::Plan,
    /// Checked component access.
    access: QueryAccess,
    /// Table indices retained until compaction.
    tables: Vec<usize>,
    /// Number of table signatures processed.
    scanned: usize,
    /// Compaction revision of the cached table list.
    revision: u64,
    /// Change cursor for this particular query.
    last: Tick,
    /// Extended time of the last successful run.
    last_elapsed: u64,
    /// Default exclusions by world-local type index.
    excluded: [usize; 2],
}
