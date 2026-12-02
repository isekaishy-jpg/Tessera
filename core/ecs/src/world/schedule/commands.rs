//! Typed, ordered deferred commands with cancelable entity reservations.

use super::{ScheduleError, World};
use crate::entity::{Allocator, WorldId};
use crate::{Bundle, Component, Entity, Reservation, StorageError};
use rustc_hash::FxHashMap;
use std::any::{Any, TypeId};
use std::collections::VecDeque;
use std::marker::PhantomData;

/// One operation whose owned arguments live together in a reusable typed queue.
trait Operation: Send + 'static {
    /// Publish this operation after the originating batch joins.
    fn apply(self, world: &mut World) -> Result<(), StorageError>;
}

/// Erased operations retain their real destructor and alignment in a VecDeque.
trait Queue: Any + Send {
    /// Publish consecutive operations of this type in their original order.
    fn apply_run(&mut self, world: &mut World, count: usize) -> Result<(), ScheduleError>;

    /// Release unpublished payloads, including reservations.
    fn discard(&mut self);
}

impl<T: Operation> Queue for VecDeque<T> {
    fn apply_run(&mut self, world: &mut World, count: usize) -> Result<(), ScheduleError> {
        let origin = world.id;
        for op in self.drain(..count) {
            op.apply(world).map_err(ScheduleError::Command)?;
            if world.id != origin {
                return Err(ScheduleError::ForeignWorld);
            }
        }
        Ok(())
    }

    fn discard(&mut self) {
        self.clear();
    }
}

/// Per-system queue retaining capacity after an ordinary successful frame.
#[derive(Default)]
pub struct CommandQueue {
    /// Location of the queue for a concrete operation.
    types: FxHashMap<TypeId, usize>,
    /// Homogeneous payload storage.
    queues: Vec<Box<dyn Queue>>,
    /// Queue index and length of each consecutive run in call order.
    order: Vec<(usize, usize)>,
}

impl CommandQueue {
    /// Enqueue a typed operation in its owning vector.
    fn push<T: Operation>(&mut self, op: T) {
        let index = *self.types.entry(TypeId::of::<T>()).or_insert_with(|| {
            let index = self.queues.len();
            self.queues.push(Box::new(VecDeque::<T>::new()));
            index
        });
        let queue = self.queues[index].as_mut() as &mut dyn Any;
        queue.downcast_mut::<VecDeque<T>>().unwrap().push_back(op);
        if let Some((last, count)) = self.order.last_mut()
            && *last == index
        {
            *count += 1;
        } else {
            self.order.push((index, 1));
        }
    }

    /// Apply in call order. The caller discards leftovers on failure or unwind.
    pub(super) fn apply(&mut self, world: &mut World) -> Result<(), ScheduleError> {
        for (index, count) in self.order.drain(..) {
            self.queues[index].apply_run(world, count)?;
        }
        Ok(())
    }

    /// Discard the pending stream and release each unapplied payload once.
    pub(super) fn discard(&mut self) {
        self.order.clear();
        for queue in &mut self.queues {
            queue.discard();
        }
    }
}

/// Public command interface, constructed by the scheduler for a single run.
pub type Commands<'a> = dyn CommandTarget + 'a;

/// Sealed interface for an active system's ordered command stream.
pub trait CommandTarget: private::Target {}

/// Access to the queue and allocator is restricted to the scheduler.
mod private {
    use super::*;

    /// Private methods backing the typed public interface.
    pub trait Target {
        /// Reserve an entity in the originating world.
        fn reserve(&self) -> Reservation;

        /// Enqueue in this system's own stream.
        fn stream(&mut self) -> &mut CommandQueue;
    }
}

/// Scoped connection between one system and its originating world's allocator.
pub(super) struct CommandWriter<'w> {
    /// Allocator shared with structurally pinned world storage.
    pub(super) allocator: &'w Allocator,
    /// Origin of newly reserved entities.
    pub(super) world: WorldId,
    /// This system's command stream.
    pub(super) stream: &'w mut CommandQueue,
}

impl private::Target for CommandWriter<'_> {
    fn reserve(&self) -> Reservation {
        self.allocator.reserve(self.world)
    }

    fn stream(&mut self) -> &mut CommandQueue {
        self.stream
    }
}

impl CommandTarget for CommandWriter<'_> {}

impl dyn CommandTarget + '_ {
    /// Reserve a future entity and enqueue its initial component bundle.
    pub fn spawn<B: Bundle + Send>(&mut self, bundle: B) -> Entity {
        let ticket = self.reserve();
        let entity = ticket.entity();
        self.stream().push(Spawn(ticket, bundle));
        entity
    }

    /// Enqueue insertion or replacement.
    pub fn insert<T: Component>(&mut self, entity: Entity, value: T) {
        self.stream().push(Insert(entity, value));
    }

    /// Enqueue removal. An absent component is a no-op.
    pub fn remove<T: Component>(&mut self, entity: Entity) {
        self.stream().push(Remove::<T>(entity, PhantomData));
    }

    /// Enqueue destruction. Stale and foreign entity handles have no effect.
    pub fn despawn(&mut self, entity: Entity) {
        self.stream().push(Despawn(entity));
    }

    /// Enqueue custom structural work among the typed operations.
    pub fn queue(&mut self, work: impl FnOnce(&mut World) + Send + 'static) {
        self.stream().push(Custom(work));
    }
}

/// Reserved initial bundle.
struct Spawn<B>(Reservation, B);

impl<B: Bundle + Send> Operation for Spawn<B> {
    fn apply(self, world: &mut World) -> Result<(), StorageError> {
        world.spawn_reserved(self.0, self.1)
    }
}

/// Typed insertion payload.
struct Insert<T>(Entity, T);

impl<T: Component> Operation for Insert<T> {
    fn apply(self, world: &mut World) -> Result<(), StorageError> {
        world.insert(self.0, self.1).map(drop)
    }
}

/// Type-directed removal with no payload.
struct Remove<T>(Entity, PhantomData<fn() -> T>);

impl<T: Component> Operation for Remove<T> {
    fn apply(self, world: &mut World) -> Result<(), StorageError> {
        world.remove::<T>(self.0);
        Ok(())
    }
}

/// Entity destruction.
struct Despawn(Entity);

impl Operation for Despawn {
    fn apply(self, world: &mut World) -> Result<(), StorageError> {
        world.despawn(self.0);
        Ok(())
    }
}

/// User-defined deferred operation.
struct Custom<F>(F);

impl<F: FnOnce(&mut World) + Send + 'static> Operation for Custom<F> {
    fn apply(self, world: &mut World) -> Result<(), StorageError> {
        (self.0)(world);
        Ok(())
    }
}
