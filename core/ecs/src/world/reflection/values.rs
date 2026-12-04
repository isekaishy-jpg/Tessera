//! Value operations by component id: presence, borrows, tracked updates, insertion from logical
//! or owned values, removal, and the collection edits of a handle's node.

use super::{Access, Descriptor, component_mut, plan, root, unavailable};
use crate::column::Owned;
use crate::reflect::{
    ByteLayout, DynError, DynValue, FieldPath, Kind, MapKey, PathStep, ValuePlan,
};
use crate::world::World;
use crate::world::bundle::push_owned;
use crate::{Component, ComponentId, Entity, FieldHandle, Reflect, Schema, Storage, StorageError};
use std::any::type_name;
use std::sync::Arc;

/// Borrow the node `steps` select in an entity's component of descriptor `index`.
type Get = for<'w> fn(&'w World, Entity, usize, &[PathStep]) -> Option<&'w dyn Reflect>;

/// Run a tracked update on the node `steps` select; `None` when the node is absent.
type Update = fn(
    &mut World,
    Entity,
    usize,
    &[PathStep],
    &mut dyn FnMut(&mut dyn Reflect) -> bool,
) -> Option<bool>;

/// Construct a component from a logical value with its construction plan.
type Build = fn(&World, &ValuePlan, &DynValue) -> Result<Owned, DynError>;

/// Per-type operations on whole values, installed by `World::reflect::<T>` and kept in the
/// component's descriptor only, so field handles keep their size.
#[derive(Clone, Copy)]
pub(in crate::world) struct ValueOps {
    /// Borrow a node of a live entity's component.
    get: Get,
    /// Tracked, undo-captured update of a node through `Mut::try_update`.
    update: Update,
    /// Construction from a logical value.
    build: Build,
    /// Clone a live entity's component.
    clone: fn(&World, Entity, usize) -> Option<Owned>,
    /// `World::insert` of an owned value of this type.
    insert: fn(&mut World, Entity, Owned) -> Result<(), StorageError>,
    /// `World::prepare_writable`: storage and table factories before a bundle stages a value.
    pub(in crate::world) prepare: fn(&mut World) -> Result<(), StorageError>,
    /// The `DynamicBundle` row writer.
    pub(in crate::world) push: fn(&mut World, Entity, u32, usize, Owned),
    /// `World::remove`, which keeps an instance's `Prefab`.
    remove: fn(&mut World, Entity) -> bool,
    /// An owned value as its reflected type.
    view: fn(&Owned) -> &dyn Reflect,
    /// Clone an owned value.
    copy: fn(&Owned) -> Owned,
    /// Storage policy of the type.
    pub(in crate::world) storage: Storage,
    /// Rust type name, for `StorageError::ManagedComponent`.
    name: &'static str,
}

impl ValueOps {
    /// The operations of `T`.
    pub(super) fn of<T: Component + Reflect>() -> Self {
        Self {
            get: get::<T>,
            update: update::<T>,
            build: |w, plan, value| plan.build::<T>(value, w).map(|v| Box::new(v) as Owned),
            clone: |w, e, index| {
                let at = w.live(e)?.location;
                Some(Box::new(root::<T>(w, e, at, index)?.clone()))
            },
            insert: |w, e, value| w.insert(e, *downcast::<T>(value)).map(drop),
            prepare: |w| w.prepare_writable::<T>().map(drop),
            push: push_owned::<T>,
            remove: |w, e| w.remove::<T>(e).is_some(),
            view: |value| view::<T>(value),
            copy: |value| Box::new(view::<T>(value).clone()),
            storage: T::STORAGE,
            name: type_name::<T>(),
        }
    }
}

/// An owned value known to hold a `T`.
fn downcast<T: 'static>(value: Owned) -> Box<T> {
    value.downcast().expect("value of its descriptor's type")
}

/// A borrowed owned value known to hold a `T`.
fn view<T: Reflect>(value: &Owned) -> &T {
    value
        .downcast_ref()
        .expect("value of its descriptor's type")
}

/// Follow `steps` from a live entity's component.
fn get<'w, T: Component + Reflect>(
    w: &'w World,
    e: Entity,
    index: usize,
    steps: &[PathStep],
) -> Option<&'w dyn Reflect> {
    let at = w.live(e)?.location;
    let root: &dyn Reflect = root::<T>(w, e, at, index)?;
    steps.iter().try_fold(root, |value, step| value.child(step))
}

