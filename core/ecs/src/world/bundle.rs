//! Typed bundle planning and runtime-defined structural spawns.

use super::reflection::Operand;
use super::{On, World};
use crate::column::{Mut, Owned};
use crate::record::record_family;
use crate::reflect::{DynValue, Record, RecordMut, RecordRef, error};
use crate::table::{Shape, Tables};
use crate::{
    Component, ComponentId, Disabled, Entity, Prefab, Reservation, Shared, Storage, StorageError,
    WorldId,
};
use std::any::TypeId;
use std::fmt;
use std::hash::Hash;

/// Most bytes one speculative growth of a tuple table reserves. Vec controls growth beyond it.
const GROWTH_BYTES: usize = 2 * 1024 * 1024;

/// Most rows one speculative growth reserves.
const GROWTH_ROWS: usize = 16_384;

/// Rows one speculative growth reserves per existing row, so a table grows to eight times its size.
const GROWTH_FACTOR: usize = 7;

/// Fewest rows one speculative growth reserves.
const MIN_GROWTH_ROWS: usize = 4;

/// Most components in one tuple bundle.
const MAX_ARITY: usize = 8;

/// A prepared tuple layout in one world.
#[derive(Clone, Copy)]
pub struct Plan {
    /// Destination table for the dense component subset.
    table: u32,
    /// Component indices in tuple order.
    ids: [u32; MAX_ARITY],
}

/// Exclusive access to resolve a tuple layout on a world cache miss.
pub struct BundlePlanner<'w>(&'w mut World);

/// One activated entity whose tuple still needs to be written.
pub struct BundleRow<'w> {
    /// World that activated the entity and owns the layout.
    world: &'w mut World,
    /// Owner of the new component values.
    entity: Entity,
    /// Resolved layout for this tuple and destination table.
    plan: Plan,
}

/// Rust component tuples of one through eight elements.
///
/// Generic callers can spawn a complete tuple through its owning world.
///
/// ```
/// use tessera_ecs::{Bundle, Component, Entity, StorageError, World};
///
/// fn spawn<B: Bundle>(world: &mut World, values: B) -> Result<Entity, StorageError> {
///     world.spawn(values)
/// }
/// #[derive(Clone, Component)]
/// struct Score(u32);
/// let mut world = World::new();
/// let entity = spawn(&mut world, (Score(17),)).unwrap();
/// assert_eq!(world.get::<Score>(entity).unwrap().0, 17);
/// ```
///
/// Planning requires authority from the world's layout cache.
///
/// ```compile_fail,E0308
/// use tessera_ecs::{Bundle, World};
/// fn layout<B: Bundle>(world: &mut World) { let _ = B::plan(world); }
/// ```
///
/// An internal tuple writer cannot be used as a free-standing row append function.
///
/// ```compile_fail,E0308
/// use tessera_ecs::{Bundle, Entity, World};
/// fn check<B: Bundle>() { let _: fn(B, &mut World, Entity, _) = B::write; }
/// ```
pub trait Bundle: sealed::Write {}

/// Only crate-owned tuple implementations may write a prepared row.
mod sealed {
    use super::*;

