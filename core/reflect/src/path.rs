//! Compile field names once. Each lookup still checks current collection bounds and variants.

use super::{DynError, Entity, Kind, MAX_DEPTH, Result, Schema, Value, error};
use std::any::Any;
use std::borrow::Cow;
use std::fmt::Write;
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
    /// A local entity handle. No path text parses to it; a path reaches it only by
    /// [`FieldPath::key`].
    Entity(Entity),
}

impl MapKey {
    /// The key a map-key leaf holds; `None` for a leaf of a kind no map key has.
    pub(crate) fn of(leaf: Value<'_>) -> Option<Self> {
        Some(match leaf {
            Value::String(v) => Self::String(v.to_owned()),
            Value::U32(v) => Self::U32(v),
            Value::I32(v) => Self::I32(v),
            Value::U64(v) => Self::U64(v),
            Value::Bool(v) => Self::Bool(v),
            Value::Enum(v) => Self::Variant(v.to_owned()),
            Value::Entity(v) => Self::Entity(v),
            _ => return None,
        })
    }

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
            Self::Entity(v) => v,
            Self::Variant(_) => return None,
        };
        key.downcast_ref()
    }

    /// Logical projection for custom scalar wrappers and named enum keys.
    #[inline]
    pub(crate) fn value(&self) -> Value<'_> {
        match self {
            Self::String(v) => Value::String(v),
            Self::U32(v) => Value::U32(*v),
            Self::I32(v) => Value::I32(*v),
            Self::U64(v) => Value::U64(*v),
            Self::Bool(v) => Value::Bool(*v),
            Self::Variant(v) => Value::Enum(v),
            Self::Entity(v) => Value::Entity(*v),
        }
    }

    /// Whether the key fits a map whose key schema is `kind`.
    pub(crate) fn fits(&self, kind: &Kind) -> bool {
        match (self, kind) {
            (Self::String(_), Kind::String)
            | (Self::U32(_), Kind::U32)
            | (Self::I32(_), Kind::I32)
            | (Self::U64(_), Kind::U64)
            | (Self::Bool(_), Kind::Bool)
            | (Self::Entity(_), Kind::Entity) => true,
            (Self::Variant(name), Kind::Enum(variants)) => variants
                .iter()
                .any(|v| v.name == *name && v.fields.is_empty()),
            _ => false,
        }
    }

    /// Append the key's canonical text: JSON strings for string keys, numbers and booleans bare,
    /// variant names bare unless they would not parse back that way, and an entity as
    /// `entity(index,generation)`, which no path parses.
    pub(crate) fn render(&self, text: &mut String) {
        text.push('[');
        match self {
            Self::String(v) => push_json(text, v),
            Self::U32(v) => _ = write!(text, "{v}"),
            Self::I32(v) => _ = write!(text, "{v}"),
            Self::U64(v) => _ = write!(text, "{v}"),
            Self::Bool(v) => _ = write!(text, "{v}"),
            Self::Variant(v) if v.is_empty() || v.contains(']') || v.starts_with('"') => {
                push_json(text, v);
            }
            Self::Variant(v) => text.push_str(v),
            Self::Entity(v) => _ = write!(text, "entity({},{})", v.index(), v.generation()),
        }
        text.push(']');
    }
}

/// A path checked against one schema, which it pins. Two paths are equal when they pin the same
/// schema allocation and hold the same steps.
#[derive(Clone, Debug)]
pub struct FieldPath {
    /// The schema the path was checked against.
    schema: Arc<Schema>,
    /// Checked field and collection steps.
    steps: Vec<PathStep>,
    /// Final logical type selected by the path.
    node: usize,
    /// Canonical text rendered from the steps.
    text: String,
}

impl PartialEq for FieldPath {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.schema, &other.schema) && self.steps == other.steps
    }
}

impl Eq for FieldPath {}

