//! World-bound field operations and persistent type registrations.

use super::World;
use super::persist::graph::RelationCodec;
use super::persist::{Codec, Role};
use super::snapshot::remap;
use crate::auxiliary::Auxiliary;
use crate::column::Mut;
use crate::record::{record_family, remap_records};
use crate::reflect::{
    Bound, ConvertPlan, DecodeContext, DynError, DynValue, FieldPath, MemberInfo, NativeField,
    NodeInfo, PathStep, Planned, Record, RecordLayout, Result, RuntimeSchema, SchemaInfo, TypedOps,
    ValuePlan, VariantAliases, error, is_identifier,
};
use crate::table::Location;
use crate::{Component, ComponentId, Entity, FieldHandle, Reflect, Schema, Storage, Value};
use events::EventCatalog;
use resources::ResourceCatalog;
use rustc_hash::FxHashMap;
use std::alloc::Layout;
use std::any::{Any, TypeId};
use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use values::{ValueOps, scalar};

mod events;
mod lifecycle;
mod resources;
mod values;

pub use events::EventId;
pub use resources::{ResourceHandle, ResourceId};
pub use values::ComponentValue;
pub(super) use values::Operand;

/// A type's construction plan, built on first use and shared by the world's clones.
type LazyPlan = Arc<OnceLock<std::result::Result<ValuePlan, DynError>>>;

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

/// Native Rust projections or checked access to runtime records.
#[derive(Clone)]
enum Access {
    /// Borrow a Rust component as its logical fields, or edit a validated path through the
    /// component's tracked mutable borrow; whole values by id; values build through the
    /// construction plan.
    Typed(TypedOps, ValueOps, LazyPlan),
    /// Compiled layout of a runtime record and its storage policy.
    Record(Arc<RecordLayout>, Storage),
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
    /// Reflected resource types, a namespace apart from components.
    resources: ResourceCatalog,
    /// Reflected event types, a namespace apart from components and resources.
    events: EventCatalog,
}

/// The live Rust component of `e` at `at`, borrowed from its storage.
#[inline]
fn root<T: Component + Reflect>(w: &World, e: Entity, at: Location, id: usize) -> Option<&T> {
    if T::STORAGE == Storage::Dense {
        w.tables
            .values
            .typed::<T>(id)?
            .get(at.table as usize)?
            .get(at.row as usize)
    } else {
        w.auxiliary.get(&id)?.get::<T>(e)
    }
}

/// Follow the compiled steps while the live component's borrow pins its allocations.
fn read<'w, T: Component + Reflect>(
    w: &'w World,
    e: Entity,
    at: Location,
    id: usize,
    path: &[PathStep],
) -> Option<Value<'w>> {
    let root = root::<T>(w, e, at, id)?;
    let Some((first, rest)) = path.split_first() else {
        return root.leaf();
    };
    let mut value = root.child(first)?;
    for step in rest {
        value = value.child(step)?;
    }
    value.leaf()
}

/// The tracked mutable borrow of `e`'s Rust component.
fn component_mut<T: Component + Reflect>(
    world: &mut World,
    e: Entity,
    id: usize,
) -> Option<Mut<'_, T>> {
    if T::STORAGE == Storage::Dense && !T::MANAGED {
        world
            .live(e)
            .and_then(|row| world.dense_mut::<T>(row.location, id))
    } else {
        world.get_mut::<T>(e)
    }
}

