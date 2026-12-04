//! World-owned undo steps retain exact incarnations until the last referencing step is forgotten.

use super::{HistoryError, World};
use crate::Entity;
use crate::entity::Pool;
use crate::reflect::Record;
use image::Row;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::{HashMap, HashSet, VecDeque};

#[cfg(test)]
#[path = "../../tests/boundaries/undo_capture.rs"]
mod capture_tests;

#[cfg(test)]
#[path = "../../tests/boundaries/undo_retirement.rs"]
mod retirement_tests;

mod image;

/// Committed edits kept across undo and redo until [`World::set_undo_capacity`] changes it.
const DEFAULT_CAPACITY: usize = 64;

/// A deterministic first-touch sequence with one earlier state for each owner.
#[derive(Default)]
pub(super) struct Step {
    /// Entry positions for membership and prospective-state checks.
    indices: FxHashMap<Entity, usize>,
    /// None denotes the state before creation of this incarnation.
    rows: Vec<(Entity, Option<Row>)>,
}

impl Step {
    /// Add an entity not previously captured in this edit.
    fn insert(&mut self, e: Entity, row: Option<Row>) {
        self.indices.insert(e, self.rows.len());
        self.rows.push((e, row));
    }
}

/// Editor-only state. A world clone starts a separate history.
pub(super) struct Journal {
    /// In-progress transaction.
    active: Option<Step>,
    /// Oldest retained edits precede newer ones.
    undo: VecDeque<Step>,
    /// Future edits, with the next reapplicable one last.
    redo: Vec<Step>,
    /// Number of independent steps retaining each incarnation.
    pins: FxHashMap<Entity, usize>,
    /// Pinned entities absent from the live allocator.
    dead: FxHashSet<Entity>,
    /// Number of committed edits kept across undo and redo.
    limit: usize,
}

impl Default for Journal {
    fn default() -> Self {
        Self {
            active: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            pins: FxHashMap::default(),
            dead: FxHashSet::default(),
            limit: DEFAULT_CAPACITY,
        }
    }
}

impl Journal {
    /// Pin an incarnation and retain its pre-edit image.
    fn remember(&mut self, owner: Entity, before: Option<Row>) {
        *self.pins.entry(owner).or_default() += 1;
        self.active.as_mut().unwrap().insert(owner, before);
    }

    /// Reconcile all removed steps while their potentially panicking payloads are still held.
    fn unpin_steps<'a>(&mut self, steps: impl IntoIterator<Item = &'a Step>, pool: &mut Pool) {
        for step in steps {
            for &(e, _) in &step.rows {
                self.unpin(e, pool);
            }
        }
    }

    /// Recycle a retired slot when no surviving step references its generation.
    fn unpin(&mut self, e: Entity, pool: &mut Pool) {
        let n = self.pins.get_mut(&e).expect("pinned edit row");
        *n -= 1;
        if *n == 0 {
            self.pins.remove(&e);
            if self.dead.remove(&e) {
                pool.recycle(e);
            }
        }
    }

    /// Keep retired shared value IDs available to every retained image during compaction.
    pub(super) fn keep_keys(&self, live: &mut HashMap<usize, HashSet<usize>>) {
        for image in self.images() {
            for &(id, key) in &image.shape.shared {
                live.entry(id).or_default().insert(key);
            }
        }
    }

    /// Every retained row image: the open edit's, then undo's, then redo's, each in step order.
    fn images(&self) -> impl Iterator<Item = &Row> {
        self.active
            .iter()
            .chain(&self.undo)
            .chain(&self.redo)
            .flat_map(|step| step.rows.iter().filter_map(|(_, row)| row.as_ref()))
    }

    /// Every retained row image exclusively, in the order of [`Journal::images`].
    fn images_mut(&mut self) -> impl Iterator<Item = &mut Row> {
        self.active
            .iter_mut()
            .chain(&mut self.undo)
            .chain(&mut self.redo)
            .flat_map(|step| step.rows.iter_mut().filter_map(|(_, row)| row.as_mut()))
    }
}

/// Which stack owns the requested transition.
#[derive(Clone, Copy)]
enum Action {
    /// Walk back a committed edit.
    Undo,
    /// Reapply the next edit on the same branch.
    Redo,
    /// Roll back the pending editor transaction.
    Cancel,
}

impl World {
    /// Open an edit. Entity changes made by ordinary world APIs are captured on first touch.
    pub fn begin_undo(&mut self) -> Result<(), HistoryError> {
        let journal = self.journal.get_or_insert_with(Default::default);
        if journal.active.is_some() {
            return Err(HistoryError("an edit is already open"));
        }
        journal.active = Some(Step::default());
        Ok(())
    }

