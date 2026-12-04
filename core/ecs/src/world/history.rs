//! Selective rollback frames, bound to one world and its exact entity incarnations.

use super::World;
use crate::record::RecordColumn;
use crate::table::Location;
use crate::{Component, ComponentId, Entity, Storage, WorldId};
use rustc_hash::{FxHashMap, FxHashSet};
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
    /// Component cells updated at the current change tick.
    pub written: usize,
    /// Original rows which retired or lost the selected component.
    pub skipped: usize,
}

/// One table's captured column, a `Copy` Rust column or a dense runtime record column, retained
/// independently of the world's allocations.
trait Saved: Send + Sync {
    /// Copy all values back into the original table in order.
    fn bulk(&self, world: &mut World, key: usize, table: usize);

    /// Restore a value whose original owner may now be in a different table.
    fn one(&self, world: &mut World, key: usize, old: usize, at: Location) -> bool;

    /// Overwrite these values with the live column of `table`, which has the same row count.
    fn refill(&mut self, world: &World, key: usize, table: usize);

    /// Number of captured rows.
    fn rows(&self) -> usize;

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
        changes.latest = world.change_tick;
        changes.written.fill(world.change_tick);
    }

    fn one(&self, world: &mut World, key: usize, old: usize, at: Location) -> bool {
        let Some(mut value) = world.dense_mut::<T>(at, key) else {
            return false;
        };
        *value = self[old];
        true
    }

    fn refill(&mut self, world: &World, key: usize, table: usize) {
        self.copy_from_slice(&world.tables.values.typed::<T>(key).unwrap()[table]);
    }

    fn rows(&self) -> usize {
        self.len()
    }

    fn bytes(&self) -> usize {
        std::mem::size_of_val(self.as_slice())
    }
}

impl Saved for RecordColumn {
    fn bulk(&self, world: &mut World, key: usize, table: usize) {
        let column = world.tables.values.records_mut(key, table);
        for row in 0..self.len() {
            column.row_mut(row).copy_from(self.row(row));
        }
        let owner = &mut world.tables.list[table];
        owner.uniform_spawn = None;
        let column = owner.position(key).expect("captured column");
        let changes = &mut owner.columns[column].changes;
        changes.latest = world.change_tick;
        changes.written.fill(world.change_tick);
    }

    fn one(&self, world: &mut World, key: usize, old: usize, at: Location) -> bool {
        let owner = world.tables.list[at.table as usize].entities[at.row as usize];
        world.update_record(owner, key, |row| {
            row.copy_from(self.row(old));
            true
        }) == Some(true)
    }

    fn refill(&mut self, world: &World, key: usize, table: usize) {
        let records = world.tables.values.records(key).expect("a record family");
        self.refill_from(records.table(table).expect("a captured table"));
    }

    fn rows(&self) -> usize {
        self.len()
    }

    fn bytes(&self) -> usize {
        self.footprint()
    }
}

/// Enrolled component and its typed allocation operation.
struct Track {
    /// World-qualified registry index after enrollment.
    key: usize,
    /// Copy only the selected component's column of one table: its `Copy` values or records.
    capture: fn(&World, usize, usize) -> Arc<dyn Saved>,
    /// A runtime record's declaration count at the latest record; `None` for a Rust type.
    epoch: Option<u32>,
}

/// One component's values and the family revision at capture.
struct Cells {
    /// Index into the world's component registry.
    key: usize,
    /// Exclusive family grants invalidate reuse even within a single tick.
    revision: u64,
    /// A runtime record's declaration count at capture; `None` for a Rust type. Cells of an
    /// earlier declaration are skipped on restore.
    epoch: Option<u32>,
    /// May be shared across several frames if values were never exposed for mutation.
    values: Arc<dyn Saved>,
}

