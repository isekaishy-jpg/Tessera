//! Runtime record declarations and their compiled layouts: fixed little-endian bytes for scalar
//! and enum leaves, out-of-line slots for string and entity leaves.

use super::dynamic::given;
use super::path::Trail;
use super::schema::Names;
use super::{
    DynError, DynValue, Field, FieldPath, Kind, MAX_SCHEMA_NODES, PathStep, Record, RecordMut,
    RecordRef, Result, Schema, SchemaInfo, Value, Variant, error,
};
use serde::{Deserialize, Serialize};
use std::alloc::Layout;
use std::collections::HashSet;

/// Largest runtime record, in bytes.
const MAX_RUNTIME_SIZE: usize = 1 << 24;

/// Deepest runtime record nesting. Each nested record uses three JSON containers in its
/// declaration, so complete declarations stay within the header reader's default nesting bound
/// of 128.
const MAX_RUNTIME_DEPTH: usize = 40;

/// Most string and entity slots one record holds together. Slot leaves take no fixed bytes, so
/// [`MAX_RUNTIME_SIZE`] does not bound them; this matches the bound on schema nodes.
pub const MAX_RUNTIME_SLOTS: usize = MAX_SCHEMA_NODES;

/// Most nodes one record flattens to: each struct, array and leaf, once per element of every
/// array around it. Every walk over a record's values visits its flattened nodes. Each member
/// and element holds a byte or a slot, so nesting alone multiplies the leaves by at most
/// [`MAX_RUNTIME_DEPTH`] + 1; this bound, equal to [`MAX_RUNTIME_SIZE`], keeps a walk as short
/// as one over a record of one-byte leaves.
const MAX_RUNTIME_NODES: usize = 1 << 24;

/// A field in a runtime record. Offsets are relative to the start of its enclosing record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeField {
    /// Stable field name.
    pub name: String,
    /// Byte offset in the containing record. A string or entity leaf takes no bytes, so its
    /// offset only has to lie within the record.
    pub offset: usize,
    /// Logical representation of the field.
    pub kind: RuntimeType,
}

/// A runtime record's value types: fixed scalars, slot leaves, enums, records and arrays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuntimeType {
    /// One byte, zero or one.
    Bool,
    /// Unsigned 32-bit integer.
    U32,
    /// Signed 32-bit integer.
    I32,
    /// Unsigned 64-bit integer.
    U64,
    /// IEEE single precision.
    F32,
    /// IEEE double precision.
    F64,
    /// Three single-precision axes.
    Vec3,
    /// Four single-precision quaternion components.
    Quat,
    /// Named members with explicit byte offsets.
    Struct(Vec<RuntimeField>),
    /// Contiguous elements with naturally aligned stride.
    Array(Box<RuntimeType>, usize),
    /// UTF-8 text in a string slot; no fixed bytes.
    String,
    /// An optional entity in an entity slot; no fixed bytes. Its logical kind is an option of
    /// an entity, two schema nodes.
    Entity,
    /// One of the named, payload-free variants, stored as a little-endian `u32` index.
    Enum(Vec<String>),
}

impl RuntimeType {
    /// Natural size and alignment of a leaf's fixed bytes: a scalar's or an enum index's, and no
    /// bytes for a string or entity. `None` for a struct or array, whose declaration places
    /// its members.
    pub fn leaf_layout(&self) -> Option<(usize, usize)> {
        match self {
            Self::Struct(_) | Self::Array(..) => None,
            Self::String | Self::Entity => Some((0, 1)),
            Self::Enum(_) => Some(Atom::Enum(0).layout()),
            scalar => Some(scalar_atom(scalar).1.layout()),
        }
    }
}

/// The logical kind and fixed representation of a scalar type: any type other than a struct,
/// array, string, entity or enum.
fn scalar_atom(scalar: &RuntimeType) -> (Kind, Atom) {
    match scalar {
        RuntimeType::Bool => (Kind::Bool, Atom::Bool),
        RuntimeType::U32 => (Kind::U32, Atom::U32),
        RuntimeType::I32 => (Kind::I32, Atom::I32),
        RuntimeType::U64 => (Kind::U64, Atom::U64),
        RuntimeType::F32 => (Kind::F32, Atom::F32),
        RuntimeType::F64 => (Kind::F64, Atom::F64),
        RuntimeType::Vec3 => (Kind::Vec3, Atom::Vec3),
        RuntimeType::Quat => (Kind::Quat, Atom::Quat),
        RuntimeType::Struct(_)
        | RuntimeType::Array(..)
        | RuntimeType::String
        | RuntimeType::Entity
        | RuntimeType::Enum(_) => unreachable!("not a scalar runtime type: {scalar:?}"),
    }
}

