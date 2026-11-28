//! Apply target-deletion policy through an explicit worklist, including ownership cycles.
use super::{Cleanup, Entity, Notices, World};
use crate::auxiliary::Auxiliary;
use crate::world::Detached;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

/// Disconnected rows kept alive until both sides of a structural operation are consistent.
#[derive(Default)]
pub(super) struct Retirement {
    /// Removed components in retirement order.
    rows: SmallVec<[(Entity, Detached); 1]>,
    /// Relationship events on retired and surviving sources.
    edges: Notices,
}

impl Retirement {
    /// Deliver value and relationship hooks after structural edits are complete.
    pub(super) fn publish(self, world: &mut World) {
        for (entity, values) in self.rows {
            world.publish_retired(entity, values);
        }
        self.edges.publish(world);
    }
}

impl World {
    /// Detach incident edges before recycling slots. Every reachable owned source is retired once.
    pub(in crate::world) fn despawn_related(&mut self, entity: Entity) -> bool {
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
            self.publish_retired(entity, values);
            return true;
        }
        let toggles = self.graph_toggles([entity], |_| true);
        self.retire_graph([entity], toggles).publish(self);
        true
    }

    /// Snapshot fallible toggle clones for the entire ownership closure before changing edges.
    pub(super) fn graph_toggles(
        &self,
        roots: impl IntoIterator<Item = Entity>,
        retained: impl Fn(Entity) -> bool,
    ) -> FxHashMap<Entity, Detached> {
        let mut values = FxHashMap::default();
        if !self
            .hooks
            .keys()
            .any(|id| matches!(self.auxiliary.get(id), Some(Auxiliary::Toggle(_))))
        {
            return values;
        }
        let mut pending: Vec<_> = roots.into_iter().collect();
        while let Some(e) = pending.pop() {
            if !retained(e) || values.contains_key(&e) {
                continue;
            }
            values.insert(e, self.toggle_removals(e));
            for (k, kind) in self.graph.kinds.iter().enumerate() {
                if kind.ops.cleanup == Cleanup::DespawnSource {
                    pending.extend(self.incoming(Some(k), e).iter());
                }
            }
        }
        values
    }

    /// Finish the entire ownership closure before running hooks or dropping retired values.
    pub(super) fn retire_graph(
        &mut self,
        roots: impl IntoIterator<Item = Entity>,
        mut toggles: FxHashMap<Entity, Detached>,
    ) -> Retirement {
        let mut pending: SmallVec<[Entity; 4]> = roots.into_iter().collect();
        if self.editing() {
            let mut visited = rustc_hash::FxHashSet::default();
            let mut closure = pending.to_vec();
            while let Some(e) = closure.pop() {
                if !self.contains(e) || !visited.insert(e) {
                    continue;
                }
                self.touch(e);
                for k in 0..self.graph.kinds.len() {
                    let cascade = self.graph.kinds[k].ops.cleanup == Cleanup::DespawnSource;
                    let owners: SmallVec<[Entity; 4]> = self.incoming(Some(k), e).iter().collect();
                    for owner in owners {
                        self.touch(owner);
                        if cascade {
                            closure.push(owner);
                        }
                    }
                }
            }
        }
        let mut retired = Retirement::default();
        let mut outgoing = Vec::new();
        while let Some(e) = pending.pop() {
            if !self.contains(e) {
                continue;
            }
            for k in 0..self.graph.kinds.len() {
                let kind = &self.graph.kinds[k];
                let ops = kind.ops;
                let incoming: SmallVec<[_; 4]> = self.incoming(Some(k), e).iter().collect();
                for source in incoming {
                    if ops.cleanup == Cleanup::DespawnSource {
                        pending.push(source);
                    }
                    (ops.unlink)(self, k, source, e, &mut retired.edges);
                }
                outgoing.clear();
                (ops.outgoing)(self, e, &mut outgoing);
                for &target in &outgoing {
                    (ops.unlink)(self, k, e, target, &mut retired.edges);
                }
            }
            retired.rows.push((
                e,
                self.retire_row(e, toggles.remove(&e))
                    .expect("live graph source"),
            ));
        }
        retired
    }
}