/// Update the node `steps` select under the component's tracked borrow.
fn update<T: Component + Reflect>(
    w: &mut World,
    e: Entity,
    index: usize,
    steps: &[PathStep],
    f: &mut dyn FnMut(&mut dyn Reflect) -> bool,
) -> Option<bool> {
    let mut component = component_mut::<T>(w, e, index)?;
    let mut found = true;
    let updated = component.try_update(|value| {
        let mut node: &mut dyn Reflect = value;
        for step in steps {
            let Some(child) = node.child_mut(step) else {
                found = false;
                return false;
            };
            node = child;
        }
        f(node)
    });
    found.then_some(updated)
}

/// An owned copy of one component's value, from [`World::clone_id`]: the exact native value of
/// a Rust component, or the bytes of a runtime record. A clone pastes again.
pub struct ComponentValue {
    /// The component, in the world that cloned it.
    component: ComponentId,
    /// The value: the Rust type, or a record's `Box<[u8]>`.
    value: Owned,
    /// The Rust type's operations; `None` for a runtime record.
    ops: Option<ValueOps>,
}

impl ComponentValue {
    /// The component this value belongs to.
    pub fn component(&self) -> ComponentId {
        self.component
    }

    /// The value as a reflected Rust value; `None` for a runtime record.
    pub fn as_reflect(&self) -> Option<&dyn Reflect> {
        Some((self.ops?.view)(&self.value))
    }
}

impl Clone for ComponentValue {
    fn clone(&self) -> Self {
        let value = match self.ops {
            Some(ops) => (ops.copy)(&self.value),
            None => Box::new(Box::<[u8]>::from(record(&self.value))),
        };
        Self {
            component: self.component,
            value,
            ops: self.ops,
        }
    }
}

/// The bytes of a runtime record's owned value.
fn record(value: &Owned) -> &[u8] {
    value
        .downcast_ref::<Box<[u8]>>()
        .expect("runtime record bytes")
}

/// What a component id names for a value operation.
pub(in crate::world) enum Operand {
    /// A reflected Rust component of dense or sparse storage.
    Rust(ValueOps),
    /// A runtime record: its layout and the schema its paths are checked against.
    Record(Arc<ByteLayout>, Arc<Schema>),
}

/// Whether a leaf of `kind` reads as the `DynValue` of its borrowed leaf.
pub(super) fn scalar(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Bool
            | Kind::U32
            | Kind::I32
            | Kind::U64
            | Kind::F32
            | Kind::F64
            | Kind::String
            | Kind::Entity
            | Kind::Vec3
            | Kind::DVec3
            | Kind::Quat
    )
}

impl World {
    /// Whether `e` holds the component `id` in any storage: a dense column, sparse or toggle
    /// membership, or a shared value of its table. `false` for a dead or foreign entity and for
    /// an id of another world.
    pub fn has_id(&self, e: Entity, id: ComponentId) -> bool {
        if self.registry.get(id).is_none() {
            return false;
        }
        let Some(live) = self.live(e) else {
            return false;
        };
        let index = id.index as usize;
        let table = &self.tables.list[live.location.table as usize];
        table.position(index).is_some()
            || self
                .auxiliary
                .get(&index)
                .is_some_and(|s| s.row(e).is_some())
            || table
                .shape
                .shared
                .iter()
                .any(|&(shared, _)| shared == index)
    }

    /// Borrow `e`'s reflected Rust component `id`. `None` for a dead entity, a missing
    /// component, a runtime record, a toggle and an id without a reflection descriptor.
    pub fn get_id(&self, e: Entity, id: ComponentId) -> Option<&dyn Reflect> {
        let ops = typed(self.descriptor(id)?)?;
        (ops.get)(self, e, id.index as usize, &[])
    }

    /// Update `e`'s reflected Rust component `id` in place, as `Mut::try_update` does: `f`
    /// returns whether it changed the value, and `Ok(false)` leaves the value, its change tick
    /// and the undo history as they were. A runtime record is refused; use a root handle with
    /// `read_value` and `assign_value`.
    pub fn update_id(
        &mut self,
        e: Entity,
        id: ComponentId,
        f: impl FnOnce(&mut dyn Reflect) -> bool,
    ) -> Result<bool, StorageError> {
        let ops = self.rust_operand(id)?;
        self.present(e, id, ops)?;
        Ok(self.apply(e, id.index as usize, ops, &[], f))
    }

