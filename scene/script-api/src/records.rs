//! Ordered record declarations and initialization before publication to a live world.

use crate::values::{axes, number, signed32, unsigned32, unsigned64};
use tessera_ecs::{ComponentId, Storage, World};
use tessera_luau::mlua::{Table, Value};
use tessera_luau::{Error, Result};
use tessera_reflect::{RuntimeField, RuntimeSchema, RuntimeType};

/// Longest record or field name, in bytes, and the most members one record declares.
const MAX_DECLARED: usize = 256;

/// World-qualified runtime descriptor and its validated script-visible declaration.
pub(super) struct Record {
    /// Destination descriptor.
    pub(super) id: ComponentId,
    /// Byte positions and scalar types for initialization.
    schema: RuntimeSchema,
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
            .reflect_dynamic_in(name, schema.clone(), storage)
            .map_err(Error::external)?;
        Ok(Self { id, schema })
    }

    /// Assemble and check named initial values before attaching or replacing the component.
    pub(super) fn bytes(&self, initial: Option<Table>) -> Result<Vec<u8>> {
        let mut bytes = vec![0; self.schema.size];
        let Some(table) = initial else {
            return Ok(bytes);
        };
        let RuntimeType::Struct(fields) = &self.schema.root else {
            unreachable!()
        };
        for pair in table.pairs::<Value, Value>() {
            let (name, value) = pair?;
            let Value::String(name) = name else {
                return Err(Error::runtime("initializer field name must be a string"));
            };
            let name = name.to_str()?;
            let field = fields
                .iter()
                .find(|f| f.name == name.as_ref())
                .ok_or_else(|| Error::runtime("unknown initializer field"))?;
            let out = &mut bytes[field.offset..];
            match (&field.kind, value) {
                (RuntimeType::Bool, Value::Boolean(v)) => out[0] = u8::from(v),
                (RuntimeType::U32, v) => out[..4].copy_from_slice(&unsigned32(&v)?.to_le_bytes()),
                (RuntimeType::I32, v) => out[..4].copy_from_slice(&signed32(&v)?.to_le_bytes()),
                (RuntimeType::U64, v) => out[..8].copy_from_slice(&unsigned64(&v)?.to_le_bytes()),
                (RuntimeType::F32, v) => {
                    out[..4].copy_from_slice(&(number(&v)? as f32).to_le_bytes())
                }
                (RuntimeType::F64, v) => out[..8].copy_from_slice(&number(&v)?.to_le_bytes()),
                (RuntimeType::Vec3, Value::Vector(v)) => {
                    for (i, n) in [v.x(), v.y(), v.z()].into_iter().enumerate() {
                        out[i * 4..i * 4 + 4].copy_from_slice(&n.to_le_bytes());
                    }
                }
                (RuntimeType::Quat, Value::Table(v)) => {
                    for (i, n) in axes(&v)?.into_iter().enumerate() {
                        out[i * 4..i * 4 + 4].copy_from_slice(&n.to_le_bytes());
                    }
                }
                _ => return Err(Error::runtime("incompatible initializer")),
            }
        }
        Ok(bytes)
    }
}
