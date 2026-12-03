//! World-bound field operations and persistent type registrations.

use super::World;
use super::persist::graph::RelationCodec;
use super::persist::{Codec, Role};
use super::snapshot::remap;
use crate::auxiliary::Auxiliary;
use crate::reflect::{
    ByteLayout, DecodeContext, FieldPath, FieldRead, FieldWrite, NativeField, NodeInfo, PathStep,
    Planned, Result, RuntimeSchema, SchemaInfo, VariantAliases, error, is_identifier,
};
use crate::table::{Location, factory};
use crate::{Component, ComponentId, Entity, FieldHandle, Reflect, Schema, Storage, Value};
use rustc_hash::FxHashMap;
use std::alloc::Layout;
use std::any::{Any, TypeId};
use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Type-specific operations installed once on registration.
#[derive(Clone)]
pub(super) struct Descriptor {
    /// Cross-build wire name.
    pub(super) name: String,
    /// Pinned logical schema for compiled paths.
    pub(super) schema: Arc<Schema>,
    /// Previous enum names accepted when this component is persisted.
    pub(super) aliases: VariantAliases,
    /// Annotations in the schema's node numbering; never saved.
    info: Arc<SchemaInfo>,
    /// Operations matching the component's storage representation.
    access: Access,
}

/// Native Rust projections or checked access to runtime bytes.
#[derive(Clone)]
enum Access {
    /// Borrow a Rust component as its logical fields, or edit a validated path through the
    /// component's tracked mutable borrow.
    Typed(FieldRead, FieldWrite),
    /// Compiled layout of a byte-backed component and its storage policy.
    Bytes(Arc<ByteLayout>, Storage),
}

/// Component descriptors keyed both by local ID and stable names.
#[derive(Default, Clone)]
pub(super) struct Catalog {
    /// Wire name for each enrolled shared component descriptor.
    pub(super) shared: FxHashMap<usize, String>,
    /// Registered relationship markers with stable names.
    pub(super) relations: BTreeMap<String, RelationCodec>,
    /// Explicitly persisted component and resource codecs in wire-name order.
    pub(super) codecs: BTreeMap<(Role, String), Codec>,
    /// Typed field operations by descriptor.
    pub(super) components: FxHashMap<usize, Descriptor>,
    /// Resolve stable names without storing qualified handles in a clone.
    names: BTreeMap<String, usize>,
}

/// Follow the compiled steps while the live component's borrow pins its allocations.
fn read<'w, T: Component + Reflect>(
    w: &'w World,
    e: Entity,
    at: Location,
    id: usize,
    path: &[PathStep],
) -> Option<Value<'w>> {
    let root = if T::STORAGE == Storage::Dense {
        w.tables
            .values
            .typed::<T>(id)?
            .get(at.table as usize)?
            .get(at.row as usize)?
    } else {
        w.auxiliary.get(&id)?.get::<T>(e)?
    };
    let Some((first, rest)) = path.split_first() else {
        return root.leaf();
    };
    let mut value = root.child(first)?;
    for step in rest {
        value = value.child(step)?;
    }
    value.leaf()
}

/// Use unique typed projections only for the duration of the checked write.
fn set<T: Component + Reflect>(
    world: &mut World,
    e: Entity,
    id: usize,
    path: &[PathStep],
    value: Value<'_>,
) -> bool {
    let component = if T::STORAGE == Storage::Dense && !T::MANAGED {
        world
            .live(e)
            .and_then(|row| world.dense_mut::<T>(row.location, id))
    } else {
        world.get_mut::<T>(e)
    };
    let Some(mut component) = component else {
        return false;
    };
    component.try_update(|v| {
        let mut target: &mut dyn Reflect = v;
        for step in path {
            let Some(child) = target.child_mut(step) else {
                return false;
            };
            target = child;
        }
        target.assign(value)
    })
}