    /// Remove `e`'s component `id`, a Rust component through `remove` or a runtime record, with
    /// its removal hook, log and observers. `false` for a dead entity, a missing component and
    /// an id no value operation accepts, managed components included.
    pub fn remove_id(&mut self, e: Entity, id: ComponentId) -> bool {
        match self.operand(id) {
            Ok(Operand::Rust(ops)) => (ops.remove)(self, e),
            Ok(Operand::Record(..)) => self.remove_record(e, id.index as usize),
            Err(_) => false,
        }
    }

    /// Insert or replace `e`'s component `id` built from `value`, as `insert` or `insert_bytes`
    /// does: replacement hook, Add or Set observer, undo capture. Members `value` leaves out
    /// take their declared defaults, else their missing values; a runtime record's take zero
    /// bytes. Every entity in `value` must be alive.
    pub fn insert_value(
        &mut self,
        e: Entity,
        id: ComponentId,
        value: &DynValue,
    ) -> Result<(), StorageError> {
        match self.operand(id)? {
            Operand::Rust(ops) => {
                self.live(e).ok_or(StorageError::MissingEntity(e))?;
                let built = self.build_value(id, ops, value)?;
                (ops.insert)(self, e, built)
            }
            Operand::Record(layout, schema) => {
                self.live(e).ok_or(StorageError::MissingEntity(e))?;
                let bytes = record_bytes(&layout, schema, value)?;
                self.insert_bytes(e, id, &bytes)
            }
        }
    }

    /// An owned copy of `e`'s component `id`, a reflected Rust component or a runtime record.
    /// `None` for a dead or foreign entity, a missing component, a toggle and an id without a
    /// reflection descriptor.
    pub fn clone_id(&self, e: Entity, id: ComponentId) -> Option<ComponentValue> {
        let descriptor = self.descriptor(id)?;
        let (value, ops) = match &descriptor.access {
            Access::Typed(_, ops, _) if ops.storage != Storage::Toggle => {
                ((ops.clone)(self, e, id.index as usize)?, Some(*ops))
            }
            Access::Typed(..) => return None,
            Access::Bytes(..) => (
                Box::new(Box::<[u8]>::from(self.get_bytes(e, id)?)) as Owned,
                None,
            ),
        };
        Some(ComponentValue {
            component: id,
            value,
            ops,
        })
    }

    /// Insert or replace `e`'s component with `value`, its exact native value or record bytes,
    /// as `insert` or `insert_bytes` does. A value of another world is refused.
    pub fn insert_id(&mut self, e: Entity, value: ComponentValue) -> Result<(), StorageError> {
        let id = value.component;
        let operand = self.operand(id)?;
        self.live(e).ok_or(StorageError::MissingEntity(e))?;
        match operand {
            Operand::Rust(ops) => (ops.insert)(self, e, value.value),
            Operand::Record(..) => self.insert_bytes(e, id, record(&value.value)),
        }
    }

    /// Whether only the world API changes values of component `id` (`Component::MANAGED`, as
    /// `Target<R>` and `Targets<R>` are). `false` for an id of another world.
    pub fn is_managed(&self, id: ComponentId) -> bool {
        self.registry.get(id).is_some_and(|info| info.managed())
    }

    /// Borrow the node `handle` selects in `e`'s reflected Rust component. `None` for a dead
    /// entity, a missing component or node, a runtime record and a handle of another world or
    /// registration.
    pub fn read_at(&self, e: Entity, handle: &FieldHandle) -> Option<&dyn Reflect> {
        let ops = typed(self.field_descriptor(handle)?)?;
        (ops.get)(
            self,
            e,
            handle.component.index as usize,
            handle.path.steps(),
        )
    }

