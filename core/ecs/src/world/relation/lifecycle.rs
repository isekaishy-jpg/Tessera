//! Apply target-deletion policy through an explicit worklist, including ownership cycles.

use super::{Cleanup, Entity, Notices, World};
use crate::auxiliary::Auxiliary;
use crate::world::{Batch, Detached};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

/// Membership of a cut, with no allocation for a single despawn.
#[derive(Default)]
pub(super) struct Cut {
    /// The first live root is usually the entire cut.
    first: Option<Entity>,
    /// Other roots, reached descendants, and transferred endpoints.
    others: FxHashSet<Entity>,
}

impl Cut {
    /// Add an endpoint once, including when ownership cycles revisit the root.
    fn insert(&mut self, entity: Entity) -> bool {
        match self.first {
            None => {
                self.first = Some(entity);
                true
            }
            Some(first) => first != entity && self.others.insert(entity),
        }
    }

    /// Whether an edge crosses into the cut.
    #[inline]
    pub(super) fn contains(&self, entity: &Entity) -> bool {
        self.first.as_ref() == Some(entity) || self.others.contains(entity)
    }
}

/// Complete source-world obligations for a destruction or transfer, before either world changes.
#[derive(Default)]
pub(super) struct RetirementPlan {
    /// Stable traversal order used for row removal and its notifications.
    rows: SmallVec<[Entity; 1]>,
    /// Unique owners that will disappear from this world.
    retiring: Cut,
    /// Each surviving forward component affected by the cut, in first-change order.
    survivors: SmallVec<[(usize, Entity); 4]>,
    /// Fallible toggle snapshots for retirement hooks.
    toggles: FxHashMap<Entity, Detached>,
}

impl RetirementPlan {
    /// Every row whose undo image must be captured before publishing a cut.
    pub(super) fn edit_owners(&self) -> impl Iterator<Item = Entity> + '_ {
        self.rows
            .iter()
            .copied()
            .chain(self.survivors.iter().map(|&(_, e)| e))
    }
}

/// Disconnected rows kept alive until both sides of a structural operation are consistent.
#[derive(Default)]
pub(in crate::world) struct Retirement {
    /// Removed components in retirement order.
    rows: SmallVec<[(Entity, Detached); 1]>,
    /// Relationship events on retired and surviving sources.
    edges: Notices,
}

impl Retirement {
    /// Deliver value and relationship hooks after structural edits are complete.
    pub(in crate::world) fn publish(self, world: &mut World, batch: &mut Batch) {
        for (entity, values) in self.rows {
            world.publish_retired(entity, values, batch);
        }
        self.edges.publish(world, batch);
    }
}

impl World {
    /// Detach incident edges before recycling slots. Every reachable owned source is retired once.
    pub(in crate::world) fn despawn_related(&mut self, entity: Entity, batch: &mut Batch) -> bool {
        let Some(live) = self.live(entity) else {
            return false;
        };
        let table = &self.tables.list[live.location.table as usize];
        let connected = self.graph.kinds.iter().enumerate().any(|(k, kind)| {
            let outgoing = if kind.ops.exclusive {
                table.position(kind.forward).is_some()
            } else {
                self.auxiliary
                    .get(&kind.forward)
                    .and_then(|s| s.row(entity))
                    .is_some()
            };
            outgoing || !self.incoming(Some(k), entity).is_empty()
        });
        if !connected {
            let values = self.retire_row(entity, None).expect("validated live row");
            self.publish_retired(entity, values, batch);
            return true;
        }
        self.retire_selected([entity]).publish(self, batch);
        true
    }

    /// Prepare fallible snapshots and the entire undo capture before editing a group of rows.
    pub(in crate::world) fn retire_selected(
        &mut self,
        roots: impl IntoIterator<Item = Entity>,
    ) -> Retirement {
        let plan = self.plan_retirement(roots, &[], |_| true);
        if self.editing() {
            self.touch_many(plan.edit_owners());
        }
        self.retire_graph(plan, &[])
    }

