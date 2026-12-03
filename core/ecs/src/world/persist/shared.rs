//! Canonical dictionaries for table-shared logical values.

use super::{Codec, Pending, Role, SHARED_TAG};
use crate::reflect::{Decoder, Encoder, Planned, Reflect, Result, Schema, error};
use crate::shared::Pool;
use crate::{Entity, Shared, Uid, World};
use rustc_hash::{FxHashMap, FxHashSet};
use std::any::{Any, TypeId};
use std::hash::Hash;
use std::sync::Arc;

impl World {
    /// Save and load a shared component using its reflected logical value and stable name.
    pub fn persist_shared<T: Clone + Eq + Hash + Reflect>(&mut self) -> Result<()> {
        if self.has_codec::<T>(Role::Shared)? {
            return Ok(());
        }
        let Planned {
            schema,
            references: refs,
            aliases,
            ..
        } = Schema::planned::<T>();
        schema.validate()?;
        let id = self.register::<Shared<T>>().index as usize;
        self.reflection.shared.insert(id, T::stable_name().into());
        let pool = self
            .shared
            .entry(id)
            .or_insert_with(|| Box::new(Pool::<T>::new()));
        (pool.as_mut() as &mut dyn Any)
            .downcast_mut::<Pool<T>>()
            .unwrap()
            .reflect(refs);
        self.reflection.codecs.insert(
            (Role::Shared, T::stable_name().into()),
            Codec {
                resource_map: None,
                ty: TypeId::of::<T>(),
                tag: SHARED_TAG,
                schema: Arc::new(schema),
                aliases,
                save: save::<T>,
                stage: stage::<T>,
            },
        );
        Ok(())
    }
}

/// Values appear in first-owner UID order, independently of source interner numbering.
fn save<T: Clone + Eq + Hash + Reflect>(
    world: &World,
    rows: &[(Uid, Entity)],
    out: &mut Encoder<'_>,
) -> Result<usize> {
    let mut dictionary = Vec::new();
    let mut ordinals = FxHashMap::default();
    let mut owners = Vec::new();
    for (i, &(_, e)) in rows.iter().enumerate() {
        if let Some(value) = world.shared::<T>(e) {
            let ordinal = *ordinals.entry(value).or_insert_with(|| {
                dictionary.push(&value.0);
                dictionary.len() - 1
            });
            owners.push((i, ordinal));
        }
    }
    out.count(dictionary.len())?;
    for value in dictionary {
        out.item(value)?;
    }
    for &(row, value) in &owners {
        out.count(row)?;
        out.count(value)?;
    }
    Ok(owners.len())
}

/// Each decoded dictionary is held privately until the whole file is valid.
struct Group<T> {
    /// Shared values in file order.
    dictionary: Vec<T>,
    /// Entity and dictionary ordinals in ascending entity order.
    owners: Vec<(usize, usize)>,
}

impl<T: Clone + Eq + Hash + Reflect> Pending for Group<T> {
    fn shapes(&mut self, world: &mut World, shapes: &mut [u32]) {
        let keys: Vec<_> = self
            .dictionary
            .drain(..)
            .map(|v| world.intern_shared(Shared(v)))
            .collect();
        let mut edges = FxHashMap::default();
        for &(owner, ordinal) in &self.owners {
            let from = shapes[owner];
            shapes[owner] = *edges.entry((from, ordinal)).or_insert_with(|| {
                let (id, key) = keys[ordinal];
                world.tables.keyed(from, id, key, world.change_tick)
            });
        }
    }

    fn publish(
        self: Box<Self>,
        _: &mut World,
        _: &[Entity],
        _: &[u32],
    ) -> Option<Box<dyn Any + Send + Sync>> {
        None
    }
}

/// Check all ordinals before allowing the dictionary to intern any value in the destination.
fn stage<T: Clone + Eq + Hash + Reflect>(
    n: usize,
    records: usize,
    input: &mut Decoder<'_, '_>,
) -> Result<Box<dyn Pending>> {
    let count = input.count()?;
    if count == 0 || count > records || records > n || records > input.remaining().len() / 8 {
        return Err(error("invalid shared dictionary size"));
    }
    let dictionary = (0..count)
        .map(|_| input.item::<T>(0))
        .collect::<Result<Vec<_>>>()?;
    if dictionary.iter().collect::<FxHashSet<_>>().len() != count {
        return Err(error("duplicate shared value"));
    }
    let mut owners = Vec::with_capacity(records);
    let mut next_key = 0;
    for _ in 0..records {
        let row = input.count()?;
        let key = input.count()?;
        if row >= n
            || owners.last().is_some_and(|&(i, _)| i >= row)
            || key >= count
            || key > next_key
        {
            return Err(error("invalid shared component owner or key"));
        }
        if key == next_key {
            next_key += 1;
        }
        owners.push((row, key));
    }
    if next_key != count {
        return Err(error("unused shared value"));
    }
    Ok(Box::new(Group { dictionary, owners }))
}
