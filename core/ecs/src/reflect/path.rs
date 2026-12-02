//! Compile field names once. Each lookup still checks current collection bounds and variants.

use super::{ByteField, FieldRead, FieldWrite, Kind, MAX_DEPTH, Result, Schema, Value, error};
use crate::ComponentId;
use std::any::Any;
use std::borrow::Cow;
use std::sync::Arc;

/// A schema-checked step used by generated projections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathStep {
    /// Index into a concrete struct's declared fields.
    Field(usize),
    /// Active enum variant index and one of its payload field indices.
    Variant(usize, usize),
    /// Row in a fixed array or variable-length sequence.
    Index(usize),
    /// A key validated against the map's logical key type.
    Key(MapKey),
}

/// A baked key for lookup in a reflected map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MapKey {
    /// UTF-8 text.
    String(String),
    /// Unsigned 32-bit key.
    U32(u32),
    /// Signed 32-bit key.
    I32(i32),
    /// Unsigned 64-bit key.
    U64(u64),
    /// Boolean key.
    Bool(bool),
    /// Name of a payload-free enum variant.
    Variant(String),
}

impl MapKey {
    /// Parse numeric and named keys once at handle creation.
    fn parse(text: String, kind: &Kind) -> Result<Self> {
        let invalid = || error("incompatible map key");
        Ok(match kind {
            Kind::String => Self::String(text),
            Kind::I32 => Self::I32(text.parse().map_err(|_| invalid())?),
            Kind::U32 => Self::U32(text.parse().map_err(|_| invalid())?),
            Kind::U64 => Self::U64(text.parse().map_err(|_| invalid())?),
            Kind::Bool => Self::Bool(text.parse().map_err(|_| invalid())?),
            Kind::Enum(v) if v.iter().any(|v| v.name == text && v.fields.is_empty()) => {
                Self::Variant(text)
            }
            _ => return Err(invalid()),
        })
    }

    /// Downcast a scalar key for the collection's native lookup without allocating.
    pub(crate) fn native<K: 'static>(&self) -> Option<&K> {
        let key: &dyn Any = match self {
            Self::String(v) => v,
            Self::U32(v) => v,
            Self::I32(v) => v,
            Self::U64(v) => v,
            Self::Bool(v) => v,
            Self::Variant(_) => return None,
        };
        key.downcast_ref()
    }

    /// Logical projection for custom scalar wrappers and named enum keys.
    pub(crate) fn value(&self) -> Value<'_> {
        match self {
            Self::String(v) => Value::String(v),
            Self::U32(v) => Value::U32(*v),
            Self::I32(v) => Value::I32(*v),
            Self::U64(v) => Value::U64(*v),
            Self::Bool(v) => Value::Bool(*v),
            Self::Variant(v) => Value::Enum(v),
        }
    }
}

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
    /// Pins the exact registration used to compile the path.
    pub(crate) schema: Arc<Schema>,
    /// Final logical type selected by the path.
    pub(crate) node: usize,
    /// Checked field and collection steps.
    pub(crate) steps: Vec<PathStep>,
}

impl FieldHandle {
    /// Logical type of the selected field, even when its owner is absent.
    pub fn kind(&self) -> &Kind {
        &self.schema.nodes[self.node]
    }

    /// Component to which this handle belongs.
    pub fn component(&self) -> ComponentId {
        self.component
    }
}

/// Consume one bracketed JSON string, including escaped quotes and bracket characters.
fn quoted(path: &mut &str) -> Result<String> {
    let text = path.strip_prefix('[').ok_or_else(|| error("expected ["))?;
    let mut strings = serde_json::Deserializer::from_str(text).into_iter::<String>();
    let key = strings
        .next()
        .transpose()
        .map_err(|e| error(e.to_string()))?
        .ok_or_else(|| error("missing quoted name"))?;
    *path = text[strings.byte_offset()..]
        .strip_prefix(']')
        .ok_or_else(|| error("missing ]"))?;
    Ok(key)
}

/// Bare names borrow the path. Quoted names also represent literal separators.
fn name<'a>(path: &mut &'a str) -> Result<Cow<'a, str>> {
    if path.starts_with("[\"") {
        return quoted(path).map(Cow::Owned);
    }
    let end = path.find(['.', '[', ']']).unwrap_or(path.len());
    if end == 0 {
        return Err(error("expected a field name"));
    }
    let (head, tail) = path.split_at(end);
    *path = tail;
    Ok(Cow::Borrowed(head))
}

impl Schema {
    /// Validate and resolve a path against the logical schema, including collection steps.
    pub(crate) fn path(&self, mut path: &str) -> Result<(Vec<PathStep>, usize)> {
        let mut node = 0;
        let mut steps = Vec::new();
        while !path.is_empty() {
            if steps.len() == MAX_DEPTH {
                return Err(error("field path is too deep"));
            }
            match &self.nodes[node] {
                Kind::Struct(fields) => {
                    let key = name(&mut path)?;
                    let index = fields
                        .iter()
                        .position(|f| f.name == key)
                        .ok_or_else(|| error(format!("unknown field {key}")))?;
                    node = fields[index].node;
                    steps.push(PathStep::Field(index));
                }
                Kind::Enum(variants) => {
                    let key = name(&mut path)?;
                    let v = variants
                        .iter()
                        .position(|v| v.name == key)
                        .ok_or_else(|| error(format!("unknown variant {key}")))?;
                    if !path.starts_with("[\"") {
                        path = path
                            .strip_prefix('.')
                            .filter(|tail| !tail.starts_with('['))
                            .ok_or_else(|| error("expected enum field"))?;
                    }
                    let key = name(&mut path)?;
                    let f = variants[v]
                        .fields
                        .iter()
                        .position(|f| f.name == key)
                        .ok_or_else(|| error(format!("unknown variant field {key}")))?;
                    node = variants[v].fields[f].node;
                    steps.push(PathStep::Variant(v, f));
                }
                Kind::List(child) | Kind::Array(child, _) => {
                    let rest = path
                        .strip_prefix('[')
                        .ok_or_else(|| error("expected [index]"))?;
                    let (index, tail) = rest.split_once(']').ok_or_else(|| error("missing ]"))?;
                    let index: usize =
                        index.parse().map_err(|_| error("invalid sequence index"))?;
                    if matches!(self.nodes[node], Kind::Array(_, len) if index >= len) {
                        return Err(error("array index out of bounds"));
                    }
                    steps.push(PathStep::Index(index));
                    node = *child;
                    path = tail;
                }
                Kind::Map(key_type, child) => {
                    let key = if path.starts_with("[\"") {
                        quoted(&mut path)?
                    } else {
                        let rest = path
                            .strip_prefix('[')
                            .ok_or_else(|| error("expected map key"))?;
                        let (key, tail) = rest.split_once(']').ok_or_else(|| error("missing ]"))?;
                        path = tail;
                        key.to_owned()
                    };
                    steps.push(PathStep::Key(MapKey::parse(key, &self.nodes[*key_type])?));
                    node = *child;
                }
                _ => return Err(error("a scalar has no children")),
            }
            if !path.is_empty() && !path.starts_with('[') {
                path = path
                    .strip_prefix('.')
                    .filter(|s| !s.is_empty() && !s.starts_with('['))
                    .ok_or_else(|| error("invalid field separator"))?;
            }
        }
        Ok((steps, node))
    }
}
