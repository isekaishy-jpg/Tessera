//! Schema matching and checked little-endian values.

use super::{Field, Kind, MAX_DEPTH, Reflect, Result, Schema, Variant, VariantAliases, error};
use crate::Entity;
use std::any::{Any, TypeId, type_name};
use std::collections::HashMap;

/// Most nodes one mapping plan may bind between a saved and a registered schema.
const MAX_PLAN_NODES: usize = 16_384;

/// Decoded elements allowed per input byte. Zero-sized elements cost work but no bytes.
const ELEMENTS_PER_BYTE: usize = 8;

/// Decoded elements allowed on top of the per-byte allowance.
const BASE_ELEMENTS: usize = 65_536;

/// A member of an input object, mapped to its destination ordinal or skipped after validation.
#[derive(Clone, Copy)]
enum Member {
    /// Target member and its decode plan.
    Read(usize, usize),
    /// Source member omitted by the new definition.
    Skip(usize),
}

/// Precompiled per-node mappings, reused for all rows of a saved type.
enum Mapping {
    /// The physical encoding is an identical scalar.
    Leaf,
    /// Source struct member sequence.
    Struct(Vec<Member>),
    /// Target variant and source payload members. Unknown variants fail if encountered.
    Enum(Vec<Option<(usize, Vec<Member>)>>),
    /// Element plan and optional saved array width.
    Sequence(usize, Option<usize>),
    /// Key and value plans.
    Map(usize, usize),
    /// A saved option read into an option: a presence tag, then the payload plan.
    Option(usize),
    /// A saved value read into an option: the payload plan, always present.
    Wrap(usize),
    /// A presence tag read into a value: the payload plan when present, else the member's absent
    /// value. Saved options read into plain values and construction members use it.
    Unwrap(usize),
}

/// Maps one input schema to one local schema by semantic names.
pub struct DecodePlan {
    /// The schema used to validate fields omitted from the local type.
    source: Schema,
    /// Node zero maps the root.
    nodes: Vec<Mapping>,
}

impl DecodePlan {
    /// Validate source and destination before compiling an evolution plan.
    pub fn new(source: Schema, target: &Schema, aliases: &VariantAliases) -> Result<Self> {
        source.validate()?;
        target.validate()?;
        let target = Target {
            schema: target,
            aliases,
            construct: false,
        };
        let nodes = Plan::build(&source, &target)?;
        Ok(Self { source, nodes })
    }

    /// The plan that builds a value of `schema` from construction bytes: the schema's own wire
    /// form with a presence tag before every struct member and variant field.
    pub(crate) fn construction(schema: &Schema) -> Result<Self> {
        schema.validate()?;
        let aliases = VariantAliases::default();
        let target = Target {
            schema,
            aliases: &aliases,
            construct: true,
        };
        let nodes = Plan::build(schema, &target)?;
        Ok(Self {
            source: schema.clone(),
            nodes,
        })
    }

    /// The schema the plan reads.
    pub(crate) fn source(&self) -> &Schema {
        &self.source
    }
}

/// Registered schema and the read aliases supplied by its Rust types.
struct Target<'a> {
    /// Canonical local wire names.
    schema: &'a Schema,
    /// Former names indexed by target schema node.
    aliases: &'a VariantAliases,
    /// Every member reads a presence tag first: the construction plan.
    construct: bool,
}

impl Target<'_> {
    /// Prefer exact names on both sides before consulting local read aliases.
    fn variant(
        &self,
        node: usize,
        name: &str,
        source: &[Variant],
        local: &[Variant],
    ) -> Option<usize> {
        if let Some(i) = local.iter().position(|v| v.name == name) {
            return Some(i);
        }
        let (_, i) = self
            .aliases
            .get(&node)?
            .iter()
            .find(|(old, _)| *old == name)?;
        let target = local.get(*i)?;
        (!source.iter().any(|v| v.name == target.name)).then_some(*i)
    }
}

/// Mapping nodes under construction and the pairs already bound.
struct Plan {
    /// Mapping per plan node.
    nodes: Vec<Mapping>,
    /// Plan node of each bound source/target pair.
    known: HashMap<(usize, usize), usize>,
}

