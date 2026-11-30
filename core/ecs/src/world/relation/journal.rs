//! Retain and repair only the reverse buckets affected by a restored editor row.
use super::{Entity, World};
impl World {
    /// Collect authoritative outgoing edges in relation registration order.
    pub(in crate::world) fn journal_edges(&self, owner: Entity) -> Vec<(usize, Entity)> {
        let mut edges = Vec::new();
        let mut targets = smallvec::SmallVec::new();
        for (i, kind) in self.graph.kinds.iter().enumerate() {
            targets.clear();
            (kind.ops.outgoing)(self, owner, &mut targets);
            edges.extend(targets.iter().map(|&e| (i, e)));
        }
        edges
    }
    /// Whether this kind requires reciprocal edges or a cycle-free ancestry chain.
    pub(in crate::world) fn journal_policy(&self, kind: usize) -> (bool, bool) {
        use std::any::TypeId;
        let ops = self.graph.kinds[kind].ops;
        (
            ops.symmetric,
            ops.ty == TypeId::of::<super::ChildOf>() || ops.prefab,
        )
    }
    /// Installed instance kind without registering a relation during validation.
    pub(in crate::world) fn journal_instance_kind(&self) -> Option<usize> {
        self.graph.find::<super::InstanceOf>()
    }

    /// Look up endpoints of one live source for prospective graph validation.
    pub(in crate::world) fn journal_targets(&self, kind: usize, source: Entity) -> Vec<Entity> {
        let mut endpoints = smallvec::SmallVec::new();
        (self.graph.kinds[kind].ops.outgoing)(self, source, &mut endpoints);
        endpoints.into_vec()
    }

    /// Change reverse indices after validating the complete set of new endpoints.
    pub(in crate::world) fn journal_index(
        &mut self,
        owner: Entity,
        edges: &[(usize, Entity)],
        add: bool,
    ) {
        for &(i, target) in edges {
            let kind = &mut self.graph.kinds[i];
            if kind.ops.prefab {
                continue;
            }
            if add {
                kind.incoming.insert(kind.ops.exclusive, target, owner);
            } else {
                kind.incoming.remove(kind.ops.exclusive, target, owner);
            }
        }
    }
    /// A newly introduced owner outside the step must keep its live endpoint.
    pub(in crate::world) fn unrecorded_incoming(
        &self,
        e: Entity,
        recorded: impl Fn(Entity) -> bool,
    ) -> bool {
        self.graph
            .kinds
            .iter()
            .enumerate()
            .any(|(i, _)| self.incoming(Some(i), e).iter().any(|s| !recorded(s)))
    }
}
