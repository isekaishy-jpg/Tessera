//! Logical field schemas, checked projections and persistence codecs.

use crate::table::Location;
use crate::{Component, ComponentId, Entity, World};
use std::any::type_name;
use std::fmt;
use std::marker::PhantomData;

mod collections;
mod path;
mod remap;
mod runtime;
mod scalar;
mod schema;
mod wire;

pub use path::{FieldHandle, MapKey, PathStep};
pub use remap::EntityMapper;
pub(crate) use remap::References;
pub(crate) use runtime::{ByteField, ByteLayout};
pub use runtime::{RuntimeField, RuntimeSchema, RuntimeType};
pub use scalar::{Quat, Vec3};
pub(crate) use schema::VariantAliases;
pub use schema::{Field, Kind, Schema, SchemaBuilder, Variant};
pub(crate) use wire::DecodePlan;
pub use wire::{Decoder, Encoder};

/// Deepest nesting a schema, mapping plan, encoded value or field path may reach.
const MAX_DEPTH: usize = 64;

/// Most nodes one schema may hold, including the schema compiled from a runtime layout.
const MAX_SCHEMA_NODES: usize = 8192;

/// Invalid schema, field operation or persisted data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflectError(pub String);

impl fmt::Display for ReflectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ReflectError {}

/// Result of a checked reflective operation.
pub type Result<T> = std::result::Result<T, ReflectError>;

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

/// Construct an error without allocating on the successful path.
pub(crate) fn error(message: impl Into<String>) -> ReflectError {
    ReflectError(message.into())
}

/// A leaf borrowed from a live value, or a new value supplied to a checked write.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value<'a> {
    /// A boolean.
    Bool(bool),
    /// An unsigned 32-bit integer.
    U32(u32),
    /// A signed 32-bit integer.
    I32(i32),
    /// An unsigned 64-bit integer.
    U64(u64),
    /// A 32-bit float.
    F32(f32),
    /// A 64-bit float.
    F64(f64),
    /// A UTF-8 string.
    String(&'a str),
    /// A named enumeration variant.
    Enum(&'a str),
    /// A local entity handle.
    Entity(Entity),
    /// Three floating-point axes.
    Vec3([f32; 3]),
    /// Four quaternion components in x, y, z, w order.
    Quat([f32; 4]),
}

/// Byte range of a fixed leaf in the current build's native representation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeField {
    /// Byte displacement from the start of the root component.
    pub offset: usize,
    /// Size of the leaf payload in bytes.
    pub size: usize,
}

/// Safe typed access to fields and logical encodings. Derive this trait for compound types.
///
/// A reflected definition requires distinct wire names.
///
/// ```compile_fail
/// #[derive(tessera_ecs::Reflect)]
/// struct Duplicate {
///     item: u32,
///     #[reflect(name = "item")]
///     renamed: bool,
/// }
/// ```
///
/// A field that stores its generic payload directly requires that payload to implement `Reflect`.
///
/// ```compile_fail
/// #[derive(tessera_ecs::Reflect)]
/// struct Payload<T>(T);
/// struct Opaque;
/// let _ = tessera_ecs::Schema::of::<Payload<Opaque>>();
/// ```
pub trait Reflect: Send + Sync + 'static {
    /// Former wire spellings of this type's variants and their current ordinals.
    /// Used only during decoding when the saved name has no exact match.
    fn legacy_variant_names() -> &'static [(&'static str, usize)]
    where
        Self: Sized,
    {
        &[]
    }

    /// Stable wire name. Use a derive name override when Rust module paths may change.
    fn stable_name() -> &'static str
    where
        Self: Sized,
    {
        type_name::<Self>()
    }

    /// Describe a type once, interning child types through the builder.
    fn describe(builder: &mut SchemaBuilder) -> Kind
    where
        Self: Sized;

    /// Locate a fixed leaf inside this Rust value. Dynamic projections have no static address.
    fn native_field(_: &[PathStep]) -> Option<NativeField>
    where
        Self: Sized,
    {
        None
    }

    /// Encode the logical value, never its Rust object representation.
    fn encode(&self, out: &mut Encoder<'_>) -> Result<()>;

    /// Construct an initialized value according to the source-to-target schema plan.
    fn decode(input: &mut Decoder<'_, '_>, plan: usize) -> Result<Self>
    where
        Self: Sized;

    /// Supply an added field's default. A missing required value rejects the import.
    fn missing() -> Result<Self>
    where
        Self: Sized,
    {
        Err(error(format!(
            "missing required field of type {}",
            Self::stable_name()
        )))
    }

    /// Inspect a leaf or an enum's active variant name.
    fn leaf(&self) -> Option<Value<'_>> {
        None
    }

    /// Assign a compatible leaf. A refused assignment must leave the value unchanged.
    fn assign(&mut self, _: Value<'_>) -> bool {
        false
    }

    /// Resolve one validated field, collection index or map key.
    fn child(&self, _: &PathStep) -> Option<&dyn Reflect> {
        None
    }

    /// Resolve one validated writable child.
    fn child_mut(&mut self, _: &PathStep) -> Option<&mut dyn Reflect> {
        None
    }

    /// Visit logical entity references during world cloning and transfers.
    ///
    /// The value is always a private copy. An error aborts the whole operation before anything
    /// is published, and the copy is discarded.
    fn remap(&mut self, _: &dyn Fn(Entity) -> Entity) -> Result<()> {
        Ok(())
    }

    /// Visit the reference-bearing branches selected at registration.
    fn remap_with(&mut self, mapper: &EntityMapper<'_>) -> Result<()> {
        self.remap(mapper.map)
    }
}
