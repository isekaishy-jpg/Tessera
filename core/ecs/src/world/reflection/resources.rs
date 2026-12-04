//! Reflected resources: registration by stable name, field handles over a resource's schema,
//! leaf reads and writes, and borrows of the whole value. Resource writes are untracked: resources
//! have no change detection and no undo.

use crate::reflect::{
    DynError, FieldPath, Kind, MapKey, MemberInfo, Planned, References, Result, SchemaInfo,
    VariantAliases, error,
};
use crate::world::World;
use crate::{Reflect, Schema, Value, WorldId};
use std::any::TypeId;
use std::collections::BTreeMap;
use std::sync::Arc;

/// A reflected resource type of one world.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ResourceId {
    /// Owner of the registration.
    world: WorldId,
    /// Position in the world's resource catalog.
    index: u32,
}

/// A checked path into one reflected resource of one world.
#[derive(Clone, Debug)]
pub struct ResourceHandle {
    /// The resource.
    resource: ResourceId,
    /// Checked steps, pinning the schema of the registration.
    path: FieldPath,
}

impl ResourceHandle {
    /// The resource this handle belongs to.
    pub fn resource(&self) -> ResourceId {
        self.resource
    }

    /// The checked path: its canonical `text()` and `inner_kind()`.
    pub fn path(&self) -> &FieldPath {
        &self.path
    }

    /// Logical type of the selected field.
    pub fn kind(&self) -> &Kind {
        self.path.kind()
    }

    /// The handle of struct member `name` of the selected struct.
    pub fn field(&self, name: &str) -> std::result::Result<Self, DynError> {
        Ok(self.with(self.path.field(name)?))
    }

    /// The handle of element `index` of the selected list or array.
    pub fn index(&self, index: usize) -> std::result::Result<Self, DynError> {
        Ok(self.with(self.path.index(index)?))
    }

    /// The handle of the value under `key` in the selected map.
    pub fn key(&self, key: MapKey) -> std::result::Result<Self, DynError> {
        Ok(self.with(self.path.key(key)?))
    }

    /// The handle of payload field `field` of variant `variant` of the selected enum.
    pub fn variant_field(&self, variant: &str, field: &str) -> std::result::Result<Self, DynError> {
        Ok(self.with(self.path.variant_field(variant, field)?))
    }

    /// This handle's resource at `path`, a path composed from its own.
    fn with(&self, path: FieldPath) -> Self {
        Self {
            resource: self.resource,
            path,
        }
    }
}

/// One reflected resource type and its erased access to the world's resource map.
#[derive(Clone)]
pub(in crate::world) struct ResourceEntry {
    /// The Rust type, which keys the world's resource map.
    ty: TypeId,
    /// Logical schema, shared with the type's persistence codec.
    pub(in crate::world) schema: Arc<Schema>,
    /// Former variant spellings, for persistence.
    pub(in crate::world) aliases: VariantAliases,
    /// Types that can reach an entity, for clone and load remapping.
    pub(in crate::world) references: Arc<References>,
    /// Annotations in the schema's node numbering.
    info: Arc<SchemaInfo>,
    /// Borrow the stored value.
    get: fn(&World) -> Option<&dyn Reflect>,
    /// Borrow the stored value exclusively.
    get_mut: fn(&mut World) -> Option<&mut dyn Reflect>,
}

/// Reflected resource types by position and by stable name.
#[derive(Clone, Default)]
pub(in crate::world) struct ResourceCatalog {
    /// Registrations in order.
    entries: Vec<ResourceEntry>,
    /// Positions by stable name.
    names: BTreeMap<String, usize>,
}

impl World {
    /// Expose a resource type's schema and field access in this world under its stable name. A
    /// repeated call returns the same id; another type under the name is refused.
    /// `persist_resource` reflects the type too.
    pub fn reflect_resource<T: Reflect>(&mut self) -> Result<ResourceId> {
        let name = T::stable_name();
        if name.trim().is_empty() {
            return Err(error("empty resource name"));
        }
        let catalog = &self.reflection.resources;
        if let Some(&index) = catalog.names.get(name) {
            return if catalog.entries[index].ty == TypeId::of::<T>() {
                Ok(self.resource_id(index))
            } else {
                Err(error(format!("resource name already registered: {name}")))
            };
        }
        let Planned {
            schema,
            references,
            aliases,
            info,
            ..
        } = Schema::planned::<T>();
        schema.validate()?;
        info.validate(&schema)?;
        let catalog = &mut self.reflection.resources;
        let index = catalog.entries.len();
        catalog.entries.push(ResourceEntry {
            ty: TypeId::of::<T>(),
            schema: Arc::new(schema),
            aliases,
            references: Arc::new(references),
            info: Arc::new(info),
            get: |w| Some(w.resource::<T>()? as &dyn Reflect),
            get_mut: |w| Some(w.resource_mut::<T>()? as &mut dyn Reflect),
        });
        catalog.names.insert(name.to_owned(), index);
        Ok(self.resource_id(index))
    }