impl Plan {
    /// Bind both roots; the root mapping is node zero.
    fn build(src: &Schema, dst: &Target<'_>) -> Result<Vec<Mapping>> {
        let mut plan = Self {
            nodes: Vec::new(),
            known: HashMap::new(),
        };
        bind(src, dst, 0, 0, &mut plan, 0)?;
        Ok(plan.nodes)
    }

    /// Append one node, within the plan size limit.
    fn push(&mut self, mapping: Mapping) -> Result<usize> {
        if self.nodes.len() >= MAX_PLAN_NODES {
            return Err(error("schema mapping is too complex"));
        }
        self.nodes.push(mapping);
        Ok(self.nodes.len() - 1)
    }
}

/// Bind a source/target pair once, including back references through variable-size containers.
fn bind(
    src: &Schema,
    dst: &Target<'_>,
    s: usize,
    d: usize,
    plan: &mut Plan,
    depth: usize,
) -> Result<usize> {
    if let Some(&node) = plan.known.get(&(s, d)) {
        return Ok(node);
    }
    if depth > MAX_DEPTH {
        return Err(error("schema mapping is too complex"));
    }
    let id = plan.push(Mapping::Leaf)?;
    plan.known.insert((s, d), id);
    let pair = |s, d, plan: &mut Plan| bind(src, dst, s, d, plan, depth + 1);
    let value = match (&src.nodes[s], &dst.schema.nodes[d]) {
        (Kind::Option(a), Kind::Option(b)) => Mapping::Option(pair(*a, *b, plan)?),
        (Kind::Option(a), _) => Mapping::Unwrap(pair(*a, d, plan)?),
        (_, Kind::Option(b)) => Mapping::Wrap(pair(s, *b, plan)?),
        (Kind::Struct(a), Kind::Struct(b)) => {
            Mapping::Struct(members(src, dst, a, b, plan, depth)?)
        }
        (Kind::Enum(a), Kind::Enum(b)) => Mapping::Enum(
            a.iter()
                .map(|v| {
                    dst.variant(d, &v.name, a, b)
                        .map(|index| {
                            let fields =
                                members(src, dst, &v.fields, &b[index].fields, plan, depth)?;
                            Ok((index, fields))
                        })
                        .transpose()
                })
                .collect::<Result<_>>()?,
        ),
        (Kind::Array(a, len), Kind::Array(b, _)) => {
            Mapping::Sequence(pair(*a, *b, plan)?, Some(*len))
        }
        (Kind::List(a), Kind::List(b)) => Mapping::Sequence(pair(*a, *b, plan)?, None),
        (Kind::Map(ak, av), Kind::Map(bk, bv)) => {
            Mapping::Map(pair(*ak, *bk, plan)?, pair(*av, *bv, plan)?)
        }
        (a, b) if a == b => Mapping::Leaf,
        _ => return Err(error("incompatible saved and registered field types")),
    };
    plan.nodes[id] = value;
    Ok(id)
}

/// Bind the members of one struct or variant by name; a construction plan reads each member
/// through a presence tag.
fn members(
    src: &Schema,
    dst: &Target<'_>,
    a: &[Field],
    b: &[Field],
    plan: &mut Plan,
    depth: usize,
) -> Result<Vec<Member>> {
    a.iter()
        .map(|field| {
            let Some(index) = b.iter().position(|f| f.name == field.name) else {
                return Ok(Member::Skip(field.node));
            };
            let mut node = bind(src, dst, field.node, b[index].node, plan, depth + 1)?;
            if dst.construct {
                node = plan.push(Mapping::Unwrap(node))?;
            }
            Ok(Member::Read(index, node))
        })
        .collect()
}

/// Encoder for a typed payload. Entity references are encoded as the stable numbers the caller's
/// lookup assigns them.
pub struct Encoder<'a> {
    /// Output bytes.
    bytes: &'a mut Vec<u8>,
    /// Entity-to-stable-number lookup.
    pub(crate) ids: &'a dyn Fn(Entity) -> Option<u64>,
    /// Current value nesting.
    depth: usize,
}