impl World {
    /// Expose a Rust component schema and typed field operations in this world.
    pub fn reflect<T: Component + Reflect>(&mut self) -> Result<ComponentId> {
        let name = T::stable_name();
        if name.trim().is_empty() {
            return Err(error("empty component name"));
        }
        if let Some(&previous) = self.reflection.names.get(name) {
            return self
                .registry
                .find::<T>()
                .filter(|id| id.index as usize == previous)
                .ok_or_else(|| error(format!("reflection name already registered: {name}")));
        }
        let Planned {
            schema,
            references: refs,
            aliases,
            info,
            ..
        } = Schema::planned::<T>();
        schema.validate()?;
        info.validate(&schema)?;
        let id = self.register::<T>();
        if T::REMAP.is_some() {
            self.remappers
                .entry(id.index as usize)
                .or_insert_with(|| Arc::new(remap::<T>));
        } else if refs.contains::<T>() {
            self.remappers.entry(id.index as usize).or_insert_with(|| {
                Arc::new(move |values, rows, map| {
                    let values = (values as &mut dyn Any).downcast_mut::<Vec<T>>().unwrap();
                    let end = rows.end.min(values.len());
                    let mapper = refs.bind(map);
                    for v in &mut values[rows.start..end] {
                        v.remap_with(&mapper)?;
                    }
                    Ok(())
                })
            });
        }
        self.reflection.components.insert(
            id.index as usize,
            Descriptor {
                name: name.to_owned(),
                schema: Arc::new(schema),
                aliases,
                info: Arc::new(info),
                access: Access::Typed(read::<T>, set::<T>),
            },
        );
        self.reflection
            .names
            .insert(name.to_owned(), id.index as usize);
        self.single_transfer = None;
        self.table_revision = self.table_revision.wrapping_add(1);
        Ok(id)
    }

    /// Declare checked fields on a fixed byte layout and include it in world files.
    pub fn reflect_dynamic(&mut self, name: &str, schema: RuntimeSchema) -> Result<ComponentId> {
        self.reflect_dynamic_in(name, schema, Storage::Dense)
    }

    /// Register a fixed-size runtime record with dense or sparse membership. A repeated
    /// declaration with the same layout and storage keeps the existing annotations.
    pub fn reflect_dynamic_in(
        &mut self,
        name: &str,
        schema: RuntimeSchema,
        storage: Storage,
    ) -> Result<ComponentId> {
        self.declare_dynamic(name, schema, storage, None)
    }

    /// Register a runtime record with annotations in the node numbering of
    /// `ByteLayout::schema`. An empty root name takes `name` when `name` is an ASCII identifier.
    /// A repeated declaration with the same layout and storage replaces the annotations only.
    pub fn reflect_dynamic_with(
        &mut self,
        name: &str,
        schema: RuntimeSchema,
        storage: Storage,
        info: SchemaInfo,
    ) -> Result<ComponentId> {
        self.declare_dynamic(name, schema, storage, Some(info))
    }

    /// Check and install a runtime declaration, or swap the annotations of an identical one.
    fn declare_dynamic(
        &mut self,
        name: &str,
        schema: RuntimeSchema,
        storage: Storage,
        info: Option<SchemaInfo>,
    ) -> Result<ComponentId> {
        if storage == Storage::Toggle {
            return Err(error("runtime records require dense or sparse storage"));
        }
        let layout = Arc::new(ByteLayout::new(schema)?);
        let info = info
            .map(|info| runtime_info(name, &layout, info))
            .transpose()?;
        self.check_dynamic(name, &layout, storage)?;
        if let Some(id) = self.reflected_component(name) {
            if let Some(info) = info {
                let descriptor = self.reflection.components.get_mut(&(id.index as usize));
                descriptor.expect("a reflected name has a descriptor").info = info;
            }
            return Ok(id);
        }
        Ok(self.install_dynamic(name, layout, storage, info.unwrap_or_default()))
    }

