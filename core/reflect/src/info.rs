//! Annotations kept beside a schema: docs, script names, member flags and open tags.
//!
//! A [`SchemaInfo`] holds one [`NodeInfo`] per [`Schema`] node, in the schema's numbering. The
//! table never enters the schema, so annotations change neither `Schema` equality nor save
//! bytes. The engine stores and serves annotations; script layers enforce the flags.

use super::{DynValue, FieldPath, Kind, PathStep, Result, Schema, error};
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::BitOr;

/// Contexts in which a member or variant is visible to scripts. The default is every context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Scope(u8);

impl Scope {
    /// Server simulation.
    pub const SERVER: Self = Self(1);
    /// Client simulation and presentation.
    pub const CLIENT: Self = Self(1 << 1);
    /// Editor tools.
    pub const EDITOR: Self = Self(1 << 2);
    /// Mod scripts.
    pub const MODS: Self = Self(1 << 3);
    /// Every context.
    pub const ALL: Self = Self(Self::SERVER.0 | Self::CLIENT.0 | Self::EDITOR.0 | Self::MODS.0);

    /// The contexts of either scope.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether every context of `other` is in this scope.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// One bit per context: server, client, editor, mods from the lowest bit.
    pub const fn bits(self) -> u8 {
        self.0
    }
}

impl Default for Scope {
    fn default() -> Self {
        Self::ALL
    }
}

impl BitOr for Scope {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

/// An open key and value for later consumers, such as replication policies. The engine
/// attaches no meaning to any key.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tag {
    /// Key, unique within one annotated item.
    pub key: Cow<'static, str>,
    /// Value.
    pub value: Cow<'static, str>,
}

impl Tag {
    /// A tag from borrowed or owned text.
    pub fn new(key: impl Into<Cow<'static, str>>, value: impl Into<Cow<'static, str>>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

/// Annotations of one struct field or variant field.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct MemberInfo {
    /// Documentation text.
    pub doc: Cow<'static, str>,
    /// Scripts may read but not write the member.
    pub read_only: bool,
    /// Scripts do not see the member.
    pub hidden: bool,
    /// Inclusive bounds a script write must respect; numeric members only.
    pub range: Option<(f64, f64)>,
    /// Contexts in which scripts see the member.
    pub scope: Scope,
    /// Scripts receive the value as an opaque handle, never as a number; integer members only.
    pub opaque: bool,
    /// Open tags.
    pub tags: Cow<'static, [Tag]>,
    /// The declared default (`#[reflect(default)]` or `#[reflect(default = path)]`) an absent
    /// member takes, or `None` when the member declares none.
    pub default_value: Option<DynValue>,
}

impl MemberInfo {
    /// No doc, no flags, no range, every context, no tags, no declared default.
    const EMPTY: Self = Self {
        doc: Cow::Borrowed(""),
        read_only: false,
        hidden: false,
        range: None,
        scope: Scope::ALL,
        opaque: false,
        tags: Cow::Borrowed(&[]),
        default_value: None,
    };
}

impl Default for MemberInfo {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Annotations of one enum variant and its payload fields.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct VariantInfo {
    /// Documentation text.
    pub doc: Cow<'static, str>,
    /// Scripts do not see the variant.
    pub hidden: bool,
    /// Contexts in which scripts see the variant.
    pub scope: Scope,
    /// Open tags.
    pub tags: Cow<'static, [Tag]>,
    /// Payload field annotations in the variant's field order, or empty.
    pub fields: Cow<'static, [MemberInfo]>,
}

impl VariantInfo {
    /// No doc, no flags, every context, no tags, no field annotations.
    const EMPTY: Self = Self {
        doc: Cow::Borrowed(""),
        hidden: false,
        scope: Scope::ALL,
        tags: Cow::Borrowed(&[]),
        fields: Cow::Borrowed(&[]),
    };

    /// Annotations of payload field `i`, or the empty default.
    pub fn field(&self, i: usize) -> &MemberInfo {
        self.fields.get(i).unwrap_or(&EMPTY_MEMBER)
    }
}

impl Default for VariantInfo {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Annotations of one schema node.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct NodeInfo {
    /// Script name: an ASCII identifier, or empty for an unnamed node.
    pub name: Cow<'static, str>,
    /// Rust type path of a node built from a Rust type; empty in runtime declarations.
    pub rust: Cow<'static, str>,
    /// Documentation text.
    pub doc: Cow<'static, str>,
    /// Struct field annotations in field order, or empty.
    pub members: Cow<'static, [MemberInfo]>,
    /// Enum variant annotations in variant order, or empty.
    pub variants: Cow<'static, [VariantInfo]>,
    /// Open tags.
    pub tags: Cow<'static, [Tag]>,
}

impl NodeInfo {
    /// A node without annotations.
    pub const EMPTY: Self = Self {
        name: Cow::Borrowed(""),
        rust: Cow::Borrowed(""),
        doc: Cow::Borrowed(""),
        members: Cow::Borrowed(&[]),
        variants: Cow::Borrowed(&[]),
        tags: Cow::Borrowed(&[]),
    };