    /// Update the node `handle` selects in place, as `update_id` updates a whole component. A
    /// missing node is `StorageError::Value(DynError::Unavailable)`.
    pub fn update_at(
        &mut self,
        e: Entity,
        handle: &FieldHandle,
        f: impl FnOnce(&mut dyn Reflect) -> bool,
    ) -> Result<bool, StorageError> {
        let ops = self.handle_operand(handle)?;
        let index = self.node_present(e, handle, ops)?;
        Ok(self.apply(e, index, ops, handle.path.steps(), f))
    }

    /// Insert `value` at `index` of the list `handle` selects, in one tracked write. An index
    /// past the list's length is `DynError::OutOfRange`; an array refuses with `DynError::Length`;
    /// an empty option on the path is `DynError::Unavailable`. Every entity in `value` must be
    /// alive; the list's other elements are not checked.
    pub fn list_insert(
        &mut self,
        e: Entity,
        handle: &FieldHandle,
        index: usize,
        value: &DynValue,
    ) -> Result<(), StorageError> {
        let ops = self.handle_operand(handle)?;
        self.node_present(e, handle, ops)?;
        let mut list = self.read_value(e, handle).map_err(StorageError::Value)?;
        let items = match &mut list {
            DynValue::List(items) => items,
            DynValue::None => return Err(StorageError::Value(unavailable(handle))),
            _ => {
                return Err(StorageError::Value(DynError::WrongType {
                    path: handle.path.text().to_owned(),
                    expected: "list",
                }));
            }
        };
        let element = format!("{}[{index}]", handle.path.text());
        if index > items.len() {
            return Err(StorageError::Value(DynError::OutOfRange { path: element }));
        }
        self.check_entities(&element, value)
            .map_err(StorageError::Value)?;
        items.insert(index, value.clone());
        self.write_value(e, handle, &list)
            .map_err(StorageError::Value)
    }

    /// Insert or replace the entry under `key` of the map `handle` selects, in one tracked
    /// write. A key that does not fit the map's key type is refused with its `DynError`; an
    /// empty option on the path is `DynError::Unavailable`. Every entity in `key` and `value`
    /// must be alive; the map's other entries are not checked.
    pub fn map_insert(
        &mut self,
        e: Entity,
        handle: &FieldHandle,
        key: &MapKey,
        value: &DynValue,
    ) -> Result<(), StorageError> {
        let ops = self.handle_operand(handle)?;
        self.node_present(e, handle, ops)?;
        let entry = handle.key(key.clone()).map_err(StorageError::Value)?;
        let mut map = self.read_value(e, handle).map_err(StorageError::Value)?;
        let entries = match &mut map {
            DynValue::Map(entries) => entries,
            DynValue::None => return Err(StorageError::Value(unavailable(handle))),
            _ => unreachable!("a handle that composes a key selects a map or an option of one"),
        };
        let key = DynValue::from(key);
        let path = entry.path.text();
        self.check_entities(path, &key)
            .and_then(|()| self.check_entities(path, value))
            .map_err(StorageError::Value)?;
        match entries.iter_mut().find(|(k, _)| *k == key) {
            Some((_, old)) => *old = value.clone(),
            None => entries.push((key, value.clone())),
        }
        self.write_value(e, handle, &map)
            .map_err(StorageError::Value)
    }

    /// What `id` names for a value operation: `InvalidComponent` for a foreign id, an id without
    /// a reflection descriptor (shared values and unreflected types) and a toggle;
    /// `ManagedComponent` for a managed Rust component.
    pub(in crate::world) fn operand(&self, id: ComponentId) -> Result<Operand, StorageError> {
        let descriptor = self
            .descriptor(id)
            .ok_or(StorageError::InvalidComponent(id))?;
        self.operand_of(descriptor, id)
    }

    /// [`World::operand`] of a known descriptor.
    fn operand_of(
        &self,
        descriptor: &Descriptor,
        id: ComponentId,
    ) -> Result<Operand, StorageError> {
        match &descriptor.access {
            Access::Typed(_, ops, _) if ops.storage == Storage::Toggle => {
                Err(StorageError::InvalidComponent(id))
            }
            Access::Typed(_, ops, _) if self.is_managed(id) => {
                Err(StorageError::ManagedComponent(ops.name))
            }
            Access::Typed(_, ops, _) => Ok(Operand::Rust(*ops)),
            Access::Bytes(layout, _) => Ok(Operand::Record(
                Arc::clone(layout),
                Arc::clone(&descriptor.schema),
            )),
        }
    }