impl Cells {
    /// Whether the cells hold rows of the component's current declaration: always for a Rust
    /// type; for a runtime record, only cells captured since its latest redeclaration.
    fn current(&self, world: &World) -> bool {
        self.epoch
            .is_none_or(|epoch| world.registry.entry(self.key).epoch() == epoch)
    }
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

/// Uniquely owned value buffers of dropped frames, held to receive later captures in place.
/// No frame reads them, so which one is refilled or released never affects a result.
#[derive(Default)]
struct Spares {
    /// Buffers by component key and row count. Emptied stacks keep their capacity.
    buffers: FxHashMap<(usize, usize), Vec<Arc<dyn Saved>>>,
    /// Buffers held across all stacks.
    held: usize,
}

impl Spares {
    /// Keep each buffer of a dropped frame that no retained frame shares.
    fn recycle(&mut self, frame: Frame) {
        for group in frame.groups {
            for mut cell in group.cells {
                if Arc::get_mut(&mut cell.values).is_some() {
                    let rows = cell.values.rows();
                    self.buffers
                        .entry((cell.key, rows))
                        .or_default()
                        .push(cell.values);
                    self.held += 1;
                }
            }
        }
    }

    /// The live column of `table`: a refilled spare of the same component and row count, or a
    /// fresh capture after one held spare is released, so a capture never adds to what is held.
    fn capture(&mut self, world: &World, track: &Track, table: usize) -> Arc<dyn Saved> {
        let rows = world.tables.list[table].entities.len();
        if let Some(mut values) = self.buffers.get_mut(&(track.key, rows)).and_then(Vec::pop) {
            self.held -= 1;
            Arc::get_mut(&mut values)
                .expect("a spare is uniquely owned")
                .refill(world, track.key, table);
            return values;
        }
        if self.held > 0
            && let Some(stack) = self.buffers.values_mut().find(|s| !s.is_empty())
        {
            stack.pop();
            self.held -= 1;
        }
        (track.capture)(world, track.key, table)
    }

    /// Release every buffer of component `key`, whose values changed layout.
    fn release(&mut self, key: usize) {
        let held = &mut self.held;
        self.buffers.retain(|&(owner, _), stack| {
            if owner == key {
                *held -= stack.len();
            }
            owner != key
        });
    }

