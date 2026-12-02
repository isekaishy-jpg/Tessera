//! Selective rollback frames, bound to one world and its exact entity incarnations.

use super::World;
use crate::entity::WorldId;
use crate::table::Location;
use crate::{Component, Entity, Storage};
use rustc_hash::FxHashSet;
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

/// Name a violated rollback or editor-history precondition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryError(pub(crate) &'static str);

impl fmt::Display for HistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for HistoryError {}

/// Number of selected component values restored and values whose original owners are absent.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RestoreReport {
    /// Component cells updated at the current live tick.
    pub written: usize,
    /// Original rows which retired or lost the selected component.
    pub skipped: usize,
}

/// Actual Rust values retained independently of the world's allocations.
trait Saved: Send + Sync {
    /// Copy all values back into the original table in order.
    fn bulk(&self, world: &mut World, key: usize, table: usize);

    /// Restore a value whose original owner may now be in a different table.
    fn one(&self, world: &mut World, key: usize, old: usize, at: Location) -> bool;

    /// Inline payload size of this captured allocation.
    fn bytes(&self) -> usize;
}

impl<T: Component + Copy> Saved for Vec<T> {
    fn bulk(&self, world: &mut World, key: usize, table: usize) {
        let values = world.tables.values.typed_mut::<T>(key, table);
        values.copy_from_slice(self);
        let owner = &mut world.tables.list[table];
        owner.uniform_spawn = None;
        let column = owner.position(key).expect("captured column");
        let changes = &mut owner.columns[column].changes;
        changes.latest = world.tick;
        changes.written.fill(world.tick);
    }

    fn one(&self, world: &mut World, key: usize, old: usize, at: Location) -> bool {
        let Some(mut value) = world.dense_mut::<T>(at, key) else {
            return false;
        };
        *value = self[old];
        true
    }

    fn bytes(&self) -> usize {
        std::mem::size_of_val(self.as_slice())
    }
}

/// Enrolled component and its typed allocation operation.
struct Track {
    /// World-qualified registry index after enrollment.
    key: usize,
    /// Clone only the selected, contiguous Copy values for one table.
    capture: fn(&World, usize, usize) -> Arc<dyn Saved>,
}

/// One component's values and the family revision at capture.
struct Cells {
    /// Index into the world's component registry.
    key: usize,
    /// Exclusive family grants invalidate reuse even within a single tick.
    revision: u64,
    /// May be shared across several frames if values were never exposed for mutation.
    values: Arc<dyn Saved>,
}

/// Table row order shared across columns and across frames with the same physical layout.
struct Group {
    /// Physical table at the recorded epoch.
    table: usize,
    /// Detect same-length row swaps, destruction and reactivation.
    revision: u64,
    /// World-qualified incarnations used on the fallback path.
    owners: Arc<[Entity]>,
    /// Selected columns actually present in the table.
    cells: Vec<Cells>,
}

/// The independently restorable data for one simulation frame.
struct Frame {
    /// Caller-supplied simulation frame number.
    number: u64,
    /// World table directory epoch.
    epoch: u64,
    /// Groups sorted by table for linear discovery and ordered restore.
    groups: Vec<Group>,
}

/// Fixed-capacity history of selected plain dense components in one world.
pub struct History {
    /// Maximum number of simulation frames retained.
    capacity: usize,
    /// Bound at first successful enrollment.
    world: Option<WorldId>,
    /// Stable enrollment order.
    tracks: Vec<Track>,
    /// Ascending simulation frames.
    frames: VecDeque<Frame>,
}

impl History {
    /// Create an empty rollback ring. A zero capacity cannot retain a frame.
    pub fn new(capacity: usize) -> Result<Self, HistoryError> {
        if capacity == 0 {
            return Err(HistoryError("history needs a positive capacity"));
        }
        Ok(Self {
            capacity,
            world: None,
            tracks: Vec::new(),
            frames: VecDeque::new(),
        })
    }

    /// Enroll a plain dense component before recording. Returns false for repeated enrollment.
    pub fn track<T: Component + Copy>(&mut self, world: &mut World) -> Result<bool, HistoryError> {
        if self.world.is_some_and(|id| id != world.id) {
            return Err(HistoryError("history belongs to another world"));
        }
        if !self.frames.is_empty() {
            return Err(HistoryError("history selection is frozen after recording"));
        }
        if T::MANAGED || T::STORAGE != Storage::Dense {
            return Err(HistoryError("history requires writable dense components"));
        }
        let key = world
            .prepare::<T>()
            .map_err(|_| HistoryError("invalid component registration"))?;
        if self.tracks.iter().any(|t| t.key == key) {
            return Ok(false);
        }
        self.world = Some(world.id);
        self.tracks.push(Track {
            key,
            capture: |w, key, table| {
                Arc::new(w.tables.values.typed::<T>(key).unwrap()[table].clone())
            },
        });
        Ok(true)
    }

