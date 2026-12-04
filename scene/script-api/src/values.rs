//! Lossless integers and checked conversions between reflection leaves and Luau values.

use crate::Scene;
use crate::scene::FieldGrant;
use tessera_ecs::World;
use tessera_ids::Entity;
use tessera_luau::mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value, Vector};
use tessera_luau::{Error, MAX_EXACT_INTEGER, Result};
use tessera_reflect::{DynValue, Kind, Value as Leaf};

/// An `opaque` integer field's value. Scripts compare and store it but never see a number. It
/// holds the integer itself, so values read from fields of different integer types compare by
/// value and write into any opaque field whose type holds them.
#[derive(Clone, Copy)]
struct Opaque(i128);

impl Opaque {
    /// The value of an integer leaf; `None` for any other leaf.
    fn of(leaf: Leaf<'_>) -> Option<Self> {
        Some(Self(match leaf {
            Leaf::U32(v) => i128::from(v),
            Leaf::I32(v) => i128::from(v),
            Leaf::U64(v) => i128::from(v),
            _ => return None,
        }))
    }

    /// The value as a leaf of the integer `kind`, when `kind` holds it.
    fn leaf(self, kind: &Kind) -> Result<Leaf<'static>> {
        let leaf = match kind {
            Kind::U32 => u32::try_from(self.0).ok().map(Leaf::U32),
            Kind::I32 => i32::try_from(self.0).ok().map(Leaf::I32),
            Kind::U64 => u64::try_from(self.0).ok().map(Leaf::U64),
            _ => None,
        };
        leaf.ok_or_else(|| Error::runtime("opaque value out of range for the field"))
    }
}

impl UserData for Opaque {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::Eq, |_, this, other: Value| {
            Ok(match other {
                Value::UserData(other) => other.borrow::<Self>().is_ok_and(|o| o.0 == this.0),
                _ => false,
            })
        });
        methods.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(this.0.to_string()));
    }
}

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

/// Decode an integral number up to [`MAX_EXACT_INTEGER`], the largest a Luau number holds
/// exactly.
pub(super) fn unsigned64(v: &Value) -> Result<u64> {
    Ok(exact(v, 0., MAX_EXACT_INTEGER as f64)? as u64)
}

/// Read `N` ordered numbers without running Lua metamethods.
fn numbers<const N: usize>(t: &Table) -> Result<[f64; N]> {
    if t.raw_len() != N {
        return Err(Error::runtime(format!("expected {N} numbers")));
    }
    let mut out = [0.; N];
    for (i, item) in out.iter_mut().enumerate() {
        *item = number(&t.raw_get(i + 1)?)?;
    }
    Ok(out)
}

/// Read four named-order quaternion axes without running Lua metamethods.
pub(super) fn axes(t: &Table) -> Result<[f32; 4]> {
    Ok(numbers::<4>(t)?.map(|v| v as f32))
}

/// Convert a world leaf to an owned Lua value before releasing its world borrow. An integer
/// leaf of an `opaque` grant crosses as an opaque value; a `u64` above [`MAX_EXACT_INTEGER`]
/// raises an error naming the field path.
pub(super) fn encode(
    lua: &Lua,
    scene: &Scene,
    grant: &FieldGrant,
    value: Leaf<'_>,
) -> Result<Value> {
    if let Some(opaque) = Opaque::of(value).filter(|_| grant.opaque) {
        return Ok(Value::UserData(lua.create_userdata(opaque)?));
    }
    Ok(match value {
        Leaf::None => Value::Nil,
        Leaf::Bool(v) => Value::Boolean(v),
        Leaf::U32(v) => Value::Number(f64::from(v)),
        Leaf::I32(v) => Value::Number(f64::from(v)),
        Leaf::U64(v) if v <= MAX_EXACT_INTEGER => Value::Number(v as f64),
        Leaf::U64(_) => {
            return Err(Error::runtime(format!(
                "{}: integer above 2^53 - 1; mark the field opaque",
                grant.handle.path().text()
            )));
        }
        Leaf::F32(v) => Value::Number(f64::from(v)),
        Leaf::F64(v) => Value::Number(v),
        Leaf::String(v) | Leaf::Enum(v) => Value::String(lua.create_string(v)?),
        Leaf::Vec3([x, y, z]) => Value::Vector(Vector::new(x, y, z)),
        Leaf::DVec3(v) => Value::Table(lua.create_sequence_from(v)?),
        Leaf::Quat(v) => Value::Table(lua.create_sequence_from(v)?),
        Leaf::Entity(v) => Value::Number(scene.token(v)?),
    })
}

/// Assign a Luau value through the owner's checked and tracked field projection. `nil` empties
/// an option field; other values convert by the kind behind the options. An `opaque` integer
/// field takes only an opaque value.
pub(super) fn assign(
    world: &mut World,
    scene: &Scene,
    e: Entity,
    grant: &FieldGrant,
    value: Value,
) -> Result<()> {
    let field = &grant.handle;
    let kind = field.path().inner_kind();
    let integer = matches!(kind, Kind::U32 | Kind::I32 | Kind::U64);
    let converted;
    let v = match value {
        Value::Nil if matches!(field.kind(), Kind::Option(_)) => Leaf::None,
        Value::UserData(v) if grant.opaque && integer => v.borrow::<Opaque>()?.leaf(kind)?,
        _ if grant.opaque && integer => {
            return Err(Error::runtime("opaque field takes an opaque value"));
        }
        value => {
            converted = convert(kind, scene, value)?;
            converted.as_leaf(kind, "").map_err(Error::external)?
        }
    };
    world.write(e, field, v).map_err(Error::external)
}

/// Convert a Luau value into the scalar of `kind` it writes, by the rules every field and record
/// member shares: integers integral and in range (`u64` up to [`MAX_EXACT_INTEGER`]), floats
/// from numbers, `Vec3` from a vector, `DVec3` and quaternions from ordered numbers, text and
/// enum names from strings, entities from row tokens of the selection.
pub(super) fn convert(kind: &Kind, scene: &Scene, value: Value) -> Result<DynValue> {
    Ok(match (kind, value) {
        (Kind::Bool, Value::Boolean(v)) => DynValue::Bool(v),
        (Kind::U32, v) => DynValue::U32(unsigned32(&v)?),
        (Kind::I32, v) => DynValue::I32(signed32(&v)?),
        (Kind::U64, v) => DynValue::U64(unsigned64(&v)?),
        (Kind::F32, v) => DynValue::F32(number(&v)? as f32),
        (Kind::F64, v) => DynValue::F64(number(&v)?),
        (Kind::Vec3, Value::Vector(v)) => DynValue::Vec3([v.x(), v.y(), v.z()]),
        (Kind::DVec3, Value::Table(v)) => DynValue::DVec3(numbers::<3>(&v)?),
        (Kind::Quat, Value::Table(v)) => DynValue::Quat(axes(&v)?),
        (Kind::String, Value::String(v)) => DynValue::String(v.to_str()?.to_owned()),
        (Kind::Enum(_), Value::String(v)) => DynValue::Enum(v.to_str()?.to_owned(), Vec::new()),
        (Kind::Entity, v) => DynValue::Entity(scene.entity(number(&v)?)?),
        _ => return Err(Error::runtime("incompatible field value")),
    })
}
