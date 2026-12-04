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
pub(super) struct Record {
    /// Destination descriptor.
    pub(super) id: ComponentId,
}

impl Record {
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
            let ty: String = member.raw_get(2)?;
            let (kind, width, alignment) = match ty.as_str() {
                "bool" => (RuntimeType::Bool, 1, 1),
                "u32" => (RuntimeType::U32, 4, 4),
                "i32" => (RuntimeType::I32, 4, 4),
                "u64" => (RuntimeType::U64, 8, 8),
                "f32" => (RuntimeType::F32, 4, 4),
                "f64" => (RuntimeType::F64, 8, 8),
                "vec3" => (RuntimeType::Vec3, 12, 4),
                "quat" => (RuntimeType::Quat, 16, 4),
                _ => return Err(Error::runtime("unknown runtime scalar type")),
            };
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
    /// write converts it. Members the table leaves out take zero bytes when the value is inserted.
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
            let value = convert(&schema.nodes[field.node], scene, value)?;
            members.push((name, value));
        }
        Ok(DynValue::Struct(members))
    }
}