impl FieldPath {
    /// Check `path` against `schema`. An empty path selects the root: a scalar or an enum's
    /// variant name. Options along the path are passed through without a step.
    pub fn new(schema: Arc<Schema>, path: &str) -> Result<Self> {
        let (steps, node) = schema.path(path)?;
        let text = schema.render(&steps);
        Ok(Self {
            schema,
            steps,
            node,
            text,
        })
    }

    /// Logical type of the selected field, even when its owner is absent.
    #[inline]
    pub fn kind(&self) -> &Kind {
        &self.schema.nodes[self.node]
    }

    /// Logical type behind any options at the selected field: [`FieldPath::kind`] for a
    /// non-option.
    #[inline]
    pub fn inner_kind(&self) -> &Kind {
        &self.schema.nodes[self.schema.inner(self.node)]
    }

    /// The selected schema node.
    #[inline]
    pub fn node(&self) -> usize {
        self.node
    }

    /// The checked steps, in order from the root.
    #[inline]
    pub fn steps(&self) -> &[PathStep] {
        &self.steps
    }

    /// The schema the path was checked against.
    pub fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    /// Canonical text of the path, rendered from its steps: a parsed and a composed path with
    /// the same steps have the same text.
    #[inline]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The struct member `name` of the selected struct.
    pub fn field(&self, name: &str) -> std::result::Result<Self, DynError> {
        let Kind::Struct(fields) = self.inner_kind() else {
            return Err(self.wrong("struct"));
        };
        let Some(index) = fields.iter().position(|f| f.name == name) else {
            return Err(DynError::UnknownMember {
                path: self.text.clone(),
                name: name.to_owned(),
            });
        };
        self.push(PathStep::Field(index), fields[index].node)
    }

    /// Element `index` of the selected list or array. An array index is checked against the
    /// array's length; a list index is checked on each access.
    pub fn index(&self, index: usize) -> std::result::Result<Self, DynError> {
        let child = match self.inner_kind() {
            Kind::List(child) => *child,
            Kind::Array(child, len) if index < *len => *child,
            Kind::Array(..) => {
                let mut path = self.text.clone();
                _ = write!(path, "[{index}]");
                return Err(DynError::OutOfRange { path });
            }
            _ => return Err(self.wrong("list or array")),
        };
        self.push(PathStep::Index(index), child)
    }

    /// The value under `key` in the selected map. The key must fit the map's key type.
    pub fn key(&self, key: MapKey) -> std::result::Result<Self, DynError> {
        let Kind::Map(key_type, child) = self.inner_kind() else {
            return Err(self.wrong("map"));
        };
        let key_kind = &self.schema.nodes[*key_type];
        if !key.fits(key_kind) {
            return Err(match (&key, key_kind) {
                (MapKey::Variant(name), Kind::Enum(variants))
                    if variants.iter().any(|v| v.name == *name) =>
                {
                    DynError::Invalid {
                        path: self.text.clone(),
                        message: format!("variant {name} has a payload and cannot key a map"),
                    }
                }
                (MapKey::Variant(name), Kind::Enum(_)) => DynError::UnknownVariant {
                    path: self.text.clone(),
                    name: name.clone(),
                },
                _ => DynError::WrongType {
                    path: self.text.clone(),
                    expected: key_kind.name(),
                },
            });
        }
        let child = *child;
        self.push(PathStep::Key(key), child)
    }

    /// Payload field `field` of variant `variant` of the selected enum.
    pub fn variant_field(&self, variant: &str, field: &str) -> std::result::Result<Self, DynError> {
        let Kind::Enum(variants) = self.inner_kind() else {
            return Err(self.wrong("enum"));
        };
        let Some(v) = variants.iter().position(|v| v.name == variant) else {
            return Err(DynError::UnknownVariant {
                path: self.text.clone(),
                name: variant.to_owned(),
            });
        };
        let Some(f) = variants[v].fields.iter().position(|f| f.name == field) else {
            let mut path = self.text.clone();
            push_name(&mut path, variant);
            return Err(DynError::UnknownMember {
                path,
                name: field.to_owned(),
            });
        };
        self.push(PathStep::Variant(v, f), variants[v].fields[f].node)
    }

