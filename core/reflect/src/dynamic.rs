//! Owned logical values by member and variant names, and their construction into Rust values.
//!
//! [`ValuePlan::build`] writes a [`DynValue`] in the construction form of the target schema (the
//! wire form with a presence tag before every struct member and variant field) and decodes it
//! with the plan [`DecodePlan::construction`] built once from that schema. An omitted member
//! reaches the decoder as an empty tag and takes the member's absent value. Entities cross both
//! ways through a per-call table, never through stable ids: a read numbers each as
//! [`encode_local`] does, so map entries keyed by entities come out in the canonical key order.

use super::path::{Trail, push_name};
use super::schema::Names;
use super::{
    DecodeContext, DecodePlan, Decoder, Encoder, Entity, FieldPath, Kind, MAX_DEPTH,
    MAX_EXACT_INTEGER, MapKey, PathStep, Reflect, ReflectError, Schema, Value, error,
};
use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::fmt;

/// An owned logical value: members and variants by name, leaves by logical type.
#[derive(Clone, Debug, PartialEq)]
pub enum DynValue {
    /// An empty option.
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
    /// A number of unstated type, as scripts give it. It converts into an integer only when it
    /// is integral and within [`MAX_EXACT_INTEGER`], and into a float with `as`.
    Number(f64),
    /// A UTF-8 string.
    String(String),
    /// A local entity handle.
    Entity(Entity),
    /// Three floating-point axes.
    Vec3([f32; 3]),
    /// Three double-precision axes.
    DVec3([f64; 3]),
    /// Four quaternion components in x, y, z, w order.
    Quat([f32; 4]),
    /// Struct members by name. A member left out takes its declared default, else its type's
    /// missing value.
    Struct(Vec<(String, DynValue)>),
    /// A variant by name and its payload fields by name.
    Enum(String, Vec<(String, DynValue)>),
    /// The elements of a list or array.
    List(Vec<DynValue>),
    /// Map entries in any order.
    Map(Vec<(DynValue, DynValue)>),
}

impl DynValue {
    /// Read any reflected value.
    pub fn of<T: Reflect>(value: &T) -> Result<Self, DynError> {
        read(value, &Schema::of::<T>(), 0)
    }

    /// The value as a number: integers up to [`MAX_EXACT_INTEGER`], floats and numbers.
    /// [`DynError::Inexact`] for a larger `U64`, [`DynError::WrongType`] for any other value.
    pub fn as_f64(&self) -> Result<f64, DynError> {
        match *self {
            Self::Number(v) => Ok(v),
            Self::U32(v) => Value::U32(v).as_f64(),
            Self::I32(v) => Value::I32(v).as_f64(),
            Self::U64(v) => Value::U64(v).as_f64(),
            Self::F32(v) => Value::F32(v).as_f64(),
            Self::F64(v) => Value::F64(v).as_f64(),
            _ => Err(DynError::WrongType {
                path: String::new(),
                expected: "number",
            }),
        }
    }