    /// Find a reflected resource by its stable name.
    pub fn reflected_resource(&self, name: &str) -> Option<ResourceId> {
        let index = *self.reflection.resources.names.get(name)?;
        Some(self.resource_id(index))
    }

    /// Every reflected resource by stable name, in name order.
    pub fn reflected_resources(&self) -> impl Iterator<Item = (&str, ResourceId)> {
        let catalog = &self.reflection.resources;
        catalog
            .names
            .iter()
            .map(|(name, &index)| (name.as_str(), self.resource_id(index)))
    }

    /// The logical schema of a reflected resource; `None` for an id of another world.
    pub fn resource_schema(&self, id: ResourceId) -> Option<&Arc<Schema>> {
        Some(&self.resource_entry(id)?.schema)
    }

    /// The annotations of a reflected resource in its schema's node numbering; `None` for an id
    /// of another world.
    pub fn resource_annotations(&self, id: ResourceId) -> Option<&Arc<SchemaInfo>> {
        Some(&self.resource_entry(id)?.info)
    }

    /// Bind a field path in a reflected resource. An empty path selects the whole resource.
    pub fn resource_handle(&self, id: ResourceId, path: &str) -> Result<ResourceHandle> {
        let entry = self
            .resource_entry(id)
            .ok_or_else(|| error("foreign resource"))?;
        Ok(ResourceHandle {
            resource: id,
            path: FieldPath::new(Arc::clone(&entry.schema), path)?,
        })
    }

    /// The annotations of the nearest member on the handle's path; `None` for a root path or a
    /// handle of another world or registration.
    pub fn resource_field_info(&self, handle: &ResourceHandle) -> Option<&MemberInfo> {
        self.handle_entry(handle)?.info.member_at(&handle.path)
    }

    /// Read a checked leaf of a resource. `None` for a missing resource, an absent value on the
    /// path and a handle of another world or registration.
    pub fn read_resource(&self, handle: &ResourceHandle) -> Option<Value<'_>> {
        let root = (self.handle_entry(handle)?.get)(self)?;
        let node = handle
            .path
            .steps()
            .iter()
            .try_fold(root, |value, step| value.child(step))?;
        node.leaf()
    }

    /// Assign a compatible leaf of a resource. An entity leaf must be alive. Untracked.
    pub fn write_resource(&mut self, handle: &ResourceHandle, value: Value<'_>) -> Result<()> {
        if let Value::Entity(target) = value
            && !self.contains(target)
        {
            return Err(error("invalid entity field"));
        }
        let get_mut = self
            .handle_entry(handle)
            .ok_or_else(|| error("foreign resource handle"))?
            .get_mut;
        let root = get_mut(self).ok_or_else(|| error("missing resource"))?;
        let node = handle
            .path
            .steps()
            .iter()
            .try_fold(root, |value, step| value.child_mut(step));
        if node.is_some_and(|node| node.assign(value)) {
            Ok(())
        } else {
            Err(error("unavailable or incompatible field"))
        }
    }

    /// Borrow a reflected resource's whole value. `None` for a missing resource or an id of
    /// another world.
    pub fn get_resource(&self, id: ResourceId) -> Option<&dyn Reflect> {
        (self.resource_entry(id)?.get)(self)
    }

    /// Update a reflected resource in place: `f` returns whether it changed the value, which
    /// `update_resource` returns. An id of another world and a missing resource are errors.
    /// Untracked.
    pub fn update_resource(
        &mut self,
        id: ResourceId,
        f: impl FnOnce(&mut dyn Reflect) -> bool,
    ) -> Result<bool> {
        let get_mut = self
            .resource_entry(id)
            .ok_or_else(|| error("foreign resource"))?
            .get_mut;
        let value = get_mut(self).ok_or_else(|| error("missing resource"))?;
        Ok(f(value))
    }

    /// The registration of `T`, reflecting it first, for its persistence codec.
    pub(in crate::world) fn resource_registration<T: Reflect>(&mut self) -> Result<&ResourceEntry> {
        let id = self.reflect_resource::<T>()?;
        Ok(&self.reflection.resources.entries[id.index as usize])
    }

    /// The id of catalog position `index` in this world.
    fn resource_id(&self, index: usize) -> ResourceId {
        ResourceId {
            world: self.id,
            index: index as u32,
        }
    }

    /// The registration an id of this world names.
    fn resource_entry(&self, id: ResourceId) -> Option<&ResourceEntry> {
        if id.world != self.id {
            return None;
        }
        self.reflection.resources.entries.get(id.index as usize)
    }

    /// The registration a handle was checked against in this world.
    fn handle_entry(&self, handle: &ResourceHandle) -> Option<&ResourceEntry> {
        self.resource_entry(handle.resource)
            .filter(|entry| Arc::ptr_eq(&entry.schema, handle.path.schema()))
    }
}
