//! Component operations sharing the world's slot and table lifecycle.

use super::snapshot::remap;
use super::{Detached, Live, On, World};
use crate::auxiliary::Auxiliary;
use crate::column::{Changes, Mut};
use crate::reflect::Record;
use crate::table::{Location, factory};
use crate::{ChangeTick, Component, Entity, InstanceOf, Prefab, Storage, StorageError};
use std::any::{Any, TypeId, type_name};
use std::sync::Arc;

/// Callback for one component, called after structural consistency is restored.
pub(super) type RemovalHook = Arc<dyn Fn(Entity, &dyn Any) + Send + Sync>;

impl World {
    /// Find a live row in this world.
    #[inline]
    pub(super) fn live(&self, entity: Entity) -> Option<Live> {
        if entity.world() != self.id {
            return None;
        }
        let slot = self.slots.get(entity.index())?;
        (slot.generation == entity.generation()).then_some(slot)
    }

    /// Install or repair a known-live entity's location.
    pub(super) fn repair(&mut self, entity: Option<Entity>, location: Location) {
        if let Some(e) = entity {
            self.slots.set(e, location);
            self.graph.moved(e.index());
        }
    }

    /// Notify observers of an already completed removal.
    pub(super) fn note_removal(&mut self, id: usize, entity: Entity, value: &dyn Any) {
        if let Some(log) = self.removed.get_mut(&id) {
            log.push(entity);
        }
        if let Some(hook) = self.hooks.get(&id) {
            hook(entity, value);
        }
        if !self.observers.is_empty() {
            self.notify(id, On::Remove, entity);
        }
    }

    /// Snapshot toggle membership and run user clones before detaching anything.
    pub(super) fn toggle_removals(&self, entity: Entity) -> Detached {
        self.auxiliary
            .iter()
            .filter(|(_, s)| matches!(s, Auxiliary::Toggle(_)) && s.row(entity).is_some())
            .map(|(&id, s)| {
                let value = self
                    .hooks
                    .contains_key(&id)
                    .then(|| s.clone_toggle(entity).unwrap());
                (id, value)
            })
            .collect()
    }

    /// Detach auxiliary values after all potentially panicking toggle clones have finished.
    /// Only a hooked or drop-bearing sparse value is kept.
    pub(super) fn detach_auxiliary(&mut self, entity: Entity, values: &mut Detached) {
        let hooks = &self.hooks;
        values.extend(
            self.auxiliary
                .iter_mut()
                .filter_map(|(&id, s)| Some((id, s.detach(entity, hooks.contains_key(&id))?))),
        );
    }

    /// Check the storage representation before installing any world-local descriptors.
    pub(super) fn validate_storage<T: Component>() -> Result<(), StorageError> {
        if T::STORAGE == Storage::Toggle && (size_of::<T>() != 0 || std::mem::needs_drop::<T>()) {
            return Err(StorageError::InvalidToggle(type_name::<T>()));
        }
        Ok(())
    }

    /// Set up the stored Rust type in this world.
    pub(super) fn prepare<T: Component>(&mut self) -> Result<usize, StorageError> {
        Self::validate_storage::<T>()?;
        let id = self.register::<T>().index as usize;
        if T::MANAGED {
            self.registry.set_managed(id);
        }
        if let Some(registration) = T::REFLECT
            && !self.reflection.components.contains_key(&id)
        {
            registration
                .install(self)
                .map_err(StorageError::Reflection)?;
        }
        match T::STORAGE {
            Storage::Dense => self.tables.register(id, factory::<T>),
            _ => {
                self.auxiliary.entry(id).or_insert_with(Auxiliary::new::<T>);
            }
        }
        if T::REMAP.is_some() {
            self.remappers
                .entry(id)
                .or_insert_with(|| Arc::new(remap::<T>));
        }
        Ok(id)
    }