    /// The value as a leaf of the scalar `kind` (no struct, list, map or option), converting
    /// numbers by the rules of [`DynValue::Number`]. An enum leaf is a payload-free variant's
    /// name. Errors name `path`.
    pub fn as_leaf(&self, kind: &Kind, path: &str) -> Result<Value<'_>, DynError> {
        let wrong = || DynError::WrongType {
            path: path.to_owned(),
            expected: kind.name(),
        };
        let out_of_range = || DynError::OutOfRange {
            path: path.to_owned(),
        };
        Ok(match kind {
            Kind::Bool => match self {
                Self::Bool(v) => Value::Bool(*v),
                _ => return Err(wrong()),
            },
            Kind::U32 => {
                Value::U32(u32::try_from(self.integer(kind, path)?).map_err(|_| out_of_range())?)
            }
            Kind::I32 => {
                Value::I32(i32::try_from(self.integer(kind, path)?).map_err(|_| out_of_range())?)
            }
            Kind::U64 => {
                Value::U64(u64::try_from(self.integer(kind, path)?).map_err(|_| out_of_range())?)
            }
            Kind::F32 => Value::F32(match self {
                Self::F32(v) => *v,
                Self::F64(v) | Self::Number(v) => *v as f32,
                _ => return Err(wrong()),
            }),
            Kind::F64 => Value::F64(match self {
                Self::F32(v) => f64::from(*v),
                Self::F64(v) | Self::Number(v) => *v,
                _ => return Err(wrong()),
            }),
            Kind::String => match self {
                Self::String(v) => Value::String(v),
                _ => return Err(wrong()),
            },
            Kind::Entity => match self {
                Self::Entity(v) => Value::Entity(*v),
                _ => return Err(wrong()),
            },
            Kind::Vec3 => match self {
                Self::Vec3(v) => Value::Vec3(*v),
                _ => return Err(wrong()),
            },
            Kind::DVec3 => match self {
                Self::DVec3(v) => Value::DVec3(*v),
                _ => return Err(wrong()),
            },
            Kind::Quat => match self {
                Self::Quat(v) => Value::Quat(*v),
                _ => return Err(wrong()),
            },
            Kind::Enum(_) => match self {
                Self::Enum(name, fields) if fields.is_empty() => Value::Enum(name),
                _ => return Err(wrong()),
            },
            _ => return Err(wrong()),
        })
    }

    /// The part of this value that `path` selects, where this value is of the path's whole
    /// schema. Members and variant fields are found by name and map entries by the key that
    /// [`ValuePlan::build`] reads, so a value built by hand selects as a read one does. `None`
    /// past an empty option, an inactive variant, a member left out, a missing element or a
    /// missing entry.
    pub fn at_mut(&mut self, path: &FieldPath) -> Option<&mut DynValue> {
        let schema = path.schema();
        let mut node = 0;
        let mut value = self;
        for step in path.steps() {
            node = schema.inner(node);
            (node, value) = match (step, &schema.nodes[node], value) {
                (PathStep::Field(i), Kind::Struct(fields), Self::Struct(members)) => {
                    (fields[*i].node, member(members, &fields[*i].name)?)
                }
                (PathStep::Variant(v, f), Kind::Enum(variants), Self::Enum(name, fields)) => {
                    let variant = &variants[*v];
                    if *name != variant.name {
                        return None;
                    }
                    let field = &variant.fields[*f];
                    (field.node, member(fields, &field.name)?)
                }
                (
                    PathStep::Index(i),
                    Kind::List(child) | Kind::Array(child, _),
                    Self::List(items),
                ) => (*child, items.get_mut(*i)?),
                (PathStep::Key(key), Kind::Map(key_node, child), Self::Map(entries)) => {
                    let kind = &schema.nodes[*key_node];
                    let entry = entries
                        .iter_mut()
                        .find(|(k, _)| map_key(k, kind).as_ref() == Some(key))?;
                    (*child, &mut entry.1)
                }
                _ => return None,
            };
        }
        Some(value)
    }

    /// An integer value: a typed integer, or an integral number within the exact range.
    fn integer(&self, kind: &Kind, path: &str) -> Result<i128, DynError> {
        match self {
            Self::U32(v) => Ok(i128::from(*v)),
            Self::I32(v) => Ok(i128::from(*v)),
            Self::U64(v) => Ok(i128::from(*v)),
            Self::Number(v) => {
                if !v.is_finite() || v.fract() != 0.0 || v.abs() > MAX_EXACT_INTEGER as f64 {
                    return Err(DynError::Inexact {
                        path: path.to_owned(),
                    });
                }
                Ok(*v as i128)
            }
            _ => Err(DynError::WrongType {
                path: path.to_owned(),
                expected: kind.name(),
            }),
        }
    }
}

impl From<Value<'_>> for DynValue {
    fn from(value: Value<'_>) -> Self {
        match value {
            Value::None => Self::None,
            Value::Bool(v) => Self::Bool(v),
            Value::U32(v) => Self::U32(v),
            Value::I32(v) => Self::I32(v),
            Value::U64(v) => Self::U64(v),
            Value::F32(v) => Self::F32(v),
            Value::F64(v) => Self::F64(v),
            Value::String(v) => Self::String(v.to_owned()),
            Value::Enum(v) => Self::Enum(v.to_owned(), Vec::new()),
            Value::Entity(v) => Self::Entity(v),
            Value::Vec3(v) => Self::Vec3(v),
            Value::DVec3(v) => Self::DVec3(v),
            Value::Quat(v) => Self::Quat(v),
        }
    }
}

