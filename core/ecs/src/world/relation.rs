//! Directed edges, reverse indices and graph publication.

use super::{Batch, On, World};
use crate::column::Owned;
use crate::{
    Buffer, Component, Entity, EntityRemapper, Prefab, Shared, Storage, StorageError, Uid,
};
use rustc_hash::FxHashSet;
use smallvec::SmallVec;
use std::any::TypeId;
use std::marker::PhantomData;
use std::ops::Deref;

mod cascade;
mod index;
mod journal;
mod lifecycle;
mod movement;
mod name;
pub(in crate::world) mod prefab;
mod propagate;
mod sections;

pub use cascade::{CascadeLevel, CascadeLevels};
pub(super) use index::Graph;
pub(super) use movement::GraphMove;
pub(super) use name::{NAME_SEPARATOR, Names};
pub use prefab::Related;

/// Targets a source keeps inline before its edge list spills to the heap.
const INLINE_TARGETS: usize = 3;

/// Policy applied to surviving sources when their target disappears.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cleanup {
    /// Remove the edge and preserve the source.
    #[default]
    Remove,
    /// Despawn the source and apply the policies of its incoming edges.
    DespawnSource,
}

/// Policy for a directed relation marker. Many-to-many is the default.
pub trait Relation: Send + Sync + 'static {
    /// Wire name used when opting into persistence. Override to survive module renames.
    fn stable_name() -> &'static str {
        std::any::type_name::<Self>()
    }

    /// A source has at most one target, stored in a dense column.
    const EXCLUSIVE: bool = false;

    /// Every edge has a matching reverse edge of the same kind.
    const SYMMETRIC: bool = false;

    /// Consequence for a source losing its target to destruction.
    const CLEANUP: Cleanup = Cleanup::Remove;
}

/// The exclusive owning hierarchy edge from child to parent.
pub enum ChildOf {}

impl Relation for ChildOf {
    fn stable_name() -> &'static str {
        "tessera.ChildOf"
    }

    const EXCLUSIVE: bool = true;

    const CLEANUP: Cleanup = Cleanup::DespawnSource;
}

/// An exclusive edge from an instance or prefab variant to its definition.
pub enum InstanceOf {}

impl Relation for InstanceOf {
    fn stable_name() -> &'static str {
        "tessera.InstanceOf"
    }

    const EXCLUSIVE: bool = true;
}

/// Authoritative forward edge for an exclusive kind. Stores the target's stable identity.
pub struct Target<R> {
    /// Stable identity survives physical moves and edit/play cloning.
    uid: Uid,
    /// Relationship type without an owned marker.
    marker: PhantomData<fn() -> R>,
}

impl<R> Copy for Target<R> {}

impl<R> Clone for Target<R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R> Target<R> {
    /// Stable identity of the target.
    pub fn uid(&self) -> Uid {
        self.uid
    }

    /// Resolve in a world which currently contains the target.
    pub fn resolve(&self, world: &World) -> Option<Entity> {
        world.resolve(self.uid)
    }
}

impl<R: Relation> Component for Target<R> {
    const MANAGED: bool = true;
}

/// Authoritative forward list for a many-to-many kind. Its order may change on unlink.
pub struct Targets<R> {
    /// Public inspection is shared; structural writes go through World.
    values: Buffer<Entity, INLINE_TARGETS>,
    /// Relationship type.
    marker: PhantomData<fn() -> R>,
}

impl<R> Clone for Targets<R> {
    fn clone(&self) -> Self {
        Self {
            values: self.values.clone(),
            marker: PhantomData,
        }
    }
}

impl<R> Deref for Targets<R> {
    type Target = [Entity];

    fn deref(&self) -> &[Entity] {
        &self.values
    }
}

impl<R: Relation> Component for Targets<R> {
    const STORAGE: Storage = Storage::Sparse;

    const MANAGED: bool = true;

    const REMAP: Option<EntityRemapper<Self>> = Some(|list, map| {
        for e in &mut list.values {
            *e = map(*e);
        }
        Ok(())
    });
}

/// Delayed value and lifecycle notifications emitted after index publication.
#[derive(Default)]
pub(super) struct Notices {
    /// Final component changes in publication order.
    items: Vec<(usize, On, Entity, Option<Owned>)>,
    /// Imports deliver initial membership separately and coalesce edits to resident components.
    import: Option<Box<ResidentChanges>>,
}