    /// Reject incompatible names, layouts or existing values before registering a runtime schema.
    pub(super) fn check_dynamic(
        &self,
        name: &str,
        layout: &ByteLayout,
        storage: Storage,
    ) -> Result<()> {
        if name.trim().is_empty() {
            return Err(error("empty runtime name"));
        }
        if let Some(id) = self.reflected_component(name) {
            if self
                .byte_layout(id)
                .is_some_and(|(b, s)| b.spec() == layout.spec() && s == storage)
            {
                return Ok(());
            }
            return Err(error("conflicting runtime schema"));
        }
        if let Some(id) = self.registry.dynamic(name) {
            if storage == Storage::Sparse {
                return Err(error("existing opaque descriptor has dense storage"));
            }
            let current = self.registry.get(id).unwrap().layout();
            let spec = layout.spec();
            if (current.size(), current.align()) != (spec.size, spec.align) {
                return Err(error("conflicting runtime layout"));
            }
            if let Some(columns) = self.tables.values.typed::<Box<[u8]>>(id.index as usize) {
                for bytes in columns.iter().flatten() {
                    layout.visit(bytes, None)?;
                }
            }
        }
        Ok(())
    }

    /// Install a prevalidated runtime declaration and its column factory. An installed name keeps
    /// its descriptor.
    pub(super) fn install_dynamic(
        &mut self,
        name: &str,
        layout: Arc<ByteLayout>,
        storage: Storage,
        info: Arc<SchemaInfo>,
    ) -> ComponentId {
        if let Some(id) = self.reflected_component(name) {
            return id;
        }
        let native = Layout::from_size_align(layout.spec().size, layout.spec().align).unwrap();
        let id = self.register_dynamic(name, native).unwrap();
        if storage == Storage::Sparse {
            self.auxiliary
                .entry(id.index as usize)
                .or_insert_with(Auxiliary::sparse::<Box<[u8]>>);
        } else {
            self.tables
                .register(id.index as usize, factory::<Box<[u8]>>);
        }
        self.reflection
            .names
            .insert(name.to_owned(), id.index as usize);
        self.reflection.components.insert(
            id.index as usize,
            Descriptor {
                name: name.to_owned(),
                schema: Arc::new(layout.schema().clone()),
                aliases: Default::default(),
                info,
                access: Access::Bytes(layout, storage),
            },
        );
        self.single_transfer = None;
        self.table_revision = self.table_revision.wrapping_add(1);
        id
    }

    /// Resolve an installed runtime layout and its storage policy.
    pub(super) fn byte_layout(&self, id: ComponentId) -> Option<(&Arc<ByteLayout>, Storage)> {
        match &self.descriptor(id)?.access {
            Access::Bytes(layout, storage) => Some((layout, *storage)),
            Access::Typed(..) => None,
        }
    }

    /// The descriptor of a reflected component of this world.
    fn descriptor(&self, id: ComponentId) -> Option<&Descriptor> {
        if id.world != self.id {
            return None;
        }
        self.reflection.components.get(&(id.index as usize))
    }

    /// The logical schema of a reflected component; `None` for a foreign or unreflected id.
    pub fn schema(&self, id: ComponentId) -> Option<&Arc<Schema>> {
        Some(&self.descriptor(id)?.schema)
    }

    /// The annotations of a reflected component in its schema's node numbering; `None` for a
    /// foreign or unreflected id.
    pub fn annotations(&self, id: ComponentId) -> Option<&Arc<SchemaInfo>> {
        Some(&self.descriptor(id)?.info)
    }

    /// The declaration of a runtime component; `None` for any other id.
    pub fn runtime_schema(&self, id: ComponentId) -> Option<&RuntimeSchema> {
        Some(self.byte_layout(id)?.0.spec())
    }

    /// Whether `id` is a runtime component of this world.
    pub fn is_runtime(&self, id: ComponentId) -> bool {
        self.byte_layout(id).is_some()
    }

    /// Every reflected component by stable name, in name order.
    pub fn reflected(&self) -> impl Iterator<Item = (&str, ComponentId)> {
        self.reflection.names.iter().map(|(name, &index)| {
            let id = ComponentId {
                world: self.id,
                index: index as u32,
            };
            (name.as_str(), id)
        })
    }