/// The map key as the value of its key type: a variant name is a payload-free enum value.
impl From<&MapKey> for DynValue {
    fn from(key: &MapKey) -> Self {
        Self::from(key.value())
    }
}

/// A failed value operation. Each variant carries the canonical path of the value it names,
/// empty for the root.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DynError {
    /// The value is not of the type the schema needs.
    WrongType {
        /// Where the value sits.
        path: String,
        /// The type the schema needs.
        expected: &'static str,
    },
    /// A number outside the target type's range.
    OutOfRange {
        /// Where the value sits.
        path: String,
    },
    /// A number that is not finite, not integral for an integer target, or beyond
    /// [`MAX_EXACT_INTEGER`].
    Inexact {
        /// Where the value sits.
        path: String,
    },
    /// A member left out that has neither a declared default nor a missing value.
    Missing {
        /// The member.
        path: String,
        /// The member's Rust type.
        ty: &'static str,
    },
    /// A member or field name the schema does not have.
    UnknownMember {
        /// The struct or variant.
        path: String,
        /// The unknown name.
        name: String,
    },
    /// A variant name the enum does not have.
    UnknownVariant {
        /// The enum.
        path: String,
        /// The unknown name.
        name: String,
    },
    /// An array value with the wrong number of elements.
    Length {
        /// The array.
        path: String,
        /// The array's length.
        expected: usize,
    },
    /// No value at the path: a missing row or component, an empty option or an inactive variant
    /// on the path, or a missing list element or map entry.
    Unavailable {
        /// The path.
        path: String,
    },
    /// An entity value that is not alive in the world.
    DeadEntity {
        /// Where the value sits.
        path: String,
    },
    /// Any other failure, such as a repeated member or map key, or a value the target type
    /// refuses.
    Invalid {
        /// Where the value sits.
        path: String,
        /// What failed.
        message: String,
    },
    /// A change of a runtime record member's kind that would lose values, such as `f64` to
    /// `f32` or a string to a number.
    Lossy {
        /// The member.
        path: String,
        /// The kind it had.
        from: &'static str,
        /// The kind it would get.
        to: &'static str,
    },
    /// A field handle compiled against a runtime record's earlier declaration, since
    /// redeclared or retired. Rebind it.
    Stale {
        /// The handle's path.
        path: String,
    },
}

impl DynError {
    /// The canonical path the error names, empty for the root.
    pub fn path(&self) -> &str {
        match self {
            Self::WrongType { path, .. }
            | Self::OutOfRange { path }
            | Self::Inexact { path }
            | Self::Missing { path, .. }
            | Self::UnknownMember { path, .. }
            | Self::UnknownVariant { path, .. }
            | Self::Length { path, .. }
            | Self::Unavailable { path }
            | Self::DeadEntity { path }
            | Self::Invalid { path, .. }
            | Self::Lossy { path, .. }
            | Self::Stale { path } => path,
        }
    }

    /// This error at `path` instead.
    pub(crate) fn at(mut self, path: String) -> Self {
        match &mut self {
            Self::WrongType { path: at, .. }
            | Self::OutOfRange { path: at }
            | Self::Inexact { path: at }
            | Self::Missing { path: at, .. }
            | Self::UnknownMember { path: at, .. }
            | Self::UnknownVariant { path: at, .. }
            | Self::Length { path: at, .. }
            | Self::Unavailable { path: at }
            | Self::DeadEntity { path: at }
            | Self::Invalid { path: at, .. }
            | Self::Lossy { path: at, .. }
            | Self::Stale { path: at } => *at = path,
        }
        self
    }

    /// An `Invalid` error at the root from a codec error.
    fn invalid(error: ReflectError) -> Self {
        Self::Invalid {
            path: String::new(),
            message: error.0,
        }
    }
}

