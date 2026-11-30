//! Repeated typed reads through one structurally pinned world.

use super::World;
use crate::auxiliary::Auxiliary;
use crate::{Component, Entity, Storage};

/// A typed component directory retained for the duration of a shared world borrow.
pub struct Lookup<'w, T: Component> {
    /// Validates provenance and generations on each access.
    world: &'w World,
    /// Current table vectors for dense data.
    columns: Option<&'w [Vec<T>]>,
    /// Sparse or toggle store, if the type uses independent storage.
    auxiliary: Option<&'w Auxiliary>,
}

impl World {
    /// Resolve a dense family after its inline hint missed or identified a different type.
    #[inline(never)]
    fn registered_family<T: Component>(&self) -> Option<&Vec<Vec<T>>> {
        let id = self.registry.find::<T>()?;
        self.tables.values.typed::<T>(id.index as usize)
    }

    /// Resolve a component once for repeated entity reads. Unregistered types yield no values.
    #[inline]
    pub fn lookup<T: Component>(&self) -> Lookup<'_, T> {
        let (columns, auxiliary) = if T::STORAGE == Storage::Dense {
            let family = self
                .tables
                .values
                .hinted::<T>()
                .or_else(|| self.registered_family::<T>());
            (family.map(Vec::as_slice), None)
        } else {
            let id = self.registry.find::<T>().map(|id| id.index as usize);
            (None, id.and_then(|id| self.auxiliary.get(&id)))
        };
        Lookup {
            world: self,
            columns,
            auxiliary,
        }
    }
}

impl<'w, T: Component> Lookup<'w, T> {
    /// Get this component for a live entity belonging to the borrowed world.
    #[inline]
    pub fn get(&self, entity: Entity) -> Option<&'w T> {
        let at = self.world.live(entity)?.location;
        if T::STORAGE == Storage::Dense {
            self.columns?.get(at.table as usize)?.get(at.row as usize)
        } else {
            self.auxiliary?.get(entity)
        }
    }
}
