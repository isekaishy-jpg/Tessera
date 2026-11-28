//! World provenance, logical identity and deferred allocation.

use std::num::{NonZeroU32, NonZeroU64};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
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
    /// Reserve a range disjoint from every other world, amortizing synchronization.
    pub(crate) fn block(size: u64) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(256);
        NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            n.checked_add(size)
        })
        .expect("exhausted ECS stable identities")
    }

    /// Construct an ID inside a previously reserved, nonzero range.
    pub(crate) fn allocated(raw: u64) -> Self {
        Self(NonZeroU64::new(raw).unwrap())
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
    /// Reserve reusable handle capacity before retiring a complete table.
    pub(crate) fn reserve_free(&mut self, additional: usize) {
        self.free.reserve(additional);
    }
    /// Build independent slot allocation state for a cloned world, excluding reservations.
    pub(crate) fn snapshot(world: WorldId, occupied: impl ExactSizeIterator<Item = bool>) -> Self {
        let next = occupied.len() as u64;
        let free = occupied
            .enumerate()
            .filter_map(|(i, live)| {
                (!live).then_some(Entity {
                    world,
                    index: i as u32,
                    generation: 0,
                })
            })
            .collect();
        Self { next, free }
    }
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

/// Queue owned jointly by the world and its outstanding tickets. Cancellation never borrows World.
#[derive(Default)]
struct Canceled {
    /// A cheap shared check avoids locking when no ticket has been abandoned.
    pending: AtomicBool,
    /// Handles whose generations must be advanced before reuse.
    handles: Mutex<Vec<Entity>>,
}

impl Canceled {
    /// Reclaim canceled slots while the caller has exclusive access to the allocator.
    #[inline]
    fn reclaim(&self, pool: &mut Pool) {
        if self.pending.load(Ordering::Acquire) {
            self.drain(pool);
        }
    }

    /// Acquire the cancellation lock only when a ticket has been abandoned.
    #[cold]
    fn drain(&self, pool: &mut Pool) {
        let mut handles = self.handles.lock().unwrap();
        for e in handles.drain(..) {
            pool.recycle(e);
        }
        self.pending.store(false, Ordering::Release);
    }
}

/// Shared reservations lock the allocator. Structural writes use the exclusive world borrow.
#[derive(Default)]
pub(crate) struct Allocator {
    /// Local slot state protected during concurrent reservations.
    pool: Mutex<Pool>,
    /// Out-of-band cancellations.
    canceled: Arc<Canceled>,
}

impl Allocator {
    /// Install prepared independent slot state.
    pub(crate) fn new(pool: Pool) -> Self {
        Self {
            pool: Mutex::new(pool),
            canceled: Arc::default(),
        }
    }
    /// Exclusive access needs neither an atomic reference-count operation nor a mutex acquisition.
    #[inline]
    pub(crate) fn exclusive(&mut self) -> &mut Pool {
        let pool = self.pool.get_mut().unwrap();
        self.canceled.reclaim(pool);
        pool
    }
    /// Issue one ticket to a caller with shared world access.
    pub(crate) fn reserve(&self, world: WorldId) -> Reservation {
        let handle = {
            let mut pool = self.pool.lock().unwrap();
            self.canceled.reclaim(&mut pool);
            pool.take(world)
        };
        Reservation {
            entity: handle.expect("exhausted entity slots"),
            pool: Some(self.canceled.clone()),
        }
    }
}

/// Exclusive right to materialize one future entity. Dropping it cancels the reservation.
#[must_use = "dropping the reservation cancels the future entity"]
pub struct Reservation {
    /// Retained for the primitive handle, even when commands move between threads.
    entity: Entity,
    /// The pool to return the handle to on cancellation. Removed on commit.
    pool: Option<Arc<Canceled>>,
}

impl Reservation {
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
            let mut handles = pool.handles.lock().unwrap_or_else(|e| e.into_inner());
            handles.push(self.entity);
            pool.pending.store(true, Ordering::Release);
        }
    }
}