impl fmt::Display for DynError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.path().is_empty() {
            write!(f, "{}: ", self.path())?;
        }
        match self {
            Self::WrongType { expected, .. } => write!(f, "expected {expected}"),
            Self::OutOfRange { .. } => f.write_str("number out of range"),
            Self::Inexact { .. } => f.write_str("number is not exact for the target type"),
            Self::Missing { ty, .. } => write!(f, "missing required member of type {ty}"),
            Self::UnknownMember { name, .. } => write!(f, "unknown member {name}"),
            Self::UnknownVariant { name, .. } => write!(f, "unknown variant {name}"),
            Self::Length { expected, .. } => write!(f, "expected {expected} elements"),
            Self::Unavailable { .. } => f.write_str("no value"),
            Self::DeadEntity { .. } => f.write_str("dead entity"),
            Self::Invalid { message, .. } => f.write_str(message),
            Self::Lossy { from, to, .. } => write!(f, "{from} to {to} would lose values"),
            Self::Stale { .. } => f.write_str("stale field handle; rebind it"),
        }
    }
}

impl std::error::Error for DynError {}

impl From<DynError> for ReflectError {
    fn from(error: DynError) -> Self {
        Self(error.to_string())
    }
}

/// Builds Rust values of one schema from [`DynValue`]s and reads values of it back.
pub struct ValuePlan {
    /// The construction plan; its source schema is the target schema.
    plan: DecodePlan,
    /// The target schema's names.
    names: Names,
}

impl ValuePlan {
    /// Build the construction plan of `schema` once.
    pub fn new(schema: &Schema) -> Result<Self, DynError> {
        let plan = DecodePlan::construction(schema).map_err(DynError::invalid)?;
        Ok(Self {
            names: Names::new(plan.source()),
            plan,
        })
    }

    /// Construct a `T`, whose schema the plan was built from, from `value`. Members `value`
    /// leaves out take their declared defaults, else their types' missing values. `context`
    /// serves typed codecs such as asset handles.
    pub fn build<T: Reflect>(
        &self,
        value: &DynValue,
        context: &dyn DecodeContext,
    ) -> Result<T, DynError> {
        let mut writer = Writer {
            schema: self.plan.source(),
            names: &self.names,
            entities: Vec::new(),
            numbers: FxHashMap::default(),
            omitted: Vec::new(),
        };
        let mut bytes = Vec::new();
        writer.write(&mut bytes, 0, value, "", 0)?;
        let Writer {
            entities, omitted, ..
        } = writer;
        let ids = |raw: u64| {
            entities
                .get(usize::try_from(raw).ok()?.checked_sub(1)?)
                .copied()
        };
        let mut decoder = Decoder::new(&bytes, &self.plan, &ids, context);
        let built = decoder.item::<T>(0).and_then(|built| {
            if decoder.remaining().is_empty() {
                Ok(built)
            } else {
                Err(error("value does not match its plan"))
            }
        });
        built.map_err(|e| match decoder.failed() {
            Some((number, ty)) => DynError::Missing {
                path: omitted.get(number).cloned().unwrap_or_default(),
                ty,
            },
            None => DynError::invalid(e),
        })
    }

    /// Read the part of `value` at schema `node`. `value` must be of the type at `node`.
    pub fn read(&self, value: &dyn Reflect, node: usize) -> Result<DynValue, DynError> {
        read(value, self.plan.source(), node)
    }
}

/// The slot identity of an entity: its slot index in the high half and its generation in the low
/// half. It depends only on the owning world's history, so equal histories give equal key orders.
fn slot_identity(entity: Entity) -> u64 {
    (u64::from(entity.index()) << 32) | u64::from(entity.generation())
}

