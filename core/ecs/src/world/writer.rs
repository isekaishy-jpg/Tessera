//! Reusable runtime bundle assembly for loading many entities with variable component sets.

use super::World;
use crate::table::Shape;
use crate::{Component, ComponentId, Entity, Shared, Storage, StorageError};
use std::any::Any;
use std::hash::Hash;
use std::marker::PhantomData;

/// Resolved typed descriptor for a runtime bundle writer.
pub struct ComponentKey<T> {
    /// World-qualified identity.
    id: ComponentId,
    /// Invariance prevents covariance from changing the key's concrete Rust type.
    marker: PhantomData<fn(T) -> T>,
}
impl<T> Copy for ComponentKey<T> {}
impl<T> Clone for ComponentKey<T> {
    fn clone(&self) -> Self {
        *self
    }
}

/// A reusable slot owning one pending value between write and spawn.
trait Pending: Any {
    /// Publish the initialized slot to a validated entity row.
    fn append(&mut self, world: &mut World, entity: Entity, table: u32, id: usize);
    /// Whether this type contributes to the dense shape.
    fn dense(&self) -> bool;
    /// Drop the value staged in this slot.
    fn reset(&mut self);
}

impl<T: Component> Pending for Option<T> {
    fn append(&mut self, world: &mut World, e: Entity, t: u32, id: usize) {
        world.push_value(e, t, id, self.take().unwrap());
    }
    fn dense(&self) -> bool {
        T::STORAGE == Storage::Dense
    }
    fn reset(&mut self) {
        self.take();
    }
}

/// Staging slot for a validated opaque component.
#[derive(Default)]
struct Bytes {
    /// Staged bytes for the next row.
    value: Option<Box<[u8]>>,
    /// Whether the record participates in the dense signature.
    dense: bool,
}

impl Pending for Bytes {
    fn append(&mut self, world: &mut World, e: Entity, table: u32, id: usize) {
        world.push_bytes(e, table, id, self.value.take().unwrap());
    }
    fn dense(&self) -> bool {
        self.dense
    }
    fn reset(&mut self) {
        self.value.take();
    }
}

/// Assemble and publish runtime-selected shapes without allocating one box per component per row.
/// Resolving keys once amortizes metadata lookup across a scene or script batch.
pub struct DynamicSpawner<'a> {
    /// Exclusive world borrow permits structural publication and observer callbacks.
    world: &'a mut World,
    /// Provenance of the cached descriptor indices.
    origin: crate::entity::WorldId,
    /// Compaction by an observer invalidates cached table and shared key indices.
    revision: u64,
    /// Owned shared group values for reinterning after a callback compacts the world.
    regroup: Vec<(usize, GroupResolver)>,
    /// One reusable typed cell per registered descriptor.
    slots: Vec<Option<Box<dyn Pending>>>,
    /// Pending descriptors in insertion order.
    active: Vec<usize>,
    /// Dense signature for common schemas with at most 64 component indices.
    mask: u64,
    /// Whether every dense descriptor in the current bundle fits in mask.
    small: bool,
    /// Shared grouping for subsequently spawned rows.
    group: Vec<(usize, usize)>,
    /// Tables for observed small signatures in this grouping.
    shapes: rustc_hash::FxHashMap<u64, u32>,
}

/// Restore an owned shared grouping value after its old table was retired.
type GroupResolver = Box<dyn Fn(&mut World) -> (usize, usize) + Send + Sync>;

impl World {
    /// Prepare a reusable variable-shape spawn stream.
    pub fn dynamic_spawner(&mut self) -> DynamicSpawner<'_> {
        DynamicSpawner {
            origin: self.id,
            revision: self.table_revision,
            regroup: Vec::new(),
            world: self,
            slots: Vec::new(),
            active: Vec::new(),
            mask: 0,
            small: true,
            group: Vec::new(),
            shapes: Default::default(),
        }
    }
}