    /// Commit an edit and return the number of touched entities. Empty edits preserve redo.
    pub fn end_undo(&mut self) -> Result<usize, HistoryError> {
        let journal = self
            .journal
            .as_mut()
            .ok_or(HistoryError("no edit is open"))?;
        let step = journal
            .active
            .take()
            .ok_or(HistoryError("no edit is open"))?;
        let n = step.rows.len();
        if n != 0 {
            let redo = std::mem::take(&mut journal.redo);
            journal.undo.push_back(step);
            let oldest =
                (journal.undo.len() > journal.limit).then(|| journal.undo.pop_front().unwrap());
            journal.unpin_steps(redo.iter().chain(&oldest), self.pool.exclusive());
        }
        Ok(n)
    }

    /// Set the maximum number of committed edits. The default is 64.
    pub fn set_undo_capacity(&mut self, limit: usize) -> Result<(), HistoryError> {
        if limit == 0 {
            return Err(HistoryError("undo capacity must be positive"));
        }
        let j = self.journal.get_or_insert_with(Default::default);
        j.limit = limit;
        let excess = (j.undo.len() + j.redo.len()).saturating_sub(limit);
        let from_undo = j.undo.len().min(excess);
        let mut retired: Vec<_> = j.undo.drain(..from_undo).collect();
        retired.extend(j.redo.drain(..excess - from_undo));
        j.unpin_steps(&retired, self.pool.exclusive());
        Ok(())
    }

    /// Discard committed undo and redo steps. An open edit must be ended or canceled first.
    pub fn clear_undo(&mut self) -> Result<(), HistoryError> {
        if self.editing() {
            return Err(HistoryError("an edit is still open"));
        }
        if let Some(mut j) = self.journal.take() {
            let undo = std::mem::take(&mut j.undo);
            let redo = std::mem::take(&mut j.redo);
            j.unpin_steps(undo.iter().chain(&redo), self.pool.exclusive());
            if j.limit != DEFAULT_CAPACITY {
                self.journal = Some(j);
            }
        }
        Ok(())
    }

    /// Apply the last committed inverse and retain its redo step. Returns false at the boundary.
    pub fn undo(&mut self) -> Result<bool, HistoryError> {
        self.apply_history(Action::Undo)
    }

    /// Reapply the next undone edit and retain its inverse.
    pub fn redo(&mut self) -> Result<bool, HistoryError> {
        self.apply_history(Action::Redo)
    }

    /// Restore and discard the current open edit without disturbing earlier redo.
    pub fn cancel_undo(&mut self) -> Result<bool, HistoryError> {
        self.apply_history(Action::Cancel)
    }

    /// A fast guard on mutation paths which perform additional work only during an edit.
    #[inline]
    pub(super) fn editing(&self) -> bool {
        self.journal.as_ref().is_some_and(|j| j.active.is_some())
    }

    /// Incarnations retained by undo steps, or `None` without a journal.
    pub(super) fn pins(&self) -> Option<&FxHashMap<Entity, usize>> {
        Some(&self.journal.as_ref()?.pins)
    }

    /// Save the transaction length before a fallible, single-row reflection grant.
    pub(super) fn edit_checkpoint(&self) -> Option<usize> {
        Some(self.journal.as_ref()?.active.as_ref()?.rows.len())
    }

    /// A rejected reflected assignment made no mutation. Preserve any earlier capture of the row.
    pub(super) fn reject_grant(&mut self, e: Entity, checkpoint: Option<usize>) {
        let Some(len) = checkpoint else { return };
        let journal = self.journal.as_mut().unwrap();
        let step = journal.active.as_mut().unwrap();
        if step.rows.len() != len {
            let (owner, retired) = step.rows.pop().unwrap();
            assert_eq!(owner, e);
            step.indices.remove(&e);
            journal.unpin(e, self.pool.exclusive());
            drop(retired);
        }
    }

    /// Retain the earlier row once. Capturing a user Clone completes before recording the key.
    #[inline]
    pub(super) fn touch(&mut self, e: Entity) {
        if self.editing() {
            self.capture_edit(e);
        }
    }

    /// Slow path shared by scalar and batch mutation.
    #[cold]
    fn capture_edit(&mut self, e: Entity) {
        if self
            .journal
            .as_ref()
            .unwrap()
            .active
            .as_ref()
            .unwrap()
            .indices
            .contains_key(&e)
        {
            return;
        }
        let before = Row::capture(self, e);
        self.journal.as_mut().unwrap().remember(e, before);
    }

