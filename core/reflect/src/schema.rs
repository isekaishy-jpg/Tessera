//! Finite schema graphs shared by inspector paths and wire plans.

use super::remap::References;
use super::{MAX_DEPTH, MAX_SCHEMA_NODES, NodeInfo, Reflect, Result, SchemaInfo, error};
use serde::{Deserialize, Serialize};
use std::any::{TypeId, type_name};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// Most members of one struct or variant, and most variants of one enum.
const MAX_MEMBERS: usize = 4096;

/// Longest fixed-size array.
const MAX_ARRAY_LEN: usize = 1 << 20;

/// One named member and its child schema node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    /// Stable member name.
    pub name: String,
    /// Index in the schema's node directory.
    pub node: usize,
}

/// A named variant with zero or more named or ordinal fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variant {
    /// Stable variant name.
    pub name: String,
    /// Payload members in wire order.
    pub fields: Vec<Field>,
}

/// Logical data representation independent of native size or padding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// Boolean with a validated byte value.
    Bool,
    /// Little-endian unsigned integer.
    U32,
    /// Little-endian signed integer.
    I32,
    /// Little-endian wide unsigned integer.
    U64,
    /// IEEE single precision.
    F32,
    /// IEEE double precision.
    F64,
    /// Length-prefixed UTF-8.
    String,
    /// An entity encoded as its stable identity.
    Entity,
    /// Three single-precision axes.
    Vec3,
    /// Three double-precision axes.
    DVec3,
    /// Four single-precision quaternion components.
    Quat,
    /// Named members, including tuple positions named by their decimal index.
    Struct(Vec<Field>),
    /// Named variants and payloads.
    Enum(Vec<Variant>),
    /// Element node and fixed element count.
    Array(usize, usize),
    /// Element node of a variable-size list.
    List(usize),
    /// Key and value nodes.
    Map(usize, usize),
    /// Payload node of a value that may be absent. Paths pass through it without a step.
    Option(usize),
}

impl Kind {
    /// The kind's name in errors, such as `u32`, `struct` or `option`.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::U32 => "u32",
            Self::I32 => "i32",
            Self::U64 => "u64",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::String => "string",
            Self::Entity => "entity",
            Self::Vec3 => "vec3",
            Self::DVec3 => "dvec3",
            Self::Quat => "quat",
            Self::Struct(_) => "struct",
            Self::Enum(_) => "enum",
            Self::Array(..) => "array",
            Self::List(_) => "list",
            Self::Map(..) => "map",
            Self::Option(_) => "option",
        }
    }
}

/// A type's declared-default filler, run once its schema is complete.
type Defaults = fn(&mut NodeInfo, &Schema, usize);

/// An owned schema whose root is node zero. Recursive containers refer back to earlier nodes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schema {
    /// Node directory in first-use order.
    pub nodes: Vec<Kind>,
}

/// The positions of a schema's struct members, enum variants and variant fields by name, built
/// once so a walk over values finds each name in constant time. Names may come from an external
/// declaration, so the maps keep the standard library's keyed hasher.
#[derive(Clone, Debug, Default)]
pub(crate) struct Names {
    /// Per node: a struct's members or an enum's variants by name; empty for other kinds.
    nodes: Vec<HashMap<Box<str>, usize>>,
    /// The fields by name of each variant that has fields, by enum node and variant.
    fields: HashMap<(usize, usize), HashMap<Box<str>, usize>>,
}