/// Layout supplied by a script, editor or saved world file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSchema {
    /// Total byte length of the fixed bytes, including any trailing padding.
    pub size: usize,
    /// Required power-of-two alignment.
    pub align: usize,
    /// Root value.
    pub root: RuntimeType,
}

/// A fixed-size leaf: its byte representation and checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Atom {
    /// Checked byte boolean.
    Bool,
    /// Four-byte unsigned integer.
    U32,
    /// Four-byte signed integer.
    I32,
    /// Eight-byte unsigned integer.
    U64,
    /// Single-precision float.
    F32,
    /// Double-precision float.
    F64,
    /// Three axes.
    Vec3,
    /// Four quaternion components.
    Quat,
    /// A variant index below the number of variants.
    Enum(u32),
}

impl Atom {
    /// Width and alignment of one value.
    #[inline]
    pub(crate) fn layout(self) -> (usize, usize) {
        match self {
            Self::Bool => (1, 1),
            Self::U32 | Self::I32 | Self::F32 | Self::Enum(_) => (4, 4),
            Self::U64 | Self::F64 => (8, 8),
            Self::Vec3 => (12, 4),
            Self::Quat => (16, 4),
        }
    }

    /// The kind's name in errors.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::U32 => "u32",
            Self::I32 => "i32",
            Self::U64 => "u64",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::Vec3 => "vec3",
            Self::Quat => "quat",
            Self::Enum(_) => "enum",
        }
    }

    /// Decode checked, initialized bytes without depending on host alignment or float layout.
    /// An enum index needs its layout's variant names, so it reads as `None` here.
    #[inline]
    fn read(self, data: &[u8]) -> Option<Value<'static>> {
        let values = |i: usize| f32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap());
        Some(match self {
            Self::Bool => match data[0] {
                0 => Value::Bool(false),
                1 => Value::Bool(true),
                _ => return None,
            },
            Self::U32 => Value::U32(u32::from_le_bytes(data.try_into().ok()?)),
            Self::I32 => Value::I32(i32::from_le_bytes(data.try_into().ok()?)),
            Self::U64 => Value::U64(u64::from_le_bytes(data.try_into().ok()?)),
            Self::F32 => Value::F32(values(0)),
            Self::F64 => Value::F64(f64::from_le_bytes(data.try_into().ok()?)),
            Self::Vec3 => Value::Vec3(std::array::from_fn(values)),
            Self::Quat => Value::Quat(std::array::from_fn(values)),
            Self::Enum(_) => return None,
        })
    }

    /// Write one compatible scalar. An enum index is written by its layout.
    #[inline]
    fn write(self, out: &mut [u8], value: Value<'_>) -> bool {
        match (self, value) {
            (Self::Bool, Value::Bool(v)) => out[0] = u8::from(v),
            (Self::U32, Value::U32(v)) => out.copy_from_slice(&v.to_le_bytes()),
            (Self::I32, Value::I32(v)) => out.copy_from_slice(&v.to_le_bytes()),
            (Self::U64, Value::U64(v)) => out.copy_from_slice(&v.to_le_bytes()),
            (Self::F32, Value::F32(v)) => out.copy_from_slice(&v.to_le_bytes()),
            (Self::F64, Value::F64(v)) => out.copy_from_slice(&v.to_le_bytes()),
            (Self::Vec3, Value::Vec3(v)) => write_axes(out, &v),
            (Self::Quat, Value::Quat(v)) => write_axes(out, &v),
            _ => return false,
        }
        true
    }
}

/// Write an entire float-vector leaf.
#[inline]
fn write_axes(out: &mut [u8], axes: &[f32]) {
    for (bytes, v) in out.chunks_exact_mut(4).zip(axes) {
        bytes.copy_from_slice(&v.to_le_bytes());
    }
}

/// The kind of a slot leaf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    /// A string slot.
    String,
    /// An entity slot.
    Entity,
}

/// A position in a record: a byte offset, a string slot and an entity slot. Relative to its
/// enclosing record in a layout, absolute once located.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Place {
    /// Byte offset.
    pub(crate) bytes: usize,
    /// String slot index.
    pub(crate) strings: usize,
    /// Entity slot index.
    pub(crate) entities: usize,
}

impl Place {
    /// This position moved by `other`.
    pub(crate) fn add(self, other: Self) -> Self {
        Self {
            bytes: self.bytes + other.bytes,
            strings: self.strings + other.strings,
            entities: self.entities + other.entities,
        }
    }

    /// This stride taken `n` times.
    pub(crate) fn times(self, n: usize) -> Self {
        Self {
            bytes: self.bytes * n,
            strings: self.strings * n,
            entities: self.entities * n,
        }
    }
}

