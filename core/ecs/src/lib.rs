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

mod entity;
mod registry;
mod tick;
mod world;

pub use entity::{Entity, Reservation, Uid};
pub use registry::{ComponentId, ComponentInfo, Registry, RegistryError};
pub use tick::Tick;
pub use world::World;