/// Encode a value through `encode`, appending to `bytes`, with no stable ids: each distinct
/// entity is numbered by its rank in the order of its slot identity's encoded bytes, entities of
/// two worlds with one slot identity by world tag. A number's encoded bytes order as the ranks
/// do, so map entries keyed by entities sort by slot identity, and no two entities share a
/// number. Returns each entity's number.
pub(crate) fn encode_local(
    bytes: &mut Vec<u8>,
    encode: impl Fn(&mut Encoder<'_>) -> crate::Result<()>,
) -> crate::Result<FxHashMap<Entity, u64>> {
    let start = bytes.len();
    // A first pass finds the entities; its unique provisional numbers keep map keys distinct.
    let seen = RefCell::new(FxHashMap::<Entity, u64>::default());
    let provisional = |entity| {
        let mut seen = seen.borrow_mut();
        let next = seen.len() as u64;
        Some(*seen.entry(entity).or_insert(next))
    };
    encode(&mut Encoder::new(bytes, &provisional))?;
    let mut ranked: Vec<Entity> = seen.into_inner().into_keys().collect();
    if ranked.is_empty() {
        return Ok(FxHashMap::default());
    }
    ranked.sort_unstable_by_key(|&e| (slot_identity(e).to_le_bytes(), e.world()));
    // Rank r travels byte-reversed, so the little-endian bytes the encoder writes order as r.
    let numbers: FxHashMap<Entity, u64> = ranked
        .into_iter()
        .zip(0u64..)
        .map(|(entity, rank)| (entity, rank.swap_bytes()))
        .collect();
    bytes.truncate(start);
    encode(&mut Encoder::new(bytes, &|entity: Entity| {
        numbers.get(&entity).copied()
    }))?;
    Ok(numbers)
}

/// Read `value`, of the type at `node` of `schema`, as a [`DynValue`]: encode it with each entity
/// numbered as [`encode_local`] numbers it, then walk the bytes by the schema.
pub(crate) fn read(
    value: &dyn Reflect,
    schema: &Schema,
    node: usize,
) -> Result<DynValue, DynError> {
    let mut bytes = Vec::new();
    let entities: FxHashMap<u64, Entity> = encode_local(&mut bytes, |out| value.encode(out))
        .map_err(DynError::invalid)?
        .into_iter()
        .map(|(entity, number)| (number, entity))
        .collect();
    let mut reader = Reader {
        bytes: &bytes,
        schema,
        entities: &entities,
    };
    let read = reader.read(node, 0).map_err(DynError::invalid)?;
    if !reader.bytes.is_empty() {
        return Err(DynError::invalid(error("value does not match its schema")));
    }
    Ok(read)
}

/// Writes a [`DynValue`] in the construction form of a schema.
struct Writer<'s> {
    /// The target schema.
    schema: &'s Schema,
    /// The target schema's names.
    names: &'s Names,
    /// Entities by wire number minus one.
    entities: Vec<Entity>,
    /// Wire numbers by entity, so equal entities write equal bytes and a repeated entity map
    /// key is refused at its entry.
    numbers: FxHashMap<Entity, u64>,
    /// Paths of the members left out, in writing order.
    omitted: Vec<String>,
}