    /// Private operations underlying Bundle.
    pub trait Write: Sized + 'static {
        /// Resolve the tuple's component types in this world.
        fn plan(planner: BundlePlanner<'_>) -> Result<Plan, StorageError>;

        /// Append the values for this row in tuple order.
        fn write(self, row: BundleRow<'_>);
    }
}

/// Generate the tuple implementations with positional writes.
macro_rules! bundle {
    ($($ty:ident $pos:tt),+) => {
        impl<$($ty: Component),+> Bundle for ($($ty,)+) {}

        impl<$($ty: Component),+> sealed::Write for ($($ty,)+) {
            #[cold]
            #[inline(never)]
            fn plan(BundlePlanner(world): BundlePlanner<'_>) -> Result<Plan, StorageError> {
                let mut ids = [0; MAX_ARITY];
                let mut shape = Shape::default();
                $(
                    let id = world.prepare_writable::<$ty>()?;
                    if ids[..$pos].contains(&(id as u32)) {
                        return Err(StorageError::DuplicateComponent(world.register::<$ty>()));
                    }
                    ids[$pos] = id as u32;
                    if $ty::STORAGE == Storage::Dense {
                        shape.dense.push(id);
                    }
                )+
                shape.dense.sort_unstable();
                Ok(Plan { table: world.tables.resolve(shape, world.change_tick), ids })
            }

            #[inline]
            fn write(self, BundleRow { world, entity, plan }: BundleRow<'_>) {
                if $($ty::STORAGE == Storage::Dense)&&+
                    && world.tables.list[plan.table as usize].uniform_spawn
                        == Some(world.change_tick)
                {
                    $(world.tables.values
                        .typed_mut::<$ty>(plan.ids[$pos] as usize, plan.table as usize)
                        .push(self.$pos);)+
                    return;
                }
                $(world.push_typed(entity, plan.table, plan.ids[$pos] as usize, self.$pos);)+
            }
        }
    };
}

bundle!(A 0);
bundle!(A 0, B 1);
bundle!(A 0, B 1, C 2);
bundle!(A 0, B 1, C 2, D 3);
bundle!(A 0, B 1, C 2, D 3, E 4);
bundle!(A 0, B 1, C 2, D 3, E 4, F 5);
bundle!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
bundle!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);

/// A runtime bundle entry validated at build time.
struct Entry {
    /// Descriptor of the value.
    id: ComponentId,
    /// Whether it contributes a dense column.
    dense: bool,
    /// Owned input.
    value: Owned,
    /// Type-specific row insertion.
    write: fn(&mut World, Entity, u32, usize, Owned),
    /// The declaration count a runtime record was staged under; `None` for a Rust value.
    epoch: Option<u32>,
}

/// An owned variable-shaped bundle for spawning runtime and typed components together.
pub struct DynamicBundle {
    /// Catalog revision when this bundle was opened.
    revision: u64,
    /// World in which descriptors were resolved.
    world: WorldId,
    /// Checked, distinct values.
    entries: Vec<Entry>,
}

impl DynamicBundle {
    /// Create an empty builder bound to this world's descriptors.
    pub fn new(world: &World) -> Self {
        Self {
            revision: world.table_revision,
            world: world.id,
            entries: Vec::new(),
        }
    }

    /// Add a typed component. The existing contents survive validation failures.
    pub fn push<T: Component>(&mut self, world: &mut World, value: T) -> Result<(), StorageError> {
        if self.world != world.id {
            return Err(StorageError::ForeignBundle);
        }
        world.prepare_writable::<T>()?;
        let id = world.registry.find::<T>().unwrap();
        self.check(world, id)?;
        self.entries.push(Entry {
            id,
            dense: T::STORAGE == Storage::Dense,
            value: Box::new(value),
            write: push_owned::<T>,
            epoch: None,
        });
        Ok(())
    }

    /// Add component `id` built from `value`, as `push` or `push_record` adds a value: members
    /// `value` leaves out take their declared defaults, else their missing values (zero bytes,
    /// an empty string, no entity or the first variant in a runtime record). Every entity in
    /// `value` must be alive.
    pub fn push_value(
        &mut self,
        world: &mut World,
        id: ComponentId,
        value: &DynValue,
    ) -> Result<(), StorageError> {
        if self.world != world.id {
            return Err(StorageError::ForeignBundle);
        }
        match world.operand(id)? {
            Operand::Rust(ops) => {
                self.check(world, id)?;
                (ops.prepare)(world)?;
                let value = world.build_value(id, ops, value)?;
                self.entries.push(Entry {
                    id,
                    dense: ops.storage == Storage::Dense,
                    value,
                    write: ops.push,
                    epoch: None,
                });
                Ok(())
            }
            Operand::Record(record) => {
                self.check(world, id)?;
                let record = world.record_value(&record, value)?;
                self.push_record(world, id, record)
            }
        }
    }

