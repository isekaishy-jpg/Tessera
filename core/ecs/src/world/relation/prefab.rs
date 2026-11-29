//! Prefab definitions, shared base keys, inherited values and instance trees.
use super::{ChildOf, Entity, InstanceOf, Notices, On, StorageError, Target, World};
use crate::shared::Pool;
use crate::table::{Shape, Tables};
use crate::{Component, Mut, Prefab, Shared, Uid};
use rustc_hash::{FxHashMap, FxHashSet};
use std::any::Any;
use std::marker::PhantomData;

/// Private table key used to resolve a prefab UID once for all its instances in an archetype.
#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub(in crate::world) struct Base(pub(in crate::world) Uid);

/// Cache of empty-instance shapes, invalidated when empty tables are retired.
#[derive(Default)]
pub(in crate::world) struct Prefabs {
    /// Table and forward descriptor for each previously instantiated template.
    templates: FxHashMap<Uid, (u32, usize)>,
}
impl Prefabs {
    /// Invalidate physical table and shared-key indices after compaction.
    pub(in crate::world) fn clear(&mut self) {
        self.templates.clear();
    }
    /// Forget a deleted definition.
    pub(in crate::world) fn retire(&mut self, uid: Uid) {
        if !self.templates.is_empty() {
            self.templates.remove(&uid);
        }
    }
}

/// Sources of incoming edges. Instances can occupy several archetypes sharing one base.
pub struct Related<'w> {
    /// Direct adjacency, used for all ordinary kinds.
    direct: &'w [Entity],
    /// Tables which together contain all instances of a base.
    groups: &'w [u32],
    /// Directory backing the group IDs.
    tables: &'w Tables,
}
impl Related<'_> {
    /// Number of incoming edges.
    pub fn len(&self) -> usize {
        self.direct.len()
            + self
                .groups
                .iter()
                .map(|&i| self.tables.list[i as usize].entities.len())
                .sum::<usize>()
    }
    /// Whether any sources currently point to the target.
    pub fn is_empty(&self) -> bool {
        self.direct.is_empty()
            && self
                .groups
                .iter()
                .all(|&i| self.tables.list[i as usize].entities.is_empty())
    }
    /// Iterate each incoming source exactly once.
    pub fn iter(&self) -> impl Iterator<Item = Entity> + '_ {
        self.direct.iter().copied().chain(
            self.groups
                .iter()
                .flat_map(|&i| self.tables.list[i as usize].entities.iter().copied()),
        )
    }
}

