//! Reusable runtime bundle assembly for loading many entities with variable component sets.

use super::World;
use crate::reflect::Record;
use crate::table::Shape;
use crate::{Component, ComponentId, Entity, Shared, Storage, StorageError, WorldId};
use rustc_hash::FxHashMap;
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
    fn append(&mut self, world: &mut World, entity: Entity, table: u32, id: usize) {
        world.push_typed(entity, table, id, self.take().unwrap());
    }

    fn dense(&self) -> bool {
        T::STORAGE == Storage::Dense
    }

    fn reset(&mut self) {
        self.take();
    }
}

/// Staging slot for a validated runtime record.
#[derive(Default)]
struct Records {
    /// Staged record for the next row.
    value: Option<Record>,
    /// Whether the record participates in the dense signature.
    dense: bool,
}

impl Pending for Records {
    fn append(&mut self, world: &mut World, entity: Entity, table: u32, id: usize) {
        world.push_record(entity, table, id, self.value.take().unwrap());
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
    origin: WorldId,
    /// Compaction by an observer invalidates cached table and shared key indices.
    revision: u64,
    /// One reusable typed cell per registered descriptor.
    slots: Vec<Option<Box<dyn Pending>>>,
    /// Pending descriptors in insertion order.
    active: Vec<usize>,
    /// Dense signature: one bit per staged dense descriptor index, any width.
    mask: Vec<u64>,
    /// Configured shared values in descriptor order, with their current world-local keys.
    group: Vec<Group>,
    /// Tables for observed dense signatures in this grouping, keyed by [DynamicSpawner::signature].
    shapes: FxHashMap<Box<[u64]>, u32>,
}

/// Rebind a shared value after table compaction or world replacement.
type GroupResolver = Box<dyn Fn(&mut World) -> (usize, usize) + Send + Sync>;

/// A grouping request survives invalidation of its cached indices.
struct Group {
    /// Current descriptor and interned key.
    pair: (usize, usize),
    /// Owns the value used to rebuild the key.
    bind: GroupResolver,
}

impl World {
    /// Prepare a reusable variable-shape spawn stream.
    pub fn dynamic_spawner(&mut self) -> DynamicSpawner<'_> {
        DynamicSpawner {
            origin: self.id,
            revision: self.table_revision,
            world: self,
            slots: Vec::new(),
            active: Vec::new(),
            mask: Vec::new(),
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

    /// Stage one runtime record by its world-local descriptor, checked as
    /// `World::insert_record` checks it.
    pub fn write_record(&mut self, id: ComponentId, record: Record) -> Result<(), StorageError> {
        self.world.prepare_record(id, record.view())?;
        if self.origin != self.world.id {
            self.refresh_group();
        }
        let index = id.index as usize;
        if self.slots.len() <= index {
            self.slots.resize_with(index + 1, || None);
        }
        let slot = self.slots[index].get_or_insert_with(|| Box::<Records>::default());
        let cell = (slot.as_mut() as &mut dyn Any)
            .downcast_mut::<Records>()
            .unwrap();
        if cell.value.is_some() {
            return Err(StorageError::DuplicateComponent(id));
        }
        let dense = !self.world.auxiliary.contains_key(&index);
        cell.dense = dense;
        cell.value = Some(record);
        self.mark(index, dense);
        Ok(())
    }

    /// Track shape membership after a value has been successfully staged.
    #[inline]
    fn mark(&mut self, id: usize, dense: bool) {
        self.active.push(id);
        if dense {
            let word = id / u64::BITS as usize;
            if self.mask.len() <= word {
                self.mask.resize(word + 1, 0);
            }
            self.mask[word] |= 1 << (id % u64::BITS as usize);
        }
    }

    /// Set or replace a shared key for subsequent spawns.
    pub fn group<T: Clone + Send + Sync + Hash + Eq + 'static>(&mut self, value: Shared<T>) {
        self.refresh_group();
        let pair = self.world.intern_shared(value.clone());
        let position = self.group.binary_search_by_key(&pair.0, |g| g.pair.0);
        if position.is_ok_and(|p| self.group[p].pair == pair) {
            return;
        }
        let group = Group {
            pair,
            bind: Box::new(move |world| world.intern_shared(value.clone())),
        };
        self.shapes.clear();
        match position {
            Ok(p) => drop(std::mem::replace(&mut self.group[p], group)),
            Err(p) => self.group.insert(p, group),
        }
    }

    /// Rebuild grouping keys and cached tables after a revision change or world replacement.
    #[inline]
    fn refresh_group(&mut self) {
        let replaced = self.origin != self.world.id;
        if replaced || self.revision != self.world.table_revision {
            if replaced {
                self.clear();
                self.slots.clear();
            }
            for group in &mut self.group {
                group.pair = (group.bind)(self.world);
            }
            self.group.sort_unstable_by_key(|g| g.pair.0);
            self.shapes.clear();
            self.revision = self.world.table_revision;
            self.origin = self.world.id;
        }
    }

    /// Discard staged component values, preserving the grouping and allocated storage.
    pub fn clear(&mut self) {
        for id in self.active.drain(..) {
            self.slots[id].as_mut().unwrap().reset();
        }
        self.mask.fill(0);
    }

    /// The dense signature without trailing empty words, so equal shapes share one cache key.
    fn signature(&self) -> &[u64] {
        let used = self
            .mask
            .iter()
            .rposition(|&word| word != 0)
            .map_or(0, |i| i + 1);
        &self.mask[..used]
    }

    /// Publish one row and return its live entity. The next row starts empty.
    pub fn spawn(&mut self) -> Entity {
        self.refresh_group();
        let table = if let Some(&table) = self.shapes.get(self.signature()) {
            table
        } else {
            let mut shape = Shape {
                dense: self
                    .active
                    .iter()
                    .copied()
                    .filter(|&id| self.slots[id].as_ref().unwrap().dense())
                    .collect(),
                shared: self.group.iter().map(|g| g.pair).collect(),
            };
            shape.dense.sort_unstable();
            let table = self.world.tables.resolve(shape, self.world.change_tick);
            self.shapes.insert(self.signature().into(), table);
            table
        };
        let entity = self.world.spawn_at(table);
        for id in self.active.drain(..) {
            self.slots[id]
                .as_mut()
                .unwrap()
                .append(self.world, entity, table, id);
        }
        self.mask.fill(0);
        self.world.observe_spawns(&[entity]);
        entity
    }
}
