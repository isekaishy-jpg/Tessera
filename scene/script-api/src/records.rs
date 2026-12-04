//! Ordered record declarations and initialization before publication to a live world.

use crate::Scene;
use crate::values::convert;
use tessera_ecs::{ComponentId, Storage, World};
use tessera_luau::mlua::{Table, Value};
use tessera_luau::{Error, Result};
use tessera_reflect::{DynValue, Kind, RuntimeField, RuntimeSchema, RuntimeType};

/// Longest record or field name, in bytes, and the most members one record declares.
const MAX_DECLARED: usize = 256;

/// A script-declared runtime record of the scene's world.
pub(super) struct Declared {
    /// Destination descriptor.
    pub(super) id: ComponentId,
}

/// The declaration of one member type: a scalar name, `string`, `entity`, or an enum given as
/// its list of variant names.
fn member_type(ty: Value) -> Result<RuntimeType> {
    let name = match ty {
        Value::String(name) => name.to_str()?.to_owned(),
        Value::Table(variants) => return enum_type(&variants),
        _ => {
            return Err(Error::runtime(
                "expected a member type or a list of variants",
            ));
        }
    };
    Ok(match name.as_str() {
        "bool" => RuntimeType::Bool,
        "u32" => RuntimeType::U32,
        "i32" => RuntimeType::I32,
        "u64" => RuntimeType::U64,
        "f32" => RuntimeType::F32,
        "f64" => RuntimeType::F64,
        "vec3" => RuntimeType::Vec3,
        "quat" => RuntimeType::Quat,
        "string" => RuntimeType::String,
        "entity" => RuntimeType::Entity,
        _ => return Err(Error::runtime("unknown runtime member type")),
    })
}

/// An enum member of 1 to `MAX_DECLARED` distinct variant names of 1 to `MAX_DECLARED` bytes.
fn enum_type(variants: &Table) -> Result<RuntimeType> {
    if !(1..=MAX_DECLARED).contains(&variants.raw_len()) {
        return Err(Error::runtime("invalid enum variant count"));
    }
    let mut names: Vec<String> = Vec::with_capacity(variants.raw_len());
    for slot in 1..=variants.raw_len() {
        let name: String = variants.raw_get(slot)?;
        if name.is_empty() || name.len() > MAX_DECLARED || names.contains(&name) {
            return Err(Error::runtime("invalid or repeated enum variant"));
        }
        names.push(name);
    }
    Ok(RuntimeType::Enum(names))
}

impl Declared {
    /// Register an ordered sequence of {name, type} pairs with natural alignment.
    pub(super) fn declare(
        world: &mut World,
        name: &str,
        members: Table,
        policy: &str,
    ) -> Result<Self> {
        let storage = match policy {
            "dense" => Storage::Dense,
            "sparse" => Storage::Sparse,
            _ => return Err(Error::runtime("expected dense or sparse")),
        };
        if name.is_empty()
            || name.len() > MAX_DECLARED
            || !(1..=MAX_DECLARED).contains(&members.raw_len())
        {
            return Err(Error::runtime("invalid record name or member count"));
        }
        let mut fields = Vec::with_capacity(members.raw_len());
        let mut size = 0usize;
        let mut align = 1;
        for slot in 1..=members.raw_len() {
            let member: Table = members.raw_get(slot)?;
            let field: String = member.raw_get(1)?;
            if field.is_empty() || field.len() > MAX_DECLARED {
                return Err(Error::runtime("invalid field name"));
            }
            let kind = member_type(member.raw_get(2)?)?;
            let (width, alignment) = kind.leaf_layout().expect("a member type is a leaf");
            let offset = size.next_multiple_of(alignment);
            fields.push(RuntimeField {
                name: field,
                offset,
                kind,
            });
            size = offset + width;
            align = align.max(alignment);
        }
        let schema = RuntimeSchema {
            size: size.next_multiple_of(align),
            align,
            root: RuntimeType::Struct(fields),
        };
        let id = world
            .reflect_dynamic_in(name, schema, storage)
            .map_err(Error::external)?;
        Ok(Self { id })
    }

    /// The record value of named initial values, each converted by its member's kind as a field
    /// write converts it. Members the table leaves out take their absent value when the value is
    /// inserted: zero, an empty string, no entity or the first variant. A Luau table holds no
    /// `nil`, so an entity member is none by being left out.
    pub(super) fn initial(
        &self,
        world: &World,
        scene: &Scene,
        initial: Option<Table>,
    ) -> Result<DynValue> {
        let mut members = Vec::new();
        let Some(table) = initial else {
            return Ok(DynValue::Struct(members));
        };
        let schema = world
            .schema(self.id)
            .ok_or_else(|| Error::runtime("record of another world"))?;
        let Kind::Struct(fields) = &schema.nodes[0] else {
            unreachable!("a declared record is a struct")
        };
        for pair in table.pairs::<Value, Value>() {
            let (name, value) = pair?;
            let Value::String(name) = name else {
                return Err(Error::runtime("initializer field name must be a string"));
            };
            let name = name.to_str()?.to_owned();
            let field = fields
                .iter()
                .find(|f| f.name == name)
                .ok_or_else(|| Error::runtime("unknown initializer field"))?;
            // An entity member is an option of an entity; its value converts as an entity.
            let kind = match &schema.nodes[field.node] {
                Kind::Option(inner) => &schema.nodes[*inner],
                kind => kind,
            };
            members.push((name, convert(kind, scene, value)?));
        }
        Ok(DynValue::Struct(members))
    }
}
