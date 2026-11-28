//! World provenance, logical identity and deferred allocation.

use std::num::{NonZeroU32, NonZeroU64};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(test)]
#[path = "../tests/boundaries/pool.rs"]
mod tests;

/// World tag shared by runtime entity and component handles.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct WorldId(NonZeroU32);

impl WorldId {
    /// Issue one tag for the life of the process. Refuse to wrap onto an existing world.
    pub(crate) fn new() -> Self {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let last = LAST
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("exhausted ECS world identities");
        Self(NonZeroU32::new(last + 1).unwrap())
    }
}

/// Runtime handle to one incarnation of an entity in its originating world.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Entity {
    /// Originating world.
    pub(crate) world: WorldId,
    /// Slot in the world's entity directory.
    pub(crate) index: u32,
    /// Incarnation of this slot.
    pub(crate) generation: u32,
}

/// Stable identity allocated independently of an entity's runtime slot.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Uid(NonZeroU64);

impl Uid {
    /// Allocate a process-unique ID when an entity becomes live.
    pub(crate) fn new() -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let last = LAST
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("exhausted ECS stable identities");
        Self(NonZeroU64::new(last + 1).unwrap())
    }

    /// Numeric value of the stable ID.
    pub fn get(self) -> u64 {
        self.0.get()
    }
}

/// Pool state shared only for reservation and recycling. Live lookups never take this lock.
#[derive(Debug, Default)]
pub(crate) struct Pool {
    /// First index never handed out.
    next: u64,
    /// Reusable slots, already advanced to their next generation.
    free: Vec<Entity>,
}

impl Pool {
    /// Issue a handle, reusing a canceled or destroyed slot first.
    pub(crate) fn take(&mut self, world: WorldId) -> Option<Entity> {
        if let Some(entity) = self.free.pop() {
            return Some(entity);
        }
        let index = u32::try_from(self.next).ok()?;
        self.next += 1;
        Some(Entity {
            world,
            index,
            generation: 0,
        })
    }

    /// Advance the generation before reuse. Exhausted slots are retired permanently.
    pub(crate) fn recycle(&mut self, entity: Entity) {
        if let Some(generation) = entity.generation.checked_add(1) {
            self.free.push(Entity {
                generation,
                ..entity
            });
        }
    }
}

/// Exclusive right to materialize one future entity. Dropping it cancels the reservation.
#[must_use = "dropping the reservation cancels the future entity"]
pub struct Reservation {
    /// Retained for the primitive handle, even when commands move between threads.
    entity: Entity,
    /// The pool to return the handle to on cancellation. Removed on commit.
    pool: Option<Arc<Mutex<Pool>>>,
}

impl Reservation {
    /// Claim an index under the pool lock.
    pub(crate) fn new(pool: &Arc<Mutex<Pool>>, world: WorldId) -> Self {
        let handle = pool.lock().unwrap().take(world);
        let entity = handle.expect("exhausted entity slots");
        Self {
            entity,
            pool: Some(Arc::clone(pool)),
        }
    }

    /// Handle that this reservation will activate.
    pub fn entity(&self) -> Entity {
        self.entity
    }

    /// Transfer responsibility for recycling this slot to the live world.
    pub(crate) fn commit(mut self) {
        self.pool.take();
    }
}

impl std::fmt::Debug for Reservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Reservation").field(&self.entity).finish()
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(pool) = &self.pool {
            pool.lock()
                .unwrap_or_else(|e| e.into_inner())
                .recycle(self.entity);
        }
    }
}