/// A single logical value's addressing rule, at the same index as its schema node.
#[derive(Clone, Debug)]
pub(crate) enum RecordNode {
    /// A fixed scalar or enum.
    Fixed(Atom),
    /// A string or entity slot. An entity slot sits at its option node.
    Slot(Slot),
    /// The entity node behind an entity slot's option; never addressed on its own.
    Target,
    /// Positions of members relative to the struct.
    Struct(Vec<Place>),
    /// Element stride in bytes and in each slot kind.
    Array(Place),
}

/// A compiled leaf of a record layout: where it lives and how it reads and writes.
#[derive(Clone, Copy, Debug)]
pub struct RecordLeaf {
    /// Byte offset of a fixed leaf, or slot index of a slot leaf.
    at: usize,
    /// The leaf's representation.
    kind: LeafKind,
    /// The leaf's schema node, which names an enum's variants.
    node: usize,
}

/// The representation of a compiled leaf.
#[derive(Clone, Copy, Debug)]
enum LeafKind {
    /// Fixed bytes.
    Fixed(Atom),
    /// A string slot.
    String,
    /// An entity slot.
    Entity,
}

impl RecordLeaf {
    /// Read the leaf from a record of its layout. `None` for an enum leaf, whose variant name
    /// [`RecordLayout::read_leaf`] reads.
    #[inline]
    pub fn read(self, record: RecordRef<'_>) -> Option<Value<'_>> {
        match self.kind {
            LeafKind::Fixed(atom) => atom.read(record.bytes().get(self.bytes(atom))?),
            LeafKind::String => Some(Value::String(record.strings().get(self.at)?)),
            LeafKind::Entity => Some(
                record
                    .entities()
                    .get(self.at)?
                    .map_or(Value::None, Value::Entity),
            ),
        }
    }

    /// Write a compatible leaf: a scalar into fixed bytes, `Value::String` into a string slot,
    /// `Value::Entity` or `Value::None` into an entity slot. An enum leaf is written by
    /// [`RecordLayout::write_leaf`].
    #[inline]
    pub fn write(self, record: &mut RecordMut<'_>, value: Value<'_>) -> bool {
        match (self.kind, value) {
            (LeafKind::Fixed(atom), value) => {
                let range = self.bytes(atom);
                record
                    .bytes()
                    .get_mut(range)
                    .is_some_and(|out| atom.write(out, value))
            }
            (LeafKind::String, Value::String(text)) => record
                .strings()
                .get_mut(self.at)
                .map(|slot| *slot = text.into())
                .is_some(),
            (LeafKind::Entity, Value::Entity(e)) => self.set_entity(record, Some(e)),
            (LeafKind::Entity, Value::None) => self.set_entity(record, None),
            _ => false,
        }
    }

    /// Byte range of a fixed leaf.
    #[inline]
    fn bytes(self, atom: Atom) -> std::ops::Range<usize> {
        self.at..self.at + atom.layout().0
    }

    /// Store `target` in an entity slot.
    fn set_entity(self, record: &mut RecordMut<'_>, target: Option<crate::Entity>) -> bool {
        record
            .entities()
            .get_mut(self.at)
            .map(|slot| *slot = target)
            .is_some()
    }
}

/// An `Invalid` error at `path`.
fn invalid(path: &Trail<'_>, message: &str) -> DynError {
    DynError::Invalid {
        path: path.text(),
        message: message.to_owned(),
    }
}

/// A `WrongType` error at `path`.
fn wrong(path: &Trail<'_>, expected: &'static str) -> DynError {
    DynError::WrongType {
        path: path.text(),
        expected,
    }
}

/// A declaration compiled once: its logical schema, its byte and slot addressing and its slot
/// counts.
#[derive(Clone, Debug)]
pub struct RecordLayout {
    /// Input declaration retained for stable files and compatibility checks.
    spec: RuntimeSchema,
    /// Logical graph used by the common path parser.
    schema: Schema,
    /// Addressing keyed by the same node indices as the logical graph.
    nodes: Vec<RecordNode>,
    /// Member and variant positions by name.
    names: Names,
    /// String slots of one record.
    string_slots: usize,
    /// Entity slots of one record.
    entity_slots: usize,
}

impl RecordLayout {
    /// Compile a declaration and reject overlapping, misaligned or out-of-bounds fields, invalid
    /// enums, a struct member or array element that holds no byte and no slot (an empty struct,
    /// an array of no elements, or one built only of these), more than [`MAX_RUNTIME_SLOTS`]
    /// slots and more than 2^24 flattened nodes (each struct, array and leaf once per element of
    /// every array around it). The root alone may hold nothing.
    pub fn new(spec: RuntimeSchema) -> Result<Self> {
        let mut schema = Schema { nodes: Vec::new() };
        let mut nodes = Vec::new();
        let compiled = compile(&spec.root, &mut schema, &mut nodes, 0)?;
        let layout = Layout::from_size_align(spec.size, spec.align)
            .map_err(|_| error("invalid runtime layout"))?;
        if layout.size() > MAX_RUNTIME_SIZE
            || compiled.layout.size() > layout.size()
            || compiled.layout.align() > layout.align()
        {
            return Err(error("runtime root exceeds its declared layout"));
        }
        schema.validate()?;
        Ok(Self {
            spec,
            names: Names::new(&schema),
            schema,
            nodes,
            string_slots: compiled.slots.strings,
            entity_slots: compiled.slots.entities,
        })
    }

