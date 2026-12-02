//! Shared table keys and table-local aggregates.

use crate::reflect::{Result, error};
use std::any::Any;
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::hash::Hash;
use std::sync::Arc;

/// A component stored once for all rows with the same shared value.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Shared<T>(pub T);

/// A streaming section identifier, usable as an ordinary shared component.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Partition(pub u64);

/// An aggregate belonging to an entire table.
#[derive(Clone, Debug)]
pub struct TableData<T>(pub T);

/// Cloneable typed table metadata and snapshot-enabled resources.
pub(crate) trait Data: Any + Send + Sync {
    /// Duplicate this owned value.
    fn duplicate(&self) -> Box<dyn Data>;
}

impl<T: Clone + Send + Sync + 'static> Data for T {
    fn duplicate(&self) -> Box<dyn Data> {
        Box::new(self.clone())
    }
}

/// Install a single validated, already-remapped value into a compatible destination pool.
pub(crate) type PreparedKey = Box<dyn FnOnce(&mut dyn Interned) -> usize>;
/// Unique source (component, key) pairs participating in a transfer.
pub(crate) type PreparedKeys = rustc_hash::FxHashMap<(usize, usize), PreparedKey>;

/// Operations on a per-type pool of shared values.
pub(crate) trait Interned: Any + Send + Sync {
    /// Visit one live key's incoming references before publishing its destination table.
    fn prepare_key(
        &self,
        key: usize,
        other: Option<&dyn Interned>,
        map: &dyn Fn(crate::Entity) -> crate::Entity,
    ) -> Result<PreparedKey>;
    /// Empty interner of the same concrete type.
    fn empty(&self) -> Box<dyn Interned>;
    /// Release values absent from every remaining table.
    fn retain_keys(&mut self, live: &HashSet<usize>);
    /// Clone this pool while preserving value indices. Remapped values must stay distinct.
    fn duplicate(&self, map: &dyn Fn(crate::Entity) -> crate::Entity) -> Result<Box<dyn Interned>>;
}

/// Registered reference traversal shared by snapshots and incoming key preparations.
type KeyMap<T> =
    Arc<dyn Fn(&mut T, &dyn Fn(crate::Entity) -> crate::Entity) -> Result<()> + Send + Sync>;

/// Stable value IDs and a reverse index. IDs can be recycled after all referencing tables retire.
#[derive(Clone)]
pub(crate) struct Pool<T> {
    /// Rebind nested entity references for enrolled logical values.
    remap: Option<KeyMap<T>>,
    /// Index by shared value.
    ids: HashMap<Arc<Shared<T>>, usize>,
    /// Stable slots.
    values: Vec<Option<Arc<Shared<T>>>>,
    /// Vacant slots.
    free: Vec<usize>,
}

impl<T: Hash + Eq + Clone + Send + Sync + 'static> Pool<T> {
    /// Empty interner for a newly used shared type.
    pub(crate) fn new() -> Self {
        Self {
            remap: None,
            ids: HashMap::new(),
            values: Vec::new(),
            free: Vec::new(),
        }
    }
    /// Enroll the logical value for cross-world identity translation.
    pub(crate) fn reflect(&mut self, refs: crate::reflect::References)
    where
        T: crate::Reflect,
    {
        self.remap = refs.contains::<T>().then(|| -> KeyMap<T> {
            Arc::new(move |value, map| value.remap_with(&refs.bind(map)))
        });
    }

    /// Return the key of an existing value.
    pub(crate) fn find(&self, value: &Shared<T>) -> Option<usize> {
        self.ids.get(value).copied()
    }

    /// Canonical handle for the supplied value.
    pub(crate) fn intern(&mut self, value: Shared<T>) -> usize {
        if let Some(id) = self.find(&value) {
            return id;
        }
        let id = self.free.pop().unwrap_or(self.values.len());
        let value = Arc::new(value);
        self.ids.insert(Arc::clone(&value), id);
        if id == self.values.len() {
            self.values.push(Some(value));
        } else {
            self.values[id] = Some(value);
        }
        id
    }

    /// Previously interned value belonging to a live table.
    pub(crate) fn get(&self, key: usize) -> &Shared<T> {
        self.values[key].as_deref().unwrap()
    }
}

impl<T: Hash + Eq + Clone + Send + Sync + 'static> Interned for Pool<T> {
    fn prepare_key(
        &self,
        key: usize,
        other: Option<&dyn Interned>,
        map: &dyn Fn(crate::Entity) -> crate::Entity,
    ) -> Result<PreparedKey> {
        let other = other.and_then(|v| (v as &dyn Any).downcast_ref::<Self>());
        let remap = self
            .remap
            .as_ref()
            .or_else(|| other.and_then(|p| p.remap.as_ref()))
            .cloned();
        let mut value = self.get(key).clone();
        if let Some(visit) = &remap {
            visit(&mut value.0, map)?;
        }
        // Interning may merge this key with an equal destination value; tables then share it.
        Ok(Box::new(move |dest| {
            let dest = (dest as &mut dyn Any).downcast_mut::<Self>().unwrap();
            if dest.remap.is_none() {
                dest.remap = remap;
            }
            dest.intern(value)
        }))
    }
    fn empty(&self) -> Box<dyn Interned> {
        Box::new(Self {
            remap: self.remap.clone(),
            ..Self::new()
        })
    }
    fn retain_keys(&mut self, live: &HashSet<usize>) {
        self.ids.retain(|_, key| live.contains(key));
        for (key, slot) in self.values.iter_mut().enumerate() {
            if slot.is_some() && !live.contains(&key) {
                let removed = slot.take();
                self.free.push(key);
                drop(removed);
            }
        }
    }
    fn duplicate(&self, map: &dyn Fn(crate::Entity) -> crate::Entity) -> Result<Box<dyn Interned>> {
        // Shared values can contain interior mutability. Clone T according to its own semantics.
        let mut copy = Self::new();
        copy.remap.clone_from(&self.remap);
        copy.free = self.free.clone();
        for (id, value) in self.values.iter().enumerate() {
            let Some(value) = value.as_deref() else {
                copy.values.push(None);
                continue;
            };
            let mut value = value.clone();
            if let Some(remap) = &self.remap {
                remap(&mut value.0, map)?;
            }
            let value = Arc::new(value);
            match copy.ids.entry(Arc::clone(&value)) {
                Entry::Vacant(slot) => {
                    slot.insert(id);
                }
                Entry::Occupied(_) => return Err(error("remapped shared values collide")),
            }
            copy.values.push(Some(value));
        }
        Ok(Box::new(copy))
    }
}