impl<'a> Encoder<'a> {
    /// Append encoded values to `bytes`, writing each entity as the nonzero number `ids` gives it.
    pub fn new(bytes: &'a mut Vec<u8>, ids: &'a dyn Fn(Entity) -> Option<u64>) -> Self {
        Self {
            bytes,
            ids,
            depth: 0,
        }
    }
}

impl Encoder<'_> {
    /// Append initialized wire bytes.
    #[inline]
    pub fn raw(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// Write a checked container length or variant ordinal.
    #[inline]
    pub fn count(&mut self, count: usize) -> Result<()> {
        let count = u32::try_from(count).map_err(|_| error("value exceeds wire length"))?;
        self.raw(&count.to_le_bytes());
        Ok(())
    }

    /// Encode one nested value under the recursion limit.
    pub fn item<T: Reflect>(&mut self, value: &T) -> Result<()> {
        if self.depth >= MAX_DEPTH {
            return Err(error("value nesting limit"));
        }
        self.depth += 1;
        let result = value.encode(self);
        self.depth -= 1;
        result
    }

    /// Give each sequence element a minimum wire extent, including zero-sized struct values.
    pub(crate) fn element<T: Reflect>(&mut self, value: &T) -> Result<()> {
        let before = self.bytes.len();
        self.item(value)?;
        if self.bytes.len() == before {
            self.raw(&[0]);
        }
        Ok(())
    }

    /// Encode a map key into temporary canonical bytes with the same context.
    pub(crate) fn key<T: Reflect>(&self, value: &T) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        Encoder {
            bytes: &mut bytes,
            ids: self.ids,
            depth: self.depth,
        }
        .item(value)?;
        Ok(bytes)
    }
}

/// Read-only state a decoding codec may consult, such as the asset registry its handles join.
pub trait DecodeContext {
    /// The resource of type `ty`, if the context holds one.
    fn resource(&self, ty: TypeId) -> Option<&dyn Any>;
}

/// Reader for one logical payload. Container sizes and recursion are bounded before allocation.
pub struct Decoder<'a, 'p> {
    /// Read-only application context for typed codecs such as asset handles.
    context: &'p dyn DecodeContext,
    /// Unconsumed input, with the original slice lifetime.
    pub(crate) bytes: &'a [u8],
    /// Evolution plan shared by all records.
    plan: &'p DecodePlan,
    /// Saved-entity-number-to-final-handle lookup.
    ids: &'p dyn Fn(u64) -> Option<Entity>,
    /// Remaining cumulative element budget.
    budget: usize,
    /// Current value nesting depth.
    depth: usize,
    /// Empty presence tags read so far, in input order.
    absent: usize,
    /// The first empty tag whose absent value failed: its number and the member's Rust type.
    failed: Option<(usize, &'static str)>,
}

impl<'a, 'p> Decoder<'a, 'p> {
    /// Create a reader after the outer file's directory and schemas have been checked. `ids`
    /// resolves each saved entity number to its final handle.
    pub fn new(
        bytes: &'a [u8],
        plan: &'p DecodePlan,
        ids: &'p dyn Fn(u64) -> Option<Entity>,
        context: &'p dyn DecodeContext,
    ) -> Self {
        Self {
            context,
            bytes,
            plan,
            ids,
            budget: bytes
                .len()
                .saturating_mul(ELEMENTS_PER_BYTE)
                .saturating_add(BASE_ELEMENTS),
            depth: 0,
            absent: 0,
            failed: None,
        }
    }

    /// The first empty presence tag whose absent value failed: its zero-based number among the
    /// empty tags read and the member's Rust type.
    pub(crate) fn failed(&self) -> Option<(usize, &'static str)> {
        self.failed
    }

    /// Read a destination resource while constructing a logical value.
    pub fn resource<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.context.resource(TypeId::of::<T>())?.downcast_ref()
    }