    /// Bind a descriptor for user-supplied data, preserving the owner's mutation boundary.
    pub(super) fn prepare_writable<T: Component>(&mut self) -> Result<usize, StorageError> {
        if T::MANAGED {
            return Err(StorageError::ManagedComponent(type_name::<T>()));
        }
        self.prepare::<T>()
    }

    /// Insert or replace a component and return the previous value, if any.
    pub fn insert<T: Component>(
        &mut self,
        entity: Entity,
        value: T,
    ) -> Result<Option<T>, StorageError> {
        if T::MANAGED {
            return Err(StorageError::ManagedComponent(type_name::<T>()));
        }
        let (id, previous) = self.insert_typed(entity, value)?;
        if !self.hooks.is_empty()
            && let Some(old) = &previous
            && let Some(hook) = self.hooks.get(&id)
        {
            hook(entity, old);
        }
        if !self.observers.is_empty() {
            let event = if previous.is_some() { On::Set } else { On::Add };
            self.notify(id, event, entity);
        }
        Ok(previous)
    }

    /// Install the new value before any replacement callback can unwind.
    #[inline]
    pub(super) fn insert_typed<T: Component>(
        &mut self,
        entity: Entity,
        value: T,
    ) -> Result<(usize, Option<T>), StorageError> {
        let from = self
            .live(entity)
            .ok_or(StorageError::MissingEntity(entity))?
            .location;
        if self.editing() {
            self.prepare::<T>()?;
            self.touch(entity);
        }
        if let Some(id) = self.registry.find::<T>().map(|c| c.index as usize) {
            if T::STORAGE == Storage::Dense {
                if let Some(mut old) = self.dense_mut::<T>(from, id) {
                    return Ok((id, Some(std::mem::replace(&mut *old, value))));
                }
            } else if let Some(store) = self.auxiliary.get_mut(&id) {
                return Ok((id, store.insert(entity, value, self.change_tick)));
            }
        }
        let id = self.prepare::<T>()?;
        if T::STORAGE != Storage::Dense {
            let old = self
                .auxiliary
                .get_mut(&id)
                .unwrap()
                .insert(entity, value, self.change_tick);
            return Ok((id, old));
        }
        let dest = self.tables.edge(from.table, id, self.change_tick);
        let (at, swapped) = self.tables.migrate(entity, from, dest, self.change_tick);
        self.repair(swapped, from);
        self.repair(Some(entity), at);
        let table = &mut self.tables.list[dest as usize];
        let column = &mut table.columns[table.shape.dense.binary_search(&id).unwrap()];
        self.tables
            .values
            .typed_mut::<T>(id, dest as usize)
            .push(value);
        column.changes.push(
            at.row as usize,
            self.change_tick,
            self.change_tick,
            self.change_tick,
        );
        Ok((id, None))
    }

    /// Borrow a value on a live entity.
    #[inline]
    pub fn get<T: Component>(&self, entity: Entity) -> Option<&T> {
        self.lookup::<T>().get(entity)
    }

