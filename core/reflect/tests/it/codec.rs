//! Shared helpers: save and load through the portable codec, entities, path reads.

use std::any::{Any, TypeId};
use std::sync::OnceLock;
use tessera_ids::WorldId;
use tessera_reflect::{
    DecodeContext, DecodePlan, Decoder, Encoder, Entity, FieldPath, Reflect, Result, Schema, Value,
};

/// A context without resources.
pub struct NoContext;

impl DecodeContext for NoContext {
    fn resource(&self, _: TypeId) -> Option<&dyn Any> {
        None
    }
}

/// The schema and bytes `value` saves as. Entity-free values only.
pub fn save<T: Reflect>(value: &T) -> (Schema, Vec<u8>) {
    let mut bytes = Vec::new();
    value
        .encode(&mut Encoder::new(&mut bytes, &|_| None))
        .unwrap();
    (Schema::of::<T>(), bytes)
}

/// Load saved bytes into `T`, evolving the saved schema to `T`'s. Every byte must be read.
pub fn load<T: Reflect>((schema, bytes): (Schema, Vec<u8>)) -> Result<T> {
    let planned = Schema::planned::<T>();
    let plan = DecodePlan::new(schema, &planned.schema, &planned.aliases)?;
    let mut input = Decoder::new(&bytes, &plan, &|_| None, &NoContext);
    let value = input.item(0)?;
    assert!(input.remaining().is_empty(), "unread bytes");
    Ok(value)
}

/// Entity `index` of one test world.
pub fn entity(index: u32) -> Entity {
    static WORLD: OnceLock<WorldId> = OnceLock::new();
    Entity::new(*WORLD.get_or_init(WorldId::issue), index, 0)
}

/// The value `path` selects in `value`, or `None` where a step finds nothing.
pub fn get<'a>(value: &'a dyn Reflect, path: &FieldPath) -> Option<&'a dyn Reflect> {
    path.steps()
        .iter()
        .try_fold(value, |value, step| value.child(step))
}

/// The leaf `path` selects in `value`.
pub fn leaf<'a>(value: &'a dyn Reflect, path: &FieldPath) -> Option<Value<'a>> {
    get(value, path)?.leaf()
}

/// Write `leaf` at `path` in `value`; whether the value took it.
pub fn write(value: &mut dyn Reflect, path: &FieldPath, leaf: Value<'_>) -> bool {
    let mut target = Some(value);
    for step in path.steps() {
        target = target.and_then(|value| value.child_mut(step));
    }
    target.is_some_and(|value| value.assign(leaf))
}