    /// Capture live owners of a compound edit before publishing any of its journal pins.
    pub(super) fn touch_many(&mut self, owners: impl IntoIterator<Item = Entity>) {
        let prepared = self.prepare_touches(owners);
        self.commit_touches(prepared);
    }

    /// Own all user clones before transfer can install schemas or allocate physical tables.
    pub(super) fn prepare_touches(&self, owners: impl IntoIterator<Item = Entity>) -> Step {
        let mut prepared = Step::default();
        let Some(active) = self.journal.as_ref().and_then(|j| j.active.as_ref()) else {
            return prepared;
        };
        for owner in owners {
            if !active.indices.contains_key(&owner)
                && !prepared.indices.contains_key(&owner)
                && self.contains(owner)
            {
                prepared.insert(owner, Row::capture(self, owner));
            }
        }
        prepared
    }

    /// Adopt the prepared images only after validation, before publishing any changed row.
    pub(super) fn commit_touches(&mut self, prepared: Step) {
        if prepared.rows.is_empty() {
            return;
        }
        let journal = self.journal.as_mut().unwrap();
        for (owner, before) in prepared.rows {
            journal.remember(owner, before);
        }
    }

    /// The records of descriptor `index` that undo and redo images hold, in a fixed order.
    pub(super) fn image_records(&self, index: usize) -> Vec<&Record> {
        let Some(journal) = &self.journal else {
            return Vec::new();
        };
        journal
            .images()
            .filter_map(|image| image.value(index)?.downcast_ref::<Record>())
            .collect()
    }

    /// Replace the records of descriptor `index` that images hold, in the order of
    /// [`World::image_records`].
    pub(super) fn replace_image_records(&mut self, index: usize, records: Vec<Record>) {
        let Some(journal) = &mut self.journal else {
            return;
        };
        let mut records = records.into_iter();
        for image in journal.images_mut() {
            if let Some(value) = image.value_mut(index) {
                *value = Box::new(records.next().expect("one record per image"));
            }
        }
    }

    /// Remove descriptor `index` from every undo and redo image, as a retirement removes it from
    /// the world.
    pub(super) fn forget_in_images(&mut self, index: usize) {
        if let Some(journal) = &mut self.journal {
            journal.images_mut().for_each(|image| image.forget(index));
        }
    }

    /// Release a normally retired entity, or keep it in the graveyard for exact revival.
    #[inline]
    pub(super) fn release_entity(&mut self, e: Entity) {
        if let Some(j) = self.journal.as_mut()
            && j.pins.contains_key(&e)
        {
            j.dead.insert(e);
        } else {
            self.pool.exclusive().recycle(e);
        }
    }

    /// Reject conflicts and capture the complete inverse before changing any row.
    fn apply_history(&mut self, action: Action) -> Result<bool, HistoryError> {
        if !matches!(action, Action::Cancel) && self.editing() {
            return Err(HistoryError("an edit is still open"));
        }
        let Some(journal) = &self.journal else {
            return Ok(false);
        };
        let step = match action {
            Action::Undo => journal.undo.back(),
            Action::Redo => journal.redo.last(),
            Action::Cancel => journal.active.as_ref(),
        };
        let Some(step) = step else { return Ok(false) };
        let structural = if image::can_swap(self, step) {
            None
        } else {
            image::validate(self, step)?;
            let mut inverse = Step::default();
            for &(e, _) in &step.rows {
                inverse.insert(e, Row::capture(self, e));
            }
            let toggles = step
                .rows
                .iter()
                .map(|(e, _)| self.toggle_removals(*e))
                .collect();
            Some((inverse, toggles))
        };
        let journal = self.journal.as_mut().unwrap();
        let mut step = match action {
            Action::Undo => journal.undo.pop_back().unwrap(),
            Action::Redo => journal.redo.pop().unwrap(),
            Action::Cancel => journal.active.take().unwrap(),
        };
        let (inverse, notices) = if let Some((inverse, toggles)) = structural {
            let notices = image::apply(self, step, &inverse, toggles);
            (inverse, Some(notices))
        } else {
            image::swap(self, &mut step);
            (step, None)
        };
        let journal = self.journal.as_mut().unwrap();
        match action {
            Action::Undo => journal.redo.push(inverse),
            Action::Redo => journal.undo.push_back(inverse),
            Action::Cancel => journal.unpin_steps([&inverse], self.pool.exclusive()),
        }
        if let Some(notices) = notices {
            notices.publish(self);
        }
        Ok(true)
    }
}
