//! Portable little-endian byte layouts for runtime-declared components.

use super::dynamic::check_members;
use super::{
    DynError, DynValue, Field, FieldPath, Kind, MAX_SCHEMA_NODES, PathStep, Result, Schema, Value,
    error,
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

/// A field in a runtime record. Offsets are relative to the start of its enclosing record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeField {
    /// Stable field name.
    pub name: String,
    /// Byte offset in the containing record.
    pub offset: usize,
    /// Logical representation of the field.
    pub kind: RuntimeType,
}

/// Values with a fixed byte representation and no native pointer or destructor.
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
}

/// Layout supplied by a script, editor or saved world file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSchema {
    /// Total byte length, including any trailing padding.
    pub size: usize,
    /// Required power-of-two alignment.
    pub align: usize,
    /// Root value.
    pub root: RuntimeType,
}

/// Location and extent of one compiled scalar field.
#[derive(Clone, Copy, Debug)]
pub struct ByteField {
    /// First byte within the whole component.
    offset: usize,
    /// Scalar logical type.
    kind: Atom,
}

/// Fixed-size leaf operations shared by field handles and persistence validation.
#[derive(Clone, Copy, Debug)]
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
}

impl Atom {
    /// Width and alignment of one value.
    #[inline]
    fn layout(self) -> (usize, usize) {
        match self {
            Self::Bool => (1, 1),
            Self::U32 | Self::I32 | Self::F32 => (4, 4),
            Self::U64 | Self::F64 => (8, 8),
            Self::Vec3 => (12, 4),
            Self::Quat => (16, 4),
        }
    }

    /// Decode checked, initialized bytes without depending on host alignment or float layout.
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
        })
    }
}

impl ByteField {
    /// Inspect one compiled leaf against the current row length.
    #[inline]
    pub fn read(self, data: &[u8]) -> Option<Value<'static>> {
        self.kind
            .read(data.get(self.offset..self.offset + self.kind.layout().0)?)
    }

    /// Update exactly one compatible field.
    #[inline]
    pub fn write(self, data: &mut [u8], value: Value<'_>) -> bool {
        let Some(out) = data.get_mut(self.offset..self.offset + self.kind.layout().0) else {
            return false;
        };
        match (self.kind, value) {
            (Atom::Bool, Value::Bool(v)) => out[0] = u8::from(v),
            (Atom::U32, Value::U32(v)) => out.copy_from_slice(&v.to_le_bytes()),
            (Atom::I32, Value::I32(v)) => out.copy_from_slice(&v.to_le_bytes()),
            (Atom::U64, Value::U64(v)) => out.copy_from_slice(&v.to_le_bytes()),
            (Atom::F32, Value::F32(v)) => out.copy_from_slice(&v.to_le_bytes()),
            (Atom::F64, Value::F64(v)) => out.copy_from_slice(&v.to_le_bytes()),
            (Atom::Vec3, Value::Vec3(v)) => write_axes(out, &v),
            (Atom::Quat, Value::Quat(v)) => write_axes(out, &v),
            _ => return false,
        }
        true
    }

    /// Set the field's bytes to zero, the representation of `false`, `0` and `0.0`.
    #[inline]
    fn clear(self, data: &mut [u8]) -> bool {
        data.get_mut(self.offset..self.offset + self.kind.layout().0)
            .map(|out| out.fill(0))
            .is_some()
    }
}

/// An `Invalid` error at `path`.
fn invalid(path: &FieldPath, message: &str) -> DynError {
    DynError::Invalid {
        path: path.text().to_owned(),
        message: message.to_owned(),
    }
}

/// Write an entire float-vector leaf.
#[inline]
fn write_axes(out: &mut [u8], axes: &[f32]) {
    for (bytes, v) in out.chunks_exact_mut(4).zip(axes) {
        bytes.copy_from_slice(&v.to_le_bytes());
    }
}

/// Precomputed description with bounded recursion and member offsets checked once.
#[derive(Clone, Debug)]
pub struct ByteLayout {
    /// Input declaration retained for stable files and compatibility checks.
    spec: RuntimeSchema,
    /// Logical graph used by the common path parser.
    schema: Schema,
    /// Offset information keyed by the same node indices as the logical graph.
    nodes: Vec<ByteNode>,
}

/// A single logical value's in-memory addressing rule.
#[derive(Clone, Debug)]
enum ByteNode {
    /// Fixed scalar.
    Leaf(Atom),
    /// Relative offsets of members.
    Record(Vec<usize>),
    /// Element stride.
    Array(usize),
}