    /// Resolve the closure and its surviving neighbors against the original graph.
    pub(super) fn plan_retirement(
        &self,
        roots: impl IntoIterator<Item = Entity>,
        boundary: &[(usize, Entity, Entity)],
        retained: impl Fn(Entity) -> bool,
    ) -> RetirementPlan {
        let mut pending: SmallVec<[Entity; 4]> = roots.into_iter().collect();
        let mut retiring = Cut::default();
        let mut rows = SmallVec::new();
        while let Some(e) = pending.pop() {
            if !retained(e) || !self.contains(e) || !retiring.insert(e) {
                continue;
            }
            rows.push(e);
            for (k, kind) in self.graph.kinds.iter().enumerate() {
                if kind.ops.cleanup == Cleanup::DespawnSource {
                    pending.extend(self.incoming(Some(k), e).iter());
                }
            }
        }

        // Capture all affected forward owners before the first journaled structural edit.
        let mut seen = FxHashSet::default();
        let mut survivors = SmallVec::new();
        // A single target's reverse index already contains each source once per kind.
        let unique = rows.len() == 1 && boundary.is_empty();
        let mut affected = |kind, source| {
            if retained(source)
                && !retiring.contains(&source)
                && (unique || seen.insert((kind, source)))
            {
                survivors.push((kind, source));
            }
        };
        for &(kind, source, _) in boundary {
            affected(kind, source);
        }
        for &e in &rows {
            for k in 0..self.graph.kinds.len() {
                for source in self.incoming(Some(k), e).iter() {
                    affected(k, source);
                }
            }
        }
        let mut toggles = FxHashMap::default();
        if self
            .hooks
            .keys()
            .any(|id| matches!(self.auxiliary.get(id), Some(Auxiliary::Toggle(_))))
        {
            for &e in &rows {
                toggles.insert(e, self.toggle_removals(e));
            }
        }
        RetirementPlan {
            rows,
            retiring,
            survivors,
            toggles,
        }
    }

    /// Commit a prepared cut. Row values remain intact until their terminal removal.
    pub(super) fn retire_graph(
        &mut self,
        plan: RetirementPlan,
        boundary: &[(usize, Entity, Entity)],
    ) -> Retirement {
        let RetirementPlan {
            rows,
            mut retiring,
            survivors,
            mut toggles,
        } = plan;
        // Moved targets no longer resolve in this world. Their reverse memberships were
        // recorded during move preflight, before any source or target row changed address.
        for &(k, source, target) in boundary {
            let kind = &mut self.graph.kinds[k];
            if !kind.ops.prefab {
                kind.incoming.remove(kind.ops.exclusive, target, source);
            }
        }
        let mut outgoing = SmallVec::new();
        for &e in &rows {
            for k in 0..self.graph.kinds.len() {
                let ops = self.graph.kinds[k].ops;
                if ops.prefab {
                    continue;
                }
                self.graph.kinds[k].incoming.take(ops.exclusive, e);
                outgoing.clear();
                (ops.outgoing)(self, e, &mut outgoing);
                for &target in &outgoing {
                    if !retiring.contains(&target) && self.contains(target) {
                        self.graph.kinds[k]
                            .incoming
                            .remove(ops.exclusive, target, e);
                    }
                }
            }
        }

        // Every affected survivor loses all retired or transferred targets in one edit.
        for &(_, _, target) in boundary {
            retiring.insert(target);
        }
        let mut retired = Retirement::default();
        for (k, source) in survivors {
            let kind = &mut self.graph.kinds[k];
            if let Some(order) = &mut kind.order {
                order.dirty.push(source.index());
            }
            (kind.ops.strip_retired)(self, source, &retiring, &mut retired.edges);
        }
        for e in rows {
            let values = self
                .retire_row(e, toggles.remove(&e))
                .expect("live graph source");
            retired.rows.push((e, values));
        }
        retired
    }
}