    /// The declaration this layout was compiled from.
    pub fn spec(&self) -> &RuntimeSchema {
        &self.spec
    }

    /// The logical schema of the declaration, for field paths and schema checks.
    ///
    /// Nodes are numbered in preorder of the declaration: the root is node 0, then each member's
    /// subtree in declaration order; an array's element node directly follows the array, and an
    /// entity leaf's entity node directly follows its option node. A runtime `SchemaInfo` uses
    /// this numbering.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// String slots of one record.
    pub fn string_slots(&self) -> usize {
        self.string_slots
    }

    /// Entity slots of one record.
    pub fn entity_slots(&self) -> usize {
        self.entity_slots
    }

    /// The record of zero bytes, empty strings and no entities: `false`, `0`, `0.0` and every
    /// enum's first variant.
    pub fn zeroed(&self) -> Record {
        Record::new(
            vec![0; self.spec.size],
            vec![Box::<str>::default(); self.string_slots],
            vec![None; self.entity_slots],
        )
    }

    /// The zeroed record with every declared default of `defaults` written: the value a record
    /// member takes when it is absent. Refuses a default that does not fit its member, and an
    /// entity member's default other than none, since an entity belongs to one world.
    pub fn template(&self, defaults: &SchemaInfo) -> std::result::Result<Record, DynError> {
        let mut record = self.zeroed();
        let mut target = record.view_mut();
        let write = Fill {
            layout: self,
            defaults,
        };
        let root = Trail::Root("");
        write.node(0, Place::default(), &mut target, None, false, &root)?;
        Ok(record)
    }

    /// Check a record against this layout: its byte length and slot counts, and every `bool`
    /// and enum index of its fixed bytes.
    pub fn check(&self, record: RecordRef<'_>) -> Result<()> {
        if record.bytes().len() != self.spec.size {
            return Err(error("invalid runtime payload size"));
        }
        if record.strings().len() != self.string_slots
            || record.entities().len() != self.entity_slots
        {
            return Err(error("invalid runtime slot count"));
        }
        self.visit_node(0, 0, record.bytes(), &mut None)
    }

    /// Check `bytes` as [`RecordLayout::check`] does and copy every fixed leaf into `out`, which
    /// has the same length, leaving padding zero.
    pub fn canonical(&self, bytes: &[u8], out: &mut [u8]) -> Result<()> {
        if bytes.len() != self.spec.size || out.len() != self.spec.size {
            return Err(error("invalid runtime payload size"));
        }
        out.fill(0);
        self.visit_node(0, 0, bytes, &mut Some(out))
    }

    /// Compile the leaf `steps` select, without caching a pointer to a movable row. `None` for a
    /// path that ends at a struct or array.
    pub fn leaf(&self, steps: &[PathStep]) -> Option<RecordLeaf> {
        let (node, at) = self.locate(steps)?;
        let (at, kind) = match self.nodes[node] {
            RecordNode::Fixed(atom) => (at.bytes, LeafKind::Fixed(atom)),
            RecordNode::Slot(Slot::String) => (at.strings, LeafKind::String),
            RecordNode::Slot(Slot::Entity) => (at.entities, LeafKind::Entity),
            _ => return None,
        };
        Some(RecordLeaf { at, kind, node })
    }

    /// Read a leaf of this layout, an enum leaf's variant name included.
    #[inline]
    pub fn read_leaf<'a>(&'a self, leaf: RecordLeaf, record: RecordRef<'a>) -> Option<Value<'a>> {
        match leaf.kind {
            LeafKind::Fixed(Atom::Enum(_)) => {
                let bytes = record.bytes().get(leaf.at..leaf.at + 4)?;
                let index = u32::from_le_bytes(bytes.try_into().ok()?);
                Some(Value::Enum(self.variant(leaf.node, index)?))
            }
            _ => leaf.read(record),
        }
    }