/// One import's pre-existing endpoints and their first published changes.
#[derive(Default)]
struct ResidentChanges {
    /// Endpoints already present before the imported rows were activated.
    owners: FxHashSet<Entity>,
    /// Original value and initial event kind are retained on the first change only.
    seen: FxHashSet<(usize, Entity)>,
}

impl Notices {
    /// Imported rows receive initial Add events from their final shape.
    pub(super) fn for_residents(owners: impl Iterator<Item = Entity>) -> Self {
        Self {
            items: Vec::new(),
            import: Some(Box::new(ResidentChanges {
                owners: owners.collect(),
                ..Default::default()
            })),
        }
    }

    /// Only an observed old value for this operation can require a list clone.
    fn needs_old(&self, hooked: bool, id: usize, e: Entity) -> bool {
        hooked
            && self
                .import
                .as_ref()
                .is_none_or(|r| r.owners.contains(&e) && !r.seen.contains(&(id, e)))
    }

    /// Keep prior values only when user code needs them.
    fn note<T: Component>(&mut self, w: &World, id: usize, event: On, e: Entity, old: Option<T>) {
        if let Some(residents) = &mut self.import
            && (!residents.owners.contains(&e) || !residents.seen.insert((id, e)))
        {
            return;
        }
        let needs_value = old.is_some() && w.hooks.contains_key(&id);
        if w.observers.watches(event)
            || needs_value
            || (event == On::Remove && w.removed.contains_key(&id))
        {
            let prior = old.filter(|_| needs_value).map(|v| Box::new(v) as Owned);
            self.items.push((id, event, e, prior));
        }
    }

    /// Finish hook and observer bookkeeping without dispatching observers inside a compound edit.
    pub(super) fn publish(self, w: &mut World, batch: &mut Batch) {
        for (id, event, e, old) in self.items {
            if event == On::Remove
                && let Some(log) = w.removed.get_mut(&id)
            {
                log.push(e);
            }
            w.observers.stage(batch, id, event, e);
            if let (Some(old), Some(hook)) = (old, w.hooks.get(&id)) {
                hook(e, old.as_ref());
            }
        }
    }
}

/// Adapters for world-wide lifecycle operations once the concrete marker is erased.
#[derive(Clone, Copy)]
struct Ops {
    /// Stable wire name used to carry explicit persistence registration with moved edges.
    name: &'static str,
    /// Concrete marker behind this graph's wire name.
    ty: TypeId,
    /// Use shared table keys as the reverse index for prefab definitions.
    prefab: bool,
    /// Install this marker's bookkeeping in another world.
    install: fn(&mut World) -> usize,
    /// Which incoming directory to inspect.
    exclusive: bool,
    /// Both directed memberships must agree after publication.
    symmetric: bool,
    /// Edits must keep the ancestry chain cycle-free ([`cascade::acyclic`]).
    acyclic: bool,
    /// Deletion behavior.
    cleanup: Cleanup,
    /// Copy outgoing endpoints for one source before changing its row.
    outgoing: fn(&World, Entity, &mut SmallVec<[Entity; INLINE_TARGETS]>),
    /// Remove all retiring targets from one surviving source.
    strip_retired: fn(&mut World, Entity, &lifecycle::Cut, &mut Notices),
    /// Strip an outgoing edge whose old reverse index lives in another world.
    strip: fn(&mut World, Entity, Entity, &mut Notices),
}

impl Ops {
    /// Bind one set of marker-specialized operations.
    fn of<R: Relation>() -> Self {
        Self {
            name: R::stable_name(),
            ty: TypeId::of::<R>(),
            prefab: TypeId::of::<R>() == TypeId::of::<InstanceOf>(),
            install: World::relation_kind::<R>,
            exclusive: R::EXCLUSIVE,
            symmetric: R::SYMMETRIC,
            acyclic: cascade::acyclic::<R>(),
            cleanup: R::CLEANUP,
            outgoing: |w, e, list| list.extend(w.targets::<R>(e)),
            strip_retired: World::strip_retired::<R>,
            strip: World::strip_edge::<R>,
        }
    }
}

impl World {
    /// First target of a live source, or its exclusive target.
    pub fn target<R: Relation>(&self, source: Entity) -> Option<Entity> {
        if R::EXCLUSIVE {
            self.get::<Target<R>>(source)?.resolve(self)
        } else {
            self.get::<Targets<R>>(source)?.first().copied()
        }
    }

