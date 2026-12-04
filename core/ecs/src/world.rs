//! Live world state and lifecycle operations.

use crate::auxiliary::Auxiliary;
use crate::column::Owned;
use crate::entity::{Allocator, Pool};
use crate::identity::Identities;
use crate::shared::Interned;
use crate::table::{Location, Tables};
use crate::{ChangeTick, ComponentId, Entity, Registry, RegistryError, Reservation, Uid, WorldId};
use observe::Batch;
use rustc_hash::FxHashMap;
use std::alloc::Layout;
use std::any::{Any, TypeId};
use std::sync::{Arc, OnceLock};
use storage::RemovalHook;

mod bundle;
mod grouping;
mod history;
mod lookup;
mod observe;
mod persist;
mod query;
mod reflection;
pub(crate) mod relation;
mod schedule;
mod slots;
mod snapshot;
mod stats;
mod storage;
mod stream;
mod transfer;
mod undo;
mod workers;
mod writer;

pub use bundle::{Bundle, DynamicBundle};
pub use history::{History, HistoryError, RestoreReport};
pub use lookup::Lookup;
pub use observe::On;
pub use persist::LoadOptions;
pub use query::{
    Added, Changed, Disabled, Enabled, Has, IncludeDisabled, Inherit, InheritedSlice, Or, Prefab,
    Query, QueryAccess, QueryData, QueryError, QueryFilter, QueryState, SliceMut, SliceOrigin,
    SliceRef, Up, With, Without,
};
pub use reflection::{ComponentValue, EventId, ResourceHandle, ResourceId};
pub use schedule::{
    Commands, EventReader, EventWriter, FixedStep, FrameAlloc, IntoSystem, Local,
    RemovedComponents, Res, ResMut, RunFlags, Schedule, ScheduleError, Signals, State,
    StateMachine, StepCount, SystemTiming, WorldRef, in_state,
};
pub use snapshot::CloneError;
pub use stats::{ComponentStats, TableStats, WorldStats};
pub use stream::Merge;
pub use writer::{ComponentKey, DynamicSpawner};

/// Component descriptors and previous values from one retired row.
type Detached = Vec<(usize, Option<Owned>)>;

/// The identity currently occupying a slot.
#[derive(Clone, Copy)]
struct Live {
    /// Current archetype and row, repaired whenever another entity is swap-removed.
    location: Location,
    /// Only the current incarnation resolves.
    generation: u32,
}

/// Cumulative structural work performed by one world.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WorldCounters {
    /// Entities created, including materialized reservations.
    pub spawns: u64,
    /// Logical destructions, including partition unloads.
    pub despawns: u64,
    /// Archetype changes and transfers out of this world.
    pub moves: u64,
    /// Tables created, including the initial empty table and shapes later compacted.
    pub tables_created: u64,
}