    /// Add a runtime record after validating world, component and record. A byte-only record
    /// (`Record::from(bytes)`) fits an opaque descriptor.
    pub fn push_record(
        &mut self,
        world: &mut World,
        id: ComponentId,
        record: Record,
    ) -> Result<(), StorageError> {
        self.check(world, id)?;
        let epoch = world.prepare_record(id, record.view())?;
        self.entries.push(Entry {
            id,
            dense: !world.auxiliary.contains_key(&(id.index as usize)),
            value: Box::new(record),
            write: |world, e, table, id, value| {
                world.push_record(e, table, id, *value.downcast::<Record>().unwrap());
            },
            epoch: Some(epoch),
        });
        Ok(())
    }

    /// Recheck staged records after a catalog change: a record staged under another
    /// declaration is refused, and one staged for an opaque descriptor must fit a layout
    /// declared since.
    fn valid_for(&self, world: &World) -> bool {
        self.world == world.id
            && (self.revision == world.table_revision
                || self.entries.iter().all(|v| {
                    let Some(epoch) = v.epoch else { return true };
                    let record = v.value.downcast_ref::<Record>().expect("record entry");
                    world
                        .registry
                        .get(v.id)
                        .is_some_and(|info| info.epoch() == epoch && !info.retired())
                        && world
                            .record_layout(v.id)
                            .is_none_or(|(layout, _)| layout.check(record.view()).is_ok())
                }))
    }

    /// Verify both provenance and uniqueness.
    fn check(&self, world: &World, id: ComponentId) -> Result<(), StorageError> {
        if self.world != world.id || world.registry.get(id).is_none() {
            return Err(StorageError::InvalidComponent(id));
        }
        if self.entries.iter().any(|e| e.id == id) {
            return Err(StorageError::DuplicateComponent(id));
        }
        Ok(())
    }
}

/// Append an owned value of `T` into a validated bundle's row: the type-erased row writer.
pub(super) fn push_owned<T: Component>(
    world: &mut World,
    entity: Entity,
    table: u32,
    id: usize,
    value: Owned,
) {
    let value = value
        .downcast::<T>()
        .expect("value of its descriptor's type");
    world.push_typed(entity, table, id, *value);
}

impl fmt::Debug for DynamicBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamicBundle")
            .field("world", &self.world)
            .field("components", &self.entries.len())
            .finish()
    }
}

impl World {
    /// Validate a runtime record before staging a row, and return the declaration count it was
    /// checked under. A retired record is `InvalidComponent`; an opaque descriptor takes a
    /// byte-only record of its size.
    pub(super) fn prepare_record(
        &mut self,
        id: ComponentId,
        record: RecordRef<'_>,
    ) -> Result<u32, StorageError> {
        let info = self
            .registry
            .get(id)
            .filter(|i| i.rust_type().is_none() && !i.retired())
            .ok_or(StorageError::InvalidComponent(id))?;
        let (expected, epoch) = (info.layout().size(), info.epoch());
        if record.bytes().len() != expected {
            return Err(StorageError::InvalidSize {
                expected,
                actual: record.bytes().len(),
            });
        }
        match self.record_layout(id) {
            Some((layout, _)) => layout.check(record).map_err(StorageError::Reflection)?,
            None if !record.strings().is_empty() || !record.entities().is_empty() => {
                let slots = error("an opaque record holds no string or entity slots");
                return Err(StorageError::Reflection(slots));
            }
            None => {}
        }
        if !self.auxiliary.contains_key(&(id.index as usize)) {
            self.tables.register(id.index as usize, record_family);
        }
        Ok(epoch)
    }