    /// Release buffers beyond `limit`, and emptied stacks once they outnumber twice the limit.
    fn trim(&mut self, limit: usize) {
        for stack in self.buffers.values_mut() {
            if self.held <= limit {
                break;
            }
            let released = (self.held - limit).min(stack.len());
            stack.truncate(stack.len() - released);
            self.held -= released;
        }
        if self.buffers.len() > 2 * limit {
            self.buffers.retain(|_, stack| !stack.is_empty());
        }
    }
}

/// Fixed-capacity history of selected dense components in one world: `Copy` Rust components and
/// runtime records.
pub struct History {
    /// Maximum number of simulation frames retained.
    capacity: usize,
    /// Bound at first successful enrollment.
    world: Option<WorldId>,
    /// Stable enrollment order.
    tracks: Vec<Track>,
    /// Ascending simulation frames.
    frames: VecDeque<Frame>,
    /// Buffers of dropped frames awaiting refill.
    spare: Spares,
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
            spare: Spares::default(),
        })
    }

    /// Enroll a plain dense component before recording. Returns false for repeated enrollment.
    pub fn track<T: Component + Copy>(&mut self, world: &mut World) -> Result<bool, HistoryError> {
        self.check_open(world)?;
        if T::MANAGED || T::STORAGE != Storage::Dense {
            return Err(HistoryError("history requires writable dense components"));
        }
        let key = world
            .prepare::<T>()
            .map_err(|_| HistoryError("invalid component registration"))?;
        Ok(self.enroll(
            world,
            Track {
                key,
                capture: |w, key, table| {
                    Arc::new(w.tables.values.typed::<T>(key).unwrap()[table].clone())
                },
                epoch: None,
            },
        ))
    }

    /// Enroll a dense runtime record of `world` before recording, as `track` enrolls a Rust
    /// type. Returns false for repeated enrollment. Cells recorded before the record is
    /// redeclared or retired are skipped on restore and counted in `RestoreReport::skipped`.
    pub fn track_id(&mut self, world: &mut World, id: ComponentId) -> Result<bool, HistoryError> {
        self.check_open(world)?;
        let Some((_, Storage::Dense)) = world.record_layout(id) else {
            return Err(HistoryError("history requires a dense runtime record"));
        };
        let key = id.index as usize;
        Ok(self.enroll(
            world,
            Track {
                key,
                capture: |w, key, table| {
                    let records = w.tables.values.records(key).expect("a record family");
                    Arc::new(records.table(table).expect("a captured table").clone())
                },
                epoch: Some(world.registry.entry(key).epoch()),
            },
        ))
    }

    /// Refuse an enrollment from another world or after the first recording.
    fn check_open(&self, world: &World) -> Result<(), HistoryError> {
        if self.world.is_some_and(|owner| owner != world.id) {
            return Err(HistoryError("history belongs to another world"));
        }
        if !self.frames.is_empty() {
            return Err(HistoryError("history selection is frozen after recording"));
        }
        Ok(())
    }

    /// Bind the history to `world` and add `track`; false when its component is already
    /// enrolled.
    fn enroll(&mut self, world: &World, track: Track) -> bool {
        if self.tracks.iter().any(|t| t.key == track.key) {
            return false;
        }
        self.world = Some(world.id);
        self.tracks.push(track);
        true
    }

    /// Record a frame. Recording at an earlier number replaces that frame and its successors.
    /// Buffers of discarded frames that no retained frame shares receive later captures.
    pub fn record(&mut self, world: &World, number: u64) -> Result<(), HistoryError> {
        if self.world != Some(world.id) {
            return Err(HistoryError("history has no selection for this world"));
        }
        let keep = self.frames.partition_point(|f| f.number < number);
        for frame in self.frames.split_off(keep) {
            self.spare.recycle(frame);
        }
        // A redeclared record's spare buffers hold rows of its earlier layout.
        for track in &mut self.tracks {
            if let Some(epoch) = &mut track.epoch {
                let current = world.registry.entry(track.key).epoch();
                if *epoch != current {
                    *epoch = current;
                    self.spare.release(track.key);
                }
            }
        }
        // A full ring evicts its front before capture, unless the front is the frame the new
        // one shares from, which only a ring of one has.
        if self.frames.len() == self.capacity && self.capacity > 1 {
            let front = self.frames.pop_front().expect("a full ring has a front");
            self.spare.recycle(front);
        }
        let previous = self
            .frames
            .back()
            .filter(|f| f.epoch == world.table_revision);
        let mut groups = Vec::new();
        let mut frame_cells = 0;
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
                    .map_or_else(|| self.spare.capture(world, t, i), |c| c.values.clone());
                cells.push(Cells {
                    key: t.key,
                    revision,
                    epoch: t.epoch,
                    values,
                });
            }
            if !cells.is_empty() {
                frame_cells += cells.len();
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
        // A ring of one evicts the frame just shared from, so its shared columns are skipped.
        let evicted = (self.frames.len() == self.capacity)
            .then(|| self.frames.pop_front())
            .flatten();
        self.frames.push_back(Frame {
            number,
            epoch: world.table_revision,
            groups,
        });
        if let Some(front) = evicted {
            self.spare.recycle(front);
        }
        // At rest the ring and the pool hold at most the cells of a full ring and one more frame.
        self.spare
            .trim((self.capacity + 1 - self.frames.len()) * frame_cells);
        Ok(())
    }

    /// Restore a retained frame at the change tick. New or recycled rows keep their current values.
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
                    if c.current(world) {
                        c.values.bulk(world, c.key, g.table);
                        report.written += g.owners.len();
                    } else {
                        report.skipped += g.owners.len();
                    }
                }
            } else {
                for (row, &e) in g.owners.iter().enumerate() {
                    let Some(live) = world.live(e) else {
                        report.skipped += g.cells.len();
                        continue;
                    };
                    for c in &g.cells {
                        if c.current(world) && c.values.one(world, c.key, row, live.location) {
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
