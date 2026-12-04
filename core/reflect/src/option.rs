//! Values that may be absent: a presence tag, then the payload when present.

use super::{
    Decoder, Encoder, EntityMapper, Kind, MapKey, PathStep, Reflect, Result, SchemaBuilder, Value,
};
use crate::Entity;

impl<T: Reflect> Reflect for Option<T> {
    fn describe(builder: &mut SchemaBuilder) -> Kind {
        Kind::Option(builder.node::<T>())
    }

    fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
        match self {
            None => {
                out.raw(&[0]);
                Ok(())
            }
            Some(value) => {
                out.raw(&[1]);
                out.item(value)
            }
        }
    }

    fn decode(input: &mut Decoder<'_, '_>, node: usize) -> Result<Self> {
        match input.option(node)? {
            None => Ok(None),
            Some(payload) => input.item(payload).map(Some),
        }
    }

    fn missing() -> Result<Self> {
        Ok(None)
    }

    /// `Value::None` when empty, else the payload's leaf.
    fn leaf(&self) -> Option<Value<'_>> {
        match self {
            None => Some(Value::None),
            Some(value) => value.leaf(),
        }
    }

    /// `Value::None` empties the option. Any other leaf assigns the payload, or builds one with
    /// [`Reflect::from_leaf`] when the option is empty.
    fn assign(&mut self, value: Value<'_>) -> bool {
        match (self.as_mut(), value) {
            (_, Value::None) => {
                *self = None;
                true
            }
            (Some(payload), value) => payload.assign(value),
            (None, value) => match T::from_leaf(value) {
                Some(built) => {
                    *self = Some(built);
                    true
                }
                None => false,
            },
        }
    }

    fn child(&self, step: &PathStep) -> Option<&dyn Reflect> {
        self.as_ref()?.child(step)
    }

    fn child_mut(&mut self, step: &PathStep) -> Option<&mut dyn Reflect> {
        self.as_mut()?.child_mut(step)
    }

    /// The payload's count; an empty option has none.
    fn count(&self) -> Option<usize> {
        self.as_ref()?.count()
    }

    /// The payload's keys; an empty option has none.
    fn keys(&self) -> Option<Vec<MapKey>> {
        self.as_ref()?.keys()
    }

    /// Removes from the payload; an empty option refuses.
    fn list_remove(&mut self, index: usize) -> bool {
        self.as_mut().is_some_and(|v| v.list_remove(index))
    }

    /// Removes from the payload; an empty option refuses.
    fn map_remove(&mut self, key: &MapKey) -> bool {
        self.as_mut().is_some_and(|v| v.map_remove(key))
    }

    /// Clears the payload; an empty option refuses.
    fn clear(&mut self) -> bool {
        self.as_mut().is_some_and(|v| v.clear())
    }

    fn remap(&mut self, map: &dyn Fn(Entity) -> Entity) -> Result<()> {
        EntityMapper::apply(self, map)
    }

    fn remap_with(&mut self, mapper: &EntityMapper<'_>) -> Result<()> {
        match self {
            Some(value) => mapper.visit(value),
            None => Ok(()),
        }
    }
}