/// An isolated entity namespace with a type registry, resources and change clock.
pub struct World {
    /// Allocated only for worlds using editor transactions.
    journal: Option<Box<undo::Journal>>,
    /// World provenance checked before each handle lookup.
    id: WorldId,
    /// Reserved and recycled indices, separate from live storage.
    pool: Allocator,
    /// Live identities indexed by entity slot.
    slots: slots::Slots,
    /// Cold UID data kept outside the hot table/row/generation slot.
    uids: Vec<Option<Uid>>,
    /// Live entity by stable UID.
    identities: Identities,
    /// Foreign endpoints retained during private scene loading.
    external: persist::scene::Externals,
    /// Descriptor catalog.
    registry: Registry,
    /// Logical names and field operations bound to this world's descriptors.
    reflection: reflection::Catalog,
    /// Typed singletons.
    resources: FxHashMap<TypeId, Box<dyn Any + Send + Sync>>,
    /// Typed event buffers published at schedule frame boundaries.
    events: schedule::events::Events,
    /// Explicit policies for cloning resource values.
    resource_cloners: FxHashMap<TypeId, snapshot::ResourceCloner>,
    /// Typed component entity-field remappers keyed by descriptor index.
    remappers: FxHashMap<usize, snapshot::Remapper>,
    /// Current change clock.
    change_tick: ChangeTick,
    /// Extended change tick count distinguishes dormant queries across a complete 32-bit wrap.
    elapsed_change_ticks: u64,
    /// Archetype rows and dense component values.
    tables: Tables,
    /// Interned shared component values, independent for each type.
    shared: FxHashMap<usize, Box<dyn Interned>>,
    /// Churn-heavy sets and packed tags by descriptor index.
    auxiliary: FxHashMap<usize, Auxiliary>,
    /// Value-aware removal callbacks.
    hooks: FxHashMap<usize, RemovalHook>,
    /// Reentrant world observers, with publication deferred across bulk mutations.
    observers: observe::Observers,
    /// Removed entity handles for explicitly observed types.
    removed: FxHashMap<usize, Vec<Entity>>,
    /// Generation of the public removal observation window.
    removal_epoch: u64,
    /// Validated typed tuple layouts.
    plans: FxHashMap<TypeId, bundle::Plan>,
    /// Most recent tuple layout for consecutive scalar spawns of the same type.
    last_plan: Option<(TypeId, bundle::Plan)>,
    /// Most recent single-entity transfer layout.
    single_transfer: Option<transfer::CachedTransfer>,
    /// Invalidates incoming transfer plans when table indices change.
    table_revision: u64,
    /// Registered relation policies and reverse indices.
    graph: relation::Graph,
    /// Named segments indexed by parent.
    names: relation::Names,
    /// Resolved archetypes for direct prefab instantiation.
    prefabs: relation::prefab::Prefabs,
    /// Background threads shared by this world's schedules and standalone queries. Callers
    /// clone the handle before borrowing the world, so a running split never borrows it.
    workers: Arc<OnceLock<workers::Pool>>,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    /// Create an empty world with its own entity and component namespace.
    pub fn new() -> Self {
        let id = WorldId::issue();
        Self {
            id,
            journal: None,
            pool: Allocator::default(),
            slots: slots::Slots::default(),
            uids: Vec::new(),
            identities: Default::default(),
            external: Default::default(),
            registry: Registry::new(id),
            reflection: Default::default(),
            resources: FxHashMap::default(),
            events: Default::default(),
            resource_cloners: FxHashMap::default(),
            remappers: FxHashMap::default(),
            change_tick: ChangeTick::default(),
            elapsed_change_ticks: 0,
            tables: Tables::default(),
            shared: FxHashMap::default(),
            auxiliary: Default::default(),
            hooks: Default::default(),
            observers: Default::default(),
            removed: Default::default(),
            removal_epoch: 0,
            plans: Default::default(),
            last_plan: None,
            single_transfer: None,
            table_revision: 0,
            graph: Default::default(),
            names: Default::default(),
            prefabs: Default::default(),
            workers: Default::default(),
        }
    }

    /// Process-local identity used to bind external services to this world.
    pub fn id(&self) -> WorldId {
        self.id
    }

    /// Number of live entities, excluding pending reservations.
    pub fn len(&self) -> usize {
        self.identities.len
    }

    /// Read structural counts. A snapshot starts its own counts with the tables it copied.
    pub fn counters(&self) -> WorldCounters {
        self.tables.counters
    }

    /// Whether the world has zero live entities.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Immediately spawn a live entity with no components.
    pub fn spawn_empty(&mut self) -> Entity {
        self.spawn_at(0)
    }

    /// Allocate a new live slot directly in a prepared table.
    #[inline]
    fn spawn_at(&mut self, table: u32) -> Entity {
        let id = self.id;
        let entity = self
            .with_pool(|pool| pool.take(id))
            .expect("exhausted entity slots");
        self.activate(entity, table);
        entity
    }

    /// Reserve a future handle from shared world access.
    pub fn reserve(&self) -> Reservation {
        self.pool.reserve(self.id)
    }

    /// Activate a previously reserved entity. Returns a foreign ticket to its caller intact.
    pub fn materialize(&mut self, ticket: Reservation) -> Result<Entity, Reservation> {
        let entity = ticket.entity();
        if entity.world() != self.id {
            return Err(ticket);
        }
        self.activate(entity, 0);
        ticket.commit();
        Ok(entity)
    }

    /// Whether this entity is currently live in this world.
    pub fn contains(&self, entity: Entity) -> bool {
        self.live(entity).is_some()
    }

    /// Find a live entity's stable identity.
    pub fn uid(&self, entity: Entity) -> Option<Uid> {
        self.live(entity)?;
        self.uids[entity.index() as usize]
    }

    /// Find the entity currently known by this stable identity.
    pub fn resolve(&self, uid: Uid) -> Option<Entity> {
        let index = self.identities.resolve(uid, &self.uids)?;
        let live = self.slots.get(index)?;
        Some(Entity::new(self.id, index, live.generation))
    }

    /// Destroy a live entity. A stale, foreign or reserved handle has no effect.
    pub fn despawn(&mut self, entity: Entity) -> bool {
        let mut batch = Batch::new();
        let removed = self.despawn_inner(entity, &mut batch);
        self.dispatch(batch);
        removed
    }

