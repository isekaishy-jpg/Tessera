//! Safe conversions between Rust scalars and logical wire values.

use super::{
    Decoder, Encoder, Kind, NativeField, NodeInfo, PathStep, Reflect, Result, SchemaBuilder, Value,
    error,
};
use crate::Entity;
use std::borrow::Cow;
use std::mem::offset_of;
use tessera_math::{DVec3, Quat, Vec3, WorldTransform};

/// Project, assign and default a copyable scalar.
macro_rules! scalar_access {
    ($kind:ident) => {
        #[inline]
        fn native_field(path: &[PathStep]) -> Option<NativeField> {
            path.is_empty().then_some(NativeField {
                offset: 0,
                size: size_of::<Self>(),
            })
        }

        fn describe(_: &mut SchemaBuilder) -> Kind {
            Kind::$kind
        }

        #[inline]
        fn missing() -> Result<Self> {
            Ok(Self::default())
        }

        #[inline]
        fn leaf(&self) -> Option<Value<'_>> {
            Some(Value::$kind(*self))
        }

        #[inline]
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

            #[inline]
            fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
                out.raw(&self.to_le_bytes());
                Ok(())
            }

            #[inline]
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

    #[inline]
    fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
        out.raw(&[u8::from(*self)]);
        Ok(())
    }

    #[inline]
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

    #[inline]
    fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
        out.count(self.len())?;
        out.raw(self.as_bytes());
        Ok(())
    }

    #[inline]
    fn decode(input: &mut Decoder<'_, '_>, _: usize) -> Result<Self> {
        Ok(input.string()?.to_owned())
    }

    #[inline]
    fn missing() -> Result<Self> {
        Ok(String::new())
    }

    #[inline]
    fn leaf(&self) -> Option<Value<'_>> {
        Some(Value::String(self))
    }

    #[inline]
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

    #[inline]
    fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
        let id = (out.ids)(*self).ok_or_else(|| error("unresolved entity reference"))?;
        out.raw(&id.to_le_bytes());
        Ok(())
    }

    #[inline]
    fn decode(input: &mut Decoder<'_, '_>, _: usize) -> Result<Self> {
        input.entity()
    }

    /// An entity has no missing value, so only an entity leaf builds one.
    #[inline]
    fn from_leaf(value: Value<'_>) -> Option<Self> {
        match value {
            Value::Entity(e) => Some(e),
            _ => None,
        }
    }

    #[inline]
    fn leaf(&self) -> Option<Value<'_>> {
        Some(Value::Entity(*self))
    }

    #[inline]
    fn assign(&mut self, v: Value<'_>) -> bool {
        if let Value::Entity(e) = v {
            *self = e;
            true
        } else {
            false
        }
    }

    #[inline]
    fn remap(&mut self, map: &dyn Fn(Entity) -> Entity) -> Result<()> {
        *self = map(*self);
        Ok(())
    }
}

/// Fixed float vectors retain their distinct logical type when saved.
macro_rules! vector {
    ($ty:ident, $element:ty, $n:literal) => {
        impl Reflect for $ty {
            #[inline]
            fn native_field(path: &[PathStep]) -> Option<NativeField> {
                path.is_empty().then_some(NativeField {
                    offset: 0,
                    size: size_of::<Self>(),
                })
            }

            fn describe(_: &mut SchemaBuilder) -> Kind {
                Kind::$ty
            }

            #[inline]
            fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
                for v in self.to_array() {
                    out.raw(&v.to_le_bytes());
                }
                Ok(())
            }

            #[inline]
            fn decode(input: &mut Decoder<'_, '_>, _: usize) -> Result<Self> {
                const WIDTH: usize = size_of::<$element>();
                let bytes = input.take(WIDTH * $n)?;
                Ok(Self::from_array(std::array::from_fn(|i| {
                    <$element>::from_le_bytes(bytes[i * WIDTH..(i + 1) * WIDTH].try_into().unwrap())
                })))
            }

            #[inline]
            fn missing() -> Result<Self> {
                Ok(Self::default())
            }

            #[inline]
            fn leaf(&self) -> Option<Value<'_>> {
                Some(Value::$ty(self.to_array()))
            }

            #[inline]
            fn assign(&mut self, value: Value<'_>) -> bool {
                if let Value::$ty(v) = value {
                    *self = Self::from_array(v);
                    true
                } else {
                    false
                }
            }
        }
    };
}

vector!(Vec3, f32, 3);
vector!(DVec3, f64, 3);
vector!(Quat, f32, 4);

/// Script name of [`WorldTransform`].
static WORLD_TRANSFORM_INFO: NodeInfo = NodeInfo {
    name: Cow::Borrowed("WorldTransform"),
    ..NodeInfo::EMPTY
};

/// A struct of its three members. Members absent from saved or constructed data take the
/// identity's values.
impl Reflect for WorldTransform {
    fn info() -> &'static NodeInfo {
        &WORLD_TRANSFORM_INFO
    }

    fn describe(builder: &mut SchemaBuilder) -> Kind {
        Kind::Struct(vec![
            builder.field::<DVec3>("translation"),
            builder.field::<Quat>("rotation"),
            builder.field::<Vec3>("scale"),
        ])
    }

    fn native_field(path: &[PathStep]) -> Option<NativeField> {
        let (PathStep::Field(i), tail) = path.split_first()? else {
            return None;
        };
        let (offset, mut leaf) = match i {
            0 => (offset_of!(Self, translation), DVec3::native_field(tail)?),
            1 => (offset_of!(Self, rotation), Quat::native_field(tail)?),
            2 => (offset_of!(Self, scale), Vec3::native_field(tail)?),
            _ => return None,
        };
        leaf.offset += offset;
        Some(leaf)
    }

    fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
        out.item(&self.translation)?;
        out.item(&self.rotation)?;
        out.item(&self.scale)
    }

    fn decode(input: &mut Decoder<'_, '_>, node: usize) -> Result<Self> {
        let identity = Self::IDENTITY;
        let mut value = identity;
        input.fields(node, |input, index, child| {
            match index {
                0 => value.translation = input.member(child, || Ok(identity.translation))?,
                1 => value.rotation = input.member(child, || Ok(identity.rotation))?,
                _ => value.scale = input.member(child, || Ok(identity.scale))?,
            }
            Ok(())
        })?;
        Ok(value)
    }

    fn missing() -> Result<Self> {
        Ok(Self::IDENTITY)
    }

    fn child(&self, step: &PathStep) -> Option<&dyn Reflect> {
        match step {
            PathStep::Field(0) => Some(&self.translation),
            PathStep::Field(1) => Some(&self.rotation),
            PathStep::Field(2) => Some(&self.scale),
            _ => None,
        }
    }

    fn child_mut(&mut self, step: &PathStep) -> Option<&mut dyn Reflect> {
        match step {
            PathStep::Field(0) => Some(&mut self.translation),
            PathStep::Field(1) => Some(&mut self.rotation),
            PathStep::Field(2) => Some(&mut self.scale),
            _ => None,
        }
    }
}
