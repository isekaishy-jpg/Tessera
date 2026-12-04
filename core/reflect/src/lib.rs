//! Logical field schemas, checked field paths and portable codecs.
//!
//! [`Reflect`] describes a type as a [`Schema`] of named fields, projects checked
//! [`FieldPath`]s onto its values and encodes it in a portable little-endian form that later
//! versions of the type can still read. Entity references travel as stable numbers supplied by
//! the encoding context. [`DynValue`] carries a value of any reflected type by member and
//! variant names.

#![forbid(unsafe_code)]

use std::any::type_name;
use std::fmt;

mod collections;
mod convert;
mod dynamic;
mod info;
mod option;
mod path;
mod record;
mod remap;
mod runtime;
mod scalar;
mod schema;
mod wire;

pub use convert::{ConvertPlan, ConvertReport};
pub use dynamic::{DynError, DynValue, ValuePlan};
#[doc(hidden)]
pub use info::__internal;
pub use info::{MemberInfo, NodeInfo, SchemaInfo, Scope, Tag, VariantInfo, is_identifier};
pub use path::{FieldPath, MapKey, PathStep};
pub use record::{Record, RecordMut, RecordRef};
pub use remap::{EntityMapper, References};
pub use runtime::{
    MAX_RUNTIME_SLOTS, RecordLayout, RecordLeaf, RuntimeField, RuntimeSchema, RuntimeType,
};
pub use schema::{Field, Kind, Planned, Schema, SchemaBuilder, Variant, VariantAliases};
pub use tessera_ids::Entity;
pub use tessera_reflect_macros::Reflect;
pub use wire::{DecodeContext, DecodePlan, Decoder, Encoder};

/// Deepest nesting a schema, mapping plan, encoded value or field path may reach.
const MAX_DEPTH: usize = 64;

/// Largest integer through which every integer is exact in an `f64`: 2^53 - 1. A `u64` above it
/// does not cross to a number.
pub const MAX_EXACT_INTEGER: u64 = (1 << 53) - 1;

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

/// Construct an error without allocating on the successful path.
pub(crate) fn error(message: impl Into<String>) -> ReflectError {
    ReflectError(message.into())
}

/// A leaf borrowed from a live value, or a new value supplied to a checked write.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value<'a> {
    /// An empty option. Writing it empties an option field.
    None,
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
    /// Three double-precision axes.
    DVec3([f64; 3]),
    /// Four quaternion components in x, y, z, w order.
    Quat([f32; 4]),
}

impl Value<'_> {
    /// The leaf as a number: integers up to [`MAX_EXACT_INTEGER`] and floats.
    /// [`DynError::Inexact`] for a larger `u64`, [`DynError::WrongType`] for any other leaf.
    pub fn as_f64(self) -> std::result::Result<f64, DynError> {
        match self {
            Self::U32(v) => Ok(f64::from(v)),
            Self::I32(v) => Ok(f64::from(v)),
            Self::U64(v) if v <= MAX_EXACT_INTEGER => Ok(v as f64),
            Self::U64(_) => Err(DynError::Inexact {
                path: String::new(),
            }),
            Self::F32(v) => Ok(f64::from(v)),
            Self::F64(v) => Ok(v),
            _ => Err(DynError::WrongType {
                path: String::new(),
                expected: "number",
            }),
        }
    }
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
/// #[derive(tessera_reflect::Reflect)]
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
/// #[derive(tessera_reflect::Reflect)]
/// struct Payload<T>(T);
/// struct Opaque;
/// let _ = tessera_reflect::Schema::of::<Payload<Opaque>>();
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

    /// Docs, script name, member flags and tags of this type's node. The derive emits them;
    /// hand-written impls keep the empty default.
    fn info() -> &'static NodeInfo
    where
        Self: Sized,
    {
        &info::EMPTY_NODE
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

    /// Build a value from a leaf, as writing the leaf into an empty option does: by default
    /// [`Reflect::missing`] then [`Reflect::assign`]. Types without a missing value override it.
    fn from_leaf(value: Value<'_>) -> Option<Self>
    where
        Self: Sized,
    {
        let mut built = Self::missing().ok()?;
        built.assign(value).then_some(built)
    }

    /// Fill the declared member defaults of this type's node in `info`, reading each against
    /// the finished `schema` at `node`. The derive emits it; other impls declare nothing.
    fn declared_defaults(_info: &mut NodeInfo, _schema: &Schema, _node: usize)
    where
        Self: Sized,
    {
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

    /// Number of elements of a list or array, or entries of a map; `None` for any other value.
    /// Not `len`: with this trait in scope, `array.len()` would resolve here before the slice's
    /// own method.
    fn count(&self) -> Option<usize> {
        None
    }

    /// Keys of a map in canonical order: ascending by their encoded bytes, entity keys by the
    /// encoded bytes of their slot identity (`index << 32 | generation`), then by world tag.
    /// `None` for a non-map, or a map whose key type has no [`MapKey`] form.
    fn keys(&self) -> Option<Vec<MapKey>> {
        None
    }

    /// Remove element `index` of a list, shifting the later elements down. `false` for an index
    /// past the end and for any other value, arrays included.
    fn list_remove(&mut self, _index: usize) -> bool {
        false
    }

    /// Remove the entry under `key` of a map. `false` when no entry has the key and for any
    /// other value.
    fn map_remove(&mut self, _key: &MapKey) -> bool {
        false
    }

    /// Remove every element of a list or entry of a map. `false` for any other value, arrays
    /// included.
    fn clear(&mut self) -> bool {
        false
    }

    /// Visit logical entity references during world cloning and transfers.
    ///
    /// The value is always a private copy. An error aborts the whole operation before anything
    /// is published, and the copy is discarded.
    fn remap(&mut self, _: &dyn Fn(Entity) -> Entity) -> Result<()> {
        Ok(())
    }

    /// Visit the reference-bearing branches selected at registration.
    #[inline]
    fn remap_with(&mut self, mapper: &EntityMapper<'_>) -> Result<()> {
        self.remap(mapper.map)
    }
}