impl Names {
    /// The names of `schema`.
    pub(crate) fn new(schema: &Schema) -> Self {
        fn positions<'a>(names: impl Iterator<Item = &'a str>) -> HashMap<Box<str>, usize> {
            names
                .enumerate()
                .map(|(i, name)| (name.into(), i))
                .collect()
        }
        let mut fields = HashMap::new();
        let nodes = schema
            .nodes
            .iter()
            .enumerate()
            .map(|(node, kind)| match kind {
                Kind::Struct(members) => positions(members.iter().map(|f| f.name.as_str())),
                Kind::Enum(variants) => {
                    for (i, v) in variants.iter().enumerate() {
                        if !v.fields.is_empty() {
                            let names = positions(v.fields.iter().map(|f| f.name.as_str()));
                            fields.insert((node, i), names);
                        }
                    }
                    positions(variants.iter().map(|v| v.name.as_str()))
                }
                _ => HashMap::new(),
            })
            .collect();
        Self { nodes, fields }
    }

    /// The position of member `name` of the struct at `node`.
    pub(crate) fn member(&self, node: usize, name: &str) -> Option<usize> {
        self.nodes.get(node)?.get(name).copied()
    }

    /// The position of variant `name` of the enum at `node`.
    pub(crate) fn variant(&self, node: usize, name: &str) -> Option<usize> {
        self.member(node, name)
    }

    /// The position of field `name` of variant `variant` of the enum at `node`.
    pub(crate) fn field(&self, node: usize, variant: usize, name: &str) -> Option<usize> {
        self.fields.get(&(node, variant))?.get(name).copied()
    }
}

/// Builder used by derived and hand-written reflection implementations.
#[derive(Default)]
pub struct SchemaBuilder {
    /// Rust types already assigned an index.
    ids: HashMap<TypeId, usize>,
    /// Descriptions under construction.
    nodes: Vec<Kind>,
    /// Compatibility names on the local type, kept out of the serialized schema.
    aliases: VariantAliases,
    /// Annotations by node, kept out of the serialized schema.
    info: SchemaInfo,
    /// Each node's declared-default filler, deferred until the schema is complete.
    defaults: Vec<(usize, Defaults)>,
}

/// A schema with the reference plan, variant aliases and annotations built in the same pass.
#[non_exhaustive]
pub struct Planned {
    /// The logical schema.
    pub schema: Schema,
    /// Types that can reach an entity.
    pub references: References,
    /// Former variant spellings by node.
    pub aliases: VariantAliases,
    /// Annotations by node, each with its Rust type path.
    pub info: SchemaInfo,
}

/// Former variant spellings declared by the type at each target schema node.
#[derive(Clone, Debug, Default)]
pub struct VariantAliases(HashMap<usize, &'static [(&'static str, usize)]>);

impl VariantAliases {
    /// Former spellings declared at `node`, each with its current variant ordinal.
    pub(crate) fn get(&self, node: &usize) -> Option<&&'static [(&'static str, usize)]> {
        self.0.get(node)
    }

    /// Record the former spellings declared at `node`.
    fn insert(&mut self, node: usize, names: &'static [(&'static str, usize)]) {
        self.0.insert(node, names);
    }
}

impl SchemaBuilder {
    /// Intern a concrete type before descending into any recursive child.
    pub fn node<T: Reflect>(&mut self) -> usize {
        let ty = TypeId::of::<T>();
        if let Some(&id) = self.ids.get(&ty) {
            return id;
        }
        let id = self.nodes.len();
        self.ids.insert(ty, id);
        let aliases = T::legacy_variant_names();
        if !aliases.is_empty() {
            self.aliases.insert(id, aliases);
        }
        let mut info = T::info().clone();
        info.rust = Cow::Borrowed(type_name::<T>());
        self.info.nodes.push(info);
        self.defaults.push((id, T::declared_defaults));
        self.nodes.push(Kind::Bool);
        self.nodes[id] = T::describe(self);
        id
    }

    /// Describe a member without repeating its Rust type's schema.
    pub fn field<T: Reflect>(&mut self, name: &str) -> Field {
        Field {
            name: name.to_owned(),
            node: self.node::<T>(),
        }
    }
}

impl Schema {
    /// Describe a concrete Rust type.
    pub fn of<T: Reflect>() -> Self {
        let mut builder = SchemaBuilder::default();
        builder.node::<T>();
        Self {
            nodes: builder.nodes,
        }
    }