    /// Write a leaf of this layout, an enum leaf by variant name included.
    pub fn write_leaf(
        &self,
        leaf: RecordLeaf,
        record: &mut RecordMut<'_>,
        value: Value<'_>,
    ) -> bool {
        match (leaf.kind, value) {
            (LeafKind::Fixed(Atom::Enum(_)), Value::Enum(name)) => {
                let Some(index) = self.variant_index(leaf.node, name) else {
                    return false;
                };
                record
                    .bytes()
                    .get_mut(leaf.at..leaf.at + 4)
                    .map(|out| out.copy_from_slice(&index.to_le_bytes()))
                    .is_some()
            }
            _ => leaf.write(record, value),
        }
    }

    /// Read the value `path` selects in `record`: a leaf, or a struct or array member by member.
    /// `path` is a path over [`RecordLayout::schema`].
    pub fn read_value(
        &self,
        record: RecordRef<'_>,
        path: &FieldPath,
    ) -> std::result::Result<DynValue, DynError> {
        let root = Trail::Root(path.text());
        let (node, at) = self
            .locate(path.steps())
            .ok_or_else(|| invalid(&root, "unreadable runtime field"))?;
        self.read_node(node, at, record, &root)
    }

    /// Write `value` at `path` into `record`. Members `value` leaves out take their declared
    /// default in `defaults`, else zero bytes, an empty string, no entity or the first variant.
    /// `path` is a path over [`RecordLayout::schema`]. A failure may leave `record` partly
    /// written, so write into a copy.
    pub fn write_value(
        &self,
        record: &mut RecordMut<'_>,
        path: &FieldPath,
        value: &DynValue,
        defaults: &SchemaInfo,
    ) -> std::result::Result<(), DynError> {
        let root = Trail::Root(path.text());
        let (node, at) = self
            .locate(path.steps())
            .ok_or_else(|| invalid(&root, "unwritable runtime field"))?;
        let write = Fill {
            layout: self,
            defaults,
        };
        write.node(node, at, record, Some(value), false, &root)
    }

    /// The node `steps` select and its position in a record.
    pub(crate) fn locate(&self, steps: &[PathStep]) -> Option<(usize, Place)> {
        let mut node = 0;
        let mut at = Place::default();
        for step in steps {
            match (&self.nodes[node], &self.schema.nodes[node], step) {
                (RecordNode::Struct(places), Kind::Struct(fields), PathStep::Field(i)) => {
                    at = at.add(places[*i]);
                    node = fields[*i].node;
                }
                (RecordNode::Array(stride), Kind::Array(child, n), PathStep::Index(i)) if i < n => {
                    at = at.add(stride.times(*i));
                    node = *child;
                }
                _ => return None,
            }
        }
        Some((node, at))
    }

    /// The addressing rule of `node`.
    pub(crate) fn node(&self, node: usize) -> &RecordNode {
        &self.nodes[node]
    }

    /// The name of variant `index` of the enum at `node`.
    fn variant(&self, node: usize, index: u32) -> Option<&str> {
        let Kind::Enum(variants) = &self.schema.nodes[node] else {
            return None;
        };
        Some(&variants.get(index as usize)?.name)
    }

    /// The index of variant `name` of the enum at `node`.
    pub(crate) fn variant_index(&self, node: usize, name: &str) -> Option<u32> {
        let Kind::Enum(_) = &self.schema.nodes[node] else {
            return None;
        };
        self.names.variant(node, name).map(|i| i as u32)
    }

    /// The position of member `name` of the struct at `node`.
    pub(crate) fn member(&self, node: usize, name: &str) -> Option<usize> {
        self.names.member(node, name)
    }

    /// Read the value of `node` at `at`.
    fn read_node(
        &self,
        node: usize,
        at: Place,
        record: RecordRef<'_>,
        path: &Trail<'_>,
    ) -> std::result::Result<DynValue, DynError> {
        let unreadable = || invalid(path, "unreadable runtime field");
        match (&self.nodes[node], &self.schema.nodes[node]) {
            (RecordNode::Struct(places), Kind::Struct(fields)) => fields
                .iter()
                .zip(places)
                .map(|(f, place)| {
                    let member = Trail::Name(path, &f.name);
                    let value = self.read_node(f.node, at.add(*place), record, &member)?;
                    Ok((f.name.clone(), value))
                })
                .collect::<std::result::Result<_, DynError>>()
                .map(DynValue::Struct),
            (RecordNode::Array(stride), Kind::Array(child, n)) => (0..*n)
                .map(|i| {
                    let element = Trail::Index(path, i);
                    self.read_node(*child, at.add(stride.times(i)), record, &element)
                })
                .collect::<std::result::Result<_, DynError>>()
                .map(DynValue::List),
            (RecordNode::Fixed(Atom::Enum(_)), _) => {
                let bytes = record
                    .bytes()
                    .get(at.bytes..at.bytes + 4)
                    .ok_or_else(unreadable)?;
                let index = u32::from_le_bytes(bytes.try_into().unwrap());
                let name = self.variant(node, index).ok_or_else(unreadable)?;
                Ok(DynValue::Enum(name.to_owned(), Vec::new()))
            }
            (RecordNode::Fixed(atom), _) => record
                .bytes()
                .get(at.bytes..at.bytes + atom.layout().0)
                .and_then(|bytes| atom.read(bytes))
                .map(DynValue::from)
                .ok_or_else(unreadable),
            (RecordNode::Slot(Slot::String), _) => record
                .strings()
                .get(at.strings)
                .map(|text| DynValue::String(text.to_string()))
                .ok_or_else(unreadable),
            (RecordNode::Slot(Slot::Entity), _) => record
                .entities()
                .get(at.entities)
                .map(|e| e.map_or(DynValue::None, DynValue::Entity))
                .ok_or_else(unreadable),
            _ => Err(unreadable()),
        }
    }