impl World {
    /// Borrow an installed kind's reverse index. A shared-key table index covers InstanceOf.
    pub(super) fn incoming(&self, k: Option<usize>, target: Entity) -> Related<'_> {
        let mut out = Related {
            direct: &[],
            groups: &[],
            tables: &self.tables,
        };
        let Some(k) = k else {
            return out;
        };
        let kind = &self.graph.kinds[k];
        if kind.ops.prefab {
            if let Some(uid) = self.uid(target)
                && let Some(id) = self
                    .registry
                    .find::<Shared<Base>>()
                    .map(|id| id.index as usize)
                && let Some(pool) = self.shared.get(&id)
                && let Some(pool) = (pool.as_ref() as &dyn Any).downcast_ref::<Pool<Base>>()
                && let Some(key) = pool.find(&Shared(Base(uid)))
            {
                out.groups = self.tables.sharing(id, key);
            }
        } else {
            out.direct = kind.incoming.get(kind.ops.exclusive, target);
        }
        out
    }
    /// Remove the internal base key together with its authoritative outgoing component.
    pub(super) fn clear_base(&mut self, e: Entity) {
        let Some(id) = self.registry.find::<Shared<Base>>() else {
            return;
        };
        let from = self.live(e).unwrap().location;
        let mut shape = self.tables.list[from.table as usize].shape.clone();
        let Ok(pos) = shape
            .shared
            .binary_search_by_key(&(id.index as usize), |pair| pair.0)
        else {
            return;
        };
        shape.shared.remove(pos);
        let to = self.tables.resolve(shape, self.tick);
        let (at, swapped, _) = self.tables.migrate(e, from, to, self.tick);
        self.repair(swapped, from);
        self.repair(Some(e), at);
    }

    /// First owned or inherited value. Variants follow the same exclusive prefab relation.
    pub fn get_inherited<T: Component>(&self, e: Entity) -> Option<&T> {
        let mut next = Some(e);
        while let Some(current) = next {
            if let Some(value) = self.get::<T>(current) {
                return Some(value);
            }
            next = self.target::<InstanceOf>(current);
        }
        None
    }
    /// Clone the effective value into the instance on first write, then borrow its own row.
    pub fn get_mut_override<T: Component>(&mut self, e: Entity) -> Option<Mut<'_, T>> {
        if T::MANAGED {
            return None;
        }
        if self.get::<T>(e).is_none() {
            let value = self.get_inherited::<T>(e)?.clone();
            self.insert(e, value).ok()?;
        }
        self.get_mut(e)
    }
    /// Spawn directly into the base-specific archetype, without duplicating shared components.
    fn instance_row(&mut self, template: Entity, batch: &mut crate::world::Batch) -> Entity {
        let uid = self.uid(template).expect("prevalidated template");
        let (table, id) = if let Some(&known) = self.prefabs.templates.get(&uid) {
            known
        } else {
            self.relation_kind::<InstanceOf>();
            let id = self
                .prepare::<Target<InstanceOf>>()
                .expect("dense relation");
            let key = self.intern_shared(Shared(Base(uid)));
            let table = self.tables.resolve(
                Shape {
                    dense: vec![id],
                    shared: vec![key],
                },
                self.tick,
            );
            self.prefabs.templates.insert(uid, (table, id));
            (table, id)
        };
        let e = self.spawn_at(table);
        self.push_value(
            e,
            table,
            id,
            Target::<InstanceOf> {
                uid,
                marker: PhantomData,
            },
        );
        if self.observers.watches(On::Add) {
            self.observers.stage(batch, id, On::Add, e);
        }
        e
    }

    /// Collect direct and inherited children. A nearer named child shadows the same base name.
    fn template_children(&self, definition: Entity) -> Vec<Entity> {
        let mut children = Vec::new();
        let mut names = FxHashSet::default();
        let mut base = Some(definition);
        while let Some(template) = base {
            for child in self.related_to::<ChildOf>(template).iter() {
                if self.name(child).is_none_or(|name| names.insert(name)) {
                    children.push(child);
                }
            }
            base = self.target::<InstanceOf>(template);
        }
        children
    }

    /// Resolve each definition once. Only revisiting a definition on the active path is a cycle.
    fn instance_plan(&self, root: Entity) -> Result<Vec<(Entity, Option<usize>)>, StorageError> {
        let mut children = FxHashMap::default();
        let mut active = FxHashSet::default();
        let mut pending = vec![(root, false)];
        while let Some((template, leaving)) = pending.pop() {
            if leaving {
                active.remove(&template);
                continue;
            }
            if active.contains(&template) {
                return Err(StorageError::RelationCycle);
            }
            if children.contains_key(&template) {
                continue;
            }
            if self.get::<Prefab>(template).is_none() {
                return Err(StorageError::ExpectedPrefab(template));
            }
            active.insert(template);
            let direct = self.template_children(template);
            pending.push((template, true));
            pending.extend(direct.iter().rev().map(|&child| (child, false)));
            children.insert(template, direct);
        }
        let mut plan = vec![(root, None)];
        let mut cursor = 0;
        while cursor < plan.len() {
            let direct = &children[&plan[cursor].0];
            plan.extend(direct.iter().map(|&child| (child, Some(cursor))));
            cursor += 1;
        }
        Ok(plan)
    }

    /// Create an unnamed instance and instantiate its template children under that root.
    pub fn instantiate(&mut self, template: Entity) -> Result<Entity, StorageError> {
        if !self.contains(template) {
            return Err(StorageError::MissingEntity(template));
        }
        if self.get::<Prefab>(template).is_none() {
            return Err(StorageError::ExpectedPrefab(template));
        }
        let mut batch = Default::default();
        if self.related_to::<ChildOf>(template).is_empty()
            && self.target::<InstanceOf>(template).is_none()
        {
            let root = self.instance_row(template, &mut batch);
            self.dispatch(batch);
            return Ok(root);
        }
        // Plan before spawning. A child path combined with a prefab chain can form a cycle.
        let plan = self.instance_plan(template)?;
        let mut rows = Vec::with_capacity(plan.len());
        let k = self.relation_kind::<ChildOf>();
        let mut changes = Notices::default();
        for (definition, parent) in plan {
            let e = self.instance_row(definition, &mut batch);
            if let Some(i) = parent {
                let p = rows[i];
                self.link_one::<ChildOf>(k, e, p, &mut changes);
                if let Some(name) = self.name(definition).map(std::sync::Arc::from) {
                    self.names.assign(e, Some(p), name);
                }
            }
            rows.push(e);
        }
        changes.publish(self, &mut batch);
        self.dispatch(batch);
        Ok(rows[0])
    }
}