    /// Build the schema, its automatic reference plan and its annotations from the same type
    /// directory. Declared member defaults are read once the schema is complete, so a recursive
    /// type's default never builds a schema.
    pub fn planned<T: Reflect>() -> Planned {
        let mut builder = SchemaBuilder::default();
        builder.node::<T>();
        let schema = Self {
            nodes: builder.nodes,
        };
        let mut info = builder.info;
        for (node, fill) in builder.defaults {
            fill(&mut info.nodes[node], &schema, node);
        }
        Planned {
            references: References::new(&schema.nodes, builder.ids),
            schema,
            aliases: builder.aliases,
            info,
        }
    }

    /// The reference plan of `T` alone, without reading declared defaults, for a standalone
    /// remap.
    pub(crate) fn references<T: Reflect>() -> References {
        let mut builder = SchemaBuilder::default();
        builder.node::<T>();
        References::new(&builder.nodes, builder.ids)
    }

    /// The node behind any options at `node`: `node` itself for a non-option. Stops after one
    /// step per node, so an unvalidated option cycle ends.
    pub(crate) fn inner(&self, mut node: usize) -> usize {
        for _ in 0..self.nodes.len() {
            match self.nodes.get(node) {
                Some(Kind::Option(child)) => node = *child,
                _ => break,
            }
        }
        node
    }

    /// Check names, references and finite fixed-size structure before using an external schema.
    pub fn validate(&self) -> Result<()> {
        let n = self.nodes.len();
        if n == 0 || n > MAX_SCHEMA_NODES {
            return Err(error("invalid schema node count"));
        }
        let fields = |members: &[Field]| {
            let mut names = HashSet::new();
            members.len() <= MAX_MEMBERS
                && members
                    .iter()
                    .all(|f| f.node < n && !f.name.is_empty() && names.insert(f.name.as_str()))
        };
        for kind in &self.nodes {
            let valid = match kind {
                Kind::Struct(members) => fields(members),
                Kind::Enum(variants) => {
                    let mut names = HashSet::new();
                    !variants.is_empty()
                        && variants.len() <= MAX_MEMBERS
                        && variants.iter().all(|v| {
                            !v.name.is_empty() && names.insert(v.name.as_str()) && fields(&v.fields)
                        })
                }
                Kind::Array(child, len) => *child < n && *len <= MAX_ARRAY_LEN,
                Kind::List(child) | Kind::Option(child) => *child < n,
                Kind::Map(k, v) => *k < n && *v < n,
                _ => true,
            };
            if !valid {
                return Err(error("invalid member, variant or child schema"));
            }
        }
        let mut state = vec![0; n];
        for id in 0..n {
            self.fixed_depth(id, &mut state, 0)?;
        }
        Ok(())
    }

    /// Fixed-size recursion cannot produce a finite native value. Lists and maps break the chain;
    /// options and arrays hold their payload inline.
    fn fixed_depth(&self, id: usize, state: &mut [u8], depth: usize) -> Result<u8> {
        if depth > MAX_DEPTH || state[id] == u8::MAX {
            return Err(error("cyclic or excessively deep schema"));
        }
        if state[id] != 0 {
            return Ok(state[id]);
        }
        state[id] = u8::MAX;
        let mut height = 1u8;
        let mut visit = |node| -> Result<()> {
            height = height.max(1 + self.fixed_depth(node, state, depth + 1)?);
            // A chain of MAX_DEPTH edges holds one more node than edges.
            if usize::from(height) > MAX_DEPTH + 1 {
                return Err(error("excessively deep schema"));
            }
            Ok(())
        };
        match &self.nodes[id] {
            Kind::Struct(fields) => {
                for f in fields {
                    visit(f.node)?;
                }
            }
            Kind::Enum(variants) => {
                for v in variants {
                    for f in &v.fields {
                        visit(f.node)?;
                    }
                }
            }
            Kind::Array(node, _) | Kind::Option(node) => visit(*node)?,
            _ => {}
        }
        state[id] = height;
        Ok(height)
    }
}
