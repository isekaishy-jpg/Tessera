//! Names are unique among siblings and follow the one ChildOf hierarchy.

use super::{ChildOf, Entity, Relation, StorageError, World};
use rustc_hash::FxHashMap;
use std::any::TypeId;
use std::sync::Arc;

/// Separates the segments of a name path. No segment contains it.
pub(in crate::world) const NAME_SEPARATOR: &str = "/";

/// Segment index grouped by parent, with a reverse directory for moves and removal.
#[derive(Default)]
pub(in crate::world) struct Names {
    /// Full scope and segment associated with each named entity.
    by_entity: FxHashMap<Entity, (Option<Entity>, Arc<str>)>,
    /// One hash lookup per absolute path segment.
    scopes: FxHashMap<Option<Entity>, FxHashMap<Arc<str>, Entity>>,
}

impl Names {
    /// Retain an owned record without exposing a borrow across an editor change.
    pub(in crate::world) fn capture(&self, e: Entity) -> Option<(Option<Entity>, Arc<str>)> {
        self.by_entity.get(&e).cloned()
    }

    /// Current indexed parent, including a worker's unresolved external scope.
    pub(super) fn scope(&self, e: Entity) -> Option<Entity> {
        self.by_entity.get(&e)?.0
    }

    /// Named source rows and their qualified scopes for checked bulk publication.
    pub(in crate::world) fn entries(
        &self,
    ) -> impl Iterator<Item = (Entity, Option<Entity>, &Arc<str>)> {
        self.by_entity
            .iter()
            .map(|(&e, (parent, name))| (e, *parent, name))
    }

    /// The named entities.
    pub(in crate::world) fn owners(&self) -> impl ExactSizeIterator<Item = Entity> {
        self.by_entity.keys().copied()
    }

    /// Rebuild independent indices in a world with remapped handles.
    pub(super) fn snapshot(&self, map: impl Fn(Entity) -> Entity) -> Self {
        let mut out = Self::default();
        for (&e, (parent, name)) in &self.by_entity {
            out.assign(map(e), parent.map(&map), name.clone());
        }
        out
    }

    /// Whether row-wide clearing can omit name maintenance.
    pub(in crate::world) fn is_empty(&self) -> bool {
        self.by_entity.is_empty()
    }

    /// Resolve a segment in its immediate scope.
    pub(in crate::world) fn in_scope(
        &self,
        parent: Option<Entity>,
        segment: &str,
    ) -> Option<Entity> {
        self.scopes.get(&parent)?.get(segment).copied()
    }

    /// Reject a sibling collision before unlinking anything.
    pub(super) fn check(
        &self,
        e: Entity,
        parent: Option<Entity>,
        segment: &str,
    ) -> Result<(), StorageError> {
        if self
            .in_scope(parent, segment)
            .is_some_and(|owner| owner != e)
        {
            return Err(StorageError::DuplicateName(segment.to_owned()));
        }
        Ok(())
    }

    /// Remove both directions and drop an empty scope.
    pub(in crate::world) fn remove(&mut self, e: Entity) -> Option<Arc<str>> {
        let (scope, name) = self.by_entity.remove(&e)?;
        let bucket = self.scopes.get_mut(&scope).expect("indexed scope");
        bucket.remove(&name);
        if bucket.is_empty() {
            self.scopes.remove(&scope);
        }
        Some(name)
    }

    /// Publish an already validated name into a single parent scope.
    pub(in crate::world) fn assign(&mut self, e: Entity, scope: Option<Entity>, name: Arc<str>) {
        self.remove(e);
        self.scopes
            .entry(scope)
            .or_default()
            .insert(name.clone(), e);
        self.by_entity.insert(e, (scope, name));
    }
}

impl World {
    /// Preserve the old name scope in the journal after checking the prospective scope.
    pub(super) fn touch_relation<R: Relation>(
        &mut self,
        e: Entity,
        target: Option<Entity>,
        link: bool,
    ) -> Result<(), StorageError> {
        let parent = target.filter(|_| link);
        if TypeId::of::<R>() == TypeId::of::<ChildOf>()
            && let Some((old, name)) = self.names.capture(e)
            && old != parent
        {
            self.names.check(e, parent, &name)?;
            self.capture_relation::<R>(e, target, link);
            self.names.assign(e, parent, name);
        } else {
            self.capture_relation::<R>(e, target, link);
        }
        Ok(())
    }

    /// Name a live entity in its parent's scope. Slashes and empty segments are rejected.
    pub fn set_name(&mut self, e: Entity, name: &str) -> Result<(), StorageError> {
        if !self.contains(e) {
            return Err(StorageError::MissingEntity(e));
        }
        if name.is_empty() || name.contains(NAME_SEPARATOR) {
            return Err(StorageError::InvalidName);
        }
        let parent =
            self.target::<ChildOf>(e).or_else(|| {
                self.external.edges.get(&e)?.iter().find_map(|edge| {
                    (edge.codec.ty == TypeId::of::<ChildOf>()).then_some(edge.target)
                })
            });
        self.names.check(e, parent, name)?;
        self.touch(e);
        self.names.assign(e, parent, Arc::from(name));
        Ok(())
    }

    /// Remove the name while preserving the entity and its descendants.
    pub fn clear_name(&mut self, e: Entity) -> bool {
        if self.name(e).is_none() {
            return false;
        }
        self.touch(e);
        self.names.remove(e).is_some()
    }

    /// A live entity's own segment.
    pub fn name(&self, e: Entity) -> Option<&str> {
        Some(&self.names.by_entity.get(&e)?.1)
    }

    /// Resolve an absolute sequence of named segments, for example `level/room/door`.
    pub fn lookup_path(&self, path: &str) -> Option<Entity> {
        let mut parent = None;
        for name in path.split(NAME_SEPARATOR) {
            parent = Some(self.names.in_scope(parent, name)?);
        }
        parent
    }

    /// Return the absolute named path, or None if the entity or an ancestor is unnamed.
    pub fn path(&self, e: Entity) -> Option<String> {
        let mut names = Vec::new();
        let mut next = Some(e);
        while let Some(child) = next {
            let (parent, name) = self.names.by_entity.get(&child)?;
            names.push(name.as_ref());
            next = *parent;
        }
        names.reverse();
        Some(names.join(NAME_SEPARATOR))
    }
}