impl RuntimeType {
    /// Map a runtime scalar to both its public schema and its access operation.
    fn scalar(&self) -> Option<(Kind, Atom)> {
        Some(match self {
            Self::Bool => (Kind::Bool, Atom::Bool),
            Self::U32 => (Kind::U32, Atom::U32),
            Self::I32 => (Kind::I32, Atom::I32),
            Self::U64 => (Kind::U64, Atom::U64),
            Self::F32 => (Kind::F32, Atom::F32),
            Self::F64 => (Kind::F64, Atom::F64),
            Self::Vec3 => (Kind::Vec3, Atom::Vec3),
            Self::Quat => (Kind::Quat, Atom::Quat),
            _ => return None,
        })
    }
}

impl ByteLayout {
    /// Compile layout and reject overlapping, misaligned or out-of-bounds fields.
    pub fn new(spec: RuntimeSchema) -> Result<Self> {
        let mut schema = Schema { nodes: Vec::new() };
        let mut nodes = Vec::new();
        let (_, root) = compile(&spec.root, &mut schema, &mut nodes, 0)?;
        let layout = Layout::from_size_align(spec.size, spec.align)
            .map_err(|_| error("invalid runtime layout"))?;
        if layout.size() > MAX_RUNTIME_SIZE
            || root.size() > layout.size()
            || root.align() > layout.align()
        {
            return Err(error("runtime root exceeds its declared layout"));
        }
        schema.validate()?;
        Ok(Self {
            spec,
            schema,
            nodes,
        })
    }

    /// The declaration this layout was compiled from.
    pub fn spec(&self) -> &RuntimeSchema {
        &self.spec
    }

    /// The logical schema of the declaration, for field paths and schema checks.
    ///
    /// Nodes are numbered in preorder of the declaration: the root is node 0, then each member's
    /// subtree in declaration order; an array's element node directly follows the array. A
    /// runtime `SchemaInfo` uses this numbering.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// Compile a byte projection without caching a pointer to a movable row.
    pub fn field(&self, steps: &[PathStep]) -> Option<ByteField> {
        let mut node = 0;
        let mut offset = 0;
        for step in steps {
            match (&self.nodes[node], &self.schema.nodes[node], step) {
                (ByteNode::Record(offsets), Kind::Struct(fields), PathStep::Field(i)) => {
                    offset += offsets[*i];
                    node = fields[*i].node;
                }
                (ByteNode::Array(stride), Kind::Array(child, n), PathStep::Index(i)) if i < n => {
                    offset += i * stride;
                    node = *child;
                }
                _ => return None,
            }
        }
        let ByteNode::Leaf(kind) = self.nodes[node] else {
            return None;
        };
        Some(ByteField { offset, kind })
    }

    /// Read the value `path` selects in a record's `data`: a leaf through its byte field, a
    /// struct or array member by member. `path` is a path over [`ByteLayout::schema`].
    pub fn read_value(
        &self,
        data: &[u8],
        path: &FieldPath,
    ) -> std::result::Result<DynValue, DynError> {
        match path.kind() {
            Kind::Struct(fields) => fields
                .iter()
                .map(|f| {
                    Ok((
                        f.name.clone(),
                        self.read_value(data, &path.field(&f.name)?)?,
                    ))
                })
                .collect::<std::result::Result<_, DynError>>()
                .map(DynValue::Struct),
            Kind::Array(_, len) => (0..*len)
                .map(|i| self.read_value(data, &path.index(i)?))
                .collect::<std::result::Result<_, DynError>>()
                .map(DynValue::List),
            _ => self
                .field(path.steps())
                .and_then(|field| field.read(data))
                .map(DynValue::from)
                .ok_or_else(|| invalid(path, "unreadable runtime field")),
        }
    }

    /// Write `value` at `path` into a record's `data`. Members `value` leaves out take zero
    /// bytes: `false`, `0` or `0.0`. `path` is a path over [`ByteLayout::schema`]. A failure may
    /// leave `data` partly written, so write into a copy.
    pub fn write_value(
        &self,
        data: &mut [u8],
        path: &FieldPath,
        value: &DynValue,
    ) -> std::result::Result<(), DynError> {
        self.write_node(data, path, Some(value))
    }

    /// Write `value` at `path`, or zero bytes throughout the selected value for `None`.
    fn write_node(
        &self,
        data: &mut [u8],
        path: &FieldPath,
        value: Option<&DynValue>,
    ) -> std::result::Result<(), DynError> {
        match (path.kind(), value) {
            (Kind::Struct(fields), Some(DynValue::Struct(members))) => {
                check_members(fields, members, path.text())?;
                for f in fields {
                    let member = members.iter().find(|(name, _)| *name == f.name);
                    self.write_node(data, &path.field(&f.name)?, member.map(|(_, v)| v))?;
                }
            }
            (Kind::Struct(fields), None) => {
                for f in fields {
                    self.write_node(data, &path.field(&f.name)?, None)?;
                }
            }
            (Kind::Array(_, len), Some(DynValue::List(items))) => {
                if items.len() != *len {
                    return Err(DynError::Length {
                        path: path.text().to_owned(),
                        expected: *len,
                    });
                }
                for (i, item) in items.iter().enumerate() {
                    self.write_node(data, &path.index(i)?, Some(item))?;
                }
            }
            (Kind::Array(_, len), None) => {
                for i in 0..*len {
                    self.write_node(data, &path.index(i)?, None)?;
                }
            }
            (kind @ (Kind::Struct(_) | Kind::Array(..)), Some(_)) => {
                return Err(DynError::WrongType {
                    path: path.text().to_owned(),
                    expected: kind.name(),
                });
            }
            (kind, value) => {
                let field = self
                    .field(path.steps())
                    .ok_or_else(|| invalid(path, "unwritable runtime field"))?;
                let written = match value {
                    Some(value) => field.write(data, value.as_leaf(kind, path.text())?),
                    None => field.clear(data),
                };
                if !written {
                    return Err(invalid(path, "unwritable runtime field"));
                }
            }
        }
        Ok(())
    }