    /// The input not yet consumed.
    pub fn remaining(&self) -> &'a [u8] {
        self.bytes
    }

    /// Borrow initialized input bytes and advance the cursor.
    #[inline]
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        self.bytes
            .split_off(..n)
            .ok_or_else(|| error("truncated value"))
    }

    /// Read a 32-bit wire length.
    #[inline]
    pub fn count(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize)
    }

    /// Reject lengths which would perform unbounded work even for zero-byte elements.
    #[inline]
    fn charge(&mut self, n: usize) -> Result<()> {
        self.budget = self
            .budget
            .checked_sub(n)
            .ok_or_else(|| error("element budget exceeded"))?;
        Ok(())
    }

    /// Decode one nested value, accounting for depth. A saved empty option read into a plain
    /// value takes [`Reflect::missing`].
    pub fn item<T: Reflect>(&mut self, node: usize) -> Result<T> {
        self.member(node, T::missing)
    }

    /// Decode one struct member or variant field. Where the input holds an empty option for a
    /// plain member, the member takes `absent`: its declared default, else `T::missing`.
    pub fn member<T: Reflect>(
        &mut self,
        mut node: usize,
        absent: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        while let Some(&Mapping::Unwrap(payload)) = self.plan.nodes.get(node) {
            if !self.tag()? {
                let number = self.absent;
                self.absent += 1;
                return absent().inspect_err(|_| {
                    self.failed.get_or_insert((number, type_name::<T>()));
                });
            }
            node = payload;
        }
        if self.depth >= MAX_DEPTH {
            return Err(error("value nesting limit"));
        }
        self.depth += 1;
        let result = T::decode(self, node);
        self.depth -= 1;
        result
    }

    /// Read an option's presence: the payload plan, or `None` for an empty option. Nested saved
    /// options flatten: an empty inner option reads as empty.
    pub(crate) fn option(&mut self, node: usize) -> Result<Option<usize>> {
        let mut payload = match self.plan.nodes.get(node) {
            Some(&Mapping::Option(payload)) => {
                if !self.tag()? {
                    return Ok(None);
                }
                payload
            }
            Some(&Mapping::Wrap(payload)) => payload,
            _ => return Err(error("expected option")),
        };
        while let Some(&Mapping::Unwrap(inner)) = self.plan.nodes.get(payload) {
            if !self.tag()? {
                return Ok(None);
            }
            payload = inner;
        }
        Ok(Some(payload))
    }

    /// Read a presence tag: 1 present, 0 empty.
    #[inline]
    fn tag(&mut self) -> Result<bool> {
        match self.take(1)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(error("invalid option tag")),
        }
    }

    /// Decode one sequence element, validating the marker if its logical encoding was empty.
    pub(crate) fn element<T: Reflect>(&mut self, node: usize) -> Result<T> {
        let before = self.bytes.len();
        let value = self.item(node)?;
        self.end_element(before)?;
        Ok(value)
    }

    /// Empty sequence elements each occupy one zero marker to bound work by input size.
    #[inline]
    fn end_element(&mut self, before: usize) -> Result<()> {
        if self.bytes.len() == before && self.take(1)? != [0] {
            return Err(error("invalid empty element"));
        }
        Ok(())
    }

    /// Resolve a saved reference to a preassigned final handle.
    #[inline]
    pub fn entity(&mut self) -> Result<Entity> {
        let raw = u64::from_le_bytes(self.take(8)?.try_into().unwrap());
        (self.ids)(raw).ok_or_else(|| error("unresolved entity reference"))
    }

    /// Read a valid UTF-8 string without copying.
    #[inline]
    pub fn string(&mut self) -> Result<&'a str> {
        let n = self.count()?;
        std::str::from_utf8(self.take(n)?).map_err(|_| error("invalid UTF-8"))
    }

    /// Decode members that exist locally, validating removed fields in their original types.
    fn members(
        &mut self,
        members: &[Member],
        mut visit: impl FnMut(&mut Self, usize, usize) -> Result<()>,
    ) -> Result<()> {
        for member in members {
            match *member {
                Member::Read(index, node) => visit(self, index, node)?,
                Member::Skip(node) => self.skip(node, self.depth)?,
            }
        }
        Ok(())
    }

    /// Decode named or ordinal struct fields.
    pub fn fields(
        &mut self,
        node: usize,
        visit: impl FnMut(&mut Self, usize, usize) -> Result<()>,
    ) -> Result<()> {
        let Some(Mapping::Struct(members)) = self.plan.nodes.get(node) else {
            return Err(error("expected struct"));
        };
        self.members(members, visit)
    }

    /// Decode the active variant's source ordinal into a local variant number and payload plan.
    #[inline]
    pub fn variant(&mut self, node: usize) -> Result<(usize, usize)> {
        let ordinal = self.count()?;
        let Some(Mapping::Enum(v)) = self.plan.nodes.get(node) else {
            return Err(error("expected enum"));
        };
        let local = v
            .get(ordinal)
            .and_then(Option::as_ref)
            .ok_or_else(|| error("unknown variant"))?
            .0;
        Ok((local, ordinal))
    }

    /// Decode members of the previously validated enum variant.
    pub fn variant_fields(
        &mut self,
        node: usize,
        ordinal: usize,
        visit: impl FnMut(&mut Self, usize, usize) -> Result<()>,
    ) -> Result<()> {
        let Some(Mapping::Enum(v)) = self.plan.nodes.get(node) else {
            return Err(error("expected enum"));
        };
        let (_, members) = v
            .get(ordinal)
            .and_then(Option::as_ref)
            .ok_or_else(|| error("unknown variant"))?;
        self.members(members, visit)
    }

    /// Decode the element count and return its compiled child plan.
    #[inline]
    pub(crate) fn sequence(&mut self, node: usize) -> Result<(usize, usize)> {
        let Mapping::Sequence(child, len) = self.plan.nodes[node] else {
            return Err(error("expected sequence"));
        };
        let n = match len {
            Some(n) => n,
            None => self.count()?,
        };
        self.charge(n)?;
        Ok((n, child))
    }

    /// Decode the map count and both compiled child plans.
    #[inline]
    pub(crate) fn map(&mut self, node: usize) -> Result<(usize, usize, usize)> {
        let Mapping::Map(k, v) = self.plan.nodes[node] else {
            return Err(error("expected map"));
        };
        let n = self.count()?;
        self.charge(n)?;
        Ok((n, k, v))
    }

    /// Validate and consume an omitted source field, including nested references and tags.
    #[inline]
    fn skip(&mut self, id: usize, depth: usize) -> Result<()> {
        self.charge(1)?;
        if depth >= MAX_DEPTH {
            return Err(error("skipped value nesting limit"));
        }
        match &self.plan.source.nodes[id] {
            Kind::Bool => {
                if self.take(1)?[0] > 1 {
                    return Err(error("invalid boolean"));
                }
            }
            Kind::U32 | Kind::I32 | Kind::F32 => {
                self.take(4)?;
            }
            Kind::U64 | Kind::F64 => {
                self.take(8)?;
            }
            Kind::Vec3 => {
                self.take(12)?;
            }
            Kind::DVec3 => {
                self.take(24)?;
            }
            Kind::Quat => {
                self.take(16)?;
            }
            Kind::Option(child) => {
                if self.tag()? {
                    self.skip(*child, depth + 1)?;
                }
            }
            Kind::Entity => {
                self.entity()?;
            }
            Kind::String => {
                self.string()?;
            }
            Kind::Struct(fields) => {
                for f in fields {
                    self.skip(f.node, depth + 1)?;
                }
            }
            Kind::Enum(variants) => {
                let index = self.count()?;
                let v = variants
                    .get(index)
                    .ok_or_else(|| error("invalid skipped variant"))?;
                for f in &v.fields {
                    self.skip(f.node, depth + 1)?;
                }
            }
            Kind::Array(child, n) => {
                self.charge(*n)?;
                for _ in 0..*n {
                    let before = self.bytes.len();
                    self.skip(*child, depth + 1)?;
                    self.end_element(before)?;
                }
            }
            Kind::List(child) => {
                let n = self.count()?;
                self.charge(n)?;
                for _ in 0..n {
                    let before = self.bytes.len();
                    self.skip(*child, depth + 1)?;
                    self.end_element(before)?;
                }
            }
            Kind::Map(k, v) => {
                let n = self.count()?;
                self.charge(n)?;
                let mut previous = None;
                for _ in 0..n {
                    let start = self.bytes;
                    self.skip(*k, depth + 1)?;
                    let key = &start[..start.len() - self.bytes.len()];
                    if previous.is_some_and(|p| p >= key) {
                        return Err(error("unordered map key"));
                    }
                    previous = Some(key);
                    self.skip(*v, depth + 1)?;
                }
            }
        }
        Ok(())
    }
}