    /// Iterate the live source's forward endpoints.
    pub fn targets<R: Relation>(&self, source: Entity) -> impl Iterator<Item = Entity> + '_ {
        let one = if R::EXCLUSIVE {
            self.target::<R>(source)
        } else {
            None
        };
        let many = if R::EXCLUSIVE {
            None
        } else {
            self.get::<Targets<R>>(source)
        };
        one.into_iter()
            .chain(many.into_iter().flat_map(|v| v.iter().copied()))
    }

    /// Borrow incoming sources. Missing, stale and foreign targets have no incoming edges.
    pub fn related_to<R: Relation>(&self, target: Entity) -> Related<'_> {
        let k = if self.contains(target) {
            self.graph.find::<R>()
        } else {
            None
        };
        self.incoming(k, target)
    }

    /// Add a relationship, replacing any previous exclusive target. Duplicate edges return false.
    pub fn relate<R: Relation>(
        &mut self,
        source: Entity,
        target: Entity,
    ) -> Result<bool, StorageError> {
        for e in [source, target] {
            if !self.contains(e) {
                return Err(StorageError::MissingEntity(e));
            }
        }
        if TypeId::of::<R>() == TypeId::of::<InstanceOf>() && self.get::<Prefab>(target).is_none() {
            return Err(StorageError::ExpectedPrefab(target));
        }
        if self.targets::<R>(source).any(|e| e == target) {
            return Ok(false);
        }
        if cascade::acyclic::<R>() {
            let mut next = Some(target);
            while let Some(e) = next {
                if e == source {
                    return Err(StorageError::RelationCycle);
                }
                next = self.target::<R>(e);
            }
        }
        self.touch_relation::<R>(source, Some(target), true)?;
        if !self.external.edges.is_empty() {
            self.external
                .forget::<R>(source, if R::EXCLUSIVE { None } else { self.uid(target) });
            if R::SYMMETRIC {
                self.external
                    .forget::<R>(target, if R::EXCLUSIVE { None } else { self.uid(source) });
            }
        }
        let k = self.relation_kind::<R>();
        let mut notices = Notices::default();
        self.link_one::<R>(k, source, target, &mut notices);
        if R::SYMMETRIC && source != target {
            self.link_one::<R>(k, target, source, &mut notices);
        }
        let mut batch = Batch::new();
        notices.publish(self, &mut batch);
        self.dispatch(batch);
        Ok(true)
    }

    /// Remove a relationship and its symmetric counterpart. A missing edge returns false.
    pub fn unrelate<R: Relation>(
        &mut self,
        source: Entity,
        target: Entity,
    ) -> Result<bool, StorageError> {
        if !self.targets::<R>(source).any(|e| e == target) {
            if let Some(uid) = self.saved_uid(target)
                && self.external.edges.get(&source).is_some_and(|edges| {
                    edges.iter().any(|edge| {
                        edge.codec.ty == TypeId::of::<R>()
                            && self.external.uids[&edge.target] == uid
                    })
                })
            {
                self.touch_relation::<R>(source, None, false)?;
                self.external.forget::<R>(source, Some(uid));
                return Ok(true);
            }
            return Ok(false);
        }
        let k = self
            .graph
            .find::<R>()
            .expect("live edge has a relation kind");
        self.touch_relation::<R>(source, Some(target), false)?;
        let mut notices = Notices::default();
        self.unlink_one::<R>(k, source, target, &mut notices);
        if R::SYMMETRIC && source != target {
            self.unlink_one::<R>(k, target, source, &mut notices);
        }
        let mut batch = Batch::new();
        notices.publish(self, &mut batch);
        self.dispatch(batch);
        Ok(true)
    }

    /// Capture reciprocal owners, including both partners displaced by an exclusive link.
    fn capture_relation<R: Relation>(
        &mut self,
        source: Entity,
        target: Option<Entity>,
        link: bool,
    ) {
        if !self.editing() {
            return;
        }
        let Some(target) = target.filter(|_| R::SYMMETRIC) else {
            self.touch(source);
            return;
        };
        let previous = if link && R::EXCLUSIVE {
            [self.target::<R>(source), self.target::<R>(target)]
        } else {
            [None; 2]
        };
        self.touch_many(
            [source, target]
                .into_iter()
                .chain(previous.into_iter().flatten()),
        );
    }

    /// Install prevalidated edges on imported rows and their reciprocal owners.
    pub(super) fn import_edges<R: Relation>(
        &mut self,
        entities: &[Entity],
        edges: &[(u32, u32)],
        notices: &mut Notices,
    ) {
        let kind = self.relation_kind::<R>();
        for &(source, target) in edges {
            let source = entities[source as usize];
            let target = entities[target as usize];
            // Reciprocal selections may have already recorded this edge in the worker.
            // Its live representation now owns subsequent edits, deletion and undo.
            if R::SYMMETRIC && !self.external.edges.is_empty() {
                self.touch(source);
                self.touch(target);
                self.external.forget::<R>(source, self.uid(target));
                self.external.forget::<R>(target, self.uid(source));
            }
            self.link_one::<R>(kind, source, target, notices);
            if R::SYMMETRIC && source != target {
                self.link_one::<R>(kind, target, source, notices);
            }
        }
    }

    /// Add `Target<R>`, and an instance's base key, to the tables of new exclusive sources, so
    /// [`World::import_spawned`] writes their edges without migrating the rows. `target` gives a
    /// target ordinal's final UID, or `None` for an edge that stays deferred.
    pub(in crate::world) fn fold_spawned<R: Relation>(
        &mut self,
        tables: &mut [u32],
        edges: &[(u32, u32)],
        target: &dyn Fn(&World, u32) -> Option<Uid>,
    ) {
        debug_assert!(R::EXCLUSIVE && !R::SYMMETRIC);
        if edges.is_empty() {
            return;
        }
        let k = self.relation_kind::<R>();
        let id = self.prepare::<Target<R>>().expect("dense relation");
        let instance = self.graph.kinds[k].ops.prefab;
        for &(source, t) in edges {
            let Some(uid) = target(self, t) else {
                continue;
            };
            let source = source as usize;
            let mut table = self.tables.edge(tables[source], id, self.change_tick);
            if instance {
                let (base, key) = self.intern_shared(Shared(prefab::Base(uid)));
                table = self.tables.keyed(table, base, key, self.change_tick);
            }
            tables[source] = table;
        }
    }

    /// Install prevalidated exclusive edges on new sources whose tables
    /// [`World::fold_spawned`] prepared: write each `Target<R>` in place and index it.
    pub(in crate::world) fn import_spawned<R: Relation>(
        &mut self,
        entities: &[Entity],
        tables: &[u32],
        edges: &[(u32, u32)],
        notices: &mut Notices,
    ) {
        let k = self.relation_kind::<R>();
        let Some(id) = self.registry.find::<Target<R>>() else {
            return;
        };
        let id = id.index as usize;
        for &(source, target) in edges {
            let table = tables[source as usize];
            let (source, target) = (entities[source as usize], entities[target as usize]);
            let value = Target::<R> {
                uid: self.uid(target).unwrap(),
                marker: PhantomData,
            };
            self.push_value(source, table, id, value);
            self.index_spawned::<R>(k, source, target, notices);
        }
    }

    /// Install one prevalidated directed edge and update both indices before callbacks.
    fn link_one<R: Relation>(
        &mut self,
        k: usize,
        source: Entity,
        target: Entity,
        changes: &mut Notices,
    ) {
        self.touch(source);
        if R::EXCLUSIVE {
            if let Some(old) = self.target::<R>(source) {
                if !self.graph.kinds[k].ops.prefab {
                    self.graph.kinds[k].incoming.remove(true, old, source);
                }
                if R::SYMMETRIC && source != old {
                    self.unlink_one::<R>(k, old, source, changes);
                }
            }
            let value = Target::<R> {
                uid: self.uid(target).unwrap(),
                marker: PhantomData,
            };
            let (id, old) = self.insert_value(source, value).expect("validated source");
            changes.note(
                self,
                id,
                if old.is_some() { On::Set } else { On::Add },
                source,
                old,
            );
        } else if !self.edit_targets::<R>(source, changes, |values| values.push(target)) {
            let values = Targets::<R> {
                values: Buffer::from_slice(&[target]),
                marker: PhantomData,
            };
            let (id, old) = self.insert_value(source, values).expect("validated source");
            changes.note(self, id, On::Add, source, old);
        }
        if self.graph.kinds[k].ops.prefab {
            self.set_shared(source, Shared(prefab::Base(self.uid(target).unwrap())))
                .unwrap();
        } else {
            self.graph.kinds[k]
                .incoming
                .insert(R::EXCLUSIVE, target, source);
        }
        if let Some(order) = &mut self.graph.kinds[k].order {
            order.dirty.push(source.index());
        }
    }

    /// Index a new exclusive edge whose `Target<R>`, and an instance's base key, the source's
    /// spawn already wrote, with the notice and reverse entry [`World::link_one`] gives a fresh
    /// source.
    fn index_spawned<R: Relation>(
        &mut self,
        k: usize,
        source: Entity,
        target: Entity,
        changes: &mut Notices,
    ) {
        debug_assert!(R::EXCLUSIVE && !R::SYMMETRIC);
        let id = self
            .registry
            .find::<Target<R>>()
            .expect("spawned edge")
            .index as usize;
        changes.note(self, id, On::Add, source, None::<Target<R>>);
        if !self.graph.kinds[k].ops.prefab {
            self.graph.kinds[k].incoming.insert(true, target, source);
        }
        if let Some(order) = &mut self.graph.kinds[k].order {
            order.dirty.push(source.index());
        }
    }

    /// Edit an existing list in place. Only a value-aware callback needs a prior snapshot.
    fn edit_targets<R: Relation>(
        &mut self,
        source: Entity,
        changes: &mut Notices,
        edit: impl FnOnce(&mut Buffer<Entity, INLINE_TARGETS>),
    ) -> bool {
        let Some(id) = self
            .registry
            .find::<Targets<R>>()
            .map(|id| id.index as usize)
        else {
            return false;
        };
        let Some(mut list) = self
            .auxiliary
            .get_mut(&id)
            .and_then(|store| store.get_mut::<Targets<R>>(source, self.change_tick))
        else {
            return false;
        };
        let old = changes
            .needs_old(self.hooks.contains_key(&id), id, source)
            .then(|| list.clone());
        edit(&mut list.values);
        changes.note(self, id, On::Set, source, old);
        true
    }

    /// Detach exactly one directed edge which both indices currently contain.
    fn unlink_one<R: Relation>(
        &mut self,
        k: usize,
        source: Entity,
        target: Entity,
        changes: &mut Notices,
    ) {
        self.touch(source);
        self.strip_edge::<R>(source, target, changes);
        if !self.graph.kinds[k].ops.prefab {
            self.graph.kinds[k]
                .incoming
                .remove(R::EXCLUSIVE, target, source);
        }
        if let Some(order) = &mut self.graph.kinds[k].order {
            order.dirty.push(source.index());
        }
    }

    /// Remove a surviving source's exclusive value and its derived prefab membership.
    fn remove_target<R: Relation>(&mut self, source: Entity, changes: &mut Notices) {
        if TypeId::of::<R>() == TypeId::of::<InstanceOf>() {
            self.clear_base(source);
        }
        let (id, old) = self
            .take_value::<Target<R>>(source)
            .expect("existing forward edge");
        changes.note(self, id, On::Remove, source, Some(old));
    }

    /// Filter one survivor once, retaining its original list only for an old-value hook.
    fn strip_retired<R: Relation>(
        &mut self,
        source: Entity,
        removed: &lifecycle::Cut,
        changes: &mut Notices,
    ) {
        if R::EXCLUSIVE {
            self.remove_target::<R>(source, changes);
        } else if self
            .get::<Targets<R>>(source)
            .unwrap()
            .iter()
            .all(|e| removed.contains(e))
        {
            let (id, old) = self.take_value::<Targets<R>>(source).unwrap();
            changes.note(self, id, On::Remove, source, Some(old));
        } else {
            self.edit_targets::<R>(source, changes, |values| {
                values.retain(|target| !removed.contains(target));
            });
        }
    }

    /// Remove the authoritative component or a single member of its list.
    fn strip_edge<R: Relation>(&mut self, source: Entity, target: Entity, changes: &mut Notices) {
        if R::EXCLUSIVE {
            self.remove_target::<R>(source, changes);
        } else {
            let old = self
                .get::<Targets<R>>(source)
                .expect("existing forward list");
            if old.len() == 1 {
                let (id, old) = self.take_value::<Targets<R>>(source).unwrap();
                changes.note(self, id, On::Remove, source, Some(old));
            } else {
                let at = old.iter().position(|&e| e == target).unwrap();
                self.edit_targets::<R>(source, changes, |values| {
                    values.swap_remove(at);
                });
            }
        }
    }
}