    /// The selected node is not of the kind a composition step needs.
    fn wrong(&self, expected: &'static str) -> DynError {
        DynError::WrongType {
            path: self.text.clone(),
            expected,
        }
    }

    /// This path extended by one checked step that selects `node`.
    fn push(&self, step: PathStep, node: usize) -> std::result::Result<Self, DynError> {
        if self.steps.len() == MAX_DEPTH {
            return Err(DynError::Invalid {
                path: self.text.clone(),
                message: "field path is too deep".to_owned(),
            });
        }
        let mut steps = self.steps.clone();
        steps.push(step);
        let text = self.schema.render(&steps);
        Ok(Self {
            schema: Arc::clone(&self.schema),
            steps,
            node,
            text,
        })
    }
}

/// A path built one step at a time on the stack of a walk and rendered only when an error names
/// it, so a walk over a value builds no text per member or element.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Trail<'a> {
    /// The canonical text the walk starts at.
    Root(&'a str),
    /// A member of the parent, by name.
    Name(&'a Trail<'a>, &'a str),
    /// An element of the parent, by index.
    Index(&'a Trail<'a>, usize),
}

impl Trail<'_> {
    /// The canonical text of the path.
    pub(crate) fn text(&self) -> String {
        let mut text = String::new();
        self.push(&mut text);
        text
    }

    /// Append the canonical text of the path.
    fn push(&self, text: &mut String) {
        match *self {
            Self::Root(root) => text.push_str(root),
            Self::Name(parent, name) => {
                parent.push(text);
                push_name(text, name);
            }
            Self::Index(parent, i) => {
                parent.push(text);
                _ = write!(text, "[{i}]");
            }
        }
    }
}

/// Append `name` as a path segment: bare, after a `.` unless it is the first segment, or as a
/// bracketed JSON string when it is empty or holds `.`, `[` or `]`.
pub(crate) fn push_name(text: &mut String, name: &str) {
    if name.is_empty() || name.contains(['.', '[', ']']) {
        text.push('[');
        push_json(text, name);
        text.push(']');
    } else {
        if !text.is_empty() {
            text.push('.');
        }
        text.push_str(name);
    }
}

/// Append `value` as a JSON string.
fn push_json(text: &mut String, value: &str) {
    // A string always serializes.
    text.push_str(&serde_json::to_string(value).unwrap_or_default());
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
    /// Canonical text of checked `steps` from the root.
    pub(crate) fn render(&self, steps: &[PathStep]) -> String {
        let mut text = String::new();
        let mut node = 0;
        for step in steps {
            node = self.inner(node);
            match (step, &self.nodes[node]) {
                (PathStep::Field(i), Kind::Struct(fields)) => {
                    push_name(&mut text, &fields[*i].name);
                    node = fields[*i].node;
                }
                (PathStep::Variant(v, f), Kind::Enum(variants)) => {
                    let variant = &variants[*v];
                    push_name(&mut text, &variant.name);
                    push_name(&mut text, &variant.fields[*f].name);
                    node = variant.fields[*f].node;
                }
                (PathStep::Index(i), Kind::List(child) | Kind::Array(child, _)) => {
                    _ = write!(text, "[{i}]");
                    node = *child;
                }
                (PathStep::Key(key), Kind::Map(_, child)) => {
                    key.render(&mut text);
                    node = *child;
                }
                // Steps are checked against this schema before they are rendered.
                _ => unreachable!("path step does not fit its schema"),
            }
        }
        text
    }

    /// Validate and resolve a path against the logical schema, including collection steps.
    /// Options are passed through without a step.
    fn path(&self, mut path: &str) -> Result<(Vec<PathStep>, usize)> {
        let mut node = 0;
        let mut steps = Vec::new();
        while !path.is_empty() {
            if steps.len() == MAX_DEPTH {
                return Err(error("field path is too deep"));
            }
            node = self.inner(node);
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