    /// Append a validated runtime record to a new row.
    pub(super) fn push_record(&mut self, e: Entity, table: u32, id: usize, record: Record) {
        if let Some(store) = self.auxiliary.get_mut(&id) {
            store.insert(e, record, self.change_tick);
            return;
        }
        let values = self.tables.values.records_mut(id, table as usize);
        let row = values.len();
        values.push(record);
        let table = &mut self.tables.list[table as usize];
        if table.uniform_spawn != Some(self.change_tick) {
            table.uniform_spawn = None;
            let pos = table.position(id).unwrap();
            table.columns[pos].changes.push(
                row,
                self.change_tick,
                self.change_tick,
                self.change_tick,
            );
        }
    }

    /// Resolve the tuple once per world and share its plan between single and batch spawn.
    #[inline]
    fn bundle_plan<B: Bundle>(&mut self) -> Result<Plan, StorageError> {
        let key = TypeId::of::<B>();
        if let Some((last, plan)) = self.last_plan
            && last == key
        {
            return Ok(plan);
        }
        let plan = if let Some(&plan) = self.plans.get(&key) {
            plan
        } else {
            let plan = B::plan(BundlePlanner(self))?;
            self.plans.insert(key, plan);
            plan
        };
        self.last_plan = Some((key, plan));
        Ok(plan)
    }

    /// Append one typed value into a validated bundle's row.
    #[inline]
    pub(super) fn push_typed<T: Component>(
        &mut self,
        entity: Entity,
        table: u32,
        id: usize,
        value: T,
    ) {
        if T::STORAGE != Storage::Dense {
            self.auxiliary
                .get_mut(&id)
                .unwrap()
                .insert(entity, value, self.change_tick);
            return;
        }
        let values = self.tables.values.typed_mut::<T>(id, table as usize);
        let row = values.len();
        values.push(value);
        let table = &mut self.tables.list[table as usize];
        if table.uniform_spawn == Some(self.change_tick) {
            return;
        }
        table.uniform_spawn = None;
        let pos = table.position(id).unwrap();
        let col = &mut table.columns[pos];
        col.changes
            .push(row, self.change_tick, self.change_tick, self.change_tick);
    }

    /// Spawn a prefab definition with a complete tuple, hidden from ordinary gameplay queries.
    pub fn spawn_prefab<B: Bundle>(&mut self, bundle: B) -> Result<Entity, StorageError> {
        let mut plan = self.bundle_plan::<B>()?;
        let mut shape = self.tables.list[plan.table as usize].shape.clone();
        let prefab = self.prepare::<Prefab>()?;
        let disabled = self.prepare::<Disabled>()?;
        let mut add = |id| match shape.dense.binary_search(&id) {
            Ok(_) => false,
            Err(pos) => {
                shape.dense.insert(pos, id);
                true
            }
        };
        let add_prefab = add(prefab);
        let add_disabled = add(disabled);
        plan.table = self.tables.resolve(shape, self.change_tick);
        let e = self.spawn_at(plan.table);
        bundle.write(BundleRow {
            world: self,
            entity: e,
            plan,
        });
        if add_prefab {
            self.push_typed(e, plan.table, prefab, Prefab);
        }
        if add_disabled {
            self.push_typed(e, plan.table, disabled, Disabled);
        }
        self.observe_spawns(&[e]);
        Ok(e)
    }

    /// Spawn a typed component tuple, resolving its shape once per world.
    #[inline]
    pub fn spawn<B: Bundle>(&mut self, bundle: B) -> Result<Entity, StorageError> {
        let plan = self.bundle_plan::<B>()?;
        let table = &self.tables.list[plan.table as usize];
        if table.entities.len() == table.entities.capacity() {
            self.grow_tuple_table(plan.table);
        }
        let entity = self.spawn_at(plan.table);
        bundle.write(BundleRow {
            world: self,
            entity,
            plan,
        });
        self.observe_spawns(&[entity]);
        Ok(entity)
    }