impl Writer<'_> {
    /// Write `value` as the schema's `node` at `path`.
    fn write(
        &mut self,
        out: &mut Vec<u8>,
        node: usize,
        value: &DynValue,
        path: &str,
        depth: usize,
    ) -> Result<(), DynError> {
        if depth > MAX_DEPTH {
            return Err(DynError::Invalid {
                path: path.to_owned(),
                message: "value nesting limit".to_owned(),
            });
        }
        let schema = self.schema;
        let wrong = |path: &str, kind: &Kind| DynError::WrongType {
            path: path.to_owned(),
            expected: kind.name(),
        };
        match (&schema.nodes[node], value) {
            (Kind::Option(_), DynValue::None) => out.push(0),
            (Kind::Option(child), value) => {
                out.push(1);
                self.write(out, *child, value, path, depth + 1)?;
            }
            (Kind::Struct(fields), DynValue::Struct(members)) => {
                let names = self.names;
                let at = Trail::Root(path);
                let given = given(fields.len(), members, |m| names.member(node, m), &at)?;
                self.members(out, fields, &given, path, depth)?;
            }
            (kind @ Kind::Struct(_), _) => return Err(wrong(path, kind)),
            (Kind::Enum(variants), DynValue::Enum(name, members)) => {
                let names = self.names;
                let Some(ordinal) = names.variant(node, name) else {
                    return Err(DynError::UnknownVariant {
                        path: path.to_owned(),
                        name: name.clone(),
                    });
                };
                out.extend_from_slice(&count(ordinal, path)?.to_le_bytes());
                let mut variant_path = path.to_owned();
                push_name(&mut variant_path, name);
                let fields = &variants[ordinal].fields;
                let given = given(
                    fields.len(),
                    members,
                    |f| names.field(node, ordinal, f),
                    &Trail::Root(&variant_path),
                )?;
                self.members(out, fields, &given, &variant_path, depth)?;
            }
            (kind @ Kind::Enum(_), _) => return Err(wrong(path, kind)),
            (Kind::Array(child, len), DynValue::List(items)) => {
                if items.len() != *len {
                    return Err(DynError::Length {
                        path: path.to_owned(),
                        expected: *len,
                    });
                }
                self.elements(out, *child, items, path, depth)?;
            }
            (Kind::List(child), DynValue::List(items)) => {
                out.extend_from_slice(&count(items.len(), path)?.to_le_bytes());
                self.elements(out, *child, items, path, depth)?;
            }
            (kind @ (Kind::Array(..) | Kind::List(_)), _) => return Err(wrong(path, kind)),
            (Kind::Map(key, child), DynValue::Map(entries)) => {
                self.map(out, (*key, *child), entries, path, depth)?;
            }
            (kind @ Kind::Map(..), _) => return Err(wrong(path, kind)),
            (kind, value) => self.leaf(out, value.as_leaf(kind, path)?, path)?,
        }
        Ok(())
    }

    /// Write each schema member in order: a present tag and the value `given` holds at its
    /// position, or an empty tag for a member left out.
    fn members(
        &mut self,
        out: &mut Vec<u8>,
        fields: &[super::Field],
        given: &[Option<&DynValue>],
        path: &str,
        depth: usize,
    ) -> Result<(), DynError> {
        for (field, value) in fields.iter().zip(given) {
            let mut member = path.to_owned();
            push_name(&mut member, &field.name);
            match value {
                Some(value) => {
                    out.push(1);
                    self.write(out, field.node, value, &member, depth + 1)?;
                }
                None => {
                    out.push(0);
                    self.omitted.push(member);
                }
            }
        }
        Ok(())
    }

    /// Write sequence elements, each at least one byte: an empty encoding gets a zero marker.
    fn elements(
        &mut self,
        out: &mut Vec<u8>,
        child: usize,
        items: &[DynValue],
        path: &str,
        depth: usize,
    ) -> Result<(), DynError> {
        for (i, item) in items.iter().enumerate() {
            let before = out.len();
            let element = format!("{path}[{i}]");
            self.write(out, child, item, &element, depth + 1)?;
            if out.len() == before {
                out.push(0);
            }
        }
        Ok(())
    }

    /// Write map entries in the order of their encoded keys, as the decoder checks, with the
    /// omitted-member paths of each entry kept in that order.
    fn map(
        &mut self,
        out: &mut Vec<u8>,
        (key_node, value_node): (usize, usize),
        entries: &[(DynValue, DynValue)],
        path: &str,
        depth: usize,
    ) -> Result<(), DynError> {
        let mut encoded = Vec::with_capacity(entries.len());
        for (i, (key, value)) in entries.iter().enumerate() {
            let entry = match map_key(key, &self.schema.nodes[key_node]) {
                Some(key) => {
                    let mut entry = path.to_owned();
                    key.render(&mut entry);
                    entry
                }
                // A key with no path form, such as a struct or a wrong-typed key, is named by
                // its position in `entries`.
                None => format!("{path}[{i}]"),
            };
            let mark = self.omitted.len();
            let mut bytes = Vec::new();
            self.write(&mut bytes, key_node, key, &entry, depth + 1)?;
            let key_len = bytes.len();
            self.write(&mut bytes, value_node, value, &entry, depth + 1)?;
            encoded.push((bytes, key_len, self.omitted.split_off(mark), entry));
        }
        encoded.sort_unstable_by(|a, b| a.0[..a.1].cmp(&b.0[..b.1]));
        if let Some(w) = encoded
            .windows(2)
            .find(|w| w[0].0[..w[0].1] == w[1].0[..w[1].1])
        {
            return Err(DynError::Invalid {
                path: w[1].3.clone(),
                message: "map key given twice".to_owned(),
            });
        }
        out.extend_from_slice(&count(entries.len(), path)?.to_le_bytes());
        for (bytes, _, omitted, _) in encoded {
            out.extend_from_slice(&bytes);
            self.omitted.extend(omitted);
        }
        Ok(())
    }

    /// Write one leaf at `path` in its wire form.
    fn leaf(&mut self, out: &mut Vec<u8>, value: Value<'_>, path: &str) -> Result<(), DynError> {
        match value {
            Value::None | Value::Enum(_) => unreachable!("options and enums are written by node"),
            Value::Bool(v) => out.push(u8::from(v)),
            Value::U32(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::I32(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::U64(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::F32(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::F64(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::String(v) => {
                out.extend_from_slice(&count(v.len(), path)?.to_le_bytes());
                out.extend_from_slice(v.as_bytes());
            }
            Value::Entity(v) => {
                let next = self.entities.len() as u64 + 1;
                let number = *self.numbers.entry(v).or_insert_with(|| {
                    self.entities.push(v);
                    next
                });
                out.extend_from_slice(&number.to_le_bytes());
            }
            Value::Vec3(v) => v
                .iter()
                .for_each(|c| out.extend_from_slice(&c.to_le_bytes())),
            Value::DVec3(v) => v
                .iter()
                .for_each(|c| out.extend_from_slice(&c.to_le_bytes())),
            Value::Quat(v) => v
                .iter()
                .for_each(|c| out.extend_from_slice(&c.to_le_bytes())),
        }
        Ok(())
    }
}

/// A container length as its wire prefix.
fn count(len: usize, path: &str) -> Result<u32, DynError> {
    u32::try_from(len).map_err(|_| DynError::Invalid {
        path: path.to_owned(),
        message: "value exceeds wire length".to_owned(),
    })
}

/// The value `members` gives each of `len` schema members, by position, where `position` finds
/// a member by name. Refuses a name `position` does not find and a member given twice; errors
/// name `path`, the struct or variant, or the repeated member. Costs one lookup per given member.
pub(crate) fn given<'v>(
    len: usize,
    members: &'v [(String, DynValue)],
    position: impl Fn(&str) -> Option<usize>,
    path: &Trail<'_>,
) -> Result<Vec<Option<&'v DynValue>>, DynError> {
    let mut given = vec![None; len];
    for (name, value) in members {
        let slot = position(name).ok_or_else(|| DynError::UnknownMember {
            path: path.text(),
            name: name.clone(),
        })?;
        if given[slot].replace(value).is_some() {
            return Err(DynError::Invalid {
                path: Trail::Name(path, name).text(),
                message: "member given twice".to_owned(),
            });
        }
    }
    Ok(given)
}

/// The path key of a map entry, when the key's kind can appear in a path.
fn map_key(key: &DynValue, kind: &Kind) -> Option<MapKey> {
    MapKey::of(key.as_leaf(kind, "").ok()?)
}

/// The value of the member named `name`.
fn member<'v>(members: &'v mut [(String, DynValue)], name: &str) -> Option<&'v mut DynValue> {
    members
        .iter_mut()
        .find(|(member, _)| member == name)
        .map(|(_, value)| value)
}