impl DynamicSpawner<'_> {
    /// Resolve a type once. Keys can be reused by another spawner for the same world.
    pub fn key<T: Component>(&mut self) -> Result<ComponentKey<T>, StorageError> {
        let id = self.world.prepare_writable::<T>()?;
        self.slot::<T>(id);
        Ok(ComponentKey {
            id: self.world.registry.find::<T>().unwrap(),
            marker: PhantomData,
        })
    }

    /// Create per-type staging storage on first use.
    #[inline]
    fn slot<T: Component>(&mut self, id: usize) -> &mut Option<T> {
        if self.origin != self.world.id {
            self.refresh_group();
        }
        if self.slots.len() <= id {
            self.slots.resize_with(id + 1, || None);
        }
        let slot = self.slots[id].get_or_insert_with(|| Box::new(None::<T>));
        (slot.as_mut() as &mut dyn Any).downcast_mut().unwrap()
    }

    /// Stage one value. Duplicates leave the previous pending value intact.
    #[inline]
    pub fn write<T: Component>(
        &mut self,
        key: ComponentKey<T>,
        value: T,
    ) -> Result<(), StorageError> {
        if key.id.world != self.world.id {
            return Err(StorageError::InvalidComponent(key.id));
        }
        let id = key.id.index as usize;
        let slot = self.slot::<T>(id);
        if slot.is_some() {
            return Err(StorageError::DuplicateComponent(key.id));
        }
        *slot = Some(value);
        self.mark(id, T::STORAGE == Storage::Dense);
        Ok(())
    }

    /// Stage one opaque runtime component by its world-local descriptor.
    pub fn write_bytes(&mut self, id: ComponentId, bytes: &[u8]) -> Result<(), StorageError> {
        self.world.prepare_bytes(id, bytes)?;
        if self.origin != self.world.id {
            self.refresh_group();
        }
        let index = id.index as usize;
        if self.slots.len() <= index {
            self.slots.resize_with(index + 1, || None);
        }
        let slot = self.slots[index].get_or_insert_with(|| Box::<Bytes>::default());
        let cell = (slot.as_mut() as &mut dyn Any)
            .downcast_mut::<Bytes>()
            .unwrap();
        if cell.value.is_some() {
            return Err(StorageError::DuplicateComponent(id));
        }
        let dense = !self.world.auxiliary.contains_key(&index);
        cell.dense = dense;
        cell.value = Some(bytes.into());
        self.mark(index, dense);
        Ok(())
    }

    /// Track shape membership after a value has been successfully staged.
    #[inline]
    fn mark(&mut self, id: usize, dense: bool) {
        self.active.push(id);
        if dense {
            if id < 64 {
                self.mask |= 1 << id;
            } else {
                self.small = false;
            }
        }
    }

    /// Set or replace a shared key for subsequent spawns.
    pub fn group<T: Clone + Send + Sync + Hash + Eq + 'static>(&mut self, value: Shared<T>) {
        self.refresh_group();
        let pinned = (!self.world.observers.is_empty()).then(|| value.clone());
        let (id, key) = self.world.intern_shared(value);
        match self.group.binary_search_by_key(&id, |&(c, _)| c) {
            Ok(p) if self.group[p].1 == key => return,
            Ok(p) => self.group[p].1 = key,
            Err(p) => self.group.insert(p, (id, key)),
        }
        if let Some(value) = pinned {
            self.regroup.retain(|(old, _)| *old != id);
            self.regroup.push((
                id,
                Box::new(move |world| world.intern_shared(value.clone())),
            ));
        }
        self.shapes.clear();
    }

    /// Rebuild just the grouping keys and table cache when an observer compacted the world.
    #[inline]
    fn refresh_group(&mut self) {
        let replaced = self.origin != self.world.id;
        if replaced || self.revision != self.world.table_revision {
            if replaced {
                self.clear();
                self.slots.clear();
            }
            self.group.clear();
            for (id, bind) in &mut self.regroup {
                let pair = bind(self.world);
                *id = pair.0;
                self.group.push(pair);
            }
            self.group.sort_unstable();
            self.shapes.clear();
            self.revision = self.world.table_revision;
            self.origin = self.world.id;
        }
    }

    /// Discard staged component values, preserving the grouping and allocated storage.
    pub fn clear(&mut self) {
        while let Some(id) = self.active.pop() {
            if id < 64 {
                self.mask &= !(1 << id);
            }
            self.slots[id].as_mut().unwrap().reset();
        }
        self.mask = 0;
        self.small = true;
    }

    /// Publish one row and return its live entity. The next row starts empty.
    pub fn spawn(&mut self) -> Entity {
        self.refresh_group();
        let cached = self
            .small
            .then(|| self.shapes.get(&self.mask).copied())
            .flatten();
        let table = cached.unwrap_or_else(|| {
            let mut shape = Shape {
                dense: self
                    .active
                    .iter()
                    .copied()
                    .filter(|&id| self.slots[id].as_ref().unwrap().dense())
                    .collect(),
                shared: self.group.clone(),
            };
            shape.dense.sort_unstable();
            let t = self.world.tables.resolve(shape, self.world.tick);
            if self.small {
                self.shapes.insert(self.mask, t);
            }
            t
        });
        let entity = self.world.spawn_at(table);
        for id in self.active.drain(..) {
            self.slots[id]
                .as_mut()
                .unwrap()
                .append(self.world, entity, table, id);
        }
        self.mask = 0;
        self.small = true;
        self.world.observe_spawn(entity);
        self.world.flush_observers();
        entity
    }
}