    /// The Rust operations of `id`; a runtime record is `InvalidComponent`.
    fn rust_operand(&self, id: ComponentId) -> Result<ValueOps, StorageError> {
        self.rust_ops(self.descriptor(id), id)
    }

    /// The Rust operations of a handle's component; a handle of another world or registration
    /// and a runtime record are `InvalidComponent`.
    fn handle_operand(&self, handle: &FieldHandle) -> Result<ValueOps, StorageError> {
        self.rust_ops(self.field_descriptor(handle), handle.component)
    }

    /// The Rust operations of `id` from its looked-up descriptor: [`World::operand_of`], with no
    /// descriptor and a runtime record `InvalidComponent`.
    fn rust_ops(
        &self,
        descriptor: Option<&Descriptor>,
        id: ComponentId,
    ) -> Result<ValueOps, StorageError> {
        let descriptor = descriptor.ok_or(StorageError::InvalidComponent(id))?;
        match self.operand_of(descriptor, id)? {
            Operand::Rust(ops) => Ok(ops),
            Operand::Record(..) => Err(StorageError::InvalidComponent(id)),
        }
    }

    /// Check that `e` is live and holds component `id`.
    fn present(&self, e: Entity, id: ComponentId, ops: ValueOps) -> Result<(), StorageError> {
        self.live(e).ok_or(StorageError::MissingEntity(e))?;
        (ops.get)(self, e, id.index as usize, &[])
            .map(drop)
            .ok_or(StorageError::MissingComponent(e, id))
    }

    /// Check that `e` is live and holds the node `handle` selects; its descriptor index.
    fn node_present(
        &self,
        e: Entity,
        handle: &FieldHandle,
        ops: ValueOps,
    ) -> Result<usize, StorageError> {
        self.present(e, handle.component, ops)?;
        let index = handle.component.index as usize;
        if (ops.get)(self, e, index, handle.path.steps()).is_none() {
            return Err(StorageError::Value(unavailable(handle)));
        }
        Ok(index)
    }

    /// Run `f` on a present node under the tracked borrow; a refusal releases this call's undo
    /// capture.
    fn apply(
        &mut self,
        e: Entity,
        index: usize,
        ops: ValueOps,
        steps: &[PathStep],
        f: impl FnOnce(&mut dyn Reflect) -> bool,
    ) -> bool {
        let checkpoint = self.edit_checkpoint();
        let mut f = Some(f);
        let mut call = |node: &mut dyn Reflect| f.take().is_some_and(|f| f(node));
        let updated = (ops.update)(self, e, index, steps, &mut call) == Some(true);
        if !updated {
            self.reject_grant(e, checkpoint);
        }
        updated
    }

    /// Build component `id` from `value` with its construction plan, refusing dead entities.
    pub(in crate::world) fn build_value(
        &self,
        id: ComponentId,
        ops: ValueOps,
        value: &DynValue,
    ) -> Result<Owned, StorageError> {
        self.check_entities("", value)
            .map_err(StorageError::Value)?;
        let descriptor = self
            .descriptor(id)
            .ok_or(StorageError::InvalidComponent(id))?;
        let Access::Typed(_, _, lazy) = &descriptor.access else {
            return Err(StorageError::InvalidComponent(id));
        };
        let plan = plan(lazy, &descriptor.schema).map_err(StorageError::Value)?;
        (ops.build)(self, plan, value).map_err(StorageError::Value)
    }
}

/// The record bytes `value` writes over zero bytes at the root of `layout`.
pub(in crate::world) fn record_bytes(
    layout: &ByteLayout,
    schema: Arc<Schema>,
    value: &DynValue,
) -> Result<Vec<u8>, StorageError> {
    let root = FieldPath::new(schema, "").map_err(StorageError::Reflection)?;
    let mut bytes = vec![0; layout.spec().size];
    layout
        .write_value(&mut bytes, &root, value)
        .map_err(StorageError::Value)?;
    Ok(bytes)
}

/// The value operations of a reflected Rust component that is not a toggle.
fn typed(descriptor: &Descriptor) -> Option<&ValueOps> {
    match &descriptor.access {
        Access::Typed(_, ops, _) if ops.storage != Storage::Toggle => Some(ops),
        _ => None,
    }
}