    /// Annotations of struct field `i`, or the empty default.
    pub fn member(&self, i: usize) -> &MemberInfo {
        self.members.get(i).unwrap_or(&EMPTY_MEMBER)
    }

    /// Annotations of variant `i`, or the empty default.
    pub fn variant(&self, i: usize) -> &VariantInfo {
        self.variants.get(i).unwrap_or(&EMPTY_VARIANT)
    }
}

impl Default for NodeInfo {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Shared empty node returned for missing entries and by hand-written `Reflect` impls.
pub(crate) static EMPTY_NODE: NodeInfo = NodeInfo::EMPTY;

/// Shared empty member returned for missing entries.
static EMPTY_MEMBER: MemberInfo = MemberInfo::EMPTY;

/// Shared empty variant returned for missing entries.
static EMPTY_VARIANT: VariantInfo = VariantInfo::EMPTY;

/// Annotations for every node of one schema, in the schema's node numbering.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SchemaInfo {
    /// Entry `i` annotates `Schema::nodes[i]`; missing trailing entries are empty.
    pub nodes: Vec<NodeInfo>,
}

impl SchemaInfo {
    /// Annotations of node `i`, or the empty default.
    pub fn node(&self, i: usize) -> &NodeInfo {
        self.nodes.get(i).unwrap_or(&EMPTY_NODE)
    }

    /// The annotations of the nearest struct member or variant field on `path`, a path on the
    /// schema these annotations describe: the selected member itself, or the member holding the
    /// selected element or entry. `None` for a root path.
    pub fn member_at(&self, path: &FieldPath) -> Option<&MemberInfo> {
        let schema = path.schema();
        let mut node = 0;
        let mut member = None;
        for step in path.steps() {
            node = schema.inner(node);
            let info = self.node(node);
            node = match (step, &schema.nodes[node]) {
                (PathStep::Field(i), Kind::Struct(fields)) => {
                    member = Some(info.member(*i));
                    fields[*i].node
                }
                (PathStep::Variant(v, f), Kind::Enum(variants)) => {
                    member = Some(info.variant(*v).field(*f));
                    variants[*v].fields[*f].node
                }
                (PathStep::Index(_), Kind::List(child) | Kind::Array(child, _))
                | (PathStep::Key(_), Kind::Map(_, child)) => *child,
                _ => return None,
            };
        }
        member
    }

