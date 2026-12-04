//! Reflection in the ECS: the `tessera-reflect` API, component enrollment and field handles
//! bound to one world's component descriptors.

use crate::table::Location;
use crate::{Component, ComponentId, Entity, World};
use std::marker::PhantomData;
use std::sync::Arc;
/// The derive's generated code reaches its constructors through this path in crates that
/// depend only on the ECS.
#[doc(hidden)]
pub use tessera_reflect::__internal;
pub use tessera_reflect::{
    ConvertPlan, ConvertReport, DecodeContext, DecodePlan, Decoder, DynError, DynValue, Encoder,
    EntityMapper, Field, FieldPath, Kind, MAX_EXACT_INTEGER, MAX_RUNTIME_SLOTS, MapKey, MemberInfo,
    NativeField, NodeInfo, PathStep, Planned, Record, RecordLayout, RecordLeaf, RecordMut,
    RecordRef, References, Reflect, ReflectError, Result, RuntimeField, RuntimeSchema, RuntimeType,
    Schema, SchemaBuilder, SchemaInfo, Scope, Tag, Value, ValuePlan, Variant, VariantAliases,
    VariantInfo, is_identifier,
};

/// Enrolls the declared component's own reflection schema during storage preparation.
///
/// ```compile_fail
/// use tessera_ecs::{Component, Reflect, reflect::RegisterComponent};
/// #[derive(Clone, Component, Reflect)]
/// struct Velocity(f32);
/// #[derive(Clone)]
/// struct Distance(f32);
/// impl Component for Distance {
///     const REFLECT: Option<RegisterComponent<Self>> = Some(RegisterComponent::<Velocity>::AUTO);
/// }
/// ```
pub struct RegisterComponent<T> {
    /// Only the typed constructor below supplies this operation.
    install: fn(&mut World) -> Result<ComponentId>,
    /// Invariance ties the stored operation to its exact component type.
    marker: PhantomData<fn(T) -> T>,
}

impl<T: Component + Reflect> RegisterComponent<T> {
    /// Use the same enrollment as an explicit call to `World::reflect::<T>()`.
    pub const AUTO: Self = Self {
        install: World::reflect::<T>,
        marker: PhantomData,
    };
}

impl<T> RegisterComponent<T> {
    /// Install this component's schema in the world that owns its descriptor.
    pub(crate) fn install(self, world: &mut World) -> Result<ComponentId> {
        (self.install)(world)
    }
}

/// Typed path read specialized to the registered root component.
pub(crate) type FieldRead =
    for<'w> fn(&'w World, Entity, Location, usize, &[PathStep]) -> Option<Value<'w>>;

/// Tracked projection bound to the registered native root.
pub(crate) type FieldWrite = fn(&mut World, Entity, usize, &[PathStep], Value<'_>) -> bool;

/// Read of the value a handle selects in a registered Rust component.
pub(crate) type ValueRead = fn(
    &World,
    Entity,
    Location,
    usize,
    &FieldHandle,
    &ValuePlan,
) -> std::result::Result<DynValue, DynError>;

/// Replacement of the value a handle selects in a registered Rust component, in one tracked
/// write.
pub(crate) type ValueAssign = fn(
    &mut World,
    Entity,
    usize,
    &FieldHandle,
    &DynValue,
    &ValuePlan,
) -> std::result::Result<(), DynError>;

/// Field operations monomorphized for one registered Rust component.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TypedOps {
    /// Leaf read.
    pub(crate) read: FieldRead,
    /// Tracked leaf write.
    pub(crate) write: FieldWrite,
    /// Value read.
    pub(crate) read_value: ValueRead,
    /// Tracked value replacement.
    pub(crate) assign_value: ValueAssign,
}

/// How a handle reaches its component's storage.
#[derive(Clone, Debug)]
pub(crate) enum Bound {
    /// A registered Rust component.
    Typed(TypedOps),
    /// A runtime record's layout, the selected leaf (`None` for a path that ends at a struct or
    /// array) and the declaration count the handle was compiled against.
    Record(Arc<RecordLayout>, Option<RecordLeaf>, u32),
}

/// Reusable path in one world's component schema.
#[derive(Clone, Debug)]
pub struct FieldHandle {
    /// Storage access bound to this immutable descriptor registration.
    pub(crate) bound: Bound,
    /// Qualified component identity.
    pub(crate) component: ComponentId,
    /// Checked steps, pinning the exact registration used to compile them.
    pub(crate) path: FieldPath,
}

impl FieldHandle {
    /// Logical type of the selected field, even when its owner is absent.
    #[inline]
    pub fn kind(&self) -> &Kind {
        self.path.kind()
    }

    /// Component to which this handle belongs.
    pub fn component(&self) -> ComponentId {
        self.component
    }

    /// The checked path: its canonical `text()` and `inner_kind()`.
    #[inline]
    pub fn path(&self) -> &FieldPath {
        &self.path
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

    /// This handle's access bound to `path`, a path composed from its own.
    fn with(&self, path: FieldPath) -> Self {
        let bound = match &self.bound {
            Bound::Typed(ops) => Bound::Typed(*ops),
            Bound::Record(layout, _, epoch) => {
                Bound::Record(Arc::clone(layout), layout.leaf(path.steps()), *epoch)
            }
        };
        Self {
            bound,
            component: self.component,
            path,
        }
    }
}

/// Construct an error without allocating on the successful path.
pub(crate) fn error(message: impl Into<String>) -> ReflectError {
    ReflectError(message.into())
}