    /// Check that no script name belongs to two types. The error has one line per shared name,
    /// in name order, listing each origin: a Rust type definition, or a runtime component and
    /// node. The instantiations of one generic type are one definition.
    pub fn check_script_names(&self) -> Result<()> {
        let mut origins: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for (component, index) in &self.reflection.names {
            let descriptor = &self.reflection.components[index];
            let runtime = matches!(descriptor.access, Access::Bytes(..));
            for (node, info) in descriptor.info.nodes.iter().enumerate() {
                if info.name.is_empty() {
                    continue;
                }
                let origin = if runtime {
                    format!("runtime component {component} node {node}")
                } else {
                    // The path before its generic arguments names the definition.
                    let rust = &*info.rust;
                    rust[..rust.find('<').unwrap_or(rust.len())].to_owned()
                };
                origins.entry(&info.name).or_default().insert(origin);
            }
        }
        let clashes: Vec<String> = origins
            .into_iter()
            .filter(|(_, from)| from.len() > 1)
            .map(|(name, from)| {
                let from: Vec<String> = from.into_iter().collect();
                format!("script name {name} is used by {}", from.join(", "))
            })
            .collect();
        if clashes.is_empty() {
            Ok(())
        } else {
            Err(error(clashes.join("\n")))
        }
    }

    /// Validate typed names and any runtime bytes which will acquire a new layout.
    pub(super) fn check_transfer_schema(
        &self,
        dest: &Self,
        index: usize,
        rows: &[Entity],
    ) -> Result<()> {
        let info = self.registry.entry(index);
        if let Some(name) = self.reflection.shared.get(&index) {
            let wire = (Role::Shared, name.clone());
            if dest
                .reflection
                .codecs
                .get(&wire)
                .is_some_and(|codec| codec.ty != self.reflection.codecs[&wire].ty)
            {
                return Err(error("conflicting shared component name"));
            }
        }
        let source = ComponentId {
            world: self.id,
            index: index as u32,
        };
        if let Some(desc) = self.reflection.components.get(&index) {
            if let Access::Bytes(layout, storage) = &desc.access {
                return dest.check_dynamic(&desc.name, layout, *storage);
            }
            if let Some(id) = dest.reflected_component(&desc.name)
                && dest.registry.get(id).unwrap().rust_type() != info.rust_type()
            {
                return Err(error("conflicting reflected component name"));
            }
        } else if info.rust_type().is_none()
            && let Some((layout, storage)) = dest
                .registry
                .dynamic(info.name())
                .and_then(|id| dest.byte_layout(id))
        {
            if storage == Storage::Sparse {
                return Err(error(
                    "opaque dense source conflicts with sparse declaration",
                ));
            }
            for &e in rows {
                if let Some(bytes) = self.get_bytes(e, source) {
                    layout.visit(bytes, None)?;
                }
            }
        }
        Ok(())
    }

    /// Bind the incoming descriptor and component persistence policy to the destination's index.
    pub(super) fn copy_transfer_schema(&self, dest: &mut Self, index: usize, key: usize) {
        if let Some(name) = self.reflection.shared.get(&index) {
            let wire = (Role::Shared, name.clone());
            dest.reflection.shared.insert(key, name.clone());
            dest.reflection
                .codecs
                .entry(wire.clone())
                .or_insert_with(|| self.reflection.codecs[&wire].clone());
        }
        let Some(desc) = self.reflection.components.get(&index) else {
            return;
        };
        if let Entry::Vacant(slot) = dest.reflection.components.entry(key) {
            slot.insert(desc.clone());
            dest.table_revision = dest.table_revision.wrapping_add(1);
            dest.single_transfer = None;
        }
        dest.reflection.names.insert(desc.name.clone(), key);
        let wire = (Role::Component, desc.name.clone());
        if let Some(codec) = self.reflection.codecs.get(&wire) {
            dest.reflection
                .codecs
                .entry(wire)
                .or_insert_with(|| codec.clone());
        }
    }

    /// Find a component descriptor by its stable field-schema name.
    pub fn reflected_component(&self, name: &str) -> Option<ComponentId> {
        Some(ComponentId {
            world: self.id,
            index: *self.reflection.names.get(name)? as u32,
        })
    }