    /// Publish a command's reserved handle directly with its validated bundle.
    pub(super) fn spawn_reserved<B: Bundle>(
        &mut self,
        ticket: Reservation,
        bundle: B,
    ) -> Result<(), StorageError> {
        let entity = ticket.entity();
        if entity.world() != self.id {
            return Err(StorageError::MissingEntity(entity));
        }
        let plan = self.bundle_plan::<B>()?;
        self.activate(entity, plan.table);
        ticket.commit();
        bundle.write(BundleRow {
            world: self,
            entity,
            plan,
        });
        self.observe_spawns(&[entity]);
        Ok(())
    }

    /// Grow a busy tuple's columns together, reducing copies while the table is filling.
    #[cold]
    fn grow_tuple_table(&mut self, index: u32) {
        let table = &mut self.tables.list[index as usize];
        let row_bytes = table
            .shape
            .dense
            .iter()
            .fold(size_of::<Entity>(), |bytes, &id| {
                bytes.saturating_add(self.registry.entry(id).layout().size())
            });
        let budget = (GROWTH_BYTES / row_bytes).clamp(1, GROWTH_ROWS);
        let additional = table
            .entities
            .len()
            .saturating_mul(GROWTH_FACTOR)
            .max(MIN_GROWTH_ROWS)
            .min(budget);
        table.entities.reserve(additional);
        self.slots.reserve(additional);
        self.uids.reserve(additional);
        for &id in &table.shape.dense {
            self.tables
                .values
                .get_mut(id)
                .column_mut(index as usize)
                .reserve_rows(additional);
        }
    }

    /// Spawn multiple tuples in input order. The input is consumed before the world changes.
    pub fn spawn_batch<B: Bundle>(
        &mut self,
        bundles: impl IntoIterator<Item = B>,
    ) -> Result<Vec<Entity>, StorageError> {
        // The caller's iterator is the only user code here, so a panic in it leaves no row.
        let bundles: Vec<B> = bundles.into_iter().collect();
        let plan = self.bundle_plan::<B>()?;
        let count = bundles.len();
        self.slots.reserve(count);
        self.uids.reserve(count);
        let table = &mut self.tables.list[plan.table as usize];
        table.entities.reserve(count);
        for &id in &table.shape.dense {
            self.tables
                .values
                .get_mut(id)
                .column_mut(plan.table as usize)
                .reserve_rows(count);
        }
        let mut entities = Vec::with_capacity(count);
        for bundle in bundles {
            let entity = self.spawn_at(plan.table);
            bundle.write(BundleRow {
                world: self,
                entity,
                plan,
            });
            entities.push(entity);
        }
        self.observe_spawns(&entities);
        Ok(entities)
    }

    /// Spawn a runtime bundle prepared in this world. A foreign bundle is returned intact.
    pub fn spawn_dynamic(&mut self, bundle: DynamicBundle) -> Result<Entity, DynamicBundle> {
        if !bundle.valid_for(self) {
            return Err(bundle);
        }
        Ok(self.spawn_with_shape(bundle, Shape::default()))
    }

