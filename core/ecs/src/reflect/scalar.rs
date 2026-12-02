//! Safe conversions between Rust scalars and logical wire values.

use super::{
    Decoder, Encoder, Kind, NativeField, PathStep, Reflect, Result, SchemaBuilder, Value, error,
};
use crate::Entity;

/// Three single-precision axes.
#[repr(transparent)]
#[cfg_attr(feature = "plain-data", derive(bytemuck::Pod, bytemuck::Zeroable))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3(pub [f32; 3]);

/// Quaternion components in x, y, z, w order.
#[repr(transparent)]
#[cfg_attr(feature = "plain-data", derive(bytemuck::Pod, bytemuck::Zeroable))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quat(pub [f32; 4]);

impl Default for Quat {
    fn default() -> Self {
        Self([0., 0., 0., 1.])
    }
}

/// Project, assign and default a copyable scalar.
macro_rules! scalar_access {
    ($kind:ident) => {
        fn native_field(path: &[PathStep]) -> Option<NativeField> {
            path.is_empty().then_some(NativeField {
                offset: 0,
                size: size_of::<Self>(),
            })
        }

        fn describe(_: &mut SchemaBuilder) -> Kind {
            Kind::$kind
        }

        fn missing() -> Result<Self> {
            Ok(Self::default())
        }

        fn leaf(&self) -> Option<Value<'_>> {
            Some(Value::$kind(*self))
        }

        fn assign(&mut self, value: Value<'_>) -> bool {
            if let Value::$kind(v) = value {
                *self = v;
                true
            } else {
                false
            }
        }
    };
}

/// Fixed-width integers and IEEE floats use their standardized byte conversions.
macro_rules! number {
    ($ty:ty, $kind:ident) => {
        impl Reflect for $ty {
            scalar_access!($kind);

            fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
                out.raw(&self.to_le_bytes());
                Ok(())
            }

            fn decode(input: &mut Decoder<'_, '_>, _: usize) -> Result<Self> {
                Ok(Self::from_le_bytes(
                    input.take(size_of::<Self>())?.try_into().unwrap(),
                ))
            }
        }
    };
}

number!(u32, U32);
number!(i32, I32);
number!(u64, U64);
number!(f32, F32);
number!(f64, F64);

impl Reflect for bool {
    scalar_access!(Bool);

    fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
        out.raw(&[u8::from(*self)]);
        Ok(())
    }

    fn decode(input: &mut Decoder<'_, '_>, _: usize) -> Result<Self> {
        match input.take(1)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(error("invalid boolean")),
        }
    }
}

impl Reflect for String {
    fn describe(_: &mut SchemaBuilder) -> Kind {
        Kind::String
    }

    fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
        out.count(self.len())?;
        out.raw(self.as_bytes());
        Ok(())
    }

    fn decode(input: &mut Decoder<'_, '_>, _: usize) -> Result<Self> {
        Ok(input.string()?.to_owned())
    }

    fn missing() -> Result<Self> {
        Ok(String::new())
    }

    fn leaf(&self) -> Option<Value<'_>> {
        Some(Value::String(self))
    }

    fn assign(&mut self, v: Value<'_>) -> bool {
        if let Value::String(text) = v {
            self.clear();
            self.push_str(text);
            true
        } else {
            false
        }
    }
}

impl Reflect for Entity {
    fn describe(_: &mut SchemaBuilder) -> Kind {
        Kind::Entity
    }

    fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
        let id = (out.ids)(*self).ok_or_else(|| error("unresolved entity reference"))?;
        out.raw(&id.get().to_le_bytes());
        Ok(())
    }

    fn decode(input: &mut Decoder<'_, '_>, _: usize) -> Result<Self> {
        input.entity()
    }

    fn leaf(&self) -> Option<Value<'_>> {
        Some(Value::Entity(*self))
    }

    fn assign(&mut self, v: Value<'_>) -> bool {
        if let Value::Entity(e) = v {
            *self = e;
            true
        } else {
            false
        }
    }

    fn remap(&mut self, map: &dyn Fn(Entity) -> Entity) -> Result<()> {
        *self = map(*self);
        Ok(())
    }
}

/// Fixed float vectors retain their distinct logical type when saved.
macro_rules! vector {
    ($ty:ident, $n:literal) => {
        impl Reflect for $ty {
            fn native_field(path: &[PathStep]) -> Option<NativeField> {
                path.is_empty().then_some(NativeField {
                    offset: 0,
                    size: size_of::<Self>(),
                })
            }

            fn describe(_: &mut SchemaBuilder) -> Kind {
                Kind::$ty
            }

            fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
                for v in self.0 {
                    out.raw(&v.to_le_bytes());
                }
                Ok(())
            }

            fn decode(input: &mut Decoder<'_, '_>, _: usize) -> Result<Self> {
                let bytes = input.take(4 * $n)?;
                Ok(Self(std::array::from_fn(|i| {
                    f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
                })))
            }

            fn missing() -> Result<Self> {
                Ok(Self::default())
            }

            fn leaf(&self) -> Option<Value<'_>> {
                Some(Value::$ty(self.0))
            }

            fn assign(&mut self, value: Value<'_>) -> bool {
                if let Value::$ty(v) = value {
                    self.0 = v;
                    true
                } else {
                    false
                }
            }
        }
    };
}

vector!(Vec3, 3);
vector!(Quat, 4);