    /// Validate each fixed leaf and optionally copy it.
    fn visit_node(
        &self,
        node: usize,
        at: usize,
        data: &[u8],
        out: &mut Option<&mut [u8]>,
    ) -> Result<()> {
        match (&self.nodes[node], &self.schema.nodes[node]) {
            (RecordNode::Fixed(atom), _) => {
                let end = at + atom.layout().0;
                let bytes = &data[at..end];
                match atom {
                    Atom::Bool if bytes[0] > 1 => return Err(error("invalid runtime boolean")),
                    Atom::Enum(count)
                        if u32::from_le_bytes(bytes.try_into().unwrap()) >= *count =>
                    {
                        return Err(error("invalid runtime enum index"));
                    }
                    _ => {}
                }
                if let Some(out) = out {
                    out[at..end].copy_from_slice(bytes);
                }
            }
            (RecordNode::Struct(places), Kind::Struct(fields)) => {
                for (place, f) in places.iter().zip(fields) {
                    self.visit_node(f.node, at + place.bytes, data, out)?;
                }
            }
            (RecordNode::Array(stride), Kind::Array(child, n)) if stride.bytes != 0 => {
                for i in 0..*n {
                    self.visit_node(*child, at + i * stride.bytes, data, out)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// A write of logical values into a record, with the declared defaults of absent members.
struct Fill<'a> {
    /// The record's layout.
    layout: &'a RecordLayout,
    /// Declared defaults in the layout's node numbering.
    defaults: &'a SchemaInfo,
}

impl Fill<'_> {
    /// Write `value` as `node` at `at`, or the node's absent value for `None`. `default` marks a
    /// value taken from a declaration, where an entity must be none.
    fn node(
        &self,
        node: usize,
        at: Place,
        record: &mut RecordMut<'_>,
        value: Option<&DynValue>,
        default: bool,
        path: &Trail<'_>,
    ) -> std::result::Result<(), DynError> {
        let layout = self.layout;
        let unwritable = || invalid(path, "unwritable runtime field");
        match (&layout.nodes[node], &layout.schema.nodes[node], value) {
            (RecordNode::Struct(_), Kind::Struct(_), None) => {
                self.members(node, at, record, &[], default, path)?;
            }
            (RecordNode::Struct(_), Kind::Struct(fields), Some(DynValue::Struct(members))) => {
                let given = given(fields.len(), members, |m| layout.member(node, m), path)?;
                self.members(node, at, record, &given, default, path)?;
            }
            (RecordNode::Array(stride), Kind::Array(child, n), Some(DynValue::List(items))) => {
                if items.len() != *n {
                    return Err(DynError::Length {
                        path: path.text(),
                        expected: *n,
                    });
                }
                for (i, item) in items.iter().enumerate() {
                    let element = Trail::Index(path, i);
                    let place = at.add(stride.times(i));
                    self.node(*child, place, record, Some(item), default, &element)?;
                }
            }
            (RecordNode::Array(stride), Kind::Array(child, n), None) => {
                for i in 0..*n {
                    let element = Trail::Index(path, i);
                    let place = at.add(stride.times(i));
                    self.node(*child, place, record, None, default, &element)?;
                }
            }
            (RecordNode::Struct(_) | RecordNode::Array(_), kind, Some(_)) => {
                return Err(wrong(path, kind.name()));
            }
            (RecordNode::Fixed(Atom::Enum(_)), _, value) => {
                let index = match value {
                    None => 0,
                    Some(DynValue::Enum(name, fields)) if fields.is_empty() => layout
                        .variant_index(node, name)
                        .ok_or_else(|| DynError::UnknownVariant {
                            path: path.text(),
                            name: name.clone(),
                        })?,
                    Some(_) => return Err(wrong(path, "enum")),
                };
                let out = record
                    .bytes()
                    .get_mut(at.bytes..at.bytes + 4)
                    .ok_or_else(unwritable)?;
                out.copy_from_slice(&index.to_le_bytes());
            }
            (RecordNode::Fixed(atom), kind, value) => {
                let range = at.bytes..at.bytes + atom.layout().0;
                let out = record.bytes().get_mut(range).ok_or_else(unwritable)?;
                match value {
                    None => out.fill(0),
                    Some(value) => {
                        let leaf = value.as_leaf(kind, "").map_err(|e| e.at(path.text()))?;
                        if !atom.write(out, leaf) {
                            return Err(unwritable());
                        }
                    }
                }
            }
            (RecordNode::Slot(Slot::String), _, value) => {
                let text = match value {
                    None => Box::default(),
                    Some(DynValue::String(text)) => text.as_str().into(),
                    Some(_) => return Err(wrong(path, "string")),
                };
                *record
                    .strings()
                    .get_mut(at.strings)
                    .ok_or_else(unwritable)? = text;
            }
            (RecordNode::Slot(Slot::Entity), _, value) => {
                let target = match value {
                    None | Some(DynValue::None) => None,
                    Some(DynValue::Entity(_)) if default => {
                        return Err(invalid(path, "an entity member's default must be none"));
                    }
                    Some(DynValue::Entity(e)) => Some(*e),
                    Some(_) => return Err(wrong(path, "entity")),
                };
                *record
                    .entities()
                    .get_mut(at.entities)
                    .ok_or_else(unwritable)? = target;
            }
            _ => return Err(unwritable()),
        }
        Ok(())
    }

    /// Write each member of the struct at `node`: the value `given` holds at its position, else
    /// its declared default, else its absent value; an empty `given` gives no member. `default`
    /// marks `given` as taken from a declaration.
    fn members(
        &self,
        node: usize,
        at: Place,
        record: &mut RecordMut<'_>,
        given: &[Option<&DynValue>],
        default: bool,
        path: &Trail<'_>,
    ) -> std::result::Result<(), DynError> {
        let (RecordNode::Struct(places), Kind::Struct(fields)) =
            (&self.layout.nodes[node], &self.layout.schema.nodes[node])
        else {
            unreachable!("members of a struct node");
        };
        let info = self.defaults.node(node);
        for (i, (f, place)) in fields.iter().zip(places).enumerate() {
            let member = Trail::Name(path, &f.name);
            let (value, default) = match given.get(i).copied().flatten() {
                Some(value) => (Some(value), default),
                None => (info.member(i).default_value.as_ref(), true),
            };
            self.node(f.node, at.add(*place), record, value, default, &member)?;
        }
        Ok(())
    }
}

/// A compiled declaration subtree: its node, its fixed layout and its slot counts.
struct Compiled {
    /// Schema node index.
    node: usize,
    /// Fixed size and alignment.
    layout: Layout,
    /// String and entity slots; `bytes` is unused.
    slots: Place,
    /// Flattened nodes: this node, and each child once per element of the arrays between.
    flat: usize,
}

impl Compiled {
    /// This subtree as a struct member or array element, which must hold a byte or a slot.
    fn holding(self) -> Result<Self> {
        if self.layout.size() == 0 && self.slots.strings + self.slots.entities == 0 {
            return Err(error("runtime member or element holds no byte or slot"));
        }
        Ok(self)
    }
}

/// Emit a finite graph and derive the minimum naturally aligned layout of each child.
fn compile(
    ty: &RuntimeType,
    schema: &mut Schema,
    nodes: &mut Vec<RecordNode>,
    depth: usize,
) -> Result<Compiled> {
    if depth > MAX_RUNTIME_DEPTH || nodes.len() >= MAX_SCHEMA_NODES {
        return Err(error("runtime layout is too complex"));
    }
    let index = nodes.len();
    schema.nodes.push(Kind::Bool);
    nodes.push(RecordNode::Fixed(Atom::Bool));
    let invalid = || error("invalid runtime extent or alignment");
    let slot = |strings, entities| Place {
        bytes: 0,
        strings,
        entities,
    };
    // A struct or array takes its layout from its members; every other type is a leaf.
    let (leaf_size, leaf_align) = ty.leaf_layout().unwrap_or_default();
    let (kind, access, size, align, slots, flat) = match ty {
        RuntimeType::Struct(fields) => {
            let mut used = HashSet::new();
            let mut ranges = Vec::new();
            let mut places = Vec::new();
            let mut members = Vec::new();
            let mut slots = Place::default();
            let mut size = 0;
            let mut align = 1;
            let mut flat = 1usize;
            for f in fields {
                if f.name.is_empty() || !used.insert(&f.name) {
                    return Err(error("invalid runtime member"));
                }
                let child = compile(&f.kind, schema, nodes, depth + 1)?.holding()?;
                let end = f
                    .offset
                    .checked_add(child.layout.size())
                    .ok_or_else(invalid)?;
                if !f.offset.is_multiple_of(child.layout.align()) {
                    return Err(invalid());
                }
                if child.layout.size() != 0 {
                    ranges.push((f.offset, end));
                }
                size = size.max(end);
                align = align.max(child.layout.align());
                members.push(Field {
                    name: f.name.clone(),
                    node: child.node,
                });
                places.push(Place {
                    bytes: f.offset,
                    ..slots
                });
                slots = slot(
                    slots.strings + child.slots.strings,
                    slots.entities + child.slots.entities,
                );
                bounded(slots)?;
                flat = flattened(flat.checked_add(child.flat))?;
            }
            ranges.sort_unstable();
            if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
                return Err(error("overlapping runtime fields"));
            }
            (
                Kind::Struct(members),
                RecordNode::Struct(places),
                size,
                align,
                slots,
                flat,
            )
        }
        RuntimeType::Array(element, n) => {
            let child = compile(element, schema, nodes, depth + 1)?.holding()?;
            let stride = child.layout.pad_to_align().size();
            let size = stride.checked_mul(*n).ok_or_else(invalid)?;
            let count = |per: usize| per.checked_mul(*n).ok_or_else(slot_bound);
            let slots = slot(count(child.slots.strings)?, count(child.slots.entities)?);
            bounded(slots)?;
            let flat = flattened(child.flat.checked_mul(*n).and_then(|v| v.checked_add(1)))?;
            let stride = Place {
                bytes: stride,
                ..child.slots
            };
            (
                Kind::Array(child.node, *n),
                RecordNode::Array(stride),
                size,
                child.layout.align(),
                slots,
                flat,
            )
        }
        RuntimeType::String => (
            Kind::String,
            RecordNode::Slot(Slot::String),
            leaf_size,
            leaf_align,
            slot(1, 0),
            1,
        ),
        RuntimeType::Entity => {
            if nodes.len() >= MAX_SCHEMA_NODES {
                return Err(error("runtime layout is too complex"));
            }
            schema.nodes.push(Kind::Entity);
            nodes.push(RecordNode::Target);
            (
                Kind::Option(index + 1),
                RecordNode::Slot(Slot::Entity),
                leaf_size,
                leaf_align,
                slot(0, 1),
                1,
            )
        }
        RuntimeType::Enum(names) => {
            let mut seen = HashSet::new();
            if names.is_empty() || !names.iter().all(|n| !n.is_empty() && seen.insert(n)) {
                return Err(error("invalid runtime enum"));
            }
            let count = u32::try_from(names.len()).map_err(|_| error("invalid runtime enum"))?;
            let variants = names
                .iter()
                .map(|name| Variant {
                    name: name.clone(),
                    fields: Vec::new(),
                })
                .collect();
            (
                Kind::Enum(variants),
                RecordNode::Fixed(Atom::Enum(count)),
                leaf_size,
                leaf_align,
                Place::default(),
                1,
            )
        }
        scalar => {
            let (kind, atom) = scalar_atom(scalar);
            let fixed = RecordNode::Fixed(atom);
            (kind, fixed, leaf_size, leaf_align, Place::default(), 1)
        }
    };
    let layout = Layout::from_size_align(size, align).map_err(|_| invalid())?;
    schema.nodes[index] = kind;
    nodes[index] = access;
    Ok(Compiled {
        node: index,
        layout,
        slots,
        flat,
    })
}

/// A flattened node count within [`MAX_RUNTIME_NODES`]; `None` is an overflowed count.
fn flattened(count: Option<usize>) -> Result<usize> {
    count.filter(|&n| n <= MAX_RUNTIME_NODES).ok_or_else(|| {
        error(format!(
            "runtime record flattens to more than {MAX_RUNTIME_NODES} nodes"
        ))
    })
}

/// The error of a record with too many slots.
fn slot_bound() -> crate::ReflectError {
    error(format!(
        "runtime record exceeds {MAX_RUNTIME_SLOTS} string and entity slots"
    ))
}

/// Refuse more than [`MAX_RUNTIME_SLOTS`] slots.
fn bounded(slots: Place) -> Result<()> {
    if slots.strings + slots.entities > MAX_RUNTIME_SLOTS {
        return Err(slot_bound());
    }
    Ok(())
}
