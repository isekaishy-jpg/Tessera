//! Checked collection projections, schema evolution and deterministic map ordering.

use super::{
    Decoder, Encoder, EntityMapper, Kind, NativeField, PathStep, Reflect, Result, SchemaBuilder,
    error,
};
use crate::Entity;
use smallvec::SmallVec;
use std::collections::btree_map;
use std::collections::hash_map;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

/// Most elements reserved before decoding. A larger untrusted count grows as elements decode.
const MAX_RESERVED: usize = 1024;

/// Index a sequence without permitting object paths to bypass its actual length.
macro_rules! sequence_access {
    () => {
        fn child(&self, step: &PathStep) -> Option<&dyn Reflect> {
            let PathStep::Index(i) = step else {
                return None;
            };
            self.get(*i).map(|v| v as &dyn Reflect)
        }

        fn child_mut(&mut self, step: &PathStep) -> Option<&mut dyn Reflect> {
            let PathStep::Index(i) = step else {
                return None;
            };
            self.get_mut(*i).map(|v| v as &mut dyn Reflect)
        }

        fn remap(&mut self, map: &dyn Fn(Entity) -> Entity) -> Result<()> {
            EntityMapper::apply(self, map)
        }

        fn remap_with(&mut self, mapper: &EntityMapper<'_>) -> Result<()> {
            if mapper.contains::<T>() {
                for item in self {
                    item.remap_with(mapper)?;
                }
            }
            Ok(())
        }
    };
}

impl<T: Reflect> Reflect for Vec<T> {
    fn describe(b: &mut SchemaBuilder) -> Kind {
        Kind::List(b.node::<T>())
    }

    fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
        out.count(self.len())?;
        for v in self {
            out.element(v)?;
        }
        Ok(())
    }

    fn decode(input: &mut Decoder<'_, '_>, node: usize) -> Result<Self> {
        let (n, child) = input.sequence(node)?;
        let mut v = Vec::with_capacity(n.min(MAX_RESERVED));
        for _ in 0..n {
            v.push(input.element(child)?);
        }
        Ok(v)
    }

    fn missing() -> Result<Self> {
        Ok(Vec::new())
    }

    sequence_access!();
}

impl<T: Reflect, const N: usize> Reflect for [T; N] {
    fn native_field(path: &[PathStep]) -> Option<NativeField> {
        let (PathStep::Index(i), tail) = path.split_first()? else {
            return None;
        };
        if *i >= N {
            return None;
        }
        let mut leaf = T::native_field(tail)?;
        leaf.offset = leaf.offset.checked_add(i.checked_mul(size_of::<T>())?)?;
        Some(leaf)
    }

    fn describe(b: &mut SchemaBuilder) -> Kind {
        Kind::Array(b.node::<T>(), N)
    }

    fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
        for v in self {
            out.element(v)?;
        }
        Ok(())
    }

    fn decode(input: &mut Decoder<'_, '_>, node: usize) -> Result<Self> {
        let (n, child) = input.sequence(node)?;
        let mut v = SmallVec::<[T; N]>::new();
        for i in 0..n {
            let value = input.element::<T>(child)?;
            if i < N {
                v.push(value);
            }
        }
        while v.len() < N {
            v.push(T::missing()?);
        }
        v.into_inner().map_err(|_| error("invalid array extent"))
    }

    fn missing() -> Result<Self> {
        let mut v = SmallVec::<[T; N]>::new();
        for _ in 0..N {
            v.push(T::missing()?);
        }
        v.into_inner().map_err(|_| error("invalid array extent"))
    }

    sequence_access!();
}

/// Both map types use canonical encoded key order, independent of the hash seed or comparator.
/// A key remap re-inserts each entry through `$entry`, so two keys that become equal fail
/// instead of silently dropping one value.
macro_rules! map_body {
    ($take_entries:expr, $($entry:ident)::+) => {
        fn describe(b: &mut SchemaBuilder) -> Kind {
            Kind::Map(b.node::<K>(), b.node::<V>())
        }

        fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
            out.count(self.len())?;
            let mut entries: Vec<_> = self
                .iter()
                .map(|(k, v)| Ok((out.key(k)?, v)))
                .collect::<Result<_>>()?;
            entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            if entries.windows(2).any(|w| w[0].0 == w[1].0) {
                return Err(error("ambiguous map key"));
            }
            for (key, value) in entries {
                out.raw(&key);
                out.item(value)?;
            }
            Ok(())
        }

        fn decode(input: &mut Decoder<'_, '_>, plan: usize) -> Result<Self> {
            let (n, k, v) = input.map(plan)?;
            let mut entries = Self::default();
            let mut previous = None;
            for _ in 0..n {
                let start = input.bytes;
                let key = input.item(k)?;
                let bytes = &start[..start.len() - input.bytes.len()];
                if previous.is_some_and(|p| p >= bytes) {
                    return Err(error("unordered map key"));
                }
                previous = Some(bytes);
                if entries.insert(key, input.item(v)?).is_some() {
                    return Err(error("duplicate map key"));
                }
            }
            Ok(entries)
        }

        fn missing() -> Result<Self> {
            Ok(Self::default())
        }

        fn child(&self, step: &PathStep) -> Option<&dyn Reflect> {
            let PathStep::Key(key) = step else {
                return None;
            };
            if let Some(native) = key.native::<K>() {
                return self.get(native).map(|v| v as &dyn Reflect);
            }
            self.iter()
                .find(|(k, _)| k.leaf() == Some(key.value()))
                .map(|(_, v)| v as &dyn Reflect)
        }

        fn child_mut(&mut self, step: &PathStep) -> Option<&mut dyn Reflect> {
            let PathStep::Key(key) = step else {
                return None;
            };
            if let Some(native) = key.native::<K>() {
                return self.get_mut(native).map(|v| v as &mut dyn Reflect);
            }
            self.iter_mut()
                .find(|(k, _)| k.leaf() == Some(key.value()))
                .map(|(_, v)| v as &mut dyn Reflect)
        }

        fn remap(&mut self, map: &dyn Fn(Entity) -> Entity) -> Result<()> {
            EntityMapper::apply(self, map)
        }

        fn remap_with(&mut self, mapper: &EntityMapper<'_>) -> Result<()> {
            let values = mapper.contains::<V>();
            if mapper.contains::<K>() {
                for (mut k, mut v) in ($take_entries)(self) {
                    k.remap_with(mapper)?;
                    if values {
                        v.remap_with(mapper)?;
                    }
                    match self.entry(k) {
                        $($entry)::+::Vacant(slot) => {
                            slot.insert(v);
                        }
                        $($entry)::+::Occupied(_) => {
                            return Err(error("remapped map keys collide"));
                        }
                    }
                }
            } else if values {
                for v in self.values_mut() {
                    v.remap_with(mapper)?;
                }
            }
            Ok(())
        }
    };
}

impl<K: Reflect + Eq + Hash, V: Reflect, S: BuildHasher + Default + Send + Sync + 'static> Reflect
    for HashMap<K, V, S>
{
    map_body!(
        |map: &mut Self| map.drain().collect::<Vec<_>>(),
        hash_map::Entry
    );
}

impl<K: Reflect + Ord, V: Reflect> Reflect for BTreeMap<K, V> {
    map_body!(std::mem::take, btree_map::Entry);
}
