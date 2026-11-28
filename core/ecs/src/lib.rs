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

mod auxiliary;
mod column;
mod component;
mod entity;
mod family;
mod identity;
mod registry;
mod shared;
mod table;
mod tick;
mod world;

pub use column::Mut;
pub use component::{Buffer, Component, EntityRemapper, Storage, StorageError};
pub use entity::{Entity, Reservation, Uid};
pub use registry::{ComponentId, ComponentInfo, Registry, RegistryError};
pub use shared::{Partition, Shared, TableData};
pub use tick::Tick;
pub use world::{Bundle, ComponentKey, DynamicBundle, DynamicSpawner, World};
