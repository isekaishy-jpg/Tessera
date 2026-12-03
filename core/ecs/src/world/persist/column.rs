//! Concrete values remain typed from decoding through final-world publication.

use super::{Codec, DENSE_TAG, Pending, RESOURCE_TAG, ResourceMap, SPARSE_TAG, TOGGLE_TAG};
use crate::reflect::{Decoder, Encoder, Planned, Result, VariantAliases, error};
use crate::{Component, Entity, Reflect, Schema, Storage, Uid, World};
use std::any::{Any, TypeId};
use std::sync::Arc;

/// Most rows reserved before decoding. A larger untrusted count grows as rows decode.
const MAX_RESERVED_ROWS: usize = 4096;

/// Component values in ascending entity-directory order.
struct Column<T>(Vec<(usize, T)>);

impl<T: Component> Pending for Column<T> {
    fn shapes(&mut self, world: &mut World, shapes: &mut [u32]) {
        if T::STORAGE != Storage::Dense {
            return;
        }
        let id = world.registry.find::<T>().unwrap().index as usize;
        let mut last = None;
        for &(i, _) in &self.0 {
            let from = shapes[i];
            let to = match last {
                Some((prev, to)) if prev == from => to,
                _ => {
                    let to = world.tables.edge(from, id, world.change_tick);
                    last = Some((from, to));
                    to
                }
            };
            shapes[i] = to;
        }
    }

    fn publish(
        self: Box<Self>,
        w: &mut World,
        entities: &[Entity],
        shapes: &[u32],
    ) -> Option<Box<dyn Any + Send + Sync>> {
        let id = w.registry.find::<T>().unwrap().index as usize;
        for (i, value) in self.0 {
            w.push_value(entities[i], shapes[i], id, value);
        }
        None
    }
}

/// Bind the generic functions for one stored type.
pub(super) fn component<T: Reflect + Component>(
    schema: Arc<Schema>,
    aliases: VariantAliases,
) -> Codec {
    let tag = match T::STORAGE {
        Storage::Dense => DENSE_TAG,
        Storage::Sparse => SPARSE_TAG,
        Storage::Toggle => TOGGLE_TAG,
    };
    Codec {
        resource_map: None,
        ty: TypeId::of::<T>(),
        tag,
        schema,
        aliases,
        save: save_column::<T>,
        stage: stage_column::<T>,
    }
}

/// Emit only rows which own a value, retaining sorted entity ordinals.
fn save_column<T: Reflect + Component>(
    w: &World,
    rows: &[(Uid, Entity)],
    out: &mut Encoder<'_>,
) -> Result<usize> {
    let mut count = 0;
    for (i, &(_, entity)) in rows.iter().enumerate() {
        if let Some(value) = w.get::<T>(entity) {
            out.count(i)?;
            value.encode(out)?;
            count += 1;
        }
    }
    Ok(count)
}

/// Decode each row exactly once; malformed ordinals cannot overwrite a staged value.
fn stage_column<T: Reflect + Component>(
    n: usize,
    records: usize,
    input: &mut Decoder<'_, '_>,
) -> Result<Box<dyn Pending>> {
    if records > n || records > input.remaining().len() / 4 {
        return Err(error("invalid column length"));
    }
    let mut entries = Vec::with_capacity(records.min(MAX_RESERVED_ROWS));
    let mut previous = None;
    for _ in 0..records {
        let i = input.count()?;
        if i >= n || previous.is_some_and(|p| p >= i) {
            return Err(error("invalid component owner"));
        }
        entries.push((i, T::decode(input, 0)?));
        previous = Some(i);
    }
    Ok(Box::new(Column(entries)))
}

/// A decoded singleton with a known destination type.
struct Singleton<T>(T);

impl<T: Reflect> Pending for Singleton<T> {
    fn publish(
        self: Box<Self>,
        w: &mut World,
        _: &[Entity],
        _: &[u32],
    ) -> Option<Box<dyn Any + Send + Sync>> {
        w.resources.insert(TypeId::of::<T>(), Box::new(self.0))
    }
}

/// Bind a singleton using the same logical value schema as a component.
pub(super) fn resource<T: Reflect>() -> Codec {
    let Planned {
        schema,
        references: refs,
        aliases,
        ..
    } = Schema::planned::<T>();
    let resource_map = refs.contains::<T>().then(|| -> ResourceMap {
        Arc::new(move |v, map| v.downcast_mut::<T>().unwrap().remap_with(&refs.bind(map)))
    });
    Codec {
        resource_map,
        ty: TypeId::of::<T>(),
        tag: RESOURCE_TAG,
        schema: Arc::new(schema),
        aliases,
        save: |w, _, out| match w.resource::<T>() {
            Some(value) => {
                value.encode(out)?;
                Ok(1)
            }
            None => Ok(0),
        },
        stage: |_, records, input| {
            if records != 1 {
                return Err(error("invalid resource count"));
            }
            Ok(Box::new(Singleton(T::decode(input, 0)?)))
        },
    }
}
