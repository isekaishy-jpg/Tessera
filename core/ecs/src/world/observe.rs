//! Reentrant component observation after structural publication.

use super::World;
use super::relation::Notices;
use crate::{Component, Entity};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Component lifecycle event observed after the world has published the mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum On {
    /// Membership was introduced, including initial bundle values.
    Add,
    /// An existing value was replaced by insertion.
    Set,
    /// Membership was lost, including entity destruction.
    Remove,
}

#[cfg(test)]
#[path = "../../tests/boundaries/record_observers.rs"]
mod record_tests;

/// A callback cannot retain a borrowed component across another structural operation.
pub(super) type Observer = Arc<dyn Fn(&mut World, Entity) + Send + Sync>;

/// Pending event captures the kind and descriptor at the point of publication.
type Notice = (usize, On, Entity);

/// Events staged by one operation until its old-value hooks have returned.
pub(super) type Batch = SmallVec<[Notice; 1]>;

/// Nested entries belong only to the live outer dispatcher, wherever its world is moved.
struct Draining(Arc<AtomicBool>);

impl Drop for Draining {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// World-local observer registrations and their reentrancy queue.
#[derive(Default)]
pub(super) struct Observers {
    /// Quick rejection for operations with no handlers of this kind anywhere in the world.
    kinds: u8,
    /// Registration order within a component and event. A list is never changed in place:
    /// registration replaces it, so a dispatch holding the previous list is unaffected.
    handlers: FxHashMap<(usize, On), Arc<[Observer]>>,
    /// Lazily allocated when the first subscribed event is delivered.
    dispatch: Option<Arc<AtomicBool>>,
    /// Reentrant events for the current dispatch. Inactive dispatchers own no valid entries.
    nested: VecDeque<Notice>,
}

impl Observers {
    /// Fast path for worlds with no registered observers.
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.kinds == 0
    }

    /// Whether any descriptor has subscribers for this operation.
    pub(super) fn watches(&self, kind: On) -> bool {
        self.kinds & (1 << kind as u8) != 0
    }

    /// Whether this descriptor has subscribers for this operation.
    #[inline]
    pub(super) fn subscribed(&self, id: usize, kind: On) -> bool {
        self.watches(kind) && self.handlers.contains_key(&(id, kind))
    }

    /// Snapshot subscriptions into a clone without copying pending source-world work.
    pub(super) fn snapshot(&self) -> Self {
        Self {
            kinds: self.kinds,
            handlers: self.handlers.clone(),
            ..Self::default()
        }
    }

    /// Append a subscribed event, preserving publication order.
    #[inline]
    pub(super) fn stage(&self, batch: &mut Batch, id: usize, kind: On, e: Entity) {
        if self.subscribed(id, kind) {
            batch.push((id, kind, e));
        }
    }
}

impl World {
    /// Observe a component lifecycle change. Observers may enqueue further world mutations.
    pub fn observe<T: Component>(
        &mut self,
        kind: On,
        handler: impl Fn(&mut World, Entity) + Send + Sync + 'static,
    ) {
        let id = self.register::<T>().index as usize;
        self.subscribe(id, kind, Arc::new(handler));
    }

    /// Register an observer at descriptor index `id`, after its earlier observers.
    pub(super) fn subscribe(&mut self, id: usize, kind: On, handler: Observer) {
        self.observers.kinds |= 1 << kind as u8;
        let list = self.observers.handlers.entry((id, kind)).or_default();
        *list = list.iter().cloned().chain([handler]).collect();
    }

    /// Queue initial values only after the whole row can be read or moved by the observer.
    #[inline]
    pub(super) fn observe_spawns(&mut self, entities: &[Entity]) {
        if !self.observers.watches(On::Add) {
            return;
        }
        let mut batch = Batch::new();
        for &e in entities {
            self.stage_spawn(&mut batch, e);
        }
        self.dispatch(batch);
    }

    /// Deliver initial memberships and coalesced resident changes after graph installation.
    pub(super) fn publish_import(&mut self, entities: &[Entity], changes: Notices) {
        let mut batch = Batch::new();
        if self.observers.watches(On::Add) {
            for &e in entities {
                self.stage_spawn(&mut batch, e);
            }
        }
        changes.publish(self, &mut batch);
        self.dispatch(batch);
    }

    /// Resolve the completed row only for a world with registered subscribers.
    fn stage_spawn(&self, batch: &mut Batch, entity: Entity) {
        let at = self.live(entity).expect("published spawn").location;
        let table = &self.tables.list[at.table as usize];
        for &id in &table.shape.dense {
            self.observers.stage(batch, id, On::Add, entity);
        }
        // Registration indices give auxiliary callbacks the same order across identical scenes.
        let mut auxiliary: SmallVec<[usize; 4]> = self
            .auxiliary
            .iter()
            .filter_map(|(&id, s)| s.row(entity).is_some().then_some(id))
            .collect();
        auxiliary.sort_unstable();
        for id in auxiliary {
            self.observers.stage(batch, id, On::Add, entity);
        }
    }

    /// Deliver a simple committed component change.
    pub(super) fn notify(&mut self, id: usize, kind: On, entity: Entity) {
        let mut batch = Batch::new();
        self.observers.stage(&mut batch, id, kind, entity);
        self.dispatch(batch);
    }

    /// Transfer subscribed events only after the originating operation has committed.
    #[inline]
    pub(super) fn dispatch(&mut self, batch: Batch) {
        if !batch.is_empty() {
            self.drain_observers(batch);
        }
    }

    /// Each nested batch follows all previously queued notices, including across world moves.
    #[cold]
    fn drain_observers(&mut self, batch: Batch) {
        let origin = self.id;
        let shared = self.observers.dispatch.get_or_insert_with(Default::default);
        if shared.load(Ordering::Acquire) {
            self.observers.nested.extend(batch);
            return;
        }
        // A canceled dispatch may have left entries with a moved world. None of them belong
        // to this operation. The guard marks them invalid even when that world is unreachable.
        self.observers.nested.clear();
        shared.store(true, Ordering::Release);
        let _draining = Draining(shared.clone());
        let mut initial = batch.into_iter();
        while let Some((id, kind, e)) = initial.next().or_else(|| self.observers.nested.pop_front())
        {
            let callbacks = self.observers.handlers[&(id, kind)].clone();
            for callback in callbacks.iter() {
                callback(self, e);
                if self.id != origin {
                    return;
                }
            }
        }
    }
}