    /// Destroy one entity without dispatching a callback inside a larger table traversal.
    fn despawn_inner(&mut self, entity: Entity, batch: &mut Batch) -> bool {
        if !self.graph.is_empty() {
            return self.despawn_related(entity, batch);
        }
        let Some(values) = self.retire_row(entity, None) else {
            return false;
        };
        self.publish_retired(entity, values, batch);
        true
    }

    /// Retire one row after graph policies have been applied.
    fn retire_row(&mut self, entity: Entity, toggles: Option<Detached>) -> Option<Detached> {
        let live = self.live(entity)?;
        self.touch(entity);
        let mut detached = toggles.unwrap_or_else(|| self.toggle_removals(entity));
        self.detach_auxiliary(entity, &mut detached);
        let hooks = &self.hooks;
        let swapped =
            self.tables
                .detach(live.location, |id| hooks.contains_key(&id), &mut detached);
        self.repair(swapped, live.location);
        self.retire(entity);
        self.tables.counters.despawns += 1;
        self.release_entity(entity);
        Some(detached)
    }

    /// Run value hooks only after all affected identities and indices are consistent.
    fn publish_retired(&mut self, entity: Entity, mut detached: Detached, batch: &mut Batch) {
        for (id, _) in &detached {
            if let Some(log) = self.removed.get_mut(id) {
                log.push(entity);
            }
        }
        for (id, value) in &detached {
            if let (Some(hook), Some(value)) = (self.hooks.get(id), value) {
                hook(entity, value.as_ref());
            }
        }
        if self.observers.watches(On::Remove) {
            detached.sort_unstable_by_key(|item| item.0);
            for (id, _) in &detached {
                self.observers.stage(batch, *id, On::Remove, entity);
            }
        }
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
        self.resource_cloners.remove(&TypeId::of::<T>());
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
        self.resource_cloners.remove(&TypeId::of::<T>());
        self.resources
            .remove(&TypeId::of::<T>())
            .map(|old| *old.downcast::<T>().unwrap())
    }

    /// Current change tick.
    pub fn change_tick(&self) -> ChangeTick {
        self.change_tick
    }

    /// Advance one change tick. The returned tick reports whether retained observations need a
    /// sweep.
    pub fn advance_change_tick(&mut self) -> ChangeTick {
        self.elapsed_change_ticks = self.elapsed_change_ticks.wrapping_add(1);
        self.change_tick = ChangeTick::from_raw(self.change_tick.raw().wrapping_add(1));
        if self.change_tick.sweep_due() {
            for table in &mut self.tables.list {
                table.uniform_spawn = None;
                for column in &mut table.columns {
                    column.changes.clamp(self.change_tick);
                }
            }
            for store in self.auxiliary.values_mut() {
                store.changes_mut().clamp(self.change_tick);
            }
        }
        self.change_tick
    }

    /// Publish an allocated handle in both live indices.
    #[inline]
    fn activate(&mut self, entity: Entity, table: u32) {
        let uid = self.identities.allocate();
        self.activate_uid(entity, table, uid);
        self.tables.counters.spawns += 1;
    }

    /// Publish an allocated handle with an already validated stable identity.
    #[inline]
    fn activate_uid(&mut self, entity: Entity, table: u32, uid: Uid) {
        self.touch(entity);
        let index = entity.index() as usize;
        let location = self.tables.list[table as usize].append(entity, table);
        self.identities.insert(uid, entity.index());
        self.slots.set(entity, location);
        self.graph.moved(entity.index());
        if index == self.uids.len() {
            self.uids.push(Some(uid));
        } else if let Some(entry) = self.uids.get_mut(index) {
            *entry = Some(uid);
        } else {
            self.uids.resize(index, None);
            self.uids.push(Some(uid));
        }
    }

    /// Remove a known-live slot and its stable identifier after detaching the row.
    #[inline]
    fn retire(&mut self, e: Entity) -> Uid {
        if !self.external.edges.is_empty() {
            self.external.edges.remove(&e);
        }
        if !self.names.is_empty() {
            self.names.remove(e);
        }
        let i = e.index() as usize;
        self.slots.remove(e.index());
        self.graph.moved(e.index());
        let uid = self.uids[i].take().unwrap();
        self.prefabs.retire(uid);
        self.identities.remove(uid);
        uid
    }

    /// Avoid locking on ordinary exclusive spawns when there are no outstanding tickets.
    fn with_pool<R>(&mut self, f: impl FnOnce(&mut Pool) -> R) -> R {
        f(self.pool.exclusive())
    }
}
