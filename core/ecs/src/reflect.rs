//! Reflection in the ECS: the `tessera-reflect` API, component enrollment and field handles
//! bound to one world's component descriptors.

use crate::table::Location;
use crate::{Component, ComponentId, Entity, World};
use std::marker::PhantomData;
/// The derive's generated code reaches its constructors through this path in crates that
/// depend only on the ECS.
#[doc(hidden)]
pub use tessera_reflect::__internal;
pub use tessera_reflect::{
    ByteField, ByteLayout, DecodeContext, DecodePlan, Decoder, Encoder, EntityMapper, Field,
    FieldPath, Kind, MapKey, MemberInfo, NativeField, NodeInfo, PathStep, Planned, References,
    Reflect, ReflectError, Result, RuntimeField, RuntimeSchema, RuntimeType, Schema, SchemaBuilder,
    SchemaInfo, Scope, Tag, Value, Variant, VariantAliases, VariantInfo, is_identifier,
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

/// Reusable path in one world's component schema.
#[derive(Clone, Debug)]
pub struct FieldHandle {
    /// Typed reader bound to this immutable descriptor registration.
    pub(crate) reader: Option<FieldRead>,
    /// Tracked writer paired with the typed reader.
    pub(crate) writer: Option<FieldWrite>,
    /// Precomputed byte offset for runtime leaves.
    pub(crate) byte: Option<ByteField>,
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
}

/// Construct an error without allocating on the successful path.
pub(crate) fn error(message: impl Into<String>) -> ReflectError {
    ReflectError(message.into())
}
