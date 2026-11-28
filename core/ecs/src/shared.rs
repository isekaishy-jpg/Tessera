//! Shared table keys and table-local aggregates.

use std::any::Any;
use std::collections::{HashMap, HashSet};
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

/// Operations on a per-type pool of shared values.
pub(crate) trait Interned: Any + Send + Sync {
    /// Empty interner of the same concrete type.
    fn empty(&self) -> Box<dyn Interned>;
    /// Intern a source key into a different world's pool.
    fn import_key(&self, key: usize, dest: &mut dyn Interned) -> usize;
    /// Release values absent from every remaining table.
    fn retain_keys(&mut self, live: &HashSet<usize>);
    /// Clone this pool while preserving value indices.
    fn duplicate(&self) -> Box<dyn Interned>;
}

/// Stable value IDs and a reverse index. IDs can be recycled after all referencing tables retire.
#[derive(Clone)]
pub(crate) struct Pool<T> {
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
            ids: HashMap::new(),
            values: Vec::new(),
            free: Vec::new(),
        }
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
    fn empty(&self) -> Box<dyn Interned> {
        Box::new(Self::new())
    }
    fn import_key(&self, key: usize, dest: &mut dyn Interned) -> usize {
        (dest as &mut dyn Any)
            .downcast_mut::<Self>()
            .unwrap()
            .intern(self.get(key).clone())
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
    fn duplicate(&self) -> Box<dyn Interned> {
        // Shared values can contain interior mutability. Clone T according to its own semantics.
        let mut copy = Self::new();
        copy.free = self.free.clone();
        for (id, value) in self.values.iter().enumerate() {
            let cloned = value.as_deref().map(|v| Arc::new(v.clone()));
            if let Some(v) = &cloned {
                copy.ids.insert(Arc::clone(v), id);
            }
            copy.values.push(cloned);
        }
        Box::new(copy)
    }
}
