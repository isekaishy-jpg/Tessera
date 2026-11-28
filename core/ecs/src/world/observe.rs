//! Reentrant component observation after structural publication.

use super::World;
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

/// A callback cannot retain a borrowed component across another structural operation.
type Observer = Arc<dyn Fn(&mut World, Entity) + Send + Sync>;
/// Pending event captures the kind and descriptor at the point of publication.
type Notice = (usize, On, Entity);

/// World-local observer registrations and their reentrancy queue.
#[derive(Default)]
pub(super) struct Observers {
    /// Quick rejection for operations with no handlers of this kind anywhere in the world.
    kinds: u8,
    /// Registration order within a component and event.
    handlers: FxHashMap<(usize, On), SmallVec<[Observer; 1]>>,
    /// Queued only when at least one handler subscribes.
    pending: VecDeque<Notice>,
    /// Nested notifications append to pending and the outermost dispatcher drains them.
    active: Option<Arc<AtomicBool>>,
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
    pub(super) fn enqueue(&mut self, id: usize, kind: On, e: Entity) {
        if self.watches(kind) && self.handlers.contains_key(&(id, kind)) {
            self.pending.push_back((id, kind, e));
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
        self.observers.kinds |= 1 << kind as u8;
        self.observers
            .handlers
            .entry((id, kind))
            .or_default()
            .push(Arc::new(handler));
    }

    /// Queue initial values only after the whole row can be read or moved by the observer.
    #[inline]
    pub(super) fn observe_spawn(&mut self, entity: Entity) {
        if !self.observers.watches(On::Add) {
            return;
        }
        self.enqueue_spawn(entity);
    }

    /// Resolve the completed row only for a world with registered subscribers.
    fn enqueue_spawn(&mut self, entity: Entity) {
        let at = self.live(entity).expect("published spawn").location;
        let table = &self.tables.list[at.table as usize];
        for &id in &table.shape.dense {
            self.observers.enqueue(id, On::Add, entity);
        }
        // Registration indices give auxiliary callbacks the same order across identical scenes.
        let mut auxiliary: SmallVec<[usize; 4]> = self
            .auxiliary
            .iter()
            .filter_map(|(&id, s)| s.row(entity).is_some().then_some(id))
            .collect();
        auxiliary.sort_unstable();
        for id in auxiliary {
            self.observers.enqueue(id, On::Add, entity);
        }
    }

    /// Dispatch pending publications, flattening reentrant callbacks into a single FIFO.
    #[inline]
    pub(super) fn flush_observers(&mut self) {
        if self.observers.pending.is_empty()
            || self
                .observers
                .active
                .as_ref()
                .is_some_and(|active| active.load(Ordering::Acquire))
        {
            return;
        }
        self.drain_observers();
    }

    /// Restore the dispatch state even if a callback unwinds.
    #[cold]
    fn drain_observers(&mut self) {
        let origin = self.id;
        // A callback can move this world into another owner. Reset its own dispatch flag
        // even if a different world occupies this address when the callback returns.
        let active = self
            .observers
            .active
            .get_or_insert_with(Default::default)
            .clone();
        active.store(true, Ordering::Release);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            while let Some((id, kind, entity)) = self.observers.pending.pop_front() {
                let callbacks = self.observers.handlers[&(id, kind)].clone();
                for callback in callbacks {
                    callback(self, entity);
                    if self.id != origin {
                        return;
                    }
                }
            }
        }));
        active.store(false, Ordering::Release);
        if let Err(panic) = result {
            if self.id == origin {
                self.observers.pending.clear();
            }
            std::panic::resume_unwind(panic);
        }
    }
}