    /// Check that the annotations fit `schema`: no more nodes than the schema, member and variant
    /// lists empty or matching each node's kind, ranges only on numeric members with finite
    /// ordered bounds, `opaque` only on integer members, script names that are ASCII identifiers
    /// and tag keys unique per item. `range` and `opaque` see through options.
    pub fn validate(&self, schema: &Schema) -> Result<()> {
        if self.nodes.len() > schema.nodes.len() {
            return Err(error("annotations name more nodes than the schema"));
        }
        for (i, (info, kind)) in self.nodes.iter().zip(&schema.nodes).enumerate() {
            if !info.name.is_empty() && !is_identifier(&info.name) {
                return Err(error(format!("invalid script name {}", info.name)));
            }
            unique_tags(&info.tags, || format!("node {i}"))?;
            match kind {
                Kind::Struct(fields) => {
                    if !info.variants.is_empty() {
                        return Err(error("variant annotations on a struct node"));
                    }
                    members(&info.members, fields, schema)?;
                }
                Kind::Enum(variants) => {
                    if !info.members.is_empty() {
                        return Err(error("member annotations on an enum node"));
                    }
                    if !info.variants.is_empty() && info.variants.len() != variants.len() {
                        return Err(error("variant annotations do not match the schema"));
                    }
                    for (v, variant) in info.variants.iter().zip(variants) {
                        unique_tags(&v.tags, || variant.name.clone())?;
                        members(&v.fields, &variant.fields, schema)?;
                    }
                }
                _ => {
                    if !info.members.is_empty() || !info.variants.is_empty() {
                        return Err(error(
                            "member or variant annotations on a node without members or variants",
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Check one member list against the fields it annotates.
fn members(infos: &[MemberInfo], fields: &[super::Field], schema: &Schema) -> Result<()> {
    if !infos.is_empty() && infos.len() != fields.len() {
        return Err(error("member annotations do not match the schema"));
    }
    for (info, field) in infos.iter().zip(fields) {
        unique_tags(&info.tags, || field.name.clone())?;
        let kind = &schema.nodes[schema.inner(field.node)];
        if info.opaque && !matches!(kind, Kind::U32 | Kind::I32 | Kind::U64) {
            return Err(error(format!(
                "opaque on non-integer member {}",
                field.name
            )));
        }
        let Some((min, max)) = info.range else {
            continue;
        };
        let numeric = matches!(
            kind,
            Kind::U32 | Kind::I32 | Kind::U64 | Kind::F32 | Kind::F64
        );
        if !numeric {
            return Err(error(format!("range on non-numeric member {}", field.name)));
        }
        if !min.is_finite() || !max.is_finite() || min > max {
            return Err(error(format!("invalid range on member {}", field.name)));
        }
    }
    Ok(())
}

/// Refuse a tag key given twice on one item; `item` names the item in the error.
fn unique_tags(tags: &[Tag], item: impl FnOnce() -> String) -> Result<()> {
    let mut keys = HashSet::new();
    match tags.iter().find(|t| !keys.insert(t.key.as_ref())) {
        Some(t) => Err(error(format!("repeated tag key {} on {}", t.key, item()))),
        None => Ok(()),
    }
}

/// Whether `name` is a valid script name: it matches `[A-Za-z_][A-Za-z0-9_]*`. A runtime
/// component's name becomes its root script name only when this holds.
pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Constructors for the code the `Reflect` derive generates. Not part of the public API: no
/// hand-written code calls these, and their signatures change without notice.
#[doc(hidden)]
pub mod __internal {
    use super::{MemberInfo, NodeInfo, Scope, Tag, VariantInfo};
    use crate::{Kind, Reflect, Schema, dynamic};
    use std::borrow::Cow;

    /// Store `value` as the declared default of struct field `field` of the type at `node`, or
    /// of field `field` of variant `variant`. A value the reader cannot read is left out.
    pub fn member_default<T: Reflect>(
        info: &mut NodeInfo,
        schema: &Schema,
        node: usize,
        variant: Option<usize>,
        field: usize,
        value: &T,
    ) {
        let child = match (&schema.nodes[node], variant) {
            (Kind::Struct(fields), None) => fields.get(field),
            (Kind::Enum(variants), Some(v)) => variants.get(v).and_then(|v| v.fields.get(field)),
            _ => None,
        };
        let Some(child) = child else {
            return;
        };
        let Ok(default) = dynamic::read(value, schema, child.node) else {
            return;
        };
        let members = match variant {
            None => info.members.to_mut(),
            Some(v) => match info.variants.to_mut().get_mut(v) {
                Some(v) => v.fields.to_mut(),
                None => return,
            },
        };
        if let Some(member) = members.get_mut(field) {
            member.default_value = Some(default);
        }
    }

    /// A node's annotations from static tables; the schema builder fills `rust`.
    pub const fn node(
        name: &'static str,
        doc: &'static str,
        members: &'static [MemberInfo],
        variants: &'static [VariantInfo],
        tags: &'static [Tag],
    ) -> NodeInfo {
        NodeInfo {
            name: Cow::Borrowed(name),
            rust: Cow::Borrowed(""),
            doc: Cow::Borrowed(doc),
            members: Cow::Borrowed(members),
            variants: Cow::Borrowed(variants),
            tags: Cow::Borrowed(tags),
        }
    }

    /// A member's annotations from static tables.
    pub const fn member(
        doc: &'static str,
        read_only: bool,
        hidden: bool,
        range: Option<(f64, f64)>,
        scope: Scope,
        opaque: bool,
        tags: &'static [Tag],
    ) -> MemberInfo {
        MemberInfo {
            doc: Cow::Borrowed(doc),
            read_only,
            hidden,
            range,
            scope,
            opaque,
            tags: Cow::Borrowed(tags),
            default_value: None,
        }
    }

    /// A variant's annotations from static tables.
    pub const fn variant(
        doc: &'static str,
        hidden: bool,
        scope: Scope,
        tags: &'static [Tag],
        fields: &'static [MemberInfo],
    ) -> VariantInfo {
        VariantInfo {
            doc: Cow::Borrowed(doc),
            hidden,
            scope,
            tags: Cow::Borrowed(tags),
            fields: Cow::Borrowed(fields),
        }
    }

    /// A static tag.
    pub const fn tag(key: &'static str, value: &'static str) -> Tag {
        Tag {
            key: Cow::Borrowed(key),
            value: Cow::Borrowed(value),
        }
    }
}