    /// Bind a field path. An empty path selects a scalar component or an enum's variant name.
    pub fn path_handle(&self, id: ComponentId, path: &str) -> Result<FieldHandle> {
        self.registry
            .get(id)
            .ok_or_else(|| error("foreign component descriptor"))?;
        let descriptor = self
            .reflection
            .components
            .get(&(id.index as usize))
            .ok_or_else(|| error("component has no field schema"))?;
        let path = FieldPath::new(descriptor.schema.clone(), path)?;
        Ok(FieldHandle {
            reader: match descriptor.access {
                Access::Typed(read, _) => Some(read),
                _ => None,
            },
            writer: match descriptor.access {
                Access::Typed(_, write) => Some(write),
                _ => None,
            },
            byte: self
                .byte_layout(id)
                .and_then(|(layout, _)| layout.field(path.steps())),
            component: id,
            path,
        })
    }

    /// Resolve a fixed native leaf for this registered Rust component and build.
    pub fn native_field<T: Component + Reflect>(
        &self,
        handle: &FieldHandle,
    ) -> Option<NativeField> {
        if self.registry.find::<T>()? != handle.component {
            return None;
        }
        self.field_descriptor(handle)?;
        let leaf = T::native_field(handle.path.steps())?;
        (leaf.offset.checked_add(leaf.size)? <= size_of::<T>()).then_some(leaf)
    }

    /// Validate a compiled field path in its original world.
    fn field_descriptor(&self, handle: &FieldHandle) -> Option<&Descriptor> {
        self.descriptor(handle.component)
            .filter(|d| Arc::ptr_eq(&d.schema, handle.path.schema()))
    }

    /// Read a checked leaf. Missing rows, inactive variants and invalid indices yield None.
    #[inline]
    pub fn read<'w>(&'w self, e: Entity, handle: &FieldHandle) -> Option<Value<'w>> {
        if handle.component.world != self.id {
            return None;
        }
        if let Some(read) = handle.reader {
            let at = self.live(e)?.location;
            let steps = handle.path.steps();
            return read(self, e, at, handle.component.index as usize, steps);
        }
        handle.byte?.read(self.get_bytes(e, handle.component)?)
    }

    /// Assign a compatible leaf and stamp the owning row on success.
    pub fn write(&mut self, e: Entity, handle: &FieldHandle, value: Value<'_>) -> Result<()> {
        if let Value::Entity(target) = value
            && !self.contains(target)
        {
            return Err(error("invalid entity field"));
        }
        if handle.component.world != self.id {
            return Err(error("foreign field handle"));
        }
        let checkpoint = self.edit_checkpoint();
        let written = if let Some(write) = handle.writer {
            write(
                self,
                e,
                handle.component.index as usize,
                handle.path.steps(),
                value,
            )
        } else {
            let field = handle
                .byte
                .ok_or_else(|| error("runtime field is not a scalar"))?;
            let at = self
                .live(e)
                .ok_or_else(|| error("entity has no live row"))?
                .location;
            let key = handle.component.index as usize;
            let bytes = if self.auxiliary.contains_key(&key) {
                self.aux_mut::<Box<[u8]>>(e, key)
            } else {
                self.dense_mut::<Box<[u8]>>(at, key)
            };
            bytes.is_some_and(|mut bytes| bytes.try_update(|b| field.write(b, value)))
        };
        if written {
            Ok(())
        } else {
            self.reject_grant(e, checkpoint);
            Err(error("unavailable or incompatible field"))
        }
    }
}

/// Check runtime annotations against the compiled layout and name an unnamed root after the
/// component when its name is an ASCII identifier.
fn runtime_info(name: &str, layout: &ByteLayout, mut info: SchemaInfo) -> Result<Arc<SchemaInfo>> {
    info.validate(layout.schema())?;
    if info.nodes.iter().any(|node| !node.rust.is_empty()) {
        return Err(error("runtime annotations name a Rust type"));
    }
    if is_identifier(name) {
        if info.nodes.is_empty() {
            info.nodes.push(NodeInfo::default());
        }
        if info.nodes[0].name.is_empty() {
            info.nodes[0].name = Cow::Owned(name.to_owned());
        }
    }
    Ok(Arc::new(info))
}

/// Typed codecs such as asset handles read the destination world's resources while decoding.
impl DecodeContext for World {
    fn resource(&self, ty: TypeId) -> Option<&dyn Any> {
        Some(self.resources.get(&ty)?.as_ref() as &dyn Any)
    }
}
