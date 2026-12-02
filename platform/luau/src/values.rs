//! Lossless integers and checked conversions between reflection leaves and Luau values.

use crate::Scene;
use mlua::{Error, Lua, Result, Table, Value, Vector};
use tessera_ecs::reflect::Kind;
use tessera_ecs::{Entity, FieldHandle, Value as Leaf, World};

/// Largest integer through which every integer is exact in a Luau number (an `f64`).
pub(super) const MAX_EXACT: u64 = (1 << 53) - 1;

/// The error for a granted field the selected row does not hold.
pub(super) fn unavailable() -> Error {
    Error::runtime("field unavailable")
}

/// Read a number without string coercion.
pub(super) fn number(v: &Value) -> Result<f64> {
    match v {
        Value::Integer(i) => Ok(*i as f64),
        Value::Number(n) => Ok(*n),
        _ => Err(Error::runtime("expected number")),
    }
}

/// Validate an integer within caller-supplied inclusive bounds.
fn exact(v: &Value, low: f64, high: f64) -> Result<f64> {
    let n = number(v)?;
    if n.fract() == 0. && (low..=high).contains(&n) {
        Ok(n)
    } else {
        Err(Error::runtime("integer out of range"))
    }
}

/// Decode an integral number within `u32`.
pub(super) fn unsigned32(v: &Value) -> Result<u32> {
    Ok(exact(v, 0., f64::from(u32::MAX))? as u32)
}

/// Decode an integral number within `i32`.
pub(super) fn signed32(v: &Value) -> Result<i32> {
    Ok(exact(v, f64::from(i32::MIN), f64::from(i32::MAX))? as i32)
}

/// Decode wide values from decimal strings or exactly representable numeric integers.
pub(super) fn unsigned64(v: &Value) -> Result<u64> {
    if let Value::String(s) = v {
        return s.to_str()?.parse().map_err(Error::external);
    }
    Ok(exact(v, 0., MAX_EXACT as f64)? as u64)
}

/// Read four named-order quaternion axes without running Lua metamethods.
pub(super) fn axes(t: &Table) -> Result<[f32; 4]> {
    if t.raw_len() != 4 {
        return Err(Error::runtime("expected four quaternion axes"));
    }
    let mut out = [0.; 4];
    for (i, item) in out.iter_mut().enumerate() {
        *item = number(&t.raw_get(i + 1)?)? as f32;
    }
    Ok(out)
}

/// Convert a world leaf to an owned Lua value before releasing its world borrow.
pub(super) fn encode(lua: &Lua, scene: &Scene, value: Leaf<'_>) -> Result<Value> {
    Ok(match value {
        Leaf::Bool(v) => Value::Boolean(v),
        Leaf::U32(v) => Value::Number(f64::from(v)),
        Leaf::I32(v) => Value::Number(f64::from(v)),
        Leaf::U64(v) if v <= MAX_EXACT => Value::Number(v as f64),
        Leaf::U64(v) => Value::String(lua.create_string(v.to_string())?),
        Leaf::F32(v) => Value::Number(f64::from(v)),
        Leaf::F64(v) => Value::Number(v),
        Leaf::String(v) | Leaf::Enum(v) => Value::String(lua.create_string(v)?),
        Leaf::Vec3([x, y, z]) => Value::Vector(Vector::new(x, y, z)),
        Leaf::Quat(v) => Value::Table(lua.create_sequence_from(v)?),
        Leaf::Entity(v) => Value::Number(scene.token(v)?),
    })
}

/// Assign a Luau value through the owner's checked and tracked field projection.
pub(super) fn assign(
    world: &mut World,
    scene: &Scene,
    e: Entity,
    field: &FieldHandle,
    value: Value,
) -> Result<()> {
    let text;
    let v = match (field.kind(), value) {
        (Kind::Bool, Value::Boolean(v)) => Leaf::Bool(v),
        (Kind::U32, v) => Leaf::U32(unsigned32(&v)?),
        (Kind::I32, v) => Leaf::I32(signed32(&v)?),
        (Kind::U64, v) => Leaf::U64(unsigned64(&v)?),
        (Kind::F32, v) => Leaf::F32(number(&v)? as f32),
        (Kind::F64, v) => Leaf::F64(number(&v)?),
        (Kind::Vec3, Value::Vector(v)) => Leaf::Vec3([v.x(), v.y(), v.z()]),
        (Kind::Quat, Value::Table(v)) => Leaf::Quat(axes(&v)?),
        (Kind::String, Value::String(v)) => {
            text = v.to_str()?;
            Leaf::String(&text)
        }
        (Kind::Enum(_), Value::String(v)) => {
            text = v.to_str()?;
            Leaf::Enum(&text)
        }
        (Kind::Entity, v) => Leaf::Entity(scene.entity(number(&v)?)?),
        _ => return Err(Error::runtime("incompatible field value")),
    };
    world.write(e, field, v).map_err(Error::external)
}