    /// Validate each logical leaf and optionally copy it, leaving all padding zero.
    #[inline]
    pub fn visit(&self, data: &[u8], mut out: Option<&mut [u8]>) -> Result<()> {
        if data.len() != self.spec.size {
            return Err(error("invalid runtime payload size"));
        }
        self.visit_node(0, 0, data, &mut out)
    }

    /// Walk prevalidated layouts. Zero-width arrays take no work.
    #[inline]
    fn visit_node(
        &self,
        node: usize,
        at: usize,
        data: &[u8],
        out: &mut Option<&mut [u8]>,
    ) -> Result<()> {
        match (&self.nodes[node], &self.schema.nodes[node]) {
            (ByteNode::Leaf(atom), _) => {
                let end = at + atom.layout().0;
                let bytes = &data[at..end];
                if matches!(atom, Atom::Bool) && bytes[0] > 1 {
                    return Err(error("invalid runtime boolean"));
                }
                if let Some(out) = out {
                    out[at..end].copy_from_slice(bytes);
                }
            }
            (ByteNode::Record(offsets), Kind::Struct(fields)) => {
                for (&offset, f) in offsets.iter().zip(fields) {
                    self.visit_node(f.node, at + offset, data, out)?;
                }
            }
            (ByteNode::Array(stride), Kind::Array(child, n)) if *stride != 0 => {
                for i in 0..*n {
                    self.visit_node(*child, at + i * stride, data, out)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Emit a finite graph and derive the minimum naturally aligned layout of each child.
fn compile(
    ty: &RuntimeType,
    schema: &mut Schema,
    nodes: &mut Vec<ByteNode>,
    depth: usize,
) -> Result<(usize, Layout)> {
    if depth > MAX_RUNTIME_DEPTH || nodes.len() >= MAX_SCHEMA_NODES {
        return Err(error("runtime layout is too complex"));
    }
    let index = nodes.len();
    schema.nodes.push(Kind::Bool);
    nodes.push(ByteNode::Leaf(Atom::Bool));
    let invalid = || error("invalid runtime extent or alignment");
    let (kind, access, size, align) = match ty {
        RuntimeType::Struct(fields) => {
            let mut used = HashSet::new();
            let mut ranges = Vec::new();
            let mut offsets = Vec::new();
            let mut members = Vec::new();
            let mut size = 0;
            let mut align = 1;
            for f in fields {
                if f.name.is_empty() || !used.insert(&f.name) {
                    return Err(error("invalid runtime member"));
                }
                let (node, layout) = compile(&f.kind, schema, nodes, depth + 1)?;
                let end = f.offset.checked_add(layout.size()).ok_or_else(invalid)?;
                if !f.offset.is_multiple_of(layout.align()) {
                    return Err(invalid());
                }
                if layout.size() != 0 {
                    ranges.push((f.offset, end));
                }
                size = size.max(end);
                align = align.max(layout.align());
                members.push(Field {
                    name: f.name.clone(),
                    node,
                });
                offsets.push(f.offset);
            }
            ranges.sort_unstable();
            if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
                return Err(error("overlapping runtime fields"));
            }
            (
                Kind::Struct(members),
                ByteNode::Record(offsets),
                size,
                align,
            )
        }
        RuntimeType::Array(element, n) => {
            let (child, layout) = compile(element, schema, nodes, depth + 1)?;
            let stride = layout.pad_to_align().size();
            let size = stride.checked_mul(*n).ok_or_else(invalid)?;
            (
                Kind::Array(child, *n),
                ByteNode::Array(stride),
                size,
                layout.align(),
            )
        }
        _ => {
            let (kind, atom) = ty.scalar().unwrap();
            let (size, align) = atom.layout();
            (kind, ByteNode::Leaf(atom), size, align)
        }
    };
    let layout = Layout::from_size_align(size, align).map_err(|_| invalid())?;
    schema.nodes[index] = kind;
    nodes[index] = access;
    Ok((index, layout))
}