/// Use unique typed projections only for the duration of the checked write.
fn set<T: Component + Reflect>(
    world: &mut World,
    e: Entity,
    id: usize,
    path: &[PathStep],
    value: Value<'_>,
) -> bool {
    let Some(mut component) = component_mut::<T>(world, e, id) else {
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

/// Read the value `handle` selects in `e`'s Rust component.
fn read_value<T: Component + Reflect>(
    w: &World,
    e: Entity,
    at: Location,
    id: usize,
    handle: &FieldHandle,
    plan: &ValuePlan,
) -> std::result::Result<DynValue, DynError> {
    let root: &dyn Reflect = root::<T>(w, e, at, id).ok_or_else(|| unavailable(handle))?;
    let value = handle
        .path
        .steps()
        .iter()
        .try_fold(root, |value, step| value.child(step))
        .ok_or_else(|| unavailable(handle))?;
    plan.read(value, handle.path.node())
}

/// Replace the value `handle` selects in `e`'s Rust component: read the whole component, put
/// `value` at the path, build the new component, then swap it in with one tracked write. A
/// failure leaves the component, its change tick and the undo history as they were.
fn assign_value<T: Component + Reflect>(
    w: &mut World,
    e: Entity,
    id: usize,
    handle: &FieldHandle,
    value: &DynValue,
    plan: &ValuePlan,
) -> std::result::Result<(), DynError> {
    let at = w.live(e).ok_or_else(|| unavailable(handle))?.location;
    let root = root::<T>(w, e, at, id).ok_or_else(|| unavailable(handle))?;
    let mut whole = plan.read(root, 0)?;
    let slot = whole
        .at_mut(&handle.path)
        .ok_or_else(|| unavailable(handle))?;
    *slot = value.clone();
    let built: T = plan.build(&whole, &*w)?;
    let checkpoint = w.edit_checkpoint();
    let replaced = component_mut::<T>(w, e, id).is_some_and(|mut component| {
        component.try_update(|v| {
            *v = built;
            true
        })
    });
    if replaced {
        Ok(())
    } else {
        w.reject_grant(e, checkpoint);
        Err(unavailable(handle))
    }
}

/// No value at the handle's path.
fn unavailable(handle: &FieldHandle) -> DynError {
    DynError::Unavailable {
        path: handle.path.text().to_owned(),
    }
}

/// The construction plan of a typed descriptor, built on first use.
fn plan<'p>(lazy: &'p LazyPlan, schema: &Schema) -> std::result::Result<&'p ValuePlan, DynError> {
    lazy.get_or_init(|| ValuePlan::new(schema))
        .as_ref()
        .map_err(Clone::clone)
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
        if T::MANAGED {
            self.registry.set_managed(id.index as usize);
        }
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
                access: Access::Typed(
                    TypedOps {
                        read: read::<T>,
                        write: set::<T>,
                        read_value: read_value::<T>,
                        assign_value: assign_value::<T>,
                    },
                    ValueOps::of::<T>(),
                    LazyPlan::default(),
                ),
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
    /// `RecordLayout::schema`. An empty root name takes `name` when `name` is an ASCII
    /// identifier. A member's declared default (`MemberInfo::default_value`) is what an absent
    /// member takes; an entity member's may only be none. A repeated declaration with the same
    /// layout and storage replaces the annotations only.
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
        let layout = Arc::new(RecordLayout::new(schema)?);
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
    /// A retired name accepts any layout under the storage policy it kept.
    pub(super) fn check_dynamic(
        &self,
        name: &str,
        layout: &RecordLayout,
        storage: Storage,
    ) -> Result<()> {
        if name.trim().is_empty() {
            return Err(error("empty runtime name"));
        }
        if let Some(id) = self.reflected_component(name) {
            if self
                .record_layout(id)
                .is_some_and(|(b, s)| b.spec() == layout.spec() && s == storage)
            {
                return Ok(());
            }
            return Err(error("conflicting runtime schema"));
        }
        let Some(id) = self.registry.dynamic(name) else {
            return Ok(());
        };
        let index = id.index as usize;
        if self.registry.entry(index).retired() {
            if self.kept_storage(index) != storage {
                return Err(error("a retired record keeps its storage policy"));
            }
            return Ok(());
        }
        if storage == Storage::Sparse {
            return Err(error("existing opaque descriptor has dense storage"));
        }
        let current = self.registry.entry(index).layout();
        let spec = layout.spec();
        if (current.size(), current.align()) != (spec.size, spec.align)
            || layout.string_slots() + layout.entity_slots() != 0
        {
            return Err(error("conflicting runtime layout"));
        }
        if let Some(family) = self.tables.values.records(index) {
            for column in family.tables() {
                for row in 0..column.len() {
                    layout.check(column.row(row))?;
                }
            }
        }
        Ok(())
    }

    /// The storage policy a runtime record's id keeps for life: sparse when it owns a sparse
    /// store.
    pub(super) fn kept_storage(&self, index: usize) -> Storage {
        if self.auxiliary.contains_key(&index) {
            Storage::Sparse
        } else {
            Storage::Dense
        }
    }

    /// Install a prevalidated runtime declaration and its storage, reviving a retired name under
    /// its id. An installed name keeps its descriptor.
    pub(super) fn install_dynamic(
        &mut self,
        name: &str,
        layout: Arc<RecordLayout>,
        storage: Storage,
        info: Arc<SchemaInfo>,
    ) -> ComponentId {
        if let Some(id) = self.reflected_component(name) {
            return id;
        }
        let native = Layout::from_size_align(layout.spec().size, layout.spec().align).unwrap();
        let id = match self.registry.dynamic(name) {
            Some(id) if self.registry.entry(id.index as usize).retired() => {
                self.registry.revive(id.index as usize, native);
                id
            }
            _ => self.register_dynamic(name, native).unwrap(),
        };
        let index = id.index as usize;
        if storage == Storage::Sparse {
            self.auxiliary
                .entry(index)
                .or_insert_with(Auxiliary::sparse::<Record>);
        } else {
            self.tables.register(index, record_family);
        }
        self.bind_record_remapper(index, &layout);
        self.reflection.names.insert(name.to_owned(), index);
        self.reflection.components.insert(
            index,
            Descriptor {
                name: name.to_owned(),
                schema: Arc::new(layout.schema().clone()),
                aliases: Default::default(),
                info,
                access: Access::Record(layout, storage),
            },
        );
        self.single_transfer = None;
        self.table_revision = self.table_revision.wrapping_add(1);
        id
    }

    /// Install the entity remapper of a record layout with entity slots, or drop it for one
    /// without.
    pub(super) fn bind_record_remapper(&mut self, index: usize, layout: &RecordLayout) {
        if layout.entity_slots() == 0 {
            self.remappers.remove(&index);
        } else {
            self.remappers.insert(index, Arc::new(remap_records));
        }
    }

    /// Resolve an installed runtime layout and its storage policy.
    pub(super) fn record_layout(&self, id: ComponentId) -> Option<(&Arc<RecordLayout>, Storage)> {
        match &self.descriptor(id)?.access {
            Access::Record(layout, storage) => Some((layout, *storage)),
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
        Some(self.record_layout(id)?.0.spec())
    }

    /// Whether `id` is a runtime component of this world.
    pub fn is_runtime(&self, id: ComponentId) -> bool {
        self.record_layout(id).is_some()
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
            let runtime = matches!(descriptor.access, Access::Record(..));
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

    /// Validate typed names and runtime records against the destination. A record the
    /// destination declares with another layout under the same storage converts, and its plan
    /// comes back; a change that loses values refuses, naming what it would drop.
    pub(super) fn check_transfer_schema(
        &self,
        dest: &Self,
        index: usize,
        rows: &[Entity],
    ) -> Result<Option<Arc<ConvertPlan>>> {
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
        if let Some(desc) = self.reflection.components.get(&index) {
            if let Access::Record(layout, storage) = &desc.access {
                return dest.record_plan(&desc.name, layout, *storage, false);
            }
            if let Some(id) = dest.reflected_component(&desc.name)
                && dest.registry.get(id).unwrap().rust_type() != info.rust_type()
            {
                return Err(error("conflicting reflected component name"));
            }
            return Ok(None);
        }
        let Some(id) = dest
            .registry
            .dynamic(info.name())
            .filter(|_| info.rust_type().is_none())
        else {
            return Ok(None);
        };
        let target = dest.registry.entry(id.index as usize);
        if target.retired() {
            if dest.kept_storage(id.index as usize) != Storage::Dense {
                return Err(error("a retired record keeps its storage policy"));
            }
            return Ok(None);
        }
        let Some((layout, storage)) = dest.record_layout(id) else {
            if target.layout() != info.layout() {
                return Err(error("conflicting runtime layout"));
            }
            return Ok(None);
        };
        if storage == Storage::Sparse {
            return Err(error(
                "opaque dense source conflicts with sparse declaration",
            ));
        }
        for &e in rows {
            if let Some(record) = self.record_at(e, index) {
                layout.check(record)?;
            }
        }
        Ok(None)
    }

    /// Check an incoming record declaration against this world's. A declared record of the same
    /// storage and another layout gives the plan converting incoming rows; a lossy change
    /// refuses, and so does one dropping values unless `drops` allows it. An undeclared or
    /// retired name, or an opaque one, is checked as a new declaration.
    pub(super) fn record_plan(
        &self,
        name: &str,
        layout: &RecordLayout,
        storage: Storage,
        drops: bool,
    ) -> Result<Option<Arc<ConvertPlan>>> {
        let Some(id) = self.reflected_component(name) else {
            self.check_dynamic(name, layout, storage)?;
            return Ok(None);
        };
        let Some((current, kept)) = self.record_layout(id) else {
            return Err(error("conflicting reflected component name"));
        };
        if kept != storage {
            return Err(error("conflicting runtime schema"));
        }
        if current.spec() == layout.spec() {
            return Ok(None);
        }
        let info = &self.descriptor(id).expect("a declared record").info;
        let plan = ConvertPlan::new(layout, current, info)?;
        if plan.drops() && !drops {
            // A file's declaration may drop many paths; the error names the first few.
            const NAMED: usize = 8;
            let dropped = plan.dropped();
            let more = dropped.len().saturating_sub(NAMED);
            let mut named: Vec<String> = dropped.take(NAMED).collect();
            if more != 0 {
                named.push(format!("{more} more"));
            }
            let named = named.join(", ");
            return Err(error(format!("converting {name} would drop {named}")));
        }
        Ok(Some(Arc::new(plan)))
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
        let bound = match &descriptor.access {
            Access::Typed(ops, ..) => Bound::Typed(*ops),
            Access::Record(layout, _) => {
                let epoch = self.registry.entry(id.index as usize).epoch();
                Bound::Record(Arc::clone(layout), layout.leaf(path.steps()), epoch)
            }
        };
        Ok(FieldHandle {
            bound,
            component: id,
            path,
        })
    }

    /// Bind a handle's path again against its component's current declaration, as
    /// `path_handle` binds it: after a runtime record is redeclared, a kept path rebinds and a
    /// dropped one fails. A Rust component's handle rebinds to an equal handle.
    pub fn rebind(&self, handle: &FieldHandle) -> Result<FieldHandle> {
        self.path_handle(handle.component, handle.path.text())
    }

    /// The annotations of the nearest struct member or variant field on the handle's path: the
    /// selected member itself, or the member holding the selected element or entry. `None` for
    /// a root path or a handle of another world or registration.
    pub fn field_info(&self, handle: &FieldHandle) -> Option<&MemberInfo> {
        self.field_descriptor(handle)?.info.member_at(&handle.path)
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

    /// The descriptor of a handle of the current registration; `Stale` for a handle of this
    /// world compiled before its record was redeclared or retired, `Invalid` for another
    /// world's.
    fn bound_descriptor(&self, handle: &FieldHandle) -> std::result::Result<&Descriptor, DynError> {
        self.field_descriptor(handle).ok_or_else(|| {
            if handle.component.world == self.id {
                DynError::Stale {
                    path: handle.path.text().to_owned(),
                }
            } else {
                foreign(handle)
            }
        })
    }

    /// Read a checked leaf. Missing rows, inactive variants and invalid indices yield None, and
    /// so does a runtime record handle compiled before the record was redeclared or retired.
    #[inline]
    pub fn read<'w>(&'w self, e: Entity, handle: &FieldHandle) -> Option<Value<'w>> {
        if handle.component.world != self.id {
            return None;
        }
        let index = handle.component.index as usize;
        match &handle.bound {
            Bound::Typed(ops) => {
                let at = self.live(e)?.location;
                (ops.read)(self, e, at, index, handle.path.steps())
            }
            Bound::Record(_, leaf, epoch) => {
                let leaf = (*leaf)?;
                let info = self.registry.entry(index);
                if info.epoch() != *epoch || info.retired() {
                    return None;
                }
                let record = self.record_at(e, index)?;
                match leaf.read(record) {
                    Some(value) => Some(value),
                    // An enum leaf names its variant from the declaration this world holds.
                    None => match &self.reflection.components.get(&index)?.access {
                        Access::Record(layout, _) => layout.read_leaf(leaf, record),
                        Access::Typed(..) => None,
                    },
                }
            }
        }
    }

    /// Read the value a handle selects: a leaf, struct, enum, collection or option. A scalar
    /// leaf of a Rust component converts its borrowed leaf.
    /// [`DynError::Unavailable`] for a missing row or component, an empty option or inactive
    /// variant on the path, or a missing element or entry; [`DynError::Stale`] for a runtime
    /// record handle compiled before the record was redeclared or retired.
    pub fn read_value(
        &self,
        e: Entity,
        handle: &FieldHandle,
    ) -> std::result::Result<DynValue, DynError> {
        let descriptor = self.bound_descriptor(handle)?;
        match (&handle.bound, &descriptor.access) {
            (Bound::Typed(ops), Access::Typed(_, _, lazy)) => {
                if scalar(handle.path.kind())
                    && let Some(leaf) = self.read(e, handle)
                {
                    return Ok(DynValue::from(leaf));
                }
                let plan = plan(lazy, &descriptor.schema)?;
                let at = self.live(e).ok_or_else(|| unavailable(handle))?.location;
                let id = handle.component.index as usize;
                (ops.read_value)(self, e, at, id, handle, plan)
            }
            (Bound::Record(..), Access::Record(layout, _)) => {
                let record = self
                    .record_at(e, handle.component.index as usize)
                    .ok_or_else(|| unavailable(handle))?;
                layout.read_value(record, &handle.path)
            }
            _ => Err(foreign(handle)),
        }
    }

    /// Replace the value a handle selects, nested values included, in one tracked write.
    /// Members `value` leaves out take their declared defaults, else their missing values (in a
    /// runtime record zero bytes, an empty string, no entity or the first variant). Every
    /// entity in `value` must be alive. A failure changes neither the component nor its change
    /// tick nor the undo history.
    pub fn assign_value(
        &mut self,
        e: Entity,
        handle: &FieldHandle,
        value: &DynValue,
    ) -> std::result::Result<(), DynError> {
        self.bound_descriptor(handle)?;
        self.check_entities(handle.path.text(), value)?;
        self.write_value(e, handle, value)
    }

    /// [`World::assign_value`] without its entity check, for an edit that checked the part it
    /// adds: entities already in the component may have died since they were written.
    fn write_value(
        &mut self,
        e: Entity,
        handle: &FieldHandle,
        value: &DynValue,
    ) -> std::result::Result<(), DynError> {
        let descriptor = self.bound_descriptor(handle)?;
        match (&handle.bound, &descriptor.access) {
            (Bound::Typed(ops), Access::Typed(_, _, lazy)) => {
                let lazy = Arc::clone(lazy);
                let plan = plan(&lazy, &descriptor.schema)?;
                let id = handle.component.index as usize;
                (ops.assign_value)(self, e, id, handle, value, plan)
            }
            (Bound::Record(..), Access::Record(layout, _)) => {
                let index = handle.component.index as usize;
                let mut copy = self
                    .record_at(e, index)
                    .ok_or_else(|| unavailable(handle))?
                    .to_record();
                let defaults = &descriptor.info;
                layout.write_value(&mut copy.view_mut(), &handle.path, value, defaults)?;
                self.replace_record(e, index, copy)
                    .then_some(())
                    .ok_or_else(|| unavailable(handle))
            }
            _ => Err(foreign(handle)),
        }
    }

    /// Replace an entity's record of descriptor `index` in one tracked write. `false` when the
    /// entity holds no such record; the undo history is then as it was.
    fn replace_record(&mut self, e: Entity, index: usize, mut record: Record) -> bool {
        let checkpoint = self.edit_checkpoint();
        let written = self.update_record(e, index, |row| {
            row.swap(&mut record.view_mut());
            true
        });
        if written != Some(true) {
            self.reject_grant(e, checkpoint);
        }
        written == Some(true)
    }

    /// Refuse a value, written at `path`, holding an entity that is not alive in this world.
    pub(super) fn check_entities(
        &self,
        path: &str,
        value: &DynValue,
    ) -> std::result::Result<(), DynError> {
        let mut pending = vec![value];
        while let Some(value) = pending.pop() {
            match value {
                DynValue::Entity(e) if !self.contains(*e) => {
                    return Err(DynError::DeadEntity {
                        path: path.to_owned(),
                    });
                }
                DynValue::Struct(members) | DynValue::Enum(_, members) => {
                    pending.extend(members.iter().map(|(_, v)| v));
                }
                DynValue::List(items) => pending.extend(items),
                DynValue::Map(entries) => {
                    pending.extend(entries.iter().flat_map(|(k, v)| [k, v]));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Assign a compatible leaf and stamp the owning row on success. `DeadEntity` for an entity
    /// value that is not alive, `Invalid` for a handle of another world, `Stale` for a runtime
    /// record handle compiled before the record was redeclared or retired, `WrongType` for a
    /// record path that ends at a struct or array, `Unavailable` for a dead entity or a record
    /// the row lacks, and `Invalid` when the field refuses the value or is missing.
    pub fn write(
        &mut self,
        e: Entity,
        handle: &FieldHandle,
        value: Value<'_>,
    ) -> std::result::Result<(), DynError> {
        let path = || handle.path.text().to_owned();
        if let Value::Entity(target) = value
            && !self.contains(target)
        {
            return Err(DynError::DeadEntity { path: path() });
        }
        if handle.component.world != self.id {
            return Err(foreign(handle));
        }
        let index = handle.component.index as usize;
        let checkpoint = self.edit_checkpoint();
        let written = match &handle.bound {
            Bound::Typed(ops) => (ops.write)(self, e, index, handle.path.steps(), value),
            Bound::Record(layout, leaf, epoch) => {
                let info = self.registry.entry(index);
                if info.epoch() != *epoch || info.retired() {
                    return Err(DynError::Stale { path: path() });
                }
                let Some(leaf) = *leaf else {
                    return Err(DynError::WrongType {
                        path: path(),
                        expected: "scalar",
                    });
                };
                let layout = Arc::clone(layout);
                match self.update_record(e, index, |row| layout.write_leaf(leaf, row, value)) {
                    Some(written) => written,
                    None => return Err(unavailable(handle)),
                }
            }
        };
        if written {
            Ok(())
        } else {
            self.reject_grant(e, checkpoint);
            Err(DynError::Invalid {
                path: path(),
                message: "unavailable or incompatible field".to_owned(),
            })
        }
    }
}

/// A handle of another world or registration.
fn foreign(handle: &FieldHandle) -> DynError {
    DynError::Invalid {
        path: handle.path.text().to_owned(),
        message: "foreign field handle".to_owned(),
    }
}

/// Check runtime annotations and their declared defaults against the compiled layout and name an
/// unnamed root after the component when its name is an ASCII identifier.
fn runtime_info(
    name: &str,
    layout: &RecordLayout,
    mut info: SchemaInfo,
) -> Result<Arc<SchemaInfo>> {
    info.validate(layout.schema())?;
    if info.nodes.iter().any(|node| !node.rust.is_empty()) {
        return Err(error("runtime annotations name a Rust type"));
    }
    layout.template(&info)?;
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
