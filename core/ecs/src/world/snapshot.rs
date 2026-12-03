//! Independent world snapshots with explicit policies for resource ownership.

use super::World;
use crate::column::{Owned, Values};
use crate::entity::{Allocator, Pool};
use crate::reflect::{ReflectError, Result};
use crate::{Component, Entity, WorldCounters};
use std::any::{Any, TypeId};
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

/// Adapter for a cloneable resource.
pub(super) type ResourceCloner = fn(&dyn Any) -> Owned;

/// Adapter visiting every value of a typed component vector. It stops at the first error.
pub(super) type Remapper = Arc<
    dyn Fn(&mut dyn Values, Range<usize>, &dyn Fn(Entity) -> Entity) -> Result<()> + Send + Sync,
>;

/// Why a world could not be cloned. The source world is unchanged in every case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloneError {
    /// A resource of this type has no clone policy; see `insert_clone_resource`.
    Unclonable(TypeId),
    /// An entity remap of the copy failed.
    Remap(ReflectError),
}

impl fmt::Display for CloneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unclonable(ty) => write!(f, "resource {ty:?} has no clone policy"),
            Self::Remap(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for CloneError {}

/// Apply a component's mapping logic using its real Rust type.
pub(super) fn remap<T: Component>(
    values: &mut dyn Values,
    rows: Range<usize>,
    map: &dyn Fn(Entity) -> Entity,
) -> Result<()> {
    let values = (values as &mut dyn Any).downcast_mut::<Vec<T>>().unwrap();
    let end = rows.end.min(values.len());
    let apply = T::REMAP.unwrap();
    for value in &mut values[rows.start..end] {
        apply(value, map)?;
    }
    Ok(())
}

impl World {
    /// Insert a resource that participates in world cloning according to its Clone implementation.
    pub fn insert_clone_resource<T: Clone + Send + Sync + 'static>(
        &mut self,
        value: T,
    ) -> Option<T> {
        let old = self.insert_resource(value);
        self.resource_cloners.insert(TypeId::of::<T>(), |v| {
            Box::new(v.downcast_ref::<T>().unwrap().clone())
        });
        old
    }

    /// Clone the live world for snapshots or play. UIDs persist and local handles change worlds.
    /// A resource without a clone policy fails before any data is cloned. A failed remap drops
    /// the partial copy. Pending reservations, command buffers and removal notifications belong
    /// to the source.
    pub fn clone_world(&self) -> std::result::Result<Self, CloneError> {
        if let Some(&missing) = self
            .resources
            .keys()
            .find(|t| !self.resource_cloners.contains_key(t))
        {
            return Err(CloneError::Unclonable(missing));
        }
        let mut copy = World::new();
        let id = copy.id;
        copy.change_tick = self.change_tick;
        copy.elapsed_change_ticks = self.elapsed_change_ticks;
        copy.registry = self.registry.snapshot(id);
        copy.reflection.clone_from(&self.reflection);
        copy.tables = self.tables.clone();
        copy.tables.counters = WorldCounters {
            tables_created: copy.tables.list.len() as u64,
            ..Default::default()
        };
        copy.slots = self.slots.clone();
        copy.uids.clone_from(&self.uids);
        copy.pool = Allocator::new(Pool::snapshot(id, self.uids.iter().map(Option::is_some)));
        let map = |e: Entity| {
            if self.contains(e) {
                Entity::new(id, e.index(), e.generation())
            } else {
                e
            }
        };
        for (index, table) in copy.tables.list.iter_mut().enumerate() {
            for entity in &mut table.entities {
                *entity = Entity::new(id, entity.index(), entity.generation());
            }
            for &key in &table.shape.dense {
                if let Some(remap) = self.remappers.get(&key) {
                    remap(
                        copy.tables.values.get_mut(key).column_mut(index),
                        0..usize::MAX,
                        &map,
                    )
                    .map_err(CloneError::Remap)?;
                }
            }
        }
        copy.identities = self.identities.snapshot();
        for (&key, store) in &self.auxiliary {
            let mut cloned = store.snapshot();
            if let Some(remap) = self.remappers.get(&key) {
                remap(cloned.values_mut(), 0..usize::MAX, &map).map_err(CloneError::Remap)?;
            }
            copy.auxiliary.insert(key, cloned);
        }
        copy.shared = self
            .shared
            .iter()
            .map(|(&k, v)| Ok((k, v.as_ref().duplicate(&map)?)))
            .collect::<Result<_>>()
            .map_err(CloneError::Remap)?;
        copy.resources = self
            .resources
            .iter()
            .map(|(key, v)| (*key, self.resource_cloners[key](v.as_ref())))
            .collect();
        copy.resource_cloners.clone_from(&self.resource_cloners);
        copy.remap_resources(&map).map_err(CloneError::Remap)?;
        copy.external = self.external.snapshot(&map);
        copy.remappers.clone_from(&self.remappers);
        copy.hooks.clone_from(&self.hooks);
        copy.observers = self.observers.snapshot();
        self.copy_graph(&mut copy);
        copy.removed = self.removed.keys().map(|&k| (k, Vec::new())).collect();
        Ok(copy)
    }
}