    /// Record a frame. Recording at an earlier number replaces that frame and its successors.
    pub fn record(&mut self, world: &World, number: u64) -> Result<(), HistoryError> {
        if self.world != Some(world.id) {
            return Err(HistoryError("history has no selection for this world"));
        }
        let keep = self.frames.partition_point(|f| f.number < number);
        let previous = keep
            .checked_sub(1)
            .and_then(|i| self.frames.get(i))
            .filter(|f| f.epoch == world.table_revision);
        let mut groups = Vec::new();
        for (i, table) in world.tables.list.iter().enumerate() {
            if table.entities.is_empty() {
                continue;
            }
            let old = previous
                .and_then(|f| {
                    f.groups
                        .binary_search_by_key(&i, |g| g.table)
                        .ok()
                        .map(|n| &f.groups[n])
                })
                .filter(|g| g.revision == table.row_revision);
            let mut cells = Vec::new();
            for t in &self.tracks {
                if table.position(t.key).is_none() {
                    continue;
                }
                let revision = world.tables.values.entry(t.key).revision;
                let values = old
                    .and_then(|g| g.cells.get(cells.len()))
                    .filter(|c| c.key == t.key && c.revision == revision)
                    .map_or_else(|| (t.capture)(world, t.key, i), |c| c.values.clone());
                cells.push(Cells {
                    key: t.key,
                    revision,
                    values,
                });
            }
            if !cells.is_empty() {
                let owners = old.map_or_else(
                    || Arc::from(table.entities.as_slice()),
                    |g| g.owners.clone(),
                );
                groups.push(Group {
                    table: i,
                    revision: table.row_revision,
                    owners,
                    cells,
                });
            }
        }
        self.frames.truncate(keep);
        if self.frames.len() == self.capacity {
            self.frames.pop_front();
        }
        self.frames.push_back(Frame {
            number,
            epoch: world.table_revision,
            groups,
        });
        Ok(())
    }

    /// Restore a retained frame at the live tick. New or recycled rows keep their current values.
    pub fn restore(&self, world: &mut World, number: u64) -> Result<RestoreReport, HistoryError> {
        if self.world != Some(world.id) {
            return Err(HistoryError("history belongs to another world"));
        }
        let i = self
            .frames
            .binary_search_by_key(&number, |f| f.number)
            .map_err(|_| HistoryError("frame is not retained"))?;
        let frame = &self.frames[i];
        let mut report = RestoreReport::default();
        for g in &frame.groups {
            if world.editing() {
                for &e in g.owners.iter() {
                    if let Some(live) = world.live(e)
                        && g.cells.iter().any(|c| {
                            world.tables.list[live.location.table as usize]
                                .position(c.key)
                                .is_some()
                        })
                    {
                        world.touch(e);
                    }
                }
            }
            if world.table_revision == frame.epoch
                && world.tables.list[g.table].row_revision == g.revision
            {
                for c in &g.cells {
                    c.values.bulk(world, c.key, g.table);
                }
                report.written += g.cells.len() * g.owners.len();
            } else {
                for (row, &e) in g.owners.iter().enumerate() {
                    let Some(live) = world.live(e) else {
                        report.skipped += g.cells.len();
                        continue;
                    };
                    for c in &g.cells {
                        if c.values.one(world, c.key, row, live.location) {
                            report.written += 1;
                        } else {
                            report.skipped += 1;
                        }
                    }
                }
            }
        }
        Ok(report)
    }

    /// Bytes of retained value and owner arrays, counting allocations shared across frames once.
    pub fn bytes(&self) -> usize {
        let mut seen = FxHashSet::default();
        let mut total = 0;
        for g in self.frames.iter().flat_map(|f| &f.groups) {
            if seen.insert(g.owners.as_ptr().cast::<()>()) {
                total += std::mem::size_of_val(g.owners.as_ref());
            }
            for c in &g.cells {
                if seen.insert(Arc::as_ptr(&c.values).cast::<()>()) {
                    total += c.values.bytes();
                }
            }
        }
        total
    }
}