    /// Borrow a value exclusively. Only a mutable dereference marks it changed.
    #[inline]
    pub fn get_mut<T: Component>(&mut self, entity: Entity) -> Option<Mut<'_, T>> {
        if T::MANAGED {
            return None;
        }
        let at = self.live(entity)?.location;
        let id = self.registry.find::<T>()?.index as usize;
        if T::STORAGE != Storage::Dense {
            return self.aux_mut(entity, id);
        }
        self.dense_mut(at, id)
    }

    /// Borrow a non-dense value, capturing the undo image only for an existing member.
    #[inline]
    pub(super) fn aux_mut<T: 'static>(&mut self, entity: Entity, id: usize) -> Option<Mut<'_, T>> {
        if self.editing() {
            self.auxiliary.get(&id)?.row(entity)?;
            self.touch(entity);
        }
        self.auxiliary
            .get_mut(&id)?
            .get_mut(entity, self.change_tick)
    }

    /// Borrow a dense component after resolving its live location and descriptor.
    #[inline]
    pub(super) fn dense_mut<T: Clone + Send + Sync + 'static>(
        &mut self,
        at: Location,
        id: usize,
    ) -> Option<Mut<'_, T>> {
        let pos = self.tables.list[at.table as usize].position(id)?;
        if self.editing() {
            self.touch(self.tables.list[at.table as usize].entities[at.row as usize]);
        }
        let table = &mut self.tables.list[at.table as usize];
        table.uniform_spawn = None;
        let col = &mut table.columns[pos];
        let values = self.tables.values.typed_mut::<T>(id, at.table as usize);
        let len = values.len();
        Some(Mut::new(
            &mut values[at.row as usize],
            &mut col.changes,
            at.row as usize,
            len,
            self.change_tick,
        ))
    }

    /// Remove a component, notify its removal hook and return the original value.
    /// An instance or variant keeps its definition's `Prefab` marker in place.
    pub fn remove<T: Component>(&mut self, entity: Entity) -> Option<T> {
        if T::MANAGED
            || (TypeId::of::<T>() == TypeId::of::<Prefab>()
                && !self.related_to::<InstanceOf>(entity).is_empty())
        {
            return None;
        }
        let (id, value) = self.take_value::<T>(entity)?;
        self.note_removal(id, entity, &value);
        Some(value)
    }

    /// Detach a value before publishing removal to callbacks or derived indices.
    pub(super) fn take_value<T: Component>(&mut self, entity: Entity) -> Option<(usize, T)> {
        let id = self.registry.find::<T>()?.index as usize;
        Some((id, self.take_stored::<T>(entity, id)?))
    }

    /// Detach the value of descriptor `id`, stored as `T`, from its auxiliary store or its
    /// dense column. The undo journal captures the row before it changes.
    pub(super) fn take_stored<T: Clone + Send + Sync + 'static>(
        &mut self,
        entity: Entity,
        id: usize,
    ) -> Option<T> {
        let from = self.live(entity)?.location;
        if let Some(store) = self.auxiliary.get(&id) {
            if self.editing() && store.row(entity).is_some() {
                self.touch(entity);
            }
            return self.auxiliary.get_mut(&id)?.remove::<T>(entity);
        }
        self.tables.list[from.table as usize].position(id)?;
        self.touch(entity);
        let to = self.tables.edge(from.table, id, self.change_tick);
        let now = self.change_tick;
        // Record columns are not `Vec<T>`; the branch is fixed per monomorphization.
        let (at, swapped, value) = if TypeId::of::<T>() == TypeId::of::<Record>() {
            let (at, swapped, value) = self.tables.take_owned(entity, from, to, now);
            (at, swapped, *value.downcast::<T>().expect("a record"))
        } else {
            self.tables.take::<T>(entity, from, to, now)
        };
        self.repair(swapped, from);
        self.repair(Some(entity), at);
        Some(value)
    }

    /// Remove the runtime record of descriptor `id` and publish the removal as `remove` does.
    /// `false` when the entity is not live or holds no such record.
    pub(super) fn remove_record(&mut self, entity: Entity, id: usize) -> bool {
        let Some(value) = self.take_stored::<Record>(entity, id) else {
            return false;
        };
        self.note_removal(id, entity, &value);
        true
    }

    /// Start recording future additions of this component in this world.
    pub fn track_added<T: Component>(&mut self) -> Result<(), StorageError> {
        let id = self.prepare::<T>()?;
        if let Some(store) = self.auxiliary.get_mut(&id) {
            store.changes_mut().observe_adds(self.change_tick);
        } else {
            self.tables.observe_adds(id, self.change_tick);
        }
        Ok(())
    }

    /// Start recording future removals of this type.
    pub fn track_removed<T: Component>(&mut self) {
        let id = self.register::<T>().index as usize;
        self.removed.entry(id).or_default();
    }

    /// Removed entity incarnations since the last clear.
    pub fn removed<T: Component>(&self) -> &[Entity] {
        self.registry
            .find::<T>()
            .and_then(|id| self.removed.get(&(id.index as usize)))
            .map_or(&[], Vec::as_slice)
    }

    /// Advance the removal observation window for all tracked types.
    pub fn clear_removed(&mut self) {
        self.removal_epoch = self.removal_epoch.wrapping_add(1);
        self.removed.values_mut().for_each(Vec::clear);
    }

    /// Install the value-aware removal hook for a type, replacing its previous hook.
    pub fn on_remove<T: Component>(&mut self, f: impl Fn(Entity, &T) + Send + Sync + 'static) {
        let id = self.register::<T>().index as usize;
        self.hooks.insert(
            id,
            Arc::new(move |e, v| f(e, v.downcast_ref::<T>().unwrap())),
        );
    }

    /// Locate the change metadata for one component on a live entity.
    fn stamps<T: Component>(&self, entity: Entity) -> Option<(&Changes, usize)> {
        let at = self.live(entity)?.location;
        let id = self.registry.find::<T>()?.index as usize;
        if T::STORAGE != Storage::Dense {
            let s = self.auxiliary.get(&id)?;
            return Some((s.changes(), s.row(entity)?));
        }
        let table = &self.tables.list[at.table as usize];
        Some((&table.columns[table.position(id)?].changes, at.row as usize))
    }

    /// Last write or insertion tick for a component.
    pub fn changed_tick<T: Component>(&self, entity: Entity) -> Option<ChangeTick> {
        let (changes, row) = self.stamps::<T>(entity)?;
        Some(changes.written.at(row))
    }

    /// Visit rows changed since the supplied tick, skipping unchanged dense columns.
    pub fn each_changed<T: Component>(&self, last: ChangeTick, mut visit: impl FnMut(Entity, &T)) {
        let Some(id) = self.registry.find::<T>().map(|id| id.index as usize) else {
            return;
        };
        if T::STORAGE != Storage::Dense {
            let Some(store) = self.auxiliary.get(&id) else {
                return;
            };
            if !store.changes().latest.is_newer_than(last, self.change_tick) {
                return;
            }
            // Drive from the store's members, then restore physical (table, row) order.
            let mut changed: Vec<_> = store
                .member_slots()
                .filter_map(|slot| {
                    let live = self.slots.get(slot)?;
                    let e = Entity::new(self.id, slot, live.generation);
                    let row = store.row(e)?;
                    let at = live.location;
                    let written = store.changes().written.at(row);
                    written
                        .is_newer_than(last, self.change_tick)
                        .then_some((at.table, at.row, e))
                })
                .collect();
            changed.sort_unstable_by_key(|&(table, row, _)| (table, row));
            for (_, _, e) in changed {
                visit(e, store.get::<T>(e).unwrap());
            }
            return;
        }
        let Some(columns) = self.tables.values.typed::<T>(id) else {
            return;
        };
        for (table, values) in self.tables.list.iter().zip(columns) {
            let Some(pos) = table.position(id) else {
                continue;
            };
            let col = &table.columns[pos];
            if !col.changes.latest.is_newer_than(last, self.change_tick) {
                continue;
            }
            col.changes
                .written
                .each_newer(last, self.change_tick, table.entities.len(), |row| {
                    visit(table.entities[row], &values[row])
                });
        }
    }

    /// Last observed insertion tick, or the enrollment baseline for preexisting rows.
    pub fn added_tick<T: Component>(&self, entity: Entity) -> Option<ChangeTick> {
        let (changes, row) = self.stamps::<T>(entity)?;
        Some(changes.added.as_ref()?.at(row))
    }

    /// Return surplus table allocation while retaining up to `spare` slots per column.
    pub fn trim_tables(&mut self, spare: usize) {
        self.compact_tables();
        self.tables.trim(spare);
        self.identities.trim();
    }
}