    /// Spawn a variable-shaped bundle directly into a table keyed by a shared component.
    pub fn spawn_dynamic_in<T: Clone + Eq + Hash + Send + Sync + 'static>(
        &mut self,
        bundle: DynamicBundle,
        shared: Shared<T>,
    ) -> Result<Entity, DynamicBundle> {
        if !bundle.valid_for(self) {
            return Err(bundle);
        }
        let key = self.intern_shared(shared);
        Ok(self.spawn_with_shape(
            bundle,
            Shape {
                dense: Vec::new(),
                shared: vec![key],
            },
        ))
    }

    /// Resolve and populate a validated dynamic bundle's final shape.
    fn spawn_with_shape(&mut self, bundle: DynamicBundle, mut shape: Shape) -> Entity {
        shape.dense.extend(
            bundle
                .entries
                .iter()
                .filter(|e| e.dense)
                .map(|e| e.id.index as usize),
        );
        shape.dense.sort_unstable();
        let dest = self.tables.resolve(shape, self.change_tick);
        let entity = self.spawn_at(dest);
        for e in bundle.entries {
            (e.write)(self, entity, dest, e.id.index as usize, e.value);
        }
        self.observe_spawns(&[entity]);
        entity
    }

    /// Attach or replace a runtime record after checking it against the component's layout. A
    /// byte-only record (`Record::from(bytes)`) fits an opaque descriptor.
    pub fn insert_record(
        &mut self,
        e: Entity,
        id: ComponentId,
        mut record: Record,
    ) -> Result<(), StorageError> {
        let from = self.live(e).ok_or(StorageError::MissingEntity(e))?.location;
        self.prepare_record(id, record.view())?;
        let key = id.index as usize;
        self.touch(e);
        let event = if let Some(aux) = self.auxiliary.get_mut(&key) {
            if aux.insert(e, record, self.change_tick).is_some() {
                On::Set
            } else {
                On::Add
            }
        } else if self.update_record(e, key, |row| {
            row.swap(&mut record.view_mut());
            true
        }) == Some(true)
        {
            On::Set
        } else {
            let to = self.tables.edge(from.table, key, self.change_tick);
            let (at, swapped) = self.tables.migrate(e, from, to, self.change_tick);
            self.repair(swapped, from);
            self.repair(Some(e), at);
            self.push_record(e, to, key, record);
            On::Add
        };
        self.notify(key, event, e);
        Ok(())
    }

    /// Borrow an entity's runtime record. `None` for a dead or foreign entity, a missing
    /// record, a Rust component and a retired record.
    pub fn get_record(&self, entity: Entity, id: ComponentId) -> Option<RecordRef<'_>> {
        self.registry
            .get(id)
            .filter(|i| i.rust_type().is_none() && !i.retired())?;
        self.record_at(entity, id.index as usize)
    }

    /// Borrow the record of descriptor `index` on a live entity, in its sparse store or its
    /// dense column.
    #[inline]
    pub(super) fn record_at(&self, entity: Entity, index: usize) -> Option<RecordRef<'_>> {
        let at = self.live(entity)?.location;
        if let Some(store) = self.auxiliary.get(&index) {
            return Some(store.get::<Record>(entity)?.view());
        }
        self.tables.list[at.table as usize].position(index)?;
        let column = self
            .tables
            .values
            .records(index)?
            .table(at.table as usize)?;
        Some(column.row(at.row as usize))
    }

    /// Update an entity's runtime record of descriptor `index` in place, as `Mut::try_update`
    /// does: `f` returns whether it changed the record; a change stamps the row and the undo
    /// history captures it first. `None` when the entity holds no such record.
    pub(super) fn update_record(
        &mut self,
        e: Entity,
        index: usize,
        f: impl FnOnce(&mut RecordMut<'_>) -> bool,
    ) -> Option<bool> {
        if self.auxiliary.contains_key(&index) {
            let mut record = self.aux_mut::<Record>(e, index)?;
            return Some(record.try_update(|r| f(&mut r.view_mut())));
        }
        let at = self.live(e)?.location;
        let pos = self.tables.list[at.table as usize].position(index)?;
        self.touch(e);
        let now = self.change_tick;
        let Tables { list, values, .. } = &mut self.tables;
        let table = &mut list[at.table as usize];
        table.uniform_spawn = None;
        let column = values.records_mut(index, at.table as usize);
        let len = column.len();
        let mut row = column.row_mut(at.row as usize);
        let changes = &mut table.columns[pos].changes;
        let mut tracked = Mut::new(&mut row, changes, at.row as usize, len, now);
        Some(tracked.try_update(f))
    }
}