/// Walks wire bytes by a schema into a [`DynValue`].
struct Reader<'a> {
    /// Unread bytes.
    bytes: &'a [u8],
    /// The schema of the bytes.
    schema: &'a Schema,
    /// Entities by the wire number [`read`] gave them.
    entities: &'a FxHashMap<u64, Entity>,
}

impl Reader<'_> {
    /// Read the value at schema `node`.
    fn read(&mut self, node: usize, depth: usize) -> crate::Result<DynValue> {
        if depth > MAX_DEPTH {
            return Err(error("value nesting limit"));
        }
        let schema = self.schema;
        Ok(match &schema.nodes[node] {
            Kind::Bool => match self.take::<1>()? {
                [0] => DynValue::Bool(false),
                [1] => DynValue::Bool(true),
                _ => return Err(error("invalid boolean")),
            },
            Kind::U32 => DynValue::U32(u32::from_le_bytes(self.take()?)),
            Kind::I32 => DynValue::I32(i32::from_le_bytes(self.take()?)),
            Kind::U64 => DynValue::U64(u64::from_le_bytes(self.take()?)),
            Kind::F32 => DynValue::F32(f32::from_le_bytes(self.take()?)),
            Kind::F64 => DynValue::F64(f64::from_le_bytes(self.take()?)),
            Kind::String => {
                let len = self.count()?;
                let text = self
                    .bytes
                    .split_off(..len)
                    .ok_or_else(|| error("truncated value"))?;
                let text = std::str::from_utf8(text).map_err(|_| error("invalid UTF-8"))?;
                DynValue::String(text.to_owned())
            }
            Kind::Entity => {
                let raw = u64::from_le_bytes(self.take()?);
                let entity = self.entities.get(&raw);
                DynValue::Entity(*entity.ok_or_else(|| error("unresolved entity reference"))?)
            }
            Kind::Vec3 => DynValue::Vec3(self.floats()?),
            Kind::DVec3 => {
                let bytes: [u8; 24] = self.take()?;
                DynValue::DVec3(std::array::from_fn(|i| {
                    f64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap())
                }))
            }
            Kind::Quat => DynValue::Quat(self.floats()?),
            Kind::Option(child) => match self.take::<1>()? {
                [0] => DynValue::None,
                [1] => self.read(*child, depth + 1)?,
                _ => return Err(error("invalid option tag")),
            },
            Kind::Struct(fields) => DynValue::Struct(self.members(fields, depth)?),
            Kind::Enum(variants) => {
                let variant = variants
                    .get(self.count()?)
                    .ok_or_else(|| error("unknown variant"))?;
                DynValue::Enum(variant.name.clone(), self.members(&variant.fields, depth)?)
            }
            Kind::Array(child, len) => DynValue::List(self.elements(*child, *len, depth)?),
            Kind::List(child) => {
                let len = self.count()?;
                DynValue::List(self.elements(*child, len, depth)?)
            }
            Kind::Map(key, value) => {
                let len = self.count()?;
                let mut entries = Vec::with_capacity(len.min(self.bytes.len()));
                for _ in 0..len {
                    let key = self.read(*key, depth + 1)?;
                    entries.push((key, self.read(*value, depth + 1)?));
                }
                DynValue::Map(entries)
            }
        })
    }

    /// Read each member by name.
    fn members(
        &mut self,
        fields: &[super::Field],
        depth: usize,
    ) -> crate::Result<Vec<(String, DynValue)>> {
        fields
            .iter()
            .map(|f| Ok((f.name.clone(), self.read(f.node, depth + 1)?)))
            .collect()
    }

    /// Read `len` sequence elements, each with its zero marker when its encoding is empty.
    fn elements(&mut self, child: usize, len: usize, depth: usize) -> crate::Result<Vec<DynValue>> {
        let mut items = Vec::with_capacity(len.min(self.bytes.len()));
        for _ in 0..len {
            let before = self.bytes.len();
            items.push(self.read(child, depth + 1)?);
            if self.bytes.len() == before && self.take::<1>()? != [0] {
                return Err(error("invalid empty element"));
            }
        }
        Ok(items)
    }

    /// Read `N` bytes.
    fn take<const N: usize>(&mut self) -> crate::Result<[u8; N]> {
        let bytes = self
            .bytes
            .split_off(..N)
            .ok_or_else(|| error("truncated value"))?;
        Ok(bytes.try_into().unwrap())
    }

    /// Read a 32-bit length or ordinal.
    fn count(&mut self) -> crate::Result<usize> {
        Ok(u32::from_le_bytes(self.take()?) as usize)
    }

    /// Read `N` single-precision components.
    fn floats<const N: usize>(&mut self) -> crate::Result<[f32; N]> {
        let mut values = [0.0; N];
        for value in &mut values {
            *value = f32::from_le_bytes(self.take()?);
        }
        Ok(values)
    }
}
