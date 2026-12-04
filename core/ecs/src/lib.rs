//! Worlds, generational entity handles and component metadata for the Tessera ECS.
//!
//! A reservation can be referenced before the entity becomes live.
//!
//! ```
//! use tessera_ecs::World;
//!
//! let mut world = World::new();
//! let ticket = world.reserve();
//! let future = ticket.entity();
//! assert!(!world.contains(future));
//! world.materialize(ticket).unwrap();
//! let uid = world.uid(future).unwrap();
//! assert_eq!(world.resolve(uid), Some(future));
//! ```
//!
//! Prepare a query once and reuse it across structural edits.
//!
//! ```
//! use tessera_ecs::{Component, QueryState, World};
//!
//! #[derive(Clone)]
//! struct Position(i32);
//! impl Component for Position {}
//! #[derive(Clone)]
//! struct Velocity(i32);
//! impl Component for Velocity {}
//!
//! let mut world = World::new();
//! let e = world.spawn((Position(2), Velocity(5))).unwrap();
//! let mut movement = QueryState::<(&mut Position, &Velocity)>::new(&mut world).unwrap();
//! world.advance_change_tick();
//! movement.each(&mut world, |(mut p, v)| p.0 += v.0).unwrap();
//! assert_eq!(world.lookup::<Position>().get(e).unwrap().0, 7);
//! ```
//!
//! Schedule a typed function after deferred entity creation.
//!
//! ```
//! use tessera_ecs::{Commands, Component, Query, ResMut, Schedule, World};
//!
//! #[derive(Clone)]
//! struct Score(u32);
//! impl Component for Score {}
//!
//! let mut world = World::new();
//! world.insert_resource(0u32);
//! let mut schedule = Schedule::new();
//! schedule.add(&mut world, "spawn", |commands: &mut Commands<'_>| {
//!     commands.spawn((Score(7),));
//! }).unwrap();
//! schedule.add(&mut world, "sum", |mut q: Query<'_, &Score>, mut total: ResMut<'_, u32>| {
//!     q.each(|score| *total += score.0);
//! }).unwrap();
//! schedule.after("sum", "spawn").unwrap();
//! schedule.run(&mut world).unwrap();
//! assert_eq!(world.resource::<u32>(), Some(&7));
//! ```

extern crate self as tessera_ecs;

mod auxiliary;
mod change_tick;
mod column;
mod component;
mod entity;
mod family;
mod identity;
mod record;
pub mod reflect;
mod registry;
mod shared;
mod table;
mod world;

pub use change_tick::ChangeTick;
pub use column::Mut;
pub use component::{Buffer, Component, EntityRemapper, Storage, StorageError};
pub use entity::Reservation;
pub use reflect::{FieldHandle, Reflect, ReflectError, Schema, Value};
pub use registry::{ComponentId, ComponentInfo, Registry, RegistryError};
pub use shared::{Partition, Shared, TableData};
pub use tessera_ecs_macros::Component;
pub use tessera_ids::{Entity, Uid, WorldId};
pub use tessera_math::{Quat, Vec3};
pub use world::relation::{
    CascadeLevel, CascadeLevels, ChildOf, Cleanup, InstanceOf, Related, Relation, Target, Targets,
};
pub use world::{
    Added, Bundle, Changed, CloneError, Commands, ComponentKey, ComponentStats, ComponentValue,
    Disabled, DynamicBundle, DynamicSpawner, Enabled, EventId, EventReader, EventWriter, FixedStep,
    FrameAlloc, Has, History, HistoryError, IncludeDisabled, Inherit, InheritedSlice, IntoSystem,
    LoadOptions, Local, Lookup, Merge, On, Or, Prefab, Query, QueryAccess, QueryData, QueryError,
    QueryFilter, QueryState, RemovedComponents, Res, ResMut, ResourceHandle, ResourceId,
    RestoreReport, RunFlags, Schedule, ScheduleError, Signals, SliceMut, SliceOrigin, SliceRef,
    State, StateMachine, StepCount, SystemTiming, TableStats, Up, With, Without, World,
    WorldCounters, WorldRef, WorldStats, in_state,
};
