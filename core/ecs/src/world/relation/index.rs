//! Reverse adjacency in registration order. Large target lists maintain source positions.

use super::cascade::Cascade;
use super::{Entity, Ops, Relation, Target, Targets, World};
use rustc_hash::FxHashMap;
use std::any::TypeId;

/// A reverse list this long keeps a source position index, and a dense one this large releases
/// its allocation when it empties.
const LARGE_LIST: usize = 256;

/// Compact vectors for enumeration and an optional position index for high fan-in.
#[derive(Clone, Default)]
pub(super) struct Incoming {
    /// Sources grouped by target slot for exclusive kinds, allocated only for reached targets.
    dense: Vec<Vec<Entity>>,
    /// Sparse incoming lists for many-to-many kinds.
    sparse: FxHashMap<Entity, Vec<Entity>>,
    /// Reverse positions for high-fan-in lists.
    positions: FxHashMap<Entity, FxHashMap<Entity, usize>>,
}

impl Incoming {
    /// Detach a complete reverse list without visiting or unlinking individual forward values.
    pub(super) fn take(&mut self, dense: bool, target: Entity) -> Vec<Entity> {
        self.positions.remove(&target);
        if dense {
            self.dense
                .get_mut(target.index() as usize)
                .map(std::mem::take)
                .unwrap_or_default()
        } else {
            self.sparse.remove(&target).unwrap_or_default()
        }
    }

    /// The same lists, in the same order, with every endpoint passed through `map`.
    pub(super) fn remapped(&self, map: impl Fn(Entity) -> Entity) -> Self {
        let list = |sources: &Vec<Entity>| sources.iter().map(|&e| map(e)).collect();
        Self {
            dense: self.dense.iter().map(list).collect(),
            sparse: self
                .sparse
                .iter()
                .map(|(&target, sources)| (map(target), list(sources)))
                .collect(),
            positions: self
                .positions
                .iter()
                .map(|(&target, index)| {
                    let index = index.iter().map(|(&e, &at)| (map(e), at)).collect();
                    (map(target), index)
                })
                .collect(),
        }
    }

    /// Install an independently owned reverse list for a newly activated target.
    pub(super) fn adopt(&mut self, dense: bool, target: Entity, sources: Vec<Entity>) {
        if sources.len() >= LARGE_LIST {
            self.positions.insert(
                target,
                sources.iter().enumerate().map(|(i, &e)| (e, i)).collect(),
            );
        }
        if dense {
            let at = target.index() as usize;
            if self.dense.len() <= at {
                self.dense.resize_with(at + 1, Vec::new);
            }
            debug_assert!(self.dense[at].is_empty());
            self.dense[at] = sources;
        } else {
            self.sparse.insert(target, sources);
        }
    }

    /// Borrow sources for an already validated live target.
    pub(super) fn get(&self, dense: bool, target: Entity) -> &[Entity] {
        if dense {
            self.dense.get(target.index() as usize)
        } else {
            self.sparse.get(&target)
        }
        .map_or(&[], Vec::as_slice)
    }

    /// Add an edge already checked for uniqueness on its forward side.
    pub(super) fn insert(&mut self, dense: bool, target: Entity, source: Entity) {
        let sources = if dense {
            let at = target.index() as usize;
            if self.dense.len() <= at {
                self.dense.resize_with(at + 1, Vec::new);
            }
            &mut self.dense[at]
        } else {
            self.sparse.entry(target).or_default()
        };
        let pos = sources.len();
        sources.push(source);
        if let Some(index) = self.positions.get_mut(&target) {
            index.insert(source, pos);
        } else if sources.len() == LARGE_LIST {
            self.positions.insert(
                target,
                sources.iter().enumerate().map(|(i, &e)| (e, i)).collect(),
            );
        }
    }

    /// Remove an existing edge, repairing the displaced position.
    pub(super) fn remove(&mut self, dense: bool, target: Entity, source: Entity) {
        let sources = if dense {
            &mut self.dense[target.index() as usize]
        } else {
            self.sparse
                .get_mut(&target)
                .expect("indexed relation target")
        };
        if let Some(index) = self.positions.get_mut(&target) {
            let at = index.remove(&source).expect("indexed source");
            sources.swap_remove(at);
            if let Some(&moved) = sources.get(at) {
                index.insert(moved, at);
            }
        } else {
            let at = sources
                .iter()
                .position(|&e| e == source)
                .expect("indexed source");
            sources.swap_remove(at);
        }
        if sources.is_empty() {
            self.positions.remove(&target);
            if !dense {
                self.sparse.remove(&target);
            } else if sources.capacity() >= LARGE_LIST {
                *sources = Vec::new();
            }
        }
    }
}

/// World-local registration and derived bookkeeping for a relation kind.
pub(super) struct Kind {
    /// Descriptor for the authoritative dense target or sparse target list.
    pub(super) forward: usize,
    /// Type-erased operations used by lifecycle paths.
    pub(super) ops: Ops,
    /// The reverse directory for this relation.
    pub(super) incoming: Incoming,
    /// Lazily constructed order for a directed exclusive kind.
    pub(super) order: Option<Cascade>,
}

/// Operation table and indices for installed relationship policies.
#[derive(Default)]
pub(in crate::world) struct Graph {
    /// Component-independent registration order, used for deterministic cleanup.
    pub(super) kinds: Vec<Kind>,
    /// Marker identity to registration index.
    by_type: FxHashMap<TypeId, usize>,
    /// Fast rejection before the first cascade query.
    pub(super) tracks_orders: bool,
}

impl Graph {
    /// Record a physical row change for orders already requested by a caller.
    #[inline]
    pub(in crate::world) fn moved(&mut self, slot: u32) {
        if self.tracks_orders {
            let mut tracking = false;
            for kind in &mut self.kinds {
                if let Some(order) = &mut kind.order {
                    order.dirty.push(slot);
                    // Past one pending edit per placed slot, rebuilding on the next request costs
                    // no more than replaying them, so an order nobody reads stops growing here.
                    if order.dirty.len() > order.slots.len() {
                        kind.order = None;
                    } else {
                        tracking = true;
                    }
                }
            }
            self.tracks_orders = tracking;
        }
    }

    /// Table IDs have been renumbered. Drop borrowed-coordinate caches.
    pub(in crate::world) fn compact(&mut self) {
        if self.tracks_orders {
            for kind in &mut self.kinds {
                kind.order = None;
            }
            self.tracks_orders = false;
        }
    }

    /// Return the installed index without registering on read.
    pub(super) fn find<R: Relation>(&self) -> Option<usize> {
        self.by_type.get(&TypeId::of::<R>()).copied()
    }

    /// Whether lifecycle paths can skip relationship maintenance.
    pub(in crate::world) fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }
}

impl World {
    /// Lazily install a kind on its first write.
    pub(super) fn relation_kind<R: Relation>(&mut self) -> usize {
        if let Some(id) = self.graph.find::<R>() {
            return id;
        }
        let id = self.graph.kinds.len();
        let forward = if R::EXCLUSIVE {
            self.register::<Target<R>>()
        } else {
            self.register::<Targets<R>>()
        }
        .index as usize;
        self.graph.kinds.push(Kind {
            forward,
            ops: Ops::of::<R>(),
            incoming: Incoming::default(),
            order: None,
        });
        self.graph.by_type.insert(TypeId::of::<R>(), id);
        id
    }
}
