//! Live world state and lifecycle operations.

use crate::entity::{Pool, WorldId};
use crate::{ComponentId, Entity, Registry, RegistryError, Reservation, Tick, Uid};
use std::alloc::Layout;
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The identity currently occupying a slot.
#[derive(Clone, Copy)]
struct Live {
    /// Logical identifier.
    uid: Uid,
    /// Only the current incarnation resolves.
    generation: u32,
}

/// An isolated entity namespace with a type registry, resources and change clock.
pub struct World {
    /// World provenance checked before each handle lookup.
    id: WorldId,
    /// Reserved and recycled indices, separate from live storage.
    pool: Arc<Mutex<Pool>>,
    /// Live identities indexed by entity slot.
    slots: Vec<Option<Live>>,
    /// Live entity by stable UID.
    identities: HashMap<Uid, Entity>,
    /// Descriptor catalogue.
    registry: Registry,
    /// Typed singletons.
    resources: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
    /// Current change clock.
    tick: Tick,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    /// Create an empty world with its own entity and component namespace.
    pub fn new() -> Self {
        let id = WorldId::new();
        Self {
            id,
            pool: Arc::default(),
            slots: Vec::new(),
            identities: HashMap::new(),
            registry: Registry::new(id),
            resources: HashMap::new(),
            tick: Tick::default(),
        }
    }

    /// Number of live entities, excluding pending reservations.
    pub fn len(&self) -> usize {
        self.identities.len()
    }

    /// Whether the world has zero live entities.
    pub fn is_empty(&self) -> bool {
        self.identities.is_empty()
    }

    /// Immediately spawn a live entity with no components.
    pub fn spawn_empty(&mut self) -> Entity {
        let id = self.id;
        let entity = self
            .with_pool(|pool| pool.take(id))
            .expect("exhausted entity slots");
        self.activate(entity);
        entity
    }

    /// Reserve a future handle from shared world access.
    pub fn reserve(&self) -> Reservation {
        Reservation::new(&self.pool, self.id)
    }

    /// Activate a previously reserved entity. Returns a foreign ticket to its caller intact.
    pub fn materialize(&mut self, ticket: Reservation) -> Result<Entity, Reservation> {
        let entity = ticket.entity();
        if entity.world != self.id {
            return Err(ticket);
        }
        self.activate(entity);
        ticket.commit();
        Ok(entity)
    }

    /// Whether this entity is currently live in this world.
    pub fn contains(&self, entity: Entity) -> bool {
        self.uid(entity).is_some()
    }

    /// Find a live entity's stable identity.
    pub fn uid(&self, entity: Entity) -> Option<Uid> {
        if entity.world != self.id {
            return None;
        }
        let live = self.slots.get(entity.index as usize)?.as_ref()?;
        (live.generation == entity.generation).then_some(live.uid)
    }

    /// Find the entity currently known by this stable identity.
    pub fn resolve(&self, uid: Uid) -> Option<Entity> {
        self.identities.get(&uid).copied()
    }

    /// Destroy a live entity. A stale, foreign or reserved handle has no effect.
    pub fn despawn(&mut self, entity: Entity) -> bool {
        let Some(uid) = self.uid(entity) else {
            return false;
        };
        self.identities.remove(&uid);
        self.slots[entity.index as usize] = None;
        self.with_pool(|pool| pool.recycle(entity));
        true
    }

    /// Registered component metadata.
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// Register a Rust component type, returning its world-local ID.
    pub fn register<T: Send + Sync + 'static>(&mut self) -> ComponentId {
        self.registry.register::<T>()
    }

    /// Register opaque runtime data by name and validated allocation layout.
    pub fn register_dynamic(
        &mut self,
        name: &str,
        layout: Layout,
    ) -> Result<ComponentId, RegistryError> {
        self.registry.register_dynamic(name, layout)
    }

    /// Replace the resource of this type, returning the previous value if present.
    pub fn insert_resource<T: Send + Sync + 'static>(&mut self, value: T) -> Option<T> {
        self.resources
            .insert(TypeId::of::<T>(), Box::new(value))
            .map(|old| *old.downcast::<T>().unwrap())
    }

    /// Borrow the resource of this type.
    pub fn resource<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.resources.get(&TypeId::of::<T>())?.downcast_ref()
    }

    /// Borrow the resource of this type exclusively.
    pub fn resource_mut<T: Send + Sync + 'static>(&mut self) -> Option<&mut T> {
        self.resources.get_mut(&TypeId::of::<T>())?.downcast_mut()
    }

    /// Take the stored resource of this type.
    pub fn remove_resource<T: Send + Sync + 'static>(&mut self) -> Option<T> {
        self.resources
            .remove(&TypeId::of::<T>())
            .map(|old| *old.downcast::<T>().unwrap())
    }

    /// Current change tick.
    pub fn tick(&self) -> Tick {
        self.tick
    }

    /// Advance one tick. The returned tick reports whether retained observations need a sweep.
    pub fn advance_tick(&mut self) -> Tick {
        self.tick = Tick::from_raw(self.tick.raw().wrapping_add(1));
        self.tick
    }

    /// Publish an allocated handle in both live indices.
    fn activate(&mut self, entity: Entity) {
        let index = entity.index as usize;
        if index >= self.slots.len() {
            self.slots.resize(index + 1, None);
        }
        let uid = Uid::new();
        self.identities.insert(uid, entity);
        self.slots[index] = Some(Live {
            uid,
            generation: entity.generation,
        });
    }

    /// Avoid locking on ordinary exclusive spawns when there are no outstanding tickets.
    fn with_pool<R>(&mut self, f: impl FnOnce(&mut Pool) -> R) -> R {
        if let Some(pool) = Arc::get_mut(&mut self.pool) {
            return f(pool.get_mut().unwrap());
        }
        f(&mut self.pool.lock().unwrap())
    }
}
